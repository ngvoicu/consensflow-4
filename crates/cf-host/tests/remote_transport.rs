//! Offline fault-injection & multiplexed remote transport integration tests (`RM-15`).
//!
//! Exercises two isolated hosts, `cf_host::relay::splice`, `HostSession`, `LocalCliProxy`,
//! `cf_panes::modes`, Ed25519 signed release verification, and `stage_activate` rollback without
//! requiring external SSH servers or network access.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[cfg(unix)]
use base64::Engine as _;
use cf_base::env::Env;
use cf_harness::{DeliveryDoor, Flag, Harness, LaunchSpec, MemberLaunch, Named, StatusSource};
use cf_host::board::{BoardConfig, Leftovers};
use cf_host::proxy::LocalCliProxy;
use cf_host::relay::splice;
use cf_host::release::{
    generate_ed25519_keypair, sha256_hex, sign_manifest_pkcs8, verify_archive_bundle, ManifestFile, ReleaseError,
    ReleaseManifest,
};
use cf_host::server::{HostServer, WireFrame};
use cf_host::service::{stage_activate, ServiceError};
use cf_host::session::{ConnectionHealth, HelloOptions, HostSession, SessionError};
use cf_host::ssh::{SshConfig, SshError};
use cf_host::wire::{self, LineRead};
use cf_proto::board::MemberSpec;
use cf_proto::{
    BoardCall, BoardReply, HostErrorCode, HostRequest, HostResponse, MemberRole, SessionMode, MIN_PROTOCOL_VERSION,
    PROTOCOL_VERSION,
};
#[cfg(unix)]
use cf_proto::{HostEvent, REPLAY_CHUNK_BYTES};
use tokio::io::{AsyncWriteExt as _, BufReader};

struct RunningHost {
    stop: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl RunningHost {
    async fn start(socket: PathBuf, board: Option<BoardConfig>) -> Self {
        let server = match board {
            Some(cfg) => HostServer::new(&socket).with_board(cfg),
            None => HostServer::new(&socket),
        };
        let stop = server.shutdown_handle();
        let task = tokio::spawn(async move {
            let _ = server.run().await;
        });
        for _ in 0..80 {
            if wire::connect(&socket).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Self { stop, task }
    }

    async fn shutdown(self) {
        let _ = self.stop.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(5), self.task).await;
    }
}

/// A harness whose terminal ends as it starts, so that no test runs one installed here.
struct NoopHarness;

impl Harness for NoopHarness {
    fn id(&self) -> &'static str {
        "noop"
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, _member: &MemberLaunch<'_>) -> LaunchSpec {
        let (program, args) = if cfg!(windows) {
            (
                Env::from_process().text("COMSPEC").unwrap_or(r"C:\Windows\System32\cmd.exe").to_owned(),
                vec!["/C".to_owned(), "exit".to_owned(), "0".to_owned()],
            )
        } else {
            ("/usr/bin/true".to_owned(), Vec::new())
        };
        LaunchSpec {
            program,
            args,
            env: Vec::new(),
            files: Vec::new(),
            door: DeliveryDoor::TypedLine { enter_after_ms: 250 },
            status: StatusSource { settle_ms: 400, first_turn_within_ms: 0, passive_permission_block: None },
            briefed: true,
            conversation: Named::NotKept,
        }
    }
}

fn test_board_config(home: &Path) -> BoardConfig {
    let mut env = Env::from_process();
    env.set("HOME", home.to_string_lossy().into_owned());
    env.set("CONSENSFLOW4_HOME", home.to_string_lossy().into_owned());
    BoardConfig {
        ledger_path: home.join("board.sqlite3"),
        launches_root: home.join("launches"),
        cf4: PathBuf::from("/bin/true"),
        env,
        harnesses: vec![Arc::new(NoopHarness)],
        leftovers: Leftovers::ListOnly,
        #[cfg(feature = "fault-inject")]
        crash_at: None,
    }
}

