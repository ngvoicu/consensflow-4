//! Tier 1 (`A2-23`): Zero-token, always-on Harness × Role × Own-Hands × Batch-Shim test matrix.
//!
//! 1. Verifies every `(harness, role, own_hands, via_batch_shim)` combination across all 6 built-in
//!    harnesses and all 11 roles: exact member handle, top-of-prompt `own_hands` rule (zero
//!    self-contradiction), zero worktree mentions, expected delivery channel (`-c
//!    developer_instructions`, `--append-system-prompt`, rule file, hook, or `briefed: false`),
//!    argv-size ceiling, and role-appropriate MCP tools.
//! 2. Exercises all 11 roles end-to-end on a live stand-in board (`chief` on/off, `lead` on/off +
//!    live toggle, `worker`, `frontend`, `architect`, `researcher`, `advisor`, `reviewer`,
//!    `tester`, `integrator`, `designer`) including 1-session-per-slot FIFO queuing, `--after`,
//!    `ask`/`answer`, `rework`, `task_finish`, `task_check`, and worker `cf4 history`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use cf_harness::{Conversation, McpServer, OwnSettings};
use cf_proto::MemberRole;
use common::*;

const ALL_ROLES: [MemberRole; 11] = [
    MemberRole::Chief,
    MemberRole::Lead,
    MemberRole::Worker,
    MemberRole::Frontend,
    MemberRole::Architect,
    MemberRole::Researcher,
    MemberRole::Advisor,
    MemberRole::Reviewer,
    MemberRole::Tester,
    MemberRole::Integrator,
    MemberRole::Designer,
];

