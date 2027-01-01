//! What a member at work is told of the messages that wait (`m-8191`): by its harness's hook
//! between tool calls, or beside a reply of the board's until that hook has asked.

use cf_proto::HostResponse;

use super::grouped_notes::{at_work, AtWork};
use super::own_args::{seen_runtime, set_args};
use super::*;

impl AtWork {
    fn call(&self, grant: &str, call: BoardCall) -> Result<BoardReply, BoardError> {
        self.rt.handle(Some(grant), Some("p"), None, None, call)
    }

    /// What the hook of the terminal that acts with `grant` is told.
    fn check(&self, grant: &str) -> u32 {
        match self.call(grant, BoardCall::MidTurnCheck).unwrap() {
            BoardReply::MidTurn { count, read_role: false } => count,
            other => panic!("expected MidTurn, got {other:?}"),
        }
    }

    /// How many the host says wait beside its reply to `call`.
    fn beside(&self, grant: &str, call: BoardCall) -> u32 {
        let agent_reads = agent_reads_reply(&call);
        let reply = self.call(grant, call).unwrap();
        match self.rt.answered(Some(grant), agent_reads, reply) {
            HostResponse::Board { waiting, .. } => waiting,
            other => panic!("expected Board, got {other:?}"),
        }
    }

    fn live<T>(&self, change: impl FnOnce(&mut LivePane) -> T) -> T {
        change(self.rt.slots().get_mut(&self.key).unwrap().live.as_mut().unwrap())
    }
}

const LOOK: BoardCall = BoardCall::TaskShow { task_id: None };

#[tokio::test]
async fn a_hook_is_told_how_many_wait_once_for_each_new_message_and_nothing_changes_by_it() {
    let w = at_work();
    assert_eq!(w.check("rg-first"), 0);
    let first = w.note("Use tabs.");
    let telling = w.live(|live| format!("{:?}", live.telling));
    let task = w.rt.board.ledger().task(w.key.task.unwrap()).unwrap().unwrap();
    assert_eq!([w.check("rg-first"), w.check("rg-first")], [1, 0]);
    let second = w.note("No, spaces.");
    assert_eq!([w.check("rg-first"), w.check("rg-first")], [2, 0]);

    // Still unread, still told of at the turn's end as ever, and the task as it was.
    assert_eq!(w.unread(), [first, second]);
    assert_eq!(w.live(|live| format!("{:?}", live.telling)), telling);
    assert_eq!(w.rt.board.ledger().task(task.id).unwrap().unwrap(), task);
}

#[tokio::test]
async fn a_read_begins_it_anew_for_what_comes_after() {
    let w = at_work();
    w.note("Use tabs.");
    assert_eq!(w.check("rg-first"), 1);
    assert_eq!(w.inbox("rg-first").0.len(), 1);
    assert_eq!(w.check("rg-first"), 0);
    w.note("And a test.");
    assert_eq!(w.check("rg-first"), 1);
    // The same messages given again in the turn are no new read.
    assert!(w.inbox("rg-first").1);
    assert_eq!(w.check("rg-first"), 0);

    // A terminal started again is told of what waits, and the one before it nothing.
    w.turn("rg-second");
    assert_eq!([w.check("rg-first"), w.check("rg-second"), w.check("rg-second")], [0, 1, 0]);
}

#[tokio::test]
async fn an_agent_the_board_told_to_read_its_inbox_is_not_told_again_before_it_does() {
    let w = at_work();
    let told_by_the_board = |upto| {
        w.live(|live| {
            live.telling.status(0, Some(ProgramState::Idle));
            live.telling.line_typed(0, upto);
            live.telling.enter_pressed(100);
            live.telling.status(200, Some(ProgramState::Working));
        });
    };
    told_by_the_board(w.note("Use tabs."));
    assert_eq!(w.check("rg-first"), 0);
    // Nor was it taken for told: what waits after the read is said.
    assert!(!w.inbox("rg-first").1);
    let later = w.note("And a test.");
    assert_eq!(w.check("rg-first"), 1);
    // Its inbox replays what it had read and tells it how many more wait.
    told_by_the_board(later);
    w.note("And one more.");
    assert_eq!(w.check("rg-first"), 0);
    let (_, again, more) = w.inbox("rg-first");
    assert!(again);
    assert_eq!(more, 2);
    assert_eq!(w.check("rg-first"), 0);
    w.note("Another.");
    assert_eq!(w.check("rg-first"), 3);
}