#[cfg(unix)]
async fn wait_pane_seq(session: &HostSession, pane_id: &str, min_seq: u64) -> u64 {
    let mut last_seq = 0;
    for _ in 0..300 {
        if let Ok(HostResponse::PaneList { panes }) = session.request(HostRequest::PaneList).await {
            if let Some(p) = panes.into_iter().find(|p| p.pane_id == pane_id) {
                last_seq = p.seq;
                if p.seq >= min_seq {
                    return p.seq;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    last_seq
}

#[tokio::test]
async fn rm15_mandatory_hello_gate_protocol_negotiation_and_persisted_host_id() {
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("host.sock");
    let host = RunningHost::start(sock.clone(), None).await;

    // 1. Sending any request before Hello returns HandshakeRequired.
    let raw_stream = wire::connect(&sock).await.unwrap();
    let (read_half, mut write_half) = tokio::io::split(raw_stream);
    let mut reader = BufReader::new(read_half);
    let mut line_buf = Vec::new();
    let ping = serde_json::to_string(&WireFrame::Request { id: 1, req: HostRequest::Ping }).unwrap();
    write_half.write_all(format!("{ping}\n").as_bytes()).await.unwrap();
    let LineRead::Line(reply_line) =
        wire::read_bounded_line(&mut reader, &mut line_buf, wire::MAX_IPC_LINE_BYTES).await.unwrap()
    else {
        panic!("expected error frame");
    };
    let WireFrame::Response { id: 1, res } = serde_json::from_str(&reply_line).unwrap() else {
        panic!("expected WireFrame::Response");
    };
    assert!(
        matches!(res, HostResponse::Error { ref code, .. } if code == HostErrorCode::HandshakeRequired.as_str()),
        "got {res:?}"
    );
    drop(reader);
    drop(write_half);

    // 2. Incompatible [min, max] range returns ProtocolMismatch.
    let bad_opts = HelloOptions {
        client_name: "old-client".into(),
        client_version: "0.1.0".into(),
        min_protocol: 1,
        max_protocol: 2,
        session_mode: SessionMode::Local,
        subscribe_events: false,
    };
    let err = HostSession::connect_local(&sock, bad_opts).await.err().unwrap();
    assert!(matches!(err, SessionError::Protocol(_)), "got {err:?}");

    for mut opts in [HelloOptions::local("old"), HelloOptions::remote_desktop("old")] {
        opts.min_protocol = 26;
        opts.max_protocol = 26;
        let error = HostSession::connect_local(&sock, opts).await.err().unwrap();
        assert!(matches!(error, SessionError::Protocol(_)), "{error:?}");
    }

    // 3. Overlapping range negotiates PROTOCOL_VERSION, returns persisted host_id + fresh boot_id.
    let overlap = HelloOptions {
        client_name: "range-client".into(),
        client_version: "4.0.0".into(),
        min_protocol: MIN_PROTOCOL_VERSION.saturating_sub(2),
        max_protocol: PROTOCOL_VERSION + 3,
        session_mode: SessionMode::Local,
        subscribe_events: false,
    };
    let (s1, info1) = HostSession::connect_local(&sock, overlap.clone()).await.unwrap();
    assert_eq!(info1.protocol_version, PROTOCOL_VERSION);
    assert_eq!(
        (info1.min_protocol, info1.protocol_version, info1.max_protocol),
        (MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, PROTOCOL_VERSION)
    );
    for capability in [
        "range-negotiation",
        "chunked-replay",
        "control-priority",
        "op-id",
        "fs-browse",
        "login-pane",
        "update-readiness",
        "global-rules",
        "question-dismiss",
        "message-revise",
        "task-outcomes",
        "project-memory",
        "task-checks",
        "task-spec-links",
        "computer-use",
    ] {
        assert!(info1.capabilities.iter().any(|c| c == capability), "missing {capability} in {:?}", info1.capabilities);
    }
    assert!(!info1.capabilities.iter().any(|c| c == "project-retry-quota"));
    assert!(!info1.host_id.is_empty());
    assert!(!info1.boot_id.is_empty());
    s1.close();
    host.shutdown().await;

    // 4. Restart host in same dir -> host_id persists, boot_id rotates.
    let host2 = RunningHost::start(sock.clone(), None).await;
    let (s2, info2) = HostSession::connect_local(&sock, overlap).await.unwrap();
    assert_eq!(info2.host_id, info1.host_id, "host_id must persist across host restart");
    assert_ne!(info2.boot_id, info1.boot_id, "boot_id must rotate across host restart");
    s2.close();
    host2.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn rm15_prioritized_control_lane_under_display_flood_and_chunked_replay_resync() {
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("host.sock");
    let host = RunningHost::start(sock.clone(), None).await;
    let (session, _info) = HostSession::connect_local(&sock, HelloOptions::local("flood-test")).await.unwrap();

    // Spawn a pane that emits ~400 KiB cleanly (> 256 KiB REPLAY_CHUNK_BYTES to trigger chunked replay).
    let HostResponse::PaneSpawned { pane_id } = session
        .request(HostRequest::PaneSpawn {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "dd if=/dev/zero bs=1000 count=360 2>/dev/null | tr '\\0' 'A'; printf '\\nEND_MARKER\\n'; sleep 8"
                    .into(),
            ],
            cwd: tmp.path().to_string_lossy().into_owned(),
            env: Vec::new(),
            cols: 80,
            rows: 24,
        })
        .await
        .unwrap()
    else {
        panic!("expected PaneSpawned");
    };

    let seq_after = wait_pane_seq(&session, &pane_id, 360_012).await;
    assert!(seq_after >= 360_012, "pane only reached seq {seq_after}");

    // Attach from a second session and verify <=256 KiB chunked replay + simultaneous fast Ping.
    let (viewer, _) = HostSession::connect_local(&sock, HelloOptions::remote_desktop("viewer")).await.unwrap();
    let mut ev_rx = viewer.subscribe();
    let attached = viewer.request(HostRequest::PaneAttach { pane_id: pane_id.clone(), since_seq: None }).await.unwrap();
    let HostResponse::PaneAttached { replay_chunked, replay_end_seq, attach, .. } = attached else {
        panic!("expected PaneAttached, got {attached:?}");
    };
    assert!(replay_chunked, "360 KiB replay must stream via chunked PaneReplayChunk events");

    // Control Ping succeeds promptly while chunks are streaming.
    let pong = viewer.request_timeout(HostRequest::Ping, Duration::from_secs(2)).await.unwrap();
    assert!(matches!(pong, HostResponse::Pong));

    let mut chunks = 0usize;
    let mut reassembled = Vec::new();
    let mut saw_done = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(500), ev_rx.recv()).await {
            Ok(Ok(HostEvent::PaneReplayChunk { pane_id: pid, attach: a, data_base64, done, .. }))
                if pid == pane_id && a == attach =>
            {
                let raw = base64::engine::general_purpose::STANDARD.decode(&data_base64).unwrap();
                assert!(raw.len() <= REPLAY_CHUNK_BYTES, "chunk exceeded REPLAY_CHUNK_BYTES: {}", raw.len());
                reassembled.extend_from_slice(&raw);
                chunks += 1;
                if done {
                    saw_done = true;
                    break;
                }
            }
            Ok(Ok(_)) => {}
            _ => break,
        }
    }
    assert!(saw_done && chunks >= 2, "expected >=2 chunks with done=true, got chunks={chunks}, saw_done={saw_done}");
    assert!(String::from_utf8_lossy(&reassembled).contains("END_MARKER"));

    // Incremental resume with `since_seq: Some(replay_end_seq)` returns empty non-chunked tail.
    let resynced = viewer
        .request(HostRequest::PaneAttach { pane_id: pane_id.clone(), since_seq: Some(replay_end_seq) })
        .await
        .unwrap();
    let HostResponse::PaneAttached { replay_chunked: tail_chunked, replay_base64: tail_b64, .. } = resynced else {
        panic!("expected PaneAttached");
    };
    assert!(!tail_chunked);
    assert!(tail_b64.is_empty());

    // Now launch a 4 MiB flood on a second pane while viewer is attached and verify control
    // Ping RPCs remain responsive (< 1 s) on the high-priority lane without starvation.
    let HostResponse::PaneSpawned { pane_id: flood_pane } = session
        .request(HostRequest::PaneSpawn {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "dd if=/dev/zero bs=65536 count=64 2>/dev/null | tr '\\0' 'F'".into()],
            cwd: tmp.path().to_string_lossy().into_owned(),
            env: Vec::new(),
            cols: 80,
            rows: 24,
        })
        .await
        .unwrap()
    else {
        panic!("expected flood PaneSpawned");
    };
    let _ = viewer.request(HostRequest::PaneAttach { pane_id: flood_pane.clone(), since_seq: None }).await.unwrap();
    for _ in 0..5 {
        let pong = viewer.request_timeout(HostRequest::Ping, Duration::from_secs(1)).await.unwrap();
        assert!(matches!(pong, HostResponse::Pong));
    }

    let _ = session.request(HostRequest::PaneKill { pane_id: flood_pane }).await;
    let _ = session.request(HostRequest::PaneKill { pane_id }).await;
    viewer.close();
    session.close();
    host.shutdown().await;
}

#[test]
fn rm15_kitty_keyboard_modes_and_chronological_screen_modes_survive_ring_trim() {
    use cf_panes::modes::Modes;

    let mut modes = Modes::default();
    // Enter alt screen 1049, leave it, enter 47, push Kitty keyboard flag 1 then flag 9, pop once.
    modes.feed(b"\x1b[?1049h\x1b[?1049l\x1b[?47h\x1b[>1u\x1b[>9u\x1b[<1u\x1b[?2004h");
    let prefix = String::from_utf8(modes.restore()).unwrap();
    // Chronological screen mode: 47h is active (not overridden by stale 1049).
    assert!(prefix.contains("\x1b[?47h"), "expected active ?47h in {prefix:?}");
    assert!(!prefix.contains("\x1b[?1049h"), "stale ?1049h must not be restored in {prefix:?}");
    // Kitty keyboard stack top after pushing 1, pushing 9, popping 1 is 1 (`CSI > 1 u`).
    assert!(prefix.contains("\x1b[>1u"), "expected active Kitty mode >1u in {prefix:?}");
    assert!(prefix.contains("\x1b[?2004h"), "expected bracketed paste in {prefix:?}");
}

#[tokio::test]
async fn rm15_durable_op_id_deduplicates_across_abrupt_transport_disconnect() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let proj_dir = tmp.path().join("proj");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&proj_dir).unwrap();
    let sock = home.join("host.sock");

    let host = RunningHost::start(sock.clone(), Some(test_board_config(&home))).await;

    // Session 1 connects through relay splice, issues durable ProjectStart with explicit op_id,
    // and drops transport immediately after.
    let (client1_end, relay1_end) = tokio::io::duplex(64 * 1024);
    let host_stream1 = wire::connect(&sock).await.unwrap();
    let (r1a, w1a) = tokio::io::split(relay1_end);
    let (r1b, w1b) = tokio::io::split(host_stream1);
    let relay_task1 = tokio::spawn(splice(r1a, w1a, r1b, w1b));

    let (s1, _info) = HostSession::from_stream(client1_end, HelloOptions::remote_desktop("screen-1")).await.unwrap();
    let add_req = HostRequest::Board {
        member: None,
        project: None,
        call: BoardCall::ProjectStart {
            sessions: Vec::new(),
            dir: proj_dir.to_string_lossy().into_owned(),
            name: Some("Remote Demo".into()),
            members: vec![MemberSpec {
                name: "chief".into(),
                role: MemberRole::Chief,
                harness: "noop".into(),
                model: None,
                effort: None,
                read: None,
                args: Vec::new(),
                tier: None,
                is_consensus_coordinator: false,
                in_consensus: false,
            }],
            specs: None,
        },
        session: None,
        op_id: Some("op-rm15-dedup-1".into()),
    };
    let res1 = s1.request(add_req.clone()).await.unwrap();
    assert!(matches!(res1, HostResponse::Board { .. }), "got {res1:?}");

    // Simulate abrupt mid-flight SSH disconnect.
    s1.close();
    drop(s1);
    let _ = tokio::time::timeout(Duration::from_secs(2), relay_task1).await;

    // Reconnect a brand-new session and replay the exact same op_id: returns identical receipt,
    // never fails with "project already exists" and never duplicates projects.
    let (s2, _) = HostSession::connect_local(&sock, HelloOptions::remote_desktop("screen-2")).await.unwrap();
    let res2 = s2.request(add_req).await.unwrap();
    assert_eq!(serde_json::to_string(&res1).unwrap(), serde_json::to_string(&res2).unwrap());

    let listed = s2
        .request(HostRequest::Board {
            member: None,
            project: None,
            call: BoardCall::ProjectList,
            session: None,
            op_id: None,
        })
        .await
        .unwrap();
    let HostResponse::Board { reply, .. } = listed else {
        panic!("expected board reply");
    };
    let BoardReply::Projects { projects } = *reply else {
        panic!("expected projects list");
    };
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].name, "Remote Demo");

    s2.close();
    host.shutdown().await;
}

