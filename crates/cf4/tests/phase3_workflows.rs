#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Phase 3 (`ARCH-18`–`ARCH-22`) end-to-end workflow integration tests against a real `HostServer`,
//! real PTYs, real SQLite ledger, `cf4` CLI, and `cf4 mcp`.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use cf_base::env::Env;
use cf_harness::{
    DeliveryDoor, Harness, HarnessCapabilities, HarnessMeta, InstallPaths, LaunchFile, LaunchSpec, MemberLaunch,
    StatusSource,
};
use cf_host::{BoardConfig, HostClient, HostServer, Leftovers};
use cf_ledger::Ledger;
use cf_proto::{BoardCall, BoardReply, HostRequest, HostResponse, MemberRole, TaskState, Tier};
use serde_json::{json, Value};
use tokio::sync::watch;

/// Minimal test harness that emits OSC 7501 `idle`, logs whatever lines are typed into it, and
/// waits quietly so tests can run real `cf4` / `cf4 mcp` calls using the real `rg-...` grants
/// issued by `cf-host`.
struct IdleHarness {
    meta: HarnessMeta,
}

impl IdleHarness {
    fn boxed(id: &'static str, supports_mcp: bool) -> Arc<dyn Harness> {
        Arc::new(Self {
            meta: HarnessMeta {
                id,
                display_name: id,
                program: "sh",
                capabilities: HarnessCapabilities { supports_mcp, ..HarnessCapabilities::default() },
                install: InstallPaths::default(),
                asks_folder_trust: false,
                login_args: &[],
            },
        })
    }
}

impl Harness for IdleHarness {
    fn id(&self) -> &'static str {
        self.meta.id
    }

    fn meta(&self) -> HarnessMeta {
        self.meta
    }

    fn flags(&self) -> &'static [cf_harness::Flag] {
        &[]
    }

    fn launch(&self, launch: &MemberLaunch<'_>) -> LaunchSpec {
        let log_file = launch.launch_dir.join("typed.log");
        let grant_file = launch.launch_dir.join("grant.txt");
        let grant =
            launch.agent_env.iter().find(|(k, _)| k == "CF4_MEMBER").map(|(_, v)| v.clone()).unwrap_or_default();
        let script = format!(
            "printf '\\033]7501;state=idle\\007'; while IFS= read -r line; do printf '%s\\n' \"$line\" >> '{}'; done",
            log_file.display()
        );
        let mut env = launch.agent_env.to_vec();
        env.push(("TERM".to_owned(), "xterm-256color".to_owned()));
        LaunchSpec {
            program: "sh".to_owned(),
            args: vec!["-c".to_owned(), script],
            env,
            files: vec![LaunchFile { path: grant_file, contents: grant }],
            door: DeliveryDoor::TypedLine { enter_after_ms: 50 },
            status: StatusSource { settle_ms: 50, first_turn_within_ms: 0 },
            briefed: true,
            conversation: cf_harness::Named::NotKept,
        }
    }
}

