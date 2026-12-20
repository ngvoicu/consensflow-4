//! A coordinator's attention notes (`ARCH-21`): a failed turn is said as one, keeping what its
//! harness said, and a block as one; a turn its terminal completes later, on the same harness and
//! model, is added to the note as no more than that, once and in place.

use cf_ledger::{Message, Party};

use super::*;
use crate::board::watchers::TurnEnd;

const SAID: &str = "API Error: 404 {\"type\":\"error\",\"error\":{\"type\":\"not_found_error\"}}";

/// A board with its Chief and counsel `counsel1`, each on [`MockHarness`] with its own terminal running.
struct Seats {
    rt: Arc<BoardRuntime>,
    project: cf_ledger::Project,
    chief: cf_ledger::Member,
    counsel: cf_ledger::Member,
}

impl Seats {
    fn new(tmp: &Path) -> Self {
        let rt = make_runtime(tmp, Arc::new(ManualClock::at(NOW)));
        let project = project_of(&rt, tmp, "p");
        let chief = member_on(&rt, &project, "chief", MemberRole::Chief, "mock", None);
        let counsel = member_on(&rt, &project, "counsel1", MemberRole::Counsel, "mock", None);
        let seats = Self { rt, project, chief, counsel };
        for seat in [&seats.chief, &seats.counsel] {
            seats.running(seat, &pane_of(seat), ("mock", None));
        }
        seats
    }

    /// `seat`'s terminal is `pane` now, started on `runs` (a harness and its model), and has read.
    fn running(&self, seat: &cf_ledger::Member, pane: &str, (harness, model): (&str, Option<&str>)) {
        let grant = format!("rg-{pane}");
        self.rt.board.ledger().run_grant_issue(&grant, seat.id, None, 1, NOW).unwrap();
        let telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0);
        let mut live = dummy_live_pane(pane, &grant, telling);
        live.has_read = true;
        live.started_on.0 = harness.to_owned();
        live.started_on.1.model = model.map(str::to_owned);
        self.rt.slots().entry(PaneKey::own(seat.id)).or_default().live = Some(live);
    }

    fn waiting(&self) -> Vec<i64> {
        self.rt.board.ledger().unread_for_person(self.project.id).unwrap().iter().map(|m| m.id).collect()
    }

    /// The one note to `seat`'s reader.
    fn alert(&self) -> Message {
        let notes: Vec<_> = self
            .rt
            .board
            .ledger()
            .messages_of(self.project.id)
            .unwrap()
            .into_iter()
            .filter(|m| m.from == Party::Board && m.to == Party::Person)
            .collect();
        assert_eq!(notes.len(), 1, "{notes:?}");
        notes.into_iter().next().unwrap()
    }

    /// A turn of `seat`'s terminal `pane` begins, and its harness's error stands: `said`, as reported by the harness.
    fn turn_errs(&self, seat: &cf_ledger::Member, pane: &str) {
        let key = PaneKey::own(seat.id);
        self.rt.record_report(key, pane, Some((ProgramState::Working, None)));
        let seq = {
            let mut slots = self.rt.slots();
            let live = slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).unwrap();
            live.telling.status(1, Some(ProgramState::Error));
            live.error_seq
        };
        self.rt.error_stood(key, pane, seq, Some(SAID.to_owned()), (None, None));
    }

    /// A turn of `seat`'s terminal `pane` begins, and its harness reports it done.
    fn turn_ends(&self, seat: &cf_ledger::Member, pane: &str) -> TurnEnd {
        let key = PaneKey::own(seat.id);
        self.rt.record_report(key, pane, Some((ProgramState::Working, None)));
        self.rt.record_report(key, pane, Some((ProgramState::Done, None))).expect("a turn's end")
    }

    /// A turn of `seat`'s terminal `pane` begins and completes, neither refused nor failed.
    fn turn_completes(&self, seat: &cf_ledger::Member, pane: &str) {
        let end = self.turn_ends(seat, pane);
        assert!(!end.failed);
        self.rt.turn_ended_as_known(end, None, None, None);
    }
}

fn pane_of(seat: &cf_ledger::Member) -> String {
    format!("{}-1", seat.name)
}