/// The Chief or a Counsel at its standing terminal.
struct Standing {
    rt: Arc<BoardRuntime>,
    key: PaneKey,
    name: &'static str,
    _tmp: tempfile::TempDir,
}

impl Standing {
    fn new(name: &'static str, role: MemberRole) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
        Self::on(rt, tmp, name, role)
    }

    fn on(rt: Arc<BoardRuntime>, tmp: tempfile::TempDir, name: &'static str, role: MemberRole) -> Self {
        let project = project_of(&rt, tmp.path(), "p");
        let member = member_on(&rt, &project, name, role, "mock", None);
        rt.board.ledger().run_grant_issue("rg-own", member.id, None, 1, 10_000).unwrap();
        let live = dummy_live_pane("pane", "rg-own", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
        let key = PaneKey::own(member.id);
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
        Self { rt, key, name, _tmp: tmp }
    }

    /// The person writes to it.
    fn is_written(&self, body: &str) {
        let say = BoardCall::Say { to: self.name.into(), body: body.into(), task_id: None };
        self.rt.handle(None, Some("p"), None, None, say).unwrap();
    }

    fn call(&self, call: BoardCall) -> BoardReply {
        self.rt.handle(Some("rg-own"), Some("p"), None, None, call).unwrap()
    }

    /// What its hook is told between tool calls.
    fn check(&self) -> u32 {
        match self.call(BoardCall::MidTurnCheck) {
            BoardReply::MidTurn { count, read_role: false } => count,
            other => panic!("expected MidTurn, got {other:?}"),
        }
    }

    /// How many the host says wait beside a reply its agent reads.
    fn beside(&self) -> u32 {
        let shown = self.call(BoardCall::Show { tasks: None });
        match self.rt.answered(Some("rg-own"), true, shown) {
            HostResponse::Board { waiting, .. } => waiting,
            other => panic!("expected Board, got {other:?}"),
        }
    }

    /// What its inbox brings, how many more it says wait, and whether the turn had it already.
    fn reads(&self) -> (String, u32, bool) {
        match self.call(BoardCall::Inbox) {
            BoardReply::Inbox { messages, more, again, .. } => {
                (messages.into_iter().map(|m| m.body).collect::<Vec<_>>().join("\n"), more, again)
            }
            other => panic!("expected Inbox, got {other:?}"),
        }
    }

    fn reports(&self, state: ProgramState) {
        if let Some(end) = self.rt.record_report(self.key, "pane", Some((state, None))) {
            self.rt.turn_ended_as_known(end, None, None, None);
        }
    }
}

#[tokio::test]
async fn unsent_input_defers_the_notice_until_the_person_sends_or_clears_it() {
    for (notice, finish) in [(Standing::check as fn(&Standing) -> u32, b"\r"), (Standing::beside, b"\x03")] {
        let chief = Standing::new("chief", MemberRole::Chief);
        chief.reports(ProgramState::Working);
        let type_keys = |keys| {
            chief.rt.slots().get_mut(&chief.key).unwrap().live.as_mut().unwrap().telling.keys(0, keys);
        };
        type_keys(b"unfinished");
        chief.is_written("A change of plan.");
        assert_eq!(notice(&chief), 0);
        type_keys(finish);
        assert_eq!([notice(&chief), notice(&chief)], [1, 0]);
    }
}

#[tokio::test]
async fn approving_an_older_counsel_draft_announces_the_increased_count_once() {
    for (notice, about_task) in [(Standing::check as fn(&Standing) -> u32, false), (Standing::beside, true)] {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, db) = file_runtime(tmp.path());
        let chief = Standing::on(rt, tmp, "chief", MemberRole::Chief);
        chief.reports(ProgramState::Working);
        let rt = &chief.rt;
        let p = rt.board.ledger().project_by_slug("p").unwrap().unwrap();
        let counsel = member_on(rt, &p, "c1", MemberRole::Counsel, "mock", None);
        let task = about_task.then(|| rt.board.task_new(&Caller::Person, &p, "Task", "Brief").unwrap().id);
        let draft = rt.board.say_about(&Caller::Member(counsel), &p, "chief", "Draft.", task).unwrap();
        let approve = || {
            let message_id = cf_proto::board::message_label(draft.id);
            let call = BoardCall::MessageApprove { message_id, body: None, reviewed: None };
            rt.handle(None, Some("p"), None, Some("approve"), call)
        };
        chief.is_written("Newer.");
        assert_eq!([notice(&chief), notice(&chief)], [1, 0]);

        // A failed receipt rolls approval back. The newer message was already announced.
        let sql = rusqlite::Connection::open(db).unwrap();
        sql.execute_batch(
            "CREATE TRIGGER no_receipt BEFORE INSERT ON operation_receipts BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .unwrap();
        assert!(approve().is_err());
        assert_eq!(notice(&chief), 0);
        sql.execute_batch("DROP TRIGGER no_receipt;").unwrap();
        let sent = approve().unwrap();
        assert_eq!([notice(&chief), notice(&chief)], [2, 0]);
        assert_eq!(approve().unwrap(), sent);
        assert_eq!(notice(&chief), 0, "a replay does not release another draft");
    }
}

#[tokio::test]
async fn the_chief_and_counsel_are_told_as_everyone_is_and_the_person_may_not_ask() {
    for (name, role) in [("chief", MemberRole::Chief), ("counsel", MemberRole::Counsel)] {
        let at = Standing::new(name, role);
        at.is_written("First.");
        assert_eq!([at.beside(), at.beside()], [1, 0], "{name}");
        at.is_written("Second.");
        assert_eq!([at.check(), at.check(), at.beside()], [2, 0, 0], "{name}");
        // Its hook has asked: that alone tells of the next.
        at.is_written("Third.");
        assert_eq!([at.beside(), at.check()], [0, 3], "{name}");
        let refused = at.rt.handle(None, Some("p"), None, None, BoardCall::MidTurnCheck);
        assert!(matches!(refused, Err(BoardError::NotAllowed(_))), "{refused:?}");
    }
}

/// A read gives a standing terminal one message a turn and says how many more wait: the hook does
/// not say so again at the turn's next tool call, or the next turn's, and tells of a newer one.
#[tokio::test]
async fn what_a_read_says_still_waits_is_not_told_again_and_a_newer_message_is() {
    let chief = Standing::new("chief", MemberRole::Chief);
    for body in ["one", "two", "three"] {
        chief.is_written(body);
    }
    chief.reports(ProgramState::Working);
    assert_eq!(chief.check(), 3);
    // A turn that read nothing yet may read here and now.
    assert_eq!(chief.reads(), ("one".to_owned(), 2, false));
    assert_eq!(chief.check(), 0);
    chief.reports(ProgramState::Done);
    chief.reports(ProgramState::Working);
    assert_eq!(chief.check(), 0);
    assert_eq!(chief.reads(), ("two".to_owned(), 1, false));
    assert_eq!(chief.check(), 0);

    chief.is_written("four");
    assert_eq!([chief.check(), chief.check()], [2, 0]);
    // Its turn read already: what is new waits for the next one.
    assert_eq!(chief.reads(), ("two".to_owned(), 2, true));
}

#[tokio::test]
async fn both_a_fresh_inbox_and_a_replay_say_what_waits_before_the_next_hook_or_reply() {
    let counsel = Standing::new("counsel", MemberRole::Counsel);
    counsel.reports(ProgramState::Working);
    counsel.is_written("one");
    counsel.is_written("two");
    assert_eq!(counsel.reads(), ("one".to_owned(), 1, false));
    assert_eq!(counsel.beside(), 0);

    counsel.is_written("three");
    assert_eq!(counsel.reads(), ("one".to_owned(), 2, true));
    assert_eq!([counsel.beside(), counsel.check()], [0, 0]);
    counsel.is_written("four");
    assert_eq!([counsel.check(), counsel.check()], [3, 0]);
    counsel.reports(ProgramState::Done);
    counsel.reports(ProgramState::Working);
    assert_eq!(counsel.reads(), ("two".to_owned(), 2, false));
}

#[tokio::test]
async fn until_its_hook_asks_the_next_reply_the_agent_reads_says_it_once_for_each_new_message() {
    let w = at_work();
    let first = w.note("Use tabs.");
    // Read by a hook, or by the board's server as it starts: not by the agent.
    for call in [
        BoardCall::RoleBrief,
        BoardCall::Started,
        BoardCall::TeamNews { told: None, compacted: false, starts: false, ends: false },
    ] {
        assert_eq!(w.beside("rg-first", call.clone()), 0, "{call:?}");
    }
    assert_eq!([w.beside("rg-first", LOOK), w.beside("rg-first", LOOK)], [1, 0]);
    let second = w.note("No, spaces.");
    assert_eq!(w.beside("rg-first", LOOK), 2);

    // The hook and the replies share what was told; from then on the hook alone tells.
    assert_eq!(w.check("rg-first"), 0);
    let third = w.note("Two of them.");
    assert_eq!([w.beside("rg-first", LOOK), w.check("rg-first"), w.check("rg-first")], [0, 3, 0]);
    assert_eq!(w.unread(), [first, second, third]);

    // A terminal started again is one whose hook has yet to ask: not told by the old one's.
    w.turn("rg-second");
    assert_eq!([w.check("rg-first"), w.beside("rg-second", LOOK)], [0, 3]);
    // The inbox says itself what more waits.
    w.note("And a test.");
    assert_eq!(w.beside("rg-second", BoardCall::Inbox), 0);
}

/// Whatever switches a harness's hooks off, a launch of its own adapter's is told by the replies:
/// nothing the adapter was given is read to tell, and what a project's own files say never could be.
#[tokio::test]
async fn a_launch_whose_hooks_the_person_switched_off_is_told_beside_the_boards_replies() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, _) = seen_runtime(tmp.path(), &["claude", "codex"]);
    let p = project_with_chief(&rt, tmp.path(), "p");
    for (nth, (harness, own)) in [
        ("claude", &["--settings", r#"{"disableAllHooks":true}"#][..]),
        ("codex", &["--disable", "hooks"]),
        ("codex", &["-c", "features.hooks=false"]),
        ("codex", &["-c", "hooks.PostToolUse=[]"]),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("w{nth}");
        let own: Vec<String> = own.iter().map(|&word| word.to_owned()).collect();
        let member = member_on(&rt, &p, &name, MemberRole::Worker, harness, None);
        set_args(&rt, &member, &own);
        let key = routed_task_on(&rt, &p, &member);
        rt.start_pane(&rt.board.ledger().member(member.id).unwrap().unwrap(), key);
        let grant = rt.slots()[&key].live.as_ref().expect("its terminal").grant.clone();
        let say = BoardCall::Say { to: format!("T-{}", key.task.unwrap()), body: "Use tabs.".into(), task_id: None };
        rt.handle(None, Some("p"), None, None, say).unwrap();
        let shown = rt.handle(Some(&grant), Some("p"), None, None, LOOK).unwrap();
        let told = rt.answered(Some(&grant), true, shown);
        assert!(matches!(told, HostResponse::Board { waiting: 1, .. }), "{harness} {own:?}: {told:?}");
        rt.end_pane(key);
    }
}

#[tokio::test]
async fn a_member_on_a_blind_task_is_told_how_many_wait() {
    let w = at_work();
    let task = w.key.task.unwrap();
    w.rt.board.ledger().task_set_blind(task, true).unwrap();
    let said = BoardCall::Say { to: format!("T-{task}"), body: "Use tabs.".into(), task_id: None };
    w.rt.handle(None, Some("p"), None, None, said).unwrap();
    assert_eq!(w.check("rg-first"), 1);
}
