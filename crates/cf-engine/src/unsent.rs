//! What the person has typed into a pane and not sent.
//!
//! The host passes every key the person types on to the pane, so it can know that a
//! half-written message sits in the prompt without reading the screen. A line the board types
//! would land on top of that draft, so while there is one the board holds its line back.
//! When in doubt this errs towards "there is a draft": only Enter sends.

/// Whether a write into a pane is its terminal reporting, and not the person typing: the
/// window got or lost focus (`ESC [ I`, `ESC [ O`), or the pointer moved or was pressed over
/// the pane (`ESC [ < b ; x ; y M`, or `m`). A harness asks its terminal for these. They put
/// nothing into a prompt, and the pointer crossing a pane is not a hand in it: the board
/// neither keeps its hands off for them nor takes them for the person having seen the pane.
/// The whole write must be reports, one or more.
pub fn is_report(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    if rest.is_empty() {
        return false;
    }
    while !rest.is_empty() {
        let Some(after) = rest.strip_prefix(b"\x1b[") else {
            return false;
        };
        rest = match after {
            [b'I' | b'O', more @ ..] => more,
            [b'<', more @ ..] => {
                let Some(more) = pointer_report(more) else {
                    return false;
                };
                more
            }
            _ => return false,
        };
    }
    true
}

