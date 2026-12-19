use std::path::Path;
use std::time::Duration;

use cf_proto::{HostEvent, HostRequest, HostResponse};
use thiserror::Error;
use tokio::sync::broadcast;

use crate::session::{HelloOptions, HostHelloInfo, HostSession, SessionError};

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

impl From<SessionError> for ClientError {
    fn from(err: SessionError) -> Self {
        match err {
            SessionError::Io(e) => Self::Io(e),
            SessionError::Json(e) => Self::Json(e),
            SessionError::Closed => Self::Closed,
            SessionError::Timeout(d) => Self::Timeout(d),
            SessionError::Protocol(s) => Self::Protocol(s),
            SessionError::Ssh(e) => Self::Io(std::io::Error::other(e.to_string())),
        }
    }
}

pub struct HostClient {
    session: HostSession,
}

impl HostClient {
    /// Connects to the host at `socket_path`, of this protocol, subscribing to global host events
    /// (honored only when verified as a Person session outside team member terminals).
    pub async fn connect(
        socket_path: impl AsRef<Path>,
        client_name: impl Into<String>,
    ) -> Result<(Self, HostResponse), ClientError> {
        Self::connect_with(socket_path, HelloOptions::local(client_name).with_events(true)).await
    }

    /// Connects to the host at `socket_path`, of this protocol, using explicit [`HelloOptions`].
    pub async fn connect_with(
        socket_path: impl AsRef<Path>,
        opts: HelloOptions,
    ) -> Result<(Self, HostResponse), ClientError> {
        let (session, info) = HostSession::connect_local(socket_path, opts).await?;
        let hello = info.to_response();
        Ok((Self { session }, hello))
    }

    /// As [`HostClient::connect`], whatever the host's protocol: for asking a host of another
    /// ConsensFlow 4 to stop, and for nothing else.
    pub async fn connect_any(
        socket_path: impl AsRef<Path>,
        client_name: impl Into<String>,
    ) -> Result<(Self, HostResponse), ClientError> {
        let (session, hello) = HostSession::connect_local_any(socket_path, HelloOptions::local(client_name)).await?;
        Ok((Self { session }, hello))
    }

    /// Wraps an already-connected [`HostSession`] (local or SSH).
    pub fn from_session(session: HostSession) -> Self {
        Self { session }
    }

    /// Host metadata exchanged during `Hello`, when available.
    pub fn hello_info(&self) -> Option<&HostHelloInfo> {
        self.session.hello_info()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<HostEvent> {
        self.session.subscribe()
    }

    /// Comes back when the host is gone from the other end, and at once when it already is.
    pub async fn closed(&self) {
        self.session.closed().await;
    }

    pub async fn request(&self, req: HostRequest) -> Result<HostResponse, ClientError> {
        self.session.request(req).await.map_err(ClientError::from)
    }

    pub async fn request_timeout(&self, req: HostRequest, timeout: Duration) -> Result<HostResponse, ClientError> {
        self.session.request_timeout(req, timeout).await.map_err(ClientError::from)
    }
}

// Unix sockets and `/bin/sh` throughout.
#[cfg(all(test, unix))]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use cf_proto::{MIN_PROTOCOL_VERSION, PROTOCOL_VERSION};
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
    use tokio::net::UnixStream;

    use super::*;
    use crate::server::{HostServer, WireFrame};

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

