use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use cf_panes::{PaneConfig, PaneEvent, PaneHandle};
use cf_proto::host::{
    BROWSER_USE_CAPABILITY, COMPUTER_USE_CAPABILITY, COMPUTER_USE_EXTENDED_CAPABILITY, HOST_CAPABILITIES_CAPABILITY,
    MEMBER_MCP_CAPABILITY, NATIVE_SPECS_CAPABILITY, PROJECT_ARCHIVE_CAPABILITY, PROJECT_MEMORY_CAPABILITY,
    TASK_CHECKS_CAPABILITY, TASK_SPEC_LINKS_CAPABILITY,
};
use cf_proto::{
    negotiate_protocol, BoardCall, HostErrorCode, HostEvent, HostRequest, HostResponse, SessionMode, MAX_FRAME_BYTES,
    MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, REPLAY_CHUNK_BYTES,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, watch};

use crate::board::{agent_reads_reply, BoardConfig, BoardRuntime, LinkConn};
use crate::desktop::{DesktopCallOutcome, DesktopService};
use crate::lease::LEASE_REAP_INTERVAL;
use crate::registry::PaneRegistry;
use crate::wire::{self, Accepted, LineRead, Listener};

mod member;
#[cfg(all(test, unix))]
pub(crate) use member::board_refusal;

/// The client's name can restrict the line before Bind. It never authenticates a caller.
pub(crate) const MEMBER_CLIENT: &str = "cf4 mcp member";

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

#[derive(Clone, Serialize, Deserialize)]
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

// The payload can include a grant, a launch environment, a private path or a board reply.
impl std::fmt::Debug for WireFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Request { id, .. } => f.debug_struct("Request").field("id", id).finish_non_exhaustive(),
            Self::Response { id, .. } => f.debug_struct("Response").field("id", id).finish_non_exhaustive(),
            Self::Event { .. } => f.debug_struct("Event").finish_non_exhaustive(),
        }
    }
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
        // Every host of Protocol 31 has those up to `consensus-group`. They stay advertised until the
        // next protocol for the clients of `alpha.52`-`alpha.57`, which still look for them.
        let capabilities = vec![
            "range-negotiation".to_owned(),
            "chunked-replay".to_owned(),
            "control-priority".to_owned(),
            "op-id".to_owned(),
            "fs-browse".to_owned(),
            "login-pane".to_owned(),
            "update-readiness".to_owned(),
            "global-rules".to_owned(),
            "question-dismiss".to_owned(),
            "message-revise".to_owned(),
            "task-outcomes".to_owned(),
            PROJECT_ARCHIVE_CAPABILITY.to_owned(),
            cf_proto::CONTINUE_SESSION_ID_CAPABILITY.to_owned(),
            MEMBER_MCP_CAPABILITY.to_owned(),
            PROJECT_MEMORY_CAPABILITY.to_owned(),
            TASK_CHECKS_CAPABILITY.to_owned(),
            TASK_SPEC_LINKS_CAPABILITY.to_owned(),
            HOST_CAPABILITIES_CAPABILITY.to_owned(),
            cf_proto::QUOTA_THRESHOLDS_CAPABILITY.to_owned(),
            BROWSER_USE_CAPABILITY.to_owned(),
            COMPUTER_USE_CAPABILITY.to_owned(),
            COMPUTER_USE_EXTENDED_CAPABILITY.to_owned(),
            NATIVE_SPECS_CAPABILITY.to_owned(),
            cf_proto::CONSENSUS_GROUP_CAPABILITY.to_owned(),
            cf_proto::CONSENSUS_SEARCH_CAPABILITY.to_owned(),
            cf_proto::ROUTINES_CAPABILITY.to_owned(),
            cf_proto::ROUTINE_DRAFT_CAPABILITY.to_owned(),
            cf_proto::ROUTINE_ON_DEMAND_CAPABILITY.to_owned(),
            cf_proto::PROJECT_THREADS_CAPABILITY.to_owned(),
        ];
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

/// The connections one host has open, for a test to break the one a process of its own has to
/// it: the client sees its line end, and the host a client gone. Only in `fault-inject` builds,
/// and there only of a host that was asked for them ([`HostServer::open_lines`]).
#[cfg(all(unix, feature = "fault-inject"))]
#[derive(Clone, Default)]
pub struct OpenLines(Arc<std::sync::Mutex<Vec<OpenLine>>>);

#[cfg(all(unix, feature = "fault-inject"))]
struct OpenLine {
    peer: u32,
    /// The host's end. Held by the client's own task, and by nothing that outlives it.
    socket: std::sync::Weak<std::os::unix::net::UnixStream>,
    over: tokio::sync::oneshot::Receiver<()>,
}

#[cfg(all(unix, feature = "fault-inject"))]
impl OpenLines {
    /// Notes a connection as it is taken, and forgets those that are over. What it gives is kept
    /// until the host is done with it.
    fn opened(&self, stream: &Accepted, peer: Option<u32>) -> Option<impl Send> {
        use std::os::fd::AsFd as _;
        let peer = peer?;
        let socket = Arc::new(std::os::unix::net::UnixStream::from(stream.as_fd().try_clone_to_owned().ok()?));
        let (done, over) = tokio::sync::oneshot::channel::<()>();
        let mut open = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        open.retain(|line| line.socket.strong_count() > 0);
        open.push(OpenLine { peer, socket: Arc::downgrade(&socket), over });
        Some((socket, done))
    }

