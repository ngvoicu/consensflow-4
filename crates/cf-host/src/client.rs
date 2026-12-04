use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cf_proto::{HostEvent, HostRequest, HostResponse, PROTOCOL_VERSION};
use thiserror::Error;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::server::WireFrame;
use crate::wire::{self, LineRead};

/// Timeout for the initial `Hello` handshake.
const HELLO_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("IPC connect error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("host connection closed")]
    Closed,
    #[error("host request timed out after {0:?}")]
    Timeout(Duration),
    /// The host here is of another ConsensFlow 4: it speaks another protocol, and what is asked
    /// of it may be taken otherwise (a field it does not know, dropped without a word).
    #[error("the host here is of another ConsensFlow 4 ({0})")]
    Protocol(String),
}

#[derive(Default)]
struct PendingState {
    closed: bool,
    map: HashMap<u64, oneshot::Sender<HostResponse>>,
}

pub struct HostClient {
    next_id: AtomicU64,
    out_tx: mpsc::Sender<WireFrame>,
    pending: Arc<Mutex<PendingState>>,
    events: broadcast::Sender<HostEvent>,
    /// Set once the host's end of the connection is gone.
    gone: tokio::sync::watch::Receiver<bool>,
}

impl HostClient {
    /// Connects to the host at `socket_path`, of this protocol: one of another is refused
    /// ([`ClientError::Protocol`]), for what is asked of it may be taken otherwise.
    pub async fn connect(
        socket_path: impl AsRef<Path>,
        client_name: impl Into<String>,
    ) -> Result<(Self, HostResponse), ClientError> {
        let (client, hello) = Self::connect_any(socket_path, client_name).await?;
        match &hello {
            HostResponse::Hello { protocol_version, .. } if *protocol_version == PROTOCOL_VERSION => {
                Ok((client, hello))
            }
            HostResponse::Hello { protocol_version, .. } => Err(ClientError::Protocol(format!(
                "it speaks protocol {protocol_version}, this one {PROTOCOL_VERSION}"
            ))),
            HostResponse::Error { message, .. } => Err(ClientError::Protocol(message.clone())),
            other => Err(ClientError::Protocol(format!("it greeted with {other:?}"))),
        }
    }