/// As after the Antigravity 404 (m-3556): a coordinator's turn fails, and it stalls. The note
/// tells the person. Going idle or receiving Done with no turn under way adds nothing. Then the
/// person has it continue, and the turn that takes completes: the note says it later completed
/// a turn, and no more, once and in place whether it was read or not. No new note, nothing
/// brought anew to its reader, its reader and read state as they were.
#[tokio::test]
async fn a_stalled_coordinator_that_later_completes_a_turn_is_told_once_on_its_note() {
    for counsel in [false, true] {
        for read in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let s = Seats::new(tmp.path());
            let seat = if counsel { s.counsel.clone() } else { s.chief.clone() };
            let (key, pane) = (PaneKey::own(seat.id), pane_of(&seat));
            let ledger = s.rt.board.ledger();

            s.turn_errs(&seat, &pane);
            let alert = s.alert();
            let expected_cause = Cause::HarnessError { said: Some(SAID), rested_note: None };
            assert_eq!(alert.body, text::coordinator_turn_failed_body(seat.role, &seat.name, &expected_cause));
            assert!(alert.body.contains(&format!("What its harness said:\n> {SAID}\n")), "{}", alert.body);
            assert!(alert.body.contains("its work may be stalled"), "{}", alert.body);
            assert!(!alert.body.contains("cannot continue"), "{}", alert.body);
            if read {
                ledger.mark_read(&[alert.id], NOW + 1).unwrap();
            }
            let before = ledger.message(alert.id).unwrap().unwrap();

            // Stalled: its harness reports idle, then done with no turn under way. No turn
            // completed, and the note is as it was.
            assert!(s.rt.record_report(key, &pane, Some((ProgramState::Idle, None))).is_none());
            assert!(s.rt.record_report(key, &pane, Some((ProgramState::Done, None))).is_none());
            assert_eq!(ledger.message(alert.id).unwrap().unwrap(), before);

            // The person types "continue" in its terminal, and that turn completes.
            let (all, waiting) = (ledger.messages_of(s.project.id).unwrap().len(), s.waiting());
            s.turn_completes(&seat, &pane);
            let after = ledger.message(alert.id).unwrap().unwrap();
            let line = text::coordinator_later_turn_line(seat.role, &seat.name);
            assert_eq!(
                line,
                format!(
                    "Update: {} later completed a turn.",
                    if counsel { "Counsel counsel1" } else { "The Chief (chief)" }
                )
            );
            assert_eq!(after.body, format!("{}\n{line}", before.body));
            assert_eq!(
                (after.to, after.read_at_ms, after.withheld, after.created_at_ms),
                (before.to, before.read_at_ms, before.withheld, before.created_at_ms)
            );
            assert_eq!(after.to, Party::Person);
            assert_eq!(ledger.messages_of(s.project.id).unwrap().len(), all);
            assert_eq!(s.waiting(), waiting);

            // Said once: another completed turn changes nothing.
            s.turn_completes(&seat, &pane);
            assert_eq!(ledger.message(alert.id).unwrap().unwrap(), after);
            assert_eq!(ledger.messages_of(s.project.id).unwrap().len(), all);
            assert_eq!(s.waiting(), waiting);
        }
    }
}

/// Nothing is added to the note of a coordinator that keeps failing: another error, a provider's
/// refusal (which is said as a block, that it cannot continue), a turn that ended failed or
/// refused, or a turn completed on another harness or model than the one the note was about. A
/// failed turn leaves the note open: a turn completed after it is still added.
#[tokio::test]
async fn a_failure_that_persists_or_a_switch_adds_nothing_to_the_note() {
    for counsel in [false, true] {
        let seat_of = |s: &Seats| if counsel { s.counsel.clone() } else { s.chief.clone() };

        // An error, then another: one note, as it was.
        let tmp = tempfile::tempdir().unwrap();
        let s = Seats::new(tmp.path());
        let (seat, pane) = (seat_of(&s), pane_of(&seat_of(&s)));
        s.turn_errs(&seat, &pane);
        let alert = s.alert();
        s.turn_errs(&seat, &pane);
        assert_eq!(s.alert(), alert);

        // An error, then a turn that ended failed: the note as it was, and still open.
        let tmp = tempfile::tempdir().unwrap();
        let s = Seats::new(tmp.path());
        let (seat, pane) = (seat_of(&s), pane_of(&seat_of(&s)));
        s.turn_errs(&seat, &pane);
        let alert = s.alert();
        let mut end = s.turn_ends(&seat, &pane);
        end.failed = true;
        s.rt.turn_ended_as_known(end, None, None, None);
        assert_eq!(s.alert(), alert);
        s.turn_completes(&seat, &pane);
        assert!(s.alert().body.ends_with(&text::coordinator_later_turn_line(seat.role, &seat.name)));

        // An error, then a turn completed on another harness, or on another model.
        for runs in [("claude", None), ("mock", Some("other-model"))] {
            let tmp = tempfile::tempdir().unwrap();
            let s = Seats::new(tmp.path());
            let (seat, pane) = (seat_of(&s), pane_of(&seat_of(&s)));
            s.turn_errs(&seat, &pane);
            let alert = s.alert();
            s.running(&seat, "switched", runs);
            s.turn_completes(&seat, "switched");
            assert_eq!(s.alert(), alert, "{runs:?}");
        }
    }
}

/// Use a terminal with an issued grant for both the Error and Done paths.
/// Blocking ends this run and leaves the earlier error's note intact.
#[cfg(unix)]
#[tokio::test]
async fn manual_recovery_after_a_failed_turn_sends_a_separate_notice_without_updating_the_first() {
    for role in [MemberRole::Chief, MemberRole::Counsel] {
        for done in [false, true] {
            let e = teardown::Ends::new(role);
            let ledger = e.rt.board.ledger();
            ledger.project_auto_quota_recovery(e.project.id, false).unwrap();
            let pane = e.pane(e.key);
            let notes = || ledger.unread_for_person(e.project.id).unwrap();
            let seq = e.live(e.key, |live| {
                live.telling.status(0, Some(ProgramState::Working));
                live.telling.status(1, Some(ProgramState::Error));
                live.error_seq
            });
            e.rt.error_stood(e.key, &pane.id, seq, Some(SAID.into()), (None, None));
            let original = notes();
            assert_eq!(original.len(), 1);
            let quota =
                cf_harness::record::Refusal { resets_at_ms: None, ..refusal(cf_harness::record::Refused::Usage) };
            e.rt.record_report(e.key, &pane.id, Some((ProgramState::Working, None)));
            if done {
                let end = e.rt.record_report(e.key, &pane.id, Some((ProgramState::Done, None))).unwrap();
                e.rt.turn_ended_as_known(end, Some(quota), None, None);
            } else {
                let seq = e.live(e.key, |live| {
                    live.telling.status(2, Some(ProgramState::Error));
                    live.error_seq
                });
                e.rt.error_stood(e.key, &pane.id, seq, None, (Some(quota), None));
            }
            pane.assert_ended();
            let after = notes();
            assert_eq!(after.len(), 2, "{after:?}");
            assert_eq!(after[0], original[0]);
            assert!(after[1].body.contains("cannot continue (quota reached)"));
        }
    }
}
