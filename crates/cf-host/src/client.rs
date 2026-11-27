use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use cf_proto::{HostEvent, HostRequest, HostResponse, PROTOCOL_VERSION};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::server::WireFrame;

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("IPC connect error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("host connection closed")]
    Closed,
}

pub struct HostClient {
    next_id: AtomicU64,
    out_tx: mpsc::Sender<WireFrame>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<HostResponse>>>>,
    events: broadcast::Sender<HostEvent>,
}

impl HostClient {
    pub async fn connect(
        socket_path: impl AsRef<Path>,
        client_name: impl Into<String>,
    ) -> Result<(Self, HostResponse), ClientError> {
        let stream = UnixStream::connect(socket_path).await?;
        let (read_half, mut write_half) = stream.into_split();
        let (out_tx, mut out_rx) = mpsc::channel::<WireFrame>(128);
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<HostResponse>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (events, _) = broadcast::channel(256);

        tokio::spawn(async move {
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

        let pending_reader = Arc::clone(&pending);
        let events_reader = events.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(read_half).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(frame) = serde_json::from_str::<WireFrame>(&line) else {
                    continue;
                };
                match frame {
                    WireFrame::Response { id, res } => {
                        let tx = pending_reader
                            .lock()
                            .ok()
                            .and_then(|mut map| map.remove(&id));
                        if let Some(tx) = tx {
                            let _ = tx.send(res);
                        }
                    }
                    WireFrame::Event { ev } => {
                        let _ = events_reader.send(ev);
                    }
                    WireFrame::Request { .. } => {}
                }
            }
            if let Ok(mut map) = pending_reader.lock() {
                map.clear();
            }
        });