#[tokio::test]
async fn rm15_three_missed_heartbeats_mark_unreachable_and_close_wedged_transport() {
    let (client_end, server_end) = tokio::io::duplex(16 * 1024);

    // Fake remote peer answers Hello, then goes silent (simulating a wedged TCP/SSH blackhole).
    let blackhole = tokio::spawn(async move {
        let (r, mut w) = tokio::io::split(server_end);
        let mut reader = BufReader::new(r);
        let mut buf = Vec::new();
        if let Ok(LineRead::Line(line)) = wire::read_bounded_line(&mut reader, &mut buf, wire::MAX_IPC_LINE_BYTES).await
        {
            if let Ok(WireFrame::Request { id, .. }) = serde_json::from_str::<WireFrame>(&line) {
                let hello = WireFrame::Response {
                    id,
                    res: HostResponse::Hello {
                        protocol_version: PROTOCOL_VERSION,
                        min_protocol: MIN_PROTOCOL_VERSION,
                        max_protocol: PROTOCOL_VERSION,
                        host_id: "h-blackhole".into(),
                        boot_id: "b-1".into(),
                        host_version: "4.0.0".into(),
                        host_pid: 99,
                        os: "linux".into(),
                        arch: "x86_64".into(),
                        hostname: "wedged".into(),
                        home_dir: "/home/u".into(),
                        path_sep: "/".into(),
                        capabilities: vec![],
                        max_frame_bytes: 1_048_576,
                    },
                };
                let mut text = serde_json::to_string(&hello).unwrap();
                text.push('\n');
                let _ = w.write_all(text.as_bytes()).await;
            }
        }
        // Hold stream open without replying to Ping frames.
        tokio::time::sleep(Duration::from_secs(5)).await;
    });

    let (session, _) = HostSession::from_stream(client_end, HelloOptions::remote_desktop("hb-test")).await.unwrap();
    let session = Arc::new(session);
    let mut health = session.start_heartbeat(Duration::from_millis(35), Duration::from_millis(20), 3);

    let mut saw_degraded = false;
    let mut saw_unreachable = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if health.changed().await.is_err() {
            break;
        }
        match health.borrow().clone() {
            ConnectionHealth::Degraded { missed_pongs, .. } if missed_pongs >= 1 => saw_degraded = true,
            ConnectionHealth::Unreachable { last_seen_ms } => {
                assert!(last_seen_ms > 0);
                saw_unreachable = true;
                break;
            }
            _ => {}
        }
    }
    assert!(saw_degraded, "expected Degraded transition before Unreachable");
    assert!(saw_unreachable, "expected Unreachable after 3 missed pongs");
    tokio::time::timeout(Duration::from_secs(1), session.closed()).await.expect("wedged session must close");
    blackhole.abort();
}