struct MiniHost {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    socket: PathBuf,
    ledger_path: PathBuf,
    project_dir: PathBuf,
    shutdown: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl MiniHost {
    async fn start() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let project_dir = tmp.path().join("proj");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&project_dir).unwrap();
        let socket = home.join("host.sock");
        let ledger_path = home.join("board.sqlite3");
        let env = Env::from_pairs([
            ("HOME", home.to_string_lossy().as_ref()),
            ("CONSENSFLOW4_HOME", home.to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
        ]);
        let server = HostServer::new(&socket).with_board(BoardConfig {
            ledger_path: ledger_path.clone(),
            launches_root: home.join("launches"),
            cf4: PathBuf::from(env!("CARGO_BIN_EXE_cf4")),
            env,
            harnesses: vec![IdleHarness::boxed("mcp-idle", true), IdleHarness::boxed("cli-idle", false)],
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
        Self { _tmp: tmp, home, socket, ledger_path, project_dir, shutdown, task }
    }

    async fn restart(&mut self) {
        let _ = self.shutdown.send(true);
        let task = std::mem::replace(&mut self.task, tokio::spawn(async {}));
        let _ = task.await;
        let _ = std::fs::remove_file(&self.socket);
        let env = Env::from_pairs([
            ("HOME", self.home.to_string_lossy().as_ref()),
            ("CONSENSFLOW4_HOME", self.home.to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
        ]);
        let server = HostServer::new(&self.socket).with_board(BoardConfig {
            ledger_path: self.ledger_path.clone(),
            launches_root: self.home.join("launches"),
            cf4: PathBuf::from(env!("CARGO_BIN_EXE_cf4")),
            env,
            harnesses: vec![IdleHarness::boxed("mcp-idle", true), IdleHarness::boxed("cli-idle", false)],
            leftovers: Leftovers::ListOnly,
            crash_at: None,
        });
        self.shutdown = server.shutdown_handle();
        self.task = tokio::spawn(async move {
            let _ = server.run().await;
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if HostClient::connect(&self.socket, "ready").await.is_ok() {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "MiniHost failed to restart");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn stop(self) {
        let _ = self.shutdown.send(true);
        let _ = self.task.await;
    }

    fn base_env(&self, extra: &[(&str, &str)]) -> Env {
        let home = self.home.to_string_lossy().into_owned();
        let socket = self.socket.to_string_lossy().into_owned();
        let mut pairs: Vec<(&str, String)> = vec![
            ("HOME", home.clone()),
            ("CONSENSFLOW4_HOME", home),
            ("CF4_SOCKET", socket),
            ("PATH", "/usr/bin:/bin".to_owned()),
        ];
        for (k, v) in extra {
            pairs.push((k, (*v).to_owned()));
        }
        let borrowed: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (*k, v.as_str())).collect();
        Env::from_pairs(borrowed)
    }

    async fn run_cf4(&self, args: &[&str], extra_env: &[(&str, &str)], stdin_text: &str) -> (u8, String, String) {
        let env = self.base_env(extra_env);
        let cwd = self.project_dir.clone();
        let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        let stdin_bytes = stdin_text.as_bytes().to_vec();
        tokio::task::spawn_blocking(move || {
            let mut input = Cursor::new(stdin_bytes);
            let mut out = Vec::new();
            let mut err = Vec::new();
            let code = cf4::run(&args, &env, &cwd, &mut input, &mut out, &mut err);
            (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
        })
        .await
        .unwrap()
    }
}

async fn board_call(client: &HostClient, member: Option<&str>, project: Option<&str>, call: BoardCall) -> HostResponse {
    client
        .request(HostRequest::Board {
            member: member.map(str::to_owned),
            project: project.map(str::to_owned),
            call,
            session: None,
            op_id: None,
        })
        .await
        .unwrap()
}

/// Waits until `IdleHarness` has launched a terminal for `(member_name, task_id)` and written its
/// live `rg-...` grant token into `launches/<slug>/<member>[/T-n]/grant.txt`.
async fn wait_live_grant(home: &Path, slug: &str, member_name: &str, task_id: Option<i64>) -> String {
    let name = match task_id {
        Some(tid) => format!("{member_name}.T-{tid}"),
        None => member_name.to_owned(),
    };
    let grant_file = home.join("launches").join(slug).join(name).join("grant.txt");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(token) = std::fs::read_to_string(&grant_file) {
            let trimmed = token.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for live grant at {}", grant_file.display());
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

/// Waits until `file` exists and contains `needle`.
async fn wait_file_contains(file: &Path, needle: &str) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(text) = std::fs::read_to_string(file) {
            if text.contains(needle) {
                return text;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {} to contain {needle:?}",
            file.display()
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

/// Tests `ARCH-18` (MCP parity, `role_read`, `task_show`, `task_cancel`, MCP-channel guidance),
/// `ARCH-19` (`say --task` targeting & ambiguity refusal, `person`/`you`/`human` aliases,
/// `--file` & `-` stdin across commands, MCP-aware `Inbox Pointer`), and `ARCH-21` (`task cancel`
/// revoking grants & freeing Lead slot, `parent_feature_id`, `--to <name> --role <role>`,
/// `--needs` DAG release, cooldown routing + early clear).
#[tokio::test]
async fn phase3_cli_mcp_and_workflow_features_end_to_end() {
    let host = MiniHost::start().await;
    let dir = host.project_dir.to_string_lossy().into_owned();
    let (client, _) = HostClient::connect(&host.socket, "person").await.unwrap();

    // Create project and add Chief (`mcp-idle`), Lead (`cli-idle`), multi-role Worker+Reviewer w1
    // (`mcp-idle`), and backup w1-backup (`cli-idle`).
    let slug = match board_call(&client, None, None, BoardCall::ProjectAdd { dir, name: Some("P3".to_owned()) }).await {
        HostResponse::Board { reply } => match *reply {
            BoardReply::Project { project } => project.slug,
            other => panic!("unexpected: {other:?}"),
        },
        other => panic!("unexpected: {other:?}"),
    };
    for (name, role, tier, harness) in [
        ("chief", MemberRole::Chief, None, "mcp-idle"),
        ("lead1", MemberRole::Lead, None, "cli-idle"),
        ("w1", MemberRole::Worker, Some(Tier::Standard), "mcp-idle"),
    ] {
        let resp = board_call(
            &client,
            None,
            Some(&slug),
            BoardCall::MemberAdd {
                name: name.to_owned(),
                role,
                tier,
                harness: harness.to_owned(),
                model: None,
                effort: None,
                read: None,
                args: Vec::new(),
                own_hands: None,
            },
        )
        .await;
        assert!(matches!(resp, HostResponse::Board { .. }), "{name}: {resp:?}");
    }
    let _ = board_call(
        &client,
        None,
        Some(&slug),
        BoardCall::MemberBackup {
            of: "w1".to_owned(),
            name: Some("w1-backup".to_owned()),
            harness: "cli-idle".to_owned(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
        },
    )
    .await;

    // Start Chief and Lead terminals so they receive live grants and we can verify MCP-aware pointers!
    let _ = board_call(&client, None, Some(&slug), BoardCall::MemberStart { name: "chief".to_owned() }).await;
    let _ = board_call(&client, None, Some(&slug), BoardCall::MemberStart { name: "lead1".to_owned() }).await;
    let chief_grant = wait_live_grant(&host.home, &slug, "chief", None).await;
    let lead_grant = wait_live_grant(&host.home, &slug, "lead1", None).await;

    // Verify MCP-aware Inbox Pointer (`ARCH-19`):
    // - Chief (`mcp-idle`, supports_mcp=true) receives `POINTER_MCP` (`inbox_read`)
    // - Lead (`cli-idle`, supports_mcp=false) receives `POINTER` (`cf4 inbox`)
    let (code, _, err) = host.run_cf4(&["say", "chief", "Start check"], &[], "").await;
    assert_eq!(code, 0, "stderr: {err}");
    let (code, _, err) = host
        .run_cf4(&["say", "lead1", "Brief for lead"], &[("CF4_MEMBER", &chief_grant), ("CF4_ROLE", "chief")], "")
        .await;
    assert_eq!(code, 0, "stderr: {err}");
    let chief_log = host.home.join("launches").join(&slug).join("chief").join("typed.log");
    let lead_log = host.home.join("launches").join(&slug).join("lead1").join("typed.log");
    let chief_typed = wait_file_contains(&chief_log, cf_engine::text::POINTER_MCP).await;
    assert!(!chief_typed.contains(cf_engine::text::POINTER), "MCP harness got CLI pointer: {chief_typed}");
    let lead_typed = wait_file_contains(&lead_log, cf_engine::text::POINTER).await;
    assert!(!lead_typed.contains(cf_engine::text::POINTER_MCP), "CLI harness got MCP pointer: {lead_typed}");

    // Read Chief's inbox via `cf4 mcp` and verify MCP-channel guidance recommends MCP tools!
    let inbox_req = format!(
        "{}\n",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"inbox_read","arguments":{}}})
    );
    let (code, mcp_inbox, err) =
        host.run_cf4(&["mcp"], &[("CF4_MEMBER", &chief_grant), ("CF4_ROLE", "chief")], &inbox_req).await;
    assert_eq!(code, 0, "stderr: {err}");
    let inbox_reply: Value = serde_json::from_str(mcp_inbox.trim()).unwrap();
    let inbox_text = inbox_reply["result"]["content"][0]["text"].as_str().unwrap();
    let msg_section = inbox_text.rsplit("\n---\n").next().unwrap_or(inbox_text);
    assert!(msg_section.contains("call `say` with `to: \"person\"`"), "{inbox_text}");
    assert!(!msg_section.contains("cf4 say"), "{inbox_text}");

    // 1. Chief assigns feature T-1 to lead1 via `--file` + `parent_feature_id` provenance!
    let feature_file = host.project_dir.join("feature-brief.txt");
    std::fs::write(&feature_file, "Full feature spec with \"quotes\" and $vars\nLine 2").unwrap();
    let (code, out, err) = host
        .run_cf4(
            &["task", "new", "Auth feature", "--file", "feature-brief.txt", "--to", "lead1"],
            &[("CF4_MEMBER", &chief_grant), ("CF4_ROLE", "chief")],
            "",
        )
        .await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("T-1"), "{out}");
    let _ = host.run_cf4(&["inbox"], &[("CF4_MEMBER", &lead_grant)], "").await;
    let _ = host.run_cf4(&["inbox"], &[("CF4_MEMBER", &lead_grant)], "").await;

    // Passing a mismatched `--role` for w1 is cleanly refused (`A2-12`).
    let (code, _, err) = host
        .run_cf4(
            &["task", "new", "Wrong role", "--brief", "nope", "--to", "w1", "--role", "reviewer"],
            &[("CF4_MEMBER", &lead_grant), ("CF4_ROLE", "lead")],
            "",
        )
        .await;
    assert_ne!(code, 0);
    assert!(err.contains("does not hold the reviewer role"), "{err}");

    // Lead creates T-2 assigned to w1 explicitly as `worker` via stdin `--brief -`!
    let (code, out, err) = host
        .run_cf4(
            &["task", "new", "Review auth", "--brief", "-", "--to", "w1", "--role", "worker"],
            &[("CF4_MEMBER", &lead_grant), ("CF4_ROLE", "lead")],
            "Check every edge case with `backticks`.",
        )
        .await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("T-2") && out.contains("Feature: T-1"), "{out}");

    // Grant issued for w1's T-2 terminal receives Worker role brief via `cf4 role`!
    let w1_t2_grant = wait_live_grant(&host.home, &slug, "w1", Some(2)).await;
    let (code, role_out, err) =
        host.run_cf4(&["role"], &[("CF4_MEMBER", &w1_t2_grant), ("CF4_ROLE", "worker")], "").await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(role_out.contains("You are a worker (**@w1**) on a ConsensFlow board."), "{role_out}");

    // 2. Second task T-3 on busy w1 queues in `lined` (1 active task per slot); cancelling T-2
    //    revokes `w1_t2_grant` and auto-dispatches T-3 to w1!
    let (code, out, err) = host
        .run_cf4(
            &["task", "new", "Build login", "--brief", "Write login.", "--to", "w1"],
            &[("CF4_MEMBER", &lead_grant), ("CF4_ROLE", "lead")],
            "",
        )
        .await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("T-3") && out.contains("in line"), "{out}");

    // `task cancel` cancels T-2, stops its terminal, revokes `w1_t2_grant`, and dispatches T-3!
    let (code, out, err) =
        host.run_cf4(&["task", "cancel", "T-2", "-"], &[("CF4_MEMBER", &lead_grant)], "No longer needed").await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("T-2 is cancelled"), "{out}");
    let (code, _, err) = host.run_cf4(&["task", "show"], &[("CF4_MEMBER", &w1_t2_grant)], "").await;
    assert_eq!(code, 1, "cancelled task grant must be revoked");
    assert!(err.contains("revoked"), "{err}");

    let w1_t3_grant = wait_live_grant(&host.home, &slug, "w1", Some(3)).await;

    let note_file = host.project_dir.join("note.txt");
    std::fs::write(&note_file, "Specific guidance for T-3").unwrap();
    let (code, out, err) =
        host.run_cf4(&["say", "w1", "--task", "T-3", "--file", "note.txt"], &[("CF4_MEMBER", &lead_grant)], "").await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("is sent to w1"), "{out}");

    // `person`, `you`, and `human` aliases all reach the person!
    for alias in ["person", "you", "human"] {
        let (code, out, err) =
            host.run_cf4(&["say", alias, "-"], &[("CF4_MEMBER", &chief_grant)], &format!("Hi via {alias}")).await;
        assert_eq!(code, 0, "{alias}: {err}");
        assert!(out.contains("is sent to you"), "{alias}: {out}");
    }

    // 3. `--needs` DAG holding dependent task T-4 in `lined`, plus missing-dep rejection!
    let (code, out, err) = host
        .run_cf4(
            &["task", "new", "Deploy login", "--brief", "Ship after T-3.", "--to", "w1", "--needs", "T-3"],
            &[("CF4_MEMBER", &lead_grant)],
            "",
        )
        .await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("T-4") && out.contains("in line") && out.contains("Needs: T-3"), "{out}");

    let (code, _, err) = host
        .run_cf4(
            &["task", "new", "Bad dep", "--brief", "Missing.", "--needs", "T-999"],
            &[("CF4_MEMBER", &lead_grant)],
            "",
        )
        .await;
    assert_eq!(code, 1, "expected missing dep error");
    assert!(err.contains("T-999"), "{err}");

    // Finish T-3 via `--file` (blocked mid-turn until unread note m-6 is read), accept T-3 -> T-4 auto-releases!
    let finish_file = host.project_dir.join("result.txt");
    std::fs::write(&finish_file, "Login built and unit-tested.").unwrap();
    let (code, _, err) =
        host.run_cf4(&["task", "finish", "--file", "result.txt"], &[("CF4_MEMBER", &w1_t3_grant)], "").await;
    assert_eq!(code, 1, "expected unread follow-up to block finish");
    assert!(err.contains("unread"), "{err}");
    // Drain T-3's initial brief and follow-up note m-6 using the same-turn unlock on refusal.
    for attempt in 0..4 {
        let (code, _, err) = host.run_cf4(&["inbox"], &[("CF4_MEMBER", &w1_t3_grant)], "").await;
        assert_eq!(code, 0, "inbox {attempt}: {err}");
        let (code, _, err) =
            host.run_cf4(&["task", "finish", "--file", "result.txt"], &[("CF4_MEMBER", &w1_t3_grant)], "").await;
        if code == 0 {
            break;
        }
        assert!(attempt < 3 && err.contains("read your inbox before finishing"), "stderr: {err}");
    }
    let (code, _, err) = host.run_cf4(&["task", "accept", "T-3"], &[("CF4_MEMBER", &lead_grant)], "").await;
    assert_eq!(code, 0, "stderr: {err}");

    let (code, show_t4, err) = host.run_cf4(&["task", "show", "T-4"], &[("CF4_MEMBER", &lead_grant)], "").await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(show_t4.contains("T-4  queued  w1"), "{show_t4}");

    // 4. Cancelling feature T-1 frees Lead's feature slot so Chief can assign a new feature, and
    //    cancels its unfinished subtask T-4 with it (freeing the standard worker slot for the
    //    cooldown routing check below); accepted T-3 stays finished.
    let (code, out, err) =
        host.run_cf4(&["task", "cancel", "T-1", "Scope changed"], &[("CF4_MEMBER", &chief_grant)], "").await;
    assert_eq!(code, 0, "stderr: {err}");
    assert_eq!(out, "T-1 is cancelled (along with subtasks: T-4).\n");
    let (code, out, err) = host
        .run_cf4(
            &["task", "new", "Second feature", "--brief", "New scope", "--to", "lead1"],
            &[("CF4_MEMBER", &chief_grant)],
            "",
        )
        .await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("T-5"), "{out}");

    // 5. MCP server parity (`cf4 mcp`) live over host socket: `role_read`, `task_show`, `task_cancel`.
    let mcp_requests = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"role_read","arguments":{}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"task_show","arguments":{"task_id":"T-5"}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"task_cancel","arguments":{"task_id":"T-5","reason":"Done via MCP"}}}),
    ]
    .iter()
    .map(|v| format!("{v}\n"))
    .collect::<String>();
    let (code, mcp_out, err) =
        host.run_cf4(&["mcp"], &[("CF4_MEMBER", &chief_grant), ("CF4_ROLE", "chief")], &mcp_requests).await;
    assert_eq!(code, 0, "stderr: {err}");
    let replies: Vec<Value> = mcp_out.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(replies.len(), 4, "{mcp_out}");
    assert_eq!(replies[1]["result"]["isError"], false);
    assert!(replies[1]["result"]["content"][0]["text"].as_str().unwrap().contains("You are **@chief**, the Chief"));
    assert_eq!(replies[2]["result"]["isError"], false);
    assert!(replies[2]["result"]["content"][0]["text"].as_str().unwrap().contains("T-5"));
    assert_eq!(replies[3]["result"]["isError"], false);
    assert!(replies[3]["result"]["content"][0]["text"].as_str().unwrap().contains("T-5 is cancelled"));

    // 6. Quota cooldown routes a new standard worker task straight to w1-backup when the slot is free;
    //    once w1-backup's task clears, manual `team start w1` clears cooldown so tasks return to w1!
    {
        let ledger = Ledger::open(&host.ledger_path).unwrap();
        let proj = ledger.project_by_slug(&slug).unwrap().unwrap();
        let w1 = ledger.member_by_name(proj.id, "w1").unwrap().unwrap();
        ledger.member_cooldown_set(w1.id, u64::MAX / 2, "quota exhausted").unwrap();
    }
    let (code, out, err) = host
        .run_cf4(
            &["task", "new", "During cooldown", "--brief", "Do it.", "--tier", "standard"],
            &[("CF4_MEMBER", &chief_grant)],
            "",
        )
        .await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("w1-backup"), "expected backup during cooldown, got: {out}");

    // While w1-backup holds T-6, the slot is busy so another standard task lines up rather than launching concurrently!
    let (code, out_lined, err) = host
        .run_cf4(
            &["task", "new", "Queued while backup works", "--brief", "Wait.", "--tier", "standard"],
            &[("CF4_MEMBER", &chief_grant)],
            "",
        )
        .await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out_lined.contains("in line"), "expected lined while backup holds slot, got: {out_lined}");

    // Clear w1's cooldown, then cancel T-6 and T-7 so the slot is free for a fresh task routed to w1.
    let (code, _, err) = host.run_cf4(&["team", "start", "w1"], &[], "").await;
    assert_eq!(code, 0, "stderr: {err}");
    let (code, _, err) = host.run_cf4(&["task", "cancel", "T-7", "Cleanup"], &[("CF4_MEMBER", &chief_grant)], "").await;
    assert_eq!(code, 0, "stderr: {err}");
    let (code, _, err) = host.run_cf4(&["task", "cancel", "T-6", "Done"], &[("CF4_MEMBER", &chief_grant)], "").await;
    assert_eq!(code, 0, "stderr: {err}");

    let (code, out, err) = host
        .run_cf4(
            &["task", "new", "After manual start", "--brief", "Do it.", "--tier", "standard"],
            &[("CF4_MEMBER", &chief_grant)],
            "",
        )
        .await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("  w1  ") && !out.contains("w1-backup"), "expected primary after cooldown clear: {out}");

    host.stop().await;
}

