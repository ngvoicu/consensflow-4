//! What the person has typed into a pane and not sent.
//!
//! The host passes every key the person types on to the pane, so it can know that a
//! half-written message sits in the prompt without reading the screen. A line the board types
//! would land on top of that draft, so while there is one the board holds its line back.
//! When in doubt this errs towards "there is a draft": only Enter sends.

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
}

impl UnsentInput {
    /// Takes the bytes the person's keys produced, in the order they were typed.
    pub fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            match self.seq {
                Seq::Escape => {
                    self.seq = match byte {
                        b'[' => {
                            self.csi.clear();
                            Seq::Csi
                        }
                        b'O' => Seq::Ss3,
                        // Alt+Enter and the like: a new line in the draft, nothing sent.
                        _ => Seq::None,
                    };
                }
                Seq::Ss3 => self.seq = Seq::None,
                Seq::Csi => {
                    if (0x40..=0x7e).contains(&byte) {
                        self.seq = Seq::None;
                        self.csi_ended(byte);
                    } else if self.csi.len() < 16 {
                        self.csi.push(byte);
                    }
                }
                Seq::None => self.plain(byte),
            }
        }
    }

    fn csi_ended(&mut self, last: u8) {
        match (self.csi.as_slice(), last) {
            (b"200", b'~') => self.in_paste = true,
            (b"201", b'~') => self.in_paste = false,
            // Enter, as terminals that report keys as sequences send it without a modifier.
            (b"13" | b"13;1", b'u') if !self.in_paste => self.chars = 0,
            _ => {}
        }
    }

    fn plain(&mut self, byte: u8) {
        match byte {
            0x1b => self.seq = Seq::Escape,
            b'\r' if !self.in_paste => self.chars = 0,
            0x7f | 0x08 => self.chars = self.chars.saturating_sub(1),
            // A new line pasted or typed into the draft is part of the draft.
            b'\r' | b'\n' => self.chars += 1,
            byte if byte < 0x20 => {}
            // One for each character, not for each byte of it.
            byte if byte & 0xc0 == 0x80 => {}
            _ => self.chars += 1,
        }
    }

    /// Whether something typed has not been sent.
    pub fn pending(&self) -> bool {
        self.chars > 0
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
    fn a_sequence_split_across_two_reads_is_still_one_sequence() {
        assert!(!after(&[b"\x1b", b"[", b"A"]));
        assert!(after(&[b"\x1b[20", b"0~", b"\r"]));
    }
}
