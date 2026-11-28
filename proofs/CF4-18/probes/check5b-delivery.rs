//! Review of T-11, at 5e30474: the B1 fix and what it touches. Each test shows what the
//! board does now; "FAILS" marks one that asserts what it should do and does not.
#![allow(clippy::unwrap_used)]

use cf_engine::telling::PERSON_QUIET_MS;
use cf_engine::{Hold, Step, Telling, Way};
use cf_proto::ProgramState::{Blocked, Done, Idle, Working};

const TYPED: Way = Way::Typed { enter_after_ms: 300 };
const SETTLE: u64 = 500;

fn idle(way: Way) -> Telling {
    let mut t = Telling::new(way, SETTLE, 0);
    t.status(0, Some(Idle));
    t
}

/// Shows the case the fix rests on. If a harness keeps reporting `Blocked` for a while after
/// its question has closed (until the approved command has run, say), what the person types
/// into the prompt in that while is not counted. Left unsent, it gets the board's line typed
/// behind it, and the board's Enter sends it: N1 again. Whether any of the six does this is
/// not in the repository; this is what the board would do.
#[test]
fn keys_typed_into_the_prompt_while_blocked_is_still_reported_are_uncounted() {
    let mut t = idle(TYPED);
    t.status(1000, Some(Working));
    t.status(2000, Some(Blocked));
    t.keys(3000, b"1"); // answers the question; the dialog closes
    t.keys(4000, b"next, also check the tests"); // into the prompt, report not yet changed
    t.status(20_000, Some(Working)); // the harness reports work only now
    t.status(30_000, Some(Done));
    let later = 30_000 + SETTLE + 1;
    assert_eq!(t.held(later, Some(1)), None);
    assert_eq!(t.next(later, Some(1), false), Step::TypeLine { upto: 1 });
}

/// Shows the other side of the report: a key that answers the question before its `Blocked`
/// report has reached the board is counted, as at fd94abf (B1 for that key).
#[test]
fn a_key_that_beats_the_blocked_report_is_still_a_draft() {
    let mut t = idle(TYPED);
    t.status(1000, Some(Working));
    t.keys(2000, b"y");
    t.status(2010, Some(Blocked));
    t.status(2100, Some(Working));
    t.status(9000, Some(Done));
    let later = 2000 + PERSON_QUIET_MS + 1;
    assert_eq!(t.held(later, Some(1)), Some(Hold::UnsentInput));
}

/// FAILS, narrow. A paste into the prompt that the question interrupts: its start is fed, its
/// end comes while `Blocked` and is not. The draft then believes a paste is still open, so
/// every later Enter of the person's counts as a new line in it, and the way out the reason
/// gives ("send it, or clear it and press Enter there") never works.
#[test]
fn a_paste_cut_by_the_question_does_not_leave_the_draft_in_a_paste_for_good() {
    let mut t = idle(TYPED);
    t.status(1000, Some(Working));
    t.keys(2000, b"\x1b[200~some pasted text");
    t.status(2001, Some(Blocked));
    t.keys(2002, b"\x1b[201~");
    t.status(3000, Some(Working));
    t.status(9000, Some(Done));
    // The person sends what is in the prompt, and later presses Enter on an empty one.
    t.keys(20_000, b"\r");
    t.keys(21_000, b"\r");
    let later = 21_000 + PERSON_QUIET_MS + 1;
    assert_eq!(t.held(later, Some(1)), None, "held for unsent text that Enter cannot clear");
}
