use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use cf_panes::{PaneConfig, PaneEvent, PaneHandle};
use cf_proto::{HostEvent, HostRequest, HostResponse, PROTOCOL_VERSION};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, watch};

use crate::board::{BoardConfig, BoardRuntime};
use crate::lease::DesktopLeaseManager;
use crate::registry::PaneRegistry;
use crate::wire::{self, Accepted, LineRead, Listener};

/// Authenticated identity of an IPC client connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallerPrincipal {
    /// Local Unix socket or Windows named pipe connection authenticated by OS peer credentials.
    LocalPeer { pid: Option<u32> },
    /// Authenticated remote desktop session (never inferred from a relay process's PID).
    RemoteDesktop { session_id: String },
}

#[derive(Debug, Error)]
pub enum ServerError {
    #[error("failed to bind unix socket {path}: {source}")]
    Bind { path: PathBuf, source: std::io::Error },
    #[error("a host is already running on {path}")]
    AlreadyRunning { path: PathBuf },
    #[error("cannot tell whether a host is running on {path}: {source}")]
    LockUnknown { path: PathBuf, source: std::io::Error },
    #[error("a host is already running on this home, at another socket (its board is {store})")]
    HomeInUse { store: PathBuf },
    #[error("the board could not be opened: {0}")]
    Board(String),
    #[error("socket I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "camelCase")]
#[allow(clippy::large_enum_variant, reason = "a frame is read, handled and dropped one at a time; none are kept")]
pub enum WireFrame {
    Request {
        id: u64,
        #[serde(flatten)]
        req: HostRequest,
    },
    Response {
        id: u64,
        #[serde(flatten)]
        res: HostResponse,
    },
    Event {
        #[serde(flatten)]
        ev: HostEvent,
    },
}

pub struct HostServer {
    socket_path: PathBuf,
    panes: Arc<PaneRegistry>,
    leases: Arc<DesktopLeaseManager>,
    shutdown_tx: watch::Sender<bool>,
    board: std::sync::Mutex<Option<BoardConfig>>,
}

impl HostServer {
    pub fn new(socket_path: impl AsRef<Path>) -> Self {
        let (shutdown_tx, _) = watch::channel(false);
        Self {
            socket_path: socket_path.as_ref().to_path_buf(),
            panes: Arc::new(PaneRegistry::new()),
            leases: Arc::new(DesktopLeaseManager::new()),
            shutdown_tx,
            board: std::sync::Mutex::new(None),
        }
    }

    /// Gives this host a board to run. Without one, board calls are answered with an error.
    pub fn with_board(self, config: BoardConfig) -> Self {
        if let Ok(mut slot) = self.board.lock() {
            *slot = Some(config);
        }
        self
    }

    pub fn shutdown_handle(&self) -> watch::Sender<bool> {
        self.shutdown_tx.clone()
    }

    pub fn panes(&self) -> Arc<PaneRegistry> {
        Arc::clone(&self.panes)
    }

    /// Takes the one-host-per-socket lock, held for as long as the returned file lives.
    /// A lock another host holds means that host is alive; a lock that cannot be asked about
    /// is not taken to mean the host is gone.
    ///
    /// A lock found held is asked for again for a moment before another host is taken to be
    /// alive. A host that has just ended can leave its lock held a little longer: a program
    /// it was starting at that instant carries a copy of the lock until it has started.
    async fn take_instance_lock(&self) -> Result<std::fs::File, ServerError> {
        let give_up = tokio::time::Instant::now() + LOCK_PATIENCE;
        loop {
            match self.try_instance_lock() {
                Err(ServerError::AlreadyRunning { .. }) if tokio::time::Instant::now() < give_up => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                taken_or_refused => return taken_or_refused,
            }
        }
    }

