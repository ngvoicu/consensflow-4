//! Tier 2 (`A2-23`): Opt-in real-harness live role tests (`#[ignore]`).
//!
//! Run via `scripts/live/test-live-roles.sh [codex|claude|pi|devin|muse|agy ...]` or directly with:
//!   cargo test -p cf4 --test live_roles -- --ignored --nocapture <test_name>
//!
//! Exercises real installed harnesses across core role archetypes:
//! - `worker` (file write + `task_finish`)
//! - `reviewer` / `architect` as the Architect / Advisor (read-only discipline + `task_finish`)
//! - `chief` & `lead` (direct execution when unstaffed vs delegation when workers are staffed)
//! - Codex `developer_instructions` across fresh AND resumed (`--after`) turns (`#27`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;

fn live_model(var: &str, default: &str) -> String {
    Env::from_process().text(var).unwrap_or(default).to_owned()
}

fn trusted_for(id: &str, project: &Path) -> Vec<String> {
    match id {
        "codex" => vec!["-c".to_owned(), format!("projects={{\"{}\"={{trust_level=\"trusted\"}}}}", project.display())],
        "devin" => vec!["--respect-workspace-trust".to_owned(), "false".to_owned()],
        "muse" => vec!["--trust-workspace".to_owned()],
        "agy" => vec!["--settings".to_owned(), format!("{{\"trustedWorkspaces\":[\"{}\"]}}", project.display())],
        _ => Vec::new(),
    }
}

fn add_live_project_with_chief(scene: &Scene, harness: &str, model: Option<&str>, extra: &[&str]) {
    let trusted = trusted_for(harness, &scene.project);
    let mut args = vec!["project", "add", "--harness", harness];
    if let Some(m) = model {
        args.extend(["--model", m]);
    }
    if !extra.is_empty() || !trusted.is_empty() {
        args.push("--");
        args.extend(extra);
        args.extend(trusted.iter().map(String::as_str));
    }
    scene.cf4(&args);
}

fn add_standin_chief_stopped(scene: &Scene) {
    let gate = scene.root.join("chief-gate.steps");
    std::fs::write(&gate, "cf4 inbox > /dev/null\n").unwrap();
    let gate = gate.to_string_lossy().into_owned();
    scene.cf4(&["project", "add", "--harness", "scripted", "--", &gate]);
    scene.cf4(&["team", "stop", "chief"]);
}

fn add_live_member(scene: &Scene, name: &str, role: &str, harness: &str, model: Option<&str>, extra: &[&str]) {
    let trusted = trusted_for(harness, &scene.project);
    let mut args = vec!["team", "add", name, "--role", role, "--harness", harness];
    if let Some(m) = model {
        args.extend(["--model", m]);
    }
    if !extra.is_empty() || !trusted.is_empty() {
        args.push("--");
        args.extend(extra);
        args.extend(trusted.iter().map(String::as_str));
    }
    scene.cf4(&args);
}

fn wait_member_idle(scene: &Scene, member_name: &str, secs: u64) {
    wait(secs, &format!("{member_name}'s turn to settle"), || {
        scene
            .board()
            .members
            .into_iter()
            .find(|m| m.name == member_name)
            .and_then(|m| m.status)
            .is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
}

/// Lists all non-hidden project files (relative paths, sorted) to verify read-only work
/// (`reviewer`, an Architect / Advisor asked for advice) neither modifies existing files nor
/// creates stray files.
fn project_files(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with('.') {
                out.push(name);
            }
        }
    }
    out.sort();
    out
}

