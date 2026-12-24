//! Faults a test has the terminals of its own process make. Only in `fault-inject` builds.

use std::sync::atomic::{AtomicU32, Ordering};

use crate::terminal_queries::ScanOutcome;

static LOST: AtomicU32 = AtomicU32::new(0);

/// Loses the answers to the next `questions` reads that ask whether the terminal takes status
/// reports (OSC 7501), whichever terminal asks: every other question is answered.
pub fn lose_status_answers(questions: u32) {
    LOST.store(questions, Ordering::SeqCst);
}

pub(crate) fn with_answers_lost(scan: ScanOutcome) -> ScanOutcome {
    lose_from(scan, &LOST)
}

fn lose_from(mut scan: ScanOutcome, left: &AtomicU32) -> ScanOutcome {
    let loses = scan.osc7501_queries_seen > 0
        && left.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1)).is_ok();
    if loses {
        scan.replies.retain(|reply| !reply.starts_with(b"\x1b]7501;"));
    }
    scan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::QueryScanner;

    #[test]
    fn only_the_status_answer_is_lost_and_only_as_often_as_asked() {
        let left = AtomicU32::new(1);
        let answered = |asked: &[u8]| lose_from(QueryScanner::new().feed(asked), &left).replies;
        let whole = QueryScanner::new().feed(b"\x1b]7501;?\x07\x1b[c").replies;
        assert_eq!(whole.len(), 2);
        assert_eq!(answered(b"\x1b[c"), whole[1..], "no status question");
        assert_eq!(answered(b"\x1b]7501;?\x07\x1b[c"), whole[1..], "the one that is lost");
        assert_eq!(answered(b"\x1b]7501;?\x07\x1b[c"), whole, "the one after it");
    }
}
