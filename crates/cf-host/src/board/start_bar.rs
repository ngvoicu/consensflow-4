//! Why a terminal is not started now. Whatever starts one, or ends one to start it again, asks
//! [`StartFacts::bar`], and says as whom it asks. Nothing is read here: what the answer goes by was
//! read by [`BoardRuntime::start_facts`](super::BoardRuntime::start_facts).
//!
//! Routing applies quota thresholds to new work. A running terminal's telling owns its `Hold`.
//! The caller decides whether there is work to start it for. Only the delivery loop defers starts
//! while another terminal comes up ([`waits_to_start`](super::BoardRuntime::waits_to_start)), so
//! the person's Start and Resume stay immediate.

/// All that may hold one terminal back, read at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct StartFacts {
    /// The host is closing.
    pub(super) closing: bool,
    /// The person stopped its member, or took it off the team.
    pub(super) stopped: bool,
    pub(super) archived: bool,
    pub(super) project_paused: bool,
    /// A routine waits for its member, which is started in a paused project all the same.
    pub(super) woken: bool,
    /// The end of the terminal before it is awaited: why nothing is started until then.
    pub(super) ending: Option<String>,
    /// The terminal before it, a Chief's or a Counsel's, is being ended for a Switch.
    pub(super) switching: bool,
    /// Its member's usage or credit is out.
    pub(super) blocked: bool,
    /// What the terminal before it had started may run still.
    pub(super) unconfirmed: bool,
    /// A Switch of its member is asked for, and not made yet.
    pub(super) switch_waits: bool,
    /// Its task is being moved.
    pub(super) handoff: bool,
    /// An end is awaited that holds its member back, not one of its other tasks alone.
    pub(super) member_ending: bool,
    pub(super) rests_until: Option<u64>,
    /// It failed to start as often as the board tries.
    pub(super) starts_spent: bool,
    /// It is a task's, not its member's own.
    pub(super) of_a_task: bool,
    pub(super) running: bool,
}

/// What holds a terminal back, in the order it is told in: the first that applies is the reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum StartBar {
    Closing,
    Stopped,
    Archived,
    Paused,
    /// Why, in the words for the person.
    Ending(String),
    Switching,
    Blocked,
    Unconfirmed,
    SwitchWaits,
    Handoff,
    MemberEnding,
    /// Until then, by the board's clock.
    Rests(u64),
    StartsSpent,
}

/// Who asks. Each is held back by all there is, but for what [`For::lifts`] names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum For {
    /// The board, to start a terminal by itself.
    Board,
    /// The person's Start of a member, before any of its terminals is looked at.
    Start,
    /// One terminal of a member the person started, or of a project they resumed.
    Resume,
    /// Try again, of a blocked member's held work.
    Retry,
    /// The board, to end a terminal left in its error and start it again.
    EndErrored,
    /// The same, of one whose board link is lost.
    LostLink,
}

impl StartFacts {
    /// Why `asker` may not start this terminal now. None: nothing holds it back.
    pub(super) fn bar(&self, asker: For) -> Option<StartBar> {
        // A routine opens the project for whom it asks, not for the person's Start.
        let paused = self.project_paused && !(self.woken && asker != For::Start);
        let switch_waits = self.switch_waits
            && match asker {
                // A Switch is made in a member's own terminal, and holds back no start of a task's.
                For::Board | For::Start | For::EndErrored => !self.of_a_task,
                // One that runs is left as it is until its Switch is made.
                For::Resume => !self.of_a_task && !self.running,
                For::Retry | For::LostLink => true,
            };
        let bars = [
            self.closing.then_some(StartBar::Closing),
            self.stopped.then_some(StartBar::Stopped),
            self.archived.then_some(StartBar::Archived),
            paused.then_some(StartBar::Paused),
            self.ending.clone().map(StartBar::Ending),
            self.switching.then_some(StartBar::Switching),
            self.blocked.then_some(StartBar::Blocked),
            self.unconfirmed.then_some(StartBar::Unconfirmed),
            switch_waits.then_some(StartBar::SwitchWaits),
            self.handoff.then_some(StartBar::Handoff),
            self.member_ending.then_some(StartBar::MemberEnding),
            self.rests_until.map(StartBar::Rests),
            self.starts_spent.then_some(StartBar::StartsSpent),
        ];
        bars.into_iter().flatten().find(|bar| !asker.lifts(bar))
    }
}