/// A note already waiting when the worker asks can reach it before anyone answers (`T-652`).
/// Render the board's actual replies in both channels, reading each message just once.
#[test]
fn a_note_before_the_answer_leaves_the_worker_waiting_for_its_question() {
    use cf_engine::{text::Channel, Board, BoardError, Caller};
    use cf_proto::board::message_label;

    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(cf_base::time::ManualClock::at(1_000)));
    let project = board.project_add(&Caller::Person, "/work/demo", None).unwrap();
    let member = |name, role| {
        Caller::Member(board.member_add(&Caller::Person, &project, name, role, "pi", None, &[], name).unwrap())
    };
    let chief = member("chief", MemberRole::Chief);
    let worker = member("w1", MemberRole::Worker);
    let task = board.task_new_given(&chief, &project, "Say hi", "Write a greeting.", "w1").unwrap();
    let state = || {
        let current = board.ledger().task(task.id).unwrap().unwrap();
        let view = board.task_view(&current).unwrap();
        (view.state, view.answer_queued)
    };
    let render = |call: BoardCall, reply: BoardReply| {
        [Channel::Cli, Channel::Mcp]
            .map(|channel| cf4::render::reply_for_call(channel, Some(MemberRole::Worker), &call, &reply))
    };
    let read = || {
        let brought = board.inbox(&worker, &project).unwrap();
        let messages = board.message_views(project.id, &brought).unwrap();
        assert_eq!(messages.len(), 1);
        render(BoardCall::Inbox, BoardReply::Inbox { messages, brief: None, standing: None, more: 0, again: false })
    };

    read();
    assert_eq!(state(), (TaskState::Working, false));
    let note = board.say(&Caller::Person, &project, "w1", "Stop editing the draft.").unwrap();
    let question = board.ask(&worker, None, "Which greeting?").unwrap();
    let marker = format!("answers {}", message_label(question.id));
    let ask = BoardCall::Ask { question: question.body.clone(), task_id: None };
    for text in render(ask, BoardReply::Message { message: board.message_view(&question).unwrap() }) {
        assert!(text.contains(&format!("`{marker}`")), "{text}");
    }
    assert_eq!(state(), (TaskState::Waiting, false));
    for text in read() {
        assert!(
            text.contains(&format!("{} · note from the user · T-1\n{}", message_label(note.id), note.body)),
            "{text}"
        );
        assert!(!text.contains(&marker), "{text}");
    }
    assert!(board.question_waits(&question).unwrap());
    assert_eq!(state(), (TaskState::Waiting, false));

    let answer = board.answer(&chief, &project, question.id, "Use hi.").unwrap();
    assert_eq!(state(), (TaskState::Waiting, true));
    let err = board.task_finish(&worker, None, "Too soon").unwrap_err();
    assert!(matches!(err, BoardError::UnreadBeforeFinish(ref why) if why.contains(&message_label(answer.id))), "{err}");
    assert_eq!(state(), (TaskState::Waiting, true));
    for text in read() {
        assert!(text.contains(&format!("answer from chief · T-1 · {marker}\nUse hi.")), "{text}");
    }
    assert_eq!(state(), (TaskState::Working, false));
    assert_eq!(board.task_finish(&worker, None, "Reported the greeting.").unwrap().state, TaskState::Done);
}

