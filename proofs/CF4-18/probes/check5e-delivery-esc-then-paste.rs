//! Review of T-14: the paste fix in `unsent.rs` and what it touches. FAILS marks a test
//! that asserts what should happen and does not.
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

/// The question is answered with Esc ("No"), and the turn ends. The person then pastes an
/// error log into the prompt, as xterm.js sends a paste: lines joined by \r, the copied
/// block ending in a line end. They leave it there to write more.
fn esc_to_the_question_then_a_paste(t: &mut Telling) -> u64 {
    t.status(1000, Some(Working));
    t.status(2000, Some(Blocked));
    t.keys(3000, b"\x1b");
    t.status(3030, Some(Done));
    t.keys(5000, b"\x1b[200~error: build failed\rat src/main.rs:12\r\x1b[201~");
    5000 + PERSON_QUIET_MS + 1
}

/// FAILS at 36b26e7, passes at 5e30474. The Esc that went to the question leaves the draft
/// waiting for the rest of a sequence, so it eats the ESC that opens the paste. The paste is
/// not seen as one; each \r in it is taken for Enter; the draft is empty. The board types its
/// line behind the pasted log and its Enter sends both.
#[test]
fn a_paste_after_esc_to_a_question_is_a_draft() {
    let mut t = idle(TYPED);
    let later = esc_to_the_question_then_a_paste(&mut t);
    assert_eq!(t.held(later, Some(1)), Some(Hold::UnsentInput));
    assert_eq!(t.next(later, Some(1), false), Step::Nothing, "the board would send the paste");
}

/// FAILS at both. The same with Esc pressed into the prompt to stop a turn: this way in
/// was there before the change.
#[test]
fn a_paste_after_esc_that_stopped_a_turn_is_a_draft() {
    let mut t = idle(TYPED);
    t.status(1000, Some(Working));
    t.keys(3000, b"\x1b");
    t.status(3030, Some(Done));
    t.keys(5000, b"\x1b[200~error: build failed\rat src/main.rs:12\r\x1b[201~");
    let later = 5000 + PERSON_QUIET_MS + 1;
    assert_eq!(t.held(later, Some(1)), Some(Hold::UnsentInput));
}

/// FAILS at 36b26e7, passes at 5e30474. A short reply typed after Esc to a question: its
/// first key is eaten as Alt+key, and "O" opens a three-byte sequence that eats the next.
#[test]
fn a_short_draft_after_esc_to_a_question_is_a_draft() {
    for reply in [&b"ok"[..], &b"OK"[..]] {
        let mut t = idle(TYPED);
        t.status(1000, Some(Working));
        t.status(2000, Some(Blocked));
        t.keys(3000, b"\x1b");
        t.status(3030, Some(Done));
        for (i, key) in reply.iter().enumerate() {
            t.keys(5000 + i as u64 * 100, std::slice::from_ref(key));
        }
        let later = 6000 + PERSON_QUIET_MS;
        assert_eq!(t.held(later, Some(1)), Some(Hold::UnsentInput), "{:?}", String::from_utf8_lossy(reply));
    }
}