#[tokio::test]
async fn rm15_ssh_option_injection_rejected_and_relay_exits_cleanly_on_host_shutdown() {
    // Reject leading-dash SSH option injection targets.
    for bad in ["-oProxyCommand=id", "--help", "user@host extra", "host\nnewline", ""] {
        let err = SshConfig::for_relay(bad, "cf4 relay").build_args().unwrap_err();
        assert!(matches!(err, SshError::InvalidTarget { .. }), "target {bad:?} should fail: {err:?}");
    }

    // Relay splice exits cleanly when host shuts down.
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("host.sock");
    let host = RunningHost::start(sock.clone(), None).await;
    let (client_end, relay_end) = tokio::io::duplex(64 * 1024);
    let host_conn = wire::connect(&sock).await.unwrap();
    let (ra, wa) = tokio::io::split(relay_end);
    let (rb, wb) = tokio::io::split(host_conn);
    let relay_task = tokio::spawn(splice(ra, wa, rb, wb));

    let (session, _) = HostSession::from_stream(client_end, HelloOptions::remote_desktop("relay-check")).await.unwrap();
    assert!(matches!(session.request(HostRequest::Ping).await.unwrap(), HostResponse::Pong));

    host.shutdown().await;
    tokio::time::timeout(Duration::from_secs(2), relay_task)
        .await
        .expect("relay must exit cleanly on host shutdown")
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), session.closed())
        .await
        .expect("client session must observe host shutdown");
}

