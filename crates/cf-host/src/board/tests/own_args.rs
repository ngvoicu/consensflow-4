//! A member's own arguments as the board keeps them, and as each launch passes them on
//! (`m-3434`, `m-3430`, `m-3465`); and what a terminal's status says while it works (`BUC-04`).

use std::sync::Mutex;

use cf_base::time::ManualClock;
use cf_harness::{LaunchFile, LaunchSpec, MemberLaunch};

use super::*;

const NOW: u64 = 10_000;

/// What a recorded launch was: the arguments and files of its harness's own adapter.
pub(super) type Launched = Arc<Mutex<Vec<(Vec<String>, Vec<LaunchFile>)>>>;

/// A harness's own adapter as the board reads a member's arguments for it and launches it,
/// whose launches are recorded; its terminal is the mock's.
struct Seen {
    real: Arc<dyn Harness>,
    launched: Launched,
}

impl Harness for Seen {
    fn id(&self) -> &'static str {
        self.real.id()
    }

    fn flags(&self) -> &'static [Flag] {
        self.real.flags()
    }

    fn pick_flags(&self) -> cf_harness::pick::PickFlags {
        self.real.pick_flags()
    }

    fn own_settings(&self, env: &cf_harness::HostEnv<'_>, own_args: &[String]) -> Option<PathBuf> {
        self.real.own_settings(env, own_args)
    }

    fn global_settings(&self, env: &cf_harness::HostEnv<'_>) -> Option<PathBuf> {
        self.real.global_settings(env)
    }

    fn conversation_flags(&self) -> cf_harness::pick::ConversationFlags {
        self.real.conversation_flags()
    }

    fn working_line_is_title(&self) -> bool {
        self.real.working_line_is_title()
    }

    /// The mock's terminal, its status read as the adapter's launch says.
    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        let real = self.real.launch(member);
        let mut spec = MockHarness(self.real.id()).launch(member);
        spec.status.passive_permission_block = real.status.passive_permission_block;
        self.launched.lock().unwrap().push((real.args, real.files));
        spec
    }
}

/// A runtime whose harnesses are `ids`' own adapters, recorded ([`Seen`]), and the mock.
pub(super) fn seen_runtime(tmp: &Path, ids: &[&str]) -> (Arc<BoardRuntime>, Launched) {
    let launched = Launched::default();
    let mut harnesses: Vec<Arc<dyn Harness>> = ids
        .iter()
        .map(|id| {
            let real = cf_harness::by_id(id).unwrap();
            Arc::new(Seen { real, launched: Arc::clone(&launched) }) as Arc<dyn Harness>
        })
        .collect();
    harnesses.push(Arc::new(MockHarness("mock")));
    (make_runtime_with(tmp, Arc::new(ManualClock::at(NOW)), harnesses), launched)
}

fn words(line: &str) -> Vec<String> {
    line.split(' ').map(str::to_owned).collect()
}

fn in_p(rt: &Arc<BoardRuntime>, call: BoardCall) -> BoardReply {
    rt.handle(None, Some("p"), None, None, call).unwrap()
}

fn view_of(rt: &Arc<BoardRuntime>, name: &str) -> cf_proto::MemberView {
    let BoardReply::Board { board } = in_p(rt, BoardCall::Show { tasks: None }) else { panic!("expected Board") };
    board.members.into_iter().find(|member| member.name == name).unwrap()
}

fn member(rt: &BoardRuntime, p: &cf_ledger::Project, name: &str) -> cf_ledger::Member {
    rt.board.ledger().member_by_name(p.id, name).unwrap().unwrap()
}

/// Its own arguments, set as the person's: a member's row changed as the board changes it.
pub(super) fn set_args(rt: &BoardRuntime, member: &cf_ledger::Member, args: &[String]) {
    let ledger = rt.board.ledger();
    ledger
        .member_change(
            member.id,
            &member.harness,
            member.model.as_deref(),
            member.effort.as_deref(),
            member.model_name.as_deref(),
            args,
        )
        .unwrap();
}