/// Verifies DAG cycle detection (direct and transitive) and coordinator attention alerts at the engine boundary (`ARCH-21`).
#[test]
fn dag_cycle_detection_and_coordinator_attention_work() {
    let ledger = Ledger::in_memory().unwrap();
    let clock = Arc::new(cf_base::time::ManualClock::at(10_000));
    let board = cf_engine::Board::new(ledger, clock);
    let tmp = tempfile::tempdir().unwrap();
    let project = board.project_add(&cf_engine::Caller::Person, tmp.path().to_str().unwrap(), Some("Dag")).unwrap();
    let chief = board
        .member_add(&cf_engine::Caller::Person, &project, "chief", MemberRole::Chief, "pi", None, &[], "p-c")
        .unwrap();
    let w1 = board
        .member_add(&cf_engine::Caller::Person, &project, "w1", MemberRole::Worker, "pi", None, &[], "p-w1")
        .unwrap();
    let chief_caller = cf_engine::Caller::Member(chief.clone());

    let t1 = board.task_new_given(&chief_caller, &project, "Step 1", "First", "w1").unwrap();
    let t2 = board.task_new_given_as(&chief_caller, &project, "Step 2", "Second", "w1", None, &[t1.id], None).unwrap();
    assert_eq!(t2.state, TaskState::Lined);

    // Transitive cycle: making t1 depend on t2 (when t2 -> t1) must be refused!
    let err = board.task_add_dependencies(&chief_caller, &project, t1.id, &[t2.id]).unwrap_err();
    assert!(err.to_string().contains("cycle"), "{err}");

    // Coordinator attention alert delivers a durable note to the person.
    assert!(board.tell_coordinator_attention(chief.id, "quota ran out", Some("429 rate limit")).unwrap());
    assert!(!board.tell_coordinator_attention(w1.id, "not a coordinator", None).unwrap());
    let notes = board.ledger().unread_for_person(project.id).unwrap();
    assert_eq!(notes.len(), 1);
    assert!(
        notes[0].body.contains("Coordinator needs attention")
            && notes[0].body.contains("The Chief (chief)")
            && notes[0].body.contains("429 rate limit"),
        "{}",
        notes[0].body
    );
}