impl For {
    /// What does not hold this asker back.
    fn lifts(self, bar: &StartBar) -> bool {
        use StartBar::*;
        match self {
            Self::Board => false,
            // It ends that Stop and that rest, and has the board try to start again. A Switch that
            // waits is made. What concerns one terminal alone is said of that one, as `Resume`.
            Self::Start => !matches!(bar, Archived | Paused | Ending(_) | Switching | Blocked),
            // Only what is said to the person. Whatever else holds it back is found as it is started,
            // which asks as the board.
            Self::Resume => !matches!(bar, Ending(_) | Switching | Blocked | Unconfirmed | SwitchWaits | Handoff),
            // The block is what it is for. Of a move, only one still under way holds it back
            // (`held_by_move`), and its start is counted anew.
            Self::Retry => matches!(bar, Blocked | Handoff | MemberEnding | StartsSpent),
            // The Switch is made once the terminal is ended, and the start after it is counted anew.
            Self::EndErrored => matches!(bar, SwitchWaits | StartsSpent),
            Self::LostLink => matches!(bar, MemberEnding),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::For::{Board, EndErrored, LostLink, Resume, Retry, Start};
    use super::*;

    const ASKERS: [For; 6] = [Board, Start, Resume, Retry, EndErrored, LostLink];
    const UNTIL: u64 = 7;

    type Set = fn(&mut StartFacts);

    /// Every bar in its order, what makes it so, and whom it holds back.
    fn table() -> Vec<(StartBar, Set, Vec<For>)> {
        vec![
            (StartBar::Closing, |f| f.closing = true, vec![Board, Retry, EndErrored, LostLink]),
            (StartBar::Stopped, |f| f.stopped = true, vec![Board, Retry, EndErrored, LostLink]),
            (StartBar::Archived, |f| f.archived = true, vec![Board, Start, Retry, EndErrored, LostLink]),
            (StartBar::Paused, |f| f.project_paused = true, vec![Board, Start, Retry, EndErrored, LostLink]),
            (StartBar::Ending("why".to_owned()), |f| f.ending = Some("why".to_owned()), ASKERS.to_vec()),
            (StartBar::Switching, |f| f.switching = true, ASKERS.to_vec()),
            (StartBar::Blocked, |f| f.blocked = true, vec![Board, Start, Resume, EndErrored, LostLink]),
            (StartBar::Unconfirmed, |f| f.unconfirmed = true, vec![Board, Resume, Retry, EndErrored, LostLink]),
            (StartBar::SwitchWaits, |f| f.switch_waits = true, vec![Board, Resume, Retry, LostLink]),
            (StartBar::Handoff, |f| f.handoff = true, vec![Board, Resume, EndErrored, LostLink]),
            (StartBar::MemberEnding, |f| f.member_ending = true, vec![Board, EndErrored]),
            (StartBar::Rests(UNTIL), |f| f.rests_until = Some(UNTIL), vec![Board, Retry, EndErrored, LostLink]),
            (StartBar::StartsSpent, |f| f.starts_spent = true, vec![Board, LostLink]),
        ]
    }

    #[test]
    fn each_asker_is_told_the_first_bar_that_holds_it_back_in_every_combination() {
        let table = table();
        for asked in 0..1u32 << table.len() {
            let so = |at: &usize| asked & 1 << at != 0;
            let mut facts = StartFacts::default();
            (0..table.len()).filter(so).for_each(|at| table[at].1(&mut facts));
            for asker in ASKERS {
                let first = (0..table.len()).filter(so).find(|at| table[*at].2.contains(&asker));
                assert_eq!(facts.bar(asker), first.map(|at| table[at].0.clone()), "{asker:?}: {facts:?}");
            }
        }
    }

    #[test]
    fn a_routine_opens_a_paused_project_to_all_but_the_persons_start() {
        let paused = StartFacts { project_paused: true, woken: true, ..Default::default() };
        for asker in ASKERS {
            assert_eq!(paused.bar(asker), (asker == Start).then_some(StartBar::Paused), "{asker:?}");
            let archived = StartFacts { archived: true, ..paused.clone() };
            assert_eq!(archived.bar(asker), (asker != Resume).then_some(StartBar::Archived), "{asker:?}");
        }
    }

    #[test]
    fn a_waiting_switch_is_of_its_members_own_terminal_and_leaves_one_that_runs_to_a_resume() {
        let waits = |of_a_task, running| {
            let facts = StartFacts { switch_waits: true, of_a_task, running, ..Default::default() };
            ASKERS.into_iter().filter(|asker| facts.bar(*asker).is_some()).collect::<Vec<_>>()
        };
        assert_eq!(waits(false, false), [Board, Resume, Retry, LostLink]);
        assert_eq!(waits(false, true), [Board, Retry, LostLink]);
        assert_eq!(waits(true, false), [Retry, LostLink]);
        assert_eq!(waits(true, true), [Retry, LostLink]);
    }
}
