//! The modes a pane's program has switched on in its terminal, kept as the program switches
//! them, so that a terminal shown the pane from the middle of its history can be put into
//! them first.
//!
//! A program says once, near its start, how it wants its terminal: pastes in brackets, the
//! other screen, the mouse and focus reported, the arrow keys in their other form. A pane's
//! history is a ring that loses its beginning. A window given a history without that
//! beginning would not bracket a paste, and the board, reading the person's keys, would take
//! the line ends in the paste for Enter.

use std::collections::BTreeMap;

/// What the scanner is in the middle of, from one piece of output to the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum At {
    #[default]
    Text,
    /// After ESC.
    Escape,
    /// After `ESC [`: whether `?` came first is not known yet.
    Csi,
    /// Inside `ESC [ ? …`: the numbers of a private mode.
    Private,
    /// Inside some other `ESC [ …`: skipped to its last byte.
    Other,
}

/// The private modes (`ESC [ ? n h` on, `ESC [ ? n l` off) a pane's program has switched,
/// each as it stands now.
#[derive(Debug, Clone, Default)]
pub struct Modes {
    at: At,
    numbers: Vec<u8>,
    set: BTreeMap<u16, bool>,
}

/// Modes that are not restored: "a batch of drawing is under way" lasts a moment and is
/// ended by the program itself; brought back from the middle it would hold the screen still.
const NOT_KEPT: &[u16] = &[2026];

/// The other screen, in the three ways a program may ask for it: restored before the rest,
/// since switching screens clears what was set up on the one left.
const SCREENS: &[u16] = &[47, 1047, 1049];

impl Modes {
    /// Takes the next piece of what the pane's program wrote.
    pub fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.at = match (self.at, byte) {
                (_, 0x1b) => At::Escape,
                (At::Escape, b'[') => At::Csi,
                (At::Escape, _) => At::Text,
                (At::Csi, b'?') => {
                    self.numbers.clear();
                    At::Private
                }
                (At::Csi | At::Other, 0x40..=0x7e) => At::Text,
                (At::Csi | At::Other, _) => At::Other,
                (At::Private, b'0'..=b'9' | b';') => {
                    if self.numbers.len() < 64 {
                        self.numbers.push(byte);
                    }
                    At::Private
                }
                (At::Private, b'h' | b'l') => {
                    self.switched(byte == b'h');
                    At::Text
                }
                (At::Private, 0x40..=0x7e) => At::Text,
                (At::Private, _) => At::Other,
                (At::Text, _) => At::Text,
            };
        }
    }

    fn switched(&mut self, on: bool) {
        let numbers = std::mem::take(&mut self.numbers);
        for number in numbers.split(|byte| *byte == b';') {
            let Some(mode) = std::str::from_utf8(number).ok().and_then(|n| n.parse::<u16>().ok())
            else {
                continue;
            };
            if !NOT_KEPT.contains(&mode) {
                self.set.insert(mode, on);
            }
        }
    }

    /// What puts a terminal just opened into the modes the program has switched: the screen
    /// first, then each other mode, on or off as it stands. Empty when it switched none.
    pub fn restore(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let screens = self.set.iter().filter(|(mode, _)| SCREENS.contains(mode));
        let rest = self.set.iter().filter(|(mode, _)| !SCREENS.contains(mode));
        for (mode, on) in screens.chain(rest) {
            out.extend_from_slice(format!("\x1b[?{mode}{}", if *on { 'h' } else { 'l' }).as_bytes());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(pieces: &[&[u8]]) -> String {
        let mut modes = Modes::default();
        for piece in pieces {
            modes.feed(piece);
        }
        String::from_utf8(modes.restore()).unwrap()
    }

    #[test]
    fn the_modes_a_program_switched_are_kept_as_they_stand() {
        // Bracketed paste, focus and the mouse on; the cursor hidden; then the mouse off.
        assert_eq!(
            after(&[b"hello\x1b[?2004h\x1b[?1004h\x1b[?1000h\x1b[?25l text \x1b[?1000l"]),
            "\x1b[?25l\x1b[?1000l\x1b[?1004h\x1b[?2004h"
        );
        // Nothing switched: nothing to restore.
        assert_eq!(after(&[b"plain \x1b[31mred\x1b[0m \x1b[2J\x1b[10;5H"]), "");
    }

    #[test]
    fn several_modes_in_one_sequence_and_a_sequence_cut_across_pieces_are_read() {
        assert_eq!(after(&[b"\x1b[?1000;1006h"]), "\x1b[?1000h\x1b[?1006h");
        assert_eq!(after(&[b"\x1b", b"[", b"?20", b"04", b"h"]), "\x1b[?2004h");
        // A sequence that is not a private mode, however alike, switches nothing.
        assert_eq!(after(&[b"\x1b[2004h\x1b[?2004$p\x1b[?u\x1b[>1u"]), "");
    }

    #[test]
    fn the_other_screen_is_restored_first_and_a_batch_of_drawing_is_not_kept() {
        assert_eq!(
            after(&[b"\x1b[?2004h\x1b[?1049h\x1b[?2026h\x1b[?25l"]),
            "\x1b[?1049h\x1b[?25l\x1b[?2004h"
        );
        assert_eq!(after(&[b"\x1b[?1049h\x1b[?1049l"]), "\x1b[?1049l");
    }
}