    /// The lock on the board's store, held for as long as this host runs. Asked for again
    /// for a moment when found held, like the socket's: a host that has just ended can
    /// leave it held a little longer.
    async fn take_home_lock(&self, store: &Path) -> Result<std::fs::File, ServerError> {
        if let Some(parent) = store.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut lock_path = store.to_path_buf().into_os_string();
        lock_path.push(".lock");
        let give_up = tokio::time::Instant::now() + LOCK_PATIENCE;
        loop {
            let mut options = std::fs::OpenOptions::new();
            options.create(true).truncate(false).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let unknown = |source: std::io::Error| ServerError::LockUnknown { path: store.to_path_buf(), source };
            let file = options.open(&lock_path).map_err(unknown)?;
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(std::fs::TryLockError::WouldBlock) => {
                    if tokio::time::Instant::now() >= give_up {
                        return Err(ServerError::HomeInUse { store: store.to_path_buf() });
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(std::fs::TryLockError::Error(source)) => return Err(unknown(source)),
            }
        }
    }

    fn try_instance_lock(&self) -> Result<std::fs::File, ServerError> {
        let mut lock_path = self.socket_path.clone().into_os_string();
        lock_path.push(".lock");
        let unknown = |source: std::io::Error| ServerError::LockUnknown { path: self.socket_path.clone(), source };
        let mut options = std::fs::OpenOptions::new();
        options.create(true).truncate(false).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&lock_path).map_err(unknown)?;
        match file.try_lock() {
            Ok(()) => Ok(file),
            Err(std::fs::TryLockError::WouldBlock) => {
                Err(ServerError::AlreadyRunning { path: self.socket_path.clone() })
            }
            Err(std::fs::TryLockError::Error(source)) => Err(unknown(source)),
        }
    }

    pub async fn run(&self) -> Result<(), ServerError> {
        if let Some(parent) = self.socket_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Each terminal and each client holds files open; the host is not held to the few a
        // program started from the desktop is given.
        cf_process::raise_open_files();
        // One host per socket. While this host holds the lock, a socket file already on disk
        // was left by a host that is gone, so it may be replaced; without the lock it is not
        // touched.
        let _instance_lock = self.take_instance_lock().await?;
        // One host per home, whatever socket it is given: two hosts on one board store
        // would each start terminals for the same members. The store's own lock is taken
        // before anything of this host's is made.
        let store = self.board.lock().ok().and_then(|slot| slot.as_ref().map(|config| config.ledger_path.clone()));
        let _home_lock = match store {
            Some(store) => Some(self.take_home_lock(&store).await?),
            None => None,
        };
        if self.socket_path.exists() {
            let _ = std::fs::remove_file(&self.socket_path);
        }
        let mut listener = Listener::bind(&self.socket_path)
            .map_err(|source| ServerError::Bind { path: self.socket_path.clone(), source })?;

        let board = match self.board.lock().ok().and_then(|mut slot| slot.take()) {
            Some(config) => {
                let runtime = BoardRuntime::open(
                    config,
                    &self.socket_path,
                    Arc::clone(&self.panes),
                    tokio::runtime::Handle::current(),
                )
                .map_err(|e| ServerError::Board(e.to_string()))?;
                tokio::spawn(Arc::clone(&runtime).run(self.shutdown_tx.subscribe()));
                Some(runtime)
            }
            None => None,
        };

        let mut shutdown_rx = self.shutdown_tx.subscribe();
        let leases_reaper = Arc::clone(&self.leases);
        let mut reaper_shutdown = self.shutdown_tx.subscribe();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(1));
            loop {
                tokio::select! {
                    _ = ticker.tick() => { let _ = leases_reaper.expire_stale(); }
                    _ = reaper_shutdown.changed() => break,
                }
            }
        });

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                accept_res = listener.accept() => {
                    match accept_res {
                        Ok((stream, peer)) => {
                            let panes = Arc::clone(&self.panes);
                            let leases = Arc::clone(&self.leases);
                            let shutdown = self.shutdown_tx.clone();
                            let board = board.clone();
                            tokio::spawn(async move {
                                handle_client(
                                    stream,
                                    CallerPrincipal::LocalPeer { pid: peer },
                                    panes,
                                    leases,
                                    board,
                                    shutdown,
                                )
                                .await;
                            });
                        }
                        Err(e) if is_transient_accept_error(&e) => {
                            // Never exit the host and kill live agent terminals on transient
                            // accept errors (e.g. EMFILE, ECONNABORTED, or rejected peer UID).
                            tracing::warn!(error = %e, kind = ?e.kind(), "transient IPC accept error; backing off");
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                        Err(e) => {
                            tracing::error!(error = %e, kind = ?e.kind(), "fatal IPC accept error; stopping host");
                            break;
                        }
                    }
                }
            }
        }

        // Every terminal is ended now, by the host: none of them ends by itself.
        if let Some(board) = &board {
            board.closing();
        }
        self.panes.kill_all();
        // Ended by the host itself: nothing of theirs is for a later host to end.
        if let Some(board) = &board {
            board.closed();
        }
        let _ = std::fs::remove_file(&self.socket_path);
        Ok(())
    }
}

