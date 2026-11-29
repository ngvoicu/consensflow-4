//! Review of T-30: Shift+Enter as a line feed, as the board reads it.
use cf_engine::telling::PERSON_QUIET_MS;
use cf_engine::{Hold, Step, Telling, UnsentInput, Way};
use cf_proto::ProgramState::Idle;

fn pending(keys: &[&[u8]]) -> bool {
    let mut input = UnsentInput::default();
    for key in keys {
        input.feed(key);
    }
    input.pending()
}

#[test]
fn a_line_feed_is_text_and_never_enter() {
    // Shift+Enter alone in an empty prompt: a new line is there, and it is a draft.
    assert!(pending(&[b"\n"]));
    // Taken out again with one Backspace: nothing left.
    assert!(!pending(&[b"\n", b"\x7f"]));
    // Only Enter sends what holds one.
    assert!(pending(&[b"fix this", b"\n", b"and that"]));
    assert!(!pending(&[b"fix this", b"\n", b"and that", b"\r"]));
    // A slash command with a new line behind it is not taken for a command that was sent.
    let mut input = UnsentInput::default();
    input.feed(b"/model");
    input.feed(b"\n");
    assert!(!input.take_command_sent());
}

#[test]
fn shift_enter_behind_the_boards_line_holds_its_enter() {
    let mut t = Telling::new(Way::Typed { enter_after_ms: 300 }, 500, 0);
    t.status(0, Some(Idle));
    assert_eq!(t.next(1000, Some(1), false), Step::TypeLine { upto: 1 });
    t.line_typed(1000, 1);
    t.keys(1100, b"\n");
    let later = 1100 + PERSON_QUIET_MS + 1;
    assert_eq!(t.held(later, Some(1)), Some(Hold::UnsentInput));
    assert_eq!(t.next(later, Some(1), false), Step::Nothing);
}