#[test]
fn matrix_6_harnesses_x_11_roles_x_own_hands_x_batch_shim() {
    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    let cf4 = PathBuf::from("/usr/local/bin/cf4");
    let mcp = McpServer {
        name: "cf-board".to_owned(),
        command: cf4.to_string_lossy().into_owned(),
        args: vec!["mcp".to_owned()],
        env: vec![("CF4_MEMBER".to_owned(), "s-test".to_owned())],
    };

    let harnesses = cf_harness::all();
    assert_eq!(harnesses.len(), 6, "expected all 6 built-in harnesses");

    let mut total_launches = 0usize;
    for harness in &harnesses {
        let id = harness.id();
        for &role in &ALL_ROLES {
            let hands_modes: &[bool] = if role.has_own_hands() { &[false, true] } else { &[false] };
            for &own_hands in hands_modes {
                let name = if role == MemberRole::Chief { "chief".to_owned() } else { format!("{}-m1", role.word()) };
                let channel = if harness.meta().capabilities.supports_mcp {
                    cf_engine::text::Channel::Mcp
                } else {
                    cf_engine::text::Channel::Cli
                };
                let brief = cf_engine::text::role_brief(&name, role, own_hands, &ALL_ROLES, channel);

                // 1. Prompt invariants: exact identity, explicit anti-worktree rule (`#16`), top-of-prompt own_hands rule.
                assert!(
                    brief.contains("Never create separate copies or worktrees of this folder"),
                    "{id}/{role:?}: role brief must include shared-folder anti-worktree rule"
                );
                if role.coordinates() {
                    assert!(
                        brief.contains("No worktrees, branches, or merges"),
                        "{id}/{role:?}: coordinator brief must forbid worktrees/branches/merges"
                    );
                }
                if role != MemberRole::Chief {
                    assert!(brief.contains(&format!("@{name}")), "{id}/{role:?}: brief must name handle @{name}");
                } else {
                    assert!(brief.contains("the Chief"), "{id}/chief: brief must name the Chief");
                }
                if role.has_own_hands() {
                    let top: String = brief.chars().take(900).collect();
                    let top_lower = top.to_ascii_lowercase();
                    assert!(
                        top_lower.contains("own hands"),
                        "{id}/{role:?}/own_hands={own_hands}: own-hands rule must be promoted to top of prompt:\n{top}"
                    );
                    if !own_hands {
                        assert!(
                            !brief.contains("yourself or with"),
                            "{id}/{role:?}/own_hands=false: must never contain self-contradictory 'yourself or with'"
                        );
                        assert!(
                            top_lower.contains("off") || top_lower.contains("do not"),
                            "{id}/{role:?}/own_hands=false: top rule must forbid direct work:\n{top}"
                        );
                    } else {
                        assert!(
                            top_lower.contains("on") || top_lower.contains("yourself"),
                            "{id}/{role:?}/own_hands=true: top rule must permit direct work:\n{top}"
                        );
                    }
                } else if role == MemberRole::Lead {
                    let top: String = brief.chars().take(1000).collect();
                    assert!(
                        top.to_ascii_lowercase().contains("delegate") && !brief.contains("own hands is on"),
                        "{id}/Lead: brief must always delegate:\n{top}"
                    );
                }

                // 2. Role-appropriate MCP tool catalog invariants.
                let tools = cf4::catalog::tool_names_for(role);
                if role.coordinates() {
                    for required in ["task_new", "task_accept", "task_rework", "task_cancel", "board_show"] {
                        assert!(tools.contains(&required), "{role:?} missing coordinator tool {required}");
                    }
                    if role == MemberRole::Chief {
                        assert!(tools.contains(&"task_check"), "Chief must have task_check");
                    } else {
                        assert!(!tools.contains(&"feature_open"), "Lead must NOT expose removed feature_open");
                        assert!(tools.contains(&"task_finish"), "Lead must have task_finish");
                    }
                } else {
                    for required in ["task_finish", "ask", "say", "task_show"] {
                        assert!(tools.contains(&required), "{role:?} missing taking tool {required}");
                    }
                    for forbidden in ["task_new", "task_accept", "task_check", "feature_open"] {
                        assert!(!tools.contains(&forbidden), "{role:?} must NOT expose coordinator tool {forbidden}");
                    }
                }

                // 3. Launch invariants for native executable vs Windows `.cmd`/`.bat` batch shim.
                for via_batch_shim in [false, true] {
                    let launch_dir = tmp.path().join(format!("{id}-{}-{own_hands}-{via_batch_shim}", role.word()));
                    let agent_env = vec![
                        ("CF4_MEMBER".to_owned(), format!("pass-{name}")),
                        ("CF4_ROLE".to_owned(), role.word().to_owned()),
                        ("CF4_SOCKET".to_owned(), tmp.path().join("host.sock").to_string_lossy().into_owned()),
                    ];
                    let req = MemberLaunch {
                        model: None,
                        effort: None,
                        args: &[],
                        cwd: &cwd,
                        launch_dir: &launch_dir,
                        cf4: &cf4,
                        agent_env: &agent_env,
                        mcp: harness.meta().capabilities.supports_mcp.then_some(&mcp),
                        role_brief: &brief,
                        own_settings: OwnSettings::None,
                        conversation: Some(Conversation::New { name: "conv-1" }),
                        via_batch_shim,
                        specmint: None,
                    };
                    let spec = harness.launch(&req);
                    total_launches += 1;

                    // Dead `CF4_BRIEF` must never be emitted anywhere.
                    assert!(
                        !spec.env.iter().any(|(k, _)| k == "CF4_BRIEF"),
                        "{id}/{role:?}: dead CF4_BRIEF env var must not be set"
                    );

                    // Combined argv byte ceiling guard (must fit comfortably under OS limits).
                    let argv_bytes: usize = spec.args.iter().map(String::len).sum();
                    if via_batch_shim {
                        assert!(
                            argv_bytes < 4_000,
                            "{id}/{role:?} under Windows batch shim must keep argv compact (<4 KB), got {argv_bytes}"
                        );
                    } else {
                        assert!(argv_bytes < 32_000, "{id}/{role:?} argv unexpectedly huge ({argv_bytes} bytes)");
                    }

                    match id {
                        "codex" => {
                            let has_dev_instr = spec.args.iter().any(|a| a.starts_with("developer_instructions="));
                            if via_batch_shim {
                                assert!(!spec.briefed, "codex batch shim must fall back to briefed=false");
                                assert!(!has_dev_instr, "codex batch shim must omit CLI developer_instructions");
                            } else {
                                assert!(spec.briefed, "native codex must deliver brief at launch");
                                assert!(has_dev_instr, "native codex must pass -c developer_instructions=...");
                                let dev_arg =
                                    spec.args.iter().find(|a| a.starts_with("developer_instructions=")).unwrap();
                                assert!(dev_arg.contains(&name) || role == MemberRole::Chief);
                            }
                        }
                        "claude" => {
                            let has_append = spec.args.iter().any(|a| a == "--append-system-prompt");
                            if via_batch_shim {
                                assert!(!spec.briefed, "claude batch shim must fall back to briefed=false");
                                assert!(!has_append, "claude batch shim must omit --append-system-prompt");
                            } else {
                                assert!(spec.briefed, "native claude must deliver brief at launch");
                                assert!(has_append, "native claude must pass --append-system-prompt");
                            }
                        }
                        "pi" | "devin" | "muse" | "agy" => {
                            // File/hook/rule based harnesses always write their brief inside launch files
                            // or fall back cleanly without bloating argv.
                            let brief_in_files = spec
                                .files
                                .iter()
                                .any(|f| f.contents.contains("ConsensFlow") || f.contents.contains("cf4"));
                            if spec.briefed {
                                assert!(
                                    brief_in_files || spec.args.iter().any(|a| a.contains(&name)),
                                    "{id}/{role:?}: briefed=true harness must place brief in launch files or args"
                                );
                            }
                        }
                        other => panic!("unexpected harness id {other}"),
                    }
                }
            }
        }
    }
    assert_eq!(total_launches, 6 * 12 * 2, "expected 144 matrix cells (6 harnesses × 12 role/hands × 2 launch modes)");
}