/// The values `option` is given in `args`, as one word with `=` or followed by its value.
fn given(args: &[String], option: &str) -> Vec<String> {
    let mut values = Vec::new();
    for (at, arg) in args.iter().enumerate() {
        if arg == option {
            values.push(args.get(at + 1).cloned().unwrap_or_default());
        } else if let Some(value) = arg.strip_prefix(option).and_then(|rest| rest.strip_prefix('=')) {
            values.push(value.to_owned());
        }
    }
    values
}

/// `m-3434`, `m-3438`: a member's own arguments are shown and saved as the person gave them,
/// whatever the adapter sets itself among them. Saving the Project Settings with them as shown
/// (a rename alone) keeps them; a Clear clears them. The launch drops only what the adapter sets
/// itself, and Claude Code's own `--settings` file, read from the project's folder, is merged
/// with the launch's (`m-3430` L1).
#[tokio::test]
async fn a_members_own_arguments_are_kept_as_given_and_dropped_from_its_launch_only() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, launched) = seen_runtime(tmp.path(), &["claude"]);
    let p = project_with_chief(&rt, tmp.path(), "p");
    std::fs::write(
        Path::new(&p.dir).join("s.json"),
        r#"{"model":"opus","hooks":{"Stop":[{"hooks":[{"type":"command","command":"his stop"}]}]}}"#,
    )
    .unwrap();
    let own = words("--settings s.json --permission-mode plan --verbose");
    in_p(
        &rt,
        BoardCall::MemberAdd {
            session_id: None,
            name: "w1".into(),
            role: MemberRole::Worker,
            tier: Some(Tier::Standard),
            harness: "claude".into(),
            model: None,
            effort: None,
            read: None,
            args: own.clone(),
            is_consensus_coordinator: false,
            in_consensus: false,
        },
    );
    assert_eq!(view_of(&rt, "w1").args, own);
    let change = |name: &str, new_name: Option<&str>, args: Vec<String>| BoardCall::MemberChange {
        name: name.into(),
        new_name: new_name.map(str::to_owned),
        harness: "claude".into(),
        model: None,
        effort: None,
        read: None,
        args,
    };
    in_p(&rt, change("w1", Some("w2"), view_of(&rt, "w1").args));
    assert_eq!(member(&rt, &p, "w2").args, own);
    assert_eq!(view_of(&rt, "w2").args, own);

    // Its launch: the board's mode, one `--settings` (the launch's, theirs merged in), and the
    // rest of its own last.
    let w2 = member(&rt, &p, "w2");
    rt.start_pane(&w2, routed_task_on(&rt, &p, &w2));
    let (args, files) = launched.lock().unwrap().pop().expect("a launch");
    assert_eq!(given(&args, "--permission-mode"), ["bypassPermissions"], "{args:?}");
    let settings_path = given(&args, "--settings");
    assert_eq!(settings_path.len(), 1, "{args:?}");
    assert_eq!(args.last().map(String::as_str), Some("--verbose"));
    let file = files.iter().find(|file| file.path == Path::new(&settings_path[0])).unwrap();
    let settings: serde_json::Value = serde_json::from_str(&file.contents).unwrap();
    assert_eq!(settings["model"], "opus", "{settings}");
    assert_eq!(settings["permissions"]["defaultMode"], "bypassPermissions");
    let stop = &settings["hooks"]["Stop"];
    let board = &stop[0]["hooks"][0];
    if cfg!(windows) {
        assert_eq!(board["args"], serde_json::json!(["session-role", "--stop"]));
    } else {
        assert!(board["command"].as_str().unwrap().ends_with(" session-role --stop"));
    }
    assert_eq!(stop[1]["hooks"][0]["command"], "his stop");
    // Kept as they were.
    assert_eq!(member(&rt, &p, "w2").args, own);

    // A Clear clears them.
    in_p(&rt, change("w2", None, Vec::new()));
    assert!(member(&rt, &p, "w2").args.is_empty());
    assert!(view_of(&rt, "w2").args.is_empty());
}

