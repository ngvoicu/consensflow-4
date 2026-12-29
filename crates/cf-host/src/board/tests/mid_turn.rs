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
async fn a_read_begins_it_anew_for_what_still_waits_and_for_what_comes_after() {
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
    // Its inbox gave it only what it had read: it asked, and hears of the next.
    told_by_the_board(later);
    w.note("And one more.");
    assert_eq!(w.check("rg-first"), 0);
    assert!(w.inbox("rg-first").1);
    assert_eq!(w.check("rg-first"), 2);
}

#[tokio::test]
async fn the_chief_and_counsel_are_told_nothing_and_the_person_may_not_ask() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let project = project_of(&rt, tmp.path(), "p");
    for (name, role) in [("chief", MemberRole::Chief), ("counsel", MemberRole::Counsel)] {
        let member = member_on(&rt, &project, name, role, "mock", None);
        let grant = format!("rg-{name}");
        rt.board.ledger().run_grant_issue(&grant, member.id, None, 1, 10_000).unwrap();
        let telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
        let live = dummy_live_pane("pane", &grant, telling);
        let key = PaneKey { member: member.id, task: None };
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
        rt.handle(None, Some("p"), None, None, BoardCall::Say { to: name.into(), body: "Hi.".into(), task_id: None })
            .unwrap();
        assert_eq!(rt.board.waiting_for(member.id, None).unwrap(), 1);
        let told = rt.handle(Some(&grant), Some("p"), None, None, BoardCall::MidTurnCheck).unwrap();
        assert_eq!(told, BoardReply::MidTurn { count: 0, read_role: false }, "{name}");
        let shown = rt.handle(Some(&grant), Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap();
        assert!(matches!(rt.answered(Some(&grant), true, shown), HostResponse::Board { waiting: 0, .. }), "{name}");
    }
    let refused = rt.handle(None, Some("p"), None, None, BoardCall::MidTurnCheck);
    assert!(matches!(refused, Err(BoardError::NotAllowed(_))), "{refused:?}");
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
