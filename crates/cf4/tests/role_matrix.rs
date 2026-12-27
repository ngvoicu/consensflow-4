//! Tier 1 (`A2-23`): Zero-token, always-on Harness × Role × Batch-Shim test matrix.
//!
//! 1. Verifies every `(harness, role, via_batch_shim)` combination across all 6 built-in
//!    harnesses and every role except Counsel (checked separately): exact member handle, zero worktree mentions, expected delivery
//!    channel (`-c developer_instructions`, `--append-system-prompt-file`, rule file, hook, or
//!    `briefed: false`), the whole Windows command line (program, quoting and all) well under
//!    `CreateProcess`'s 32,767 characters, and role-appropriate MCP tools.
//! 2. Exercises the Chief and all taking roles on a live stand-in board (`chief`, `worker`,
//!    `frontend`, `architect` — the Architect / Advisor, one of them named `@advisor` —,
//!    `reviewer`, `tester`, `designer`, `video`) including
//!    1-session-per-slot FIFO queuing, `--after`, `ask`/`answer`, `rework`, `task_finish`,
//!    and worker `cf4 history`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use cf_harness::{Conversation, McpServer, OwnSettings};
use cf_proto::MemberRole;
use common::*;

/// The longest a Windows command line may be: `CreateProcess` refuses one past 32,767 UTF-16
/// units. Each launch stays under this, with room to spare for what a host adds.
const WINDOWS_COMMAND_LINE_MOST: usize = 30_000;

/// Where a harness's program may be installed on Windows, long: a profile folder of a long
/// name, under `AppData\Local`.
const WINDOWS_PROGRAM_DIR: &str =
    r"C:\Users\a-rather-long-windows-account-name\AppData\Local\Programs\some-harness-installer\bin";

/// The command line Windows is handed for `program` (installed under [`WINDOWS_PROGRAM_DIR`]) and
/// `args`, quoted as the C runtime reads it back, never shorter than Rust's standard library
/// writes it: an argument with a space, a tab or a quote in it, or none at all, in quotes; a quote
/// in it escaped, and each backslash before a quote or the closing quote doubled. Counted in
/// UTF-16 units, as `CreateProcess` counts.
fn windows_command_line_units(program: &str, args: &[String]) -> usize {
    fn quoted(arg: &str) -> String {
        if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
            return arg.to_owned();
        }
        let mut out = String::from('"');
        let mut backslashes = 0usize;
        for ch in arg.chars() {
            match ch {
                '\\' => backslashes += 1,
                '"' => {
                    out.push_str(&"\\".repeat(backslashes * 2 + 1));
                    out.push('"');
                    backslashes = 0;
                }
                other => {
                    out.push_str(&"\\".repeat(backslashes));
                    out.push(other);
                    backslashes = 0;
                }
            }
        }
        out.push_str(&"\\".repeat(backslashes * 2));
        out.push('"');
        out
    }
    let program = format!("{WINDOWS_PROGRAM_DIR}\\{program}.exe");
    std::iter::once(quoted(&program))
        .chain(args.iter().map(|arg| quoted(arg)))
        .collect::<Vec<_>>()
        .join(" ")
        .encode_utf16()
        .count()
}

#[test]
fn the_windows_command_line_is_counted_with_its_program_and_its_quotes() {
    let args = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>();
    let program = WINDOWS_PROGRAM_DIR.len() + "\\x.exe".len();
    assert_eq!(windows_command_line_units("x", &[]), program);
    // Plain words: one space before each.
    assert_eq!(windows_command_line_units("x", &args(&["-a", "bc"])), program + 3 + 3);
    // Quoted where it holds a space, a quote escaped, none at all quoted.
    assert_eq!(windows_command_line_units("x", &args(&["a b"])), program + 1 + 5);
    assert_eq!(windows_command_line_units("x", &args(&["a\"b"])), program + 1 + 6);
    assert_eq!(windows_command_line_units("x", &args(&[""])), program + 1 + 2);
    // A backslash before the closing quote doubled.
    assert_eq!(windows_command_line_units("x", &args(&["a b\\"])), program + 1 + 7);
    // Counted as Windows counts: a character past the basic plane is two units.
    assert_eq!(windows_command_line_units("x", &args(&["\u{1F600}"])), program + 1 + 2);
}