#[tokio::test]
async fn rm15_ed25519_tamper_rejection_and_stage_activate_rollback() {
    // 1. Ed25519 + SHA-256 tamper rejection.
    let (pkcs8, pubkey) = generate_ed25519_keypair().unwrap();
    let (_, wrong_pubkey) = generate_ed25519_keypair().unwrap();
    let archive = b"simulated-host-archive-payload";
    let manifest = ReleaseManifest {
        version: "4.0.0-test".into(),
        min_protocol: MIN_PROTOCOL_VERSION,
        max_protocol: PROTOCOL_VERSION,
        target: "linux-x64".into(),
        archive_name: "host.tar.gz".into(),
        archive_sha256: sha256_hex(archive),
        files: vec![ManifestFile { name: "cf-host".into(), sha256: sha256_hex(archive), size: archive.len() as u64 }],
    };
    let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
    let sig = sign_manifest_pkcs8(&manifest_bytes, &pkcs8).unwrap();

    assert!(verify_archive_bundle(&manifest_bytes, &sig, archive, &pubkey).is_ok());
    assert!(matches!(
        verify_archive_bundle(&manifest_bytes, &sig, b"tampered-archive-payload", &pubkey),
        Err(ReleaseError::DigestMismatch { .. })
    ));
    let mut bad_manifest = manifest_bytes.clone();
    bad_manifest.push(b' ');
    assert!(matches!(verify_archive_bundle(&bad_manifest, &sig, archive, &pubkey), Err(ReleaseError::Signature(_))));
    assert!(matches!(
        verify_archive_bundle(&manifest_bytes, &sig, archive, &wrong_pubkey),
        Err(ReleaseError::Signature(_))
    ));

    // 2. stage_activate automatic rollback when candidate binary exits without serving Hello.
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("cfhome");
    let prev = home.join("releases").join("4.0.0-prev");
    let bad = home.join("releases").join("4.0.0-bad");
    std::fs::create_dir_all(&prev).unwrap();
    std::fs::create_dir_all(&bad).unwrap();
    let host_name = format!("cf-host{}", std::env::consts::EXE_SUFFIX);
    let cf4_name = format!("cf4{}", std::env::consts::EXE_SUFFIX);
    std::fs::write(prev.join(&host_name), b"#!/bin/sh\nexit 0\n").unwrap();
    std::fs::write(prev.join(&cf4_name), b"#!/bin/sh\nexit 0\n").unwrap();
    std::fs::write(bad.join(&host_name), b"#!/bin/sh\nexit 1\n").unwrap();
    std::fs::write(bad.join(&cf4_name), b"#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        for p in [prev.join(&host_name), prev.join(&cf4_name), bad.join(&host_name), bad.join(&cf4_name)] {
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::os::unix::fs::symlink(&prev, home.join("current")).unwrap();
    }
    let err = stage_activate(&home, &bad, "4.0.0-bad", Duration::from_millis(350)).await.unwrap_err();
    #[cfg(unix)]
    {
        assert!(matches!(err, ServiceError::RollbackPointerOnly { .. }), "unexpected error: {err:?}");
        assert_eq!(std::fs::read_link(home.join("current")).unwrap(), prev);
    }
    #[cfg(not(unix))]
    assert!(matches!(err, ServiceError::ActivationFailed { .. }), "unexpected error: {err:?}");
}