    /// As [`HostClient::connect`], whatever the host's protocol: for asking a host of another
    /// ConsensFlow 4 to stop, and for nothing else.
    pub async fn connect_any(
        socket_path: impl AsRef<Path>,
        client_name: impl Into<String>,
    ) -> Result<(Self, HostResponse), ClientError> {
        let stream = crate::wire::connect(socket_path.as_ref()).await?;
        let (read_half, mut write_half) = tokio::io::split(stream);
        let (out_tx, mut out_rx) = mpsc::channel::<WireFrame>(128);
        let pending: Arc<Mutex<PendingState>> = Arc::new(Mutex::new(PendingState::default()));
        let (events, _) = broadcast::channel(256);
        let (gone_tx, gone) = tokio::sync::watch::channel(false);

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
            let mut reader = BufReader::new(read_half);
            let mut line_buf = Vec::new();
            while let Ok(LineRead::Line(line)) =
                wire::read_bounded_line(&mut reader, &mut line_buf, wire::MAX_IPC_LINE_BYTES).await
            {
                let Ok(frame) = serde_json::from_str::<WireFrame>(&line) else {
                    continue;
                };
                match frame {
                    WireFrame::Response { id, res } => {
                        let tx = pending_reader.lock().ok().and_then(|mut state| state.map.remove(&id));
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
            // Mark closed under the same lock that guards `pending.map` so no concurrent
            // `request()` can insert a waiter after `map.clear()`.
            if let Ok(mut state) = pending_reader.lock() {
                state.closed = true;
                state.map.clear();
            }
            let _ = gone_tx.send(true);
        });

        let client = Self { next_id: AtomicU64::new(1), out_tx, pending, events, gone };
        let hello = client
            .request_timeout(
                HostRequest::Hello { protocol_version: PROTOCOL_VERSION, client_name: client_name.into() },
                HELLO_TIMEOUT,
            )
            .await?;
        Ok((client, hello))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<HostEvent> {
        self.events.subscribe()
    }

    /// Comes back when the host is gone from the other end, and at once when it already is.
    pub async fn closed(&self) {
        let mut gone = self.gone.clone();
        // An error here means the reader itself is gone, which is the same answer.
        let _ = gone.wait_for(|gone| *gone).await;
    }

    pub async fn request(&self, req: HostRequest) -> Result<HostResponse, ClientError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let Ok(mut state) = self.pending.lock() else {
                return Err(ClientError::Closed);
            };
            if state.closed {
                return Err(ClientError::Closed);
            }
            state.map.insert(id, tx);
        }
        // Always remove `id` from `pending` if `out_tx.send` fails or the future is cancelled.
        struct PendingGuard<'a> {
            pending: &'a Mutex<PendingState>,
            id: u64,
        }
        impl Drop for PendingGuard<'_> {
            fn drop(&mut self) {
                if let Ok(mut state) = self.pending.lock() {
                    state.map.remove(&self.id);
                }
            }
        }
        let _guard = PendingGuard { pending: &self.pending, id };
        self.out_tx.send(WireFrame::Request { id, req }).await.map_err(|_| ClientError::Closed)?;
        rx.await.map_err(|_| ClientError::Closed)
    }

    pub async fn request_timeout(&self, req: HostRequest, timeout: Duration) -> Result<HostResponse, ClientError> {
        tokio::time::timeout(timeout, self.request(req)).await.map_err(|_| ClientError::Timeout(timeout))?
    }
}

// Unix sockets and `/bin/sh` throughout.
#[cfg(all(test, unix))]
mod tests {
    use std::time::{Duration, Instant};

    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use tokio::io::AsyncBufReadExt as _;
    use tokio::net::UnixStream;

    use super::*;
    use crate::server::HostServer;

    /// A host of another ConsensFlow 4: it answers a greeting of this protocol as one of the
    /// protocol before it does, and serves what is asked of it after that.
    #[cfg(unix)]
    #[allow(clippy::unwrap_used, reason = "a test's stand-in host: a failure here is the test's answer")]
    async fn an_older_host(sock: &std::path::Path) {
        let listener = tokio::net::UnixListener::bind(sock).unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let (read, mut write) = tokio::io::split(stream);
                    let mut lines = BufReader::new(read).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let asked: serde_json::Value = serde_json::from_str(&line).unwrap();
                        let res = if asked["op"] == "hello" {
                            serde_json::json!({ "kind": "error", "code": "protocol-mismatch", "message": format!("expected protocol {}, got {}", PROTOCOL_VERSION - 1, PROTOCOL_VERSION) })
                        } else {
                            serde_json::json!({ "kind": "ok" })
                        };
                        let mut frame = serde_json::json!({ "frame": "response", "id": asked["id"] });
                        for (key, value) in res.as_object().unwrap() {
                            frame[key] = value.clone();
                        }
                        let mut out = frame.to_string();
                        out.push('\n');
                        if write.write_all(out.as_bytes()).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_host_of_another_protocol_is_refused_and_can_still_be_asked_to_stop() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("host.sock");
        an_older_host(&sock).await;
        let refused = HostClient::connect(&sock, "cf4").await.err().expect("a host of another protocol is refused");
        assert!(matches!(&refused, ClientError::Protocol(said) if said.contains("expected protocol")), "{refused}");
        // To be stopped, it is spoken to whatever its protocol.
        let (client, _) = HostClient::connect_any(&sock, "cf4").await.unwrap();
        assert!(matches!(client.request(HostRequest::Shutdown).await.unwrap(), HostResponse::Ok));
    }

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
        assert!(matches!(hello_a, HostResponse::Hello { protocol_version: PROTOCOL_VERSION, .. }));
        // A client from before the answers changed says the older number, and is told so:
        // it would wait for ever for an answer it cannot read.
        let older = client_a
            .request(HostRequest::Hello { protocol_version: 1, client_name: "a window from before".into() })
            .await
            .unwrap();
        assert!(
            matches!(&older, HostResponse::Error { message, .. } if *message == format!("expected protocol {PROTOCOL_VERSION}, got 1")),
            "{older:?}"
        );