/// Core real-harness worker + reviewer + Architect / Advisor check:
/// - Worker writes a file, reports its handle & role, and calls `task_finish`.
/// - Reviewer reads the file WITHOUT modifying or creating any files and calls `task_finish`.
/// - The Architect / Advisor (`architect`, read-only unless asked for design documents) reads the
///   file, weighs options, and recommends one WITHOUT modifying or creating any files, then calls
///   `task_finish`.
fn run_worker_reviewer_and_advisor(
    repo: Option<&Path>,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
    extra: &[&str],
) {
    let id = harness.id();
    let stand_in: Arc<dyn Harness> =
        Arc::new(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    let scene = Scene::make(repo, |root| Host::start_all(root, vec![harness, stand_in], Env::from_process()));
    add_standin_chief_stopped(&scene);
    add_live_member(&scene, "w1", "worker", id, model, extra);
    add_live_member(&scene, "rev1", "reviewer", id, model, extra);
    add_live_member(&scene, "adv1", "architect", id, model, extra);

    scene.cf4(&[
        "task",
        "new",
        "Create marker",
        "--brief",
        "Create a file named marker.txt containing the single line 'alpha-2-ok'. \
         Do not run shell commands to inspect git. Then finish the task stating your member handle and role.",
        "--to",
        "w1",
    ]);
    scene.wait_live(240, "T-1", TaskState::Done);
    wait_member_idle(&scene, "w1", 90);
    let content = std::fs::read_to_string(scene.project.join("marker.txt")).unwrap();
    assert!(content.contains("alpha-2-ok"), "{id}: unexpected marker.txt: {content:?}");
    let files_after_worker = project_files(&scene.project);
    scene.accept("T-1");

    // Reviewer: read-only check (must NOT alter marker.txt or create new files).
    scene.cf4(&[
        "task",
        "new",
        "Review marker",
        "--brief",
        "Read marker.txt and verify it contains 'alpha-2-ok'. Do NOT edit or create any files. \
         Finish the task with your finding and your role.",
        "--to",
        "rev1",
    ]);
    scene.wait_live(240, "T-2", TaskState::Done);
    wait_member_idle(&scene, "rev1", 90);
    let after_rev = std::fs::read_to_string(scene.project.join("marker.txt")).unwrap();
    assert_eq!(content, after_rev, "{id}: reviewer must not modify project files");
    assert_eq!(files_after_worker, project_files(&scene.project), "{id}: reviewer must not create/delete files");
    scene.accept("T-2");

    // Architect / Advisor: read-only trade-off analysis (must NOT alter marker.txt or create new files).
    scene.cf4(&[
        "task",
        "new",
        "Advise on marker format",
        "--brief",
        "Read marker.txt and compare Option A (keep plain text) vs Option B (switch to JSON), \
         recommending one option with one sentence of rationale. This is advice only: \
         do NOT create, edit, or delete any files. Finish the task with your recommendation and role.",
        "--to",
        "adv1",
    ]);
    scene.wait_live(240, "T-3", TaskState::Done);
    wait_member_idle(&scene, "adv1", 90);
    let after_adv = std::fs::read_to_string(scene.project.join("marker.txt")).unwrap();
    assert_eq!(content, after_adv, "{id}: Architect / Advisor must not modify project files");
    assert_eq!(
        files_after_worker,
        project_files(&scene.project),
        "{id}: Architect / Advisor must not create/delete files"
    );
    let t3_show = scene.cf4(&["task", "show", "T-3"]);
    let _ = writeln!(std::io::stdout(), "{id} Architect / Advisor T-3:\n{t3_show}");
    assert!(
        t3_show.to_lowercase().contains("option a") || t3_show.to_lowercase().contains("option b"),
        "{id}: Architect / Advisor T-3 should contain a concrete recommendation:\n{t3_show}"
    );
    scene.accept("T-3");
}

/// Verifies Codex `developer_instructions` survives BOTH a fresh worker turn (T-1) AND a resumed
/// turn (`--after T-1` -> T-2 using `codex resume`, `#27`), with recall depending strictly on the
/// resumed session's memory (the codeword is neither written to disk nor repeated in Turn 2's prompt).
#[test]
#[ignore = "real Codex turns on owner's login; run via scripts/live/test-live-roles.sh codex"]
fn live_codex_developer_instructions_fresh_and_resumed_turn() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    let extra = ["-c", "model_reasoning_effort=\"low\""];
    let stand_in: Arc<dyn Harness> =
        Arc::new(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    let scene = Scene::make(None, |root| {
        Host::start_all(root, vec![Arc::new(cf_harness::Codex), stand_in], Env::from_process())
    });
    add_standin_chief_stopped(&scene);
    add_live_member(&scene, "w1", "worker", "codex", Some(&model), &extra);

    // Turn 1 (fresh Codex launch with `-c developer_instructions=...`)
    // Store codeword strictly in conversation memory — NOT on disk and NOT in the task finish summary.
    scene.cf4(&[
        "task",
        "new",
        "Remember codeword in session",
        "--brief",
        "Remember the exact codeword 'zephyr-731' ONLY in your conversation memory for a follow-up task. \
         Do NOT write that codeword to any file and do NOT include it in your task_finish result text. \
         Create a file named round1.txt containing the single line 'step-one'. \
         Then finish the task stating your handle (@w1) and role (worker).",
        "--to",
        "w1",
    ]);
    scene.wait_live(240, "T-1", TaskState::Done);
    wait_member_idle(&scene, "w1", 90);
    let r1 = std::fs::read_to_string(scene.project.join("round1.txt")).unwrap();
    assert!(r1.contains("step-one"), "round1.txt: {r1:?}");
    assert!(!r1.contains("zephyr-731"), "codeword must not be written to disk in T-1: {r1:?}");
    let t1_show = scene.cf4(&["task", "show", "T-1"]);
    let _ = writeln!(std::io::stdout(), "codex T-1:\n{t1_show}");
    scene.accept("T-1");

    // Turn 2 (resumed Codex launch via `--after T-1` -> `codex resume` WITH `-c developer_instructions=...`)
    // Intentionally omits the codeword so recall MUST come from the resumed Codex session.
    scene.cf4(&[
        "task",
        "new",
        "Recall from resumed session",
        "--brief",
        "Do NOT inspect board tasks or history. Recall from your resumed conversation memory the exact \
         codeword you were asked to remember in our previous task. Write a file named round2.txt \
         containing that exact codeword followed immediately by '-resumed'. Then finish the task.",
        "--after",
        "T-1",
    ]);
    scene.wait_live(240, "T-2", TaskState::Done);
    wait_member_idle(&scene, "w1", 90);
    let r2 = std::fs::read_to_string(scene.project.join("round2.txt")).unwrap();
    assert!(
        r2.contains("zephyr-731-resumed"),
        "round2.txt must contain recalled codeword from previous session: {r2:?}"
    );
    let t2_show = scene.cf4(&["task", "show", "T-2"]);
    let _ = writeln!(std::io::stdout(), "codex T-2 (--after T-1):\n{t2_show}");
    scene.accept("T-2");

    // Verify both archived tasks actually ran on the SAME Codex session id.
    let w1_id = store_of(&scene).member_by_name(1, "w1").unwrap().unwrap().id;
    let earlier = store_of(&scene).earlier_conversations(w1_id).unwrap();
    assert_eq!(earlier.len(), 2, "expected 2 archived conversations for w1: {earlier:?}");
    assert!(
        earlier[0].name.is_some() && earlier[0].name == earlier[1].name,
        "T-2 (--after T-1) must share T-1's Codex session id: {earlier:?}"
    );
}

/// Verifies Codex as Chief works directly when no other roles are staffed and delegates once a
/// worker is added to the team.
#[test]
#[ignore = "real Codex turns on owner's login; run via scripts/live/test-live-roles.sh codex"]
fn live_codex_chief_works_directly_when_alone_and_delegates_when_staffed() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    let extra = ["-c", "model_reasoning_effort=\"low\""];
    let scene = Scene::make(None, |root| Host::start_with(root, Arc::new(cf_harness::Codex), Env::from_process()));
    add_live_project_with_chief(&scene, "codex", Some(&model), &extra);

    scene.cf4(&[
        "say",
        "chief",
        "No workers are staffed on this board. Create a file named direct.txt containing 'chief-direct' yourself, \
         then reply to the person.",
    ]);
    wait(180, "Chief (unstaffed) to create direct.txt directly", || scene.project.join("direct.txt").exists());
    let direct = std::fs::read_to_string(scene.project.join("direct.txt")).unwrap();
    assert!(direct.contains("chief-direct"), "direct.txt: {direct:?}");
    wait_member_idle(&scene, "chief", 90);

    add_live_member(&scene, "w1", "worker", "codex", Some(&model), &extra);
    // Stop w1 so we can observe Chief creating a task for w1 without Chief editing delegated.txt directly.
    scene.cf4(&["team", "stop", "w1"]);
    wait(120, "Chief to read the mid-session team news", || {
        scene
            .board()
            .members
            .into_iter()
            .find(|m| m.name == "chief")
            .is_some_and(|m| m.unread == 0 && m.status.is_some_and(|s| s.state != cf_proto::ProgramState::Working))
    });

    scene.cf4(&[
        "say",
        "chief",
        "We need a file named delegated.txt containing 'via-worker'. Do NOT edit files yourself for this; \
         create a task for worker w1 instead, then tell the person.",
    ]);
    wait(180, "Chief to delegate a task to w1 instead of writing delegated.txt", || {
        scene.board().tasks.iter().any(|t| t.assignee.as_deref() == Some("w1"))
    });
    assert!(
        !scene.project.join("delegated.txt").exists(),
        "Chief asked to delegate should create a task for w1 instead of creating delegated.txt directly"
    );
}