#[tokio::test]
async fn rm15_local_cli_proxy_multiplexes_concurrent_clients_and_fs_browse_rpcs() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let sample_dir = home.join("projects").join("alpha");
    std::fs::create_dir_all(&sample_dir).unwrap();
    let host_sock = home.join("host.sock");
    let proxy_sock = home.join("remotes").join("box.sock");

    let host = RunningHost::start(host_sock.clone(), Some(test_board_config(&home))).await;
    let (session, _) = HostSession::connect_local(&host_sock, HelloOptions::remote_desktop("desktop")).await.unwrap();
    let session = Arc::new(session);
    let proxy = LocalCliProxy::new(&proxy_sock, Arc::clone(&session));
    let proxy_stop = proxy.shutdown_handle();
    let proxy_task = tokio::spawn(async move {
        let _ = proxy.run().await;
    });
    for _ in 0..50 {
        if wire::connect(&proxy_sock).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // 4 concurrent CLI clients multiplex over the single underlying HostSession.
    let mut joins = Vec::new();
    for idx in 0..4 {
        let p = proxy_sock.clone();
        joins.push(tokio::spawn(async move {
            let (cli, info) =
                HostSession::connect_local(&p, HelloOptions::remote_cli(format!("cli-{idx}"))).await.unwrap();
            assert_eq!(info.protocol_version, PROTOCOL_VERSION);
            // The remote host's capabilities reach a CLI through the proxy: `cf4` sends a
            // revision-bound approval only to a host that advertises them (`T-606`).
            assert!(info.capabilities.iter().any(|c| c == "message-revise"), "{:?}", info.capabilities);
            assert!(info.capabilities.iter().any(|c| c == "project-memory"), "{:?}", info.capabilities);
            assert!(info.capabilities.iter().any(|c| c == "task-checks"), "{:?}", info.capabilities);
            assert!(matches!(cli.request(HostRequest::Ping).await.unwrap(), HostResponse::Pong));
            let HostResponse::FsRoots { roots, .. } = cli.request(HostRequest::FsRoots).await.unwrap() else {
                panic!("expected FsRoots");
            };
            assert!(!roots.is_empty());
            let HostResponse::FsList { entries, error, .. } = cli
                .request(HostRequest::FsList { path: "~/projects".into(), cursor: None, limit: Some(50) })
                .await
                .unwrap()
            else {
                panic!("expected FsList");
            };
            assert!(error.is_none(), "FsList error: {error:?}");
            assert!(entries.iter().any(|e| e.name == "alpha" && e.is_dir));
            let HostResponse::FsCheck { exists, is_dir, readable, .. } =
                cli.request(HostRequest::FsCheck { path: "~/projects/alpha".into() }).await.unwrap()
            else {
                panic!("expected FsCheck");
            };
            assert!(exists && is_dir && readable);
            cli.close();
        }));
    }
    for j in joins {
        j.await.unwrap();
    }

    // Skipping Hello on the proxy is also rejected with HandshakeRequired.
    let raw = wire::connect(&proxy_sock).await.unwrap();
    let (rh, mut wh) = tokio::io::split(raw);
    let mut reader = BufReader::new(rh);
    let mut buf = Vec::new();
    let ping = serde_json::to_string(&WireFrame::Request { id: 9, req: HostRequest::Ping }).unwrap();
    wh.write_all(format!("{ping}\n").as_bytes()).await.unwrap();
    let LineRead::Line(reply_line) =
        wire::read_bounded_line(&mut reader, &mut buf, wire::MAX_IPC_LINE_BYTES).await.unwrap()
    else {
        panic!("expected response");
    };
    let WireFrame::Response { id: 9, res } = serde_json::from_str(&reply_line).unwrap() else {
        panic!("expected WireFrame::Response");
    };
    assert!(matches!(res, HostResponse::Error { ref code, .. } if code == HostErrorCode::HandshakeRequired.as_str()));

    let _ = proxy_stop.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(2), proxy_task).await;
    session.close();
    host.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn rm16_pane_spawn_inherits_host_base_environment() {
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("host.sock");
    let host = RunningHost::start(sock.clone(), None).await;
    let (session, _) = HostSession::connect_local(&sock, HelloOptions::local("env-check")).await.unwrap();

    let HostResponse::PaneSpawned { pane_id } = session
        .request(HostRequest::PaneSpawn {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "printf 'HAS_PATH=%s\\n' \"${PATH:+yes}\"; exit 0".into()],
            cwd: tmp.path().to_string_lossy().into_owned(),
            env: Vec::new(),
            cols: 80,
            rows: 24,
        })
        .await
        .unwrap()
    else {
        panic!("expected PaneSpawned");
    };

    let mut events = session.subscribe();
    let HostResponse::PaneAttached { mut replay_base64, .. } =
        session.request(HostRequest::PaneAttach { pane_id: pane_id.clone(), since_seq: None }).await.unwrap()
    else {
        panic!("expected PaneAttached");
    };
    let mut output = base64::engine::general_purpose::STANDARD.decode(&replay_base64).unwrap_or_default();
    replay_base64.clear();
    let _ = replay_base64;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !String::from_utf8_lossy(&output).contains("HAS_PATH=") && tokio::time::Instant::now() < deadline {
        if let Ok(Ok(HostEvent::PaneOutput { pane_id: id, data_base64, .. })) =
            tokio::time::timeout(Duration::from_millis(200), events.recv()).await
        {
            if id == pane_id {
                output.extend(base64::engine::general_purpose::STANDARD.decode(&data_base64).unwrap_or_default());
            }
        }
    }
    let text = String::from_utf8_lossy(&output);
    assert!(text.contains("HAS_PATH=yes"), "spawned pane lost base PATH from host env: {text:?}");

    session.close();
    host.shutdown().await;
}