/// `m-4347`: an agy launch reads the person's own `settings.json` (under the home), never writes
/// it: where neither it nor the member's own `--settings` set `artifactReviewPolicy`, the launch's
/// settings set `always-proceed`, and its terminal takes "Approve plan" for no block. One they
/// set is kept, the member's over the person's, and "Approve plan" is a block unless it is
/// `always-proceed`.
#[tokio::test]
async fn an_agy_launch_reads_the_persons_settings_and_never_writes_them() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, launched) = seen_runtime(tmp.path(), &["agy"]);
    let p = project_with_chief(&rt, tmp.path(), "p");
    let person = tmp.path().join(".gemini").join("antigravity-cli").join("settings.json");
    std::fs::create_dir_all(person.parent().unwrap()).unwrap();
    std::fs::write(Path::new(&p.dir).join("s.json"), r#"{"artifactReviewPolicy":"agent-decides"}"#).unwrap();
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "agy", None);
    let key = routed_task_on(&rt, &p, &w1);
    let launch = |own: &[String], persons: Option<&str>| {
        match persons {
            Some(text) => std::fs::write(&person, text).unwrap(),
            // None: the file is not there.
            None => assert!(!person.exists()),
        }
        let before = std::fs::read(&person).ok().zip(std::fs::metadata(&person).and_then(|m| m.modified()).ok());
        set_args(&rt, &w1, own);
        rt.start_pane(&member(&rt, &p, "w1"), key);
        let (args, files) = launched.lock().unwrap().pop().expect("a launch");
        let passive = rt.slots()[&key].live.as_ref().expect("its terminal").passive_permission_block;
        rt.end_pane(key);
        let after = std::fs::read(&person).ok().zip(std::fs::metadata(&person).and_then(|m| m.modified()).ok());
        assert_eq!(after, before, "the person's settings are as they were, byte for byte");
        let path = given(&args, "--settings");
        let file = files.iter().find(|file| [file.path.to_string_lossy().into_owned()] == path[..]).unwrap();
        let settings: serde_json::Value = serde_json::from_str(&file.contents).unwrap();
        (settings.get("artifactReviewPolicy").and_then(|policy| policy.as_str().map(str::to_owned)), passive)
    };
    let set = |policy: &str| Some(policy.to_owned());
    // Neither says: always-proceed.
    assert_eq!(launch(&[], None), (set("always-proceed"), Some("Approve plan")));
    assert_eq!(launch(&[], Some(r#"{"model":"gemini-3"}"#)), (set("always-proceed"), Some("Approve plan")));
    // The person's, not said over nor again.
    assert_eq!(launch(&[], Some(r#"{"artifactReviewPolicy":"asks-for-review"}"#)), (None, None));
    assert_eq!(launch(&[], Some(r#"{"artifactReviewPolicy":"always-proceed"}"#)), (None, Some("Approve plan")));
    // The member's own file over the person's.
    assert_eq!(
        launch(&words("--settings s.json"), Some(r#"{"artifactReviewPolicy":"always-proceed"}"#)),
        (set("agent-decides"), None)
    );
}

/// A harness whose record says a model the person picked in its terminal (`/model`), after the
/// terminal started, for [`Board::own_model_at_reopen`].
struct PickedInIt {
    record: PathBuf,
}

impl Harness for PickedInIt {
    fn id(&self) -> &'static str {
        "picked"
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn pick_flags(&self) -> cf_harness::pick::PickFlags {
        cf_harness::Claude.pick_flags()
    }

    fn record_at(
        &self,
        _place: &cf_harness::record::RecordPlace<'_>,
        _name: &str,
    ) -> Result<cf_harness::record::RecordAt, String> {
        Ok(cf_harness::record::RecordAt::File(self.record.clone()))
    }

    fn record_last_used(&self, _text: &str) -> Option<cf_harness::record::LastUsed> {
        Some(cf_harness::record::LastUsed { model: "m2".to_owned(), effort: None, at_ms: Some(NOW), by_harness: false })
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        MockHarness("picked").launch(member)
    }
}

/// `m-3434`: a counsel taking its conversation up keeps the model the person picked in its
/// terminal, and its own arguments as they were, what the adapter sets itself among them too.
#[tokio::test]
async fn a_model_kept_from_the_terminal_keeps_the_members_own_arguments_as_they_were() {
    let tmp = tempfile::tempdir().unwrap();
    let record = tmp.path().join("record.jsonl");
    std::fs::write(&record, "{}\n").unwrap();
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![Arc::new(PickedInIt { record })]);
    let p = project_with_chief(&rt, tmp.path(), "p");
    let counsel = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "picked", None);
    let own = words("--settings s.json --permission-mode plan --verbose");
    let ledger = rt.board.ledger();
    ledger.member_change(counsel.id, "picked", Some("m1"), None, Some("m1"), &own).unwrap();
    ledger.conversation_set(counsel.id, None, "picked", "conv-1", 1_000).unwrap();
    ledger.conversation_launched(counsel.id, None, Some("m1"), None, 1_000).unwrap();
    let counsel = member(&rt, &p, "counsel1");
    rt.start_pane(&counsel, PaneKey::own(counsel.id));
    let kept = member(&rt, &p, "counsel1");
    assert_eq!(kept.model.as_deref(), Some("m2"));
    assert_eq!(kept.args, own);
}

/// `m-3465`: every local Devin launch is in bypass mode (`--permission-mode dangerous`), with
/// the member's own arguments kept as they were given, whatever they say of its mode or trust:
/// started fresh, taken up, after a Switch onto Devin (from another harness, whose own options
/// do not go along, and on Devin itself) and on an independent Counsel.
#[tokio::test]
async fn every_devin_launch_is_in_bypass_mode_whatever_its_own_arguments_say() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, launched) = seen_runtime(tmp.path(), &["devin", "claude"]);
    let p = project_with_chief(&rt, tmp.path(), "p");
    let ledger = rt.board.ledger();
    let own = words("--respect-workspace-trust --permission-mode normal --verbose");
    let bypassed = |what: &str| {
        let (args, _) = launched.lock().unwrap().pop().unwrap_or_else(|| panic!("{what}: no launch"));
        assert_eq!(given(&args, "--permission-mode"), ["dangerous"], "{what}: {args:?}");
        assert_eq!(given(&args, "--respect-workspace-trust"), ["false"], "{what}: {args:?}");
        assert!(!args.iter().any(|arg| arg == "normal"), "{what}: {args:?}");
        args
    };

    // Fresh, then taken up.
    let counsel = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "devin", None);
    set_args(&rt, &counsel, &own);
    let counsel = member(&rt, &p, "counsel1");
    rt.start_pane(&counsel, PaneKey::own(counsel.id));
    let fresh = bypassed("fresh");
    assert_eq!(fresh.last().map(String::as_str), Some("--verbose"));
    assert_eq!(given(&fresh, "--config").len(), 1);
    rt.end_pane(PaneKey::own(counsel.id));
    ledger.conversation_set(counsel.id, None, "devin", "four-fall", 1_000).unwrap();
    rt.start_pane(&counsel, PaneKey::own(counsel.id));
    let taken_up = bypassed("taken up");
    assert!(taken_up.windows(2).any(|pair| pair == ["--resume", "four-fall"]), "{taken_up:?}");
    rt.end_pane(PaneKey::own(counsel.id));
    assert_eq!(member(&rt, &p, "counsel1").args, own);

    // A Switch on Devin itself keeps them all; one from another harness takes none along.
    let switch = |name: &str| BoardCall::MemberSwitch {
        name: name.into(),
        harness: "devin".into(),
        model: None,
        effort: None,
        read: None,
        now: true,
        skip_history: false,
    };
    in_p(&rt, switch("counsel1"));
    assert_eq!(member(&rt, &p, "counsel1").args, own);
    let counsel = member(&rt, &p, "counsel1");
    rt.start_pane(&counsel, PaneKey::own(counsel.id));
    bypassed("switched on devin");
    rt.end_pane(PaneKey::own(counsel.id));
    let counsel2 = member_on(&rt, &p, "counsel2", MemberRole::Counsel, "claude", None);
    set_args(&rt, &counsel2, &words("--settings s.json --permission-mode plan --permission-mode=normal --verbose"));
    in_p(&rt, switch("counsel2"));
    let counsel2 = member(&rt, &p, "counsel2");
    assert_eq!(counsel2.harness, "devin");
    assert!(counsel2.args.is_empty(), "{:?}", counsel2.args);
    rt.start_pane(&counsel2, PaneKey::own(counsel2.id));
    bypassed("switched from claude");
    rt.end_pane(PaneKey::own(counsel2.id));

    // An independent Counsel with its own conflicting settings.
    let counsel3 = member_on(&rt, &p, "counsel3", MemberRole::Counsel, "devin", None);
    set_args(&rt, &counsel3, &words("--permission-mode=normal --respect-workspace-trust true --verbose"));
    let counsel3 = member(&rt, &p, "counsel3");
    assert_eq!(counsel3.harness, "devin");
    rt.start_pane(&counsel3, PaneKey::own(counsel3.id));
    bypassed("independent counsel");
}

/// `BUC-04`: agy says its conversation's title as its line while it works, never what it is
/// doing: its terminal says none then. What it says blocked, and another harness's working
/// line, are said as they are.
#[cfg(unix)]
#[tokio::test]
async fn agys_working_line_is_its_title_and_is_not_said() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, _) = seen_runtime(tmp.path(), &["agy", "claude"]);
    let p = project_with_chief(&rt, tmp.path(), "p");
    let reporting = |state, msg: &str| cf_proto::Osc7501Record {
        state,
        kind: None,
        app: None,
        id: None,
        progress: None,
        msg: Some(msg.to_owned()),
        blocked_seq: None,
    };
    let mut panes = Vec::new();
    for (name, harness) in [("w-agy", "agy"), ("w-claude", "claude")] {
        // A real terminal that runs on and reads nothing: its status is what is injected.
        let mut cfg = cf_panes::PaneConfig::new("/bin/sh", tmp.path().to_string_lossy().into_owned());
        cfg.args = vec!["-c".to_owned(), "exec /bin/sleep 60".to_owned()];
        cfg.inherit = Some(Vec::new());
        let pane_id = rt.panes.spawn(cfg).unwrap();
        let worker = member_on(&rt, &p, name, MemberRole::Worker, harness, None);
        let key = routed_task_on(&rt, &p, &worker);
        let mut live =
            dummy_live_pane(&pane_id, &format!("rg-{name}"), Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0));
        live.started_on.0 = harness.to_owned();
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
        panes.push((name, rt.panes.get(&pane_id).unwrap()));
    }
    let said = |name: &str| {
        view_of(&rt, name).terminals.into_iter().find_map(|terminal| terminal.status).map(|status| status.msg)
    };
    for (name, pane) in &panes {
        assert!(pane.inject_fallback_status(reporting(ProgramState::Working, "Fix the login form")));
        let expected = (*name == "w-claude").then(|| "Fix the login form".to_owned());
        assert_eq!(said(name), Some(expected), "{name}");
        assert!(pane.inject_fallback_status(reporting(ProgramState::Blocked, "Allow the command?")));
        assert_eq!(said(name), Some(Some("Allow the command?".to_owned())), "{name}");
        pane.kill();
    }
}
