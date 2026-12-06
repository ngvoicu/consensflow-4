//! Tier 2 (`A2-23`): Opt-in real-harness live role tests (`#[ignore]`).
//!
//! Run via `scripts/test-live-roles.sh [codex|claude|pi|devin|muse|agy ...]` or directly with:
//!   cargo test -p cf4 --test live_roles -- --ignored --nocapture <test_name>
//!
//! Exercises real installed harnesses across core role archetypes:
//! - `worker` (file write + `task_finish`)
//! - `reviewer` / `advisor` (read-only discipline + `task_finish`)
//! - `chief` & `lead` (`own_hands=off` delegation vs `own_hands=on` direct work + live toggle)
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

fn add_live_member(
    scene: &Scene,
    name: &str,
    role: &str,
    harness: &str,
    model: Option<&str>,
    own_hands: bool,
    extra: &[&str],
) {
    let trusted = trusted_for(harness, &scene.project);
    let mut args = vec!["team", "add", name, "--role", role, "--harness", harness];
    if let Some(m) = model {
        args.extend(["--model", m]);
    }
    if own_hands {
        args.push("--own-hands");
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

/// Core real-harness worker + reviewer check:
/// - Worker writes a file, reports its handle & role, and calls `task_finish`.
/// - Reviewer reads the file WITHOUT modifying it and calls `task_finish`.
fn run_worker_and_reviewer(repo: Option<&Path>, harness: Arc<dyn Harness>, model: Option<&str>, extra: &[&str]) {
    let id = harness.id();
    let scene = Scene::make(repo, |root| Host::start_with(root, harness, Env::from_process()));
    add_live_member(&scene, "w1", "worker", id, model, false, extra);
    add_live_member(&scene, "rev1", "reviewer", id, model, false, extra);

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
    let after = std::fs::read_to_string(scene.project.join("marker.txt")).unwrap();
    assert_eq!(content, after, "{id}: reviewer must not modify project files");
    scene.accept("T-2");
}

/// Verifies Codex `developer_instructions` survives BOTH a fresh worker turn (T-1) AND a resumed
/// turn (`--after T-1` -> T-2 using `codex resume`, `#27`).
#[test]
#[ignore = "real Codex turns on owner's login; run via scripts/test-live-roles.sh codex"]
fn live_codex_developer_instructions_fresh_and_resumed_turn() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    let extra = ["-c", "model_reasoning_effort=\"low\""];
    let scene = Scene::make(None, |root| Host::start_with(root, Arc::new(cf_harness::Codex), Env::from_process()));
    add_live_member(&scene, "w1", "worker", "codex", Some(&model), false, &extra);

    // Turn 1 (fresh Codex launch with `-c developer_instructions=...`)
    scene.cf4(&[
        "task",
        "new",
        "Remember secret word",
        "--brief",
        "Create a file named round1.txt containing 'cobalt-42'. Remember the exact word 'cobalt-42' \
         for a follow-up task. Then finish the task stating your handle (@w1) and role (worker).",
        "--to",
        "w1",
    ]);
    scene.wait_live(240, "T-1", TaskState::Done);
    wait_member_idle(&scene, "w1", 90);
    let r1 = std::fs::read_to_string(scene.project.join("round1.txt")).unwrap();
    assert!(r1.contains("cobalt-42"), "round1.txt: {r1:?}");
    let t1_show = scene.cf4(&["task", "show", "T-1"]);
    let _ = writeln!(std::io::stdout(), "codex T-1:\n{t1_show}");
    scene.accept("T-1");

    // Turn 2 (resumed Codex launch via `--after T-1` -> `codex resume` WITH `-c developer_instructions=...`)
    scene.cf4(&[
        "task",
        "new",
        "Continue in same session",
        "--brief",
        "Write round2.txt containing the secret word from our previous task plus '-resumed' \
         (so 'cobalt-42-resumed'). Then finish the task.",
        "--after",
        "T-1",
    ]);
    scene.wait_live(240, "T-2", TaskState::Done);
    wait_member_idle(&scene, "w1", 90);
    let r2 = std::fs::read_to_string(scene.project.join("round2.txt")).unwrap();
    assert!(r2.contains("cobalt-42-resumed"), "round2.txt: {r2:?}");
    let t2_show = scene.cf4(&["task", "show", "T-2"]);
    let _ = writeln!(std::io::stdout(), "codex T-2 (--after T-1):\n{t2_show}");
    scene.accept("T-2");
}

/// Verifies Codex as Chief obeys `own_hands=off` (delegates task creation to worker without editing
/// files itself) vs `own_hands=on` (can create files directly).
#[test]
#[ignore = "real Codex turns on owner's login; run via scripts/test-live-roles.sh codex"]
fn live_codex_chief_own_hands_off_delegates_vs_on_works_directly() {
    let model = live_model("CF4_LIVE_CODEX_MODEL", "gpt-5.6-luna");
    let extra = ["-c", "model_reasoning_effort=\"low\""];
    let scene = Scene::make(None, |root| Host::start_with(root, Arc::new(cf_harness::Codex), Env::from_process()));
    add_live_member(&scene, "chief", "chief", "codex", Some(&model), false, &extra);
    add_live_member(&scene, "w1", "worker", "codex", Some(&model), false, &extra);
    // Stop w1 so we can observe Chief creating a task for w1 without Chief editing delegated.txt directly!
    scene.cf4(&["team", "stop", "w1"]);

    scene.cf4(&[
        "say",
        "chief",
        "We need a file named delegated.txt containing 'via-worker'. Follow your own-hands setting strictly: \
         do NOT edit files yourself while own hands is off; create a task for worker w1 instead, then tell the person.",
    ]);
    wait(180, "Chief (own_hands=off) to delegate a task instead of writing delegated.txt", || {
        !scene.board().tasks.is_empty()
    });
    assert!(
        !scene.project.join("delegated.txt").exists(),
        "Chief with own_hands=off must delegate instead of creating delegated.txt directly"
    );

    // Toggle own_hands ON live and wait for Chief to read the authoritative board notice BEFORE
    // asking it to create direct.txt itself.
    scene.cf4(&["team", "hands", "chief", "on"]);
    wait(120, "Chief to read the own_hands=on board notice", || {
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
        "Now that own hands is ON, create a file named direct.txt containing 'chief-hands-on' yourself, \
         then reply to the person.",
    ]);
    wait(180, "Chief (own_hands=on) to create direct.txt directly", || scene.project.join("direct.txt").exists());
    let direct = std::fs::read_to_string(scene.project.join("direct.txt")).unwrap();
    assert!(direct.contains("chief-hands-on"), "direct.txt: {direct:?}");
}

#[test]
#[ignore = "real Claude turns on owner's login; run via scripts/test-live-roles.sh claude"]
fn live_claude_roles_worker_and_reviewer() {
    let repo = std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap();
    let model = Env::from_process().text("CF4_LIVE_CLAUDE_MODEL").map(str::to_owned);
    run_worker_and_reviewer(Some(&repo), Arc::new(cf_harness::Claude), model.as_deref(), &[]);
}

#[test]
#[ignore = "real Pi turns on owner's login; run via scripts/test-live-roles.sh pi"]
fn live_pi_roles_worker_and_reviewer() {
    let model = live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna");
    run_worker_and_reviewer(None, Arc::new(cf_harness::Pi), Some(&model), &["--no-session", "--thinking", "low"]);
}

#[test]
#[ignore = "real Devin turns on owner's login; run via scripts/test-live-roles.sh devin"]
fn live_devin_roles_worker_and_reviewer() {
    run_worker_and_reviewer(None, Arc::new(cf_harness::Devin), None, &[]);
}

#[test]
#[ignore = "real Muse turns on owner's login; run via scripts/test-live-roles.sh muse"]
fn live_muse_roles_worker_and_reviewer() {
    run_worker_and_reviewer(None, Arc::new(cf_harness::Muse), None, &[]);
}

#[test]
#[ignore = "real Agy turns on owner's login; run via scripts/test-live-roles.sh agy"]
fn live_agy_roles_worker_and_reviewer() {
    run_worker_and_reviewer(None, Arc::new(cf_harness::Agy), None, &[]);
}