/// Two owner windows use the same host over its socket and a relay. A committed receipt
/// survives a host restart, but its old key cannot cancel a later window's change.
#[tokio::test]
async fn remote_retry_receipts_and_replaced_deadlines_survive_reconnect() {
    use cf_proto::{Availability, RetryKey};

    const RESET: u64 = 4_000_000_000_000;
    fn request(call: BoardCall, op: Option<&str>) -> HostRequest {
        HostRequest::Board {
            member: None,
            project: Some("p".into()),
            session: None,
            op_id: op.map(str::to_owned),
            call,
        }
    }
    fn blocked(response: HostResponse, expected: Option<u64>) -> RetryKey {
        let HostResponse::Board { reply, .. } = response else { panic!("{response:?}") };
        let member = match *reply {
            BoardReply::Member { member } => member,
            BoardReply::Board { board } => board.members.into_iter().find(|m| m.name == "chief").unwrap(),
            other => panic!("{other:?}"),
        };
        let Availability::Blocked { key, retry_at_ms, retrying, .. } = member.availability else {
            panic!("chief must remain blocked: {member:?}");
        };
        assert_eq!((retry_at_ms, retrying), (expected, false));
        key
    }
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let cfg = test_board_config(home);
    let sock = home.join("host.sock");
    {
        let ledger = cf_ledger::Ledger::open(&cfg.ledger_path).unwrap();
        let p = ledger.project_add("p", "P", &home.to_string_lossy(), 1).unwrap();
        let chief = ledger
            .member_add(
                &cf_ledger::NewMember {
                    project_id: p.id,
                    name: "chief",
                    role: MemberRole::Chief,
                    harness: "noop",
                    roles: &[],
                    tier: None,
                    model: None,
                    model_name: None,
                    effort: None,
                    args: &[],
                    pass: "test",
                },
                1,
            )
            .unwrap();
        let run = cf_ledger::StopRun {
            member_id: chief.id,
            task_id: None,
            pane_id: "old".into(),
            run_gen: 1,
            host_open: ledger.host_open(),
        };
        ledger.protect_stop(&run).unwrap();
        assert!(ledger.record_stop_proof(&run, 3).unwrap());
        ledger
            .member_block_record(
                chief.id,
                None,
                &cf_ledger::BlockEvidence {
                    kind: cf_ledger::RefusalKind::Usage,
                    heading: "Provider limit",
                    at_ms: 2,
                    provider_reset_ms: Some(RESET),
                },
            )
            .unwrap();
    }
    let host = RunningHost::start(sock.clone(), Some(cfg)).await;
    let (local, info) = HostSession::connect_local(&sock, HelloOptions::local("owner")).await.unwrap();
    let resume = request(BoardCall::ProjectResume, None);
    let show = request(BoardCall::Show { tasks: None }, None);
    assert!(matches!(local.request(resume.clone()).await.unwrap(), HostResponse::Board { .. }));
    let initial = blocked(local.request(show.clone()).await.unwrap(), None);
    let (client, relay) = tokio::io::duplex(64 * 1024);
    let (r1, w1) = tokio::io::split(relay);
    let (r2, w2) = tokio::io::split(wire::connect(&sock).await.unwrap());
    let transport = tokio::spawn(splice(r1, w1, r2, w2));
    let (remote, remote_info) = HostSession::from_stream(client, HelloOptions::remote_desktop("owner")).await.unwrap();
    assert_eq!(remote_info.boot_id, info.boot_id);
    let mut events = remote.subscribe();
    let schedule =
        |key, at_ms, op| request(BoardCall::MemberRetrySchedule { name: "chief".into(), key, at_ms }, Some(op));
    let first = schedule(initial, None, "provider");
    let reply = remote.request(first.clone()).await.unwrap();
    let saved = serde_json::to_value(&reply).unwrap();
    let old = blocked(reply, Some(RESET));
    assert_ne!(initial, old);
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Ok(event) = events.recv().await {
            if matches!(event, cf_proto::HostEvent::BoardChanged { project, .. } if project == "p") {
                return;
            }
        }
        panic!("lost event stream");
    })
    .await
    .unwrap();
    let replacement = schedule(old, Some(RESET + 1000), "replace");
    let current = blocked(local.request(replacement).await.unwrap(), Some(RESET + 1000));
    assert_ne!(current, old);
    remote.close();
    drop(remote);
    tokio::time::timeout(Duration::from_secs(5), transport).await.unwrap().unwrap().unwrap();
    local.close();
    host.shutdown().await;

    let host = RunningHost::start(sock.clone(), Some(test_board_config(home))).await;
    let (again, restarted) =
        HostSession::connect_local(&sock, HelloOptions::remote_desktop("reconnect")).await.unwrap();
    assert_ne!(info.boot_id, restarted.boot_id);
    assert!(matches!(again.request(resume).await.unwrap(), HostResponse::Board { .. }));
    assert_eq!(serde_json::to_value(again.request(first).await.unwrap()).unwrap(), saved);
    let cancel = |key, op| request(BoardCall::MemberRetryCancel { name: "chief".into(), key }, Some(op));
    for stale in [
        cancel(old, "stale-cancel"),
        schedule(old, None, "stale-schedule"),
        request(BoardCall::MemberRetry { name: "chief".into(), key: old }, Some("stale-retry")),
    ] {
        assert!(matches!(again.request(stale).await.unwrap(), HostResponse::Error { .. }));
    }
    assert_eq!(blocked(again.request(show.clone()).await.unwrap(), Some(RESET + 1000)), current);
    let cancel = cancel(current, "cancel");
    let cancelled = blocked(again.request(cancel.clone()).await.unwrap(), None);
    assert_ne!(cancelled, current);
    assert_eq!(blocked(again.request(cancel).await.unwrap(), None), cancelled);
    assert_eq!(blocked(again.request(show).await.unwrap(), None), cancelled);
    let HostResponse::PaneList { panes } = again.request(HostRequest::PaneList).await.unwrap() else { panic!() };
    assert!(panes.is_empty());
    again.close();
    host.shutdown().await;
}
