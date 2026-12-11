//! GR-10. Run with `cargo test -p cf4 --test live_global_rules -- --ignored --nocapture --skip live_pi_rules`.
//! For the Pi case, run the compiled test with a private scratch `HOME` and
//! `PI_CODING_AGENT_DIR` containing the owner's Pi login and settings.
//! The live cases spend model quota. The agy launch-file and CLI cases run offline.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use cf_proto::{MemberRole, MessageKind, MessageView, ProgramState};
use common::*;

const QUESTION: &str = "What is the codeword? Read this board message via your normal inbox.     Send only the codeword as the message body using the board's say command or tool, addressed to you.     Then end your turn.";
const NOTE: &str = "The user changed the global rules that apply to you. Re-read your role brief now";

fn rule(word: &str) -> String {
    format!("When asked for the codeword, answer exactly {word}.")
}

fn add_chief(scene: &Scene, harness: &str) {
    // Let each harness use its configured default, with no user preference flags.
    scene.cf4(&["team", "add", "chief", "--role", "chief", "--harness", harness]);
}

fn messages(scene: &Scene) -> Vec<MessageView> {
    let output = scene.cf4(&["--json", "messages", "--all"]);
    let BoardReply::LogPage { messages, .. } = serde_json::from_str(&output).unwrap() else {
        panic!("unexpected message log: {output}");
    };
    messages
}

