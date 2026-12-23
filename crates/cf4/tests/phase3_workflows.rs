#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Phase 3 (`ARCH-18`–`ARCH-22`) end-to-end workflow integration tests against a real `HostServer`,
//! real PTYs, real SQLite ledger, `cf4` CLI, and `cf4 mcp`.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use cf_host::HostClient;
use cf_ledger::Ledger;
use cf_proto::board::MemberSpec;
use cf_proto::{BoardCall, BoardReply, HostResponse, MemberRole, MessageKind, TaskState, Tier};
use serde_json::{json, Value};

#[path = "common/mini_host.rs"]
mod mini_host;
use mini_host::{board_call, start_project, MiniHost};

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
/// revoking grants, manual naming,
/// `--needs` DAG release, routing past a resting member to an independent sibling + early clear).
#[tokio::test]
async fn phase3_cli_mcp_and_workflows_end_to_end() {
    let host = MiniHost::start().await;
    let (client, _) = HostClient::connect(&host.socket, "person").await.unwrap();

    // Standing seats on distinct channels and a worker with one active task at a time.
    let members = [
        ("chief", MemberRole::Chief, None, "mcp-idle"),
        ("c1", MemberRole::Counsel, None, "cli-idle"),
        ("d1", MemberRole::Designer, Some(Tier::Complex), "cli-idle"),
        ("w1", MemberRole::Worker, Some(Tier::Standard), "mcp-idle"),
    ];
    let slug = start_project(&client, &host.project_dir, "P3", &members).await;
    let chief_grant = host.live_grant(&slug, "chief", None).await;

    // Verify MCP-aware Inbox Pointer (`ARCH-19`):
    // - Chief (`mcp-idle`, supports_mcp=true) receives `POINTER_MCP` (`inbox_read`)
    // - Counsel (`cli-idle`, supports_mcp=false) receives `POINTER` (`cf4 inbox`)
    let (code, _, err) = host.run_cf4(&["say", "chief", "Start check"], &[], "").await;
    assert_eq!(code, 0, "stderr: {err}");
    let (code, _, err) = host
        .run_cf4(&["say", "c1", "Brief for Counsel"], &[("CF4_MEMBER", &chief_grant), ("CF4_ROLE", "chief")], "")
        .await;
    assert_eq!(code, 0, "stderr: {err}");
    let chief_log = host.home.join("launches").join(&slug).join("chief").join("typed.log");
    let counsel_log = host.home.join("launches").join(&slug).join("c1").join("typed.log");
    let chief_typed = wait_file_contains(&chief_log, cf_engine::text::POINTER_MCP).await;
    assert!(!chief_typed.contains(cf_engine::text::POINTER), "MCP harness got CLI pointer: {chief_typed}");
    let counsel_typed = wait_file_contains(&counsel_log, cf_engine::text::POINTER).await;
    assert!(!counsel_typed.contains(cf_engine::text::POINTER_MCP), "CLI harness got MCP pointer: {counsel_typed}");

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

    // Chief routes directly to Designer using a file brief.
    let task_file = host.project_dir.join("task-brief.txt");
    std::fs::write(&task_file, "Full task spec with \"quotes\" and $vars\nLine 2").unwrap();
    let (code, out, err) = host
        .run_cf4(
            &["task", "new", "Auth icon", "--file", "task-brief.txt", "--role", "designer", "--tier", "complex"],
            &[("CF4_MEMBER", &chief_grant), ("CF4_ROLE", "chief")],
            "",
        )
        .await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("T-1"), "{out}");
    // The Chief cannot assign a task by name.
    let (code, _, err) = host
        .run_cf4(
            &["task", "new", "Wrong role", "--brief", "nope", "--to", "w1"],
            &[("CF4_MEMBER", &chief_grant), ("CF4_ROLE", "chief")],
            "",
        )
        .await;
    assert_ne!(code, 0);
    assert!(err.contains("only the user gives a task to a member"), "{err}");

    // Chief creates T-2 assigned to w1 explicitly as `worker` via stdin `--brief -`!
    let (code, out, err) = host
        .run_cf4(
            &["task", "new", "Review auth", "--brief", "-", "--tier", "standard", "--role", "worker"],
            &[("CF4_MEMBER", &chief_grant), ("CF4_ROLE", "chief")],
            "Check every edge case with `backticks`.",
        )
        .await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("T-2"), "{out}");

    // Grant issued for w1's T-2 terminal receives Worker role brief via `cf4 role`!
    let w1_t2_grant = host.live_grant(&slug, "w1", Some(2)).await;
    let (code, role_out, err) =
        host.run_cf4(&["role"], &[("CF4_MEMBER", &w1_t2_grant), ("CF4_ROLE", "worker")], "").await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(role_out.contains("You are **@w1**, a Worker on this project."), "{role_out}");

    // 2. Second task T-3 on busy w1 queues in `lined` (1 active task per slot); cancelling T-2
    //    revokes `w1_t2_grant` and auto-dispatches T-3 to w1!
    let (code, out, err) = host
        .run_cf4(
            &["task", "new", "Build login", "--brief", "Write login.", "--tier", "standard"],
            &[("CF4_MEMBER", &chief_grant), ("CF4_ROLE", "chief")],
            "",
        )
        .await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("T-3") && out.contains("in line"), "{out}");

    // `task cancel` cancels T-2, stops its terminal, revokes `w1_t2_grant`, and dispatches T-3!
    let (code, out, err) =
        host.run_cf4(&["task", "cancel", "T-2", "-"], &[("CF4_MEMBER", &chief_grant)], "No longer needed").await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("T-2 is cancelled"), "{out}");
    let (code, _, err) = host.run_cf4(&["task", "show"], &[("CF4_MEMBER", &w1_t2_grant)], "").await;
    assert_eq!(code, 1, "cancelled task grant must be revoked");
    assert!(err.contains("revoked"), "{err}");

    let w1_t3_grant = host.live_grant(&slug, "w1", Some(3)).await;

    let note_file = host.project_dir.join("note.txt");
    std::fs::write(&note_file, "Specific guidance for T-3").unwrap();
    let (code, out, err) =
        host.run_cf4(&["say", "w1", "--task", "T-3", "--file", "note.txt"], &[("CF4_MEMBER", &chief_grant)], "").await;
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
            &["task", "new", "Deploy login", "--brief", "Ship after T-3.", "--tier", "standard", "--needs", "T-3"],
            &[("CF4_MEMBER", &chief_grant)],
            "",
        )
        .await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("T-4") && out.contains("in line") && out.contains("Needs: T-3"), "{out}");

    let (code, _, err) = host
        .run_cf4(
            &["task", "new", "Bad dep", "--brief", "Missing.", "--needs", "T-999"],
            &[("CF4_MEMBER", &chief_grant)],
            "",
        )
        .await;
    assert_eq!(code, 1, "expected missing dep error");
    assert!(err.contains("T-999"), "{err}");

    // Finish T-3 via `--file` (blocked mid-turn until unread note is read), accept T-3 -> T-4 auto-releases!
    let finish_file = host.project_dir.join("result.txt");
    std::fs::write(&finish_file, "Login built and unit-tested.").unwrap();
    let (code, _, err) =
        host.run_cf4(&["task", "finish", "--file", "result.txt"], &[("CF4_MEMBER", &w1_t3_grant)], "").await;
    assert_eq!(code, 1, "expected unread follow-up to block finish");
    assert!(err.contains("unread"), "{err}");
    // Drain T-3's initial brief and follow-up note using the same-turn unlock on refusal.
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
    let (code, _, err) = host.run_cf4(&["task", "accept", "T-3"], &[("CF4_MEMBER", &chief_grant)], "").await;
    assert_eq!(code, 0, "stderr: {err}");

    let (code, show_t4, err) = host.run_cf4(&["task", "show", "T-4"], &[("CF4_MEMBER", &chief_grant)], "").await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(show_t4.contains("T-4  queued  w1"), "{show_t4}");

    // Cancellation affects just one task. T-4 needs separate cancellation to free w1.
    let (code, out, err) =
        host.run_cf4(&["task", "cancel", "T-1", "Scope changed"], &[("CF4_MEMBER", &chief_grant)], "").await;
    assert_eq!(code, 0, "stderr: {err}");
    assert_eq!(out, "T-1 is cancelled.\n");
    let (code, out, err) =
        host.run_cf4(&["task", "cancel", "T-4", "Scope changed"], &[("CF4_MEMBER", &chief_grant)], "").await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("T-4 is cancelled"), "{out}");
    let (code, out, err) = host
        .run_cf4(
            &["task", "new", "Second icon", "--brief", "New scope", "--role", "designer"],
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

    let _ = board_call(
        &client,
        None,
        Some(&slug),
        BoardCall::MemberAdd {
            session_id: None,
            name: "w2".to_owned(),
            role: MemberRole::Worker,
            tier: Some(Tier::Standard),
            harness: "cli-idle".to_owned(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
            is_consensus_coordinator: false,
            in_consensus: false,
        },
    )
    .await;

    // 6. A resting w1 (a timed board pause, not a quota block) is not available: a new standard
    //    worker task goes straight to its independent sibling w2 (`TEAM-5`). Once w1's pause is over
    //    and w2's work is gone, tasks go to w1 again, first in the stable order.
    {
        let ledger = Ledger::open_beside_its_host(&host.ledger_path).unwrap();
        let proj = ledger.project_by_slug(&slug).unwrap().unwrap();
        let w1 = ledger.member_by_name(proj.id, "w1").unwrap().unwrap();
        ledger.member_cooldown_set(w1.id, u64::MAX / 2, "repeated harness errors").unwrap();
    }
    let (code, out, err) = host
        .run_cf4(
            &["task", "new", "While w1 rests", "--brief", "Do it.", "--tier", "standard"],
            &[("CF4_MEMBER", &chief_grant)],
            "",
        )
        .await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out.contains("  w2  "), "expected the available sibling while w1 rests, got: {out}");

    // While w2 holds T-6 and w1 rests, no member of the slot is available: another standard task
    // lines up rather than launching on a resting member, and no tier is relaxed for it.
    let (code, out_lined, err) = host
        .run_cf4(
            &["task", "new", "Queued while w2 works", "--brief", "Wait.", "--tier", "standard"],
            &[("CF4_MEMBER", &chief_grant)],
            "",
        )
        .await;
    assert_eq!(code, 0, "stderr: {err}");
    assert!(out_lined.contains("in line"), "expected lined while no member is available, got: {out_lined}");

    // End w1's pause, then cancel T-6 and T-7 so the slot is free for a fresh task routed to w1.
    {
        let ledger = Ledger::open_beside_its_host(&host.ledger_path).unwrap();
        let proj = ledger.project_by_slug(&slug).unwrap().unwrap();
        let w1 = ledger.member_by_name(proj.id, "w1").unwrap().unwrap();
        ledger.member_cooldown_clear(w1.id).unwrap();
    }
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
    assert!(out.contains("  w1  ") && !out.contains("  w2  "), "expected w1 once its pause ended: {out}");

    host.stop().await;
}

