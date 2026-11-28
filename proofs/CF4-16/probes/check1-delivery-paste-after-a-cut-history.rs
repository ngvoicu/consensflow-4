//! Review of T-16: what the board makes of a paste the window could not bracket.
#![allow(clippy::unwrap_used)]

use cf_engine::telling::PERSON_QUIET_MS;
use cf_engine::{is_report, Hold, Step, Telling, Way};
use cf_proto::ProgramState::Idle;

/// FAILS. xterm.js brackets a paste only when it has seen the program ask for it. Given a
/// history without the harness's `?2004h`, it sends the pasted block as it is, lines joined
/// by \r. Each \r is Enter to the draft counter, so a block that ends in a line end is no
/// draft, and the board types its line behind it and its Enter sends both.
#[test]
fn an_unbracketed_paste_that_ends_in_a_line_end_is_a_draft() {
    let mut t = Telling::new(Way::Typed { enter_after_ms: 300 }, 500, 0);
    t.status(0, Some(Idle));
    t.keys(1000, b"error: build failed\rat src/main.rs:12\r");
    let later = 1000 + PERSON_QUIET_MS + 1;
    assert_eq!(t.held(later, Some(1)), Some(Hold::UnsentInput));
    assert_eq!(t.next(later, Some(1), false), Step::Nothing, "the board would send the paste");
}

/// Passes, and shows the rule as written: a press and a release of the pointer, and the
/// wheel, are taken for the terminal's own reports, like its moving.
#[test]
fn a_click_and_the_wheel_are_taken_for_reports() {
    assert!(is_report(b"\x1b[<0;10;5M")); // left button pressed
    assert!(is_report(b"\x1b[<0;10;5m")); // and let go
    assert!(is_report(b"\x1b[<64;10;5M")); // wheel up
    assert!(is_report(b"\x1b[<35;10;5M")); // moved, no button
}
