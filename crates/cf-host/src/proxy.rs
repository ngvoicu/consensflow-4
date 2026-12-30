//! Authenticated local CLI proxy multiplexing `cf4 --machine <name>` over a single persistent
//! [`HostSession`] (`RM-05`).
//!
//! Binds a private local Unix socket (`0o600` in `0o700` dir, same-UID `SO_PEERCRED`) or Windows
//! named pipe (user-SID DACL, `reject_remote_clients(true)`), verifies the local caller is not
//! inside a local member terminal for person-only requests, answers `Hello` from the cached
//! remote [`HostHelloInfo`], and multiplexes requests/events over the shared SSH session.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cf_proto::{
    negotiate_protocol, BoardCall, HostErrorCode, HostEvent, HostRequest, HostResponse, MIN_PROTOCOL_VERSION,
    PROTOCOL_VERSION,
};
use tokio::io::{AsyncWriteExt as _, BufReader};
use tokio::sync::{broadcast, mpsc, watch};

use crate::board::BoardRuntime;
use crate::server::{check_peer_inside_pane, persons_alone, WireFrame};
use crate::session::{HelloOptions, HostHelloInfo, HostSession};
use crate::wire::{self, Accepted, LineRead, Listener};

/// How long the proxy waits for the local host to say who it is before it refuses.
const LOCAL_HOST_HELLO_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Browser auth, remote viewer, browser runtime setup, and desktop supervision/control requests
/// bind ownership to the upstream connection's `conn_id` or target an explicit direct host
/// session. Because `LocalCliProxy` multiplexes local CLI clients over the desktop window's single
/// shared `HostSession`, forwarding these frames would let another local client hijack or disrupt
/// the desktop UI's active browser/viewer/desktop session or cross-route desktop actions (`T-1639`,
/// `m-5361`, `BCU-09`).
fn refused_on_multiplexed_proxy(req: &HostRequest) -> bool {
    matches!(
        req,
        HostRequest::HostBrowserProvision
            | HostRequest::BrowserAuthOpen { .. }
            | HostRequest::BrowserAuthStop
            | HostRequest::BrowserAuthClear
            | HostRequest::BrowserLoginDone { .. }
            | HostRequest::BrowserLoginDismiss { .. }
            | HostRequest::BrowserViewerStart { .. }
            | HostRequest::BrowserViewerInput { .. }
            | HostRequest::BrowserViewerStop { .. }
            | HostRequest::DesktopLeaseStatus
            | HostRequest::DesktopLeaseForceStop { .. }
            | HostRequest::DesktopSuperviseArm { .. }
            | HostRequest::DesktopSuperviseRenew { .. }
            | HostRequest::Board {
                call: BoardCall::DesktopRun { .. } | BoardCall::DesktopStatus | BoardCall::DesktopDone,
                ..
            }
    )
}

/// Serves a local authenticated proxy socket forwarding into one persistent [`HostSession`].
pub struct LocalCliProxy {
    socket_path: PathBuf,
    session: Arc<HostSession>,
    local_board: Option<Arc<BoardRuntime>>,
    local_host_sockets: Vec<PathBuf>,
    shutdown_tx: watch::Sender<bool>,
}

impl LocalCliProxy {
    pub fn new(socket_path: impl AsRef<Path>, session: Arc<HostSession>) -> Self {
        let (shutdown_tx, _) = watch::channel(false);
        Self {
            socket_path: socket_path.as_ref().to_path_buf(),
            session,
            local_board: None,
            local_host_sockets: Vec::new(),
            shutdown_tx,
        }
    }

    /// Optional local [`BoardRuntime`] so the near-side proxy refuses person-only requests
    /// originating from inside local team member terminals (`RM-05`).
    pub fn with_local_board(mut self, board: Arc<BoardRuntime>) -> Self {
        self.local_board = Some(board);
        self
    }

    /// Registers a socket of this machine's own `cf-host`, for a proxy that runs without its
    /// board (in the window, or `cf4 remote start`): a person-only request from a process that host
    /// started (one of its team's terminals) is refused; with no local host running, there is
    /// no such terminal. Where a host runs and the caller's ancestry cannot be told, it is
    /// refused (`A11-08`). May be called multiple times to check distinct sockets.
    pub fn with_local_host_socket(mut self, socket: impl AsRef<Path>) -> Self {
        let path = socket.as_ref().to_path_buf();
        if !self.local_host_sockets.contains(&path) {
            self.local_host_sockets.push(path);
        }
        self
    }