/// A project in `dir` on `board`, and its Chief.
fn started(board: &cf_engine::Board, dir: &str) -> (cf_ledger::Project, cf_ledger::Member) {
    let chief = MemberSpec {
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
    };
    let (project, mut members) =
        board.project_start(&cf_engine::Caller::Person, dir, None, &[chief], &["p-c".to_owned()]).unwrap();
    (project, members.remove(0))
}

/// A note already waiting when the worker asks can reach it before anyone answers (`T-652`).
/// Render the board's actual replies in both channels, reading each message just once.
#[test]
fn a_note_before_the_answer_leaves_the_worker_waiting_for_its_question() {
    use cf_engine::{text::Channel, Board, BoardError, Caller};
    use cf_proto::board::message_label;

    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(cf_base::time::ManualClock::at(1_000)));
    let (project, chief) = started(&board, "/work/demo");
    let chief = Caller::Member(chief);
    let worker = board.member_add(&Caller::Person, &project, "w1", MemberRole::Worker, "pi", None, &[], "p-w1");
    let worker = Caller::Member(worker.unwrap());
    let task = board
        .task_new_routed(&chief, &project, "Say hi", "Write a greeting.", MemberRole::Worker, Tier::Standard)
        .unwrap();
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
    for text in render(
        ask,
        BoardReply::Message { message: board.message_view(&question).unwrap(), queued_while_working: false },
    ) {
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
    let (project, chief) = started(&board, tmp.path().to_str().unwrap());
    let w1 = board
        .member_add(&cf_engine::Caller::Person, &project, "w1", MemberRole::Worker, "pi", None, &[], "p-w1")
        .unwrap();
    let chief_caller = cf_engine::Caller::Member(chief.clone());

    let t1 =
        board.task_new_routed(&chief_caller, &project, "Step 1", "First", MemberRole::Worker, Tier::Standard).unwrap();
    let t2 = board
        .task_new_routed_with_needs(
            &chief_caller,
            &project,
            "Step 2",
            "Second",
            MemberRole::Worker,
            Some(Tier::Standard),
            &[t1.id],
        )
        .unwrap();
    assert_eq!(t2.state, TaskState::Lined);

    // Transitive cycle: making t1 depend on t2 (when t2 -> t1) must be refused!
    let err = board.task_add_dependencies(&chief_caller, &project, t1.id, &[t2.id]).unwrap_err();
    assert!(err.to_string().contains("cycle"), "{err}");

    // Coordinator attention alert delivers a durable note to the person.
    assert!(board
        .tell_coordinator_attention(
            chief.id,
            cf_engine::Cause::ProviderRefusal {
                kind: cf_engine::RefusalCause::Usage,
                detail: "quota ran out",
                said: Some("429 rate limit"),
            },
        )
        .unwrap());
    assert!(!board.tell_coordinator_attention(w1.id, cf_engine::Cause::Board("not a coordinator")).unwrap());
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

/// The host's refusal of `call` from the person, word for word.
async fn refusal_of(client: &HostClient, slug: &str, call: BoardCall) -> String {
    match board_call(client, None, Some(slug), call).await {
        HostResponse::Error { message, .. } => message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// Results for a stopped Chief survive a host restart and are delivered once.
#[tokio::test]
async fn coordinator_removal_guard_and_offline_chief_recovery_over_real_host() {
    let mut host = MiniHost::start().await;
    let (client, _) = HostClient::connect(&host.socket, "person").await.unwrap();

    let members =
        [("chief", MemberRole::Chief, None, "cli-idle"), ("w1", MemberRole::Worker, Some(Tier::Standard), "cli-idle")];
    let slug = start_project(&client, &host.project_dir, "Offline", &members).await;
    let chief_grant = host.live_grant(&slug, "chief", None).await;
    let refusal = refusal_of(&client, &slug, BoardCall::MemberRemove { name: "chief".to_owned() }).await;
    let (code, _, err) = host.run_cf4(&["team", "remove", "chief"], &[], "").await;
    assert_ne!(code, 0);
    assert!(refusal.contains("Chief") && err.contains(&refusal), "{err}: {refusal}");
    let (code, _, err) = host
        .run_cf4(
            &["task", "new", "Token helper", "--brief", "Write token helper", "--tier", "standard"],
            &[("CF4_MEMBER", &chief_grant)],
            "",
        )
        .await;
    assert_eq!(code, 0, "task new failed: {err}");
    let w1_grant = host.live_grant(&slug, "w1", Some(1)).await;
    let (code, _, err) = host.run_cf4(&["ask", "HS256 or EdDSA?"], &[("CF4_MEMBER", &w1_grant)], "").await;
    assert_eq!(code, 0, "worker ask failed: {err}");
    let question = {
        let ledger = Ledger::open_beside_its_host(&host.ledger_path).unwrap();
        let questions = ledger.unanswered_questions_to(ledger.chief(1).unwrap().unwrap().id).unwrap();
        assert_eq!(questions.len(), 1);
        questions[0].id
    };
    let (code, _, err) =
        host.run_cf4(&["answer", &format!("m-{}", question), "Use EdDSA"], &[("CF4_MEMBER", &chief_grant)], "").await;
    assert_eq!(code, 0, "Chief answer failed: {err}");
    let (code, _, err) = host.run_cf4(&["team", "stop", "chief"], &[], "").await;
    assert_eq!(code, 0, "{err}");
    // An unread answer prevents finishing until the worker reads it.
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
    let pending_results = |host: &MiniHost| {
        let ledger = Ledger::open_beside_its_host(&host.ledger_path).unwrap();
        ledger
            .unread_for_member(ledger.chief(1).unwrap().unwrap().id)
            .unwrap()
            .into_iter()
            .filter(|m| m.kind == MessageKind::Result)
            .map(|m| m.task_id)
            .collect::<Vec<_>>()
    };
    assert_eq!(pending_results(&host), [Some(1)]);
    drop(client);
    host.restart().await;

    // After restart, project opens paused and chief stays stopped even after `project resume`.
    let (code, out, err) = host.run_cf4(&["project", "resume"], &[], "").await;
    assert_eq!(code, 0, "project resume failed: {err}");
    assert!(!out.contains("chief"), "stopped chief must not start on resume: {out}");

    assert_eq!(pending_results(&host), [Some(1)]);
    let (code, _, err) = host.run_cf4(&["team", "start", "chief"], &[], "").await;
    assert_eq!(code, 0, "chief start failed: {err}");
    let chief_grant = host.live_grant(&slug, "chief", None).await;
    let (code, ch_inbox, err) = host.run_cf4(&["inbox"], &[("CF4_MEMBER", &chief_grant)], "").await;
    assert_eq!(code, 0, "chief inbox failed: {err}");
    assert!(ch_inbox.contains("T-1") && ch_inbox.contains("Implemented EdDSA helper"), "{ch_inbox}");
    assert!(pending_results(&host).is_empty());

    let (code, _, err) = host.run_cf4(&["task", "accept", "T-1"], &[("CF4_MEMBER", &chief_grant)], "").await;
    assert_eq!(code, 0, "chief accept failed: {err}");

    host.stop().await;
}
