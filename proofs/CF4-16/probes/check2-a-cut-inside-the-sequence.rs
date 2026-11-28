//! Review of T-17: a history whose cut falls inside the sequence that switched a mode.
use cf_panes::ring::ScrollbackRing;

/// FAILS. The ring's beginning falls inside `ESC [ ? 2004 h`: the part that left is held
/// half read, so the mode is not in front; the part still held begins with "04h", which a
/// terminal shows as text. A window attaching now has bracketed paste off. It stays so
/// until the next output pushes the rest of the sequence out of the ring.
#[test]
fn a_cut_inside_the_sequence_still_gives_the_mode() {
    let mut ring = ScrollbackRing::new(16);
    ring.push(b"\x1b[?2004h");
    // 12 more bytes leave 4 of the sequence ("\x1b[?2") outside the ring.
    ring.push(b"0123456789ab");
    let cut = ring.replay_since(None);
    assert!(cut.truncated);
    let text = String::from_utf8_lossy(&cut.bytes).into_owned();
    assert!(text.contains("\x1b[?2004h"), "given: {text:?}");
}

/// Passes: one more piece of output and the mode is in front, so the gap lasts from one
/// piece of output to the next.
#[test]
fn the_next_output_closes_the_gap() {
    let mut ring = ScrollbackRing::new(16);
    ring.push(b"\x1b[?2004h");
    ring.push(b"0123456789ab");
    ring.push(b"cdefgh");
    let text = String::from_utf8_lossy(&ring.replay_since(None).bytes).into_owned();
    assert!(text.starts_with("\x1b[?2004h"), "given: {text:?}");
}
