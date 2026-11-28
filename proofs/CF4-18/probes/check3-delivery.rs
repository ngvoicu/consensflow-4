//! Review of T-5: cases the telling gets wrong. Each test states what should happen; the ones
//! marked FAILS fail at 3262fd5.
#![allow(clippy::unwrap_used)]

use cf_engine::{Hold, Step, Telling, Unread, Way};
use cf_engine::telling::{PERSON_QUIET_MS, TYPED_GRACE_MS};
use cf_proto::ProgramState::{Done, Idle, Working};

const TYPED: Way = Way::Typed { enter_after_ms: 300 };
const SETTLE: u64 = 500;

fn owed(upto: i64) -> Unread {
    Unread { owed_upto: Some(upto), newest: Some(upto) }
}
fn told_of(newest: i64) -> Unread {
    Unread { owed_upto: None, newest: Some(newest) }
}
fn idle(way: Way) -> Telling {
    let mut t = Telling::new(way, SETTLE, 0);
    t.status(0, Some(Idle));
    t
}

/// FAILS. A turn the harness starts by itself between the line and its Enter (a background
/// task that ended, a hook, Codex's start-up blip when it comes later than its settle time)
/// does not take the line: no Enter was pressed, by the board or by the person. The line is
/// still in the prompt. After that turn the board types the line a second time, on top of
/// the first, and presses Enter on both.
#[test]
fn a_turn_the_harness_starts_by_itself_between_line_and_enter_does_not_get_a_second_line() {
    let mut t = idle(TYPED);
    assert_eq!(t.next(1000, owed(1), false), Step::TypeLine { upto: 1 });
    t.line_typed(1000, 1, owed(1));
    t.status(1100, Some(Working));
    t.status(3000, Some(Done));
    // What the pane is owed now is the Enter for the line it has.
    assert_eq!(t.next(4000, told_of(1), false), Step::PressEnter);
}

/// FAILS. Pi's extension never takes the file (it did not load, Pi's API changed, Pi is in a
/// screen where it is never idle): the seat has something unread and the board says nothing
/// about why. Every new message waits behind the file as well.
#[test]
fn a_file_that_is_never_taken_is_shown_as_held() {
    let mut t = idle(Way::File);
    assert_eq!(t.next(1000, owed(1), false), Step::HandIn { upto: 1 });
    t.handed_in(1000, 1, owed(1));
    assert_eq!(t.next(600_000, owed(2), true), Step::Nothing);
    assert!(t.held(600_000, owed(2)).is_some(), "a seat held ten minutes with no reason");
}

/// FAILS. After Enter was pressed four times with no turn, the seat is held until a turn
/// starts or the agent reads. The person who looks and closes what was in the way (Esc on a
/// dialog the board could not see) starts no turn: the seat stays held for good, new
/// messages included.
#[test]
fn the_persons_hand_in_the_pane_ends_told_not_started() {
    let mut t = idle(TYPED);
    t.next(1000, owed(1), false);
    t.line_typed(1000, 1, owed(1));
    t.next(1300, told_of(1), false);
    t.enter_pressed(1300);
    let mut now = 1300;
    for _ in 0..10 {
        now += TYPED_GRACE_MS;
        if t.next(now, told_of(1), false) == Step::PressEnter {
            t.enter_pressed(now);
        }
    }
    assert_eq!(t.held(now, owed(2)), Some(Hold::ToldNotStarted));
    // The person closes a dialog with Esc and leaves the pane.
    t.keys(now + 1, b"\x1b");
    let later = now + 1 + PERSON_QUIET_MS + 1;
    assert_ne!(t.next(later, owed(2), false), Step::Nothing, "held for good");
}

/// Passes, and is the cost of the ten-second rule: the person opens a list that types to
/// filter (Claude Code's /resume, a model list) and looks away. Ten seconds later the board
/// types its line into the list's filter and presses Enter: whatever the filter matched is
/// picked.
#[test]
fn ten_seconds_after_a_slash_command_the_line_and_enter_go_into_the_list_it_opened() {
    let mut t = idle(TYPED);
    t.keys(5000, b"/resume\r");
    assert_eq!(t.next(5000 + PERSON_QUIET_MS, owed(1), false), Step::TypeLine { upto: 1 });
    t.line_typed(5000 + PERSON_QUIET_MS, 1, owed(1));
    assert_eq!(t.next(5300 + PERSON_QUIET_MS, told_of(1), false), Step::PressEnter);
}

/// FAILS, by design choice. A file or a command door types nothing, and the harness's own
/// extension waits for idle itself: a draft of the person's is not in its way. It is held as
/// if the line were to be typed over the draft.
#[test]
fn a_door_that_types_nothing_is_not_held_by_a_draft() {
    let mut t = idle(Way::File);
    t.keys(100, b"half a thought");
    assert_eq!(t.next(60_000, owed(1), false), Step::HandIn { upto: 1 });
}

/// Passes, and shows that the second telling is only for the first message: once a seat has
/// been told twice and not read, later messages are told once each.
#[test]
fn told_again_is_spent_for_good_until_a_read() {
    let mut t = idle(TYPED);
    let turn = |t: &mut Telling, at: u64, unread: Unread| {
        let step = t.next(at, unread, false);
        if let Step::TypeLine { upto } = step {
            t.line_typed(at, upto, unread);
            assert_eq!(t.next(at + 300, told_of(upto), false), Step::PressEnter);
            t.enter_pressed(at + 300);
            t.status(at + 400, Some(Working));
            t.status(at + 2000, Some(Done));
            true
        } else {
            false
        }
    };
    assert!(turn(&mut t, 1000, owed(1)));
    assert!(turn(&mut t, 5000, told_of(1)));
    assert!(!turn(&mut t, 9000, told_of(1)));
    assert!(turn(&mut t, 13_000, owed(2)));
    // Message 2 was told once and not read: it is not told again.
    assert!(!turn(&mut t, 17_000, told_of(2)));
}

/// FAILS. The person clears a draft the way the harnesses offer (Ctrl+C or Ctrl+U in Claude
/// Code and Codex, Esc Esc in Claude Code): the prompt is empty, and the board goes on
/// holding "you have unsent text in its terminal" until a turn starts or the person presses
/// Enter on an empty prompt.
#[test]
fn a_draft_cleared_with_ctrl_c_or_ctrl_u_is_not_a_draft() {
    for clear in [&b"\x03"[..], &b"\x15"[..], &b"\x1b\x1b"[..]] {
        let mut input = cf_engine::UnsentInput::default();
        input.feed(b"half a thought");
        input.feed(clear);
        assert!(!input.pending(), "{clear:?} left a draft");
    }
}