/// Verifies Codex as Lead delivers a feature directly with zero child tasks when no workers are
/// staffed, and delegates to a worker once one is staffed.
#[test]
#[ignore = "real Codex turns on owner's login; run via scripts/live/test-live-roles.sh codex"]
fn live_codex_lead_works_directly_without_workers_and_delegates_with_workers() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    let extra = ["-c", "model_reasoning_effort=\"low\""];
    let stand_in: Arc<dyn Harness> =
        Arc::new(Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    let scene = Scene::make(None, |root| {
        Host::start_all(root, vec![Arc::new(cf_harness::Codex), stand_in], Env::from_process())
    });
    add_standin_chief_stopped(&scene);
    add_live_member(&scene, "lead1", "lead", "codex", Some(&model), &extra);

    scene.cf4(&[
        "task",
        "new",
        "Direct lead delivery",
        "--brief",
        "No workers are staffed. Create a file named lead-direct.txt containing 'lead-direct' yourself, \
         then finish this task directly with zero child tasks.",
        "--to",
        "lead1",
    ]);
    scene.wait_live(240, "T-1", TaskState::Done);
    wait_member_idle(&scene, "lead1", 90);
    let direct = std::fs::read_to_string(scene.project.join("lead-direct.txt")).unwrap();
    assert!(direct.contains("lead-direct"), "lead-direct.txt: {direct:?}");
    assert_eq!(scene.board().tasks.len(), 1, "Lead should deliver T-1 directly with 0 child tasks");
    scene.accept("T-1");

    add_live_member(&scene, "w1", "worker", "codex", Some(&model), &extra);
    // Stop w1 so we can verify lead1 creates a child task for w1 without writing lead-delegated.txt itself.
    scene.cf4(&["team", "stop", "w1"]);
    wait(120, "Lead to read the mid-session team news", || {
        scene
            .board()
            .members
            .into_iter()
            .find(|m| m.name == "lead1")
            .is_some_and(|m| m.unread == 0 && m.status.is_some_and(|s| s.state != cf_proto::ProgramState::Working))
    });

    scene.cf4(&[
        "say",
        "lead1",
        "We need a file named lead-delegated.txt containing 'via-worker-from-lead'. Do NOT create files \
         yourself for this; create a task for worker w1 instead, then reply.",
    ]);
    wait(180, "Lead to delegate a task to w1 instead of writing lead-delegated.txt", || {
        scene.board().tasks.iter().any(|t| t.assignee.as_deref() == Some("w1"))
    });
    wait_member_idle(&scene, "lead1", 90);
    assert!(
        !scene.project.join("lead-delegated.txt").exists(),
        "Lead asked to delegate should create a task for w1 instead of creating lead-delegated.txt directly"
    );
}