fn is_transient_accept_error(e: &std::io::Error) -> bool {
    use std::io::ErrorKind;
    matches!(
        e.kind(),
        ErrorKind::WouldBlock
            | ErrorKind::Interrupted
            | ErrorKind::ConnectionAborted
            | ErrorKind::ConnectionReset
            | ErrorKind::PermissionDenied
    ) || matches!(e.raw_os_error(), Some(23 | 24)) // ENFILE / EMFILE
}

/// How long a host asks again for a lock it found held, before it takes another host to be
/// alive.
const LOCK_PATIENCE: Duration = Duration::from_millis(400);

/// Whether a request is the person's alone: a board call that shows no member's pass, anything
/// done to a terminal, and stopping the host or another's use of the desktop.
fn persons_alone(req: &HostRequest) -> bool {
    match req {
        HostRequest::Board { member, .. } => member.is_none(),
        HostRequest::Hello { .. }
        | HostRequest::Ping
        | HostRequest::DesktopLeaseAcquire { .. }
        | HostRequest::DesktopLeaseRenew { .. }
        | HostRequest::DesktopLeaseRelease { .. }
        | HostRequest::DesktopLeaseStatus => false,
        HostRequest::PaneSpawn { .. }
        | HostRequest::PaneList
        | HostRequest::PaneAttach { .. }
        | HostRequest::PaneDetach { .. }
        | HostRequest::PaneInput { .. }
        | HostRequest::PaneResize { .. }
        | HostRequest::PaneKill { .. }
        | HostRequest::DesktopLeaseForceStop
        | HostRequest::Shutdown => true,
    }
}

/// The showings of panes this host has given, counted over all its clients: a window whose
/// connection is made anew may still send the ending of a showing it had on the old one,
/// and no showing on the new one may have that number.
static SHOWINGS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Sends one attached client a pane's live events. The pane never waits for a client: one that
/// falls behind the live channel is brought up to date from the pane's scrollback and its
/// status as it stands, and then follows the live events again.
async fn forward_pane(
    mut rx: broadcast::Receiver<PaneEvent>,
    pane: Option<Arc<PaneHandle>>,
    out: mpsc::Sender<WireFrame>,
    mut sent_seq: u64,
) {
    let mut exit_sent = false;
    loop {
        let events = match rx.recv().await {
            Ok(PaneEvent::Output { pane_id, seq, bytes }) => {
                if seq <= sent_seq {
                    continue;
                }
                sent_seq = seq;
                vec![HostEvent::PaneOutput { pane_id, seq, data_base64: STANDARD.encode(bytes) }]
            }
            Ok(PaneEvent::StatusChanged { pane_id, root, subs }) => {
                vec![HostEvent::PaneStatus { pane_id, root_status: root, sub_statuses: subs }]
            }
            Ok(PaneEvent::Exited { pane_id, exit_code }) => {
                if exit_sent {
                    continue;
                }
                exit_sent = true;
                vec![HostEvent::PaneExited { pane_id, exit_code }]
            }
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                let Some(pane) = pane.as_ref() else {
                    break;
                };
                let missed = pane.replay_since(Some(sent_seq));
                let now = pane.snapshot();
                tracing::info!(
                    pane_id = %now.pane_id,
                    skipped,
                    from_seq = sent_seq,
                    to_seq = missed.seq,
                    truncated = missed.truncated,
                    "pane output receiver lagged; sending resync"
                );
                sent_seq = missed.seq;
                let mut events = vec![
                    HostEvent::PaneResync {
                        pane_id: now.pane_id.clone(),
                        seq: missed.seq,
                        data_base64: STANDARD.encode(&missed.bytes),
                        truncated: missed.truncated,
                    },
                    HostEvent::PaneStatus {
                        pane_id: now.pane_id.clone(),
                        root_status: now.root_status,
                        sub_statuses: now.sub_statuses,
                    },
                ];
                if !now.alive && !exit_sent {
                    exit_sent = true;
                    events.push(HostEvent::PaneExited { pane_id: now.pane_id, exit_code: now.exit_code });
                }
                events
            }
            Err(broadcast::error::RecvError::Closed) => break,
        };
        for ev in events {
            if out.send(WireFrame::Event { ev }).await.is_err() {
                return;
            }
        }
    }
}

