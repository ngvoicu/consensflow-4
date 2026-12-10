//! Harness errors in a row of a team member's: an error of its harness's own that stood, was
//! no provider's refusal, and that no backup took. [`CONSECUTIVE_ERROR_COOLDOWN_AFTER`] such in a
//! row rest the member, as a refusal would, so that the board does not give it work to fail on
//! again. Counted by member, not by terminal: a task's terminal is forgotten with its task, and
//! the member's next task is the same member failing again.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

/// How many harness errors in a row (see the module) put a member that takes tasks on a rest.
pub(super) const CONSECUTIVE_ERROR_COOLDOWN_AFTER: u32 = 2;
/// Why a member rests for its errors in a row, as the board shows it.
pub(super) const REPEATED_ERRORS: &str = "repeated harness errors";

/// By member: how many harness errors in a row it had since it last got over one. Held alone:
/// no other lock is taken while it is held.
#[derive(Default)]
pub(super) struct ErrorStreaks(Mutex<HashMap<i64, u32>>);

impl ErrorStreaks {
    /// One more error of `member_id`'s in a row. Whether that made `threshold`: the count then
    /// starts again, so that the member rests once for them.
    pub(super) fn record(&self, member_id: i64, threshold: u32) -> bool {
        let mut streaks = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let count = streaks.entry(member_id).or_default();
        *count = count.saturating_add(1);
        let reached = *count >= threshold;
        if reached {
            streaks.remove(&member_id);
        }
        reached
    }

    /// `member_id` got over its errors (a turn that ended well, a result, a restart or a change
    /// of what it runs on): its count starts again.
    pub(super) fn clear(&self, member_id: i64) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).remove(&member_id);
    }

    /// How many errors in a row `member_id` has had.
    #[cfg(test)]
    pub(super) fn count(&self, member_id: i64) -> u32 {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).get(&member_id).copied().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_streak_reaches_its_threshold_once_then_starts_again_and_is_kept_by_member() {
        let streaks = ErrorStreaks::default();
        assert!(!streaks.record(1, 2));
        assert!(!streaks.record(2, 2));
        assert!(streaks.record(1, 2));
        assert_eq!((streaks.count(1), streaks.count(2)), (0, 1));
        assert!(!streaks.record(1, 2));
        streaks.clear(1);
        assert!(!streaks.record(1, 2));
        assert!(streaks.record(1, 2));
        // A threshold of one rests at the first.
        assert!(streaks.record(3, 1));
    }
}