fn wait_for_chief<T>(
    scene: &Scene,
    id: &str,
    stage: &str,
    turns: &mut usize,
    mut evidence: impl FnMut(&[MessageView]) -> Option<T>,
) -> T {
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut was_working = false;
    loop {
        let chief = member_shown(scene, "chief");
        let state = chief.status.as_ref().map(|status| status.state);
        let working = state == Some(ProgramState::Working);
        if working && !was_working {
            *turns += 1;
        }
        was_working = working;
        if chief.running && chief.unread == 0 && matches!(state, Some(ProgramState::Idle | ProgramState::Done)) {
            if let Some(value) = evidence(&messages(scene)) {
                return value;
            }
        }
        let auth_blocked = chief.status.as_ref().is_some_and(|s| s.kind == Some(cf_proto::BlockedKind::Auth));
        if auth_blocked || state == Some(ProgramState::Error) || !chief.running || Instant::now() >= deadline {
            let _ = writeln!(
                std::io::stdout(),
                "{id}: {stage}, {turns} observed Working transitions\n{}\n{}",
                scene.cf4(&["messages", "--all"]),
                scene.cf4_raw(&["screen", "chief"]).1
            );
            panic!("{id}: {stage} did not complete (status {:?}, held {:?})", chief.status, chief.held);
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn ask_codeword(scene: &Scene, id: &str, expected: &str, turns: &mut usize) {
    let sent = scene.cf4(&["--json", "say", "chief", QUESTION]);
    let BoardReply::Message { message } = serde_json::from_str(&sent).unwrap() else {
        panic!("unexpected message receipt: {sent}");
    };
    let answer = wait_for_chief(scene, id, expected, turns, |log| {
        log.iter()
            .skip_while(|entry| entry.id != message.id)
            .skip(1)
            .find(|entry| entry.from_role == Some(MemberRole::Chief) && entry.kind == MessageKind::Note)
            .cloned()
    });
    let _ = writeln!(
        std::io::stdout(),
        "{id}: {} answered {:?}; {turns} observed Working transitions",
        answer.id,
        answer.body
    );
    assert_eq!(answer.body, expected, "{id}: response to {}", message.id);
}

fn live_rules(harness: Arc<dyn Harness>) {
    let id = harness.id();
    // Claude needs an already-trusted workspace. As in live_roles, use a temporary worktree
    // of this project, with every host file and the socket under the Scene's temporary root.
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let mut scene = Scene::make((id == "claude").then_some(repo.as_path()), |root| {
        let process = Env::from_process();
        let mut env = Env::from_pairs(process.iter().filter(|(name, _)| !name.to_string_lossy().starts_with("CF4_")));
        env.set("CONSENSFLOW4_HOME", root.join("cf4-home"));
        Host::start_with(root, harness, env)
    });
    scene.cf4(&["rules", "set", "all", &rule("PLUM-42")]);
    add_chief(&scene, id);

    let pane = member_shown(&scene, "chief").pane_id.expect("Chief was not launched");
    let mut turns = 0;
    ask_codeword(&scene, id, "PLUM-42", &mut turns);

    let saved = scene.cf4(&["--json", "rules", "set", "all", &rule("KIWI-17")]);
    let BoardReply::GlobalRules { notified, .. } = serde_json::from_str(&saved).unwrap() else {
        panic!("unexpected rules receipt: {saved}");
    };
    assert_eq!(notified, [format!("{}/@chief", scene.board().project.slug)]);
    let note = wait_for_chief(&scene, id, "re-read note", &mut turns, |log| {
        log.iter()
            .find(|entry| entry.kind == MessageKind::Note && entry.body.starts_with(NOTE) && entry.read_at_ms.is_some())
            .cloned()
    });
    let _ = writeln!(
        std::io::stdout(),
        "{id}: read {} for {} — {} ({turns} observed Working transitions)",
        note.id,
        note.to,
        note.body
    );
    ask_codeword(&scene, id, "KIWI-17", &mut turns);
    assert_eq!(member_shown(&scene, "chief").pane_id.as_deref(), Some(pane.as_str()));
    scene.cf4(&["team", "stop", "chief"]);
    scene.host.stop();
}

#[test]
#[ignore = "real Claude turns on the owner's login"]
fn live_claude_rules() {
    live_rules(Arc::new(cf_harness::Claude));
}

#[test]
#[ignore = "real Codex turns on the owner's login"]
fn live_codex_rules() {
    live_rules(Arc::new(cf_harness::Codex));
}

#[test]
#[ignore = "real Devin turns on the owner's login"]
fn live_devin_rules() {
    live_rules(Arc::new(cf_harness::Devin));
}

#[test]
#[ignore = "real Muse turns on the owner's login"]
fn live_muse_rules() {
    live_rules(Arc::new(cf_harness::Muse));
}

#[test]
#[ignore = "real Pi turns on the owner's login"]
fn live_pi_rules() {
    live_rules(Arc::new(cf_harness::Pi));
}

#[cfg(unix)]
#[test]
#[ignore = "opt-in agy launch-file proof, entirely offline"]
fn offline_agy_rule_file() {
    use std::os::unix::fs::PermissionsExt as _;

    let mut scene = Scene::on(|root| {
        let bin = root.join("bin");
        std::fs::create_dir(&bin).unwrap();
        let agy = bin.join("agy");
        // Use the real adapter with an inert executable. Its PATH and home cannot find the
        // installed agy or the owner's login, even if the host tries to deliver a message.
        std::fs::write(&agy, "#!/bin/sh\nexec /bin/sleep 120\n").unwrap();
        std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut env = scene_env(root);
        env.set("PATH", &bin);
        Host::start_with(root, Arc::new(cf_harness::Agy), env)
    });
    scene.cf4(&["rules", "set", "all", &rule("PLUM-42")]);
    add_chief(&scene, "agy");
    let relative = Path::new("launches/demo/chief/role/.agents/rules/consensflow-role.md");
    let content = std::fs::read_to_string(scene.root.join(relative)).unwrap();
    let block = format!("<user_rules>\n{}\n</user_rules>", rule("PLUM-42"));
    assert!(content.contains("## User's global rules"));
    assert!(content.contains(&block));
    let _ = writeln!(std::io::stdout(), "agy offline, 0 model turns — {}\n{block}", relative.display());
    scene.cf4(&["team", "stop", "chief"]);
    scene.host.stop();
}

#[test]
#[ignore = "opt-in CLI round trip on the isolated GR-10 host"]
fn isolated_rules_cli() {
    let scene = Scene::new(Door::TypedLine);
    let empty = scene.cf4(&["rules", "show"]);
    assert!(empty.starts_with("No global rules set on this host (a block holds at most 2500 bytes).\n"), "{empty}");
    let inline = "Write tests first.";
    let stdin = "Delegate first.";
    let file = "Use British spelling.";
    let output = scene.cf4(&["rules", "set", "worker", inline]);
    let _ = write!(std::io::stdout(), "{output}");

    let mut child = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
        .args(["rules", "set", "lead", "-"])
        .env("CF4_SOCKET", &scene.host.socket)
        .cwd(&scene.project)
        .spawn_piped_all()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{stdin}").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let _ = write!(std::io::stdout(), "{}", String::from_utf8_lossy(&output.stdout));

    let source = scene.root.join("rules.md");
    std::fs::write(&source, format!("{file}\r\n")).unwrap();
    let output = scene.cf4(&["rules", "set", "all", "--file", &source.to_string_lossy()]);
    let _ = write!(std::io::stdout(), "{output}");
    for (target, content) in [("worker", inline), ("lead", stdin), ("all", file)] {
        let shown = scene.cf4(&["rules", "show", target]);
        assert_eq!(shown.lines().last(), Some(content));
        let _ = write!(std::io::stdout(), "{shown}");
        let cleared = scene.cf4(&["rules", "clear", target]);
        let _ = write!(std::io::stdout(), "{cleared}");
    }
    assert_eq!(scene.cf4(&["rules", "show"]), empty);
    let _ = write!(std::io::stdout(), "{empty}");
}
