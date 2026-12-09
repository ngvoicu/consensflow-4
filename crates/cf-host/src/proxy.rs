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
    negotiate_protocol, HostErrorCode, HostEvent, HostRequest, HostResponse, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION,
};
use tokio::io::{AsyncWriteExt as _, BufReader};
use tokio::sync::{broadcast, mpsc, watch};

use crate::board::BoardRuntime;
use crate::server::{check_peer_inside_pane, persons_alone, WireFrame};
use crate::session::{HelloOptions, HostHelloInfo, HostSession};
use crate::wire::{self, Accepted, LineRead, Listener};

/// How long the proxy waits for the local host to say who it is before it refuses.
const LOCAL_HOST_HELLO_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);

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

/// Whether `peer` was started, however far down, by the `cf-host` that answers on `socket`:
/// `Some(false)` when no host answers there (none runs, so no team terminal does); `None` when
/// one runs and that cannot be told (its greeting, its process, or the caller's not known).
pub(crate) async fn peer_under_local_host(socket: &Path, peer: Option<u32>) -> Option<bool> {
    let stream = match wire::connect(socket).await {
        Ok(stream) => stream,
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => return Some(false),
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

    // Forward board/lease events from the remote session to CLI watchers (e.g. `cf4 --machine x board --watch`).
    let mut events_rx = session.subscribe();
    let events_out = out_tx.clone();
    let events_task = tokio::spawn(async move {
        loop {
            match events_rx.recv().await {
                Ok(ev @ (HostEvent::BoardChanged { .. } | HostEvent::DesktopLeaseChanged { .. })) => {
                    if events_out.send(WireFrame::Event { ev }).await.is_err() {
                        break;
                    }
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    let mut reader = BufReader::new(read_half);
    let mut line_buf = Vec::new();
    let mut hello_ok = false;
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

        // Near-side caller authorization: never let a local team member terminal issue person-only
        // remote commands through the local CLI proxy (`RM-05`, T-84 Finding #1).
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

        if let HostRequest::Hello { protocol_version, min_protocol, max_protocol, .. } = req {
            let c_min = min_protocol.unwrap_or(protocol_version);
            let c_max = max_protocol.unwrap_or(protocol_version);
            let (h_min, h_max) = cached_hello
                .as_ref()
                .map_or((MIN_PROTOCOL_VERSION, PROTOCOL_VERSION), |h| (h.min_protocol, h.max_protocol));
            let res = if let Some(negotiated) = negotiate_protocol(c_min, c_max, h_min, h_max) {
                hello_ok = true;
                if let Some(info) = &cached_hello {
                    let mut reply = info.clone();
                    reply.protocol_version = negotiated;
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
            continue;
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

#[cfg(all(test, unix))]
mod tests {
    use std::io::BufRead as _;

    use cf_proto::{HostResponse, MAX_FRAME_BYTES, PROTOCOL_VERSION};
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

    use super::peer_under_local_host;
    use crate::server::WireFrame;

    /// A stand-in for this machine's own host: it greets as a host whose process is `host_pid`.
    #[allow(clippy::unwrap_used, reason = "a test's stand-in host: a failure here is the test's answer")]
    async fn a_local_host(sock: &std::path::Path, host_pid: u32) {
        let listener = tokio::net::UnixListener::bind(sock).unwrap();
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
                            path_sep: "/".to_owned(),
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

    /// A program that stays a while, and one it started: what it says first is that one's pid.
    #[allow(clippy::unwrap_used, reason = "a test's stand-in processes: a failure here is the test's answer")]
    fn a_tree() -> (std::process::Child, u32) {
        let mut parent =
            cf_process::Program::new("/bin/sh").args(["-c", "sleep 30 & echo $!; wait"]).spawn_piped().unwrap();
        let mut first = String::new();
        std::io::BufReader::new(parent.stdout.take().unwrap()).read_line(&mut first).unwrap();
        (parent, first.trim().parse().unwrap())
    }

    fn end(mut tree: (std::process::Child, u32)) {
        let _ = cf_process::Program::new("kill").args([tree.1.to_string()]).output();
        let _ = tree.0.kill();
        let _ = tree.0.wait();
    }

    /// `A11-08` (`T-125 F-02`): a proxy with no board of its own refuses a person-only request
    /// from a process this machine's host started (a team member's terminal), takes one from
    /// a process outside it, and with no local host running takes it from anyone; where the
    /// caller cannot be told, it is refused.
    #[tokio::test]
    async fn a_proxy_without_a_board_tells_a_local_team_terminal_by_the_local_host() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("host.sock");
        assert_eq!(peer_under_local_host(&sock, Some(std::process::id())).await, Some(false), "no host runs");
        assert_eq!(peer_under_local_host(&sock, None).await, Some(false), "no host runs");

        let host = a_tree();
        let outside = a_tree();
        a_local_host(&sock, host.0.id()).await;
        assert_eq!(peer_under_local_host(&sock, Some(host.1)).await, Some(true), "started by the host");
        assert_eq!(peer_under_local_host(&sock, Some(outside.1)).await, Some(false), "not the host's");
        assert_eq!(peer_under_local_host(&sock, None).await, None, "the caller is not known");
        end(host);
        end(outside);
    }
}
