//! `m-4347`: agy 1.5.32 ends a turn that wrote an artifact in `blocked`/`permission`/"Approve plan"
//! at its open prompt, whatever its review setting, and starts a conversation taken up in it there.
//! Where its launch says that block waits on nobody (`passive_permission_block`, agy under
//! `always-proceed`), the board takes it for the end of the turn it ended, or out of a turn for an
//! idle prompt: in what it hears ([`BoardRuntime::heard`]) and in what it shows
//! (`terminal_shown`) alike. Nothing is typed for it, and no other block is taken for it.

use cf_base::time::ManualClock;
use cf_proto::{BlockedKind, Osc7501Record};

use super::*;

const APPROVE_PLAN: &str = "Approve plan";

fn report(state: ProgramState, kind: Option<BlockedKind>, msg: Option<&str>) -> Osc7501Record {
    Osc7501Record {
        state,
        kind,
        app: Some("antigravity".to_owned()),
        id: None,
        progress: None,
        msg: msg.map(str::to_owned),
        blocked_seq: None,
    }
}

fn approve_plan() -> Osc7501Record {
    report(ProgramState::Blocked, Some(BlockedKind::Permission), Some(APPROVE_PLAN))
}

/// The blocks a harness reports that wait on the person, as agy 1.5.32 says them (its
/// `termstatus.Derive`), and two that are "Approve plan" only in their words.
fn real_blocks() -> Vec<Osc7501Record> {
    let (permission, question, auth) =
        (Some(BlockedKind::Permission), Some(BlockedKind::Question), Some(BlockedKind::Auth));
    vec![
        report(ProgramState::Blocked, permission, Some("Approve bash: rm -rf")),
        report(ProgramState::Blocked, permission, Some("Approve subagent action")),
        report(ProgramState::Blocked, permission, Some("Trust this folder?")),
        report(ProgramState::Blocked, permission, Some("approve plan")),
        report(ProgramState::Blocked, permission, None),
        report(ProgramState::Blocked, question, Some("Answer question")),
        report(ProgramState::Blocked, question, Some(APPROVE_PLAN)),
        report(ProgramState::Blocked, auth, Some("Sign in required")),
        report(ProgramState::Blocked, auth, Some(APPROVE_PLAN)),
        report(ProgramState::Blocked, None, Some(APPROVE_PLAN)),
    ]
}

/// One worker's task terminal on a real pane that reads nothing, its harness's reports injected
/// as they would come, its block that waits on nobody as its launch says.
struct Terminal {
    rt: Arc<BoardRuntime>,
    key: PaneKey,
    pane_id: String,
    pane: Arc<PaneHandle>,
    _tmp: tempfile::TempDir,
}