/// End-to-end host + CLI verification of `LEAD-15` (coordinator removal with explicit atomic
/// handover) and `LEAD-11` (host restart preserving stopped Chief and pending offline feature
/// results delivered exactly once on resume).
#[tokio::test]
async fn coordinator_removal_handover_and_offline_chief_recovery_over_real_host() {
    let mut host = MiniHost::start().await;
    let dir = host.project_dir.to_string_lossy().into_owned();
    let (client, _) = HostClient::connect(&host.socket, "person").await.unwrap();

    let slug =
        match board_call(&client, None, None, BoardCall::ProjectAdd { dir, name: Some("Leads15".to_owned()) }).await {
            HostResponse::Board { reply } => match *reply {
                BoardReply::Project { project } => project.slug,
                other => panic!("unexpected: {other:?}"),
            },
            other => panic!("unexpected: {other:?}"),
        };
    for (name, role, tier) in [
        ("chief", MemberRole::Chief, None),
        ("lead1", MemberRole::Lead, None),
        ("lead2", MemberRole::Lead, None),
        ("w1", MemberRole::Worker, Some(Tier::Standard)),
    ] {
        let resp = board_call(
            &client,
            None,
            Some(&slug),
            BoardCall::MemberAdd {
                name: name.to_owned(),
                role,
                tier,
                harness: "cli-idle".to_owned(),
                model: None,
                effort: None,
                read: None,
                args: Vec::new(),
                own_hands: None,
            },
        )
        .await;
        assert!(matches!(resp, HostResponse::Board { .. }), "{name}: {resp:?}");
    }

    // Start chief, lead1, and lead2, then stop chief so feature finishes queue offline.
    for who in ["chief", "lead1", "lead2"] {
        let (code, _, err) = host.run_cf4(&["team", "start", who], &[], "").await;
        assert_eq!(code, 0, "start {who} failed: {err}");
    }
    let lead1_grant = wait_live_grant(&host.home, &slug, "lead1", None).await;
    let lead2_grant = wait_live_grant(&host.home, &slug, "lead2", None).await;
    let chief_grant = wait_live_grant(&host.home, &slug, "chief", None).await;

    // Chief assigns feature T-1 to lead1, then stops so feature finishes queue offline.
    let (code, _, err) = host
        .run_cf4(
            &["task", "new", "Auth", "--brief", "Implement auth", "--to", "lead1"],
            &[("CF4_MEMBER", &chief_grant), ("CF4_ROLE", "chief")],
            "",
        )
        .await;
    assert_eq!(code, 0, "assign feature T-1 failed: {err}");
    let (code, _, err) = host.run_cf4(&["team", "stop", "chief"], &[], "").await;
    assert_eq!(code, 0, "stop chief failed: {err}");
    let _ = std::fs::remove_file(host.home.join("launches").join(&slug).join("chief").join("grant.txt"));
    let (code, _, err) = host.run_cf4(&["inbox"], &[("CF4_MEMBER", &lead1_grant)], "").await;
    assert_eq!(code, 0, "lead1 inbox failed: {err}");
    let (code, _, err) = host
        .run_cf4(
            &["task", "new", "Token helper", "--brief", "Write token helper", "--tier", "standard"],
            &[("CF4_MEMBER", &lead1_grant)],
            "",
        )
        .await;
    assert_eq!(code, 0, "task new failed: {err}");
    let w1_grant = wait_live_grant(&host.home, &slug, "w1", Some(2)).await;
    let (code, _, err) = host.run_cf4(&["ask", "HS256 or EdDSA?"], &[("CF4_MEMBER", &w1_grant)], "").await;
    assert_eq!(code, 0, "worker ask failed: {err}");

    // Removing lead1 WITH --handover chief is refused; --handover lead2 succeeds.
    let (code, _, err) = host.run_cf4(&["team", "remove", "lead1", "--handover", "chief"], &[], "").await;
    assert_ne!(code, 0, "expected refusal handing lead feature to chief");
    assert!(err.contains("Chief holds no feature"), "{err}");

    // Removing lead1 WITH --handover lead2 succeeds, revokes lead1's grant, and hands over to lead2.
    let (code, out, err) = host.run_cf4(&["team", "remove", "lead1", "--handover", "lead2"], &[], "").await;
    assert_eq!(code, 0, "remove with handover failed: {err}");
    assert!(out.contains("handed over to @lead2"), "{out}");

    // lead1's revoked grant is now refused on mutations.
    let (code, _, _) = host.run_cf4(&["say", "person", "still alive?"], &[("CF4_MEMBER", &lead1_grant)], "").await;
    assert_ne!(code, 0, "departed coordinator's grant must be rejected");

    // lead2 reads its inbox: receives the Handover first, then w1's question, answers it, accepts T-2, and finishes T-1.
    let (code, inbox1, err) = host.run_cf4(&["inbox"], &[("CF4_MEMBER", &lead2_grant)], "").await;
    assert_eq!(code, 0, "lead2 inbox 1 failed: {err}");
    assert!(inbox1.contains("lead1") && inbox1.contains("T-1"), "{inbox1}");

    // Answer the transferred worker question from lead2 (find its m-<id> in the ledger).
    let q_id = {
        let ledger = Ledger::open(&host.ledger_path).unwrap();
        let lead2 = ledger.member_by_name(1, "lead2").unwrap().unwrap();
        let qs = ledger.unanswered_questions_to(lead2.id).unwrap();
        assert_eq!(qs.len(), 1);
        qs[0].id
    };
    let (code, _, err) =
        host.run_cf4(&["answer", &format!("m-{q_id}"), "Use EdDSA"], &[("CF4_MEMBER", &lead2_grant)], "").await;
    assert_eq!(code, 0, "lead2 answer failed: {err}");
    // Mid-turn finish refusal unlocks same-turn inbox read so w1 can read lead2's answer.
    for attempt in 0..4 {
        let (code, _, err) =
            host.run_cf4(&["task", "finish", "Implemented EdDSA helper"], &[("CF4_MEMBER", &w1_grant)], "").await;
        if code == 0 {
            break;
        }
        assert!(attempt < 3 && err.contains("read your inbox before finishing"), "w1 finish failed: {err}");
        let (code, _, err) = host.run_cf4(&["inbox"], &[("CF4_MEMBER", &w1_grant)], "").await;
        assert_eq!(code, 0, "w1 inbox failed: {err}");
    }
    let (code, _, err) = host.run_cf4(&["task", "accept", "T-2"], &[("CF4_MEMBER", &lead2_grant)], "").await;
    assert_eq!(code, 0, "lead2 accept failed: {err}");
    let (code, _, err) =
        host.run_cf4(&["task", "finish", "T-1", "Auth complete"], &[("CF4_MEMBER", &lead2_grant)], "").await;
    assert_eq!(code, 0, "lead2 finish T-1 failed: {err}");

    // Restart the host completely while chief is still stopped with T-1's feature result pending (`LEAD-11`).
    drop(client);
    host.restart().await;

    // After restart, project opens paused and chief stays stopped even after `project resume`.
    let (code, out, err) = host.run_cf4(&["project", "resume"], &[], "").await;
    assert_eq!(code, 0, "project resume failed: {err}");
    assert!(!out.contains("chief"), "stopped chief must not start on resume: {out}");

    // Starting chief brings the pending feature result once, allowing independent `task check`.
    let (code, _, err) = host.run_cf4(&["team", "start", "chief"], &[], "").await;
    assert_eq!(code, 0, "chief start failed: {err}");
    let chief_grant = wait_live_grant(&host.home, &slug, "chief", None).await;
    let (code, ch_inbox, err) = host.run_cf4(&["inbox"], &[("CF4_MEMBER", &chief_grant)], "").await;
    assert_eq!(code, 0, "chief inbox failed: {err}");
    assert!(ch_inbox.contains("T-1") && ch_inbox.contains("Auth complete"), "{ch_inbox}");

    let (code, _, err) = host
        .run_cf4(
            &["task", "check", "T-1", "Verified EdDSA auth helper after restart"],
            &[("CF4_MEMBER", &chief_grant)],
            "",
        )
        .await;
    assert_eq!(code, 0, "chief task check failed: {err}");

    host.stop().await;
}
