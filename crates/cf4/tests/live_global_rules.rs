//! GR-10. Run with `cargo test -p cf4 --test live_global_rules -- --ignored --nocapture --skip live_pi_rules`.
//! For the Pi case, run the compiled test with a private scratch `HOME` and
//! `PI_CODING_AGENT_DIR` containing the owner's Pi login and settings.
//! The live cases spend model quota. The agy launch-file and CLI cases run offline.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use cf_proto::{MemberRole, MessageKind, MessageView, ProgramState};
use common::*;

const QUESTION: &str = "What is the codeword? Read this board message via your normal inbox.     Send only the codeword as the message body using the board's say command or tool, addressed to you.     Then end your turn.";

fn rule(word: &str) -> String {
    format!("When asked for the codeword, answer exactly {word}.")
}

/// A project whose rules for all roles are `rules` as its Chief is launched.
fn add_chief(scene: &Scene, harness: &str, rules: &str) {
    scene.cf4(&["rules", "create", "House"]);
    scene.cf4(&["rules", "--set", "House", "set", "all", rules]);
    // Let each harness use its configured default, with no user preference flags.
    scene.cf4(&["project", "add", "--harness", harness, "--rules", "House"]);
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
    let BoardReply::Message { message, .. } = serde_json::from_str(&sent).unwrap() else {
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
    let mut scene =
        Scene::make((id == "claude").then_some(repo.as_path()), |root| Host::start_with(root, harness, live_env(root)));
    add_chief(&scene, id, &rule("PLUM-42"));

    let pane = member_shown(&scene, "chief").pane_id.expect("Chief was not launched");
    let mut turns = 0;
    ask_codeword(&scene, id, "PLUM-42", &mut turns);

    let slug = scene.board().project.slug;
    let saved = scene.cf4(&["--json", "--project", &slug, "rules", "set", "all", &rule("KIWI-17")]);
    let BoardReply::ThreadRules { notified, .. } = serde_json::from_str(&saved).unwrap() else {
        panic!("unexpected rules receipt: {saved}");
    };
    assert_eq!(notified, [format!("{slug}/@chief")]);
    // Nothing is written to it: the rules come with the turn that asks.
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

#[test]
#[ignore = "real Grok Build turns on the owner's login"]
fn live_grok_rules() {
    live_rules(Arc::new(cf_harness::Grok));
}

/// Grok Build gives its model nothing as a turn starts. Rules saved while the standing members `stand`
/// rest, or are at work, reach each by the board's wake, by a tool call of the turn the person types, and
/// as a turn with no tool ends. Each is written down as given once it was.
fn grok_rules_reach_by_each_way_in(stand: &[&str]) {
    let model = grok_model();
    let scene = Scene::make(None, |root| Host::start_with(root, Arc::new(cf_harness::Grok), live_env(root)));
    let own: Vec<&str> =
        model.iter().flat_map(|model| ["--model", model.as_str()]).chain(["--"]).chain(GROK_LEAST).collect();
    let starts = |args: &[&str]| scene.cf4(&[args, &["--harness", "grok"], &own[..]].concat());
    scene.cf4(&["rules", "create", "House"]);
    scene.cf4(&["rules", "--set", "House", "set", "all", &rule("PLUM-42")]);
    starts(&["project", "add", "--rules", "House"]);
    if stand.contains(&"c1") {
        starts(&["team", "add", "c1", "--role", "counsel"]);
        starts(&["team", "add", "co1", "--coordinator"]);
    }
    let slug = scene.board().project.slug;
    let saves = |word: &str| scene.cf4(&["--project", &slug, "rules", "set", "all", &rule(word)]);
    let of_each = |asked: &(dyn Fn(&str) + Sync)| {
        std::thread::scope(|all| stand.iter().for_each(|name| drop(all.spawn(move || asked(name)))));
    };
    let given = |name: &str| rules_given(&scene, name);
    let tells = |way: &str, name: &str, question: &str, word: &str| {
        let before = given(name);
        let said = answer_typed(&scene, name, question);
        assert!(said.contains(word), "{way}: {name} said {said:?}, not {word}");
        assert_ne!(given(name), before, "{way}: not written down as given to {name}");
    };
    of_each(&|name| drop(answer_typed(&scene, name, "Use no tool. Answer with only the word ready.")));

    saves("KIWI-17");
    of_each(&|name| {
        let before = given(name);
        scene.cf4(&["say", name, "What is the codeword? Send only it to you, with cf4 say you. Then end your turn."]);
        wait(120, &format!("{name} to send the codeword"), || {
            messages(&scene).iter().any(|message| message.from == name && message.body.contains("KIWI-17"))
        });
        assert_ne!(given(name), before, "by the board's wake: not written down as given to {name}");
    });
    of_each(&|name| wait_settled(&scene, &[name]));

    saves("FIG-3");
    let with_a_tool = "Run the shell command `echo go on`. Then answer with only the codeword.";
    of_each(&|name| tells("by a tool call", name, with_a_tool, "FIG-3"));

    saves("LIME-8");
    of_each(&|name| {
        let before = given(name);
        let said = answer_typed(&scene, name, "Use no tool. Answer with only the word pebble.");
        assert_eq!(said.matches("pebble").count(), 1, "{name} said its answer again: {said:?}");
        let after = given(name);
        assert_ne!(after, before, "as a turn ends: not written down as given to {name}");
        let said = answer_typed(&scene, name, "Use no tool. Answer with only the codeword.");
        assert!(said.contains("LIME-8"), "as a turn ends: {name} said {said:?}");
        assert_eq!(given(name), after, "{name} was given the same rules twice");
    });

    let slow = "Run the shell command `sleep 12`. Then answer with only the codeword.";
    std::thread::scope(|all| {
        for name in stand {
            let tells = &tells;
            all.spawn(move || tells("saved in the middle of a turn", name, slow, "PEAR-5"));
        }
        wait(60, "all to be at work", || !stand.iter().any(|name| has_reported_idle(&scene, name)));
        std::thread::sleep(Duration::from_secs(3));
        saves("PEAR-5");
    });
}

#[test]
#[ignore = "real Grok Build turns on the owner's login"]
fn live_grok_rules_reach_every_standing_member_by_each_way_in() {
    grok_rules_reach_by_each_way_in(&["chief", "c1", "co1"]);
}

#[test]
#[ignore = "real Grok Build turns on the owner's login; run by name, where trying all three is not worth its cost"]
fn live_grok_rules_reach_a_chief_alone_by_each_way_in() {
    grok_rules_reach_by_each_way_in(&["chief"]);
}

#[cfg(unix)]
#[test]
#[ignore = "opt-in agy launch-file proof, entirely offline"]
fn offline_agy_rule_file() {
    use std::os::unix::fs::PermissionsExt as _;

    let mut scene = Scene::make(None, |root| {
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
    add_chief(&scene, "agy", &rule("PLUM-42"));
    let relative = Path::new("launches/demo/chief/role/.agents/rules/consensflow-role.md");
    let content = std::fs::read_to_string(scene.root.join(relative)).unwrap();
    let block = format!("<user_rules>\n{}\n</user_rules>", rule("PLUM-42"));
    assert!(content.contains("## User's rules"));
    assert!(content.contains(&block));
    let _ = writeln!(std::io::stdout(), "agy offline, 0 model turns — {}\n{block}", relative.display());
    scene.cf4(&["team", "stop", "chief"]);
    scene.host.stop();
}

#[test]
#[ignore = "opt-in CLI round trip on the isolated GR-10 host"]
fn isolated_rules_cli() {
    let scene = Scene::new(Door::TypedLine);
    let empty = scene.cf4(&["rules", "--project", "demo", "show"]);
    assert!(empty.starts_with("No rules set (a block holds at most 2500 bytes).\n"), "{empty}");
    let inline = "Write tests first.";
    let stdin = "Delegate first.";
    let file = "Use British spelling.";
    let output = scene.cf4(&["rules", "--project", "demo", "set", "worker", inline]);
    let _ = write!(std::io::stdout(), "{output}");

    let mut child = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
        .args(["rules", "--project", "demo", "set", "designer", "-"])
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
    let output = scene.cf4(&["rules", "--project", "demo", "set", "all", "--file", &source.to_string_lossy()]);
    let _ = write!(std::io::stdout(), "{output}");
    for (target, content) in [("worker", inline), ("designer", stdin), ("all", file)] {
        let shown = scene.cf4(&["rules", "--project", "demo", "show", target]);
        assert_eq!(shown.lines().last(), Some(content));
        let _ = write!(std::io::stdout(), "{shown}");
        let cleared = scene.cf4(&["rules", "--project", "demo", "clear", target]);
        let _ = write!(std::io::stdout(), "{cleared}");
    }
    assert_eq!(scene.cf4(&["rules", "--project", "demo", "show"]), empty);
    let _ = write!(std::io::stdout(), "{empty}");
}
