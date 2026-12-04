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
    /// After `ESC [`: whether `?`, `>`, `<`, or `=` came first is not known yet.
    Csi,
    /// Inside `ESC [ ? …`: the numbers of a private mode.
    Private,
    /// Inside `ESC [ > …`: Kitty keyboard push flags (`CSI > flags u`).
    KittyPush,
    /// Inside `ESC [ < …`: Kitty keyboard pop count (`CSI < count u`).
    KittyPop,
    /// Inside `ESC [ = …`: Kitty keyboard set flags (`CSI = flags ; mode u`).
    KittySet,
    /// Inside some other `ESC [ …`: skipped to its last byte.
    Other,
}

/// The private modes (`ESC [ ? n h` on, `ESC [ ? n l` off) and Kitty keyboard protocol stack
/// (`CSI > flags u` / `CSI < count u` / `CSI = flags ; mode u`) a pane's program has switched,
/// each as it stands now (`RM-06`).
#[derive(Debug, Clone, Default)]
pub struct Modes {
    at: At,
    numbers: Vec<u8>,
    set: BTreeMap<u16, bool>,
    /// Chronological screen-mode switches (`47`, `1047`, `1049`), deduplicated to each mode's
    /// latest state in chronological order (`RM-06`).
    screen_order: Vec<(u16, bool)>,
    /// Pushed Kitty keyboard protocol flags stack (bottom to top, capped at 16 entries).
    kitty_stack: Vec<u16>,
}

/// Modes that are not restored: "a batch of drawing is under way" lasts a moment and is
/// ended by the program itself; brought back from the middle it would hold the screen still.
const NOT_KEPT: &[u16] = &[2026];

/// The other screen, in the three ways a program may ask for it: restored before the rest,
/// since switching screens clears what was set up on the one left.
const SCREENS: &[u16] = &[47, 1047, 1049];

/// Maximum depth tracked for the Kitty keyboard protocol stack.
const KITTY_STACK_CAP: usize = 16;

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
                (At::Csi, b'>') => {
                    self.numbers.clear();
                    At::KittyPush
                }
                (At::Csi, b'<') => {
                    self.numbers.clear();
                    At::KittyPop
                }
                (At::Csi, b'=') => {
                    self.numbers.clear();
                    At::KittySet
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
                (kind @ (At::KittyPush | At::KittyPop | At::KittySet), b'0'..=b'9' | b';') => {
                    if self.numbers.len() < 32 {
                        self.numbers.push(byte);
                    }
                    kind
                }
                (At::KittyPush, b'u') => {
                    self.kitty_push();
                    At::Text
                }
                (At::KittyPop, b'u') => {
                    self.kitty_pop();
                    At::Text
                }
                (At::KittySet, b'u') => {
                    self.kitty_set();
                    At::Text
                }
                (At::KittyPush | At::KittyPop | At::KittySet, 0x40..=0x7e) => At::Text,
                (At::KittyPush | At::KittyPop | At::KittySet, _) => At::Other,
                (At::Text, _) => At::Text,
            };
        }
    }

    fn switched(&mut self, on: bool) {
        let numbers = std::mem::take(&mut self.numbers);
        for number in numbers.split(|byte| *byte == b';') {
            let Some(mode) = std::str::from_utf8(number).ok().and_then(|n| n.parse::<u16>().ok()) else {
                continue;
            };
            if NOT_KEPT.contains(&mode) {
                continue;
            }
            if SCREENS.contains(&mode) {
                self.screen_order.retain(|(existing, _)| *existing != mode);
                self.screen_order.push((mode, on));
            } else {
                self.set.insert(mode, on);
            }
        }
    }

    fn kitty_push(&mut self) {
        let raw = std::mem::take(&mut self.numbers);
        let text = std::str::from_utf8(&raw).unwrap_or_default();
        let flags = if text.is_empty() {
            0
        } else {
            let Ok(v) = text.parse::<u16>() else {
                return;
            };
            v
        };
        if self.kitty_stack.len() >= KITTY_STACK_CAP {
            self.kitty_stack.remove(0);
        }
        self.kitty_stack.push(flags);
    }

    fn kitty_pop(&mut self) {
        let raw = std::mem::take(&mut self.numbers);
        let text = std::str::from_utf8(&raw).unwrap_or_default();
        let count = if text.is_empty() {
            1usize
        } else {
            let Ok(v) = text.parse::<usize>() else {
                return;
            };
            v.max(1)
        };
        let keep = self.kitty_stack.len().saturating_sub(count);
        self.kitty_stack.truncate(keep);
    }

    fn kitty_set(&mut self) {
        let raw = std::mem::take(&mut self.numbers);
        let Ok(text) = std::str::from_utf8(&raw) else {
            return;
        };
        let mut parts = text.split(';');
        let Some(flags) = parts.next().and_then(|s| s.parse::<u16>().ok()) else {
            return;
        };
        let mode = parts.next().and_then(|s| s.parse::<u16>().ok()).unwrap_or(1);
        if self.kitty_stack.is_empty() {
            self.kitty_stack.push(0);
        }
        if let Some(top) = self.kitty_stack.last_mut() {
            match mode {
                1 => *top = flags,
                2 => *top |= flags,
                3 => *top &= !flags,
                _ => {}
            }
        }
    }

    /// What puts a terminal just opened into the modes the program has switched: screen switches
    /// in exact chronological order, then each other private mode, then any active Kitty
    /// keyboard protocol stack entries. Empty when none were switched.
    pub fn restore(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (mode, on) in &self.screen_order {
            out.extend_from_slice(format!("\x1b[?{mode}{}", if *on { 'h' } else { 'l' }).as_bytes());
        }
        for (mode, on) in &self.set {
            out.extend_from_slice(format!("\x1b[?{mode}{}", if *on { 'h' } else { 'l' }).as_bytes());
        }
        for flags in &self.kitty_stack {
            out.extend_from_slice(format!("\x1b[>{flags}u").as_bytes());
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
        // Non-mode CSI queries switch nothing.
        assert_eq!(after(&[b"\x1b[2004h\x1b[?2004$p\x1b[?u"]), "");
    }

    #[test]
    fn the_other_screen_is_restored_first_in_chronological_order_and_sync_batch_not_kept() {
        assert_eq!(after(&[b"\x1b[?2004h\x1b[?1049h\x1b[?2026h\x1b[?25l"]), "\x1b[?1049h\x1b[?25l\x1b[?2004h");
        assert_eq!(after(&[b"\x1b[?1049h\x1b[?1049l"]), "\x1b[?1049l");
        // Chronological order preserved: 1049h followed by 47l replays 1049h then 47l (not numeric 47 then 1049).
        assert_eq!(after(&[b"\x1b[?1049h\x1b[?47l"]), "\x1b[?1049h\x1b[?47l");
    }

    #[test]
    fn kitty_keyboard_protocol_push_pop_and_set_survive_trimming() {
        assert_eq!(after(&[b"\x1b[>1u"]), "\x1b[>1u");
        assert_eq!(after(&[b"\x1b[>1u\x1b[>9u\x1b[<1u"]), "\x1b[>1u");
        assert_eq!(after(&[b"\x1b[>1u\x1b[<u"]), "");
        assert_eq!(after(&[b"\x1b[", b">", b"1", b"u\x1b[=3;2u"]), "\x1b[>3u");
        assert_eq!(after(&[b"\x1b[?2004h\x1b[>1u"]), "\x1b[?2004h\x1b[>1u");
    }
}
