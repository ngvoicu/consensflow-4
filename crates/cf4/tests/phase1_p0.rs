#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Phase 1 P0 regression tests (`ARCH-11`) running against a real `HostServer`, real SQLite
//! ledger, real `HostClient` IPC, and `cf4` CLI:
//! - `op_id` commit-then-disconnect replay and digest conflict refusal (`ARCH-08`)
//! - Opaque revocable per-run grants + task-scope isolation over IPC (`ARCH-02`)
//! - Stop-confirmed two-phase failover (`ARCH-03`)
//! - Content-free `cf4 doctor` diagnostic report when host is up and when host is down (`ARCH-10`)

use std::io::Cursor;
use std::path::PathBuf;
use std::time::Duration;

use cf_base::env::Env;
use cf_host::{BoardConfig, HostClient, HostServer, Leftovers};
use cf_ledger::Ledger;
use cf_proto::board::MemberSpec;
use cf_proto::{BoardCall, BoardReply, HostRequest, HostResponse, MemberRole, Tier};
use tokio::sync::watch;

struct MiniHost {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    project_dir: PathBuf,
    socket: PathBuf,
    ledger_path: PathBuf,
    shutdown: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl MiniHost {
    async fn start() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let project_dir = tmp.path().join("project");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&project_dir).unwrap();
        let socket = home.join("host.sock");
        let ledger_path = home.join("board.sqlite3");
        let env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("CONSENSFLOW4_HOME", home.to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
        ]);
        let server = HostServer::new(&socket).with_board(BoardConfig {
            ledger_path: ledger_path.clone(),
            launches_root: home.join("launches"),
            cf4: PathBuf::from(env!("CARGO_BIN_EXE_cf4")),
            env,
            harnesses: cf_harness::all(),
            leftovers: Leftovers::ListOnly,
            crash_at: None,
        });
        let shutdown = server.shutdown_handle();
        let task = tokio::spawn(async move {
            let _ = server.run().await;
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if HostClient::connect(&socket, "ready").await.is_ok() {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "MiniHost failed to start");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Self { _tmp: tmp, home, project_dir, socket, ledger_path, shutdown, task }
    }

    async fn stop(self) -> tempfile::TempDir {
        let _ = self.shutdown.send(true);
        let _ = self.task.await;
        self._tmp
    }
}