#[test]
fn harness_role_launch_matrix_with_and_without_batch_shim() {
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

    let roles: Vec<_> = MemberRole::ALL.into_iter().filter(|role| !role.is_counsel()).collect();
    let shared_rule = "Distinguish verified facts from assumptions and inferences. Check claims about causes, \
                       behavior, progress and results against available evidence. State what remains uncertain and \
                       correct mistakes explicitly.";
    let mut total_launches = 0usize;
    for harness in &harnesses {
        let id = harness.id();
        let channel = if harness.meta().capabilities.supports_mcp {
            cf_engine::text::Channel::Mcp
        } else {
            cf_engine::text::Channel::Cli
        };
        let counsel = cf_engine::text::role_brief("counsel", MemberRole::Counsel, channel);
        assert_eq!(counsel.matches(shared_rule).count(), 1, "{id}/counsel:\n{counsel}");
        for &role in &roles {
            let name = if role == MemberRole::Chief { "chief".to_owned() } else { format!("{}-m1", role.word()) };
            let brief = cf_engine::text::role_brief(&name, role, channel);

            // 1. Prompt invariants: exact identity, single shared built-in rule once, and no
            //    shared-folder or Git rule.
            assert!(
                brief.starts_with(&format!("You are **@{name}**, ")),
                "{id}/{role:?}: brief must open with handle @{name}:\n{brief}"
            );
            assert_eq!(
                brief.matches(shared_rule).count(),
                1,
                "{id}/{role:?}: brief must include the shared built-in rule once:\n{brief}"
            );
            for gone in ["## Shared folder", "worktree", "switch branches", "When committing", "OPERATING RULE"] {
                assert!(!brief.contains(gone), "{id}/{role:?}: brief holds {gone:?}");
            }
            assert!(!brief.to_ascii_lowercase().contains("git"), "{id}/{role:?}: brief must give no Git instructions");
            if role == MemberRole::Chief {
                assert!(brief.contains("Route by role and the lowest tier"));
                assert!(!brief.contains("spec_export") && !brief.contains("cf4 spec export"));
                assert!(brief.contains("the Chief"), "{id}/chief: brief must name the Chief");
            }

            // 2. Role-appropriate MCP tool catalog invariants.
            let tools = cf4::catalog::tool_names_for(role);
            if role.coordinates() {
                for required in ["task_new", "task_accept", "task_rework", "task_cancel", "board_show"] {
                    assert!(tools.contains(&required), "{role:?} missing coordinator tool {required}");
                }
            } else {
                for required in ["task_finish", "ask", "say", "task_show"] {
                    assert!(tools.contains(&required), "{role:?} missing taking tool {required}");
                }
                for forbidden in ["task_new", "task_accept"] {
                    assert!(!tools.contains(&forbidden), "{role:?} must NOT expose coordinator tool {forbidden}");
                }
            }
            assert!(!tools.contains(&"task_assign"), "{role:?} must not move tasks");
            // 3. Launch invariants for native executable vs Windows `.cmd`/`.bat` batch shim.
            for via_batch_shim in [false, true] {
                let launch_dir = tmp.path().join(format!("{id}-{}-{via_batch_shim}", role.word()));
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
                    board_only_ask: role.asks_on_board_only(),
                    own_settings: OwnSettings::None,
                    global_settings: OwnSettings::None,
                    conversation: Some(Conversation::New { name: "conv-1" }),
                    via_batch_shim,
                    pre_turn: false,
                    role_boot: None,
                };
                let spec = harness.launch(&req);
                total_launches += 1;

                // Dead `CF4_BRIEF` must never be emitted anywhere.
                assert!(
                    !spec.env.iter().any(|(k, _)| k == "CF4_BRIEF"),
                    "{id}/{role:?}: dead CF4_BRIEF env var must not be set"
                );

                // The whole Windows command line, its program and quotes counted, well under
                // `CreateProcess`'s 32,767; under a batch shim, compact for `cmd.exe` too.
                let units = windows_command_line_units(&spec.program, &spec.args);
                assert!(
                    units < WINDOWS_COMMAND_LINE_MOST,
                    "{id}/{role:?}: its Windows command line is {units} units, past {WINDOWS_COMMAND_LINE_MOST}"
                );
                if via_batch_shim {
                    let argv_bytes: usize = spec.args.iter().map(String::len).sum();
                    assert!(
                        argv_bytes < 4_000,
                        "{id}/{role:?} under Windows batch shim must keep argv compact (<4 KB), got {argv_bytes}"
                    );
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
                            let dev_arg = spec.args.iter().find(|a| a.starts_with("developer_instructions=")).unwrap();
                            assert!(dev_arg.contains(&name) || role == MemberRole::Chief);
                        }
                    }
                    "claude" => {
                        // In a file of the launch's own, its path alone on the command line:
                        // a batch shim's `cmd.exe` is handed no long text either.
                        assert!(spec.briefed, "claude must deliver the brief at launch");
                        let at = spec.args.iter().position(|a| a == "--append-system-prompt-file").unwrap();
                        let role_file = launch_dir.join("role.md");
                        assert_eq!(Path::new(&spec.args[at + 1]), role_file);
                        assert!(spec.files.iter().any(|f| f.path == role_file && f.contents == brief));
                        assert!(!spec.args.iter().any(|a| a == "--append-system-prompt" || a.contains(&brief)));
                    }
                    "pi" | "devin" | "muse" | "agy" => {
                        // File/hook/rule based harnesses write the whole brief inside a launch file
                        // (pi and muse as the file itself, agy after its rule's front matter), or
                        // fall back cleanly to first-inbox delivery without bloating argv.
                        if spec.briefed {
                            assert!(
                                spec.files.iter().any(|f| f.contents.contains(&brief)),
                                "{id}/{role:?}: briefed=true harness must place its whole brief in a launch file"
                            );
                        }
                    }
                    other => panic!("unexpected harness id {other}"),
                }
            }
        }
    }
    assert_eq!(total_launches, harnesses.len() * roles.len() * 2);
}

