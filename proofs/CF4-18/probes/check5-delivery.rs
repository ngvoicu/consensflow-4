//! Review of T-9, at fd94abf: N1, O1 and the hanging command, and their neighbours.
//! FAILS marks a test that fails.
#![allow(clippy::unwrap_used)]

use cf_engine::telling::PERSON_QUIET_MS;
use cf_engine::{Hold, Step, Telling, Way};
use cf_proto::ProgramState::{Blocked, Done, Idle, Working};

const TYPED: Way = Way::Typed { enter_after_ms: 300 };
const CODEX: Way = Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 };
const SETTLE: u64 = 500;

fn idle(way: Way) -> Telling {
    let mut t = Telling::new(way, SETTLE, 0);
    t.status(0, Some(Idle));
    t
}

/// FAILS. The harness asks for approval in the middle of a turn (Codex: "y" to run the
/// command; Claude Code: "1" for Yes). The person answers with that one key. It went to the
/// question, not to the prompt; the turn goes on and ends. Since N1 only Enter ends a draft,
/// so the board holds the seat with "you have unsent text in its terminal" over an empty
/// prompt, until the person presses Enter there.
#[test]
fn a_key_that_answers_the_harnesss_own_question_is_not_a_draft() {
    for answer in [&b"y"[..], &b"1"[..]] {
        let mut t = idle(CODEX);
        t.status(1000, Some(Working));
        t.status(2000, Some(Blocked));
        t.keys(3000, answer);
        t.status(3100, Some(Working));
        t.status(9000, Some(Done));
        // A message arrived during the turn.
        let later = 3000 + PERSON_QUIET_MS + 1;
        assert_eq!(t.held(later, Some(1)), None, "answered with {answer:?}");
        assert_eq!(t.next(later, Some(1), false), Step::TypeLine { upto: 1 });
    }
}

/// FAILS. The same for text typed into a screen a command opened: the person filters a list
/// (`/resume`, then "auth" to find a session), and closes it with Esc. The prompt is empty;
/// the board holds the seat for unsent text.
#[test]
fn text_typed_into_a_screen_and_closed_with_esc_is_not_a_draft() {
    let mut t = idle(TYPED);
    t.keys(1000, b"/resume\r");
    t.keys(2000, b"auth");
    t.keys(3000, b"\x1b");
    let later = 3000 + PERSON_QUIET_MS + 1;
    assert_eq!(t.held(later, Some(1)), None);
    assert_eq!(t.next(later, Some(1), false), Step::TypeLine { upto: 1 });
}

/// Passes, and shows O1's line when nothing is left to read: the telling would press its
/// Enter, but the host's `deliver` only steps seats that have something unread, so the line
/// stays in the prompt until the next message comes (then it gets its Enter, not a second
/// line) or the person types behind it.
#[test]
fn a_line_kept_through_a_read_is_entered_with_the_next_message() {
    let mut t = idle(TYPED);
    assert_eq!(t.next(1000, Some(1), false), Step::TypeLine { upto: 1 });
    t.line_typed(1000, 1);
    t.status(1100, Some(Working));
    t.read();
    t.status(3000, Some(Done));
    // Nothing unread: the host does not ask. Asked, the telling would press Enter anyway.
    assert_eq!(t.next(4000, None, false), Step::PressEnter);
    // Message 2, much later: its Enter, not a second line.
    assert_eq!(t.next(600_000, Some(2), false), Step::PressEnter);
}

/// FAILS, narrow. `unsure` is cleared by a turn and by the end of its door's wait, not by a
/// read. A read with no `Working` seen (the watcher lagged and saw only the end) leaves it
/// set, and a later hand-in that ended well and started no turn in time switches the
/// command off for the session.
#[test]
fn a_read_ends_the_doubt_about_a_command_stopped_at_its_limit() {
    let mut t = idle(CODEX);
    t.session("thread-1");
    assert!(matches!(t.next(1000, Some(1), false), Step::Run { .. }));
    t.handed_in_unsure(6000, 1);
    // The queued line was taken: the agent read. Its Working was not seen; Done was.
    t.read();
    t.status(9000, Some(Done));
    assert!(matches!(t.next(20_000, Some(2), false), Step::Run { .. }));
    t.handed_in(20_100, 2);
    // Codex is slow to pick this one up; the wait runs out.
    assert_eq!(t.next(50_100, Some(2), false), Step::TypeLine { upto: 2 });
    t.line_typed(50_100, 2);
    t.enter_pressed(50_400);
    t.status(50_500, Some(Working));
    t.read();
    t.status(55_000, Some(Done));
    // The command ended well every time it was run: it is still used.
    assert!(
        matches!(t.next(100_000, Some(3), false), Step::Run { .. }),
        "switched off by a doubt a read had ended"
    );
}

/// Passes: a command stopped at its limit whose line is picked up later than the wait is
/// switched off for the session, and the message is typed as well as queued.
#[test]
fn a_queued_line_picked_up_after_the_wait_is_also_typed_and_the_command_is_off() {
    let mut t = idle(CODEX);
    t.session("thread-1");
    assert!(matches!(t.next(1000, Some(1), false), Step::Run { .. }));
    t.handed_in_unsure(6000, 1);
    assert_eq!(t.next(36_000, Some(1), false), Step::TypeLine { upto: 1 });
    t.line_typed(36_000, 1);
    t.enter_pressed(36_300);
    t.status(36_400, Some(Working));
    t.read();
    t.status(40_000, Some(Done));
    assert_eq!(t.next(100_000, Some(2), false), Step::TypeLine { upto: 2 });
}