    /// Breaks the one connection process `peer` has open, and comes back once the host has
    /// cleaned up after it and let it go. False, with nothing broken, unless it has exactly one.
    pub async fn cut(&self, peer: u32) -> bool {
        let over = {
            let mut open = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            open.retain(|line| line.socket.strong_count() > 0);
            let mut of_peer = open.iter().enumerate().filter(|(_, line)| line.peer == peer).map(|(at, _)| at);
            let (Some(at), None) = (of_peer.next(), of_peer.next()) else { return false };
            let line = open.swap_remove(at);
            let broken = line.socket.upgrade().is_some_and(|socket| socket.shutdown(std::net::Shutdown::Both).is_ok());
            if !broken {
                return false;
            }
            line.over
        };
        // Nothing is ever sent: it ends as the client's task does.
        let _ = over.await;
        true
    }
}

pub struct HostServer {
    socket_path: PathBuf,
    panes: Arc<PaneRegistry>,
    desktop: Arc<DesktopService>,
    browser: Arc<crate::browser::BrowserService>,
    shutdown_tx: watch::Sender<bool>,
    /// Kept alive from construction so `shutdown_handle().send(true)` never fails or drops the
    /// signal if called before or during `HostServer::run` startup.
    shutdown_rx: watch::Receiver<bool>,
    /// Taken by [`Self::run`], so that it closes however that ends.
    bound_tx: std::sync::Mutex<Option<watch::Sender<bool>>>,
    bound_rx: watch::Receiver<bool>,
    board: std::sync::Mutex<Option<BoardConfig>>,
    /// Empty, and nothing noted, until a test asks for it.
    #[cfg(all(unix, feature = "fault-inject"))]
    open_lines: std::sync::OnceLock<OpenLines>,
}

impl HostServer {
    pub fn new(socket_path: impl AsRef<Path>) -> Self {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (bound_tx, bound_rx) = watch::channel(false);
        let desktop = Arc::new(DesktopService::new());
        let browser = Arc::new(crate::browser::BrowserService::new());
        desktop.set_browser(&browser);
        Self {
            socket_path: socket_path.as_ref().to_path_buf(),
            panes: Arc::new(PaneRegistry::new()),
            desktop,
            browser,
            shutdown_tx,
            shutdown_rx,
            bound_tx: std::sync::Mutex::new(Some(bound_tx)),
            bound_rx,
            board: std::sync::Mutex::new(None),
            #[cfg(all(unix, feature = "fault-inject"))]
            open_lines: std::sync::OnceLock::new(),
        }
    }

    /// Has this host, and no other, note each connection it takes from now on.
    #[cfg(all(unix, feature = "fault-inject"))]
    pub fn open_lines(&self) -> OpenLines {
        self.open_lines.get_or_init(OpenLines::default).clone()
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

    /// Becomes true once [`Self::run`] has bound the socket and opened its board: a client that
    /// connects from then on is answered. Closes without that where the host ends first.
    pub fn bound(&self) -> watch::Receiver<bool> {
        self.bound_rx.clone()
    }

    /// Gives this host an explicit shared [`crate::browser::BrowserService`] (otherwise a default
    /// service is created).
    pub fn with_browser(mut self, browser: Arc<crate::browser::BrowserService>) -> Self {
        self.desktop.set_browser(&browser);
        self.browser = browser;
        self
    }

    pub fn browser(&self) -> Arc<crate::browser::BrowserService> {
        Arc::clone(&self.browser)
    }

    /// Gives this host an explicit shared [`DesktopService`] (otherwise a default service is
    /// created).
    pub fn with_desktop(mut self, desktop: Arc<DesktopService>) -> Self {
        desktop.set_browser(&self.browser);
        self.desktop = desktop;
        self
    }

    pub fn desktop(&self) -> Arc<DesktopService> {
        Arc::clone(&self.desktop)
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
        let bound_tx = self.bound_tx.lock().ok().and_then(|mut slot| slot.take());
        // Subscribe before startup (cloning the receiver kept from `new`) so a shutdown sent
        // before or during startup is never dropped or missed.
        let mut shutdown_rx = self.shutdown_rx.clone();
        if *shutdown_rx.borrow() {
            return Ok(());
        }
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
        if *shutdown_rx.borrow() {
            return Ok(());
        }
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
        self.desktop.seed_identity(&identity.host_id, &identity.boot_id, &identity.hostname);
        self.browser.seed_host_identity(&identity.os, &identity.hostname);
        let _ = self.desktop.reconcile_on_open(&host_env);

        let board = if *shutdown_rx.borrow() {
            None
        } else {
            match self.board.lock().ok().and_then(|mut slot| slot.take()) {
                Some(config) => {
                    let runtime = BoardRuntime::open(
                        config,
                        &self.socket_path,
                        Arc::clone(&self.panes),
                        Arc::clone(&self.browser),
                        Arc::clone(&self.desktop),
                        tokio::runtime::Handle::current(),
                    )
                    .map_err(|e| ServerError::Board(e.to_string()))?;
                    tokio::spawn(Arc::clone(&runtime).monitor_quota(self.shutdown_tx.subscribe()));
                    tokio::spawn(Arc::clone(&runtime).run(self.shutdown_tx.subscribe()));
                    Some(runtime)
                }
                None => None,
            }
        };

        let reaper = (!*shutdown_rx.borrow()).then(|| {
            let desktop_reaper = Arc::clone(&self.desktop);
            let mut reaper_shutdown = self.shutdown_tx.subscribe();
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(LEASE_REAP_INTERVAL);
                loop {
                    tokio::select! {
                        _ = ticker.tick() => {
                            let _ = desktop_reaper.controller().expire_stale().await;
                            let _ = desktop_reaper.check_session_liveness().await;
                        }
                        _ = wait_shutdown(&mut reaper_shutdown) => break,
                    }
                }
            })
        });

