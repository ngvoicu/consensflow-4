use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use cf_panes::{PaneConfig, PaneEvent, PaneHandle};
use cf_proto::{
    negotiate_protocol, HostErrorCode, HostEvent, HostRequest, HostResponse, SessionMode, MAX_FRAME_BYTES,
    MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, REPLAY_CHUNK_BYTES,
};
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

/// Stable per-home host identity + ephemeral per-boot metadata exchanged in `Hello` (`RM-01`).
#[derive(Debug, Clone)]
pub(crate) struct HostIdentity {
    pub host_id: String,
    pub boot_id: String,
    pub os: String,
    pub arch: String,
    pub hostname: String,
    pub home_dir: String,
    pub path_sep: String,
    pub capabilities: Vec<String>,
    pub max_frame_bytes: u64,
}

impl HostIdentity {
    fn load(identity_dir: Option<&Path>, env: &cf_base::env::Env) -> Self {
        let host_id = identity_dir.and_then(load_or_create_host_id).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let boot_id = uuid::Uuid::new_v4().to_string();
        let hostname = detect_hostname(env);
        let home_dir = env.user_home().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let path_sep = if cfg!(windows) { "\\" } else { "/" }.to_owned();
        #[allow(unused_mut)]
        let mut capabilities = vec![
            "range-negotiation".to_owned(),
            "chunked-replay".to_owned(),
            "control-priority".to_owned(),
            "op-id".to_owned(),
            "fs-browse".to_owned(),
            "login-pane".to_owned(),
            "update-readiness".to_owned(),
        ];
        #[cfg(feature = "cf3-migration")]
        capabilities.push("cf3-import".to_owned());
        Self {
            host_id,
            boot_id,
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            hostname,
            home_dir,
            path_sep,
            capabilities,
            max_frame_bytes: MAX_FRAME_BYTES as u64,
        }
    }
}