        let client = Self {
            next_id: AtomicU64::new(1),
            out_tx,
            pending,
            events,
        };
        let hello = client
            .request(HostRequest::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_name: client_name.into(),
            })
            .await?;
        Ok((client, hello))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<HostEvent> {
        self.events.subscribe()
    }

    pub async fn request(&self, req: HostRequest) -> Result<HostResponse, ClientError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        if let Ok(mut map) = self.pending.lock() {
            map.insert(id, tx);
        }
        self.out_tx
            .send(WireFrame::Request { id, req })
            .await
            .map_err(|_| ClientError::Closed)?;
        rx.await.map_err(|_| ClientError::Closed)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;

    use super::*;
    use crate::server::HostServer;

    #[tokio::test]
    async fn v0_04_decoupled_host_survives_client_disconnect_and_reattaches_under_200ms() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("host.sock");
        let server = Arc::new(HostServer::new(&sock));
        let shutdown = server.shutdown_handle();
        let srv_task = {
            let srv = Arc::clone(&server);
            tokio::spawn(async move { srv.run().await })
        };

        for _ in 0..50 {
            if sock.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // Client A spawns a long-lived interactive shell that emits lines continuously
        // and echoes back anything typed to stdin.
        let (client_a, hello_a) = HostClient::connect(&sock, "client-a").await.unwrap();
        assert!(matches!(hello_a, HostResponse::Hello { protocol_version: 1, .. }));

        let pane_id = match client_a
            .request(HostRequest::PaneSpawn {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    "echo LINE_BEFORE_DISCONNECT; sleep 0.25; echo LINE_WHILE_DETACHED; read line; echo ECHOED:$line".into(),
                ],
                cwd: tmp.path().to_string_lossy().to_string(),
                env: vec![],
                cols: 120,
                rows: 40,
            })
            .await
            .unwrap()
        {
            HostResponse::PaneSpawned { pane_id } => pane_id,
            other => panic!("expected PaneSpawned, got {other:?}"),
        };

        tokio::time::sleep(Duration::from_millis(80)).await;
        // Simulate desktop window crash / close: drop Client A completely!
        drop(client_a);

        // Wait while ZERO clients are connected; child prints LINE_WHILE_DETACHED!
        tokio::time::sleep(Duration::from_millis(350)).await;

        // Fresh Client B connects and reattaches — assert < 200ms!
        let t0 = Instant::now();
        let (client_b, _) = HostClient::connect(&sock, "client-b").await.unwrap();
        let mut events_b = client_b.subscribe();
        let attached = client_b
            .request(HostRequest::PaneAttach {
                pane_id: pane_id.clone(),
                since_seq: None,
            })
            .await
            .unwrap();
        let reattach_elapsed = t0.elapsed();

        let (pane, replay_text) = match attached {
            HostResponse::PaneAttached {
                pane,
                replay_base64,
                truncated,
            } => {
                assert!(!truncated);
                let bytes = STANDARD.decode(replay_base64).unwrap();
                (pane, String::from_utf8_lossy(&bytes).to_string())
            }
            other => panic!("expected PaneAttached, got {other:?}"),
        };

        assert!(
            reattach_elapsed < Duration::from_millis(200),
            "reattach took {reattach_elapsed:?}, budget is 200ms"
        );
        assert!(pane.alive, "child process must stay alive across client disconnect");
        assert!(
            replay_text.contains("LINE_BEFORE_DISCONNECT"),
            "missing pre-disconnect line in replay: {replay_text:?}"
        );
        assert!(
            replay_text.contains("LINE_WHILE_DETACHED"),
            "missing detached output in replay: {replay_text:?}"
        );

        // Send live input from Client B to prove full bidirectional reattachment
        client_b
            .request(HostRequest::PaneInput {
                pane_id: pane_id.clone(),
                data_base64: STANDARD.encode(b"HELLO_FROM_B\n"),
            })
            .await
            .unwrap();

        let mut live_out = String::new();
        let deadline = tokio::time::sleep(Duration::from_secs(3));
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                _ = &mut deadline => break,
                ev = events_b.recv() => {
                    if let Ok(HostEvent::PaneOutput { data_base64, .. }) = ev {
                        let bytes = STANDARD.decode(data_base64).unwrap();
                        live_out.push_str(&String::from_utf8_lossy(&bytes));
                        if live_out.contains("ECHOED:HELLO_FROM_B") {
                            break;
                        }
                    }
                }
            }
        }
        assert!(
            live_out.contains("ECHOED:HELLO_FROM_B"),
            "expected live echo after reattach, got {live_out:?}"
        );

        let _ = shutdown.send(true);
        let _ = srv_task.await;
    }

    #[tokio::test]
    async fn desktop_lease_queues_and_broadcasts_over_ipc() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("lease.sock");
        let server = Arc::new(HostServer::new(&sock));
        let shutdown = server.shutdown_handle();
        let srv_task = {
            let srv = Arc::clone(&server);
            tokio::spawn(async move { srv.run().await })
        };
        for _ in 0..50 {
            if sock.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let (client_a, _) = HostClient::connect(&sock, "worker-a").await.unwrap();
        let (client_b, _) = HostClient::connect(&sock, "worker-b").await.unwrap();

        let lease_a = match client_a
            .request(HostRequest::DesktopLeaseAcquire {
                task_id: "T-10".into(),
                participant: "claude".into(),
                ttl_ms: Some(15_000),
            })
            .await
            .unwrap()
        {
            HostResponse::DesktopLeaseGranted { lease_id, snapshot } => {
                assert_eq!(snapshot.holder.unwrap().task_id, "T-10");
                lease_id
            }
            other => panic!("expected grant, got {other:?}"),
        };

        let acquire_b = tokio::spawn(async move {
            client_b
                .request(HostRequest::DesktopLeaseAcquire {
                    task_id: "T-11".into(),
                    participant: "codex".into(),
                    ttl_ms: Some(15_000),
                })
                .await
        });

        tokio::time::sleep(Duration::from_millis(50)).await;
        match client_a
            .request(HostRequest::DesktopLeaseStatus)
            .await
            .unwrap()
        {
            HostResponse::DesktopLeaseStatus { snapshot } => {
                assert_eq!(snapshot.holder.unwrap().task_id, "T-10");
                assert_eq!(snapshot.queue.len(), 1);
                assert_eq!(snapshot.queue[0].task_id, "T-11");
            }
            other => panic!("expected status, got {other:?}"),
        }

        client_a
            .request(HostRequest::DesktopLeaseRelease { lease_id: lease_a })
            .await
            .unwrap();

        match acquire_b.await.unwrap().unwrap() {
            HostResponse::DesktopLeaseGranted { snapshot, .. } => {
                assert_eq!(snapshot.holder.unwrap().task_id, "T-11");
                assert!(snapshot.queue.is_empty());
            }
            other => panic!("expected grant for B, got {other:?}"),
        }

        let _ = shutdown.send(true);
        let _ = srv_task.await;
    }

    async fn connect_when_ready(sock: &Path, name: &str) -> (HostClient, HostResponse) {
        for _ in 0..200 {
            if let Ok(pair) = HostClient::connect(sock, name).await {
                return pair;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no host came up on {}", sock.display());
    }

    #[tokio::test]
    async fn a_second_host_is_refused_while_the_first_lives_and_a_stale_socket_is_reclaimed() {
        use crate::server::ServerError;

        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("host.sock");

        // What a host that died leaves behind: a socket file nothing listens on.
        drop(std::os::unix::net::UnixListener::bind(&sock).unwrap());
        assert!(sock.exists());

        let first = Arc::new(HostServer::new(&sock));
        let first_shutdown = first.shutdown_handle();
        let first_task = {
            let srv = Arc::clone(&first);
            tokio::spawn(async move { srv.run().await })
        };
        let (client, _) = connect_when_ready(&sock, "first-client").await;

        // A second host on the same socket must refuse, and must not take the socket away.
        let second = HostServer::new(&sock);
        let refused = tokio::time::timeout(Duration::from_secs(2), second.run())
            .await
            .expect("the second host must refuse to start, not serve");
        assert!(
            matches!(refused, Err(ServerError::AlreadyRunning { .. })),
            "expected AlreadyRunning, got {refused:?}"
        );
        assert!(matches!(
            client.request(HostRequest::Ping).await.unwrap(),
            HostResponse::Pong
        ));
        let (late_client, _) = HostClient::connect(&sock, "late-client").await.unwrap();
        assert!(matches!(
            late_client.request(HostRequest::Ping).await.unwrap(),
            HostResponse::Pong
        ));

        let _ = first_shutdown.send(true);
        let _ = first_task.await;
    }

    #[tokio::test]
    async fn a_lock_that_is_let_go_of_a_moment_later_is_not_taken_for_a_living_host() {
        // A host that has just ended can leave its lock held for an instant: a program it
        // was starting then carries a copy of it until that program has started.
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("host.sock");
        let held = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(tmp.path().join("host.sock.lock"))
            .unwrap();
        held.lock().unwrap();
        let letting_go = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            drop(held);
        });

        let server = Arc::new(HostServer::new(&sock));
        let shutdown = server.shutdown_handle();
        let task = {
            let srv = Arc::clone(&server);
            tokio::spawn(async move { srv.run().await })
        };
        let (client, _) = connect_when_ready(&sock, "client").await;
        assert!(matches!(
            client.request(HostRequest::Ping).await.unwrap(),
            HostResponse::Pong
        ));
        let _ = shutdown.send(true);
        assert!(task.await.unwrap().is_ok());
        letting_go.join().unwrap();
    }

    #[tokio::test]
    async fn a_client_that_falls_behind_is_resynced_and_the_pane_runs_to_its_end() {
        use tokio::io::AsyncReadExt;

        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("lag.sock");
        let server = Arc::new(HostServer::new(&sock));
        let shutdown = server.shutdown_handle();
        let srv_task = {
            let srv = Arc::clone(&server);
            tokio::spawn(async move { srv.run().await })
        };
        let (setup, _) = connect_when_ready(&sock, "setup").await;

        // Far more output than the live channel holds, then a marker at the very end.
        let pane_id = match setup
            .request(HostRequest::PaneSpawn {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    "sleep 0.5; head -c 16000000 /dev/zero | tr '\\0' x; echo; echo END_OF_FLOOD"
                        .into(),
                ],
                cwd: tmp.path().to_string_lossy().to_string(),
                env: vec![],
                cols: 120,
                rows: 40,
            })
            .await
            .unwrap()
        {
            HostResponse::PaneSpawned { pane_id } => pane_id,
            other => panic!("expected PaneSpawned, got {other:?}"),
        };

        // A raw client, so the test decides when it reads: it attaches, then stops reading
        // while the pane floods.
        let mut raw = UnixStream::connect(&sock).await.unwrap();
        let attach = WireFrame::Request {
            id: 1,
            req: HostRequest::PaneAttach {
                pane_id: pane_id.clone(),
                since_seq: None,
            },
        };
        let mut line = serde_json::to_string(&attach).unwrap();
        line.push('\n');
        raw.write_all(line.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(3000)).await;

        // Now it reads again. It must be brought up to date and see the end of the output.
        let mut seen_tail = String::new();
        let mut resyncs = 0u32;
        let mut pending = Vec::new();
        let mut buf = vec![0u8; 256 * 1024];
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        'read: while tokio::time::Instant::now() < deadline {
            let n = match tokio::time::timeout(Duration::from_secs(5), raw.read(&mut buf)).await {
                Ok(Ok(n)) if n > 0 => n,
                _ => break,
            };
            pending.extend_from_slice(&buf[..n]);
            while let Some(pos) = pending.iter().position(|&b| b == b'\n') {
                let frame_bytes: Vec<u8> = pending.drain(..=pos).collect();
                let Ok(frame) = serde_json::from_slice::<WireFrame>(&frame_bytes) else {
                    continue;
                };
                let data = match frame {
                    WireFrame::Event {
                        ev: HostEvent::PaneOutput { data_base64, .. },
                    } => data_base64,
                    WireFrame::Event {
                        ev: HostEvent::PaneResync { data_base64, .. },
                    } => {
                        resyncs += 1;
                        data_base64
                    }
                    _ => continue,
                };
                let bytes = STANDARD.decode(data).unwrap();
                let text = String::from_utf8_lossy(&bytes);
                let mut last: Vec<char> = seen_tail.chars().rev().take(96).collect();
                last.reverse();
                let mut newest: Vec<char> = text.chars().rev().take(96).collect();
                newest.reverse();
                last.extend(newest);
                seen_tail = last.into_iter().collect();
                if seen_tail.contains("END_OF_FLOOD") {
                    break 'read;
                }
            }
        }
        assert!(
            seen_tail.contains("END_OF_FLOOD"),
            "a client that fell behind never saw the end of the pane's output (resyncs={resyncs})"
        );
        assert!(resyncs > 0, "the client fell behind, so it must have been resynced");

        let _ = shutdown.send(true);
        let _ = srv_task.await;
    }
}
