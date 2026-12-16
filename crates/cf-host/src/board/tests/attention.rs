//! A coordinator's attention notes (`ARCH-21`): a failed turn is said as one, keeping what its
//! harness said, and a block as one; a turn its terminal completes later, on the same harness and
//! model, is added to the note as no more than that, once and in place.

use cf_harness::record::{Refusal, Refused};
use cf_ledger::{Message, Party};

use super::*;
use crate::board::watchers::TurnEnd;

const SAID: &str = "API Error: 404 {\"type\":\"error\",\"error\":{\"type\":\"not_found_error\"}}";

/// A board with its Chief and lead `lead1`, each on [`MockHarness`] with its own terminal running.
struct Seats {
    rt: Arc<BoardRuntime>,
    project: cf_ledger::Project,
    chief: cf_ledger::Member,
    lead: cf_ledger::Member,
}

impl Seats {
    fn new(tmp: &Path) -> Self {
        let rt = make_runtime(tmp, Arc::new(ManualClock::at(NOW)));
        let project = project_of(&rt, tmp, "p");
        let chief = member_on(&rt, &project, "chief", MemberRole::Chief, "mock", None, None);
        let lead = member_on(&rt, &project, "lead1", MemberRole::Lead, "mock", None, None);
        let seats = Self { rt, project, chief, lead };
        for seat in [&seats.chief, &seats.lead] {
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

    /// Who is told of `seat`: the person of the Chief, the Chief of a lead.
    fn reader(&self, seat: &cf_ledger::Member) -> Party {
        if seat.role == MemberRole::Lead {
            Party::Member(self.chief.id)
        } else {
            Party::Person
        }
    }

    /// The board's notes to `seat`'s reader, oldest first.
    fn notes(&self, seat: &cf_ledger::Member) -> Vec<Message> {
        let all = self.rt.board.ledger().messages_of(self.project.id).unwrap();
        all.into_iter().filter(|m| m.from == Party::Board && m.to == self.reader(seat)).collect()
    }

    /// What waits unread for `seat`'s reader: what delivery would bring it.
    fn waiting(&self, seat: &cf_ledger::Member) -> Vec<i64> {
        let ledger = self.rt.board.ledger();
        let unread = match self.reader(seat) {
            Party::Member(id) => ledger.unread_for_member(id).unwrap(),
            _ => ledger.unread_for_person(self.project.id).unwrap(),
        };
        unread.iter().map(|m| m.id).collect()
    }

    /// The one note to `seat`'s reader.
    fn alert(&self, seat: &cf_ledger::Member) -> Message {
        let notes = self.notes(seat);
        assert_eq!(notes.len(), 1, "{notes:?}");
        notes.into_iter().next().unwrap()
    }

    /// A turn of `seat`'s terminal `pane` begins, and its harness's error stands: `said`, or a
    /// provider's `refusal`.
    fn turn_errs(&self, seat: &cf_ledger::Member, pane: &str, refusal: Option<Refusal>) {
        let key = PaneKey::own(seat.id);
        self.rt.record_report(key, pane, Some((ProgramState::Working, None)));
        let seq = {
            let mut slots = self.rt.slots();
            let live = slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).unwrap();
            live.telling.status(1, Some(ProgramState::Error));
            live.error_seq
        };
        self.rt.error_stood(key, pane, seq, Some(SAID.to_owned()), (refusal, None));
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

fn quota() -> Refusal {
    Refusal {
        refused: Refused::Usage,
        said: "You've hit your usage limit".to_owned(),
        at_ms: Some(NOW),
        resets_at_ms: None,
    }
}

/// As after the Antigravity 404 (m-3556): a coordinator's turn fails, and it stalls. The note
/// says so, its harness's words kept, to its reader (the person for the Chief, the Chief for a
/// lead). While it waits, going idle, or a Done with no turn under way, adds nothing. Then the
/// person has it continue, and the turn that takes completes: the note says it later completed
/// a turn, and no more, once and in place whether it was read or not. No new note, nothing
/// brought anew to its reader, its reader and read state as they were.
#[tokio::test]
async fn a_stalled_coordinator_that_later_completes_a_turn_is_told_once_on_its_note() {
    for lead in [false, true] {
        for read in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let s = Seats::new(tmp.path());
            let seat = if lead { s.lead.clone() } else { s.chief.clone() };
            let (key, pane) = (PaneKey::own(seat.id), pane_of(&seat));
            let ledger = s.rt.board.ledger();

            s.turn_errs(&seat, &pane, None);
            let alert = s.alert(&seat);
            let expected_reader = if lead { text::Reader::Chief } else { text::Reader::Person };
            let expected_cause = Cause::HarnessError { said: Some(SAID), rested_note: None };
            assert_eq!(
                alert.body,
                text::coordinator_turn_failed_body(seat.role, &seat.name, &expected_cause, false, expected_reader)
            );
            if lead {
                // Non-diagnostic Chief must not receive raw harness error text; Person gets the
                // single technical diagnostic note with `SAID` (`m-4431`).
                assert!(!alert.body.contains(SAID), "Chief must not see harness quote: {}", alert.body);
                let person_notes: Vec<_> = ledger
                    .unread_for_person(s.project.id)
                    .unwrap()
                    .into_iter()
                    .filter(|m| m.from == Party::Board)
                    .collect();
                assert_eq!(person_notes.len(), 1, "{person_notes:?}");
                assert!(person_notes[0].body.contains(&format!("What its harness said:\n> {SAID}\n")));
            } else {
                assert!(alert.body.contains(&format!("What its harness said:\n> {SAID}\n")), "{}", alert.body);
            }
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
            let (all, waiting) = (ledger.messages_of(s.project.id).unwrap().len(), s.waiting(&seat));
            s.turn_completes(&seat, &pane);
            let after = ledger.message(alert.id).unwrap().unwrap();
            let line = text::coordinator_later_turn_line(seat.role, &seat.name);
            assert_eq!(
                line,
                format!("Update: {} later completed a turn.", if lead { "Lead lead1" } else { "The Chief (chief)" })
            );
            assert_eq!(after.body, format!("{}\n{line}", before.body));
            assert_eq!(
                (after.to, after.read_at_ms, after.withheld, after.created_at_ms),
                (before.to, before.read_at_ms, before.withheld, before.created_at_ms)
            );
            assert_eq!(after.to, s.reader(&seat));
            assert_eq!(ledger.messages_of(s.project.id).unwrap().len(), all);
            assert_eq!(s.waiting(&seat), waiting);

            // Said once: another completed turn changes nothing.
            s.turn_completes(&seat, &pane);
            assert_eq!(ledger.message(alert.id).unwrap().unwrap(), after);
            assert_eq!(ledger.messages_of(s.project.id).unwrap().len(), all);
            assert_eq!(s.waiting(&seat), waiting);
        }
    }
}

/// Nothing is added to the note of a coordinator that keeps failing: another error, a provider's
/// refusal (which is said as a block, that it cannot continue), a turn that ended failed or
/// refused, or a turn completed on another harness or model than the one the note was about. A
/// failed turn leaves the note open: a turn completed after it is still added.
#[tokio::test]
async fn a_failure_that_persists_or_a_switch_adds_nothing_to_the_note() {
    for lead in [false, true] {
        let seat_of = |s: &Seats| if lead { s.lead.clone() } else { s.chief.clone() };

        // An error, then another: one note, as it was.
        let tmp = tempfile::tempdir().unwrap();
        let s = Seats::new(tmp.path());
        let (seat, pane) = (seat_of(&s), pane_of(&seat_of(&s)));
        s.turn_errs(&seat, &pane, None);
        let alert = s.alert(&seat);
        s.turn_errs(&seat, &pane, None);
        assert_eq!(s.alert(&seat), alert);

        // An error, then its provider's refusal: the block is told as one, and the failed turn's
        // note stays as it was.
        let tmp = tempfile::tempdir().unwrap();
        let s = Seats::new(tmp.path());
        let (seat, pane) = (seat_of(&s), pane_of(&seat_of(&s)));
        s.turn_errs(&seat, &pane, None);
        let alert = s.alert(&seat);
        s.turn_errs(&seat, &pane, Some(quota()));
        let notes = s.notes(&seat);
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert_eq!(notes[0], alert);
        if lead {
            assert!(notes[1].body.contains("@lead1 cannot continue now."), "{}", notes[1].body);
            assert!(!notes[1].body.contains("quota"), "{}", notes[1].body);
        } else {
            assert!(notes[1].body.contains("cannot continue (quota reached)"), "{}", notes[1].body);
        }

        // An error, then a turn that ended failed: the note as it was, and still open.
        let tmp = tempfile::tempdir().unwrap();
        let s = Seats::new(tmp.path());
        let (seat, pane) = (seat_of(&s), pane_of(&seat_of(&s)));
        s.turn_errs(&seat, &pane, None);
        let alert = s.alert(&seat);
        let mut end = s.turn_ends(&seat, &pane);
        end.failed = true;
        s.rt.turn_ended_as_known(end, None, None, None);
        assert_eq!(s.alert(&seat), alert);
        s.turn_completes(&seat, &pane);
        assert!(s.alert(&seat).body.ends_with(&text::coordinator_later_turn_line(seat.role, &seat.name)));

        // An error, then a turn its provider refused: told as a block, the note as it was.
        let tmp = tempfile::tempdir().unwrap();
        let s = Seats::new(tmp.path());
        let (seat, pane) = (seat_of(&s), pane_of(&seat_of(&s)));
        s.turn_errs(&seat, &pane, None);
        let alert = s.alert(&seat);
        let end = s.turn_ends(&seat, &pane);
        s.rt.turn_ended_as_known(end, Some(quota()), None, None);
        let notes = s.notes(&seat);
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert_eq!(notes[0], alert);
        if lead {
            assert!(notes[1].body.contains("@lead1 cannot continue now."), "{}", notes[1].body);
            assert!(!notes[1].body.contains("quota"), "{}", notes[1].body);
        } else {
            assert!(notes[1].body.contains("cannot continue (quota reached)"), "{}", notes[1].body);
        }

        // An error, then a turn completed on another harness, or on another model.
        for runs in [("claude", None), ("mock", Some("other-model"))] {
            let tmp = tempfile::tempdir().unwrap();
            let s = Seats::new(tmp.path());
            let (seat, pane) = (seat_of(&s), pane_of(&seat_of(&s)));
            s.turn_errs(&seat, &pane, None);
            let alert = s.alert(&seat);
            s.running(&seat, "switched", runs);
            s.turn_completes(&seat, "switched");
            assert_eq!(s.alert(&seat), alert, "{runs:?}");
        }
    }
}
