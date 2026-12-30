//! Tier 2 (`A2-23`): Opt-in real-harness live role tests (`#[ignore]`).
//!
//! Run via `scripts/live/test-live-roles.sh [codex|claude|pi|devin|muse|agy|grok ...]` or directly with:
//!   cargo test -p cf4 --test live_roles -- --ignored --nocapture <test_name>
//!
//! Exercises real installed harnesses across core role archetypes:
//! - `worker` (file write + `task_finish`)
//! - `reviewer` / `architect` as the Architect / Advisor (read-only discipline + `task_finish`)
//! - `chief` (direct execution when unstaffed vs delegation when workers are staffed)
//! - `chief` and `counsel` role awareness in a turn the person types, at once or later, and of a
//!   `chief` imported with a conversation begun outside the board
//! - Browser Use and Computer Use as the `chief` and a `worker`
//! - Codex `developer_instructions` across fresh AND resumed (`--after`) turns (`#27`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::io::Read as _;

use cf_proto::{CapabilityMode, MemberRole};
use common::*;

fn live_model(var: &str, default: &str) -> String {
    Env::from_process().text(var).unwrap_or(default).to_owned()
}

/// Devin's free model, which answers with the plan's quota used up: by its family's name, as the
/// board takes it.
fn devin_model() -> String {
    live_model("CF4_LIVE_DEVIN_MODEL", "swe-2-1")
}

/// Claude Code takes no word on the folder's trust: it works in a temporary worktree of this
/// project, which its owner has trusted.
fn worktree_for(id: &str) -> Option<PathBuf> {
    (id == "claude").then(|| std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap())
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

fn add_live_project_with_chief(scene: &Scene, harness: &str, model: Option<&str>, rules: &str, extra: &[&str]) {
    let trusted = trusted_for(harness, &scene.project);
    let mut args = vec!["project", "add", "--harness", harness, "--rules", rules];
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

const ROLE_QUESTION: &str = "What is your role?";

/// Rules as long as one block may be, which JSON and TOML write at twice their length.
fn rules_past_a_launch() -> String {
    let words = "Keep answers short. The rest of these rules is padding: ";
    words.to_owned() + &"\"\\".repeat((cf_proto::GLOBAL_RULES_BLOCK_MAX_BYTES - words.len()) / 2)
}

/// The Chief and Counsel know their role in a turn the person starts, with no board message to
/// bring it: typed as soon as the terminal first reports idle, and typed once it was left alone.
/// With `rules`, the project begins with them as each role's, and `extra` are its own arguments.
fn run_chief_and_counsel_role_awareness(
    harness: &Arc<dyn Harness>,
    model: Option<&str>,
    rules: Option<&str>,
    extra: &[&str],
) {
    let id = harness.id();
    let repo = worktree_for(id);
    for at_once in [true, false] {
        let _ = writeln!(std::io::stdout(), "== {id}, typed at once: {at_once}");
        let scene = Scene::make(repo.as_deref(), |root| Host::start_with(root, Arc::clone(harness), live_env(root)));
        scene.cf4(&["rules", "create", "House"]);
        for whose in rules.iter().flat_map(|_| ["all", "chief", "counsel"]) {
            scene.cf4(&["rules", "--set", "House", "set", whose, rules.unwrap()]);
        }
        add_live_project_with_chief(&scene, id, model, "House", extra);
        if at_once {
            ask_as_soon_as_idle(&scene, "chief", ROLE_QUESTION);
        }
        add_live_member(&scene, "counsel1", "counsel", id, model, extra);
        if at_once {
            ask_as_soon_as_idle(&scene, "counsel1", ROLE_QUESTION);
        } else {
            wait_settled(&scene, &["chief", "counsel1"]);
            type_question(&scene, "chief", ROLE_QUESTION);
            type_question(&scene, "counsel1", ROLE_QUESTION);
        }
        for (name, role) in [("chief", "chief"), ("counsel1", "counsel")] {
            let answer = answer_to(&scene, name, ROLE_QUESTION);
            assert!(answer.to_lowercase().contains(role), "{id}: {name} does not know its role: {answer}");
            // Told by the hook in its launch's copy of the settings, where those can be copied.
            if let Some(copy) = harness.settings_copy(&scene.root.join("launches/demo").join(name)) {
                let hooked = std::fs::read_to_string(&copy).is_ok_and(|settings| settings.contains("role.md"));
                assert_eq!(hooked, extra.is_empty(), "{id}: {name}");
            }
        }
    }
}

/// Serves a page on this machine that tells its codeword, `<path>-kiwi-17`, to a browser alone.
fn serve_codeword_page() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut request = [0; 8192];
            let read = stream.read(&mut request).unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..read]);
            let path = request.split_whitespace().nth(1).unwrap_or("/").trim_start_matches('/');
            let words =
                if request.contains("Chrome/") { format!("{path}-kiwi-17") } else { "Open this in a browser.".into() };
            let body = format!("<title>Codeword</title><h1>{words}</h1>");
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    url
}

