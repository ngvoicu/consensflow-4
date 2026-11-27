use std::collections::VecDeque;

pub const DEFAULT_RING_CAPACITY: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayChunk {
    pub bytes: Vec<u8>,
    pub seq: u64,
    pub truncated: bool,
}

#[derive(Debug)]
pub struct ScrollbackRing {
    capacity: usize,
    buf: VecDeque<u8>,
    start_seq: u64,
    end_seq: u64,
}

impl ScrollbackRing {
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            buf: VecDeque::with_capacity(cap.min(64 * 1024)),
            start_seq: 0,
            end_seq: 0,
        }
    }

    pub fn push(&mut self, data: &[u8]) -> u64 {
        if data.is_empty() {
            return self.end_seq;
        }
        let len = data.len();
        if len >= self.capacity {
            self.buf.clear();
            let keep_from = len - self.capacity;
            self.buf.extend(&data[keep_from..]);
            self.end_seq = self.end_seq.saturating_add(len as u64);
            self.start_seq = self.end_seq.saturating_sub(self.capacity as u64);
            return self.end_seq;
        }
        let overflow = (self.buf.len() + len).saturating_sub(self.capacity);
        if overflow > 0 {
            self.buf.drain(..overflow);
            self.start_seq = self.start_seq.saturating_add(overflow as u64);
        }
        self.buf.extend(data);
        self.end_seq = self.end_seq.saturating_add(len as u64);
        self.end_seq
    }

    pub fn seq(&self) -> u64 {
        self.end_seq
    }

    pub fn replay_since(&self, since_seq: Option<u64>) -> ReplayChunk {
        match since_seq {
            None => {
                let bytes: Vec<u8> = self.buf.iter().copied().collect();
                ReplayChunk {
                    bytes,
                    seq: self.end_seq,
                    truncated: self.start_seq > 0,
                }
            }
            Some(cursor) if cursor >= self.end_seq => ReplayChunk {
                bytes: Vec::new(),
                seq: self.end_seq,
                truncated: false,
            },
            Some(cursor) if cursor < self.start_seq => {
                let bytes: Vec<u8> = self.buf.iter().copied().collect();
                ReplayChunk {
                    bytes,
                    seq: self.end_seq,
                    truncated: true,
                }
            }
            Some(cursor) => {
                let offset = usize::try_from(cursor - self.start_seq).unwrap_or(0);
                let bytes: Vec<u8> = self.buf.iter().skip(offset).copied().collect();
                ReplayChunk {
                    bytes,
                    seq: self.end_seq,
                    truncated: false,
                }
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
}