/// What follows one pointer report's numbers and its last letter, when `bytes` begin with
/// them: three numbers with `;` between, then `M` or `m`.
fn pointer_report(bytes: &[u8]) -> Option<&[u8]> {
    let mut rest = bytes;
    for part in 0..3 {
        let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        rest = &rest[digits..];
        if part < 2 {
            rest = rest.strip_prefix(b";")?;
        }
    }
    match rest {
        [b'M' | b'm', more @ ..] => Some(more),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Seq {
    #[default]
    None,
    /// After ESC: the next byte belongs to it (Alt+key, or the start of a longer sequence).
    Escape,
    /// Inside `ESC [ … final`.
    Csi,
    /// After `ESC O`: one more byte.
    Ss3,
}

#[derive(Debug, Clone, Default)]
pub struct UnsentInput {
    chars: usize,
    seq: Seq,
    csi: Vec<u8>,
    in_paste: bool,
    /// Whether the draft began with a slash: a command of the harness's own.
    slash_first: bool,
    /// A line that began with a slash was sent, and nobody has asked since.
    command_sent: bool,
}

impl UnsentInput {
    /// Takes the bytes the person's keys produced, in the order they were typed.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.take(bytes, true);
    }

    /// Takes keys that went somewhere other than the prompt, to a question the harness
    /// asked: nothing of them is text in the draft, and no Enter among them sends it. Where
    /// a sequence or a paste begins and ends is followed all the same, since the next keys
    /// for the prompt are read by it.
    pub fn feed_elsewhere(&mut self, bytes: &[u8]) {
        self.take(bytes, false);
    }

    fn take(&mut self, bytes: &[u8], for_the_prompt: bool) {
        // A read that is nothing but Esc is the Esc key, pressed once or more: a key's own
        // sequence comes in one read. Nothing is waited for after it. Taken for the
        // beginning of a sequence, it would swallow the next key, or the beginning of the
        // next paste, whose line ends would then count as Enter and a real draft as none.
        // A sequence cut right after its Esc into a read of its own is read as text for
        // this: on the side of "there is a draft".
        if !bytes.is_empty() && bytes.iter().all(|&byte| byte == 0x1b) {
            self.seq = Seq::None;
            return;
        }
        for &byte in bytes {
            match self.seq {
                Seq::Escape => {
                    self.seq = match byte {
                        b'[' => {
                            self.csi.clear();
                            Seq::Csi
                        }
                        b'O' => Seq::Ss3,
                        // An Esc after an Esc begins a sequence of its own.
                        0x1b => Seq::Escape,
                        // Alt+Enter and the like: a new line in the draft, nothing sent.
                        _ => Seq::None,
                    };
                }
                Seq::Ss3 => self.seq = Seq::None,
                Seq::Csi => {
                    if (0x40..=0x7e).contains(&byte) {
                        self.seq = Seq::None;
                        self.csi_ended(byte, for_the_prompt);
                    } else if self.csi.len() < 16 {
                        self.csi.push(byte);
                    }
                }
                Seq::None if byte == 0x1b => self.seq = Seq::Escape,
                Seq::None if for_the_prompt => self.plain(byte),
                Seq::None => {}
            }
        }
    }

    fn csi_ended(&mut self, last: u8, for_the_prompt: bool) {
        match (self.csi.as_slice(), last) {
            (b"200", b'~') => self.in_paste = true,
            (b"201", b'~') => self.in_paste = false,
            // Enter, as terminals that report keys as sequences send it without a modifier.
            (b"13" | b"13;1", b'u') if !self.in_paste && for_the_prompt => self.sent(),
            _ => {}
        }
    }

    /// Enter: whatever was in the draft is sent.
    fn sent(&mut self) {
        if self.chars > 0 && self.slash_first {
            self.command_sent = true;
        }
        self.chars = 0;
    }

    /// One more character in the draft.
    fn typed(&mut self, byte: u8) {
        if self.chars == 0 {
            self.slash_first = byte == b'/';
        }
        self.chars += 1;
    }

    fn plain(&mut self, byte: u8) {
        match byte {
            b'\r' if !self.in_paste => self.sent(),
            0x7f | 0x08 => self.chars = self.chars.saturating_sub(1),
            // A new line pasted or typed into the draft is part of the draft.
            b'\r' | b'\n' => self.typed(byte),
            byte if byte < 0x20 => {}
            // One for each character, not for each byte of it.
            byte if byte & 0xc0 == 0x80 => {}
            _ => self.typed(byte),
        }
    }

    /// Whether something typed has not been sent.
    pub fn pending(&self) -> bool {
        self.chars > 0
    }

    /// Whether a line that began with a slash was sent since this was last asked. Every
    /// harness takes such a line for a command of its own, and some of those open a screen
    /// (a list of sessions or models, its settings) that reports nothing.
    pub fn take_command_sent(&mut self) -> bool {
        std::mem::take(&mut self.command_sent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(keys: &[&[u8]]) -> bool {
        let mut input = UnsentInput::default();
        for key in keys {
            input.feed(key);
        }
        input.pending()
    }

    #[test]
    fn a_terminals_own_reports_are_told_from_the_persons_keys() {
        // Focus got and lost; the pointer pressed, let go and moved; several in one write.
        for report in [
            &b"\x1b[I"[..],
            b"\x1b[O",
            b"\x1b[<0;10;5M",
            b"\x1b[<0;10;5m",
            b"\x1b[<35;120;40M",
            b"\x1b[<35;1;1M\x1b[<35;2;1M\x1b[O",
        ] {
            assert!(is_report(report), "{:?}", String::from_utf8_lossy(report));
        }
        // Keys, a paste, an arrow, nothing at all, a report cut short, a report with a key
        // behind it or before it.
        for keys in [
            &b""[..],
            b"y",
            b"\r",
            b"\x1b",
            b"\x1b[A",
            b"\x1b[200~text\x1b[201~",
            b"\x1b[<0;10;5",
            b"\x1b[<0;10M",
            b"\x1b[<;10;5M",
            b"\x1b[Iy",
            b"y\x1b[I",
            b"\x1b[<0;10;5My",
            b"\x1b[M !!",
        ] {
            assert!(!is_report(keys), "{:?}", String::from_utf8_lossy(keys));
        }
    }

    #[test]
    fn typed_text_is_a_draft_until_enter_sends_it() {
        assert!(!after(&[]));
        assert!(after(&[b"my half typed message"]));
        assert!(!after(&[b"my half typed message", b"\r"]));
        assert!(after(&[b"first\r", b"second"]));
    }

    #[test]
    fn deleting_every_character_leaves_no_draft() {
        assert!(!after(&[b"abc", b"\x7f\x7f\x7f"]));
        assert!(after(&[b"abc", b"\x7f\x7f"]));
        // One character of several bytes is one character to delete.
        assert!(!after(&["é".as_bytes(), b"\x7f"]));
    }

    #[test]
    fn arrow_keys_and_other_sequences_are_not_text() {
        assert!(!after(&[b"\x1b[A", b"\x1b[B", b"\x1bOP", b"\x1b[1;5C"]));
        assert!(after(&[b"a", b"\x1b[D"]));
    }

    #[test]
    fn a_new_line_inside_the_draft_does_not_send_it() {
        // Alt+Enter, and Shift+Enter as a key-reporting terminal sends it.
        assert!(after(&[b"line one", b"\x1b\r", b"line two"]));
        assert!(after(&[b"line one", b"\x1b[13;2u"]));
        // A pasted block with line ends in it.
        assert!(after(&[b"\x1b[200~", b"a\rb\r", b"\x1b[201~"]));
        // Then Enter sends it all.
        assert!(!after(&[b"\x1b[200~", b"a\rb\r", b"\x1b[201~", b"\r"]));
        assert!(!after(&[b"text", b"\x1b[13u"]));
    }

    #[test]
    fn a_line_that_began_with_a_slash_and_was_sent_is_a_command_of_the_harnesss_own() {
        let sent = |keys: &[&[u8]]| {
            let mut input = UnsentInput::default();
            for key in keys {
                input.feed(key);
            }
            input.take_command_sent()
        };
        assert!(sent(&[&b"/model"[..], &b"\r"[..]]));
        assert!(sent(&[b"/resume\r"]));
        // Not sent yet, an ordinary line, a slash further in, and a slash that was deleted.
        assert!(!sent(&[b"/model"]));
        assert!(!sent(&[b"hello\r"]));
        assert!(!sent(&[b"see src/main.rs\r"]));
        assert!(!sent(&[&b"/"[..], &b"\x7f"[..], &b"hello\r"[..]]));
        // Asked once: the next line is a new one.
        let mut input = UnsentInput::default();
        input.feed(b"/model\r");
        assert!(input.take_command_sent());
        assert!(!input.take_command_sent());
        input.feed(b"hello\r");
        assert!(!input.take_command_sent());
    }

    #[test]
    fn keys_that_went_elsewhere_are_no_text_and_send_nothing_but_are_followed() {
        // Keys that went to a question the harness asked, not to the prompt.
        let mut input = UnsentInput::default();
        input.feed(b"half a thought");
        input.feed_elsewhere(b"y");
        input.feed_elsewhere(b"\r");
        input.feed_elsewhere(b"\x1b[13u");
        assert!(input.pending(), "an Enter that went elsewhere sent the draft");
        input.feed(b"\r");
        assert!(!input.pending());
        input.feed_elsewhere(b"/model\r");
        assert!(!input.pending());
        assert!(!input.take_command_sent(), "a line typed elsewhere was taken for a command");

        // Where a paste and a sequence begin and end is followed all the same: the next
        // keys for the prompt are read by it.
        let mut input = UnsentInput::default();
        input.feed(b"\x1b[200~pasted");
        input.feed_elsewhere(b"\x1b[201~");
        input.feed(b"\r");
        assert!(!input.pending(), "the paste was never seen to end");
        let mut input = UnsentInput::default();
        input.feed_elsewhere(b"\x1b[");
        input.feed(b"A");
        assert!(!input.pending(), "the end of a sequence was taken for text");
    }

    #[test]
    fn a_sequence_split_across_two_reads_is_still_one_sequence() {
        assert!(!after(&[b"\x1b[", b"A"]));
        assert!(!after(&[b"abc\x7f\x7f\x7f\x1b", b"[A"]));
        assert!(after(&[b"\x1b[20", b"0~", b"\r"]));
    }

    #[test]
    fn a_read_that_is_only_esc_is_the_esc_key() {
        // A key's own sequence comes in one read, so an Esc that comes by itself is the Esc
        // key, and what follows it is whatever it is by itself: text, or a paste. Taken for
        // the beginning of a sequence, it would swallow the next key, or the beginning of a
        // paste, and a real draft would count as none.
        assert!(after(&[b"\x1b", b"OK"]));
        assert!(after(&[b"\x1b", b"y"]));
        assert!(after(&[b"\x1b\x1b", b"y"]));
        assert!(after(&[b"\x1b", b"\x1b[200~a\rb\r\x1b[201~"]));
        // Two Escs in one read before a paste: the second begins the paste's sequence.
        assert!(after(&[b"\x1b\x1b[200~a\rb\r\x1b[201~"]));
        // The cost, on the side of "there is a draft": a sequence cut right after its Esc
        // into a read of its own is read as text.
        assert!(after(&[b"\x1b", b"[A"]));
        // The same for keys that went to a question.
        let mut input = UnsentInput::default();
        input.feed_elsewhere(b"\x1b");
        input.feed(b"\x1b[200~a\rb\r\x1b[201~");
        assert!(input.pending());
    }
}
