//! The notes about one task a member is brought together in one read (`T-415`): given again whole
//! in the same turn, and after a turn the host cut short.

use cf_ledger::Party;
use cf_proto::board::message_label;
use cf_proto::MessageKind;

use super::*;

/// A worker at work on a task of the Chief's, in a turn of its own.
pub(super) struct AtWork {
    pub(super) rt: Arc<BoardRuntime>,
    clock: Arc<ManualClock>,
    project: cf_ledger::Project,
    chief: i64,
    pub(super) key: PaneKey,
    _tmp: tempfile::TempDir,
}

pub(super) fn at_work() -> AtWork {
    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(10_000));
    let rt = make_runtime(tmp.path(), Arc::clone(&clock));
    let project = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &project, "chief", MemberRole::Chief, "mock", None).id;
    let worker = member_on(&rt, &project, "w1", MemberRole::Worker, "mock", None);
    let key = routed_task_on(&rt, &project, &worker);
    let at_work = AtWork { rt, clock, project, chief, key, _tmp: tmp };
    at_work.turn("rg-first");
    at_work
}

impl AtWork {
    /// A turn begins in a terminal of its task, which acts with `grant`.
    pub(super) fn turn(&self, grant: &str) {
        self.clock.advance(1_000);
        let ledger = self.rt.board.ledger();
        if ledger.run_grant_lookup(grant).unwrap().is_none() {
            ledger.run_grant_issue(grant, self.key.member, self.key.task, 1, 10_000).unwrap();
        }
        let mut telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
        telling.status(0, Some(ProgramState::Idle));
        telling.status(0, Some(ProgramState::Working));
        let mut live = dummy_live_pane("w1-pane", grant, telling);
        live.has_read = true;
        let member = ledger.member(self.key.member).unwrap().unwrap();
        live.acked = self.rt.brief_of(&member, self.key).revisions();
        live.turn_began_ms = Some(EpochMs::from_raw(self.rt.board.now()));
        self.rt.slots().insert(self.key, TerminalSlot { live: Some(live), ..Default::default() });
        ledger.turn_began(self.key.member, self.rt.board.now()).unwrap();
    }

    pub(super) fn note(&self, body: &str) -> i64 {
        self.clock.advance(1_000);
        let note = cf_ledger::NewMessage {
            project_id: self.project.id,
            to: Party::Member(self.key.member),
            from: Party::Member(self.chief),
            task_id: self.key.task,
            kind: MessageKind::Note,
            body,
            reply_to: None,
            subject_member_id: None,
        };
        self.rt.board.ledger().message_add(&note, self.rt.board.now()).unwrap().id
    }

    /// What its inbox brings, whether that is given again, and how many wait.
    pub(super) fn inbox(&self, grant: &str) -> (Vec<String>, bool, u32) {
        self.clock.advance(1_000);
        match self.rt.handle(Some(grant), Some("p"), None, None, BoardCall::Inbox).unwrap() {
            BoardReply::Inbox { messages, again, more, .. } => {
                (messages.into_iter().map(|message| message.id).collect(), again, more)
            }
            other => panic!("expected Inbox, got {other:?}"),
        }
    }

    pub(super) fn unread(&self) -> Vec<i64> {
        let unread = self.rt.board.ledger().unread_for_member(self.key.member).unwrap();
        unread.into_iter().map(|message| message.id).collect()
    }
}

fn labels(ids: &[i64]) -> Vec<String> {
    ids.iter().copied().map(message_label).collect()
}

#[tokio::test]
async fn a_worker_reads_the_notes_that_waited_together_and_a_later_one_in_its_next_turn() {
    let w = at_work();
    let together = [w.note("Use tabs."), w.note("No, spaces."), w.note("Two of them.")];
    assert_eq!(w.inbox("rg-first"), (labels(&together), false, 0));
    assert!(w.unread().is_empty());

    // Asked again in the same turn: all of them again, and the one written since still waits.
    let later = w.note("And a test.");
    assert_eq!(w.inbox("rg-first"), (labels(&together), true, 1));
    assert_eq!(w.unread(), [later]);
    // The turn is known by the last of them.
    let turn = w.rt.board.ledger().turn_under_way(w.key.member).unwrap().unwrap();
    assert_eq!(turn.1, Some(together[2]));

    w.turn("rg-first");
    assert_eq!(w.inbox("rg-first"), (labels(&[later]), false, 0));
}

#[tokio::test]
async fn a_turn_the_host_cut_is_brought_every_note_it_had_read_together_once() {
    let w = at_work();
    // Read and acted on in an earlier turn: no part of what was cut.
    w.note("Done with already.");
    w.inbox("rg-first");
    w.turn("rg-first");
    let together = [w.note("Use tabs."), w.note("No, spaces."), w.note("Two of them.")];
    assert_eq!(w.inbox("rg-first"), (labels(&together), false, 0));

    let recover = || lifecycle::recover_cut_turn(&w.rt.board, w.key.member, w.key.task).unwrap();
    assert_eq!(recover(), Some(lifecycle::CutTurnRecovery::Requeued(together[2])));
    assert_eq!(w.unread(), together);
    assert_eq!(recover(), None);

    // The terminal started again reads them as they first came, with what was written since.
    let later = w.note("And a test.");
    w.turn("rg-second");
    let [a, b, c] = together;
    assert_eq!(w.inbox("rg-second"), (labels(&[a, b, c, later]), false, 0));
}

#[tokio::test]
async fn a_cut_turn_names_every_note_it_had_read_together_when_another_message_waits() {
    let w = at_work();
    let together = [w.note("Use tabs."), w.note("No, spaces.")];
    assert_eq!(w.inbox("rg-first"), (labels(&together), false, 0));
    let later = w.note("And a test.");

    let recovered = lifecycle::recover_cut_turn(&w.rt.board, w.key.member, w.key.task).unwrap();
    let [first, second] = together.map(message_label);
    assert_eq!(
        recovered,
        Some(lifecycle::CutTurnRecovery::StandingNotice {
            message_id: together[1],
            notice: format!(
                "Your earlier terminal stopped before finishing its turn on {first} (\"Use tabs.\"), {second} \
                 (\"No, spaces.\"). Check whether anything from {first}, {second} still needs your attention."
            ),
        })
    );
    assert_eq!(w.unread(), [later]);
}