        let ctx = Arc::new(ClientContext {
            identity,
            host_env,
            panes: Arc::clone(&self.panes),
            desktop: Arc::clone(&self.desktop),
            browser: Arc::clone(&self.browser),
            board: board.clone(),
            shutdown_tx: self.shutdown_tx.clone(),
        });

        if let Some(bound_tx) = bound_tx.filter(|_| !*shutdown_rx.borrow()) {
            bound_tx.send_replace(true);
        }
        while !*shutdown_rx.borrow() {
            tokio::select! {
                biased;
                _ = wait_shutdown(&mut shutdown_rx) => break,
                accept_res = listener.accept() => {
                    match accept_res {
                        Ok((stream, peer)) => {
                            let ctx = Arc::clone(&ctx);
                            #[cfg(all(unix, feature = "fault-inject"))]
                            let open = self.open_lines.get().and_then(|lines| lines.opened(&stream, peer));
                            tokio::spawn(async move {
                                #[cfg(all(unix, feature = "fault-inject"))]
                                let _open = open;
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

        if let Some(reaper) = reaper {
            reaper.abort();
        }
        // Close desktop admissions and drain/confirm active desktop workers BEFORE panes are killed (`BCU-09`).
        let _ = self.desktop.shutdown_drain().await;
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

/// Resolves once `rx` observes `true` (immediately if already set) or its sender closes,
/// dropping the non-`Send` watch guard before returning so callers can `.await` in `select!` arms.
async fn wait_shutdown(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|&stopped| stopped).await;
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
        | HostRequest::MemberMcpBind { .. }
        | HostRequest::MemberMcpReady
        | HostRequest::Ping => false,
        HostRequest::PaneSpawn { .. }
        | HostRequest::PaneList
        | HostRequest::PaneAttach { .. }
        | HostRequest::PaneDetach { .. }
        | HostRequest::PaneInput { .. }
        | HostRequest::PaneResize { .. }
        | HostRequest::PaneKill { .. }
        | HostRequest::DesktopLeaseStatus
        | HostRequest::DesktopLeaseForceStop { .. }
        | HostRequest::DesktopSuperviseArm { .. }
        | HostRequest::DesktopSuperviseRenew { .. }
        | HostRequest::FsRoots
        | HostRequest::FsList { .. }
        | HostRequest::FsCheck { .. }
        | HostRequest::LoginPaneSpawn { .. }
        | HostRequest::UpdateReadiness
        | HostRequest::QuotaStatusGet
        | HostRequest::QuotaThresholdSet { .. }
        | HostRequest::QuotaRefresh { .. }
        | HostRequest::HostCapabilitiesGet
        | HostRequest::HostCapabilitiesSet { .. }
        | HostRequest::HostCapabilitiesVerify
        | HostRequest::HostBrowserProvision
        | HostRequest::BrowserAuthStatus
        | HostRequest::BrowserAuthOpen { .. }
        | HostRequest::BrowserAuthResume
        | HostRequest::BrowserAuthStop
        | HostRequest::BrowserAuthClear
        | HostRequest::BrowserLoginDismiss { .. }
        | HostRequest::BrowserViewerStart { .. }
        | HostRequest::BrowserViewerInput { .. }
        | HostRequest::BrowserViewerStop { .. }
        | HostRequest::Shutdown => true,
    }
}

/// The showings of panes this host has given, counted over all its clients: a window whose
/// connection is made anew may still send the ending of a showing it had on the old one,
/// and no showing on the new one may have that number.
static SHOWINGS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Monotonic client connection IDs used for owner-scoped browser viewer routing and disconnect
/// cleanup (`BCU-08`).
static CLIENT_CONNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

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

/// Checks whether a local connecting PID is descended from any running team member terminal
/// of `board`'s. Shared by the host's own socket and the local CLI proxy (`A11-08`).
pub(crate) async fn check_peer_inside_pane(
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
    desktop: Arc<DesktopService>,
    browser: Arc<crate::browser::BrowserService>,
    board: Option<Arc<BoardRuntime>>,
    shutdown_tx: watch::Sender<bool>,
}

async fn handle_client(stream: Accepted, mut principal: CallerPrincipal, ctx: Arc<ClientContext>) {
    let ClientContext { identity, host_env, panes, desktop, browser, board, shutdown_tx } = &*ctx;
    let identity = Arc::clone(identity);
    let host_env = Arc::clone(host_env);
    let panes = Arc::clone(panes);
    let desktop = Arc::clone(desktop);
    let browser = Arc::clone(browser);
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
    let conn_id = CLIENT_CONNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let conn = LinkConn::new();
    let (read_half, mut write_half) = tokio::io::split(stream);
    // Split high-priority control lane from bounded display lane (`RM-02`), plus an acknowledged
    // control lane for desktop replies that must confirm delivery before keeping a `Held` lease
    // (`[BCU-09]`, Blocker #7).
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<WireFrame>(256);
    let (ack_ctrl_tx, mut ack_ctrl_rx) = mpsc::channel::<(WireFrame, tokio::sync::oneshot::Sender<bool>)>(32);
    let (disp_tx, mut disp_rx) = mpsc::channel::<WireFrame>(128);
    let (conn_closed_tx, conn_closed_rx) = watch::channel(false);

    struct CloseOnDrop(watch::Sender<bool>);
    impl Drop for CloseOnDrop {
        fn drop(&mut self) {
            let _ = self.0.send(true);
        }
    }
    let close_signal = CloseOnDrop(conn_closed_tx.clone());

    let writer_link = conn.clone();
    let writer_desktop = Arc::clone(&desktop);
    let writer_closed_tx = conn_closed_tx;
    let writer_closed_rx = conn_closed_rx.clone();
    let writer_task = tokio::spawn(async move {
        let mut ack_open = true;
        let mut ctrl_open = true;
        let mut disp_open = true;
        loop {
            let (frame, ack) = tokio::select! {
                biased;
                acked = ack_ctrl_rx.recv(), if ack_open => match acked {
                    Some((frame, ack)) => (frame, Some(ack)),
                    None => {
                        ack_open = false;
                        if !ctrl_open && !disp_open {
                            break;
                        }
                        continue;
                    }
                },
                ctrl = ctrl_rx.recv(), if ctrl_open => match ctrl {
                    Some(frame) => (frame, None),
                    None => {
                        ctrl_open = false;
                        if !ack_open && !disp_open {
                            break;
                        }
                        continue;
                    }
                },
                disp = disp_rx.recv(), if disp_open => match disp {
                    Some(frame) => (frame, None),
                    None => {
                        disp_open = false;
                        if !ack_open && !ctrl_open {
                            break;
                        }
                        continue;
                    }
                },
            };
            // Refuse to report delivery for an acknowledged desktop reply if the connection
            // already closed on the read side before this frame reached the wire.
            if let Some(ack_tx) = ack {
                if *writer_closed_rx.borrow() {
                    let _ = ack_tx.send(false);
                    continue;
                }
                let Ok(mut line) = serde_json::to_string(&frame) else {
                    let _ = ack_tx.send(false);
                    continue;
                };
                line.push('\n');
                let write_ok = write_half.write_all(line.as_bytes()).await.is_ok() && write_half.flush().await.is_ok();
                let _ = ack_tx.send(write_ok);
                if !write_ok {
                    let _ = writer_closed_tx.send(true);
                    writer_link.close();
                    if let Some(rev) = writer_desktop.controller().begin_connection_closed(conn_id) {
                        tokio::spawn(async move {
                            let _ = rev.wait().await;
                        });
                    }
                    break;
                }
                continue;
            }
            let Ok(mut line) = serde_json::to_string(&frame) else {
                continue;
            };
            line.push('\n');
            if write_half.write_all(line.as_bytes()).await.is_err() {
                let _ = writer_closed_tx.send(true);
                writer_link.close();
                // Failed control writer on the supervising connection revokes immediately (`eval-bcu-05`).
                if let Some(rev) = writer_desktop.controller().begin_connection_closed(conn_id) {
                    tokio::spawn(async move {
                        let _ = rev.wait().await;
                    });
                }
                break;
            }
        }
    });

    let _writer = member::AbortOnDrop(writer_task.abort_handle());
    // Global board/lease subscriptions are NEVER started on socket accept or before `Hello`.
    // They are started only after successful `Hello` for verified Person sessions outside any
    // team member's terminal (`T-1512`), and immediately aborted if the connection becomes
    // member-scoped.
    let mut global_subs = GlobalSubscriptions::default();
    let mut member_scoped = false;
    let mut attached: HashMap<String, (u64, tokio::task::JoinHandle<()>)> = HashMap::new();
    let mut desktop_tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    let mut viewer_bridge: Option<(mpsc::Sender<HostEvent>, tokio::task::JoinHandle<()>)> = None;
    let mut reader = BufReader::new(read_half);
    let mut line_buf = Vec::new();
    let mut stopping = shutdown_tx.subscribe();
    let mut hello_ok = false;
    let mut hello_seen = false;
    let mut first = true;
    let mut fresh = false;
    let mut local = false;
    let mut dedicated = false;

    loop {
        let read = tokio::select! {
            line = wire::read_bounded_line(&mut reader, &mut line_buf, wire::MAX_REQUEST_LINE_BYTES) => match line {
                Ok(read) => read,
                Err(_) => break,
            },
            _ = stopping.wait_for(|stop| *stop) => break,
            () = ctrl_tx.closed() => break,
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
        let was_first = std::mem::take(&mut first);
        let after_hello = std::mem::take(&mut fresh);
        let WireFrame::Request { id, req } = (match serde_json::from_str::<WireFrame>(trimmed) {
            Ok(frame @ WireFrame::Request { .. }) => frame,
            Ok(_) if dedicated => break,
            Ok(_) => continue,
            Err(_) => {
                tracing::warn!("malformed IPC request frame");
                // Report malformed frames explicitly when an id is recoverable, then drop unknown garbage.
                let Ok(raw) = serde_json::from_str::<serde_json::Value>(trimmed) else { break };
                if let Some(id) = raw.get("id").and_then(serde_json::Value::as_u64) {
                    let res = HostResponse::Error {
                        code: HostErrorCode::InvalidFrame.as_str().to_owned(),
                        message: "malformed request frame".to_owned(),
                    };
                    if ctrl_tx.send(WireFrame::Response { id, res }).await.is_err() {
                        break;
                    }
                    if dedicated || matches!(raw["op"].as_str(), Some("memberMcpBind" | "memberMcpReady")) {
                        break;
                    }
                    continue;
                }
                break;
            }
        }) else {
            continue;
        };

        let member_frame = matches!(req, HostRequest::MemberMcpBind { .. } | HostRequest::MemberMcpReady);
        if dedicated || member_frame {
            let code = if !hello_ok {
                HostErrorCode::HandshakeRequired
            } else if !local || peer.is_none() {
                HostErrorCode::PeerUnverified
            } else if !after_hello {
                HostErrorCode::InvalidFrame
            } else if let (Some(board), Some(pid)) = (board.as_ref(), peer) {
                // A dedicated connection has no display, lease or board subscriptions.
                global_subs.abort();
                tokio::select! {
                    biased;
                    _ = stopping.wait_for(|stop| *stop) => writer_task.abort(),
                    () = ctrl_tx.closed() => (),
                    () = member::serve(board, pid, conn, &mut reader, &ctrl_tx, (id, req)) => (),
                }
                break;
            } else {
                HostErrorCode::NoBoard
            };
            let _ = ctrl_tx.send(WireFrame::Response { id, res: member::refusal(code) }).await;
            break;
        }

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

        let mut start_global_subs = false;
        let response = match req {
            HostRequest::Hello {
                protocol_version,
                min_protocol,
                max_protocol,
                session_mode,
                client_name,
                subscribe_events,
                ..
            } => {
                global_subs.abort();
                hello_seen = true;
                dedicated = client_name == MEMBER_CLIENT;
                local = matches!(principal, CallerPrincipal::LocalPeer { .. })
                    && session_mode.unwrap_or_default() == SessionMode::Local;
                fresh = was_first;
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
                        let wants_global = !dedicated
                            && !member_scoped
                            && subscribe_events.unwrap_or(matches!(session_mode, Some(SessionMode::RemoteDesktop)));
                        if wants_global {
                            let inside = check_peer_inside_pane(from_a_pane, peer, board.as_ref()).await;
                            if let Some(known) = inside {
                                from_a_pane = Some(known);
                            }
                            if inside == Some(false) {
                                start_global_subs = true;
                            }
                        }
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
                            capabilities: identity
                                .capabilities
                                .iter()
                                .filter(|cap| local || cap.as_str() != MEMBER_MCP_CAPABILITY)
                                .cloned()
                                .collect(),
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
            HostRequest::MemberMcpBind { .. } | HostRequest::MemberMcpReady => unreachable!("dedicated member line"),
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
            HostRequest::DesktopLeaseStatus => HostResponse::DesktopLeaseStatus { snapshot: desktop.snapshot() },
            HostRequest::DesktopLeaseForceStop { expected_host_id, expected_boot_id } => {
                match desktop.controller().begin_force_stop(expected_host_id.as_deref(), expected_boot_id.as_deref()) {
                    Ok(rev) => {
                        let desktop_stop = Arc::clone(&desktop);
                        let tx_clone = ctrl_tx.clone();
                        tokio::spawn(async move {
                            let completed = rev.wait().await;
                            let snapshot = desktop_stop.snapshot();
                            let res = HostResponse::DesktopStopAck {
                                received: true,
                                completed: completed
                                    && !snapshot.cleanup_pending
                                    && snapshot.state != cf_proto::DesktopLeaseState::ExternalBusy,
                                snapshot,
                            };
                            let _ = tx_clone.send(WireFrame::Response { id, res }).await;
                        });
                        continue;
                    }
                    Err(e) => {
                        HostResponse::Error { code: e.host_error_code().as_str().to_owned(), message: e.to_string() }
                    }
                }
            }
            HostRequest::DesktopSuperviseArm { expected_host_id, expected_boot_id, ttl_ms, auto_restore } => {
                match desktop
                    .supervise_arm_async(
                        conn_id,
                        expected_host_id.as_deref(),
                        expected_boot_id.as_deref(),
                        ttl_ms,
                        auto_restore,
                    )
                    .await
                {
                    Ok(snapshot) => HostResponse::DesktopLeaseStatus { snapshot },
                    Err(e) => {
                        HostResponse::Error { code: e.host_error_code().as_str().to_owned(), message: e.to_string() }
                    }
                }
            }
            HostRequest::DesktopSuperviseRenew { expected_host_id, expected_boot_id, ttl_ms } => {
                match desktop.controller().supervise_renew(
                    conn_id,
                    expected_host_id.as_deref(),
                    expected_boot_id.as_deref(),
                    ttl_ms,
                ) {
                    Ok(snapshot) => HostResponse::DesktopLeaseStatus { snapshot },
                    Err(e) => {
                        HostResponse::Error { code: e.host_error_code().as_str().to_owned(), message: e.to_string() }
                    }
                }
            }
            HostRequest::Board { member, project, call, session, op_id } => {
                let is_desktop_call =
                    matches!(call, BoardCall::DesktopRun { .. } | BoardCall::DesktopStatus | BoardCall::DesktopDone);
                if is_desktop_call {
                    // Agent desktop calls MUST originate from an authenticated local member peer
                    // with a verified OS PID on this host; fail closed on missing PID, non-local
                    // session mode, RemoteDesktop, or person-scoped calls (`eval-bcu-05`, Blocker #1).
                    let peer_pid = match principal {
                        CallerPrincipal::LocalPeer { pid: Some(pid) } if local && member.is_some() => pid,
                        _ => {
                            let res = HostResponse::Error {
                                code: HostErrorCode::NotAllowed.as_str().to_owned(),
                                message:
                                    "agent desktop calls require an authenticated local team member terminal on this host"
                                        .to_owned(),
                            };
                            if ctrl_tx.send(WireFrame::Response { id, res }).await.is_err() {
                                break;
                            }
                            continue;
                        }
                    };
                    member_scoped = true;
                    global_subs.abort();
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
                    // Bind desktop calls directly to this connection's disconnect watch so EOF or
                    // control-writer loss immediately cancels queued/running ops and revokes any
                    // unobserved hold if delivering the response fails (`[BCU-09]`, Blocker #7).
                    let ack_tx_lane = ack_ctrl_tx.clone();
                    let conn_closed = conn_closed_rx.clone();
                    let desktop_ref = Arc::clone(&desktop);
                    let agent_reads = agent_reads_reply(&call);
                    desktop_tasks.retain(|h| !h.is_finished());
                    desktop_tasks.push(tokio::spawn(async move {
                        let outcome = board
                            .call_for_desktop(
                                Some(peer_pid),
                                member.as_deref(),
                                project.as_deref(),
                                call,
                                Some(conn_closed.clone()),
                            )
                            .await;
                        let (res, hold) = match outcome {
                            Ok(DesktopCallOutcome { reply, hold }) => {
                                let answered = tokio::task::spawn_blocking(move || {
                                    board.answered(member.as_deref(), agent_reads, reply)
                                });
                                let res = answered.await.unwrap_or_else(|e| HostResponse::Error {
                                    code: HostErrorCode::BoardFailed.as_str().to_owned(),
                                    message: e.to_string(),
                                });
                                (res, hold)
                            }
                            Err(e) => (HostResponse::Error { code: e.code().to_owned(), message: e.to_string() }, None),
                        };
                        let delivered = if *conn_closed.borrow() {
                            false
                        } else {
                            let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();
                            if ack_tx_lane.send((WireFrame::Response { id, res }, ack_tx)).await.is_err() {
                                false
                            } else {
                                matches!(ack_rx.await, Ok(true))
                            }
                        };
                        if !delivered {
                            if let Some(hold) = hold {
                                let _ = desktop_ref
                                    .controller()
                                    .revoke_unobserved_lease(
                                        &hold.lease_id,
                                        hold.lease_generation,
                                        "desktop caller disconnected before reply was delivered",
                                    )
                                    .await;
                            }
                        }
                    }));
                    continue;
                }
                // Keep multiplexed `RemoteDesktop` upstream subscriptions alive because desktop UI
                // shares one verified `RemoteDesktop` session with `LocalCliProxy`, which isolates
                // each downstream CLI client independently (`T-1515`). Direct `LocalPeer` sessions
                // still permanently drop global subscriptions once member-scoped.
                if member.is_some() && !matches!(principal, CallerPrincipal::RemoteDesktop { .. }) {
                    member_scoped = true;
                    global_subs.abort();
                }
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
                        let pass = member.as_deref();
                        let agent_reads = agent_reads_reply(&call);
                        board
                            .handle(pass, project.as_deref(), session.as_deref(), op_id.as_deref(), call)
                            .map(|reply| board.answered(pass, agent_reads, reply))
                    })
                    .await;
                    let res = match done {
                        Ok(Ok(answered)) => answered,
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
            req @ (HostRequest::QuotaStatusGet
            | HostRequest::QuotaThresholdSet { .. }
            | HostRequest::QuotaRefresh { .. }) => {
                if member_scoped {
                    HostResponse::Error {
                        code: HostErrorCode::NotAllowed.as_str().into(),
                        message: "Only the person can inspect quota.".into(),
                    }
                } else if let Some(board) = board.clone() {
                    let tx = ctrl_tx.clone();
                    tokio::spawn(async move {
                        let res =
                            tokio::task::spawn_blocking(move || board.quota_request(req)).await.unwrap_or_else(|_| {
                                HostResponse::Error {
                                    code: HostErrorCode::BoardFailed.as_str().into(),
                                    message: "Could not read quota.".into(),
                                }
                            });
                        let _ = tx.send(WireFrame::Response { id, res }).await;
                    });
                    continue;
                } else {
                    HostResponse::Error {
                        code: HostErrorCode::NoBoard.as_str().into(),
                        message: "This host runs no board.".into(),
                    }
                }
            }
            req @ (HostRequest::HostCapabilitiesGet
            | HostRequest::HostCapabilitiesSet { .. }
            | HostRequest::HostCapabilitiesVerify
            | HostRequest::HostBrowserProvision) => {
                let board = board.clone();
                let browser = Arc::clone(&browser);
                let desktop = Arc::clone(&desktop);
                let identity = Arc::clone(&identity);
                let env = Arc::clone(&host_env);
                let tx_clone = ctrl_tx.clone();
                tokio::spawn(async move {
                    let res = tokio::task::spawn_blocking(move || {
                        crate::capabilities::handle_request_with_desktop(
                            req,
                            board.as_ref(),
                            &browser,
                            Some(&desktop),
                            &identity,
                            &env,
                        )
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
            req @ (HostRequest::BrowserAuthStatus
            | HostRequest::BrowserAuthOpen { .. }
            | HostRequest::BrowserAuthResume
            | HostRequest::BrowserAuthStop
            | HostRequest::BrowserAuthClear
            | HostRequest::BrowserLoginDismiss { .. }
            | HostRequest::BrowserViewerStart { .. }
            | HostRequest::BrowserViewerInput { .. }
            | HostRequest::BrowserViewerStop { .. }) => {
                let needs_owner = matches!(
                    req,
                    HostRequest::BrowserAuthOpen { .. }
                        | HostRequest::BrowserAuthResume
                        | HostRequest::BrowserAuthStop
                        | HostRequest::BrowserAuthClear
                        | HostRequest::BrowserLoginDismiss { .. }
                        | HostRequest::BrowserViewerStart { .. }
                        | HostRequest::BrowserViewerInput { .. }
                        | HostRequest::BrowserViewerStop { .. }
                );
                let viewer_owner = if needs_owner {
                    let event_tx = match &viewer_bridge {
                        Some((tx, _)) => tx.clone(),
                        None => {
                            let (v_tx, mut v_rx) = mpsc::channel::<HostEvent>(32);
                            let disp = disp_tx.clone();
                            let forwarder = tokio::spawn(async move {
                                while let Some(ev) = v_rx.recv().await {
                                    if disp.send(WireFrame::Event { ev }).await.is_err() {
                                        break;
                                    }
                                }
                            });
                            viewer_bridge = Some((v_tx.clone(), forwarder));
                            v_tx
                        }
                    };
                    Some(crate::browser::ViewerOwner { conn_id, event_tx })
                } else {
                    None
                };
                let browser = Arc::clone(&browser);
                let identity = Arc::clone(&identity);
                let env = Arc::clone(&host_env);
                let tx_clone = ctrl_tx.clone();
                tokio::spawn(async move {
                    let res = tokio::task::spawn_blocking(move || {
                        browser.handle_host_request(req, &identity, &env, viewer_owner)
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
            HostRequest::Shutdown => {
                let _ = shutdown_tx.send(true);
                let _ = ctrl_tx.send(WireFrame::Response { id, res: HostResponse::Ok }).await;
                break;
            }
        };

        if ctrl_tx.send(WireFrame::Response { id, res: response }).await.is_err() {
            break;
        }
        if start_global_subs {
            global_subs.start(&desktop, &browser, board.as_ref(), &ctrl_tx);
        }
    }

    // Notify all in-flight desktop calls on this connection immediately before waiting for
    // teardown so queued/running ops cancel and unobserved holds revoke cleanly (`Blocker #7`).
    let _ = close_signal.0.send(true);
    for (pane_id, (_, forwarder)) in attached {
        forwarder.abort();
        panes.detach(&pane_id);
    }
    let _ = desktop.controller().on_connection_closed(conn_id).await;
    let browser_cleanup = Arc::clone(&browser);
    let _ = tokio::task::spawn_blocking(move || browser_cleanup.on_client_disconnect(conn_id)).await;
    if let Some((_, viewer_forwarder)) = viewer_bridge.take() {
        viewer_forwarder.abort();
    }
    global_subs.abort();
    for task in desktop_tasks {
        let _ = task.await;
    }
    drop(ack_ctrl_tx);
    drop(ctrl_tx);
    drop(disp_tx);
    let _ = writer_task.await;
    drop(close_signal);
}

/// Global host-wide event subscriptions (`DesktopLeaseChanged`, `BrowserAuthChanged`, and
/// `BoardChanged`, including lag recovery) started exclusively for verified Person connections
/// (`T-1512`, `m-5611`).
#[derive(Default)]
struct GlobalSubscriptions {
    quota: Option<tokio::task::JoinHandle<()>>,
    lease: Option<tokio::task::JoinHandle<()>>,
    browser_auth: Option<tokio::task::JoinHandle<()>>,
    board: Option<tokio::task::JoinHandle<()>>,
}

impl GlobalSubscriptions {
    fn start(
        &mut self,
        desktop: &Arc<DesktopService>,
        browser: &Arc<crate::browser::BrowserService>,
        board: Option<&Arc<BoardRuntime>>,
        ctrl_tx: &mpsc::Sender<WireFrame>,
    ) {
        self.abort();
        let mut lease_rx = desktop.subscribe();
        let lease_out = ctrl_tx.clone();
        let lease_now = Arc::clone(desktop);
        self.lease = Some(tokio::spawn(async move {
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
        }));
        let mut auth_rx = browser.subscribe_auth();
        let auth_out = ctrl_tx.clone();
        let auth_now = Arc::clone(browser);
        self.browser_auth = Some(tokio::spawn(async move {
            loop {
                let session = match auth_rx.recv().await {
                    Ok(session) => session,
                    // A client that fell behind gets the host browser auth snapshot as it stands now.
                    Err(broadcast::error::RecvError::Lagged(_)) => auth_now.current_auth_status(),
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                if auth_out.send(WireFrame::Event { ev: HostEvent::BrowserAuthChanged { session } }).await.is_err() {
                    break;
                }
            }
        }));
        self.quota = board.map(|board| {
            let mut changes = board.subscribe_quota();
            let board = Arc::clone(board);
            let out = ctrl_tx.clone();
            tokio::spawn(async move {
                loop {
                    let view = match changes.recv().await {
                        Ok(view) => view,
                        Err(broadcast::error::RecvError::Lagged(_)) => board.current_quota(),
                        Err(broadcast::error::RecvError::Closed) => break,
                    };
                    if out.send(WireFrame::Event { ev: HostEvent::QuotaChanged { view } }).await.is_err() {
                        break;
                    }
                }
            })
        });
        self.board = board.map(|board| {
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
    }

    fn abort(&mut self) {
        if let Some(task) = self.lease.take() {
            task.abort();
        }
        if let Some(task) = self.browser_auth.take() {
            task.abort();
        }
        if let Some(task) = self.quota.take() {
            task.abort();
        }
        if let Some(task) = self.board.take() {
            task.abort();
        }
    }
}

impl Drop for GlobalSubscriptions {
    fn drop(&mut self) {
        self.abort();
    }
}

#[cfg(test)]
#[cfg(unix)]
pub(crate) async fn serve_client_for_test(
    stream: tokio::net::UnixStream,
    principal: CallerPrincipal,
    board: Option<Arc<BoardRuntime>>,
    desktop: Arc<DesktopService>,
    host_id: &str,
    boot_id: &str,
) {
    let host_env = Arc::new(cf_base::env::Env::default());
    let mut identity = HostIdentity::load(None, &host_env);
    identity.host_id = host_id.to_owned();
    identity.boot_id = boot_id.to_owned();
    desktop.seed_identity(&identity.host_id, &identity.boot_id, &identity.hostname);
    let browser =
        board.as_ref().map_or_else(|| Arc::new(crate::browser::BrowserService::new()), |rt| Arc::clone(rt.browser()));
    browser.seed_host_identity(&identity.os, &identity.hostname);
    desktop.set_browser(&browser);
    let ctx = Arc::new(ClientContext {
        identity: Arc::new(identity),
        host_env,
        panes: Arc::new(PaneRegistry::new()),
        desktop,
        browser,
        board,
        shutdown_tx: watch::channel(false).0,
    });
    handle_client(stream, principal, ctx).await;
}

#[cfg(test)]
#[cfg(unix)]
mod tests;

#[cfg(test)]
mod shutdown_tests {
    use super::*;

    fn board_at(store: &Path) -> BoardConfig {
        BoardConfig {
            ledger_path: store.to_path_buf(),
            launches_root: store.with_file_name("launches"),
            cf4: PathBuf::from("cf4"),
            env: cf_base::env::Env::default(),
            harnesses: Vec::new(),
            leftovers: crate::Leftovers::default(),
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        }
    }

    #[tokio::test]
    async fn run_exits_promptly_when_shutdown_arrives_before_or_during_startup() {
        // Case 1: shutdown sent before `HostServer::run` starts.
        let tmp = tempfile::tempdir().unwrap();
        let before_sock = tmp.path().join("before.sock");
        let server = HostServer::new(&before_sock);
        server.shutdown_handle().send(true).unwrap();
        let done = tokio::time::timeout(Duration::from_secs(2), server.run()).await;
        assert!(matches!(done, Ok(Ok(()))), "shutdown before run must return cleanly: {done:?}");
        assert!(!before_sock.exists());

        // Case 2: shutdown sent after `HostServer::run` has started and is mid-startup
        // (waiting on the home lock after taking the instance lock).
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let store = home.join("board.sqlite3");
        let mut home_lock_path = store.clone().into_os_string();
        home_lock_path.push(".lock");
        let home_lock =
            std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&home_lock_path).unwrap();
        home_lock.try_lock().unwrap();

        let during_sock = tmp.path().join("during.sock");
        let mut sock_lock_path = during_sock.clone().into_os_string();
        sock_lock_path.push(".lock");
        let server = Arc::new(HostServer::new(&during_sock).with_board(board_at(&store)));
        let shutdown = server.shutdown_handle();
        let run_task = {
            let srv = Arc::clone(&server);
            tokio::spawn(async move { srv.run().await })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while !Path::new(&sock_lock_path).exists() {
            assert!(tokio::time::Instant::now() < deadline, "server never reached startup lock");
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        shutdown.send(true).unwrap();
        drop(home_lock);

        let done = tokio::time::timeout(Duration::from_secs(2), run_task).await;
        assert!(matches!(done, Ok(Ok(Ok(())))), "shutdown during startup must return cleanly: {done:?}");
        assert!(!during_sock.exists());
    }

    #[tokio::test]
    async fn a_client_is_taken_from_when_the_socket_is_said_to_be_bound() {
        let tmp = tempfile::tempdir().unwrap();
        let socket = tmp.path().join("host.sock");
        let server = Arc::new(HostServer::new(&socket));
        // Left held a moment by a host that has just ended.
        let held = server.try_instance_lock().unwrap();
        let (shutdown, mut bound) = (server.shutdown_handle(), server.bound());
        let run = tokio::spawn(async move { server.run().await });
        // On this one thread the host goes as far as it can now: it waits for the lock.
        tokio::task::yield_now().await;
        assert!(!*bound.borrow(), "bound without the lock");
        drop(held);
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(10), bound.wait_for(|&bound| bound)).await,
            Ok(Ok(_))
        ));
        crate::HostClient::connect(&socket, "at once").await.unwrap();
        shutdown.send(true).unwrap();
        run.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn whoever_waits_for_a_host_that_ends_as_it_starts_is_told_while_it_is_still_held() {
        let tmp = tempfile::tempdir().unwrap();
        let ends = |server: Arc<HostServer>| async move {
            let mut bound = server.bound();
            let (ended, waited) = tokio::time::timeout(Duration::from_secs(10), async {
                tokio::join!(server.run(), async { bound.wait_for(|&bound| bound).await.is_err() })
            })
            .await
            .expect("whoever waits is told");
            assert!(waited, "said to be bound: {ended:?}");
            ended
        };

        // Before its socket is bound: another host has it.
        let server = Arc::new(HostServer::new(tmp.path().join("taken.sock")));
        let _held = server.try_instance_lock().unwrap();
        assert!(matches!(ends(Arc::clone(&server)).await, Err(ServerError::AlreadyRunning { .. })));

        // After it: its board does not open.
        let store = tmp.path().join("board.sqlite3");
        std::fs::write(&store, "no database".repeat(100)).unwrap();
        let server = Arc::new(HostServer::new(tmp.path().join("host.sock")).with_board(board_at(&store)));
        assert!(matches!(ends(Arc::clone(&server)).await, Err(ServerError::Board(_))));

        // Told to stop first.
        let server = Arc::new(HostServer::new(tmp.path().join("stopped.sock")));
        server.shutdown_handle().send(true).unwrap();
        assert!(ends(Arc::clone(&server)).await.is_ok());
    }
}