#[test]
fn standin_board_lifecycle_exercises_all_11_roles_own_hands_fifo_after_ask_rework_and_worker_history() {
    let scene = Scene::new(Door::TypedLine);

    // 1. Chief (checks T-1 when lead finishes), Lead (opens T-1, finishes T-1), and all taking roles.
    scene.member(
        "chief",
        "chief",
        &["cf4 inbox && cf4 task check T-1 'Verified all role outputs and tests.'", "cf4 inbox", "cf4 inbox"],
    );
    scene.member(
        "lead1",
        "lead",
        &[
            "cf4 inbox",
            "cf4 inbox && cf4 task finish T-1 'All roles completed and verified.'",
            "cf4 inbox",
            "cf4 inbox",
        ],
    );
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox && cf4 ask 'Confirm header wording?'",
            "cf4 inbox && cf4 task finish 'First draft done'",
            "cf4 inbox && cf4 task finish 'Revised draft done'",
            "cf4 inbox && cf4 task finish 'Queued follow-up done'",
            "cf4 inbox && cf4 task finish 'After continuation done'",
        ],
    );
    let other_roles = [
        ("fe1", "frontend"),
        ("arch1", "architect"),
        ("res1", "researcher"),
        ("adv1", "advisor"),
        ("rev1", "reviewer"),
        ("tst1", "tester"),
        ("int1", "integrator"),
    ];
    for (handle, role) in &other_roles {
        let step = format!("cf4 inbox && cf4 task finish '{handle} verified'");
        scene.member(handle, role, &[&step]);
    }
    // Designer enforces harness == "codex".
    let designer_err = scene.cf4_fails(&["team", "add", "des1", "--role", "designer", "--harness", "scripted"]);
    assert!(designer_err.contains("Codex") || designer_err.contains("codex"), "{designer_err}");

    // Assign feature T-1 to lead1 so it moves to Working when lead1 reads its inbox.
    scene.cf4_as_chief(&["task", "new", "Ship Alpha 2", "--brief", "Coordinate all roles.", "--to", "lead1"]);
    scene.wait_task("T-1", TaskState::Working);

    // 2. 1-session-per-slot FIFO: two routed tasks to standard worker -> T-2 active, T-3 Lined!
    let t2 = scene.cf4(&["task", "new", "Build core", "--brief", "Step 1", "--tier", "standard", "--role", "worker"]);
    assert!(t2.contains("T-2"), "{t2}");
    let t3 = scene.cf4(&["task", "new", "Build part 2", "--brief", "Step 2", "--tier", "standard", "--role", "worker"]);
    assert!(t3.contains("T-3"), "{t3}");

    // T-2 asks a question (Waiting); T-3 stays Lined until T-2 is accepted (`A2-01` FIFO).
    scene.wait_task("T-2", TaskState::Waiting);
    assert_eq!(scene.task_state("T-3"), Some(TaskState::Lined), "second task on same slot must wait in FIFO line");

    // Person finds the open question in project messages and answers it -> w1 finishes T-2.
    let all_msgs = scene.cf4(&["messages", "--all"]);
    let q_id = all_msgs
        .lines()
        .find(|line| line.contains("question") || line.contains("Confirm header wording"))
        .and_then(|line| {
            line.split_whitespace().find_map(|w| {
                let t = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '-');
                t.starts_with("m-").then(|| t.to_owned())
            })
        })
        .unwrap_or_else(|| panic!("expected question message in messages --all:\n{all_msgs}"));
    scene.cf4(&["answer", &q_id, "Use concise wording."]);
    scene.wait_task("T-2", TaskState::Done);

    scene.cf4(&["task", "rework", "T-2", "Add unit tests too."]);
    scene.wait_task("T-2", TaskState::Done);
    assert_eq!(scene.task_state("T-3"), Some(TaskState::Lined), "T-3 stays Lined through rework until T-2 accepted");
    scene.accept("T-2");
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Finished));

    // Accepting T-2 frees the slot -> T-3 automatically runs and finishes!
    scene.wait_task("T-3", TaskState::Done);
    scene.accept("T-3");
    assert_eq!(scene.task_state("T-3"), Some(TaskState::Finished));

    // 3. `--after T-3`: continues w1's archived conversation from T-3.
    let t4 = scene.cf4(&["task", "new", "Polish core", "--brief", "Step 3", "--after", "T-3"]);
    assert!(t4.contains("T-4"), "{t4}");
    scene.wait_task("T-4", TaskState::Done);
    scene.accept("T-4");

    // 4. Exercise all 7 remaining specialist taking roles concurrently (distinct slots run in parallel!).
    let mut role_tasks = Vec::new();
    for (handle, role) in &other_roles {
        let out = scene.cf4(&[
            "task",
            "new",
            &format!("Work for {role}"),
            "--brief",
            "Report back.",
            "--tier",
            "standard",
            "--role",
            role,
        ]);
        let tid = out
            .split_whitespace()
            .find(|w| w.starts_with("T-"))
            .unwrap()
            .trim_matches(|c: char| !c.is_alphanumeric() && c != '-')
            .to_owned();
        role_tasks.push((handle.to_owned(), tid));
    }
    for (_handle, tid) in &role_tasks {
        scene.wait_task(tid, TaskState::Done);
        scene.accept(tid);
        assert_eq!(scene.task_state(tid), Some(TaskState::Finished));
    }

    // 5. Worker History is readable by the person (`A2-16`).
    let worker_hist = scene.cf4(&["history", "--of", "w1"]);
    assert!(!worker_hist.is_empty(), "worker history should return recorded content");

    // 6. Lead finishes T-1 via PTY, then Chief verifies and checks T-1 via PTY!
    scene.cf4_as_chief(&["say", "lead1", "All tasks done; finish T-1."]);
    scene.wait_task("T-1", TaskState::Checked);

    // 7. Live `own_hands` toggles on Chief only (Lead refused).
    assert!(scene.cf4(&["team", "hands", "chief", "on"]).contains("own hands"));
    assert!(scene.cf4(&["team", "hands", "chief", "off"]).contains("own hands"));
    assert!(scene.cf4_fails(&["team", "hands", "lead1", "on"]).contains("own hands"));
}
