//! What the person has typed into a pane and not sent.
//!
//! The host passes every key the person types on to the pane, so it can know that a
//! half-written message sits in the prompt without reading the screen. A line the board types
//! would land on top of that draft, so while there is one the board holds its line back.
//! When in doubt this errs towards "there is a draft": only Enter sends (or an explicit line
//! clear such as `Ctrl+U` / `Ctrl+C`, or deleting every typed character).

/// Maximum draft characters buffered verbatim for exact cursor/word/kill editing; beyond this
/// we still count excess characters conservatively so memory stays bounded.
const MAX_TRACKED_CHARS: usize = 4096;

/// Whether a write into a pane is its terminal reporting, and not the person at the pane:
/// the window got or lost focus (`ESC [ I`, `ESC [ O`), the pointer moved over the pane with
/// no button held, or the wheel turned (`ESC [ < b ; x ; y M`). A harness asks its terminal
/// for these. They put nothing into a prompt, and the pointer crossing a pane is not a hand
/// in it: the board neither keeps its hands off for them nor takes them for the person
/// having seen the pane. A button pressed, let go, or held while the pointer moves is the
/// person at the pane, and is not a report: a harness that takes the mouse lets a click
/// pick from a list. The whole write must be reports, one or more.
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

/// What follows one pointer report that is no click, when `bytes` begin with its numbers
/// and its last letter: three numbers with `;` between, then `M` or `m`. The first number
/// says what happened: 64 and up is the wheel; 32 with both low bits set is the pointer
/// moving with no button held.
fn pointer_report(bytes: &[u8]) -> Option<&[u8]> {
    let mut rest = bytes;
    let mut what = 0u32;
    for part in 0..3 {
        let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        if part == 0 {
            what = std::str::from_utf8(&rest[..digits]).ok()?.parse().ok()?;
        }
        rest = &rest[digits..];
        if part < 2 {
            rest = rest.strip_prefix(b";")?;
        }
    }
    let no_click = what & 64 != 0 || what & 35 == 35;
    match rest {
        [b'M' | b'm', more @ ..] if no_click => Some(more),
        _ => None,
    }
}