fn load_or_create_host_id(dir: &Path) -> Option<String> {
    let path = dir.join("host-id");
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let trimmed = existing.trim();
        if !trimmed.is_empty() && trimmed.len() <= 64 {
            return Some(trimmed.to_owned());
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    let _ = std::fs::create_dir_all(dir);
    let tmp = dir.join(format!("host-id.{}.tmp", std::process::id()));
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    if let Ok(mut file) = opts.open(&tmp) {
        use std::io::Write as _;
        if file.write_all(format!("{id}\n").as_bytes()).is_ok()
            && file.sync_all().is_ok()
            && std::fs::rename(&tmp, &path).is_ok()
        {
            return Some(id);
        }
        let _ = std::fs::remove_file(&tmp);
    }
    Some(id)
}

fn detect_hostname(env: &cf_base::env::Env) -> String {
    #[cfg(unix)]
    {
        let uname = rustix::system::uname();
        let name = uname.nodename().to_string_lossy().trim().to_owned();
        if !name.is_empty() {
            return name;
        }
    }
    env.text("HOSTNAME")
        .or_else(|| env.text("COMPUTERNAME"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
        .to_owned()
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

        let identity_dir = self
            .board
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().and_then(|cfg| cfg.ledger_path.parent().map(Path::to_path_buf)))
            .or_else(|| self.socket_path.parent().map(Path::to_path_buf));
        let host_env = Arc::new(
            self.board
                .lock()
                .ok()
                .and_then(|slot| slot.as_ref().map(|cfg| cfg.env.clone()))
                .unwrap_or_else(cf_base::env::Env::from_process),
        );
        let identity = Arc::new(HostIdentity::load(identity_dir.as_deref(), &host_env));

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

        let ctx = Arc::new(ClientContext {
            identity,
            host_env,
            panes: Arc::clone(&self.panes),
            leases: Arc::clone(&self.leases),
            board: board.clone(),
            shutdown_tx: self.shutdown_tx.clone(),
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
                            let ctx = Arc::clone(&ctx);
                            tokio::spawn(async move {
                                handle_client(stream, CallerPrincipal::LocalPeer { pid: peer }, ctx).await;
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
            | ErrorKind::NotConnected
            | ErrorKind::BrokenPipe
            | ErrorKind::PermissionDenied
    ) || matches!(e.raw_os_error(), Some(23 | 24)) // ENFILE / EMFILE
}

/// How long a host asks again for a lock it found held, before it takes another host to be
/// alive.
const LOCK_PATIENCE: Duration = Duration::from_millis(400);

/// The answer to a client whose protocols do not meet the host's: the host's
/// `[min_protocol, max_protocol]`, the client's, and the host's version, after the words
/// `expected protocol` that clients look for.
pub(crate) fn protocol_mismatch_message(host_version: &str, host: (u32, u32), client: (u32, u32)) -> String {
    let ((h_min, h_max), (c_min, c_max)) = (host, client);
    format!("expected protocol {h_min}..={h_max}, got {c_min}..={c_max} (host_version {host_version})")
}

/// Whether a request is the person's alone: a board call that shows no member's pass, anything
/// done to a terminal, and stopping the host or another's use of the desktop.
pub(crate) fn persons_alone(req: &HostRequest) -> bool {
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
        | HostRequest::FsRoots
        | HostRequest::FsList { .. }
        | HostRequest::FsCheck { .. }
        | HostRequest::LoginPaneSpawn { .. }
        | HostRequest::MigrationPreviewCf3 { .. }
        | HostRequest::MigrationImportCf3 { .. }
        | HostRequest::UpdateReadiness
        | HostRequest::Shutdown => true,
    }
}

/// The showings of panes this host has given, counted over all its clients: a window whose
/// connection is made anew may still send the ending of a showing it had on the old one,
/// and no showing on the new one may have that number.
static SHOWINGS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Slices a replay byte buffer into `<= REPLAY_CHUNK_BYTES` [`HostEvent::PaneReplayChunk`]
/// frames carrying exact byte offsets (`start_seq..end_seq`) (`RM-02`).
fn chunk_replay_events(pane_id: &str, attach: u64, bytes: &[u8], end_seq: u64, truncated: bool) -> Vec<HostEvent> {
    let base_seq = end_seq.saturating_sub(bytes.len() as u64);
    if bytes.is_empty() {
        return vec![HostEvent::PaneReplayChunk {
            pane_id: pane_id.to_owned(),
            attach,
            start_seq: end_seq,
            end_seq,
            data_base64: String::new(),
            done: true,
            truncated,
        }];
    }
    let chunks: Vec<&[u8]> = bytes.chunks(REPLAY_CHUNK_BYTES).collect();
    let total = chunks.len();
    let mut out = Vec::with_capacity(total);
    let mut offset = 0usize;
    for (idx, chunk) in chunks.into_iter().enumerate() {
        let start = base_seq.saturating_add(offset as u64);
        offset += chunk.len();
        let end = base_seq.saturating_add(offset as u64);
        let done = idx + 1 == total;
        out.push(HostEvent::PaneReplayChunk {
            pane_id: pane_id.to_owned(),
            attach,
            start_seq: start,
            end_seq: end,
            data_base64: STANDARD.encode(chunk),
            done,
            truncated: done && truncated,
        });
    }
    out
}

/// Sends one attached client a pane's live events across the split control (`PaneStatus`) and
/// display (`PaneOutput`, `PaneReplayChunk`, `PaneResync`, `PaneExited`) lanes (`RM-02`).
async fn forward_pane(
    mut rx: broadcast::Receiver<PaneEvent>,
    pane: Option<Arc<PaneHandle>>,
    showing: u64,
    ctrl_tx: mpsc::Sender<WireFrame>,
    disp_tx: mpsc::Sender<WireFrame>,
    initial_chunks: Vec<HostEvent>,
    mut sent_seq: u64,
) {
    for ev in initial_chunks {
        if disp_tx.send(WireFrame::Event { ev }).await.is_err() {
            return;
        }
    }
    let mut exit_sent = false;
    loop {
        match rx.recv().await {
            Ok(PaneEvent::Output { pane_id, seq, bytes }) => {
                if seq <= sent_seq {
                    continue;
                }
                let start_seq = seq.saturating_sub(bytes.len() as u64);
                sent_seq = seq;
                let ev = HostEvent::PaneOutput { pane_id, start_seq, seq, data_base64: STANDARD.encode(bytes) };
                if disp_tx.send(WireFrame::Event { ev }).await.is_err() {
                    return;
                }
            }
            Ok(PaneEvent::StatusChanged { pane_id, root, subs }) => {
                let ev = HostEvent::PaneStatus { pane_id, root_status: root, sub_statuses: subs };
                if ctrl_tx.send(WireFrame::Event { ev }).await.is_err() {
                    return;
                }
            }
            Ok(PaneEvent::Exited { pane_id, exit_code }) => {
                if exit_sent {
                    continue;
                }
                exit_sent = true;
                // Ordered on the display lane behind any buffered stdout from the exiting pane.
                let ev = HostEvent::PaneExited { pane_id, exit_code };
                if disp_tx.send(WireFrame::Event { ev }).await.is_err() {
                    return;
                }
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
                if missed.bytes.len() <= REPLAY_CHUNK_BYTES {
                    let ev = HostEvent::PaneResync {
                        pane_id: now.pane_id.clone(),
                        seq: missed.seq,
                        data_base64: STANDARD.encode(&missed.bytes),
                        truncated: missed.truncated,
                    };
                    if disp_tx.send(WireFrame::Event { ev }).await.is_err() {
                        return;
                    }
                } else {
                    for ev in chunk_replay_events(&now.pane_id, showing, &missed.bytes, missed.seq, missed.truncated) {
                        if disp_tx.send(WireFrame::Event { ev }).await.is_err() {
                            return;
                        }
                    }
                }
                let status = HostEvent::PaneStatus {
                    pane_id: now.pane_id.clone(),
                    root_status: now.root_status,
                    sub_statuses: now.sub_statuses,
                };
                if ctrl_tx.send(WireFrame::Event { ev: status }).await.is_err() {
                    return;
                }
                if !now.alive && !exit_sent {
                    exit_sent = true;
                    let ev = HostEvent::PaneExited { pane_id: now.pane_id, exit_code: now.exit_code };
                    if disp_tx.send(WireFrame::Event { ev }).await.is_err() {
                        return;
                    }
                }
            }
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
}

/// Checks whether a local connecting PID is descended from any running team member terminal.
async fn check_peer_inside_pane(
    cached: Option<bool>,
    peer: Option<u32>,
    board: Option<&Arc<BoardRuntime>>,
) -> Option<bool> {
    let (members, a_member_unknown) = board.map(|b| b.member_programs()).unwrap_or_default();
    match (cached, peer) {
        (Some(known), _) => Some(known),
        _ if members.is_empty() && !a_member_unknown => Some(false),
        (None, Some(pid)) => {
            let found =
                tokio::task::spawn_blocking(move || cf_process::tree::is_under(pid, &members)).await.unwrap_or(None);
            match found {
                Some(false) if a_member_unknown => None,
                told => told,
            }
        }
        (None, None) => None,
    }
}

struct ClientContext {
    identity: Arc<HostIdentity>,
    host_env: Arc<cf_base::env::Env>,
    panes: Arc<PaneRegistry>,
    leases: Arc<DesktopLeaseManager>,
    board: Option<Arc<BoardRuntime>>,
    shutdown_tx: watch::Sender<bool>,
}

async fn handle_client(stream: Accepted, mut principal: CallerPrincipal, ctx: Arc<ClientContext>) {
    let ClientContext { identity, host_env, panes, leases, board, shutdown_tx } = &*ctx;
    let identity = Arc::clone(identity);
    let host_env = Arc::clone(host_env);
    let panes = Arc::clone(panes);
    let leases = Arc::clone(leases);
    let board = board.clone();
    let shutdown_tx = shutdown_tx.clone();
    let mut from_a_pane: Option<bool> = match &principal {
        CallerPrincipal::RemoteDesktop { .. } => Some(false),
        CallerPrincipal::LocalPeer { .. } => None,
    };
    let peer = match &principal {
        CallerPrincipal::LocalPeer { pid } => *pid,
        CallerPrincipal::RemoteDesktop { .. } => None,
    };
    let (read_half, mut write_half) = tokio::io::split(stream);
    // Split high-priority control lane from bounded display lane (`RM-02`).
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<WireFrame>(256);
    let (disp_tx, mut disp_rx) = mpsc::channel::<WireFrame>(128);

    let writer_task = tokio::spawn(async move {
        let mut ctrl_open = true;
        let mut disp_open = true;
        loop {
            let frame = tokio::select! {
                biased;
                ctrl = ctrl_rx.recv(), if ctrl_open => match ctrl {
                    Some(frame) => frame,
                    None => {
                        ctrl_open = false;
                        if !disp_open {
                            break;
                        }
                        continue;
                    }
                },
                disp = disp_rx.recv(), if disp_open => match disp {
                    Some(frame) => frame,
                    None => {
                        disp_open = false;
                        if !ctrl_open {
                            break;
                        }
                        continue;
                    }
                },
            };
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
    let lease_out = ctrl_tx.clone();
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
        let out = ctrl_tx.clone();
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

    let mut attached: HashMap<String, (u64, tokio::task::JoinHandle<()>)> = HashMap::new();
    let mut lease_waiters: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    let mut reader = BufReader::new(read_half);
    let mut line_buf = Vec::new();
    let mut stopping = shutdown_tx.subscribe();
    let mut hello_ok = false;
    let mut hello_seen = false;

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
                    code: HostErrorCode::FrameTooLarge.as_str().to_owned(),
                    message: format!("IPC frame exceeded {} bytes", wire::MAX_REQUEST_LINE_BYTES),
                };
                let _ = ctrl_tx.send(WireFrame::Response { id: 0, res }).await;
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
                        code: HostErrorCode::InvalidFrame.as_str().to_owned(),
                        message: format!("malformed request frame: {err}"),
                    };
                    if ctrl_tx.send(WireFrame::Response { id, res }).await.is_err() {
                        break;
                    }
                    continue;
                }
                break;
            }
        }) else {
            continue;
        };

        // Enforce mandatory `Hello` as the first frame (`RM-01`). `Shutdown` is also permitted
        // after a mismatched `Hello` so `cf4 host stop` can stop an incompatible host cleanly.
        let allowed_before_hello =
            matches!(req, HostRequest::Hello { .. }) || (hello_seen && matches!(req, HostRequest::Shutdown));
        if !hello_ok && !allowed_before_hello {
            let res = HostResponse::Error {
                code: HostErrorCode::HandshakeRequired.as_str().to_owned(),
                message: "hello handshake is required as the first request".to_owned(),
            };
            if ctrl_tx.send(WireFrame::Response { id, res }).await.is_err() {
                break;
            }
            continue;
        }

        // What only the person may ask is refused when it comes from inside a member's
        // terminal: there, no pass means the agent lost its pass, not that it is the person.
        // It is refused too when the board cannot tell where it comes from.
        if persons_alone(&req) && from_a_pane != Some(false) {
            let inside = check_peer_inside_pane(from_a_pane, peer, board.as_ref()).await;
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
                let res = HostResponse::Error {
                    code: HostErrorCode::NotAllowed.as_str().to_owned(),
                    message: message.to_owned(),
                };
                if ctrl_tx.send(WireFrame::Response { id, res }).await.is_err() {
                    break;
                }
                continue;
            }
        }

        let response = match req {
            HostRequest::Hello { protocol_version, min_protocol, max_protocol, session_mode, client_name, .. } => {
                hello_seen = true;
                let c_min = min_protocol.unwrap_or(protocol_version);
                let c_max = max_protocol.unwrap_or(protocol_version);
                if let Some(negotiated) = negotiate_protocol(c_min, c_max, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION) {
                    let mut mode_denied: Option<String> = None;
                    if matches!(session_mode, Some(SessionMode::RemoteDesktop)) {
                        let inside = check_peer_inside_pane(from_a_pane, peer, board.as_ref()).await;
                        if let Some(known) = inside {
                            from_a_pane = Some(known);
                        }
                        if inside != Some(false) {
                            mode_denied = Some(
                                "remote desktop session mode is refused from inside a team member's terminal \
                                 or an indeterminate peer"
                                    .to_owned(),
                            );
                        } else {
                            let session_id = uuid::Uuid::new_v4().to_string();
                            tracing::info!(%session_id, %client_name, "authenticated RemoteDesktop session");
                            principal = CallerPrincipal::RemoteDesktop { session_id };
                        }
                    }
                    if let Some(message) = mode_denied {
                        HostResponse::Error { code: HostErrorCode::NotAllowed.as_str().to_owned(), message }
                    } else {
                        hello_ok = true;
                        HostResponse::Hello {
                            protocol_version: negotiated,
                            min_protocol: MIN_PROTOCOL_VERSION,
                            max_protocol: PROTOCOL_VERSION,
                            host_id: identity.host_id.clone(),
                            boot_id: identity.boot_id.clone(),
                            host_version: env!("CARGO_PKG_VERSION").to_owned(),
                            host_pid: std::process::id(),
                            os: identity.os.clone(),
                            arch: identity.arch.clone(),
                            hostname: identity.hostname.clone(),
                            home_dir: identity.home_dir.clone(),
                            path_sep: identity.path_sep.clone(),
                            capabilities: identity.capabilities.clone(),
                            max_frame_bytes: identity.max_frame_bytes,
                        }
                    }
                } else {
                    HostResponse::Error {
                        code: HostErrorCode::ProtocolMismatch.as_str().to_owned(),
                        message: protocol_mismatch_message(
                            env!("CARGO_PKG_VERSION"),
                            (MIN_PROTOCOL_VERSION, PROTOCOL_VERSION),
                            (c_min, c_max),
                        ),
                    }
                }
            }
            HostRequest::Ping => HostResponse::Pong,
            HostRequest::PaneSpawn { program, args, cwd, env, cols, rows } => {
                let mut cfg = PaneConfig::new(program, cwd).with_env(&host_env);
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
                    Err(e) => HostResponse::Error {
                        code: HostErrorCode::SpawnFailed.as_str().to_owned(),
                        message: e.to_string(),
                    },
                }
            }
            HostRequest::PaneList => HostResponse::PaneList { panes: panes.list() },
            HostRequest::PaneAttach { pane_id, since_seq } => match panes.attach(&pane_id, since_seq) {
                Some((pane, replay, rx)) => {
                    let showing = SHOWINGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    let replay_end_seq = replay.seq;
                    let (replay_base64, replay_chunked, initial_chunks) = if replay.bytes.len() <= REPLAY_CHUNK_BYTES {
                        (STANDARD.encode(replay.bytes), false, Vec::new())
                    } else {
                        let chunks =
                            chunk_replay_events(&pane_id, showing, &replay.bytes, replay_end_seq, replay.truncated);
                        (String::new(), true, chunks)
                    };
                    let res = HostResponse::PaneAttached {
                        pane,
                        replay_base64,
                        replay_end_seq,
                        truncated: replay.truncated,
                        attach: showing,
                        replay_chunked,
                    };
                    // Enqueue PaneAttached on the high-priority control lane BEFORE spawning
                    // forward_pane so replay chunks and live output never overtake it on the wire.
                    if ctrl_tx.send(WireFrame::Response { id, res }).await.is_err() {
                        panes.detach(&pane_id);
                        break;
                    }
                    let forwarder = tokio::spawn(forward_pane(
                        rx,
                        panes.get(&pane_id),
                        showing,
                        ctrl_tx.clone(),
                        disp_tx.clone(),
                        initial_chunks,
                        replay_end_seq,
                    ));
                    if let Some((_, before)) = attached.insert(pane_id.clone(), (showing, forwarder)) {
                        // Counted once as a client of the pane, however often it asks.
                        before.abort();
                        panes.detach(&pane_id);
                    }
                    continue;
                }
                None => HostResponse::Error {
                    code: HostErrorCode::PaneNotFound.as_str().to_owned(),
                    message: format!("unknown pane {pane_id}"),
                },
            },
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
                                Err(e) => HostResponse::Error {
                                    code: HostErrorCode::WriteFailed.as_str().to_owned(),
                                    message: e.to_string(),
                                },
                            },
                            None => HostResponse::Error {
                                code: HostErrorCode::PaneNotFound.as_str().to_owned(),
                                message: format!("unknown pane {pane_id}"),
                            },
                        }
                    }
                }
                Err(e) => {
                    HostResponse::Error { code: HostErrorCode::BadBase64.as_str().to_owned(), message: e.to_string() }
                }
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
                            Err(e) => HostResponse::Error {
                                code: HostErrorCode::ResizeFailed.as_str().to_owned(),
                                message: e.to_string(),
                            },
                        },
                        None => HostResponse::Error {
                            code: HostErrorCode::PaneNotFound.as_str().to_owned(),
                            message: format!("unknown pane {pane_id}"),
                        },
                    }
                }
            }
            HostRequest::PaneKill { pane_id } => {
                if panes.kill(&pane_id) {
                    HostResponse::Ok
                } else {
                    HostResponse::Error {
                        code: HostErrorCode::PaneNotFound.as_str().to_owned(),
                        message: format!("unknown pane {pane_id}"),
                    }
                }
            }
            HostRequest::DesktopLeaseAcquire { task_id, participant, ttl_ms } => {
                lease_waiters.retain(|h| !h.is_finished());
                let leases_clone = Arc::clone(&leases);
                let tx_clone = ctrl_tx.clone();
                let waiter = tokio::spawn(async move {
                    let res = match leases_clone.acquire(task_id, participant, ttl_ms).await {
                        Ok((lease_id, snapshot)) => HostResponse::DesktopLeaseGranted { lease_id, snapshot },
                        Err(e) => HostResponse::Error {
                            code: HostErrorCode::LeaseFailed.as_str().to_owned(),
                            message: e.to_string(),
                        },
                    };
                    let _ = tx_clone.send(WireFrame::Response { id, res }).await;
                });
                lease_waiters.push(waiter);
                continue;
            }
            HostRequest::DesktopLeaseRenew { lease_id, ttl_ms } => match leases.renew(&lease_id, ttl_ms) {
                Ok(snapshot) => HostResponse::DesktopLeaseStatus { snapshot },
                Err(e) => HostResponse::Error {
                    code: HostErrorCode::LeaseRenewFailed.as_str().to_owned(),
                    message: e.to_string(),
                },
            },
            HostRequest::DesktopLeaseRelease { lease_id } => match leases.release(&lease_id) {
                Ok(snapshot) => HostResponse::DesktopLeaseStatus { snapshot },
                Err(e) => HostResponse::Error {
                    code: HostErrorCode::LeaseReleaseFailed.as_str().to_owned(),
                    message: e.to_string(),
                },
            },
            HostRequest::DesktopLeaseForceStop => HostResponse::DesktopLeaseStatus { snapshot: leases.force_stop() },
            HostRequest::DesktopLeaseStatus => HostResponse::DesktopLeaseStatus { snapshot: leases.snapshot() },
            HostRequest::Board { member, project, call, session, op_id } => {
                let Some(board) = board.clone() else {
                    let res = HostResponse::Error {
                        code: HostErrorCode::NoBoard.as_str().to_owned(),
                        message: "this host runs no board".to_owned(),
                    };
                    if ctrl_tx.send(WireFrame::Response { id, res }).await.is_err() {
                        break;
                    }
                    continue;
                };
                // The store and the system are slow next to a keystroke: off the client's own loop.
                let tx_clone = ctrl_tx.clone();
                tokio::spawn(async move {
                    let done = tokio::task::spawn_blocking(move || {
                        board.handle(member.as_deref(), project.as_deref(), session.as_deref(), op_id.as_deref(), call)
                    })
                    .await;
                    let res = match done {
                        Ok(Ok(reply)) => HostResponse::Board { reply: Box::new(reply) },
                        Ok(Err(e)) => HostResponse::Error { code: e.code().to_owned(), message: e.to_string() },
                        Err(e) => HostResponse::Error {
                            code: HostErrorCode::BoardFailed.as_str().to_owned(),
                            message: e.to_string(),
                        },
                    };
                    let _ = tx_clone.send(WireFrame::Response { id, res }).await;
                });
                continue;
            }
            HostRequest::FsRoots => {
                let env = Arc::clone(&host_env);
                let tx_clone = ctrl_tx.clone();
                tokio::spawn(async move {
                    let res =
                        tokio::task::spawn_blocking(move || crate::fs::fs_roots(&env)).await.unwrap_or_else(|e| {
                            HostResponse::Error {
                                code: HostErrorCode::FsError.as_str().to_owned(),
                                message: e.to_string(),
                            }
                        });
                    let _ = tx_clone.send(WireFrame::Response { id, res }).await;
                });
                continue;
            }
            HostRequest::FsList { path, cursor, limit } => {
                let env = Arc::clone(&host_env);
                let tx_clone = ctrl_tx.clone();
                tokio::spawn(async move {
                    let res = tokio::task::spawn_blocking(move || crate::fs::fs_list(&env, &path, cursor, limit))
                        .await
                        .unwrap_or_else(|e| HostResponse::Error {
                            code: HostErrorCode::FsError.as_str().to_owned(),
                            message: e.to_string(),
                        });
                    let _ = tx_clone.send(WireFrame::Response { id, res }).await;
                });
                continue;
            }
            HostRequest::FsCheck { path } => {
                let env = Arc::clone(&host_env);
                let tx_clone = ctrl_tx.clone();
                tokio::spawn(async move {
                    let res = tokio::task::spawn_blocking(move || crate::fs::fs_check(&env, &path))
                        .await
                        .unwrap_or_else(|e| HostResponse::Error {
                            code: HostErrorCode::FsError.as_str().to_owned(),
                            message: e.to_string(),
                        });
                    let _ = tx_clone.send(WireFrame::Response { id, res }).await;
                });
                continue;
            }
            HostRequest::LoginPaneSpawn { harness, cols, rows } => {
                // Private ephemeral login PTY: never linked to the board, ledger, or history (`RM-08`).
                let Some((program, args)) = crate::readiness::login_command_for(&harness) else {
                    let res = HostResponse::Error {
                        code: HostErrorCode::SpawnFailed.as_str().to_owned(),
                        message: format!("unknown harness {harness:?} for login terminal"),
                    };
                    if ctrl_tx.send(WireFrame::Response { id, res }).await.is_err() {
                        break;
                    }
                    continue;
                };
                let resolved = crate::found::program(&host_env, program)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| program.to_owned());
                let cwd = host_env.user_home().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| {
                    if cfg!(windows) {
                        r"C:\".to_owned()
                    } else {
                        "/".to_owned()
                    }
                });
                let mut cfg = PaneConfig::new(resolved, cwd).with_env(&host_env);
                cfg.args = args.iter().map(|s| (*s).to_owned()).collect();
                cfg.cols = cols.max(20);
                cfg.rows = rows.max(5);
                match panes.spawn(cfg) {
                    Ok(pane_id) => {
                        tracing::info!(%harness, %pane_id, "spawned private login terminal");
                        HostResponse::PaneSpawned { pane_id }
                    }
                    Err(e) => HostResponse::Error {
                        code: HostErrorCode::SpawnFailed.as_str().to_owned(),
                        message: e.to_string(),
                    },
                }
            }
            HostRequest::MigrationPreviewCf3 { db_path } => {
                #[cfg(feature = "cf3-migration")]
                {
                    let env = Arc::clone(&host_env);
                    let board_opt = board.clone();
                    let tx_clone = ctrl_tx.clone();
                    tokio::spawn(async move {
                        let res = tokio::task::spawn_blocking(move || {
                            let resolved = match resolve_cf3_db_path(&env, db_path.as_deref()) {
                                Ok(p) => p,
                                Err(msg) => {
                                    return HostResponse::Error {
                                        code: HostErrorCode::FsError.as_str().to_owned(),
                                        message: msg,
                                    };
                                }
                            };
                            let existing_dirs =
                                board_opt.as_ref().and_then(|b| b.existing_project_dirs().ok()).unwrap_or_default();
                            match cf3_import::plan_import(&resolved, &existing_dirs) {
                                Ok(plan) => HostResponse::MigrationPreviewCf3 {
                                    db_path: plan.db_path.to_string_lossy().into_owned(),
                                    projects: plan.projects.into_iter().map(|p| p.preview).collect(),
                                },
                                Err(e) => HostResponse::Error {
                                    code: HostErrorCode::FsError.as_str().to_owned(),
                                    message: e.to_string(),
                                },
                            }
                        })
                        .await
                        .unwrap_or_else(|e| HostResponse::Error {
                            code: HostErrorCode::BoardFailed.as_str().to_owned(),
                            message: e.to_string(),
                        });
                        let _ = tx_clone.send(WireFrame::Response { id, res }).await;
                    });
                    continue;
                }
                #[cfg(not(feature = "cf3-migration"))]
                {
                    let _ = db_path;
                    HostResponse::Error {
                        code: HostErrorCode::NotAllowed.as_str().to_owned(),
                        message: "CF3 migration is not enabled in this host build".to_owned(),
                    }
                }
            }
            HostRequest::MigrationImportCf3 { db_path, project_dirs } => {
                #[cfg(feature = "cf3-migration")]
                {
                    let Some(board_rt) = board.clone() else {
                        let res = HostResponse::Error {
                            code: HostErrorCode::NoBoard.as_str().to_owned(),
                            message: "this host runs no board".to_owned(),
                        };
                        if ctrl_tx.send(WireFrame::Response { id, res }).await.is_err() {
                            break;
                        }
                        continue;
                    };
                    let env = Arc::clone(&host_env);
                    let tx_clone = ctrl_tx.clone();
                    tokio::spawn(async move {
                        let res = tokio::task::spawn_blocking(move || {
                            let resolved = match resolve_cf3_db_path(&env, db_path.as_deref()) {
                                Ok(p) => p,
                                Err(msg) => {
                                    return HostResponse::Error {
                                        code: HostErrorCode::FsError.as_str().to_owned(),
                                        message: msg,
                                    };
                                }
                            };
                            let existing_dirs = board_rt.existing_project_dirs().unwrap_or_default();
                            let plan = match cf3_import::plan_import(&resolved, &existing_dirs) {
                                Ok(plan) => plan,
                                Err(e) => {
                                    return HostResponse::Error {
                                        code: HostErrorCode::FsError.as_str().to_owned(),
                                        message: e.to_string(),
                                    };
                                }
                            };
                            let filter_keys: std::collections::HashSet<String> = project_dirs
                                .iter()
                                .map(|d| {
                                    cf_base::paths::canonical(Path::new(d))
                                        .unwrap_or_else(|_| PathBuf::from(d))
                                        .to_string_lossy()
                                        .into_owned()
                                })
                                .collect();
                            let mut imported = Vec::new();
                            let mut skipped = Vec::new();
                            for planned in plan.projects {
                                let preview = planned.preview;
                                if !filter_keys.is_empty() {
                                    let key = cf_base::paths::canonical(Path::new(&preview.dir))
                                        .unwrap_or_else(|_| PathBuf::from(&preview.dir))
                                        .to_string_lossy()
                                        .into_owned();
                                    if !filter_keys.contains(&key) && !filter_keys.contains(&preview.dir) {
                                        continue;
                                    }
                                }
                                if !preview.importable {
                                    let reason = if preview.already_exists {
                                        "already exists in CF4".to_owned()
                                    } else if !preview.dir_exists {
                                        "project folder does not exist on disk".to_owned()
                                    } else {
                                        preview
                                            .warnings
                                            .last()
                                            .cloned()
                                            .unwrap_or_else(|| "project is not importable".to_owned())
                                    };
                                    skipped.push(cf_proto::Cf3SkippedProject {
                                        cf3_id: preview.cf3_id,
                                        name: preview.name,
                                        dir: preview.dir,
                                        reason,
                                    });
                                    continue;
                                }
                                match board_rt.import_paused_project(
                                    &preview.dir,
                                    &preview.name,
                                    preview.description.as_deref(),
                                    &planned.specs,
                                    planned.project_specs.as_ref(),
                                ) {
                                    Ok((proj, members_imported)) => {
                                        imported.push(cf_proto::Cf3ImportedProject {
                                            cf3_id: preview.cf3_id,
                                            slug: proj.slug,
                                            name: proj.name,
                                            dir: proj.dir,
                                            members_imported,
                                            warnings: preview.warnings,
                                        });
                                    }
                                    Err(e) => {
                                        skipped.push(cf_proto::Cf3SkippedProject {
                                            cf3_id: preview.cf3_id,
                                            name: preview.name,
                                            dir: preview.dir,
                                            reason: e.to_string(),
                                        });
                                    }
                                }
                            }
                            HostResponse::MigrationImportCf3 { imported, skipped }
                        })
                        .await
                        .unwrap_or_else(|e| HostResponse::Error {
                            code: HostErrorCode::BoardFailed.as_str().to_owned(),
                            message: e.to_string(),
                        });
                        let _ = tx_clone.send(WireFrame::Response { id, res }).await;
                    });
                    continue;
                }
                #[cfg(not(feature = "cf3-migration"))]
                {
                    let _ = (db_path, project_dirs);
                    HostResponse::Error {
                        code: HostErrorCode::NotAllowed.as_str().to_owned(),
                        message: "CF3 migration is not enabled in this host build".to_owned(),
                    }
                }
            }
            HostRequest::UpdateReadiness => {
                let Some(board) = board.clone() else {
                    // A host with no board runs no agents: nothing a restart would cut.
                    let res = HostResponse::UpdateReadiness {
                        active_turns: 0,
                        blockers: Vec::new(),
                        open_projects: Vec::new(),
                    };
                    if ctrl_tx.send(WireFrame::Response { id, res }).await.is_err() {
                        break;
                    }
                    continue;
                };
                let tx_clone = ctrl_tx.clone();
                tokio::spawn(async move {
                    let res = match tokio::task::spawn_blocking(move || board.update_readiness()).await {
                        Ok(Ok(ready)) => HostResponse::UpdateReadiness {
                            active_turns: ready.active_turns,
                            blockers: ready.blockers,
                            open_projects: ready.open_projects,
                        },
                        Ok(Err(e)) => HostResponse::Error { code: e.code().to_owned(), message: e.to_string() },
                        Err(e) => HostResponse::Error {
                            code: HostErrorCode::BoardFailed.as_str().to_owned(),
                            message: e.to_string(),
                        },
                    };
                    let _ = tx_clone.send(WireFrame::Response { id, res }).await;
                });
                continue;
            }
            HostRequest::Shutdown => {
                let _ = shutdown_tx.send(true);
                let _ = ctrl_tx.send(WireFrame::Response { id, res: HostResponse::Ok }).await;
                break;
            }
        };

        if ctrl_tx.send(WireFrame::Response { id, res: response }).await.is_err() {
            break;
        }
    }

    let _ = &principal;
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
    drop(ctrl_tx);
    drop(disp_tx);
    let _ = writer_task.await;
}

#[cfg(feature = "cf3-migration")]
fn resolve_cf3_db_path(env: &cf_base::env::Env, raw: Option<&str>) -> Result<PathBuf, String> {
    let home = env.user_home();
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(given) => Ok(cf_base::paths::from_home(given, home.as_deref()).unwrap_or_else(|| PathBuf::from(given))),
        None => {
            let home = home
                .ok_or_else(|| "cannot locate home directory for default ~/.consensflow/consensflow.db".to_owned())?;
            Ok(cf3_import::default_db_path(&home))
        }
    }
}