        let pane_id = match client_a
            .request(HostRequest::PaneSpawn {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    "echo LINE_BEFORE_DISCONNECT; sleep 0.25; echo LINE_WHILE_DETACHED; read line; echo ECHOED:$line"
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

        tokio::time::sleep(Duration::from_millis(80)).await;
        // Simulate desktop window crash / close: drop Client A completely!
        drop(client_a);

        // Wait while ZERO clients are connected; child prints LINE_WHILE_DETACHED!
        tokio::time::sleep(Duration::from_millis(350)).await;

        // Fresh Client B connects and reattaches — assert < 200ms!
        let t0 = Instant::now();
        let (client_b, _) = HostClient::connect(&sock, "client-b").await.unwrap();
        let mut events_b = client_b.subscribe();
        let attached =
            client_b.request(HostRequest::PaneAttach { pane_id: pane_id.clone(), since_seq: None }).await.unwrap();
        let reattach_elapsed = t0.elapsed();

        let (pane, replay_text) = match attached {
            HostResponse::PaneAttached { pane, replay_base64, truncated, .. } => {
                assert!(!truncated);
                let bytes = STANDARD.decode(replay_base64).unwrap();
                (pane, String::from_utf8_lossy(&bytes).to_string())
            }
            other => panic!("expected PaneAttached, got {other:?}"),
        };

        assert!(reattach_elapsed < Duration::from_millis(200), "reattach took {reattach_elapsed:?}, budget is 200ms");
        assert!(pane.alive, "child process must stay alive across client disconnect");
        assert!(
            replay_text.contains("LINE_BEFORE_DISCONNECT"),
            "missing pre-disconnect line in replay: {replay_text:?}"
        );
        assert!(replay_text.contains("LINE_WHILE_DETACHED"), "missing detached output in replay: {replay_text:?}");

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
        assert!(live_out.contains("ECHOED:HELLO_FROM_B"), "expected live echo after reattach, got {live_out:?}");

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
        match client_a.request(HostRequest::DesktopLeaseStatus).await.unwrap() {
            HostResponse::DesktopLeaseStatus { snapshot } => {
                assert_eq!(snapshot.holder.unwrap().task_id, "T-10");
                assert_eq!(snapshot.queue.len(), 1);
                assert_eq!(snapshot.queue[0].task_id, "T-11");
            }
            other => panic!("expected status, got {other:?}"),
        }

        client_a.request(HostRequest::DesktopLeaseRelease { lease_id: lease_a }).await.unwrap();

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
        assert!(matches!(refused, Err(ServerError::AlreadyRunning { .. })), "expected AlreadyRunning, got {refused:?}");
        assert!(matches!(client.request(HostRequest::Ping).await.unwrap(), HostResponse::Pong));
        let (late_client, _) = HostClient::connect(&sock, "late-client").await.unwrap();
        assert!(matches!(late_client.request(HostRequest::Ping).await.unwrap(), HostResponse::Pong));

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
        assert!(matches!(client.request(HostRequest::Ping).await.unwrap(), HostResponse::Pong));
        let _ = shutdown.send(true);
        assert!(task.await.unwrap().is_ok());
        letting_go.join().unwrap();
    }

    #[tokio::test]
    async fn a_showing_that_was_replaced_does_not_end_the_one_that_took_its_place() {
        // A window shows a pane afresh (it fell behind, or the host came back): the new
        // showing begins at once, and the old one's ending arrives a moment later. The old
        // ending names the old showing, and the pane goes on being sent to the new one.
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("afresh.sock");
        let server = Arc::new(HostServer::new(&sock));
        let shutdown = server.shutdown_handle();
        let srv_task = {
            let srv = Arc::clone(&server);
            tokio::spawn(async move { srv.run().await })
        };
        let (client, _) = connect_when_ready(&sock, "the window").await;
        let pane_id = match client
            .request(HostRequest::PaneSpawn {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    "stty -echo; for word in ONE TWO THREE; do read line; echo $word; done; sleep 5".into(),
                ],
                cwd: tmp.path().to_string_lossy().to_string(),
                env: vec![],
                cols: 80,
                rows: 24,
            })
            .await
            .unwrap()
        {
            HostResponse::PaneSpawned { pane_id } => pane_id,
            other => panic!("expected PaneSpawned, got {other:?}"),
        };
        let attach = || HostRequest::PaneAttach { pane_id: pane_id.clone(), since_seq: None };
        let detach = |attach: Option<u64>| HostRequest::PaneDetach { pane_id: pane_id.clone(), attach };
        let enter = || HostRequest::PaneInput { pane_id: pane_id.clone(), data_base64: STANDARD.encode(b"\n") };
        async fn pieces(events: &mut broadcast::Receiver<HostEvent>, wait_ms: u64) -> usize {
            let mut seen = 0;
            let until = tokio::time::Instant::now() + Duration::from_millis(wait_ms);
            while let Ok(Ok(event)) = tokio::time::timeout_at(until, events.recv()).await {
                if matches!(event, HostEvent::PaneOutput { .. }) {
                    seen += 1;
                }
            }
            seen
        }
        let shown = |reply: HostResponse| match reply {
            HostResponse::PaneAttached { attach, .. } => attach,
            other => panic!("expected PaneAttached, got {other:?}"),
        };

        let mut events = client.subscribe();
        let old = shown(client.request(attach()).await.unwrap());
        let new = shown(client.request(attach()).await.unwrap());
        assert_ne!(old, new, "two showings were given one number");
        tokio::time::sleep(Duration::from_millis(300)).await;
        let _ = pieces(&mut events, 50).await;

        // The old showing's ending arrives after the new showing began.
        assert_eq!(client.request(detach(Some(old))).await.unwrap(), HostResponse::Ok);
        client.request(enter()).await.unwrap();
        assert!(pieces(&mut events, 600).await > 0, "the new showing was ended by the old one's ending");

        // The new showing's own ending ends it.
        assert_eq!(client.request(detach(Some(new))).await.unwrap(), HostResponse::Ok);
        client.request(enter()).await.unwrap();
        assert_eq!(pieces(&mut events, 600).await, 0, "sent after its own ending");

        // An ending that names no showing ends whichever there is.
        let _ = shown(client.request(attach()).await.unwrap());
        assert_eq!(client.request(detach(None)).await.unwrap(), HostResponse::Ok);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let _ = pieces(&mut events, 50).await;

        // The window's connection is made anew, and the old terminal's ending arrives on
        // the new one: no showing there has the old one's number.
        let (again, _) = connect_when_ready(&sock, "the window, connected again").await;
        let mut events = again.subscribe();
        let anew = shown(again.request(attach()).await.unwrap());
        assert!(anew != old && anew != new, "a number was given a second time");
        tokio::time::sleep(Duration::from_millis(300)).await;
        let _ = pieces(&mut events, 50).await;
        assert_eq!(again.request(detach(Some(old))).await.unwrap(), HostResponse::Ok);
        again.request(enter()).await.unwrap();
        assert!(pieces(&mut events, 600).await > 0, "ended by the ending of a showing on the connection before");

        let _ = shutdown.send(true);
        assert!(srv_task.await.unwrap().is_ok());
    }