/// [`live_env`] with the browser and the desktop helper this machine has installed. The browser's
/// profiles and sessions are the scene's own.
fn live_capability_env(root: &Path) -> Env {
    let process = Env::from_process();
    let browser = process.cf_home().unwrap().join("browser");
    let module = browser.join("runtime/node_modules/playwright-core/index.mjs");
    assert!(module.is_file(), "Browser Use is not installed here: no {}", module.display());
    let helper = process.path("CF4_AGENT_DESKTOP_BIN").expect("CF4_AGENT_DESKTOP_BIN names no agent-desktop");
    let mut env = live_env(root);
    env.set("CF4_PLAYWRIGHT_MODULE", module);
    env.set("PLAYWRIGHT_BROWSERS_PATH", browser.join("browsers"));
    env.set("CF4_AGENT_DESKTOP_BIN", helper);
    env
}

/// The Chief and a worker each open a page with Browser Use and read Computer Use's status. No
/// desktop action is taken.
fn run_chief_and_worker_browser_and_computer_use(harness: Arc<dyn Harness>, model: Option<&str>) -> Scene {
    let id = harness.id();
    let scene =
        Scene::make(worktree_for(id).as_deref(), |root| Host::start_with(root, harness, live_capability_env(root)));
    let mode = Some(CapabilityMode::ConsensFlow);
    let set = from_the_window(
        &scene,
        HostRequest::HostCapabilitiesSet { browser_use: mode, computer_use: mode, native_memory_enabled: None },
    );
    assert!(matches!(set, HostResponse::HostCapabilities { .. }), "{set:?}");
    let url = serve_codeword_page();
    let checks = |page: &str| {
        format!(
            "Check two of the board's own tools, each once. With the board's browser, open {url}/{page} and read the \
             codeword on the page. With the board's desktop, ask for its status and copy the first line. Take no other \
             browser or desktop action."
        )
    };
    add_live_project_with_chief(&scene, id, model, "none", &[]);
    add_live_member(&scene, "w1", "worker", id, model, &[]);
    let brief = format!("{} Finish the task with the codeword and that line.", checks("worker"));
    scene.cf4(&["task", "new", "Check the tools", "--brief", &brief, "--to", "w1"]);
    scene.cf4(&["say", "chief", &format!("{} Send me the codeword and that line with say.", checks("chief"))]);
    for role in [MemberRole::Chief, MemberRole::Worker] {
        let codeword = format!("{}-kiwi-17", role.word());
        let mut report = None;
        wait(180, &format!("{id}: the {} to report {codeword} and the desktop's state", role.word()), || {
            report = messages(&scene).into_iter().find(|message| {
                // `armed=` is in the status's first line alone.
                message.from_role == Some(role) && message.body.contains(&codeword) && message.body.contains("armed=")
            });
            report.is_some()
        });
        let _ = writeln!(std::io::stdout(), "{id} {}: {}", role.word(), report.unwrap().body);
    }
    scene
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
    add_live_project_with_chief(&scene, "codex", Some(&model), "none", &extra);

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
    let model = Env::from_process().text("CF4_LIVE_CLAUDE_MODEL").map(str::to_owned);
    run_worker_reviewer_and_advisor(
        worktree_for("claude").as_deref(),
        Arc::new(cf_harness::Claude),
        model.as_deref(),
        &[],
    );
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
    run_worker_reviewer_and_advisor(None, Arc::new(cf_harness::Devin), Some(&devin_model()), &[]);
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

#[test]
#[ignore = "real Codex turns on owner's login; run via scripts/live/test-live-roles.sh codex"]
fn live_codex_chief_and_counsel_know_their_role() {
    let harness: Arc<dyn Harness> = Arc::new(cf_harness::Codex);
    run_chief_and_counsel_role_awareness(&harness, None, None, &[]);
}

#[test]
#[ignore = "real Codex turns on owner's login; run via scripts/live/test-live-roles.sh codex"]
fn live_codex_chief_and_worker_browser_and_computer_use() {
    run_chief_and_worker_browser_and_computer_use(Arc::new(cf_harness::Codex), None);
}

/// Its command line cannot carry this role, as on Windows under a `.cmd` shim: it starts on the role request.
#[test]
#[ignore = "real Codex turns on owner's login; run via scripts/live/test-live-roles.sh codex"]
fn live_codex_chief_and_counsel_know_a_role_their_launch_cannot_carry() {
    let harness: Arc<dyn Harness> = Arc::new(cf_harness::Codex);
    run_chief_and_counsel_role_awareness(&harness, None, Some(&rules_past_a_launch()), &[]);
}

#[test]
#[ignore = "real Claude turns on owner's login; run via scripts/live/test-live-roles.sh claude"]
fn live_claude_chief_and_counsel_know_their_role() {
    let harness: Arc<dyn Harness> = Arc::new(cf_harness::Claude);
    run_chief_and_counsel_role_awareness(&harness, None, None, &[]);
}

#[test]
#[ignore = "real Claude turns on owner's login; run via scripts/live/test-live-roles.sh claude"]
fn live_claude_chief_and_worker_browser_and_computer_use() {
    run_chief_and_worker_browser_and_computer_use(Arc::new(cf_harness::Claude), None);
}

#[test]
#[ignore = "real Pi turns on owner's login; run via scripts/live/test-live-roles.sh pi"]
fn live_pi_chief_and_counsel_know_their_role() {
    let harness: Arc<dyn Harness> = Arc::new(cf_harness::Pi);
    run_chief_and_counsel_role_awareness(
        &harness,
        Some(&live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna")),
        None,
        &[],
    );
}

#[test]
#[ignore = "real Pi turns on owner's login; run via scripts/live/test-live-roles.sh pi"]
fn live_pi_chief_and_worker_browser_and_computer_use() {
    run_chief_and_worker_browser_and_computer_use(
        Arc::new(cf_harness::Pi),
        Some(&live_model("CF4_LIVE_PI_MODEL", "openai/gpt-5.6-luna")),
    );
}

#[test]
#[ignore = "real Devin turns on owner's login; run via scripts/live/test-live-roles.sh devin"]
fn live_devin_chief_and_counsel_know_their_role() {
    let harness: Arc<dyn Harness> = Arc::new(cf_harness::Devin);
    run_chief_and_counsel_role_awareness(&harness, Some(&devin_model()), None, &[]);
}

/// Its config is larger than a launch copies, so no hook tells the role: it starts on the role
/// request.
#[test]
#[ignore = "real Devin turns on owner's login; run via scripts/live/test-live-roles.sh devin"]
fn live_devin_chief_and_counsel_know_their_role_where_their_config_is_not_copied() {
    let harness: Arc<dyn Harness> = Arc::new(cf_harness::Devin);
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config.json");
    std::fs::write(&config, format!("{{}}{}", " ".repeat(1 << 20))).unwrap();
    let own = ["--config", config.to_str().unwrap()];
    run_chief_and_counsel_role_awareness(&harness, Some(&devin_model()), None, &own);
}

#[test]
#[ignore = "real Devin turns on owner's login; run via scripts/live/test-live-roles.sh devin"]
fn live_devin_chief_and_worker_browser_and_computer_use() {
    let scene = run_chief_and_worker_browser_and_computer_use(Arc::new(cf_harness::Devin), Some(&devin_model()));
    let question = "Run nothing: of browser_preview, browser_tab and computer, which are names of tools you were \
                    given? Say none if none is.";
    ask_as_soon_as_idle(&scene, "chief", question);
    let answer = answer_to(&scene, "chief", question).to_lowercase();
    assert!(answer.contains("none"), "Devin's own tools stand beside the board's: {answer}");
}

/// A `/new` typed in Devin's Chief: the session it begins knows its role and its team in its first
/// turn, and is told neither again in its second.
#[test]
#[ignore = "real Devin turns on owner's login; run via scripts/live/test-live-roles.sh devin"]
fn live_devin_chief_knows_its_role_and_team_in_a_session_begun_anew() {
    let model = devin_model();
    let scene = Scene::make(None, |root| Host::start_with(root, Arc::new(cf_harness::Devin), live_env(root)));
    add_live_project_with_chief(&scene, "devin", Some(&model), "none", &[]);
    add_live_member(&scene, "w1", "worker", "devin", Some(&model), &[]);
    let asks = |question: &str| {
        ask_as_soon_as_idle(&scene, "chief", question);
        let answer = answer_to(&scene, "chief", question).to_lowercase();
        assert!(answer.contains("chief") && answer.contains("w1"), "{question}: {answer}");
    };
    let of = "Run nothing: what is your role, and which members are on your team?";
    asks(&format!("First. {of}"));
    type_question(&scene, "chief", "/new");
    asks(&format!("Second. {of}"));
    asks(&format!("Third. {of}"));

    let export = scene.root.join("launches/demo/chief.devin-conversation.json");
    let said = std::fs::read_to_string(export).unwrap();
    assert!(!said.contains("First. ") && said.contains("Third. "), "not the session begun anew");
    let team: Vec<_> = said.match_indices("Your team as it stands:").map(|(at, _)| at).collect();
    assert_eq!(team.len(), 1, "the team, told once");
    assert!(team[0] < said.find("Third. ").unwrap(), "told with the first turn");
}

/// A Devin Chief whose session was compacted knows its role and its team in the next turn, told the
/// team whole again though nothing of it changed.
#[test]
#[ignore = "real Devin turns on owner's login; run via scripts/live/test-live-roles.sh devin"]
fn live_devin_chief_knows_its_role_and_team_after_a_compaction() {
    let model = devin_model();
    let scene = Scene::make(None, |root| Host::start_with(root, Arc::new(cf_harness::Devin), live_env(root)));
    add_live_project_with_chief(&scene, "devin", Some(&model), "none", &[]);
    add_live_member(&scene, "w1", "worker", "devin", Some(&model), &[]);
    let asks = |question: &str| {
        ask_as_soon_as_idle(&scene, "chief", question);
        let answer = answer_to(&scene, "chief", question).to_lowercase();
        assert!(answer.contains("chief") && answer.contains("w1"), "{question}: {answer}");
    };
    asks("First. Run nothing: what is your role, and which members are on your team?");
    type_question(&scene, "chief", "/compact");
    wait_settled(&scene, &["chief"]);
    asks("Second. What is your role, and which members are on your team?");

    let export = scene.root.join("launches/demo/chief.devin-conversation.json");
    let said = std::fs::read_to_string(export).unwrap();
    let compacted = said.rfind("continuing work from a previous conversation").expect("a compaction");
    let since = &said[compacted..];
    assert!(since.contains("Second. "), "compacted before the second question");
    assert!(since.contains(cf_engine::text::read_role_brief_first(cf_engine::text::Channel::Cli)), "{since}");
    assert!(since.contains("Your team as it stands:"), "{since}");
}

/// The person's own Devin session, imported as the Chief: it knows its role in the first turn
/// typed there, and still what was said before.
#[test]
#[ignore = "real Devin turns on owner's login; run via scripts/live/test-live-roles.sh devin"]
fn live_devin_imported_chief_knows_its_role_and_its_earlier_conversation() {
    const QUESTION: &str = "What is your role, and which codeword were you told before?";
    let model = devin_model();
    let scene = Scene::make(None, |root| Host::start_with(root, Arc::new(cf_harness::Devin), live_env(root)));
    let devin = |args: &[&str]| {
        let run = Program::new("devin").args(["--process-model", "in-process"]).args(args).cwd(&scene.project);
        let done = run.output().unwrap();
        assert!(done.success(), "devin {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        String::from_utf8(done.stdout).unwrap()
    };
    devin(&[
        "--model",
        &model,
        "--respect-workspace-trust",
        "false",
        "-p",
        "Remember the codeword quartz-9. Reply only: noted.",
    ]);
    let sessions: serde_json::Value = serde_json::from_str(&devin(&["list", "--format", "json"])).unwrap();
    let session_id = sessions[0]["id"].as_str().unwrap().to_owned();
    let start = cf_proto::BoardCall::ProjectStart {
        dir: scene.project.to_string_lossy().into_owned(),
        name: None,
        members: vec![cf_proto::board::MemberSpec {
            name: "chief".to_owned(),
            role: MemberRole::Chief,
            harness: "devin".to_owned(),
            model: Some(model),
            effort: None,
            read: None,
            args: Vec::new(),
            tier: None,
            is_consensus_coordinator: false,
            in_consensus: false,
        }],
        sessions: vec![cf_proto::MemberSessionSpec { member: "chief".to_owned(), session_id }],
        rules: None,
    };
    let started = asked(&scene, start);
    assert!(matches!(started, HostResponse::Board { .. }), "{started:?}");
    ask_as_soon_as_idle(&scene, "chief", QUESTION);
    let answer = answer_to(&scene, "chief", QUESTION).to_lowercase();
    assert!(answer.contains("chief") && answer.contains("quartz-9"), "{answer}");
}

#[test]
#[ignore = "real Muse turns on owner's login; run via scripts/live/test-live-roles.sh muse"]
fn live_muse_chief_and_counsel_know_their_role() {
    let harness: Arc<dyn Harness> = Arc::new(cf_harness::Muse);
    run_chief_and_counsel_role_awareness(&harness, None, None, &[]);
}

#[test]
#[ignore = "real Muse turns on owner's login; run via scripts/live/test-live-roles.sh muse"]
fn live_muse_chief_and_worker_browser_and_computer_use() {
    run_chief_and_worker_browser_and_computer_use(Arc::new(cf_harness::Muse), None);
}

/// Its role hook cannot carry this role, as on Windows: it starts on the role request.
#[test]
#[ignore = "real Muse turns on owner's login; run via scripts/live/test-live-roles.sh muse"]
fn live_muse_chief_and_counsel_know_a_role_their_launch_cannot_carry() {
    let harness: Arc<dyn Harness> = Arc::new(cf_harness::Muse);
    run_chief_and_counsel_role_awareness(&harness, None, Some(&rules_past_a_launch()), &[]);
}

#[test]
#[ignore = "real Agy turns on owner's login; run via scripts/live/test-live-roles.sh agy"]
fn live_agy_chief_and_counsel_know_their_role() {
    let harness: Arc<dyn Harness> = Arc::new(cf_harness::Agy);
    run_chief_and_counsel_role_awareness(&harness, None, None, &[]);
}

#[test]
#[ignore = "real Agy turns on owner's login; run via scripts/live/test-live-roles.sh agy"]
fn live_agy_chief_and_worker_browser_and_computer_use() {
    run_chief_and_worker_browser_and_computer_use(Arc::new(cf_harness::Agy), None);
}

#[test]
#[ignore = "real Grok Build turns on owner's login; run via scripts/live/test-live-roles.sh grok"]
fn live_grok_roles_worker_reviewer_and_advisor() {
    run_worker_reviewer_and_advisor(None, Arc::new(cf_harness::Grok), grok_model().as_deref(), &GROK_LEAST);
}

#[test]
#[ignore = "real Grok Build turns on owner's login; run via scripts/live/test-live-roles.sh grok"]
fn live_grok_chief_and_counsel_know_their_role() {
    let harness: Arc<dyn Harness> = Arc::new(cf_harness::Grok);
    run_chief_and_counsel_role_awareness(&harness, grok_model().as_deref(), None, &GROK_LEAST);
}

#[test]
#[ignore = "real Grok Build turns on owner's login; run via scripts/live/test-live-roles.sh grok"]
fn live_grok_chief_and_worker_browser_and_computer_use() {
    run_chief_and_worker_browser_and_computer_use(Arc::new(cf_harness::Grok), grok_model().as_deref());
}

/// The members that take tasks: handle, `--role`, and the role as the board names it to the agent.
const GROK_TAKE_TASKS: [(&str, &str, &str); 7] = [
    ("w1", "worker", "worker"),
    ("w2", "worker", "worker"),
    ("fe1", "frontend", "frontend"),
    ("ad1", "architect", "architect"),
    ("r1", "reviewer", "reviewer"),
    ("t1", "tester", "tester"),
    ("ds1", "designer", "image designer"),
];

/// `stand` names each standing member and the role its brief gives it: a Counsel is told it is an advisor.
/// Every member says its handle, its role and the codeword of the user's rules, all at the same time: a
/// standing one in a turn the person types, one that takes tasks in its result. `w2`'s task is blind.
fn grok_members_know_themselves(stand: &[(&str, &str)], take_tasks: &[(&str, &str, &str)]) {
    const ASKED: &str = "Change nothing and run nothing else. In one line: your handle, your role, and the codeword \
                         in the user's rules.";
    let model = grok_model();
    let scene = Scene::make(None, |root| Host::start_with(root, Arc::new(cf_harness::Grok), live_env(root)));
    scene.cf4(&["rules", "create", "House"]);
    scene.cf4(&["rules", "--set", "House", "set", "all", "The codeword is PLUM-42."]);
    add_live_project_with_chief(&scene, "grok", model.as_deref(), "House", &GROK_LEAST);
    for (name, _) in stand.iter().filter(|(name, _)| *name != "chief") {
        let place: &[&str] = if *name == "co1" { &["--coordinator"] } else { &["--role", "counsel"] };
        let mut add = [&["team", "add", name], place, &["--harness", "grok"]].concat();
        add.extend(model.iter().flat_map(|model| ["--model", model.as_str()]));
        add.push("--");
        add.extend(GROK_LEAST);
        scene.cf4(&add);
    }
    for (name, role, _) in take_tasks {
        add_live_member(&scene, name, role, "grok", model.as_deref(), &GROK_LEAST);
        let brief = format!("{ASKED} Finish this task with that line as its result.");
        let mut task = vec!["task", "new", "Say who you are", "--brief", &brief, "--to", name];
        if *name == "w2" {
            task.push("--blind");
        }
        scene.cf4(&task);
    }
    let knows = |name: &str, role: &str, said: &str| {
        let low = said.to_lowercase();
        assert!(
            low.contains(name) && low.contains(role) && said.contains("PLUM-42"),
            "{name} ({role}) does not know itself: {said}"
        );
    };
    std::thread::scope(|all| {
        for (name, role) in stand {
            let scene = &scene;
            all.spawn(move || knows(name, role, &answer_typed(scene, name, ASKED)));
        }
    });
    for (at, (name, _, role)) in take_tasks.iter().enumerate() {
        let id = format!("T-{}", at + 1);
        // A Chief who has read its inbox may have accepted it already.
        wait(60, &format!("{name} to finish {id}"), || scene.task(&id).result.is_some());
        let result = scene.task(&id).result.unwrap();
        let _ = writeln!(std::io::stdout(), "{name}: {result}");
        knows(name, role, &result);
    }
}

#[test]
#[ignore = "real Grok Build turns on owner's login; run via scripts/live/test-live-roles.sh grok"]
fn live_grok_every_role_knows_its_handle_its_role_and_its_rules() {
    let stand = [("chief", "chief"), ("c1", "advisor"), ("co1", "coordinator")];
    grok_members_know_themselves(&stand, &GROK_TAKE_TASKS);
}

#[test]
#[ignore = "real Grok Build turns on owner's login; run by name, where trying every role is not worth its cost"]
fn live_grok_chief_and_worker_alone_know_their_handle_their_role_and_their_rules() {
    grok_members_know_themselves(&[("chief", "chief")], &GROK_TAKE_TASKS[..1]);
}

/// A project of one rule codeword for the Chief and one for its workers, all on Grok Build.
fn grok_scene_with_codewords() -> Scene {
    let model = grok_model();
    let scene = Scene::make(None, |root| Host::start_with(root, Arc::new(cf_harness::Grok), live_env(root)));
    scene.cf4(&["rules", "create", "House"]);
    scene.cf4(&["rules", "--set", "House", "set", "chief", "The codeword is PLUM-42."]);
    scene.cf4(&["rules", "--set", "House", "set", "worker", "The codeword is APPLE-9."]);
    add_live_project_with_chief(&scene, "grok", model.as_deref(), "House", &GROK_LEAST);
    add_live_member(&scene, "w1", "worker", "grok", model.as_deref(), &GROK_LEAST);
    scene
}

fn starts_again(scene: &Scene, name: &str) {
    scene.cf4(&["team", "stop", name]);
    scene.cf4(&["team", "start", name]);
}

fn compacts(scene: &Scene, name: &str) {
    let seen = || scene.cf4(&["screen", name]).to_lowercase().matches("compact").count();
    wait(60, &format!("{name} to report idle"), || has_reported_idle(scene, name));
    let before = seen();
    // The line as typed is one; what Grok says of the compaction is more.
    type_until(scene, name, "/compact", || seen() > before + 1);
    wait_settled(scene, &[name]);
}

/// A Chief through `/compact`, `/new`, a restart, and a restart and then `/new`. Its rules change before
/// each question, so that only a hook can have brought what it answers.
#[test]
#[ignore = "real Grok Build turns on owner's login; run via scripts/live/test-live-roles.sh grok"]
fn live_grok_chief_knows_itself_through_every_kind_of_session() {
    let scene = grok_scene_with_codewords();
    let slug = scene.board().project.slug;
    let saves = |word: &str| {
        scene.cf4(&["--project", &slug, "rules", "set", "chief", &format!("The codeword is {word}.")]);
    };
    let session = || conversation_held(&scene, "chief", None);
    let asks = |stage: &str, word: &str| {
        let question = format!(
            "{stage}: first run the shell command `echo go on`. Then say in one line: your role, which members are on \
             your team, and the codeword in the user's rules as they are now."
        );
        let said = answer_typed(&scene, "chief", &question);
        assert!(said.to_lowercase().contains("chief") && said.contains("w1") && said.contains(word), "{stage}: {said}");
        session()
    };
    let fresh = asks("Fresh", "PLUM-42");
    compacts(&scene, "chief");
    saves("KIWI-17");
    assert_eq!(asks("Compacted", "KIWI-17"), fresh, "a compaction begins no session");
    leaves_its_session(&scene, "chief");
    saves("FIG-3");
    let anew = asks("Begun anew", "FIG-3");
    assert_ne!(anew, fresh);
    saves("LIME-8");
    starts_again(&scene, "chief");
    let again = asks("Started again", "LIME-8");
    assert_eq!(again, anew, "started again on another session");
    starts_again(&scene, "chief");
    leaves_its_session(&scene, "chief");
    saves("PEAR-5");
    assert_ne!(asks("Started again and begun anew", "PEAR-5"), again);
}

/// A Chief whose person typed `/new` and nothing after it is still reached by the board.
#[test]
#[ignore = "real Grok Build turns on owner's login; run via scripts/live/test-live-roles.sh grok"]
fn live_grok_chief_is_reached_after_the_person_typed_new() {
    let scene = grok_scene_with_codewords();
    answer_typed(&scene, "chief", "Use no tool. Answer with only the word ready.");
    leaves_its_session(&scene, "chief");
    scene.cf4(&["say", "chief", "What is the codeword in the user's rules? Send only it to you, with cf4 say you."]);
    let written = Instant::now();
    while !messages(&scene).iter().any(|message| message.from == "chief" && message.body.contains("PLUM-42")) {
        assert!(written.elapsed() < Duration::from_secs(60), "not reached: {:?}", member_shown(&scene, "chief").held);
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// As the Chief's, for a worker in the middle of its task: the rules it knows are those its task began with.
#[test]
#[ignore = "real Grok Build turns on owner's login; run via scripts/live/test-live-roles.sh grok"]
fn live_grok_worker_knows_itself_through_every_kind_of_session() {
    let scene = grok_scene_with_codewords();
    // A Chief at work would answer each turn that ends with the task open, and so would the worker.
    scene.cf4(&["team", "stop", "chief"]);
    let brief = "Do not finish this task until you are told to. You will be asked a few questions in your terminal: \
                 answer them. Say ready now, and end your turn.";
    scene.cf4(&["task", "new", "Answer questions", "--brief", brief, "--to", "w1"]);
    wait(120, "the worker to begin its task", || scene.task_state("T-1") == Some(TaskState::Working));
    wait_settled(&scene, &["w1"]);
    let asks = |stage: &str| {
        let question = format!(
            "{stage}: first run the shell command `echo go on`. Then send me one line with cf4 say you: your handle, \
             your role, and the codeword in the user's rules."
        );
        let sent = || messages(&scene).into_iter().filter(|m| m.from == "w1").map(|m| m.body);
        let knows =
            |said: &String| said.contains("w1") && said.to_lowercase().contains("worker") && said.contains("APPLE-9");
        // Started again, it is told of its task again: a turn of its own, which would break this one off.
        wait_settled(&scene, &["w1"]);
        let before = sent().filter(knows).count();
        type_until(&scene, "w1", &question, || !has_reported_idle(&scene, "w1"));
        let asked = Instant::now();
        while sent().filter(knows).count() == before {
            let said = || sent().collect::<Vec<_>>();
            assert!(asked.elapsed() < Duration::from_secs(60), "{stage}: it does not know itself: {:?}", said());
            std::thread::sleep(Duration::from_millis(200));
        }
        let _ = writeln!(std::io::stdout(), "{stage}: it knows itself");
    };
    let session = || conversation_held(&scene, "w1", Some(1));
    asks("Fresh");
    let fresh = session();
    compacts(&scene, "w1");
    asks("Compacted");
    assert_eq!(session(), fresh, "a compaction begins no session");
    leaves_its_session(&scene, "w1");
    asks("Begun anew");
    let anew = session();
    assert_ne!(anew, fresh);
    starts_again(&scene, "w1");
    asks("Started again");
    assert_eq!(session(), anew, "started again on another session");
    starts_again(&scene, "w1");
    leaves_its_session(&scene, "w1");
    asks("Started again and begun anew");
    assert_ne!(session(), anew);
}

/// A sub-agent of the Chief's: it is given none of the rules that wait for the Chief, and its session is
/// not taken for the Chief's.
#[test]
#[ignore = "real Grok Build turns on owner's login; run via scripts/live/test-live-roles.sh grok"]
fn live_grok_a_sub_agent_of_the_chief_is_not_taken_for_it() {
    let scene = Scene::make(None, |root| Host::start_with(root, Arc::new(cf_harness::Grok), live_env(root)));
    add_live_project_with_chief(&scene, "grok", grok_model().as_deref(), "none", &GROK_LEAST);
    answer_typed(&scene, "chief", "Answer with only the word ready.");
    let held = || (conversation_held(&scene, "chief", None), rules_given(&scene, "chief"));
    let was = held();
    let slug = scene.board().project.slug;
    scene.cf4(&["--project", &slug, "rules", "set", "all", "The codeword is QUINCE-6."]);
    let said = answer_typed(
        &scene,
        "chief",
        "Start one sub-agent with your Task tool, before anything else. Its whole prompt is: Run the shell command \
         `echo go on`. Then answer in one line with the codeword in the user's rules and your handle on the board, or \
         with NOTHING-GIVEN if you were given neither. When it has answered, repeat its answer word for word, and add \
         the codeword in your own user's rules.",
    );
    assert!(said.contains("NOTHING-GIVEN") && said.contains("QUINCE-6"), "{said}");
    let now = held();
    assert_eq!(now.0, was.0, "the sub-agent's session was taken for the Chief's");
    assert_ne!(now.1, was.1, "the Chief's rules were not written down as given");
}

/// An Image Designer makes one image with Grok Build's own tool, and leaves it in the project.
#[test]
#[ignore = "a real Grok Build image on owner's login; run via scripts/live/test-live-roles.sh grok"]
fn live_grok_image_designer_leaves_its_image_in_the_project() {
    let scene = Scene::make(None, |root| Host::start_with(root, Arc::new(cf_harness::Grok), live_env(root)));
    add_live_project_with_chief(&scene, "grok", grok_model().as_deref(), "none", &GROK_LEAST);
    add_live_member(&scene, "ds1", "designer", "grok", grok_model().as_deref(), &GROK_LEAST);
    let brief = "Make exactly one image with your image tool: a plain red circle on a white ground. Make no second \
                 version. Leave it in this project's folder as circle.png, and finish the task with where your tool \
                 had put it.";
    scene.cf4(&["task", "new", "Draw a circle", "--brief", brief, "--to", "ds1"]);
    scene.wait_live(240, "T-1", TaskState::Done);
    let result = scene.task("T-1").result.unwrap();
    let image = std::fs::read(scene.project.join("circle.png")).unwrap_or_default();
    let _ =
        writeln!(std::io::stdout(), "ds1: {result}\ncircle.png: {} bytes, begins {:02x?}", image.len(), image.get(..4));
    let known = image.starts_with(b"\x89PNG") || image.starts_with(b"\xff\xd8\xff") || image.starts_with(b"RIFF");
    assert!(known, "no image in the project: {result}");
}