/// Whether a write is the Enter key and nothing else, as a key or as a terminal that reports
/// keys as sequences sends it (plain CR or Kitty CSI 13 u / CSI 13;1 u).
pub fn is_enter_alone(bytes: &[u8]) -> bool {
    matches!(bytes, b"\r" | b"\x1b[13u" | b"\x1b[13;1u")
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

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UnsentInput {
    text: Vec<char>,
    cursor: usize,
    overflow_chars: usize,
    utf8_buf: Vec<u8>,
    seq: Seq,
    csi: Vec<u8>,
    in_paste: bool,
    /// A line that began with a slash was sent, and nobody has asked since.
    command_sent: bool,
    /// An Enter key (plain `\r` or Kitty `\x1b[13u`/`\x1b[13;1u`, outside paste and not part
    /// of a multi-byte paste) was processed since the last `take_enter_sent()` (`ARCH-26`).
    enter_sent: bool,
    /// The up arrow was pressed in the prompt since the last Enter or line clear: an earlier
    /// line may be back in it, which no key says.
    recalled: bool,
    /// The write being read is the Enter key by itself. A line end inside a larger write is
    /// part of a block pasted without brackets, and sends nothing.
    enter_alone: bool,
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
        if !bytes.is_empty() && bytes.iter().all(|&byte| byte == 0x1b) {
            self.seq = Seq::None;
            self.utf8_buf.clear();
            return;
        }
        self.enter_alone = is_enter_alone(bytes);
        for &byte in bytes {
            match self.seq {
                Seq::Escape => {
                    self.seq = match byte {
                        b'[' => {
                            self.csi.clear();
                            Seq::Csi
                        }
                        b'O' => Seq::Ss3,
                        0x1b => Seq::Escape,
                        // Alt+Enter and the like: a new line in the draft, nothing sent.
                        _ => Seq::None,
                    };
                }
                Seq::Ss3 => {
                    self.seq = Seq::None;
                    if for_the_prompt {
                        match byte {
                            b'A' => self.recalled = true,
                            b'D' => self.cursor = self.cursor.saturating_sub(1),
                            b'C' => self.cursor = (self.cursor + 1).min(self.text.len()),
                            b'H' => self.cursor = 0,
                            b'F' => self.cursor = self.text.len(),
                            _ => {}
                        }
                    }
                }
                Seq::Csi => {
                    if (0x40..=0x7e).contains(&byte) {
                        self.seq = Seq::None;
                        self.csi_ended(byte, for_the_prompt);
                    } else if self.csi.len() < 16 {
                        self.csi.push(byte);
                    }
                }
                Seq::None if byte == 0x1b => {
                    self.utf8_buf.clear();
                    self.seq = Seq::Escape;
                }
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
            (b"13" | b"13;1", b'u') if !self.in_paste && for_the_prompt && self.enter_alone => {
                self.sent();
            }
            // The up arrow, plain or with what modifiers it was pressed with: in an empty
            // prompt it brings an earlier line back.
            (b"" | b"1", b'A') if for_the_prompt => self.recalled = true,
            (params, b'A') if for_the_prompt && params.starts_with(b"1;") => self.recalled = true,
            // Forward Delete (`ESC [ 3 ~`, `ARCH-26`).
            (b"3", b'~') if for_the_prompt && !self.in_paste => self.delete_forward(),
            // Cursor navigation so Delete / Ctrl+K / Ctrl+U / Ctrl+W operate at the true offset.
            (b"" | b"1", b'D') if for_the_prompt => self.cursor = self.cursor.saturating_sub(1),
            (b"" | b"1", b'C') if for_the_prompt => self.cursor = (self.cursor + 1).min(self.text.len()),
            (b"" | b"1", b'H') | (b"1" | b"7", b'~') if for_the_prompt => self.cursor = 0,
            (b"" | b"1", b'F') | (b"4" | b"8", b'~') if for_the_prompt => self.cursor = self.text.len(),
            _ => {}
        }
    }

    fn total_chars(&self) -> usize {
        self.text.len() + self.overflow_chars
    }

    /// Enter: whatever was in the draft is sent.
    fn sent(&mut self) {
        if self.total_chars() > 0 && self.text.first() == Some(&'/') {
            self.command_sent = true;
        }
        self.enter_sent = true;
        self.clear();
    }

    fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.overflow_chars = 0;
        self.utf8_buf.clear();
        self.recalled = false;
    }

    fn insert_char(&mut self, ch: char) {
        if self.text.len() < MAX_TRACKED_CHARS {
            let at = self.cursor.min(self.text.len());
            self.text.insert(at, ch);
            self.cursor = at + 1;
        } else {
            self.overflow_chars += 1;
        }
    }

    fn backspace(&mut self) {
        if self.cursor > 0 && self.cursor <= self.text.len() {
            self.cursor -= 1;
            self.text.remove(self.cursor);
        } else if self.overflow_chars > 0 {
            self.overflow_chars -= 1;
        }
    }

    fn delete_forward(&mut self) {
        if self.cursor < self.text.len() {
            self.text.remove(self.cursor);
        } else if self.overflow_chars > 0 {
            self.overflow_chars -= 1;
        }
    }

    fn kill_to_start(&mut self) {
        let at = self.cursor.min(self.text.len());
        self.text.drain(..at);
        self.cursor = 0;
        // Ctrl+U in shells/TUIs clears the current line (including recalled history if empty).
        if self.text.is_empty() && self.overflow_chars == 0 {
            self.recalled = false;
        }
    }

    fn kill_to_end(&mut self) {
        let at = self.cursor.min(self.text.len());
        self.text.truncate(at);
        self.overflow_chars = 0;
    }

    fn kill_word_backward(&mut self) {
        if self.overflow_chars > 0 && self.cursor >= self.text.len() {
            self.overflow_chars = self.overflow_chars.saturating_sub(1);
            return;
        }
        let mut at = self.cursor.min(self.text.len());
        while at > 0 && self.text[at - 1].is_whitespace() {
            at -= 1;
            self.text.remove(at);
        }
        while at > 0 && !self.text[at - 1].is_whitespace() {
            at -= 1;
            self.text.remove(at);
        }
        self.cursor = at;
    }

    fn plain(&mut self, byte: u8) {
        if byte < 0x80 {
            self.utf8_buf.clear();
            match byte {
                b'\r' if !self.in_paste && self.enter_alone => self.sent(),
                0x7f | 0x08 => self.backspace(),
                // Ctrl+C cancels/clears the prompt draft (`ARCH-26`).
                0x03 if !self.in_paste => self.clear(),
                // Ctrl+U kills from cursor to start of line (`ARCH-26`).
                0x15 if !self.in_paste => self.kill_to_start(),
                // Ctrl+K kills from cursor to end of line (`ARCH-26`).
                0x0b if !self.in_paste => self.kill_to_end(),
                // Ctrl+W deletes the word before cursor (`ARCH-26`).
                0x17 if !self.in_paste => self.kill_word_backward(),
                // Ctrl+A / Ctrl+E move cursor to start / end of line.
                0x01 if !self.in_paste => self.cursor = 0,
                0x05 if !self.in_paste => self.cursor = self.text.len(),
                // A new line pasted or typed into the draft is part of the draft.
                b'\r' | b'\n' => self.insert_char(byte as char),
                b if b < 0x20 => {}
                b => self.insert_char(b as char),
            }
            return;
        }
        // Multi-byte UTF-8 decoding (accumulates split sequences across reads).
        if byte & 0xc0 != 0x80 {
            self.utf8_buf.clear();
        }
        self.utf8_buf.push(byte);
        if let Ok(s) = std::str::from_utf8(&self.utf8_buf) {
            if let Some(ch) = s.chars().next() {
                self.insert_char(ch);
            }
            self.utf8_buf.clear();
        } else if self.utf8_buf.len() >= 4 {
            self.utf8_buf.clear();
        }
    }

    /// Whether something typed has not been sent, or may be in the prompt unsent.
    pub fn pending(&self) -> bool {
        self.total_chars() > 0 || self.recalled
    }

    /// Whether a line that began with a slash was sent since this was last asked. Every
    /// harness takes such a line for a command of its own, and some of those open a screen
    /// (a list of sessions or models, its settings) that reports nothing.
    pub fn take_command_sent(&mut self) -> bool {
        std::mem::take(&mut self.command_sent)
    }

    /// Whether a genuine Enter key (plain `\r` or Kitty `\x1b[13u` / `\x1b[13;1u`, outside
    /// bracketed paste and not embedded in a multi-byte paste) was sent since last checked (`ARCH-26`).
    pub fn take_enter_sent(&mut self) -> bool {
        std::mem::take(&mut self.enter_sent)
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
    fn a_line_end_inside_a_larger_write_is_pasted_text_and_not_enter() {
        assert!(after(&[b"error: build failed\rat src/main.rs:12\r"]));
        assert!(after(&[b"one line and its end\r"]));
        assert!(after(&[b"\r\r"]));
        assert!(!after(&[b"text", b"\r"]));
        assert!(!after(&[b"text", b"\x1b[13u"]));
        assert!(!after(&[b"text", b"\x1b[13;1u"]));
        assert!(!after(&[b"error: build failed\rat src/main.rs:12\r", b"\r"]));
        let mut input = UnsentInput::default();
        input.feed(b"/model\r");
        assert!(!input.take_command_sent());
        assert!(!input.take_enter_sent());
        assert!(input.pending());
    }

    #[test]
    fn an_arrow_up_may_have_brought_an_earlier_line_back_into_the_prompt() {
        for up in [&b"\x1b[A"[..], b"\x1bOA", b"\x1b[1;1A"] {
            assert!(after(&[up]), "{:?}", String::from_utf8_lossy(up));
            assert!(!after(&[up, b"\r"]));
        }
        assert!(!after(&[b"\x1b[B", b"\x1b[C", b"\x1b[D", b"\x1bOB"]));
        let mut input = UnsentInput::default();
        input.feed_elsewhere(b"\x1b[A");
        assert!(!input.pending());
    }

    #[test]
    fn a_terminals_own_reports_are_told_from_the_persons_keys() {
        for report in [
            &b"\x1b[I"[..],
            b"\x1b[O",
            b"\x1b[<35;120;40M",
            b"\x1b[<39;120;40M",
            b"\x1b[<64;10;5M",
            b"\x1b[<65;10;5M",
            b"\x1b[<35;1;1M\x1b[<35;2;1M\x1b[O",
        ] {
            assert!(is_report(report), "{:?}", String::from_utf8_lossy(report));
        }
        for click in
            [&b"\x1b[<0;10;5M"[..], b"\x1b[<0;10;5m", b"\x1b[<2;10;5M", b"\x1b[<32;10;5M", b"\x1b[<35;1;1M\x1b[<0;2;1M"]
        {
            assert!(!is_report(click), "{:?}", String::from_utf8_lossy(click));
        }
        for keys in [&b""[..], b"y", b"\r", b"\x1b", b"\x1b[", b"\x1b[Ihi", b"hi\x1b[I", b"\x1b[<35;1;1"] {
            assert!(!is_report(keys), "{:?}", String::from_utf8_lossy(keys));
        }
    }

    #[test]
    fn typed_text_is_a_draft_until_enter_sends_it() {
        assert!(!after(&[]));
        assert!(after(&[b"hello"]));
        assert!(!after(&[b"hello", b"\r"]));
        assert!(!after(&[b"hello", b"\x1b[13u"]));
        assert!(!after(&[b"hello", b"\x1b[13;1u"]));
    }

    #[test]
    fn a_new_line_inside_the_draft_does_not_send_it() {
        assert!(after(&[b"first", b"\n", b"second"]));
        assert!(after(&[b"first", b"\x1b\r", b"second"]));
        assert!(after(&[b"first", b"\x1b[13;2u", b"second"]));
        assert!(after(&[b"\x1b[200~", b"first\rsecond", b"\x1b[201~"]));
        assert!(!after(&[b"\x1b[200~", b"first\rsecond", b"\x1b[201~", b"\r"]));
    }

    #[test]
    fn deleting_every_character_leaves_no_draft() {
        assert!(!after(&[b"hi", b"\x7f\x7f"]));
        assert!(after(&[b"hi", b"\x7f"]));
        assert!(!after(&["ă".as_bytes(), b"\x7f"]));
        assert!(!after(&[b"\x7f\x08"]));
    }

    #[test]
    fn ctrl_u_ctrl_w_ctrl_c_ctrl_k_and_forward_delete_edit_the_draft() {
        // Ctrl+U kills to start of line.
        assert!(!after(&[b"half written", b"\x15"]));
        assert!(!after(&[b"\x1b[A", b"\x15"]));
        // Ctrl+C clears entire draft including recalled history.
        assert!(!after(&[b"draft text", b"\x03"]));
        assert!(!after(&[b"\x1b[A", b"\x03"]));
        // Ctrl+W kills one word at a time.
        assert!(after(&[b"hello world", b"\x17"]));
        assert!(!after(&[b"hello world", b"\x17", b"\x17"]));
        // Ctrl+K kills from cursor to end of line.
        assert!(!after(&[b"hello", b"\x01", b"\x0b"]));
        assert!(after(&[b"hello", b"\x1b[D", b"\x0b"]));
        // Forward Delete (`ESC [ 3 ~`) removes character at cursor.
        assert!(!after(&[b"ab", b"\x1b[D\x1b[D", b"\x1b[3~", b"\x1b[3~"]));
        assert!(after(&[b"ab", b"\x1b[D\x1b[D", b"\x1b[3~"]));
    }

    #[test]
    fn arrow_keys_and_other_sequences_are_not_text() {
        assert!(!after(&[b"\x1b[B", b"\x1b[C", b"\x1b[D", b"\x1b[H", b"\x1b[F", b"\x1b[1;5C", b"\x1bOB"]));
    }

    #[test]
    fn a_sequence_split_across_two_reads_is_still_one_sequence() {
        assert!(!after(&[b"\x1b[", b"B"]));
        assert!(after(&[b"\x1b[200", b"~a\rb\x1b[201~"]));
    }

    #[test]
    fn a_read_that_is_only_esc_is_the_esc_key() {
        assert!(after(&[b"\x1b", b"y"]));
        assert!(after(&[b"\x1b", b"\x1b[200~a\rb\x1b[201~"]));
        assert!(!after(&[b"\x1b", b"\x1b[200~a\rb\x1b[201~", b"\r"]));
    }

    #[test]
    fn a_line_that_began_with_a_slash_and_was_sent_is_a_command_of_the_harnesss_own() {
        let mut input = UnsentInput::default();
        input.feed(b"/model");
        assert!(!input.take_command_sent());
        input.feed(b"\r");
        assert!(input.take_command_sent());
        assert!(input.take_enter_sent());
        assert!(!input.take_command_sent());

        let mut input = UnsentInput::default();
        input.feed(b"see /etc/hosts");
        input.feed(b"\r");
        assert!(!input.take_command_sent());

        let mut input = UnsentInput::default();
        input.feed(b"/");
        input.feed(b"\x7f");
        input.feed(b"hi");
        input.feed(b"\r");
        assert!(!input.take_command_sent());
    }

    #[test]
    fn keys_that_went_elsewhere_are_no_text_and_send_nothing_but_are_followed() {
        let mut input = UnsentInput::default();
        input.feed_elsewhere(b"y");
        input.feed_elsewhere(b"1");
        input.feed_elsewhere(b"\r");
        assert!(!input.pending());
        assert!(!input.take_enter_sent());

        let mut input = UnsentInput::default();
        input.feed(b"half a thought");
        input.feed_elsewhere(b"y");
        input.feed_elsewhere(b"\r");
        assert!(input.pending());
        assert!(!input.take_enter_sent());

        let mut input = UnsentInput::default();
        input.feed_elsewhere(b"\x1b[200~");
        input.feed(b"line\rline");
        input.feed(b"\x1b[201~");
        assert!(input.pending());
        assert!(!input.take_enter_sent());
    }
}
