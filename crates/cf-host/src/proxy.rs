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
use crate::server::{persons_alone, WireFrame};
use crate::session::{HostHelloInfo, HostSession};
use crate::wire::{self, Accepted, LineRead, Listener};

/// Serves a local authenticated proxy socket forwarding into one persistent [`HostSession`].
pub struct LocalCliProxy {
    socket_path: PathBuf,
    session: Arc<HostSession>,
    local_board: Option<Arc<BoardRuntime>>,
    shutdown_tx: watch::Sender<bool>,
}

impl LocalCliProxy {
    pub fn new(socket_path: impl AsRef<Path>, session: Arc<HostSession>) -> Self {
        let (shutdown_tx, _) = watch::channel(false);
        Self { socket_path: socket_path.as_ref().to_path_buf(), session, local_board: None, shutdown_tx }
    }

    /// Optional local [`BoardRuntime`] so the near-side proxy refuses person-only requests
    /// originating from inside local team member terminals (`RM-05`).
    pub fn with_local_board(mut self, board: Arc<BoardRuntime>) -> Self {
        self.local_board = Some(board);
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
                            let local_board = self.local_board.clone();
                            let hello = hello.clone();
                            let shutdown = self.shutdown_tx.subscribe();
                            tokio::spawn(async move {
                                handle_proxy_client(stream, peer_pid, session, local_board, hello, shutdown).await;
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

async fn handle_proxy_client(
    stream: Accepted,
    peer_pid: Option<u32>,
    session: Arc<HostSession>,
    local_board: Option<Arc<BoardRuntime>>,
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
            let (members, a_member_unknown) = local_board.as_ref().map(|b| b.member_programs()).unwrap_or_default();
            let inside = match (from_local_pane, peer_pid) {
                (Some(known), _) => Some(known),
                _ if members.is_empty() && !a_member_unknown => Some(false),
                (None, Some(pid)) => {
                    let found = tokio::task::spawn_blocking(move || cf_process::tree::is_under(pid, &members))
                        .await
                        .unwrap_or(None);
                    match found {
                        Some(false) if a_member_unknown => None,
                        other => other,
                    }
                }
                (None, None) => None,
            };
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
