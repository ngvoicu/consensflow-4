use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use cf_panes::{PaneConfig, PaneEvent};
use cf_proto::{HostEvent, HostRequest, HostResponse, PROTOCOL_VERSION};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, watch};

use crate::lease::DesktopLeaseManager;
use crate::registry::PaneRegistry;

#[derive(Debug, Error)]
pub enum ServerError {
    #[error("failed to bind unix socket {path}: {source}")]
    Bind {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("socket I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "camelCase")]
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
}

impl HostServer {
    pub fn new(socket_path: impl AsRef<Path>) -> Self {
        let (shutdown_tx, _) = watch::channel(false);
        Self {
            socket_path: socket_path.as_ref().to_path_buf(),
            panes: Arc::new(PaneRegistry::new()),
            leases: Arc::new(DesktopLeaseManager::new()),
            shutdown_tx,
        }
    }

    pub fn shutdown_handle(&self) -> watch::Sender<bool> {
        self.shutdown_tx.clone()
    }

    pub fn panes(&self) -> Arc<PaneRegistry> {
        Arc::clone(&self.panes)
    }

    pub async fn run(&self) -> Result<(), ServerError> {
        if let Some(parent) = self.socket_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if self.socket_path.exists() {
            let _ = std::fs::remove_file(&self.socket_path);
        }
        let listener = UnixListener::bind(&self.socket_path).map_err(|source| ServerError::Bind {
            path: self.socket_path.clone(),
            source,
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(
                &self.socket_path,
                std::fs::Permissions::from_mode(0o600),
            );
        }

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
                        Ok((stream, _)) => {
                            let panes = Arc::clone(&self.panes);
                            let leases = Arc::clone(&self.leases);
                            let shutdown = self.shutdown_tx.clone();
                            tokio::spawn(async move {
                                handle_client(stream, panes, leases, shutdown).await;
                            });
                        }
                        Err(_) => break,
                    }
                }
            }
        }

        self.panes.kill_all();
        let _ = std::fs::remove_file(&self.socket_path);
        Ok(())
    }
}