    /// `UPD-17`: the host advertises `"update-readiness"` and answers it (with no board, nothing
    /// to cut); it is the person's alone; a client of no common protocol is told the host's
    /// version and both ranges.
    #[cfg(unix)]
    #[tokio::test]
    async fn update_readiness_is_advertised_answered_and_the_persons_alone() {
        assert!(crate::server::persons_alone(&HostRequest::UpdateReadiness));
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

        let (client, hello) = HostClient::connect(&sock, "updater").await.unwrap();
        let HostResponse::Hello { capabilities, .. } = &hello else { panic!("{hello:?}") };
        assert!(capabilities.iter().any(|c| c == "update-readiness"), "{capabilities:?}");
        assert_eq!(
            client.request(HostRequest::UpdateReadiness).await.unwrap(),
            HostResponse::UpdateReadiness { active_turns: 0, blockers: Vec::new(), open_projects: Vec::new() }
        );

        let older = client
            .request(HostRequest::Hello {
                protocol_version: 16,
                client_name: "an older window".into(),
                min_protocol: Some(15),
                max_protocol: Some(16),
                client_version: None,
                session_mode: None,
                subscribe_events: None,
            })
            .await
            .unwrap();
        let HostResponse::Error { code, message } = older else { panic!("{older:?}") };
        assert_eq!(code, "protocol-mismatch");
        assert!(message.starts_with("expected protocol"), "{message}");
        assert!(message.contains(&format!("{MIN_PROTOCOL_VERSION}..={PROTOCOL_VERSION}")), "{message}");
        assert!(message.contains("got 15..=16"), "{message}");
        assert!(message.contains(&format!("host_version {}", env!("CARGO_PKG_VERSION"))), "{message}");

        let _ = shutdown.send(true);
        let _ = srv_task.await;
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
            .request(HostRequest::Hello {
                protocol_version: 1,
                client_name: "a window from before".into(),
                min_protocol: None,
                max_protocol: None,
                client_version: None,
                session_mode: None,
                subscribe_events: None,
            })
            .await
            .unwrap();
        assert!(
            matches!(&older, HostResponse::Error { message, .. } if *message == format!(
                "expected protocol {MIN_PROTOCOL_VERSION}..={PROTOCOL_VERSION}, got 1..=1 (host_version {})",
                env!("CARGO_PKG_VERSION")
            )),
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

    // Both clients share a real lease manager, isolated from other hosts on this desktop.
    fn lease_test_server(sock: &Path) -> Arc<HostServer> {
        use crate::desktop::{agent_desktop::AgentDesktopEngine, DesktopLeaseController, DesktopService};

        let leases = crate::DesktopLeaseManager::with_lock_path(sock.with_extension("lock"));
        let desktop = DesktopService::with_adapter_and_controller(
            Arc::new(AgentDesktopEngine::new()),
            Arc::new(DesktopLeaseController::with_manager(Arc::new(leases))),
        );
        desktop.set_state_root(sock.with_extension("state"));
        Arc::new(HostServer::new(sock).with_desktop(Arc::new(desktop)))
    }

    #[tokio::test]
    async fn desktop_lease_queues_and_broadcasts_over_ipc() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("lease.sock");
        let server = lease_test_server(&sock);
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

        let (client_a, hello_a) = HostClient::connect(&sock, "owner-a").await.unwrap();
        let (client_b, _) = HostClient::connect(&sock, "owner-b").await.unwrap();
        let (host_id, boot_id) = match hello_a {
            HostResponse::Hello { host_id, boot_id, .. } => (host_id, boot_id),
            other => panic!("expected hello, got {other:?}"),
        };

        // Arm supervision on client_a with matching host & boot identity.
        match client_a
            .request(HostRequest::DesktopSuperviseArm {
                expected_host_id: Some(host_id.clone()),
                expected_boot_id: Some(boot_id.clone()),
                ttl_ms: Some(10_000),
                auto_restore: false,
            })
            .await
            .unwrap()
        {
            HostResponse::DesktopLeaseStatus { snapshot } => {
                assert!(snapshot.armed && !snapshot.stop_latched);
                assert_eq!(snapshot.host_id, host_id);
                assert_eq!(snapshot.boot_id, boot_id);
            }
            other => panic!("expected status, got {other:?}"),
        }

        // Another client cannot renew client_a's supervision, but can read status.
        let wrong_owner = client_b
            .request(HostRequest::DesktopSuperviseRenew {
                expected_host_id: Some(host_id.clone()),
                expected_boot_id: Some(boot_id.clone()),
                ttl_ms: Some(10_000),
            })
            .await
            .unwrap();
        assert!(
            matches!(wrong_owner, HostResponse::Error { ref code, .. } if code == "not-allowed"),
            "{wrong_owner:?}"
        );

        match client_a
            .request(HostRequest::DesktopSuperviseRenew {
                expected_host_id: Some(host_id.clone()),
                expected_boot_id: Some(boot_id.clone()),
                ttl_ms: Some(10_000),
            })
            .await
            .unwrap()
        {
            HostResponse::DesktopLeaseStatus { snapshot } => assert!(snapshot.armed),
            other => panic!("expected renewed status, got {other:?}"),
        }

        match client_b.request(HostRequest::DesktopLeaseStatus).await.unwrap() {
            HostResponse::DesktopLeaseStatus { snapshot } => assert!(snapshot.armed),
            other => panic!("expected status, got {other:?}"),
        }

        // Force-stop acknowledges receipt & completion and latches stop.
        match client_b
            .request(HostRequest::DesktopLeaseForceStop {
                expected_host_id: Some(host_id),
                expected_boot_id: Some(boot_id),
            })
            .await
            .unwrap()
        {
            HostResponse::DesktopStopAck { received, completed, snapshot } => {
                assert!(received && completed);
                assert!(snapshot.stop_latched && !snapshot.armed);
                assert_eq!(snapshot.state, cf_proto::DesktopLeaseState::StoppedLatched);
            }
            other => panic!("expected stop ack, got {other:?}"),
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
            #[cfg(feature = "fault-inject")]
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

        // A raw client, so the test decides when it reads: it handshakes, attaches, then stops
        // reading while the pane floods.
        let mut raw = UnixStream::connect(&sock).await.unwrap();
        let hello = WireFrame::Request {
            id: 0,
            req: HostRequest::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_name: "raw-flood".into(),
                min_protocol: None,
                max_protocol: None,
                client_version: None,
                session_mode: None,
                subscribe_events: None,
            },
        };
        let attach =
            WireFrame::Request { id: 1, req: HostRequest::PaneAttach { pane_id: pane_id.clone(), since_seq: None } };
        let line = format!("{}\n{}\n", serde_json::to_string(&hello).unwrap(), serde_json::to_string(&attach).unwrap());
        raw.write_all(line.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(3000)).await;

        // Now it reads again. It must be brought up to date and see the end of the output.
        let mut seen_tail = String::new();
        let mut resyncs = 0u32;
        let mut pending = Vec::new();
        let mut buf = vec![0u8; 256 * 1024];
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
                    WireFrame::Event { ev: HostEvent::PaneReplayChunk { data_base64, done, .. } } => {
                        if done {
                            resyncs += 1;
                        }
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
        let server = lease_test_server(&sock);
        let shutdown = server.shutdown_handle();
        let srv_task = {
            let srv = Arc::clone(&server);
            tokio::spawn(async move { srv.run().await })
        };

        // Wait until the host socket is bound before opening a raw client connection.
        let (ready, ready_hello) = connect_when_ready(&sock, "ready").await;
        let (host_id, boot_id) = match ready_hello {
            HostResponse::Hello { host_id, boot_id, .. } => (host_id, boot_id),
            other => panic!("expected Hello, got {other:?}"),
        };
        drop(ready);

        // Raw client arms supervision and disconnects abruptly: host disarms cleanly.
        let mut raw = UnixStream::connect(&sock).await.unwrap();
        let hello = WireFrame::Request {
            id: 0,
            req: HostRequest::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_name: "ghost-supervisor".into(),
                min_protocol: None,
                max_protocol: None,
                client_version: None,
                session_mode: None,
                subscribe_events: None,
            },
        };
        let req = WireFrame::Request {
            id: 1,
            req: HostRequest::DesktopSuperviseArm {
                expected_host_id: Some(host_id.clone()),
                expected_boot_id: Some(boot_id.clone()),
                ttl_ms: Some(30_000),
                auto_restore: false,
            },
        };
        let line = format!("{}\n{}\n", serde_json::to_string(&hello).unwrap(), serde_json::to_string(&req).unwrap());
        raw.write_all(line.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(raw);
        tokio::time::sleep(Duration::from_millis(80)).await;

        let (next, _) = connect_when_ready(&sock, "next").await;
        match next.request_timeout(HostRequest::DesktopLeaseStatus, Duration::from_secs(2)).await.unwrap() {
            HostResponse::DesktopLeaseStatus { snapshot } => {
                assert!(!snapshot.armed, "disconnecting supervisor must disarm supervision: {snapshot:?}");
                assert!(snapshot.holder.is_none());
            }
            other => panic!("expected DesktopLeaseStatus, got {other:?}"),
        }
        // Re-arming on the new connection succeeds cleanly.
        match next
            .request_timeout(
                HostRequest::DesktopSuperviseArm {
                    expected_host_id: Some(host_id),
                    expected_boot_id: Some(boot_id),
                    ttl_ms: Some(10_000),
                    auto_restore: false,
                },
                Duration::from_secs(2),
            )
            .await
            .unwrap()
        {
            HostResponse::DesktopLeaseStatus { snapshot } => assert!(snapshot.armed),
            other => panic!("expected armed DesktopLeaseStatus, got {other:?}"),
        }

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

    #[tokio::test]
    async fn rm01_mandatory_hello_gate_and_stable_host_id_across_restarts() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("rm01.sock");

        // Start host #1.
        let server1 = Arc::new(HostServer::new(&sock));
        let stop1 = server1.shutdown_handle();
        let t1 = tokio::spawn({
            let s = Arc::clone(&server1);
            async move { s.run().await }
        });
        let (_ready, hello1) = connect_when_ready(&sock, "probe-1").await;
        let info1 = HostHelloInfo::from_response(&hello1).unwrap();
        assert!(!info1.host_id.is_empty());
        assert!(!info1.boot_id.is_empty());
        assert!(!info1.os.is_empty());
        assert!(!info1.arch.is_empty());
        assert!(info1.capabilities.contains(&"chunked-replay".to_owned()));

        // Raw client sending Ping without Hello first is rejected with `handshake-required`.
        let raw = UnixStream::connect(&sock).await.unwrap();
        let (r, mut w) = tokio::io::split(raw);
        let mut lines = BufReader::new(r).lines();
        let ping = WireFrame::Request { id: 7, req: HostRequest::Ping };
        w.write_all(format!("{}\n", serde_json::to_string(&ping).unwrap()).as_bytes()).await.unwrap();
        let reply: WireFrame = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert!(
            matches!(reply, WireFrame::Response { id: 7, res: HostResponse::Error { ref code, .. } } if code == "handshake-required"),
            "{reply:?}"
        );

        let _ = stop1.send(true);
        let _ = t1.await;

        // Start host #2 on the same directory: host_id stays identical, boot_id rotates.
        let server2 = Arc::new(HostServer::new(&sock));
        let stop2 = server2.shutdown_handle();
        let t2 = tokio::spawn({
            let s = Arc::clone(&server2);
            async move { s.run().await }
        });
        let (_ready2, hello2) = connect_when_ready(&sock, "probe-2").await;
        let info2 = HostHelloInfo::from_response(&hello2).unwrap();
        assert_eq!(info1.host_id, info2.host_id, "host_id persists across restarts");
        assert_ne!(info1.boot_id, info2.boot_id, "boot_id rotates on each host startup");

        let _ = stop2.send(true);
        let _ = t2.await;
    }

    #[tokio::test]
    async fn rm02_rm04_rm05_chunked_replay_heartbeat_and_multiplexed_proxy() {
        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("host.sock");
        let proxy_sock = tmp.path().join("proxy.sock");

        let server = Arc::new(HostServer::new(&sock));
        let stop = server.shutdown_handle();
        let srv_task = tokio::spawn({
            let s = Arc::clone(&server);
            async move { s.run().await }
        });
        let _ = connect_when_ready(&sock, "warmup").await;

        // Shared persistent HostSession + LocalCliProxy multiplexing multiple local CLI callers.
        let (session, info) = HostSession::connect_local(&sock, HelloOptions::remote_desktop("desktop")).await.unwrap();
        let session = Arc::new(session);
        let proxy = Arc::new(crate::proxy::LocalCliProxy::new(&proxy_sock, Arc::clone(&session)));
        let proxy_stop = proxy.shutdown_handle();
        let proxy_task = tokio::spawn({
            let p = Arc::clone(&proxy);
            async move { p.run().await }
        });
        for _ in 0..50 {
            if proxy_sock.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // Two concurrent CLI clients hit the proxy simultaneously over the single HostSession.
        let (c1, h1) = HostClient::connect(&proxy_sock, "cli-1").await.unwrap();
        let (c2, h2) = HostClient::connect(&proxy_sock, "cli-2").await.unwrap();
        assert_eq!(HostHelloInfo::from_response(&h1).unwrap().host_id, info.host_id);
        assert_eq!(HostHelloInfo::from_response(&h2).unwrap().boot_id, info.boot_id);
        let (r1, r2) = tokio::join!(c1.request(HostRequest::Ping), c2.request(HostRequest::Ping));
        assert!(matches!(r1.unwrap(), HostResponse::Pong));
        assert!(matches!(r2.unwrap(), HostResponse::Pong));

        // Large pane scrollback (>256 KiB) streams cleanly via PaneReplayChunk frames.
        let pane_id = match session
            .request(HostRequest::PaneSpawn {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), "head -c 400000 /dev/zero | tr '\\0' A; echo DONE_BIG; sleep 5".into()],
                cwd: tmp.path().to_string_lossy().into_owned(),
                env: vec![],
                cols: 120,
                rows: 40,
            })
            .await
            .unwrap()
        {
            HostResponse::PaneSpawned { pane_id } => pane_id,
            other => panic!("unexpected {other:?}"),
        };
        // Wait for output to accumulate in scrollback.
        for _ in 0..100 {
            if let Ok(HostResponse::PaneList { panes }) = session.request(HostRequest::PaneList).await {
                // 400,000 `A` bytes plus `DONE_BIG\n`: waiting only for the `A`s can attach before
                // `echo DONE_BIG` lands (on an ONLCR PTY the line is 10 bytes, so this still holds).
                if panes.iter().any(|p| p.pane_id == pane_id && p.seq >= 400_000 + b"DONE_BIG\n".len() as u64) {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        let mut rx = session.subscribe();
        let attached =
            session.request(HostRequest::PaneAttach { pane_id: pane_id.clone(), since_seq: None }).await.unwrap();
        let HostResponse::PaneAttached { replay_chunked, replay_base64, attach, .. } = attached else {
            panic!("expected PaneAttached, got {attached:?}");
        };
        assert!(replay_chunked, "400 KiB replay must be chunked");
        assert!(replay_base64.is_empty());
        let mut reassembled = Vec::new();
        let mut chunks = 0usize;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(HostEvent::PaneReplayChunk { pane_id: pid, attach: a, data_base64, done, .. })) =
                tokio::time::timeout(Duration::from_secs(2), rx.recv()).await
            {
                if pid == pane_id && a == attach {
                    let bytes = STANDARD.decode(data_base64).unwrap();
                    assert!(bytes.len() <= cf_proto::REPLAY_CHUNK_BYTES);
                    reassembled.extend_from_slice(&bytes);
                    chunks += 1;
                    if done {
                        break;
                    }
                }
            }
        }
        assert!(chunks >= 2, "expected >=2 replay chunks, got {chunks}");
        assert!(String::from_utf8_lossy(&reassembled).contains("DONE_BIG"));

        // Heartbeat detects a dead/unresponsive stream and transitions to Unreachable.
        let (client_end, _silent_server_end) = tokio::io::duplex(4096);
        let (fake_host, fake_client) = tokio::io::duplex(4096);
        // Respond to Hello once, then go completely silent so Pings time out.
        tokio::spawn(async move {
            let (r, mut w) = tokio::io::split(fake_host);
            let mut lines = BufReader::new(r).lines();
            if let Ok(Some(line)) = lines.next_line().await {
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                let res = WireFrame::Response {
                    id: req["id"].as_u64().unwrap(),
                    res: HostResponse::Hello {
                        protocol_version: PROTOCOL_VERSION,
                        min_protocol: PROTOCOL_VERSION,
                        max_protocol: PROTOCOL_VERSION,
                        host_id: "h1".into(),
                        boot_id: "b1".into(),
                        host_version: "4.0.0".into(),
                        host_pid: 1,
                        os: "linux".into(),
                        arch: "x86_64".into(),
                        hostname: "test".into(),
                        home_dir: "/tmp".into(),
                        path_sep: "/".into(),
                        capabilities: vec![],
                        max_frame_bytes: 1_048_576,
                    },
                };
                w.write_all(format!("{}\n", serde_json::to_string(&res).unwrap()).as_bytes()).await.unwrap();
                // Stay open and silent forever (simulating wedged TCP/SSH link).
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });
        let _ = client_end;
        let (wedged, _) = HostSession::from_stream(fake_client, HelloOptions::remote_desktop("hb-test")).await.unwrap();
        let wedged = Arc::new(wedged);
        let mut health = wedged.start_heartbeat(Duration::from_millis(25), Duration::from_millis(25), 2);
        let reached_unreachable = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if matches!(*health.borrow(), crate::session::ConnectionHealth::Unreachable { .. }) {
                    return true;
                }
                if health.changed().await.is_err() {
                    return matches!(*health.borrow(), crate::session::ConnectionHealth::Unreachable { .. });
                }
            }
        })
        .await
        .unwrap_or(false);
        assert!(reached_unreachable, "heartbeat must transition to Unreachable after missed pongs");

        let _ = proxy_stop.send(true);
        let _ = proxy_task.await;
        let _ = stop.send(true);
        let _ = srv_task.await;
    }
}