async fn handle_client(
    stream: Accepted,
    principal: CallerPrincipal,
    panes: Arc<PaneRegistry>,
    leases: Arc<DesktopLeaseManager>,
    board: Option<Arc<BoardRuntime>>,
    shutdown_tx: watch::Sender<bool>,
) {
    let mut from_a_pane: Option<bool> = match &principal {
        CallerPrincipal::RemoteDesktop { .. } => Some(false),
        CallerPrincipal::LocalPeer { .. } => None,
    };
    let peer = match principal {
        CallerPrincipal::LocalPeer { pid } => pid,
        CallerPrincipal::RemoteDesktop { .. } => None,
    };
    let (read_half, mut write_half) = tokio::io::split(stream);
    let (out_tx, mut out_rx) = mpsc::channel::<WireFrame>(256);

    let writer_task = tokio::spawn(async move {
        while let Some(frame) = out_rx.recv().await {
            let Ok(mut line) = serde_json::to_string(&frame) else {
                continue;
            };
            line.push('\n');
            if write_half.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });

    let mut lease_rx = leases.subscribe();
    let lease_out = out_tx.clone();
    let lease_now = Arc::clone(&leases);
    let lease_task = tokio::spawn(async move {
        loop {
            let snapshot = match lease_rx.recv().await {
                Ok(snapshot) => snapshot,
                // A client that fell behind gets the lease as it stands now.
                Err(broadcast::error::RecvError::Lagged(_)) => lease_now.snapshot(),
                Err(broadcast::error::RecvError::Closed) => break,
            };
            if lease_out.send(WireFrame::Event { ev: HostEvent::DesktopLeaseChanged { snapshot } }).await.is_err() {
                break;
            }
        }
    });

    // Each client is told when a board changes; what changed, it asks for.
    let board_task = board.as_ref().map(|board| {
        let mut changes = board.subscribe();
        let board = Arc::clone(board);
        let out = out_tx.clone();
        tokio::spawn(async move {
            loop {
                let changed = match changes.recv().await {
                    Ok(one) => vec![one],
                    // A client that fell behind missed changes it will never be told of one
                    // by one: it is told the latest number for every board instead.
                    Err(broadcast::error::RecvError::Lagged(_)) => board.all_changed(),
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                for (project, change, listed) in changed {
                    let ev = HostEvent::BoardChanged { project, change, listed };
                    if out.send(WireFrame::Event { ev }).await.is_err() {
                        return;
                    }
                }
            }
        })
    });

    // The panes this client is shown, each with the one task that sends it that pane's
    // output. Shown a second time, a pane is sent from its history on by a new task and the
    // old one is ended; no longer shown, it is sent no more.
    // Each showing is given a number, and is ended by it: an ending that arrives after the
    // pane was shown afresh names the showing that is already gone, and ends nothing.
    let mut attached: HashMap<String, (u64, tokio::task::JoinHandle<()>)> = HashMap::new();
    let mut lease_waiters: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    let mut reader = BufReader::new(read_half);
    let mut line_buf = Vec::new();
    // A host that is stopping lets go of its clients: each is sent what is already on its
    // way and then finds the connection closed, which is how it learns the host is gone.
    let mut stopping = shutdown_tx.subscribe();

    loop {
        let read = tokio::select! {
            line = wire::read_bounded_line(&mut reader, &mut line_buf, wire::MAX_REQUEST_LINE_BYTES) => match line {
                Ok(read) => read,
                Err(_) => break,
            },
            _ = stopping.wait_for(|stop| *stop) => break,
        };
        let line = match read {
            LineRead::Line(line) => line,
            LineRead::TooLong => {
                tracing::warn!(max_bytes = wire::MAX_REQUEST_LINE_BYTES, "IPC request exceeded max frame size");
                let res = HostResponse::Error {
                    code: "frame-too-large".to_owned(),
                    message: format!("IPC frame exceeded {} bytes", wire::MAX_REQUEST_LINE_BYTES),
                };
                let _ = out_tx.send(WireFrame::Response { id: 0, res }).await;
                break;
            }
            LineRead::Eof => break,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let WireFrame::Request { id, req } = (match serde_json::from_str::<WireFrame>(trimmed) {
            Ok(frame @ WireFrame::Request { .. }) => frame,
            Ok(_) => continue,
            Err(err) => {
                tracing::warn!(error = %err, "malformed IPC request frame");
                // Report malformed frames explicitly when an id is recoverable, then drop unknown garbage.
                if let Some(id) =
                    serde_json::from_str::<serde_json::Value>(trimmed).ok().and_then(|v| v.get("id")?.as_u64())
                {
                    let res = HostResponse::Error {
                        code: "invalid-frame".to_owned(),
                        message: format!("malformed request frame: {err}"),
                    };
                    if out_tx.send(WireFrame::Response { id, res }).await.is_err() {
                        break;
                    }
                    continue;
                }
                break;
            }
        }) else {
            continue;
        };

        // What only the person may ask is refused when it comes from inside a member's
        // terminal: there, no pass means the agent lost its pass, not that it is the person.
        // It is refused too when the board cannot tell where it comes from.
        if persons_alone(&req) && from_a_pane != Some(false) {
            // Every member's terminal that may have something running under it, from the
            // moment its program was started until all of that is seen to be gone.
            let (members, a_member_unknown) = board.as_ref().map(|board| board.member_programs()).unwrap_or_default();
            let inside = match (from_a_pane, peer) {
                (Some(known), _) => Some(known),
                // No member has a terminal: nothing can be inside one.
                _ if members.is_empty() && !a_member_unknown => Some(false),
                (None, Some(pid)) => {
                    let found = tokio::task::spawn_blocking(move || cf_process::tree::is_under(pid, &members))
                        .await
                        .unwrap_or(None);
                    match found {
                        // Under none of the programs the board knows, with a member's terminal
                        // running whose program it does not know: that cannot be told.
                        Some(false) if a_member_unknown => None,
                        told => told,
                    }
                }
                (None, None) => None,
            };
            // Process ancestry is immutable after fork(): once verified inside OR outside member
            // terminals, cache the decision for the lifetime of this IPC connection so typing
            // does not re-fork `/bin/ps` on every keystroke.
            if let Some(known) = inside {
                from_a_pane = Some(known);
            }
            let refusal = match inside {
                Some(false) => None,
                Some(true) => Some(
                    "this was asked from inside a team member's terminal with no team member's pass \
                     (CF4_MEMBER); only the person may ask it, from outside the team's terminals",
                ),
                None => Some(
                    "the board could not tell where this was asked from, so it does not take \
                     it for the person's; ask again from a terminal of your own",
                ),
            };
            if let Some(message) = refusal {
                let res = HostResponse::Error { code: "not-allowed".to_owned(), message: message.to_owned() };
                if out_tx.send(WireFrame::Response { id, res }).await.is_err() {
                    break;
                }
                continue;
            }
        }

        let response = match req {
            HostRequest::Hello { protocol_version, .. } => {
                if protocol_version != PROTOCOL_VERSION {
                    HostResponse::Error {
                        code: "protocol-mismatch".to_owned(),
                        message: format!("expected protocol {PROTOCOL_VERSION}, got {protocol_version}"),
                    }
                } else {
                    HostResponse::Hello {
                        protocol_version: PROTOCOL_VERSION,
                        host_version: env!("CARGO_PKG_VERSION").to_owned(),
                        host_pid: std::process::id(),
                    }
                }
            }
            HostRequest::Ping => HostResponse::Pong,
            HostRequest::PaneSpawn { program, args, cwd, env, cols, rows } => {
                let mut cfg = PaneConfig::new(program, cwd);
                if let Some(board) = &board {
                    cfg = cfg.with_env(board.env());
                } else {
                    #[cfg(unix)]
                    {
                        cfg.inherit = Some(vec![("PATH".into(), "/usr/bin:/bin:/usr/sbin:/sbin".into())]);
                    }
                    #[cfg(windows)]
                    {
                        cfg = cfg.with_env(&cf_base::env::Env::from_process());
                    }
                }
                cfg.args = args;
                cfg.env = env;
                cfg.cols = cols;
                cfg.rows = rows;
                match panes.spawn(cfg) {
                    Ok(pane_id) => HostResponse::PaneSpawned { pane_id },
                    Err(e) => HostResponse::Error { code: "spawn-failed".to_owned(), message: e.to_string() },
                }
            }
            HostRequest::PaneList => HostResponse::PaneList { panes: panes.list() },
            HostRequest::PaneAttach { pane_id, since_seq } => {
                match panes.attach(&pane_id, since_seq) {
                    Some((pane, replay, rx)) => {
                        let showing = SHOWINGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                        let replay_end_seq = replay.seq;
                        let res = HostResponse::PaneAttached {
                            pane,
                            replay_base64: STANDARD.encode(replay.bytes),
                            replay_end_seq,
                            truncated: replay.truncated,
                            attach: showing,
                        };
                        // Enqueue PaneAttached BEFORE spawning forward_pane so live output chunks
                        // never overtake the attach reply on the wire.
                        if out_tx.send(WireFrame::Response { id, res }).await.is_err() {
                            panes.detach(&pane_id);
                            break;
                        }
                        let forwarder =
                            tokio::spawn(forward_pane(rx, panes.get(&pane_id), out_tx.clone(), replay_end_seq));
                        if let Some((_, before)) = attached.insert(pane_id.clone(), (showing, forwarder)) {
                            // Counted once as a client of the pane, however often it asks.
                            before.abort();
                            panes.detach(&pane_id);
                        }
                        continue;
                    }
                    None => HostResponse::Error {
                        code: "pane-not-found".to_owned(),
                        message: format!("unknown pane {pane_id}"),
                    },
                }
            }
            HostRequest::PaneDetach { pane_id, attach } => {
                // Only the showing that is named, when one is: a newer one stays.
                let named =
                    attached.get(&pane_id).is_some_and(|(shown, _)| attach.is_none_or(|ending| ending == *shown));
                if named {
                    if let Some((_, forwarder)) = attached.remove(&pane_id) {
                        forwarder.abort();
                        panes.detach(&pane_id);
                    }
                }
                HostResponse::Ok
            }
            HostRequest::PaneInput { pane_id, data_base64 } => match STANDARD.decode(data_base64) {
                Ok(bytes) => {
                    if let Some(board) = &board {
                        // Serialized through the per-pane input owner so PTY write + Telling/UnsentInput
                        // accounting commit atomically with respect to automated delivery (`ARCH-04`).
                        match board.write_person_input(&pane_id, &bytes) {
                            Ok(()) => HostResponse::Ok,
                            Err((code, message)) => HostResponse::Error { code: code.to_owned(), message },
                        }
                    } else {
                        match panes.get(&pane_id) {
                            Some(pane) => match pane.write_input(&bytes) {
                                Ok(()) => HostResponse::Ok,
                                Err(e) => {
                                    HostResponse::Error { code: "write-failed".to_owned(), message: e.to_string() }
                                }
                            },
                            None => HostResponse::Error {
                                code: "pane-not-found".to_owned(),
                                message: format!("unknown pane {pane_id}"),
                            },
                        }
                    }
                }
                Err(e) => HostResponse::Error { code: "bad-base64".to_owned(), message: e.to_string() },
            },
            HostRequest::PaneResize { pane_id, cols, rows } => {
                if let Some(board) = &board {
                    match board.resize_pane(&pane_id, cols, rows) {
                        Ok(()) => HostResponse::Ok,
                        Err((code, message)) => HostResponse::Error { code: code.to_owned(), message },
                    }
                } else {
                    match panes.get(&pane_id) {
                        Some(pane) => match pane.resize(cols, rows) {
                            Ok(()) => HostResponse::Ok,
                            Err(e) => HostResponse::Error { code: "resize-failed".to_owned(), message: e.to_string() },
                        },
                        None => HostResponse::Error {
                            code: "pane-not-found".to_owned(),
                            message: format!("unknown pane {pane_id}"),
                        },
                    }
                }
            }
            HostRequest::PaneKill { pane_id } => {
                // A client that is shown the pane is still told of its end: the task that
                // sends it the pane's output is left to say so.
                if panes.kill(&pane_id) {
                    HostResponse::Ok
                } else {
                    HostResponse::Error {
                        code: "pane-not-found".to_owned(),
                        message: format!("unknown pane {pane_id}"),
                    }
                }
            }
            HostRequest::DesktopLeaseAcquire { task_id, participant, ttl_ms } => {
                lease_waiters.retain(|h| !h.is_finished());
                let leases_clone = Arc::clone(&leases);
                let tx_clone = out_tx.clone();
                let waiter = tokio::spawn(async move {
                    let res = match leases_clone.acquire(task_id, participant, ttl_ms).await {
                        Ok((lease_id, snapshot)) => HostResponse::DesktopLeaseGranted { lease_id, snapshot },
                        Err(e) => HostResponse::Error { code: "lease-failed".to_owned(), message: e.to_string() },
                    };
                    let _ = tx_clone.send(WireFrame::Response { id, res }).await;
                });
                lease_waiters.push(waiter);
                continue;
            }
            HostRequest::DesktopLeaseRenew { lease_id, ttl_ms } => match leases.renew(&lease_id, ttl_ms) {
                Ok(snapshot) => HostResponse::DesktopLeaseStatus { snapshot },
                Err(e) => HostResponse::Error { code: "lease-renew-failed".to_owned(), message: e.to_string() },
            },
            HostRequest::DesktopLeaseRelease { lease_id } => match leases.release(&lease_id) {
                Ok(snapshot) => HostResponse::DesktopLeaseStatus { snapshot },
                Err(e) => HostResponse::Error { code: "lease-release-failed".to_owned(), message: e.to_string() },
            },
            HostRequest::DesktopLeaseForceStop => HostResponse::DesktopLeaseStatus { snapshot: leases.force_stop() },
            HostRequest::DesktopLeaseStatus => HostResponse::DesktopLeaseStatus { snapshot: leases.snapshot() },
            HostRequest::Board { member, project, call, session, op_id } => {
                let Some(board) = board.clone() else {
                    let res = HostResponse::Error {
                        code: "no-board".to_owned(),
                        message: "this host runs no board".to_owned(),
                    };
                    if out_tx.send(WireFrame::Response { id, res }).await.is_err() {
                        break;
                    }
                    continue;
                };
                // The store and the system are slow next to a keystroke: off the client's own loop.
                let tx_clone = out_tx.clone();
                tokio::spawn(async move {
                    let done = tokio::task::spawn_blocking(move || {
                        board.handle(member.as_deref(), project.as_deref(), session.as_deref(), op_id.as_deref(), call)
                    })
                    .await;
                    let res = match done {
                        Ok(Ok(reply)) => HostResponse::Board { reply: Box::new(reply) },
                        Ok(Err(e)) => HostResponse::Error { code: e.code().to_owned(), message: e.to_string() },
                        Err(e) => HostResponse::Error { code: "board-failed".to_owned(), message: e.to_string() },
                    };
                    let _ = tx_clone.send(WireFrame::Response { id, res }).await;
                });
                continue;
            }
            HostRequest::Shutdown => {
                let _ = shutdown_tx.send(true);
                let _ = out_tx.send(WireFrame::Response { id, res: HostResponse::Ok }).await;
                break;
            }
        };

        if out_tx.send(WireFrame::Response { id, res: response }).await.is_err() {
            break;
        }
    }

    for waiter in lease_waiters {
        waiter.abort();
    }
    for (pane_id, (_, forwarder)) in attached {
        forwarder.abort();
        panes.detach(&pane_id);
    }
    lease_task.abort();
    if let Some(task) = board_task {
        task.abort();
    }
    drop(out_tx);
    let _ = writer_task.await;
}
