//! Project Routines by this host's clock: each delivery pass goes on with them, and whom a run waits
//! for is woken while the rest of a paused project stays closed. When one runs, whom it asks and what
//! comes of it are the engine's to say ([`cf_engine::Board::routines_tick`]).

use std::sync::MutexGuard;

use super::*;

/// How soon a pass looks at the routines again at the earliest: a time already past never has passes
/// follow each other without a rest.
const LOOK_LEAST: Duration = Duration::from_secs(1);
/// And at the latest: a computer that woke is noticed as soon.
const LOOK_MOST: Duration = Duration::from_secs(60);
/// The time of day and the time spent awake may drift apart by this much with no sleep between.
const DRIFT_MOST_MS: u64 = 1_000;

/// Whom the board does not start by itself.
#[derive(Debug, Default)]
pub(super) struct Paused {
    /// The projects whose members it does not start: every project that was on the board when this
    /// host opened it, until the person resumes it; and one the person closed. Kept for this run of
    /// the host and nowhere else: a host that is started again opens every project paused. A project
    /// added in this run is not in it.
    pub(super) projects: HashSet<i64>,
    /// The members a routine waits for now, in any project: each is started all the same, until its
    /// part is done ([`BoardRuntime::wake_awaited`]).
    pub(super) awake: HashSet<i64>,
}

impl Paused {
    pub(super) fn holds(&self, member: &Member) -> bool {
        self.projects.contains(&member.project_id) && !self.awake.contains(&member.id)
    }
}

impl BoardRuntime {
    pub(super) fn paused(&self) -> MutexGuard<'_, Paused> {
        self.paused.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether `member` waits for its project to be resumed. Asked wherever a terminal is started or
    /// seen to for one member; what concerns a task or the project goes by [`Self::is_paused`].
    pub(super) fn is_member_paused(&self, member: &Member) -> bool {
        self.paused().holds(member)
    }

    /// Looks anew whom the runs wait for, with the board's turn held, after anything that may have
    /// changed it. A terminal that failed to start before is tried again for one newly waited for.
    pub(super) fn wake_awaited(&self) {
        let awaited = match self.board.routines_awaited() {
            Ok(awaited) => awaited,
            Err(error) => return tracing::warn!(op = "routines_awaited", %error, "board side-effect failed"),
        };
        let before = std::mem::replace(&mut self.paused().awake, awaited.clone());
        self.rearm_failed_starts(&(&awaited - &before));
    }

    /// Goes on with the routines of every project. What it asks anybody goes out in the same pass.
    pub(super) fn run_routines(&self) {
        // Where there are none, no pass takes the turn for them.
        if matches!(self.board.routines_next_at(), Ok(None)) {
            return;
        }
        let Some(_turn) = self.turn_if_free() else { return };
        self.wait_out_a_sleep();
        let cannot_start: HashMap<i64, String> = self
            .slots()
            .iter()
            .filter(|(key, slot)| key.task.is_none() && slot.live.is_none() && slot.failed_starts >= START_TRIES)
            .map(|(key, slot)| {
                let why = slot.start_error.as_deref().unwrap_or("it ended at once").trim_end_matches('.');
                (key.member, format!("its terminal did not start ({why})"))
            })
            .collect();
        let tick = match self.board.routines_tick(&cannot_start) {
            Ok(tick) => tick,
            Err(error) => return tracing::warn!(op = "routines_tick", %error, "board side-effect failed"),
        };
        self.wake_awaited();
        self.rearm_failed_starts(&tick.asked);
        for project in tick.projects {
            if let Ok(Some(project)) = self.board.ledger().project(project) {
                self.touched(&project);
            }
        }
    }

    /// How long the computer has been awake, in milliseconds, counted from one moment for as long as this
    /// host runs. The uptime stands still in a sleep on macOS and Linux. On Windows it goes on, and the
    /// system has a count of its own that does not, from when it was started.
    pub(super) fn awake_ms(&self) -> u64 {
        #[cfg(windows)]
        {
            system_awake_ms()
        }
        #[cfg(not(windows))]
        {
            self.uptime_ms().as_u64()
        }
    }

    /// The time spent awake stands still while the computer sleeps, and the time of day does not: seen
    /// from both, the count began later than it did before. The agents slept as long, and a run waits for
    /// them as much longer. A clock set forward looks the same, and one set back changes nothing.
    fn wait_out_a_sleep(&self) {
        let began = self.wall_now().saturating_sub_ms(self.awake_ms());
        let slept = {
            let mut seen = self.seen_to_begin_ms.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let later = began.saturating_sub(*seen);
            if (1..=DRIFT_MOST_MS).contains(&later) {
                return;
            }
            *seen = began;
            later
        };
        if slept > 0 {
            warn_err("routines_slept", self.board.routines_slept(slept));
        }
    }

    /// How long until a pass is to look at the routines again. None where no routine is on and none
    /// runs: an idle host sleeps on.
    pub(super) fn next_routine_look(&self) -> Option<Duration> {
        let at = self.board.routines_next_at().ok().flatten()?;
        Some(Duration::from_millis(at.saturating_sub(self.board.now())).clamp(LOOK_LEAST, LOOK_MOST))
    }

    /// As this host opens: what no host saw to meanwhile is seen to, and a member a run waits for that
    /// had read what it is asked, and was cut off in that turn, is asked again. Nothing else would start
    /// it: nothing waits there unread.
    pub(super) fn reopen_routines(&self) {
        self.run_routines();
        let awake = self.paused().awake.clone();
        for member in awake {
            if self.next_unread(PaneKey::own(member)).is_none() {
                warn_err("recover_cut_turn", lifecycle::recover_cut_turn(&self.board, member, None));
            }
        }
    }
}

#[cfg(windows)]
fn system_awake_ms() -> u64 {
    let mut hundreds_of_ns = 0;
    // SAFETY: it writes one u64 where it is told to, which is there for all of the call. It fails for
    // a null pointer alone.
    unsafe { windows_sys::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime(&mut hundreds_of_ns) };
    hundreds_of_ns / 10_000
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn the_system_counts_the_time_it_is_awake() {
        let (began, before) = (Instant::now(), system_awake_ms());
        std::thread::sleep(Duration::from_millis(300));
        let (counted, passed) = (system_awake_ms() - before, began.elapsed().as_millis() as u64);
        assert!(counted.abs_diff(passed) < 100, "{counted} ms of {passed}");
    }
}
