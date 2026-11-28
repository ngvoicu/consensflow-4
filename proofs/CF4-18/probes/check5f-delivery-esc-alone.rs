//! Review of T-15: the lone-Esc rule in `unsent.rs` and what it touches.
#![allow(clippy::unwrap_used)]

use cf_engine::UnsentInput;

fn after(keys: &[&[u8]]) -> bool {
    let mut input = UnsentInput::default();
    for key in keys {
        input.feed(key);
    }
    input.pending()
}

/// FAILS at 5f2211c, passes at 36b26e7. The one sequence for which "read as text" does not
/// err towards a draft: a paste whose opening Esc came in a read of its own. Its `[200~` is
/// then text, the paste is not seen as one, and its line ends count as Enter: the pasted
/// block, which is in the prompt unsent, counts as none.
#[test]
fn a_paste_whose_opening_esc_came_alone_is_still_a_draft() {
    assert!(after(&[b"\x1b", b"[200~error: build failed\rat src/main.rs:12\r\x1b[201~"]));
}

/// Passes at 5f2211c and fails at 36b26e7, shown for the other side: a paste whose
/// closing Esc came alone is never seen to end, so a later Enter cannot send the draft.
/// Errs towards a draft; the hold's way out ("press Enter there") does not work then.
#[test]
fn a_paste_whose_closing_esc_came_alone_holds_for_good() {
    assert!(after(&[b"\x1b[200~text", b"\x1b", b"[201~", b"\r"]));
}

/// Passes at both: what xterm.js sends, one key or one paste to a read.
#[test]
fn keys_as_a_browser_terminal_sends_them_are_counted_right() {
    assert!(after(&[b"\x1b", b"\x1b[200~a\rb\r\x1b[201~"]));
    assert!(after(&[b"\x1b", b"O", b"K"]));
    assert!(!after(&[b"\x1b", b"\x1b[A", b"\x1b[B"]));
    assert!(!after(&[b"text", b"\x1b", b"\x1b[D", b"\x7f\x7f\x7f\x7f"]));
    assert!(!after(&[b"\x1b[200~a\rb\x1b[201~", b"\x1b", b"\r"]));
}