async fn handle_client(
    stream: UnixStream,
    panes: Arc<PaneRegistry>,
    leases: Arc<DesktopLeaseManager>,
    shutdown_tx: watch::Sender<bool>,
) {
    let (read_half, mut write_half) = stream.into_split();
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
    let lease_task = tokio::spawn(async move {
        while let Ok(snapshot) = lease_rx.recv().await {
            if lease_out
                .send(WireFrame::Event {
                    ev: HostEvent::DesktopLeaseChanged { snapshot },
                })
                .await
                .is_err()
            {
                break;
            }
        }
    });

    let mut attached: HashSet<String> = HashSet::new();
    let mut forwarders = Vec::new();
    let mut lines = BufReader::new(read_half).lines();

    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(WireFrame::Request { id, req }) = serde_json::from_str::<WireFrame>(trimmed) else {
            continue;
        };

        let response = match req {
            HostRequest::Hello {
                protocol_version, ..
            } => {
                if protocol_version != PROTOCOL_VERSION {
                    HostResponse::Error {
                        code: "protocol-mismatch".to_owned(),
                        message: format!(
                            "expected protocol {PROTOCOL_VERSION}, got {protocol_version}"
                        ),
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
            HostRequest::PaneSpawn {
                program,
                args,
                cwd,
                env,
                cols,
                rows,
            } => {
                let mut cfg = PaneConfig::new(program, cwd);
                cfg.args = args;
                cfg.env = env;
                cfg.cols = cols;
                cfg.rows = rows;
                match panes.spawn(cfg) {
                    Ok(pane_id) => HostResponse::PaneSpawned { pane_id },
                    Err(e) => HostResponse::Error {
                        code: "spawn-failed".to_owned(),
                        message: e.to_string(),
                    },
                }
            }
            HostRequest::PaneList => HostResponse::PaneList {
                panes: panes.list(),
            },
            HostRequest::PaneAttach { pane_id, since_seq } => {
                match panes.attach(&pane_id, since_seq) {
                    Some((pane, replay, mut rx)) => {
                        attached.insert(pane_id.clone());
                        let fwd_tx = out_tx.clone();
                        let replay_seq = replay.seq;
                        forwarders.push(tokio::spawn(async move {
                            while let Ok(evt) = rx.recv().await {
                                let host_ev = match evt {
                                    PaneEvent::Output {
                                        pane_id,
                                        seq,
                                        bytes,
                                    } => {
                                        if seq <= replay_seq {
                                            continue;
                                        }
                                        HostEvent::PaneOutput {
                                            pane_id,
                                            seq,
                                            data_base64: STANDARD.encode(bytes),
                                        }
                                    }
                                    PaneEvent::StatusChanged {
                                        pane_id,
                                        root,
                                        subs,
                                    } => HostEvent::PaneStatus {
                                        pane_id,
                                        root_status: root,
                                        sub_statuses: subs,
                                    },
                                    PaneEvent::Exited { pane_id, exit_code } => {
                                        HostEvent::PaneExited { pane_id, exit_code }
                                    }
                                };
                                if fwd_tx.send(WireFrame::Event { ev: host_ev }).await.is_err() {
                                    break;
                                }
                            }
                        }));
                        HostResponse::PaneAttached {
                            pane,
                            replay_base64: STANDARD.encode(replay.bytes),
                            truncated: replay.truncated,
                        }
                    }
                    None => HostResponse::Error {
                        code: "pane-not-found".to_owned(),
                        message: format!("unknown pane {pane_id}"),
                    },
                }
            }
            HostRequest::PaneDetach { pane_id } => {
                if attached.remove(&pane_id) {
                    panes.detach(&pane_id);
                }
                HostResponse::Ok
            }
            HostRequest::PaneInput {
                pane_id,
                data_base64,
            } => match STANDARD.decode(data_base64) {
                Ok(bytes) => match panes.get(&pane_id) {
                    Some(pane) => match pane.write_input(&bytes) {
                        Ok(()) => HostResponse::Ok,
                        Err(e) => HostResponse::Error {
                            code: "write-failed".to_owned(),
                            message: e.to_string(),
                        },
                    },
                    None => HostResponse::Error {
                        code: "pane-not-found".to_owned(),
                        message: format!("unknown pane {pane_id}"),
                    },
                },
                Err(e) => HostResponse::Error {
                    code: "bad-base64".to_owned(),
                    message: e.to_string(),
                },
            },
            HostRequest::PaneResize {
                pane_id,
                cols,
                rows,
            } => match panes.get(&pane_id) {
                Some(pane) => match pane.resize(cols, rows) {
                    Ok(()) => HostResponse::Ok,
                    Err(e) => HostResponse::Error {
                        code: "resize-failed".to_owned(),
                        message: e.to_string(),
                    },
                },
                None => HostResponse::Error {
                    code: "pane-not-found".to_owned(),
                    message: format!("unknown pane {pane_id}"),
                },
            },
            HostRequest::PaneKill { pane_id } => {
                attached.remove(&pane_id);
                if panes.kill(&pane_id) {
                    HostResponse::Ok
                } else {
                    HostResponse::Error {
                        code: "pane-not-found".to_owned(),
                        message: format!("unknown pane {pane_id}"),
                    }
                }
            }
            HostRequest::DesktopLeaseAcquire {
                task_id,
                participant,
                ttl_ms,
            } => {
                let leases_clone = Arc::clone(&leases);
                let tx_clone = out_tx.clone();
                tokio::spawn(async move {
                    let res = match leases_clone.acquire(task_id, participant, ttl_ms).await {
                        Ok((lease_id, snapshot)) => HostResponse::DesktopLeaseGranted {
                            lease_id,
                            snapshot,
                        },
                        Err(e) => HostResponse::Error {
                            code: "lease-failed".to_owned(),
                            message: e.to_string(),
                        },
                    };
                    let _ = tx_clone.send(WireFrame::Response { id, res }).await;
                });
                continue;
            }
            HostRequest::DesktopLeaseRelease { lease_id } => match leases.release(&lease_id) {
                Ok(snapshot) => HostResponse::DesktopLeaseStatus { snapshot },
                Err(e) => HostResponse::Error {
                    code: "lease-release-failed".to_owned(),
                    message: e.to_string(),
                },
            },
            HostRequest::DesktopLeaseForceStop => HostResponse::DesktopLeaseStatus {
                snapshot: leases.force_stop(),
            },
            HostRequest::DesktopLeaseStatus => HostResponse::DesktopLeaseStatus {
                snapshot: leases.snapshot(),
            },
            HostRequest::Shutdown => {
                let _ = shutdown_tx.send(true);
                let _ = out_tx
                    .send(WireFrame::Response {
                        id,
                        res: HostResponse::Ok,
                    })
                    .await;
                break;
            }
        };

        if out_tx
            .send(WireFrame::Response { id, res: response })
            .await
            .is_err()
        {
            break;
        }
    }

    for pane_id in attached {
        panes.detach(&pane_id);
    }
    for task in forwarders {
        task.abort();
    }
    lease_task.abort();
    drop(out_tx);
    let _ = writer_task.await;
}