    pub fn shutdown_handle(&self) -> watch::Sender<bool> {
        self.shutdown_tx.clone()
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Runs the proxy accept loop until `shutdown` fires or the underlying `HostSession` closes.
    pub async fn run(&self) -> io::Result<()> {
        if let Some(parent) = self.socket_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if self.socket_path.exists() {
            // Never unlink a live host or proxy socket (`T-134 F-02`).
            if wire::connect(&self.socket_path).await.is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("a live server is already listening on {}", self.socket_path.display()),
                ));
            }
            let _ = std::fs::remove_file(&self.socket_path);
        }
        let mut listener = Listener::bind(&self.socket_path)?;
        let hello = self.session.hello_info().cloned();
        let mut shutdown_rx = self.shutdown_tx.subscribe();

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = self.session.closed() => break,
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, peer_pid)) => {
                            let session = Arc::clone(&self.session);
                            let local = LocalSide {
                                board: self.local_board.clone(),
                                host_sockets: self.local_host_sockets.clone(),
                            };
                            let hello = hello.clone();
                            let shutdown = self.shutdown_tx.subscribe();
                            tokio::spawn(async move {
                                handle_proxy_client(stream, peer_pid, session, local, hello, shutdown).await;
                            });
                        }
                        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                            tracing::warn!(error = %err, "local CLI proxy rejected peer");
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "local CLI proxy accept error");
                            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        }
                    }
                }
            }
        }

        let _ = std::fs::remove_file(&self.socket_path);
        Ok(())
    }
}

/// What the proxy knows of this machine's own host, to tell whether a caller runs inside one of
/// its team's terminals.
struct LocalSide {
    board: Option<Arc<BoardRuntime>>,
    host_sockets: Vec<PathBuf>,
}

impl LocalSide {
    /// Whether `peer` runs inside a local team member's terminal: `None` when that cannot be told.
    async fn peer_inside_pane(&self, cached: Option<bool>, peer: Option<u32>) -> Option<bool> {
        if let Some(known) = cached {
            return Some(known);
        }
        if self.board.is_none() && !self.host_sockets.is_empty() {
            for socket in &self.host_sockets {
                match peer_under_local_host(socket, peer).await {
                    Some(false) => continue,
                    other => return other,
                }
            }
            return Some(false);
        }
        check_peer_inside_pane(None, peer, self.board.as_ref()).await
    }
}

/// Returns `true` only when neither `<socket>.lock` nor its sibling `board.sqlite3.lock` is held
/// by a live host (`T-132 #3`). Missing files are treated as free without creating them; any
/// contention or unexpected open/lock error fails closed (`false`).
async fn socket_lock_is_free(socket: &Path) -> bool {
    let mut sock_lock = socket.to_path_buf().into_os_string();
    sock_lock.push(".lock");
    let mut candidates = vec![PathBuf::from(sock_lock)];
    if let Some(dir) = socket.parent() {
        candidates.push(dir.join("board.sqlite3.lock"));
    }
    tokio::task::spawn_blocking(move || {
        candidates.into_iter().all(|path| match std::fs::OpenOptions::new().write(true).open(&path) {
            Ok(file) => file.try_lock().is_ok(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => true,
            Err(_) => false,
        })
    })
    .await
    .unwrap_or(false)
}

/// Whether `peer` was started, however far down, by the `cf-host` that answers on `socket`:
/// `Some(false)` when no host answers there and neither its socket nor store lock is held;
/// `None` when one runs (or appears locked) and that cannot be told.
pub(crate) async fn peer_under_local_host(socket: &Path, peer: Option<u32>) -> Option<bool> {
    let stream = match wire::connect(socket).await {
        Ok(stream) => stream,
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
            return if socket_lock_is_free(socket).await { Some(false) } else { None };
        }
        Err(_) => return None,
    };
    let greeted = tokio::time::timeout(
        LOCAL_HOST_HELLO_LIMIT,
        HostSession::from_stream_any(stream, HelloOptions::local("cf4 proxy")),
    )
    .await;
    let host_pid = match greeted {
        Ok(Ok((session, HostResponse::Hello { host_pid, .. }))) => {
            session.close();
            host_pid
        }
        Ok(Ok((session, _))) => {
            session.close();
            return None;
        }
        Ok(Err(_)) | Err(_) => return None,
    };
    let peer = peer?;
    tokio::task::spawn_blocking(move || {
        let host = cf_process::tree::known(host_pid)?;
        cf_process::tree::is_under(peer, &[host])
    })
    .await
    .unwrap_or(None)
}