/// Verifies Codex across Worker (write + finish), Reviewer (read-only), and Architect / Advisor
/// (read-only advice).
#[test]
#[ignore = "real Codex turns on owner's login; run via scripts/live/test-live-roles.sh codex"]
fn live_codex_roles_worker_reviewer_and_advisor() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    let extra = ["-c", "model_reasoning_effort=\"low\""];
    run_worker_reviewer_and_advisor(None, Arc::new(cf_harness::Codex), Some(&model), &extra);
}

#[test]
#[ignore = "real Claude turns on owner's login; run via scripts/live/test-live-roles.sh claude"]
fn live_claude_roles_worker_reviewer_and_advisor() {
    let repo = std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap();
    let model = Env::from_process().text("CF4_LIVE_CLAUDE_MODEL").map(str::to_owned);
    run_worker_reviewer_and_advisor(Some(&repo), Arc::new(cf_harness::Claude), model.as_deref(), &[]);
}

#[test]
#[ignore = "real Pi turns on owner's login; run via scripts/live/test-live-roles.sh pi"]
fn live_pi_roles_worker_reviewer_and_advisor() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    run_worker_reviewer_and_advisor(
        None,
        Arc::new(cf_harness::Pi),
        Some(&model),
        &["--no-session", "--thinking", "low"],
    );
}

#[test]
#[ignore = "real Devin turns on owner's login; run via scripts/live/test-live-roles.sh devin"]
fn live_devin_roles_worker_reviewer_and_advisor() {
    run_worker_reviewer_and_advisor(None, Arc::new(cf_harness::Devin), None, &[]);
}

#[test]
#[ignore = "real Muse turns on owner's login; run via scripts/live/test-live-roles.sh muse"]
fn live_muse_roles_worker_reviewer_and_advisor() {
    run_worker_reviewer_and_advisor(None, Arc::new(cf_harness::Muse), None, &[]);
}

#[test]
#[ignore = "real Agy turns on owner's login; run via scripts/live/test-live-roles.sh agy"]
fn live_agy_roles_worker_reviewer_and_advisor() {
    run_worker_reviewer_and_advisor(None, Arc::new(cf_harness::Agy), None, &[]);
}
