use std::collections::VecDeque;

use crate::modes::Modes;

pub const DEFAULT_RING_CAPACITY: usize = 2 * 1024 * 1024;

/// Maximum bytes scanned when skipping an orphaned CSI/OSC tail after ring eviction.
const MAX_ESCAPE_TRIM: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayChunk {
    pub bytes: Vec<u8>,
    pub seq: u64,
    pub truncated: bool,
}

/// Minimal escape-sequence state tracker for bytes evicted from the front of the ring so
/// boundary trimming knows whether eviction split a CSI or OSC sequence (`ARCH-26`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum TrimState {
    #[default]
    Ground,
    Esc,
    Csi,
    Osc,
    OscEsc,
}

impl TrimState {
    fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            *self = match (*self, b) {
                (Self::Ground, 0x1b) => Self::Esc,
                (Self::Ground, _) => Self::Ground,
                (Self::Esc, b'[') => Self::Csi,
                (Self::Esc, b']') => Self::Osc,
                (Self::Esc, 0x1b) => Self::Esc,
                (Self::Esc, _) => Self::Ground,
                (Self::Csi, 0x40..=0x7e) => Self::Ground,
                (Self::Csi, 0x1b) => Self::Esc,
                (Self::Csi, _) => Self::Csi,
                (Self::Osc, 0x07) => Self::Ground,
                (Self::Osc, 0x1b) => Self::OscEsc,
                (Self::Osc, _) => Self::Osc,
                (Self::OscEsc, b'\\') => Self::Ground,
                (Self::OscEsc, b'[') => Self::Csi,
                (Self::OscEsc, b']') => Self::Osc,
                (Self::OscEsc, 0x1b) => Self::Esc,
                (Self::OscEsc, _) => Self::Ground,
            };
        }
    }
}

#[derive(Debug)]
pub struct ScrollbackRing {
    capacity: usize,
    buf: VecDeque<u8>,
    start_seq: u64,
    end_seq: u64,
    /// The modes the program had switched in what the ring no longer holds: read from each
    /// byte as it leaves. A history that has lost its beginning is given with these in
    /// front, so that a terminal shown it is as the program had set it up by then.
    lost: Modes,
    /// Escape-sequence state at the exact cut point `start_seq`.
    lost_trim: TrimState,
}