impl Terminal {
    fn new(passive: Option<&'static str>) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
        let p = project_with_chief(&rt, tmp.path(), "p");
        let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
        let key = routed_task_on(&rt, &p, &worker);
        let note = cf_ledger::NewMessage {
            project_id: p.id,
            to: Party::Member(worker.id),
            from: Party::Person,
            task_id: key.task,
            kind: cf_proto::MessageKind::Note,
            body: "next",
            reply_to: None,
            subject_member_id: None,
        };
        rt.board.ledger().message_add(&note, 1).unwrap();
        let mut cfg = PaneConfig::new("/bin/cat", tmp.path().to_string_lossy().into_owned());
        cfg.inherit = Some(Vec::new());
        let pane_id = rt.panes.spawn(cfg).unwrap();
        let pane = rt.panes.get(&pane_id).unwrap();
        let mut live = dummy_live_pane(&pane_id, "rg-w1", Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0));
        live.passive_permission_block = passive;
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
        Self { rt, key, pane_id, pane, _tmp: tmp }
    }

    /// Its harness reports `root`: the pane says it, and the board hears what the pane says, as
    /// its watcher does.
    async fn reports(&self, root: Osc7501Record) {
        self.pane.inject_fallback_status(root);
        let snap = self.pane.snapshot();
        self.rt.heard(self.key, &self.pane_id, &self.pane, snap.root_status, &snap.sub_statuses).await;
    }

    fn live<T>(&self, f: impl FnOnce(&LivePane) -> T) -> T {
        f(self.rt.slots()[&self.key].live.as_ref().unwrap())
    }

    /// Why nothing is typed to it now, with the message it is brought next.
    fn held(&self) -> Option<cf_engine::Hold> {
        let newest = self.rt.next_unread(self.key);
        assert!(newest.is_some(), "a message waits for it");
        self.live(|live| live.telling.held(self.rt.uptime_ms().as_u64(), newest))
    }

    /// What the board shows of it, to the person: the member's status and its terminal's.
    fn shown(&self) -> (Option<Osc7501Record>, Option<Osc7501Record>) {
        let BoardReply::Board { board } =
            self.rt.handle(None, Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap()
        else {
            panic!("expected Board")
        };
        let member = board.members.into_iter().find(|member| member.name == "w1").unwrap();
        (member.status, member.terminals.into_iter().find_map(|terminal| terminal.status))
    }

    /// The board's own look at the record as each turn ends is over.
    async fn turn_end_checked(&self) {
        for _ in 0..500 {
            if !self.live(|live| live.refusal_check) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the turn's end was not looked at");
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.pane.kill();
    }
}

/// Every block of a harness's, as `passive_block_taken` takes it: only the block its launch names,
/// a permission block in those words exactly, is taken for the end of a turn or an idle prompt,
/// whose kind, words and wait are gone; the same wait taken before is taken alike, a new one
/// afresh; everything else is as reported.
#[test]
fn only_the_named_permission_block_is_taken_for_a_turns_end_or_an_idle_prompt() {
    let mut blocked = approve_plan();
    blocked.blocked_seq = Some(3);
    let as_taken = |state| Osc7501Record { state, kind: None, msg: None, blocked_seq: None, ..blocked.clone() };
    for (in_turn, state) in [(true, ProgramState::Done), (false, ProgramState::Idle)] {
        let taken = passive_block_taken(blocked.clone(), Some(APPROVE_PLAN), None, in_turn);
        assert_eq!(taken, as_taken(state));
        // The same wait, taken before, whether a turn is under way now or not.
        for before in [ProgramState::Done, ProgramState::Idle] {
            let again = passive_block_taken(blocked.clone(), Some(APPROVE_PLAN), Some((Some(3), before)), in_turn);
            assert_eq!(again, as_taken(before));
            // Another wait is taken afresh.
            let other = passive_block_taken(blocked.clone(), Some(APPROVE_PLAN), Some((Some(2), before)), in_turn);
            assert_eq!(other, as_taken(state));
        }
        // Where its launch names none, or another, it is a block.
        assert_eq!(passive_block_taken(blocked.clone(), None, None, in_turn), blocked);
        assert_eq!(passive_block_taken(blocked.clone(), Some("Approve plan?"), None, in_turn), blocked);
        for root in real_blocks() {
            assert_eq!(passive_block_taken(root.clone(), Some(APPROVE_PLAN), None, in_turn), root);
            let before = Some((None, ProgramState::Done));
            assert_eq!(passive_block_taken(root.clone(), Some(APPROVE_PLAN), before, in_turn), root);
        }
        for state in [ProgramState::Working, ProgramState::Idle, ProgramState::Done, ProgramState::Error] {
            let root = report(state, None, Some(APPROVE_PLAN));
            assert_eq!(passive_block_taken(root.clone(), Some(APPROVE_PLAN), None, in_turn), root);
        }
    }
}

/// A turn that wrote an artifact ends in "Approve plan": under `always-proceed` that is its end.
/// No note of a block is timed, the board shows no block, and the message that waits is typed,
/// once: the same wait heard again (a lagged read) is that end still, and no second one.
#[cfg(unix)]
#[tokio::test]
async fn under_always_proceed_approve_plan_ends_the_turn_and_the_next_message_is_typed_once() {
    let t = Terminal::new(Some(APPROVE_PLAN));
    t.reports(report(ProgramState::Idle, None, None)).await;
    t.reports(report(ProgramState::Working, None, Some("Create Implementation Plan Artifact"))).await;
    assert!(t.live(|live| live.telling.in_turn()));

    t.reports(approve_plan()).await;
    assert_eq!(t.pane.snapshot().root_status.map(|root| root.state), Some(ProgramState::Blocked));
    t.live(|live| {
        assert_eq!(live.telling.state(), Some(ProgramState::Done));
        assert!(!live.telling.in_turn());
        assert_eq!(live.blocked_state, None, "no note of a block is timed");
        // The board's own look at its record, as at any turn's end.
        assert!(live.refusal_check);
    });
    // Shown as it was heard: the turn's end, no block.
    let (member, terminal) = t.shown();
    for status in [member, terminal] {
        let status = status.expect("a status");
        assert_eq!((status.state, status.kind, status.msg), (ProgramState::Done, None, None));
    }
    t.turn_end_checked().await;
    assert_eq!(t.held(), None);
    let next = t.rt.next_unread(t.key);
    assert_eq!(t.live(|live| live.telling.told()), (None, 0));
    t.rt.step(t.key);
    assert_eq!(t.live(|live| live.telling.told()), (next, 0));

    t.reports(approve_plan()).await;
    t.live(|live| {
        assert_eq!(live.telling.state(), Some(ProgramState::Done));
        assert!(!live.refusal_check, "no second end of the turn");
        assert_eq!(live.blocked_state, None);
    });
    t.rt.step(t.key);
    t.rt.step(t.key);
    assert_eq!(t.live(|live| live.telling.told()), (next, 0), "typed once");
}

/// T-1440: the person opens the artifact's review (`/artifact`) at the turn's end. The same wait
/// reported again (a sub-status of its changed) is that end still, not an idle prompt made up for
/// it: the screen they opened stays open, and nothing of the board's is typed into it, however
/// long they leave it alone.
#[cfg(unix)]
#[tokio::test]
async fn the_same_wait_reported_again_leaves_the_review_the_person_opened_open() {
    let t = Terminal::new(Some(APPROVE_PLAN));
    t.reports(report(ProgramState::Idle, None, None)).await;
    t.reports(report(ProgramState::Working, None, None)).await;
    t.reports(approve_plan()).await;
    t.turn_end_checked().await;
    let wait = t.pane.snapshot().root_status.and_then(|root| root.blocked_seq);
    assert!(wait.is_some());

    let at = t.rt.uptime_ms().as_u64();
    for keys in [&b"/artifact"[..], b"\r"] {
        t.rt.write_person_input_at(&t.pane_id, keys, || UptimeMs(at)).unwrap();
    }
    let mut sub = report(ProgramState::Working, None, Some("subagent"));
    sub.id = Some("sub-1".to_owned());
    assert!(t.pane.inject_fallback_status(sub));
    let snap = t.pane.snapshot();
    assert_eq!(snap.root_status.as_ref().and_then(|root| root.blocked_seq), wait, "the same wait");
    t.rt.heard(t.key, &t.pane_id, &t.pane, snap.root_status, &snap.sub_statuses).await;

    let later = at + cf_engine::telling::PERSON_QUIET_MS + 1;
    let next = t.rt.next_unread(t.key);
    t.rt.step_at(t.key, || UptimeMs(later));
    t.rt.step_at(t.key, || UptimeMs(later + 1_000));
    t.live(|live| {
        assert_eq!(live.telling.told(), (None, 0), "nothing typed");
        assert!(!live.telling.line_waits_for_enter());
        assert_eq!(live.telling.held(later + 1_000, next), Some(cf_engine::Hold::ScreenOpen));
        assert_eq!(live.telling.state(), Some(ProgramState::Done));
    });
}

/// A conversation taken up (`--conversation`) starts at "Approve plan", and reports no idle: under
/// `always-proceed` it is at its idle prompt, and no longer starting.
#[cfg(unix)]
#[tokio::test]
async fn a_conversation_taken_up_at_approve_plan_is_at_its_idle_prompt() {
    let t = Terminal::new(Some(APPROVE_PLAN));
    assert_eq!(t.held(), Some(cf_engine::Hold::Starting));
    t.reports(report(ProgramState::Blocked, Some(BlockedKind::Auth), Some("Sign in required"))).await;
    assert_eq!(t.held(), Some(cf_engine::Hold::Starting));

    t.reports(approve_plan()).await;
    t.live(|live| {
        assert_eq!(live.telling.state(), Some(ProgramState::Idle));
        assert!(live.telling.idle_seen());
        assert!(!live.telling.in_turn() && !live.refusal_check);
        assert_eq!(live.blocked_state, None);
    });
    assert_eq!(t.held(), None);
    let (member, terminal) = t.shown();
    for status in [member, terminal] {
        let status = status.expect("a status");
        assert_eq!((status.state, status.kind, status.msg), (ProgramState::Idle, None, None));
    }
}

/// Where its review waits (`asks-for-review`, `agent-decides`, set by the member or the person),
/// its launch names no block: "Approve plan" is a block, in a turn and as it starts, with its
/// note timed, and the board shows it.
#[cfg(unix)]
#[tokio::test]
async fn where_its_review_waits_approve_plan_is_a_block() {
    let t = Terminal::new(None);
    t.reports(approve_plan()).await;
    assert_eq!(t.held(), Some(cf_engine::Hold::Starting));
    t.reports(report(ProgramState::Idle, None, None)).await;
    t.reports(report(ProgramState::Working, None, None)).await;
    t.reports(approve_plan()).await;
    let wait_seq = t.pane.snapshot().root_status.and_then(|r| r.blocked_seq);
    t.live(|live| {
        assert_eq!(live.telling.state(), Some(ProgramState::Blocked));
        assert!(live.telling.in_turn());
        assert_eq!(
            live.blocked_state,
            Some(RootBlocked {
                kind: Some(BlockedKind::Permission),
                msg: Some(APPROVE_PLAN.to_owned()),
                wait_seq,
                notified: false,
            })
        );
    });
    assert_eq!(t.held(), Some(cf_engine::Hold::Blocked));
    let (member, terminal) = t.shown();
    for status in [member, terminal] {
        let status = status.expect("a status");
        assert_eq!(
            (status.state, status.kind, status.msg.as_deref()),
            (ProgramState::Blocked, Some(BlockedKind::Permission), Some(APPROVE_PLAN))
        );
    }
}

/// Under `always-proceed`, every other block (a tool's, a sub-agent's, the folder's trust, a
/// question, a sign-in) is a block, in a turn as it starts: heard, timed and shown as reported.
#[cfg(unix)]
#[tokio::test]
async fn under_always_proceed_no_other_block_is_taken_for_approve_plan() {
    for root in real_blocks() {
        for in_turn in [false, true] {
            let t = Terminal::new(Some(APPROVE_PLAN));
            if in_turn {
                t.reports(report(ProgramState::Idle, None, None)).await;
                t.reports(report(ProgramState::Working, None, None)).await;
            }
            t.reports(root.clone()).await;
            t.live(|live| {
                assert_eq!(live.telling.state(), Some(ProgramState::Blocked), "{root:?}");
                assert_eq!(live.telling.in_turn(), in_turn, "{root:?}");
                assert!(!live.refusal_check, "{root:?}");
                // A sign-in has its own note; every other block's is timed.
                let wait_seq = t.pane.snapshot().root_status.and_then(|r| r.blocked_seq);
                let timed = (root.kind != Some(BlockedKind::Auth)).then(|| RootBlocked {
                    kind: root.kind,
                    msg: root.msg.clone(),
                    wait_seq,
                    notified: false,
                });
                assert_eq!(live.blocked_state, timed, "{root:?}");
            });
            let (_, terminal) = t.shown();
            let terminal = terminal.expect("a status");
            assert_eq!((terminal.state, terminal.kind, terminal.msg), (root.state, root.kind, root.msg.clone()));
        }
    }
}
