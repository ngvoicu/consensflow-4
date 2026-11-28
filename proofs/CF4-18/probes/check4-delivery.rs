//! Review of T-7, at c02f420: did a fix break its neighbour. FAILS marks a test that fails.
#![allow(clippy::unwrap_used)]

use cf_engine::telling::PERSON_QUIET_MS;
use cf_engine::{Hold, Step, Telling, Way};
use cf_proto::ProgramState::{Done, Idle, Working};

const TYPED: Way = Way::Typed { enter_after_ms: 300 };
const SETTLE: u64 = 500;

fn idle(way: Way) -> Telling {
    let mut t = Telling::new(way, SETTLE, 0);
    t.status(0, Some(Idle));
    t
}

/// FAILS. F2 says a turn the harness starts by itself leaves the prompt as it is. The draft
/// rule beside it says the opposite, and still forgets the person's draft on that turn. So
/// the person's text typed behind the board's line, which held the Enter, is sent with it.
#[test]
fn f2_and_the_draft_rule_send_the_persons_draft_with_the_boards_line() {
    let mut t = idle(TYPED);
    assert_eq!(t.next(1000, Some(1), false), Step::TypeLine { upto: 1 });
    t.line_typed(1000, 1);
    // The person types behind the line: the Enter is held, rightly.
    t.keys(1100, b"delete the old");
    assert_eq!(t.next(1400, Some(1), false), Step::Nothing);
    assert_eq!(t.held(1400, Some(1)), Some(Hold::UnsentInput));
    // A turn the harness starts by itself. Nobody pressed Enter: line and draft both stay.
    t.status(2000, Some(Working));
    t.status(6000, Some(Done));
    let later = 1100 + PERSON_QUIET_MS + 1;
    assert_eq!(
        t.next(later, Some(1), false),
        Step::Nothing,
        "Enter sends 'Read your board inbox with cf4 inbox.delete the old'"
    );
}

/// FAILS, and is the same rule without the board's line: a draft that sits in the prompt
/// through a turn the harness started by itself has the board's line typed after it, and
/// Enter. (`a_draft_is_forgotten_when_a_turn_starts` asserts this; F2's premise says the
/// prompt stays, so it is the person's text that is sent.)
#[test]
fn a_draft_kept_through_a_turn_nobody_entered_is_not_sent_by_the_board() {
    let mut t = idle(TYPED);
    t.keys(100, b"half a thought");
    t.status(60_100, Some(Working));
    t.status(70_000, Some(Done));
    assert_eq!(t.next(71_000, Some(1), false), Step::Nothing, "typed after the draft");
}

/// FAILS. The line stays in the prompt through a turn the harness started by itself (F2), and
/// the agent reads its inbox in that turn: the receipt forgets the line, which is in the
/// prompt still. The next message is typed on top of it.
#[test]
fn a_read_inside_a_turn_nobody_entered_does_not_get_a_second_line_on_top() {
    let mut t = idle(TYPED);
    assert_eq!(t.next(1000, Some(1), false), Step::TypeLine { upto: 1 });
    t.line_typed(1000, 1);
    t.status(1100, Some(Working));
    t.read();
    t.status(3000, Some(Done));
    // Message 2: the prompt holds the board's line already; what it lacks is its Enter.
    assert_eq!(t.next(4000, Some(2), false), Step::PressEnter);
}

/// Passes, and is the cost of the slash-command hold: a command that opens no screen and
/// starts no turn (Claude Code's /clear, /cost, `/model <name>`) holds the seat until the
/// person presses Esc there. The reason is shown on the board; nothing in the pane says so.
#[test]
fn a_command_that_opens_no_screen_holds_the_seat_until_esc() {
    let mut t = idle(TYPED);
    t.keys(5000, b"/clear\r");
    let hour = 5000 + 3_600_000;
    assert_eq!(t.next(hour, Some(7), false), Step::Nothing);
    assert_eq!(t.held(hour, Some(7)), Some(Hold::ScreenOpen));
    // The person comes back and types an ordinary prompt: its turn releases it.
    t.keys(hour, b"go on\r");
    t.status(hour + 100, Some(Working));
    t.status(hour + 5000, Some(Done));
    assert_eq!(t.next(hour + PERSON_QUIET_MS + 1, Some(7), false), Step::TypeLine { upto: 7 });
}

/// Passes, and shows what F4 does when the line is still in the prompt (a harness that lost
/// both Enters): after the person's key the line is typed again, on top of the first.
#[test]
fn after_told_not_started_and_a_key_the_line_is_typed_again_on_top() {
    let mut t = idle(TYPED);
    t.next(1000, Some(1), false);
    t.line_typed(1000, 1);
    assert_eq!(t.next(1300, Some(1), false), Step::PressEnter);
    t.enter_pressed(1300);
    assert_eq!(t.next(5300, Some(1), false), Step::PressEnter);
    t.enter_pressed(5300);
    assert_eq!(t.next(9300, Some(1), false), Step::Nothing);
    assert_eq!(t.held(9300, Some(1)), Some(Hold::ToldNotStarted));
    t.keys(10_000, b"\x1b[A");
    assert_eq!(t.next(10_000 + PERSON_QUIET_MS, Some(1), false), Step::TypeLine { upto: 1 });
}

/// Passes, and shows the cost of "a command stopped at its limit counts as handed in": the
/// telling cannot tell a hang from a hand-in, so a `codex queue` that always hangs is run
/// again for each new message, and each one waits limit + 30 s before it is typed.
#[test]
fn a_command_that_hangs_every_time_is_run_for_every_message() {
    let way = Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 };
    let mut t = idle(way);
    t.session("thread-1");
    for (message, at) in [(1_i64, 1000_u64), (2, 100_000)] {
        assert!(matches!(t.next(at, Some(message), false), Step::Run { .. }));
        // Stopped at the five-second limit: the host calls handed_in.
        t.handed_in(at + 5000, message);
        assert_eq!(t.next(at + 5000 + 29_999, Some(message), false), Step::Nothing);
        assert_eq!(t.next(at + 5000 + 30_000, Some(message), false), Step::TypeLine { upto: message });
        t.line_typed(at + 35_000, message);
        t.enter_pressed(at + 35_300);
        t.status(at + 35_400, Some(Working));
        t.read();
        t.status(at + 40_000, Some(Done));
    }
}