    #[tokio::test]
    async fn a_client_is_told_when_its_host_is_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("gone.sock");
        let server = Arc::new(HostServer::new(&sock));
        let shutdown = server.shutdown_handle();
        let srv_task = {
            let srv = Arc::clone(&server);
            tokio::spawn(async move { srv.run().await })
        };
        let (client, _) = connect_when_ready(&sock, "the window").await;
        // While the host lives, nothing says it is gone.
        assert!(tokio::time::timeout(Duration::from_millis(200), client.closed()).await.is_err());
        let _ = shutdown.send(true);
        assert!(srv_task.await.unwrap().is_ok());
        tokio::time::timeout(Duration::from_secs(5), client.closed())
            .await
            .expect("the client was never told its host is gone");
        // Asked again later, it says so at once; and a request is refused, not left waiting.
        tokio::time::timeout(Duration::from_secs(1), client.closed()).await.unwrap();
        assert!(matches!(client.request(HostRequest::Ping).await, Err(ClientError::Closed)));
    }

    #[tokio::test]
    async fn a_second_host_on_the_same_home_is_refused_whatever_socket_it_is_given() {
        use crate::server::ServerError;
        use crate::BoardConfig;

        // Two hosts on one board store would each start terminals for the same members.
        let tmp = tempfile::tempdir().unwrap();
        let config = || BoardConfig {
            ledger_path: tmp.path().join("home/board.sqlite3"),
            launches_root: tmp.path().join("home/launches"),
            cf4: "/usr/bin/true".into(),
            env: cf_base::env::Env::from_pairs([("HOME", tmp.path().join("home").into_os_string())]),
            harnesses: Vec::new(),
            leftovers: crate::Leftovers::default(),
            #[cfg(any(test, feature = "fault-inject"))]
            crash_at: None,
        };
        let first_sock = tmp.path().join("first.sock");
        let first = Arc::new(HostServer::new(&first_sock).with_board(config()));
        let stop_first = first.shutdown_handle();
        let first_task = {
            let server = Arc::clone(&first);
            tokio::spawn(async move { server.run().await })
        };
        let _ = connect_when_ready(&first_sock, "the person").await;

        let second_sock = tmp.path().join("second.sock");
        let second = HostServer::new(&second_sock).with_board(config());
        let refused = tokio::time::timeout(Duration::from_secs(5), second.run()).await;
        match refused {
            Ok(Err(ServerError::HomeInUse { store })) => {
                assert_eq!(store, tmp.path().join("home/board.sqlite3"));
            }
            Ok(other) => panic!("expected the second host to be refused for the home, got {other:?}"),
            Err(_) => panic!("a second host started on a home that has one"),
        }
        // It took nothing: no socket of its own is left behind.
        assert!(!second_sock.exists());

        // With the first gone, another host on that home starts.
        let _ = stop_first.send(true);
        assert!(first_task.await.unwrap().is_ok());
        let third = Arc::new(HostServer::new(&second_sock).with_board(config()));
        let stop_third = third.shutdown_handle();
        let third_task = {
            let server = Arc::clone(&third);
            tokio::spawn(async move { server.run().await })
        };
        let _ = connect_when_ready(&second_sock, "the person").await;
        let _ = stop_third.send(true);
        assert!(third_task.await.unwrap().is_ok());
    }

    #[tokio::test]
    async fn a_pane_is_sent_once_to_a_client_however_often_it_attaches_and_not_after_it_detaches() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("once.sock");
        let server = Arc::new(HostServer::new(&sock));
        let shutdown = server.shutdown_handle();
        let srv_task = {
            let srv = Arc::clone(&server);
            tokio::spawn(async move { srv.run().await })
        };
        let (client, _) = connect_when_ready(&sock, "the window").await;
        // Says a word each time a line is typed into it.
        let pane_id = match client
            .request(HostRequest::PaneSpawn {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    "stty -echo; for word in ONE TWO THREE; do read line; echo $word; done; sleep 5".into(),
                ],
                cwd: tmp.path().to_string_lossy().to_string(),
                env: vec![],
                cols: 80,
                rows: 24,
            })
            .await
            .unwrap()
        {
            HostResponse::PaneSpawned { pane_id } => pane_id,
            other => panic!("expected PaneSpawned, got {other:?}"),
        };
        let attach = || HostRequest::PaneAttach { pane_id: pane_id.clone(), since_seq: None };
        let enter = || HostRequest::PaneInput { pane_id: pane_id.clone(), data_base64: STANDARD.encode(b"\n") };
        // What the client is sent of the pane's output within a moment: each piece's number.
        async fn pieces(events: &mut broadcast::Receiver<HostEvent>, wait_ms: u64) -> Vec<u64> {
            let mut seen = Vec::new();
            let until = tokio::time::Instant::now() + Duration::from_millis(wait_ms);
            while let Ok(Ok(event)) = tokio::time::timeout_at(until, events.recv()).await {
                if let HostEvent::PaneOutput { seq, .. } = event {
                    seen.push(seq);
                }
            }
            seen
        }

        // The window shows the pane, and shows it again (a second view of the same pane).
        let mut events = client.subscribe();
        assert!(matches!(client.request(attach()).await.unwrap(), HostResponse::PaneAttached { .. }));
        assert!(matches!(client.request(attach()).await.unwrap(), HostResponse::PaneAttached { .. }));
        tokio::time::sleep(Duration::from_millis(300)).await;
        let _ = pieces(&mut events, 50).await;
        client.request(enter()).await.unwrap();
        let once = pieces(&mut events, 600).await;
        assert!(!once.is_empty(), "nothing of the pane's output was sent");
        let mut distinct = once.clone();
        distinct.dedup();
        assert_eq!(once, distinct, "a piece of output was sent twice");

        // It stops showing the pane: nothing more of it is sent.
        assert_eq!(
            client.request(HostRequest::PaneDetach { pane_id: pane_id.clone(), attach: None }).await.unwrap(),
            HostResponse::Ok
        );
        client.request(enter()).await.unwrap();
        assert_eq!(pieces(&mut events, 600).await, Vec::<u64>::new(), "sent after it detached");

        // Shown again, the history holds what was missed, and what comes next is sent once.
        let HostResponse::PaneAttached { replay_base64, .. } = client.request(attach()).await.unwrap() else {
            panic!("expected PaneAttached");
        };
        let history = String::from_utf8_lossy(&STANDARD.decode(replay_base64).unwrap()).into_owned();
        assert!(history.contains("ONE") && history.contains("TWO"), "{history:?}");
        client.request(enter()).await.unwrap();
        let again = pieces(&mut events, 600).await;
        assert_eq!(again.len(), 1, "{again:?}");

        let _ = shutdown.send(true);
        assert!(srv_task.await.unwrap().is_ok());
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
                    "sleep 0.5; head -c 16000000 /dev/zero | tr '\\0' x; echo; echo END_OF_FLOOD".into(),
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
        let attach =
            WireFrame::Request { id: 1, req: HostRequest::PaneAttach { pane_id: pane_id.clone(), since_seq: None } };
        let mut line = serde_json::to_string(&attach).unwrap();
        line.push('\n');
        raw.write_all(line.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(3000)).await;

        // Now it reads again. It must be brought up to date and see the end of the output.
        let mut seen_tail = String::new();
        let mut resyncs = 0u32;
        let mut pending = Vec::new();
        let mut buf = vec![0u8; 256 * 1024];
        // The reading ends at the marker. The limits are for a host that hangs, and are wide:
        // sixteen megabytes through a host on a machine that is busy with other builds took
        // more than twenty seconds once, and the test said the client was never brought up
        // to date when it only had not been yet.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
        'read: while tokio::time::Instant::now() < deadline {
            let n = match tokio::time::timeout(Duration::from_secs(60), raw.read(&mut buf)).await {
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
                    WireFrame::Event { ev: HostEvent::PaneOutput { data_base64, .. } } => data_base64,
                    WireFrame::Event { ev: HostEvent::PaneResync { data_base64, .. } } => {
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

    #[tokio::test]
    async fn disconnected_lease_waiter_is_cancelled_and_never_locks_out_the_desktop() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("lease-drop.sock");
        let server = Arc::new(HostServer::new(&sock));
        let shutdown = server.shutdown_handle();
        let srv_task = {
            let srv = Arc::clone(&server);
            tokio::spawn(async move { srv.run().await })
        };

        let (holder, _) = connect_when_ready(&sock, "holder").await;
        let lease1 = match holder
            .request(HostRequest::DesktopLeaseAcquire {
                task_id: "T-1".into(),
                participant: "claude".into(),
                ttl_ms: Some(30_000),
            })
            .await
            .unwrap()
        {
            HostResponse::DesktopLeaseGranted { lease_id, .. } => lease_id,
            other => panic!("expected DesktopLeaseGranted, got {other:?}"),
        };

        // Raw client queues for the lease and disconnects abruptly without releasing.
        let mut raw = UnixStream::connect(&sock).await.unwrap();
        let req = WireFrame::Request {
            id: 1,
            req: HostRequest::DesktopLeaseAcquire {
                task_id: "T-ghost".into(),
                participant: "codex".into(),
                ttl_ms: Some(60_000),
            },
        };
        let mut line = serde_json::to_string(&req).unwrap();
        line.push('\n');
        raw.write_all(line.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(raw);
        tokio::time::sleep(Duration::from_millis(80)).await;

        // Releasing holder must leave the lease free for the next real client immediately.
        holder.request(HostRequest::DesktopLeaseRelease { lease_id: lease1 }).await.unwrap();
        let (next, _) = connect_when_ready(&sock, "next").await;
        let granted = next
            .request_timeout(
                HostRequest::DesktopLeaseAcquire {
                    task_id: "T-2".into(),
                    participant: "pi".into(),
                    ttl_ms: Some(10_000),
                },
                Duration::from_secs(2),
            )
            .await
            .unwrap();
        assert!(matches!(granted, HostResponse::DesktopLeaseGranted { .. }), "{granted:?}");

        let _ = shutdown.send(true);
        let _ = srv_task.await;
    }

    #[tokio::test]
    async fn malformed_and_oversized_frames_return_structured_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("bad-frames.sock");
        let server = Arc::new(HostServer::new(&sock));
        let shutdown = server.shutdown_handle();
        let srv_task = {
            let srv = Arc::clone(&server);
            tokio::spawn(async move { srv.run().await })
        };
        let _ = connect_when_ready(&sock, "ready").await;

        let raw = UnixStream::connect(&sock).await.unwrap();
        let (r, mut w) = tokio::io::split(raw);
        let mut lines = BufReader::new(r).lines();
        w.write_all(b"{\"frame\":\"request\",\"id\":42,\"req\":{\"op\":\"bogus\"}}\n").await.unwrap();
        let reply = lines.next_line().await.unwrap().unwrap();
        let parsed: WireFrame = serde_json::from_str(&reply).unwrap();
        assert!(
            matches!(parsed, WireFrame::Response { id: 42, res: HostResponse::Error { ref code, .. } } if code == "invalid-frame"),
            "{parsed:?}"
        );

        let huge = "x".repeat(crate::wire::MAX_REQUEST_LINE_BYTES + 128) + "\n";
        w.write_all(huge.as_bytes()).await.unwrap();
        let reply = lines.next_line().await.unwrap().unwrap();
        let parsed: WireFrame = serde_json::from_str(&reply).unwrap();
        assert!(
            matches!(parsed, WireFrame::Response { id: 0, res: HostResponse::Error { ref code, .. } } if code == "frame-too-large"),
            "{parsed:?}"
        );

        let _ = shutdown.send(true);
        let _ = srv_task.await;
    }
}