impl ScrollbackRing {
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            buf: VecDeque::with_capacity(cap.min(64 * 1024)),
            start_seq: 0,
            end_seq: 0,
            lost: Modes::default(),
            lost_trim: TrimState::Ground,
        }
    }

    fn record_evicted(&mut self, slice: &[u8]) {
        self.lost.feed(slice);
        self.lost_trim.feed(slice);
    }

    /// Evicts `count` bytes from the front of `self.buf` without allocating an intermediate `Vec`
    /// (`ARCH-26`), feeding them into `self.lost` and `self.lost_trim`.
    fn evict_front(&mut self, count: usize) {
        let count = count.min(self.buf.len());
        if count == 0 {
            return;
        }
        let (front, back) = self.buf.as_slices();
        let from_front = count.min(front.len());
        self.lost.feed(&front[..from_front]);
        self.lost_trim.feed(&front[..from_front]);
        let remaining = count - from_front;
        if remaining > 0 {
            self.lost.feed(&back[..remaining]);
            self.lost_trim.feed(&back[..remaining]);
        }
        self.buf.drain(..count);
        self.start_seq = self.start_seq.saturating_add(count as u64);
    }

    /// Advances past an orphaned CSI/OSC tail or UTF-8 continuation bytes left at the front of
    /// `self.buf` after ring eviction so truncated replays always begin on a clean character and
    /// escape-sequence boundary (`ARCH-26`).
    fn trim_to_clean_boundary(&mut self) {
        if self.start_seq == 0 || self.buf.is_empty() {
            return;
        }
        // Step 1: If eviction ended mid-CSI/OSC/ESC, consume up to the terminator (bounded).
        if self.lost_trim != TrimState::Ground {
            let mut extra = 0usize;
            let mut probe = self.lost_trim;
            let limit = self.buf.len().min(MAX_ESCAPE_TRIM);
            while extra < limit && probe != TrimState::Ground {
                let b = self.buf[extra];
                probe.feed(&[b]);
                extra += 1;
            }
            if extra > 0 {
                self.evict_front(extra);
            }
        }
        // Step 2: Skip any orphaned UTF-8 continuation bytes (`10xxxxxx`, at most 3 bytes).
        let mut utf8_skip = 0usize;
        while utf8_skip < 3 && utf8_skip < self.buf.len() && (self.buf[utf8_skip] & 0xc0) == 0x80 {
            utf8_skip += 1;
        }
        if utf8_skip > 0 {
            self.evict_front(utf8_skip);
        }
    }

    pub fn push(&mut self, data: &[u8]) -> u64 {
        if data.is_empty() {
            return self.end_seq;
        }
        let len = data.len();
        if len >= self.capacity {
            // Everything held, and the beginning of this piece, leaves at once (zero alloc).
            self.evict_front(self.buf.len());
            let keep_from = len - self.capacity;
            self.record_evicted(&data[..keep_from]);
            self.start_seq = self.start_seq.saturating_add(keep_from as u64);
            self.buf.extend(&data[keep_from..]);
            self.end_seq = self.end_seq.saturating_add(len as u64);
            self.trim_to_clean_boundary();
            return self.end_seq;
        }
        let overflow = (self.buf.len() + len).saturating_sub(self.capacity);
        if overflow > 0 {
            self.evict_front(overflow);
        }
        self.buf.extend(data);
        self.end_seq = self.end_seq.saturating_add(len as u64);
        if overflow > 0 {
            self.trim_to_clean_boundary();
        }
        self.end_seq
    }

    pub fn seq(&self) -> u64 {
        self.end_seq
    }

    /// Everything the ring holds, with the modes that were switched in what it no longer
    /// holds in front. Nothing is in front while the ring still holds its beginning.
    fn all_held(&self) -> Vec<u8> {
        let prefix = if self.start_seq > 0 { self.lost.restore() } else { Vec::new() };
        let mut bytes = Vec::with_capacity(prefix.len() + self.buf.len());
        bytes.extend_from_slice(&prefix);
        let (front, back) = self.buf.as_slices();
        bytes.extend_from_slice(front);
        bytes.extend_from_slice(back);
        bytes
    }

    pub fn replay_since(&self, since_seq: Option<u64>) -> ReplayChunk {
        match since_seq {
            None => ReplayChunk { bytes: self.all_held(), seq: self.end_seq, truncated: self.start_seq > 0 },
            Some(cursor) if cursor >= self.end_seq => {
                ReplayChunk { bytes: Vec::new(), seq: self.end_seq, truncated: false }
            }
            Some(cursor) if cursor < self.start_seq => {
                ReplayChunk { bytes: self.all_held(), seq: self.end_seq, truncated: true }
            }
            Some(cursor) => {
                let offset = usize::try_from(cursor - self.start_seq).unwrap_or(0);
                let bytes: Vec<u8> = self.buf.iter().skip(offset).copied().collect();
                ReplayChunk { bytes, seq: self.end_seq, truncated: false }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replays_full_and_incremental_without_truncation() {
        let mut ring = ScrollbackRing::new(16);
        assert_eq!(ring.push(b"hello "), 6);
        assert_eq!(ring.push(b"world"), 11);

        let full = ring.replay_since(None);
        assert_eq!(full.bytes, b"hello world");
        assert_eq!(full.seq, 11);
        assert!(!full.truncated);

        let inc = ring.replay_since(Some(6));
        assert_eq!(inc.bytes, b"world");
        assert_eq!(inc.seq, 11);
        assert!(!inc.truncated);

        let empty = ring.replay_since(Some(11));
        assert!(empty.bytes.is_empty());
        assert!(!empty.truncated);
    }

    #[test]
    fn a_history_that_lost_its_beginning_begins_with_the_modes_that_were_set_there() {
        let mut ring = ScrollbackRing::new(32);
        ring.push(b"\x1b[?2004h\x1b[?1004h");
        let whole = ring.replay_since(None);
        assert!(!whole.truncated);
        assert_eq!(whole.bytes, b"\x1b[?2004h\x1b[?1004h");

        ring.push(&[b'x'; 40]);
        let cut = ring.replay_since(None);
        assert!(cut.truncated);
        assert_eq!(cut.bytes, [&b"\x1b[?1004h\x1b[?2004h"[..], &[b'x'; 32][..]].concat());
        assert_eq!(cut.seq, ring.seq());

        let behind = ring.replay_since(Some(3));
        assert!(behind.truncated);
        assert!(behind.bytes.starts_with(b"\x1b[?1004h\x1b[?2004h"));

        ring.push(b"\x1b[?1004l");
        ring.push(&[b'y'; 40]);
        ring.push(b"\x1b[?1049h");
        let later = ring.replay_since(None);
        assert!(later.bytes.starts_with(b"\x1b[?1004l\x1b[?2004h"), "{:?}", String::from_utf8_lossy(&later.bytes));
        assert!(later.bytes.ends_with(b"\x1b[?1049h"));

        let mut ring = ScrollbackRing::new(8);
        ring.push(b"\x1b[?2004hABCDEFGHIJ");
        let cut = ring.replay_since(None);
        assert_eq!(cut.bytes, b"\x1b[?2004hCDEFGHIJ");
    }

    #[test]
    fn wraps_and_flags_truncation_for_stale_cursors() {
        let mut ring = ScrollbackRing::new(8);
        ring.push(b"01234567");
        ring.push(b"ABCD");
        assert_eq!(ring.seq(), 12);

        let stale = ring.replay_since(Some(2));
        assert_eq!(stale.bytes, b"4567ABCD");
        assert!(stale.truncated);

        let exact = ring.replay_since(Some(4));
        assert_eq!(exact.bytes, b"4567ABCD");
        assert!(!exact.truncated);

        let fresh = ring.replay_since(Some(8));
        assert_eq!(fresh.bytes, b"ABCD");
        assert!(!fresh.truncated);
    }

    #[test]
    fn oversized_chunk_keeps_tail_only() {
        let mut ring = ScrollbackRing::new(4);
        ring.push(b"abcdefghij");
        let full = ring.replay_since(None);
        assert_eq!(full.bytes, b"ghij");
        assert_eq!(full.seq, 10);
        assert!(full.truncated);
    }

    #[test]
    fn overflow_trims_on_utf8_and_csi_osc_boundaries() {
        // UTF-8: 3x "é" (2 bytes each = 6 bytes) into capacity 5 would split the first "é".
        let mut ring = ScrollbackRing::new(5);
        ring.push("ééé".as_bytes());
        let replay = ring.replay_since(None);
        assert!(replay.truncated);
        assert_eq!(std::str::from_utf8(&replay.bytes).unwrap(), "éé");
        assert_eq!(replay.seq, 6);

        // CSI split: "\x1b[38;2;255;0;0mhello" (20 bytes) into capacity 12 splits inside CSI.
        let mut ring = ScrollbackRing::new(12);
        ring.push(b"\x1b[38;2;255;0;0mhello");
        let replay = ring.replay_since(None);
        assert!(replay.truncated);
        assert_eq!(replay.bytes, b"hello");

        // OSC split: "\x1b]0;window title\x07world" (22 bytes) into capacity 12 splits inside OSC.
        let mut ring = ScrollbackRing::new(12);
        ring.push(b"\x1b]0;window title\x07world");
        let replay = ring.replay_since(None);
        assert!(replay.truncated);
        assert_eq!(replay.bytes, b"world");
    }
}