#[test]
fn chief_and_taking_roles_exercise_fifo_after_ask_rework_and_worker_history() {
    let scene = Scene::new_chief(Door::TypedLine, &["cf4 inbox"; 12]);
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
    // Two Architect / Advisors on two tiers, one named `@advisor`: a handle like any other.
    let other_roles = [
        ("fe1", "frontend", "standard"),
        ("arch1", "architect", "standard"),
        ("advisor", "architect", "complex"),
        ("rev1", "reviewer", "standard"),
        ("tst1", "tester", "standard"),
        ("des1", "designer", "complex"),
        ("v1", "video", "standard"),
    ];
    for (handle, role, tier) in &other_roles {
        let step = format!("cf4 inbox && cf4 task finish '{handle} verified'");
        scene.member_tiered(handle, role, tier, &[&step]);
    }
    let retired = scene.cf4_fails(&["team", "add", "adv1", "--role", "advisor", "--harness", "scripted"]);
    assert!(retired.contains("merged into `architect` (Architect / Advisor)"), "{retired}");

    // 2. 1-session-per-slot FIFO: two routed tasks to standard worker -> T-1 active, T-2 Lined!
    let t1 = scene.cf4(&["task", "new", "Build core", "--brief", "Step 1", "--tier", "standard", "--role", "worker"]);
    assert!(t1.contains("T-1"), "{t1}");
    let t2 = scene.cf4(&["task", "new", "Build part 2", "--brief", "Step 2", "--tier", "standard", "--role", "worker"]);
    assert!(t2.contains("T-2"), "{t2}");

    // T-1 asks a question (Waiting); T-2 stays Lined until T-1 is accepted (`A2-01` FIFO).
    scene.wait_task("T-1", TaskState::Waiting);
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Lined), "second task on same slot must wait in FIFO line");

    // Person finds the open question in project messages and answers it -> w1 finishes T-1.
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
    scene.wait_task("T-1", TaskState::Done);

    scene.cf4(&["task", "rework", "T-1", "Add unit tests too."]);
    scene.wait_task("T-1", TaskState::Done);
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Lined), "T-2 stays Lined through rework until T-1 accepted");
    scene.accept("T-1");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Finished));

    // Accepting T-1 frees the slot -> T-2 automatically runs and finishes!
    scene.wait_task("T-2", TaskState::Done);
    scene.accept("T-2");
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Finished));

    // 3. `--after T-2`: continues w1's archived conversation from T-2.
    let t3 = scene.cf4(&["task", "new", "Polish core", "--brief", "Step 3", "--after", "T-2"]);
    assert!(t3.contains("T-3"), "{t3}");
    scene.wait_task("T-3", TaskState::Done);
    scene.accept("T-3");

    // 4. Exercise the remaining specialist slots concurrently (distinct slots run in parallel!).
    let mut role_tasks = Vec::new();
    for (handle, role, tier) in &other_roles {
        let out = scene.cf4(&[
            "task",
            "new",
            &format!("Work for {tier} {role}"),
            "--brief",
            "Report back.",
            "--tier",
            tier,
            "--role",
            role,
        ]);
        assert!(out.contains(handle), "{tier} {role} goes to {handle}: {out}");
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
}