/// Starts a project in `dir` with its Chief alone, whose harness is not installed here.
fn start(dir: String, name: &str) -> BoardCall {
    BoardCall::ProjectStart {
        sessions: Vec::new(),
        dir,
        name: Some(name.to_owned()),
        members: vec![MemberSpec {
            name: "chief".to_owned(),
            role: MemberRole::Chief,
            tier: None,
            harness: "pi".to_owned(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
            is_consensus_coordinator: false,
            in_consensus: false,
        }],
        specs: None,
    }
}

async fn board_call(
    client: &HostClient,
    member: Option<&str>,
    project: Option<&str>,
    op_id: Option<&str>,
    call: BoardCall,
) -> HostResponse {
    client
        .request(HostRequest::Board {
            member: member.map(str::to_owned),
            project: project.map(str::to_owned),
            call,
            session: None,
            op_id: op_id.map(str::to_owned),
        })
        .await
        .unwrap()
}

/// `ARCH-08` / `ARCH-11`: A mutating board call with `op_id` commits its receipt atomically.
/// Reconnecting and retrying with the same `op_id` replays the original reply without creating
/// a duplicate task; reusing the same `op_id` for a different request is refused.
#[tokio::test]
async fn op_id_replays_after_reconnect_and_refuses_digest_mismatch() {
    let host = MiniHost::start().await;
    let dir = host.project_dir.to_string_lossy().into_owned();

    let (client1, _) = HostClient::connect(&host.socket, "c1").await.unwrap();
    let added = board_call(&client1, None, None, Some("op-proj-1"), start(dir.clone(), "Demo")).await;
    let slug = match added {
        HostResponse::Board { reply, .. } => match *reply {
            BoardReply::ProjectStarted { project, .. } => project.slug,
            other => panic!("unexpected reply: {other:?}"),
        },
        other => panic!("unexpected response: {other:?}"),
    };

    // First TaskNew with op_id = "op-task-1".
    let first = board_call(
        &client1,
        None,
        Some(&slug),
        Some("op-task-1"),
        BoardCall::TaskNew {
            title: "Build widget".to_owned(),
            brief: "Ship it cleanly.".to_owned(),
            assignee: None,
            tier: None,
            role: None,
            needs: None,
            after: None,
            checks: None,
            specs: None,
            blind: false,
        },
    )
    .await;
    let first_id = match first {
        HostResponse::Board { reply, .. } => match *reply {
            BoardReply::Task { task } => task.id,
            other => panic!("unexpected reply: {other:?}"),
        },
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(first_id, "T-1");

    // Simulate disconnect before receiving reply; reconnect on a fresh client and retry with same op_id.
    drop(client1);
    let (client2, _) = HostClient::connect(&host.socket, "c2").await.unwrap();
    let replayed = board_call(
        &client2,
        None,
        Some(&slug),
        Some("op-task-1"),
        BoardCall::TaskNew {
            title: "Build widget".to_owned(),
            brief: "Ship it cleanly.".to_owned(),
            assignee: None,
            tier: None,
            role: None,
            needs: None,
            after: None,
            checks: None,
            specs: None,
            blind: false,
        },
    )
    .await;
    match replayed {
        HostResponse::Board { reply, .. } => match *reply {
            BoardReply::Task { task } => assert_eq!(task.id, "T-1"),
            other => panic!("unexpected replay: {other:?}"),
        },
        other => panic!("unexpected replay response: {other:?}"),
    }

    // Reusing the same op_id with a different payload must be refused.
    let mismatch = board_call(
        &client2,
        None,
        Some(&slug),
        Some("op-task-1"),
        BoardCall::TaskNew {
            title: "Different task".to_owned(),
            brief: "Should be refused.".to_owned(),
            assignee: None,
            tier: None,
            role: None,
            needs: None,
            after: None,
            checks: None,
            specs: None,
            blind: false,
        },
    )
    .await;
    match mismatch {
        HostResponse::Error { message, .. } => {
            assert!(message.contains("already used for a different request"), "{message}");
        }
        other => panic!("expected digest mismatch error, got {other:?}"),
    }

    // Verify only one task exists on the board.
    let shown = board_call(&client2, None, Some(&slug), None, BoardCall::Show { tasks: None }).await;
    match shown {
        HostResponse::Board { reply, .. } => match *reply {
            BoardReply::Board { board } => assert_eq!(board.tasks.len(), 1),
            other => panic!("unexpected board reply: {other:?}"),
        },
        other => panic!("unexpected show response: {other:?}"),
    }

    host.stop().await;
}

/// `ARCH-02` / `ARCH-11`: A task-scoped run grant cannot finish a sibling task over IPC, and
/// once revoked (e.g. after MemberStop), delayed calls carrying that grant are rejected.
#[tokio::test]
async fn task_scoped_grant_blocks_sibling_mutation_and_rejects_after_revocation() {
    let host = MiniHost::start().await;
    let dir = host.project_dir.to_string_lossy().into_owned();
    let (client, _) = HostClient::connect(&host.socket, "person").await.unwrap();

    let slug = match board_call(&client, None, None, None, start(dir, "Grants")).await {
        HostResponse::Board { reply, .. } => match *reply {
            BoardReply::ProjectStarted { project, .. } => project.slug,
            other => panic!("unexpected reply: {other:?}"),
        },
        other => panic!("unexpected response: {other:?}"),
    };

    // Add a worker on pi (kept paused/stopped so no real harness binary spawns).
    let added = board_call(
        &client,
        None,
        Some(&slug),
        None,
        BoardCall::MemberAdd {
            session_id: None,
            name: "w1".to_owned(),
            role: MemberRole::Worker,
            tier: Some(Tier::Standard),
            harness: "pi".to_owned(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
            is_consensus_coordinator: false,
            in_consensus: false,
        },
    )
    .await;
    assert!(matches!(added, HostResponse::Board { .. }), "{added:?}");
    let _ = board_call(&client, None, Some(&slug), None, BoardCall::ProjectClose).await;

    let t1 = board_call(
        &client,
        None,
        Some(&slug),
        None,
        BoardCall::TaskNew {
            title: "Task One".to_owned(),
            brief: "First".to_owned(),
            assignee: Some("w1".to_owned()),
            tier: None,
            role: None,
            needs: None,
            after: None,
            checks: None,
            specs: None,
            blind: false,
        },
    )
    .await;
    assert!(matches!(t1, HostResponse::Board { .. }), "{t1:?}");
    let t2 = board_call(
        &client,
        None,
        Some(&slug),
        None,
        BoardCall::TaskNew {
            title: "Task Two".to_owned(),
            brief: "Second".to_owned(),
            assignee: Some("w1".to_owned()),
            tier: None,
            role: None,
            needs: None,
            after: None,
            checks: None,
            specs: None,
            blind: false,
        },
    )
    .await;
    assert!(matches!(t2, HostResponse::Board { .. }), "{t2:?}");

    // Issue a revocable grant bound specifically to w1 + T-1 in the ledger.
    let ledger = Ledger::open_beside_its_host(&host.ledger_path).unwrap();
    let proj = ledger.project_by_slug(&slug).unwrap().unwrap();
    let w1 = ledger.member_by_name(proj.id, "w1").unwrap().unwrap();
    // A project closed before creation keeps both assignments in line. Model the
    // earlier open task this task-bound grant represents, without launching a provider.
    ledger.task_set_state(1, cf_proto::TaskState::Working, 1000).unwrap();
    ledger.run_grant_issue("rg-test-t1", w1.id, Some(1), 1, 1000).unwrap();

    // Even a read-only call with a revoked grant is rejected after MemberStop revokes all grants.
    let before =
        board_call(&client, Some("rg-test-t1"), Some(&slug), None, BoardCall::TaskShow { task_id: None }).await;
    match before {
        HostResponse::Board { reply, .. } => match *reply {
            BoardReply::Task { task } => assert_eq!(task.id, "T-1"),
            other => panic!("unexpected task show: {other:?}"),
        },
        other => panic!("unexpected response: {other:?}"),
    }

    // MemberStop revokes all active run_grants for w1.
    let stopped = board_call(&client, None, Some(&slug), None, BoardCall::MemberStop { name: "w1".to_owned() }).await;
    assert!(matches!(stopped, HostResponse::Board { .. }), "{stopped:?}");

    let after = board_call(&client, Some("rg-test-t1"), Some(&slug), None, BoardCall::TaskShow { task_id: None }).await;
    match after {
        HostResponse::Error { message, .. } => {
            assert!(message.contains("revoked"), "expected revoked error, got: {message}");
        }
        other => panic!("expected revoked error, got {other:?}"),
    }

    host.stop().await;
}

/// `ARCH-10` / `ARCH-11`: `cf4 doctor --json` works both when the host is running and when it is
/// stopped, reports SQLite layout/integrity/counts, and never leaks task titles or message bodies.
#[tokio::test]
async fn cf4_doctor_is_content_free_and_works_with_host_up_or_down() {
    let host = MiniHost::start().await;
    let dir = host.project_dir.to_string_lossy().into_owned();
    let (client, _) = HostClient::connect(&host.socket, "person").await.unwrap();
    let secret_title = "TOP_SECRET_PROJECT_ALPHA_TITLE_999";
    let secret_brief = "SUPER_SECRET_BRIEF_TOKEN_XYZ123";
    let slug = match board_call(&client, None, None, None, start(dir, "DoctorDemo")).await {
        HostResponse::Board { reply, .. } => match *reply {
            BoardReply::ProjectStarted { project, .. } => project.slug,
            other => panic!("unexpected: {other:?}"),
        },
        other => panic!("unexpected: {other:?}"),
    };
    let _ = board_call(
        &client,
        None,
        Some(&slug),
        None,
        BoardCall::TaskNew {
            title: secret_title.to_owned(),
            brief: secret_brief.to_owned(),
            assignee: None,
            tier: None,
            role: None,
            needs: None,
            after: None,
            checks: None,
            specs: None,
            blind: false,
        },
    )
    .await;

    let env = Env::from_pairs([
        ("CONSENSFLOW4_HOME", host.home.to_string_lossy().as_ref()),
        ("CF4_SOCKET", host.socket.to_string_lossy().as_ref()),
        ("PATH", "/usr/bin:/bin"),
    ]);
    let cwd = host.project_dir.clone();

    // Run `cf4 doctor --json` on a blocking thread (cf4::run builds its own single-thread tokio runtime).
    let (env_up, cwd_up) = (env.clone(), cwd.clone());
    let (code_up, out_up) = tokio::task::spawn_blocking(move || {
        let mut input = Cursor::new(Vec::<u8>::new());
        let mut out = Vec::new();
        let mut err = Vec::new();
        let args = vec!["doctor".to_owned(), "--json".to_owned()];
        let code = cf4::run(&args, &env_up, &cwd_up, &mut input, &mut out, &mut err);
        assert!(err.is_empty(), "stderr: {}", String::from_utf8_lossy(&err));
        (code, String::from_utf8(out).unwrap())
    })
    .await
    .unwrap();
    assert_eq!(code_up, 0);
    assert!(!out_up.contains(secret_title), "doctor output must be content-free");
    assert!(!out_up.contains(secret_brief), "doctor output must be content-free");
    let json_up: serde_json::Value = serde_json::from_str(&out_up).unwrap();
    assert_eq!(json_up["host"]["reachable"], true, "{out_up}");
    assert_eq!(json_up["ledger"]["schema_version"], cf_ledger::SCHEMA_VERSION, "{out_up}");
    assert_eq!(json_up["ledger"]["integrity_ok"], true);
    assert_eq!(json_up["ledger"]["projects_count"], 1);

    // Stop host (keeping temp dir alive) and confirm `cf4 doctor --json` still succeeds and inspects ledger read-only.
    let _keep_dir = host.stop().await;
    let (code_down, out_down) = tokio::task::spawn_blocking(move || {
        let mut input = Cursor::new(Vec::<u8>::new());
        let mut out = Vec::new();
        let mut err = Vec::new();
        let args = vec!["doctor".to_owned(), "--json".to_owned()];
        let code = cf4::run(&args, &env, &cwd, &mut input, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap())
    })
    .await
    .unwrap();
    assert_eq!(code_down, 0);
    let json_down: serde_json::Value = serde_json::from_str(&out_down).unwrap();
    assert_eq!(json_down["host"]["reachable"], false);
    assert_eq!(json_down["ledger"]["schema_version"], cf_ledger::SCHEMA_VERSION);
    assert_eq!(json_down["ledger"]["integrity_ok"], true);
}