async fn handle_proxy_client(
    stream: Accepted,
    peer_pid: Option<u32>,
    session: Arc<HostSession>,
    local: LocalSide,
    cached_hello: Option<HostHelloInfo>,
    mut shutdown: watch::Receiver<bool>,
) {
    let (read_half, mut write_half) = tokio::io::split(stream);
    let (out_tx, mut out_rx) = mpsc::channel::<WireFrame>(256);

    let writer = tokio::spawn(async move {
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

    // Global remote board/lease events are forwarded ONLY after a successful `Hello` from a
    // verified Person client outside any local team member terminal (`T-1512`), and aborted
    // immediately if the connection becomes member-scoped or this client task ends.
    let mut events_task = AbortTask::default();
    let mut member_scoped = false;

    let mut reader = BufReader::new(read_half);
    let mut line_buf = Vec::new();
    let mut hello_ok = false;
    let mut dedicated = false;
    let mut from_local_pane: Option<bool> = None;

    loop {
        let read = tokio::select! {
            line = wire::read_bounded_line(&mut reader, &mut line_buf, wire::MAX_REQUEST_LINE_BYTES) => match line {
                Ok(read) => read,
                Err(_) => break,
            },
            _ = shutdown.wait_for(|s| *s) => break,
            _ = session.closed() => break,
        };
        let line = match read {
            LineRead::Line(line) => line,
            LineRead::TooLong => {
                let res = HostResponse::Error {
                    code: HostErrorCode::FrameTooLarge.as_str().to_owned(),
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
        let Ok(WireFrame::Request { id, req }) = serde_json::from_str::<WireFrame>(trimmed) else {
            break;
        };

        if dedicated || matches!(req, HostRequest::MemberMcpBind { .. } | HostRequest::MemberMcpReady) {
            events_task.abort();
            let res = HostResponse::Error {
                code: HostErrorCode::PeerUnverified.as_str().into(),
                message: "member board connections require a local host".into(),
            };
            let _ = out_tx.send(WireFrame::Response { id, res }).await;
            break;
        }

        if !hello_ok && !matches!(req, HostRequest::Hello { .. }) {
            let res = HostResponse::Error {
                code: HostErrorCode::HandshakeRequired.as_str().to_owned(),
                message: "hello handshake is required as the first request".to_owned(),
            };
            if out_tx.send(WireFrame::Response { id, res }).await.is_err() {
                break;
            }
            continue;
        }

        if refused_on_multiplexed_proxy(&req) {
            let res = HostResponse::Error {
                code: HostErrorCode::NotAllowed.as_str().to_owned(),
                message: "browser runtime setup, browser authentication, viewer, and desktop control requests are not allowed over the multiplexed local CLI proxy; use the desktop app directly"
                    .to_owned(),
            };
            if out_tx.send(WireFrame::Response { id, res }).await.is_err() {
                break;
            }
            continue;
        }

        // Near-side caller authorization: never let a local team member terminal issue person-only
        // remote commands through the local CLI proxy (`RM-05`, T-84 Finding #1).
        if member_scoped
            && matches!(
                req,
                HostRequest::QuotaStatusGet | HostRequest::QuotaThresholdSet { .. } | HostRequest::QuotaRefresh { .. }
            )
        {
            let res = HostResponse::Error {
                code: HostErrorCode::NotAllowed.as_str().into(),
                message: "Only the person can inspect quota.".into(),
            };
            if out_tx.send(WireFrame::Response { id, res }).await.is_err() {
                break;
            }
            continue;
        }
        if persons_alone(&req) && from_local_pane != Some(false) {
            let inside = local.peer_inside_pane(from_local_pane, peer_pid).await;
            if let Some(known) = inside {
                from_local_pane = Some(known);
            }
            if inside != Some(false) {
                let res = HostResponse::Error {
                    code: HostErrorCode::NotAllowed.as_str().to_owned(),
                    message: "remote CLI proxy refused a person-only request from inside a local member terminal"
                        .to_owned(),
                };
                if out_tx.send(WireFrame::Response { id, res }).await.is_err() {
                    break;
                }
                continue;
            }
        }

        if let HostRequest::Hello {
            protocol_version,
            min_protocol,
            max_protocol,
            session_mode,
            client_name,
            subscribe_events,
            ..
        } = req
        {
            events_task.abort();
            dedicated = client_name == crate::server::MEMBER_CLIENT;
            let c_min = min_protocol.unwrap_or(protocol_version);
            let c_max = max_protocol.unwrap_or(protocol_version);
            let (h_min, h_max) = cached_hello
                .as_ref()
                .map_or((MIN_PROTOCOL_VERSION, PROTOCOL_VERSION), |h| (h.min_protocol, h.max_protocol));
            let mut start_events = false;
            let res = if let Some(negotiated) = negotiate_protocol(c_min, c_max, h_min, h_max) {
                hello_ok = true;
                let wants_events = !dedicated
                    && !member_scoped
                    && subscribe_events.unwrap_or(matches!(session_mode, Some(cf_proto::SessionMode::RemoteDesktop)));
                if wants_events {
                    let inside = local.peer_inside_pane(from_local_pane, peer_pid).await;
                    if let Some(known) = inside {
                        from_local_pane = Some(known);
                    }
                    if inside == Some(false) {
                        start_events = true;
                    }
                }
                if let Some(info) = &cached_hello {
                    let mut reply = info.clone();
                    reply.protocol_version = negotiated;
                    reply.capabilities.retain(|cap| cap != cf_proto::host::MEMBER_MCP_CAPABILITY);
                    reply.to_response()
                } else {
                    HostResponse::Hello {
                        protocol_version: negotiated,
                        min_protocol: h_min,
                        max_protocol: h_max,
                        host_id: String::new(),
                        boot_id: String::new(),
                        host_version: env!("CARGO_PKG_VERSION").to_owned(),
                        host_pid: std::process::id(),
                        os: std::env::consts::OS.to_owned(),
                        arch: std::env::consts::ARCH.to_owned(),
                        hostname: String::new(),
                        home_dir: String::new(),
                        path_sep: "/".to_owned(),
                        capabilities: Vec::new(),
                        max_frame_bytes: cf_proto::MAX_FRAME_BYTES as u64,
                    }
                }
            } else {
                HostResponse::Error {
                    code: HostErrorCode::ProtocolMismatch.as_str().to_owned(),
                    message: crate::server::protocol_mismatch_message(
                        cached_hello.as_ref().map_or(env!("CARGO_PKG_VERSION"), |h| h.host_version.as_str()),
                        (h_min, h_max),
                        (c_min, c_max),
                    ),
                }
            };
            if out_tx.send(WireFrame::Response { id, res }).await.is_err() {
                break;
            }
            if start_events {
                let mut events_rx = session.subscribe();
                let events_out = out_tx.clone();
                events_task.replace(tokio::spawn(async move {
                    loop {
                        match events_rx.recv().await {
                            Ok(
                                ev @ (HostEvent::BoardChanged { .. }
                                | HostEvent::HostCapabilitiesChanged
                                | HostEvent::DesktopLeaseChanged { .. }
                                | HostEvent::QuotaChanged { .. }
                                | HostEvent::BrowserAuthChanged { .. }),
                            ) => {
                                if events_out.send(WireFrame::Event { ev }).await.is_err() {
                                    break;
                                }
                            }
                            Ok(_) => {}
                            Err(broadcast::error::RecvError::Lagged(_)) => {}
                            Err(broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }));
            }
            continue;
        }

        if matches!(&req, HostRequest::Board { member: Some(_), .. }) {
            member_scoped = true;
            events_task.abort();
        }

        // Forward every non-Hello request concurrently over the shared persistent HostSession.
        let session_fwd = Arc::clone(&session);
        let tx_fwd = out_tx.clone();
        tokio::spawn(async move {
            let res = match session_fwd.request(req).await {
                Ok(res) => res,
                Err(err) => HostResponse::Error { code: "proxy-disconnected".to_owned(), message: err.to_string() },
            };
            let _ = tx_fwd.send(WireFrame::Response { id, res }).await;
        });
    }

    events_task.abort();
    drop(out_tx);
    let _ = writer.await;
}

#[derive(Default)]
struct AbortTask(Option<tokio::task::JoinHandle<()>>);

impl AbortTask {
    fn replace(&mut self, handle: tokio::task::JoinHandle<()>) {
        self.abort();
        self.0 = Some(handle);
    }

    fn abort(&mut self) {
        if let Some(task) = self.0.take() {
            task.abort();
        }
    }
}

impl Drop for AbortTask {
    fn drop(&mut self) {
        self.abort();
    }
}

#[cfg(test)]
mod tests {
    use cf_proto::{HostResponse, MAX_FRAME_BYTES, PROTOCOL_VERSION};
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

    use super::peer_under_local_host;
    use crate::server::WireFrame;
    use crate::wire::Listener;

    /// A stand-in for this machine's own host over [`Listener`] (Unix socket or Windows named
    /// pipe, `T-134 F-08`): it greets as a host whose process is `host_pid`.
    #[allow(clippy::unwrap_used, reason = "a test's stand-in host: a failure here is the test's answer")]
    fn a_local_host(sock: &std::path::Path, host_pid: u32) {
        let mut listener = Listener::bind(sock).unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let (read, mut write) = tokio::io::split(stream);
                    let mut lines = BufReader::new(read).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let asked: serde_json::Value = serde_json::from_str(&line).unwrap();
                        let res = HostResponse::Hello {
                            protocol_version: PROTOCOL_VERSION,
                            min_protocol: PROTOCOL_VERSION,
                            max_protocol: PROTOCOL_VERSION,
                            host_id: "local".to_owned(),
                            boot_id: "boot".to_owned(),
                            host_version: env!("CARGO_PKG_VERSION").to_owned(),
                            host_pid,
                            os: std::env::consts::OS.to_owned(),
                            arch: std::env::consts::ARCH.to_owned(),
                            hostname: String::new(),
                            home_dir: String::new(),
                            path_sep: std::path::MAIN_SEPARATOR_STR.to_owned(),
                            capabilities: Vec::new(),
                            max_frame_bytes: MAX_FRAME_BYTES as u64,
                        };
                        let id = asked["id"].as_u64().unwrap();
                        let mut out = serde_json::to_string(&WireFrame::Response { id, res }).unwrap();
                        out.push('\n');
                        if write.write_all(out.as_bytes()).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
    }

    #[allow(clippy::unwrap_used, reason = "a test's stand-in child: a failure here is the test's answer")]
    fn a_sleeper() -> std::process::Child {
        #[cfg(unix)]
        let cmd = cf_process::Program::new("/bin/sh").args(["-c", "sleep 30"]);
        #[cfg(windows)]
        let cmd = cf_process::Program::new("cmd").args(["/C", "ping -n 30 127.0.0.1 > nul"]);
        cmd.spawn_piped().unwrap()
    }

    /// `A11-08` (`T-125 F-02`, `T-132 #3`, `T-134 F-08`): a proxy without a board refuses a
    /// person-only request from a process started by this machine's host, allows one outside it,
    /// allows requests only when neither the socket answers nor its lock is held, and fails
    /// closed when the lock is held or the caller PID is unknown.
    #[tokio::test]
    async fn a_proxy_without_a_board_tells_a_local_team_terminal_by_the_local_host() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("host.sock");
        assert_eq!(peer_under_local_host(&sock, Some(std::process::id())).await, Some(false), "no host runs");
        assert_eq!(peer_under_local_host(&sock, None).await, Some(false), "no host runs");
        assert!(!tmp.path().join("host.sock.lock").exists(), "probing must not create lock files");

        // Holding either `<socket>.lock` or `board.sqlite3.lock` while the socket is absent fails closed.
        let lock_file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(tmp.path().join("host.sock.lock"))
            .unwrap();
        lock_file.try_lock().unwrap();
        assert_eq!(peer_under_local_host(&sock, Some(std::process::id())).await, None, "held socket lock fails closed");
        lock_file.unlock().unwrap();
        drop(lock_file);
        assert_eq!(peer_under_local_host(&sock, Some(std::process::id())).await, Some(false), "released lock allows");

        let mut child = a_sleeper();
        let mut sibling = a_sleeper();
        let host_sock = tmp.path().join("host-self.sock");
        let other_sock = tmp.path().join("host-sibling.sock");
        a_local_host(&host_sock, std::process::id());
        a_local_host(&other_sock, sibling.id());
        assert_eq!(peer_under_local_host(&host_sock, Some(child.id())).await, Some(true), "started by the host");
        assert_eq!(peer_under_local_host(&other_sock, Some(child.id())).await, Some(false), "not the host's");
        assert_eq!(peer_under_local_host(&host_sock, None).await, None, "the caller is not known");
        let _ = child.kill();
        let _ = child.wait();
        let _ = sibling.kill();
        let _ = sibling.wait();
    }

    #[tokio::test]
    async fn proxy_neither_advertises_nor_forwards_member_requests() {
        use super::{handle_proxy_client, HelloOptions, HostSession, LocalSide};
        use cf_proto::{host::MEMBER_MCP_CAPABILITY, HostRequest};
        use std::{sync::Arc, time::Duration};

        let root = std::path::Path::new("../../target/test-scratch");
        std::fs::create_dir_all(root).unwrap();
        let tmp = tempfile::tempdir_in(root).unwrap();
        let dir = root.join(tmp.path().file_name().unwrap());
        let host = dir.join("up");
        a_local_host(&host, std::process::id());
        let (upstream, mut cached) = HostSession::connect_local(&host, HelloOptions::local("fixture")).await.unwrap();
        cached.capabilities.push(MEMBER_MCP_CAPABILITY.into());
        let upstream = Arc::new(upstream);
        let path = dir.join("near");
        let mut listener = Listener::bind(&path).unwrap();
        for request in
            [HostRequest::MemberMcpBind { member: None, role: None, prior: None }, HostRequest::MemberMcpReady]
        {
            let client = tokio::spawn(crate::HostClient::connect(path.clone(), "fixture"));
            let (socket, pid) = listener.accept().await.unwrap();
            let (_stop, shutdown) = tokio::sync::watch::channel(false);
            let task = tokio::spawn(handle_proxy_client(
                socket,
                pid,
                upstream.clone(),
                LocalSide { board: None, host_sockets: Vec::new() },
                Some(cached.clone()),
                shutdown,
            ));
            let (client, hello) = client.await.unwrap().unwrap();
            assert!(matches!(hello, HostResponse::Hello { capabilities, .. }
                if !capabilities.iter().any(|c| c == MEMBER_MCP_CAPABILITY)));
            // The upstream fixture always says Hello, whatever it receives.
            let reply = client.request_timeout(request, Duration::from_secs(5)).await.unwrap();
            assert!(matches!(reply, HostResponse::Error { code, .. } if code == "peer-unverified"));
            tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap();
        }
        upstream.close();
    }

    /// `m-5361`: browser runtime setup installs software on the host, so a local CLI client never
    /// reaches it through the desktop window's shared session. The upstream fixture answers Hello
    /// to anything, so `not-allowed` shows the proxy itself refused the request.
    #[tokio::test]
    async fn proxy_refuses_browser_runtime_provisioning() {
        use super::{handle_proxy_client, HelloOptions, HostSession, LocalSide};
        use cf_proto::HostRequest;
        use std::{sync::Arc, time::Duration};

        let root = std::path::Path::new("../../target/test-scratch");
        std::fs::create_dir_all(root).unwrap();
        let tmp = tempfile::tempdir_in(root).unwrap();
        let dir = root.join(tmp.path().file_name().unwrap());
        let host = dir.join("up");
        a_local_host(&host, std::process::id());
        let (upstream, cached) = HostSession::connect_local(&host, HelloOptions::local("fixture")).await.unwrap();
        let upstream = Arc::new(upstream);
        let near = dir.join("near");
        let mut listener = Listener::bind(&near).unwrap();

        let client = tokio::spawn(crate::HostClient::connect(near.clone(), "cli"));
        let (socket, pid) = listener.accept().await.unwrap();
        let (_stop, shutdown) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(handle_proxy_client(
            socket,
            pid,
            upstream.clone(),
            LocalSide { board: None, host_sockets: Vec::new() },
            Some(cached),
            shutdown,
        ));
        let (client, _) = client.await.unwrap().unwrap();
        let reply = client.request_timeout(HostRequest::HostBrowserProvision, Duration::from_secs(5)).await.unwrap();
        assert!(
            matches!(reply, HostResponse::Error { ref code, ref message }
                if code == "not-allowed" && message.contains("browser runtime setup")),
            "{reply:?}"
        );
        // Desktop control, browser login dismiss, and agent desktop board calls are also refused on the multiplexed proxy.
        for req in [
            HostRequest::BrowserLoginDone { request_id: "login-1".into() },
            HostRequest::BrowserLoginDismiss { request_id: "login-1".into() },
            HostRequest::DesktopLeaseStatus,
            HostRequest::DesktopLeaseForceStop { expected_host_id: None, expected_boot_id: None },
            HostRequest::DesktopSuperviseArm {
                expected_host_id: None,
                expected_boot_id: None,
                ttl_ms: Some(3_000),
                auto_restore: false,
            },
            HostRequest::DesktopSuperviseRenew { expected_host_id: None, expected_boot_id: None, ttl_ms: Some(3_000) },
            HostRequest::Board {
                member: Some("g-1".into()),
                project: None,
                call: cf_proto::BoardCall::DesktopRun { op: cf_proto::DesktopOp::ListApps },
                session: None,
                op_id: None,
            },
            HostRequest::Board {
                member: Some("g-1".into()),
                project: None,
                call: cf_proto::BoardCall::DesktopStatus,
                session: None,
                op_id: None,
            },
            HostRequest::Board {
                member: Some("g-1".into()),
                project: None,
                call: cf_proto::BoardCall::DesktopDone,
                session: None,
                op_id: None,
            },
        ] {
            let reply = client.request_timeout(req, Duration::from_secs(5)).await.unwrap();
            assert!(matches!(reply, HostResponse::Error { ref code, .. } if code == "not-allowed"), "{reply:?}");
        }
        // The refusal keeps the connection open: close it so the proxy's client task ends.
        drop(client);
        tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap();
        upstream.close();
    }

    #[tokio::test]
    async fn proxy_restricts_global_events_to_verified_person_subscribers() {
        use super::{handle_proxy_client, HelloOptions, HostSession, LocalSide};
        use cf_proto::{BoardCall, HostEvent, HostRequest, SessionMode};
        use std::{sync::Arc, time::Duration};

        let root = std::path::Path::new("../../target/test-scratch");
        std::fs::create_dir_all(root).unwrap();
        let tmp = tempfile::tempdir_in(root).unwrap();
        let dir = root.join(tmp.path().file_name().unwrap());
        let up_sock = dir.join("up");
        let (push_tx, _) = tokio::sync::broadcast::channel::<HostEvent>(16);
        let push_up = push_tx.clone();
        let mut up_listener = Listener::bind(&up_sock).unwrap();
        tokio::spawn(async move {
            let (stream, _) = up_listener.accept().await.unwrap();
            let (read, mut write) = tokio::io::split(stream);
            let mut lines = BufReader::new(read).lines();
            let mut rx = push_up.subscribe();
            loop {
                tokio::select! {
                    line = lines.next_line() => match line {
                        Ok(Some(line)) => {
                            let asked: serde_json::Value = serde_json::from_str(&line).unwrap();
                            let id = asked["id"].as_u64().unwrap();
                            let res = if asked["op"] == "hello" {
                                HostResponse::Hello {
                                    protocol_version: PROTOCOL_VERSION,
                                    min_protocol: PROTOCOL_VERSION,
                                    max_protocol: PROTOCOL_VERSION,
                                    host_id: "remote".to_owned(),
                                    boot_id: "boot".to_owned(),
                                    host_version: env!("CARGO_PKG_VERSION").to_owned(),
                                    host_pid: std::process::id(),
                                    os: std::env::consts::OS.to_owned(),
                                    arch: std::env::consts::ARCH.to_owned(),
                                    hostname: String::new(),
                                    home_dir: String::new(),
                                    path_sep: std::path::MAIN_SEPARATOR_STR.to_owned(),
                                    capabilities: Vec::new(),
                                    max_frame_bytes: MAX_FRAME_BYTES as u64,
                                }
                            } else {
                                HostResponse::Ok
                            };
                            let mut out = serde_json::to_string(&WireFrame::Response { id, res }).unwrap();
                            out.push('\n');
                            if write.write_all(out.as_bytes()).await.is_err() {
                                break;
                            }
                        }
                        _ => break,
                    },
                    Ok(ev) = rx.recv() => {
                        let mut out = serde_json::to_string(&WireFrame::Event { ev }).unwrap();
                        out.push('\n');
                        if write.write_all(out.as_bytes()).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });
        let (upstream, cached) =
            HostSession::connect_local(&up_sock, HelloOptions::remote_desktop("desktop")).await.unwrap();
        let upstream = Arc::new(upstream);

        let local_host_sock = dir.join("local-host");
        a_local_host(&local_host_sock, std::process::id());
        let mut child = a_sleeper();

        let near = dir.join("near");
        let mut near_listener = Listener::bind(&near).unwrap();
        let (_stop, shutdown) = tokio::sync::watch::channel(false);

        let emit = || {
            let _ = push_tx.send(HostEvent::HostCapabilitiesChanged);
            let _ = push_tx.send(HostEvent::BoardChanged { project: "privatebeta".into(), change: 1, listed: true });
            let _ = push_tx.send(HostEvent::QuotaChanged {
                view: cf_proto::QuotaStatusView { sources: vec![], capabilities: vec![], updated_at_ms: 42 },
            });
            let _ = push_tx.send(HostEvent::BrowserAuthChanged {
                session: cf_proto::BrowserAuthSessionView {
                    state: cf_proto::BrowserAuthState::Idle,
                    browser_running: false,
                    same_user_notice: None,
                    persistent_browser_kind: None,
                    persistent_browser_label: None,
                    persistent_browser_notice: None,
                    interactive_viewer_available: false,
                    viewer_token_active: false,
                    updated_at_ms: 42,
                    pending_login_requests: Vec::new(),
                },
            });
        };

        // 1. Default `HelloOptions::local("cli")` (`subscribe_events: false`) gets ZERO global events.
        let c_task = tokio::spawn(HostSession::connect_local(near.clone(), HelloOptions::local("cli")));
        let (sock, pid) = near_listener.accept().await.unwrap();
        let h1 = tokio::spawn(handle_proxy_client(
            sock,
            pid,
            upstream.clone(),
            LocalSide { board: None, host_sockets: Vec::new() },
            Some(cached.clone()),
            shutdown.clone(),
        ));
        let (cli_default, _) = c_task.await.unwrap().unwrap();
        let mut rx_default = cli_default.subscribe();
        emit();
        assert!(tokio::time::timeout(Duration::from_millis(200), rx_default.recv()).await.is_err());
        cli_default.close();
        let _ = h1.await;

        // 2. Peer descended from local host (inside a local member terminal) requesting
        //    `subscribe_events: true` gets ZERO global events.
        let c_task =
            tokio::spawn(HostSession::connect_local(near.clone(), HelloOptions::local("in-pane").with_events(true)));
        let (sock, _) = near_listener.accept().await.unwrap();
        let h2 = tokio::spawn(handle_proxy_client(
            sock,
            Some(child.id()),
            upstream.clone(),
            LocalSide { board: None, host_sockets: vec![local_host_sock.clone()] },
            Some(cached.clone()),
            shutdown.clone(),
        ));
        let (cli_in_pane, _) = c_task.await.unwrap().unwrap();
        let mut rx_in_pane = cli_in_pane.subscribe();
        emit();
        assert!(tokio::time::timeout(Duration::from_millis(200), rx_in_pane.recv()).await.is_err());
        cli_in_pane.close();
        let _ = h2.await;

        // 3. Verified Person outside local host with `subscribe_events: true` DOES receive
        //    `BoardChanged`, and stops receiving once it sends a member-scoped Board call.
        let c_task = tokio::spawn(HostSession::connect_local(
            near.clone(),
            HelloOptions { session_mode: SessionMode::Local, ..HelloOptions::local("person-watch").with_events(true) },
        ));
        let (sock, pid) = near_listener.accept().await.unwrap();
        let h3 = tokio::spawn(handle_proxy_client(
            sock,
            pid,
            upstream.clone(),
            LocalSide { board: None, host_sockets: Vec::new() },
            Some(cached.clone()),
            shutdown.clone(),
        ));
        let (person, _) = c_task.await.unwrap().unwrap();
        let mut rx_person = person.subscribe();
        emit();
        let mut events = Vec::new();
        for _ in 0..4 {
            events.push(tokio::time::timeout(Duration::from_secs(2), rx_person.recv()).await.unwrap().unwrap());
        }
        assert!(events.contains(&HostEvent::HostCapabilitiesChanged));
        assert!(events.iter().any(|ev| matches!(ev, HostEvent::QuotaChanged {view} if view.updated_at_ms == 42)));
        assert!(
            events.iter().any(
                |ev| matches!(ev, HostEvent::BoardChanged { project, listed: true, .. } if project == "privatebeta")
            ),
            "verified Person must receive BoardChanged: {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|ev| matches!(ev, HostEvent::BrowserAuthChanged { session } if session.updated_at_ms == 42)),
            "verified Person must receive BrowserAuthChanged: {events:?}"
        );

        let _ = person
            .request(HostRequest::Board {
                member: Some("rg-grant".into()),
                project: Some("review".into()),
                call: BoardCall::Show { tasks: None },
                session: None,
                op_id: None,
            })
            .await
            .unwrap();
        while rx_person.try_recv().is_ok() {}
        emit();
        assert!(tokio::time::timeout(Duration::from_millis(200), rx_person.recv()).await.is_err());
        person.close();
        let _ = h3.await;

        let _ = child.kill();
        let _ = child.wait();
        upstream.close();
    }

    #[tokio::test]
    async fn proxy_refuses_all_desktop_control_and_action_frames() {
        use super::{handle_proxy_client, HelloOptions, HostSession, LocalSide};
        use cf_proto::{BoardCall, DesktopOp, DesktopScrollDirection, DesktopTextMode, HostRequest};
        use std::{sync::Arc, time::Duration};

        let root = std::path::Path::new("../../target/test-scratch");
        std::fs::create_dir_all(root).unwrap();
        let tmp = tempfile::tempdir_in(root).unwrap();
        let dir = root.join(tmp.path().file_name().unwrap());
        let host = dir.join("up");
        a_local_host(&host, std::process::id());
        let (upstream, cached) = HostSession::connect_local(&host, HelloOptions::local("fixture")).await.unwrap();
        let upstream = Arc::new(upstream);
        let near = dir.join("near");
        let mut listener = Listener::bind(&near).unwrap();

        let client_task = tokio::spawn(crate::HostClient::connect(near.clone(), "cli"));
        let (socket, pid) = listener.accept().await.unwrap();
        let (_stop, shutdown) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(handle_proxy_client(
            socket,
            pid,
            upstream.clone(),
            LocalSide { board: None, host_sockets: Vec::new() },
            Some(cached),
            shutdown,
        ));
        let (client, _) = client_task.await.unwrap().unwrap();

        let mut requests = vec![
            HostRequest::DesktopLeaseStatus,
            HostRequest::DesktopLeaseForceStop {
                expected_host_id: Some("remote".into()),
                expected_boot_id: Some("boot".into()),
            },
            HostRequest::DesktopSuperviseArm {
                expected_host_id: Some("remote".into()),
                expected_boot_id: Some("boot".into()),
                ttl_ms: Some(3_000),
                auto_restore: false,
            },
            HostRequest::DesktopSuperviseRenew {
                expected_host_id: Some("remote".into()),
                expected_boot_id: Some("boot".into()),
                ttl_ms: Some(3_000),
            },
        ];

        let ops = [
            DesktopOp::ListApps,
            DesktopOp::ListWindows { app: Some("Notes".into()) },
            DesktopOp::InspectWindow {
                window_handle: "win-1".into(),
                max_depth: Some(4),
                max_nodes: Some(64),
                root_handle: None,
                surface: None,
            },
            DesktopOp::InvokeControl { element_handle: "el-1".into() },
            DesktopOp::SetText { element_handle: "el-2".into(), text: "hello".into(), mode: DesktopTextMode::Replace },
            DesktopOp::Scroll {
                element_handle: "el-3".into(),
                direction: DesktopScrollDirection::Down,
                amount: Some(3),
            },
        ];
        for member in [None, Some("rg-member".to_owned())] {
            for op in &ops {
                requests.push(HostRequest::Board {
                    member: member.clone(),
                    project: Some("proj".into()),
                    call: BoardCall::DesktopRun { op: op.clone() },
                    session: None,
                    op_id: None,
                });
            }
            requests.push(HostRequest::Board {
                member: member.clone(),
                project: Some("proj".into()),
                call: BoardCall::DesktopStatus,
                session: None,
                op_id: None,
            });
            requests.push(HostRequest::Board {
                member,
                project: Some("proj".into()),
                call: BoardCall::DesktopDone,
                session: None,
                op_id: None,
            });
        }

        for req in requests {
            let reply = client.request_timeout(req.clone(), Duration::from_secs(5)).await.unwrap();
            assert!(
                matches!(reply, HostResponse::Error { ref code, .. } if code == "not-allowed"),
                "proxy must refuse desktop frame {req:?}, got {reply:?}"
            );
        }

        drop(client);
        tokio::time::timeout(Duration::from_secs(5), task).await.unwrap().unwrap();
        upstream.close();
    }
}
