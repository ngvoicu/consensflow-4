//! Slot routing and FIFO dispatch (`A2-01`, `A2-02`): which slot a routed task goes to, who
//! runs a slot now, and giving each free slot its next task in line.

use cf_ledger::{Member, Party, Route, Task};
use cf_proto::board::task_label;
use cf_proto::{MemberRole, NextTry, Tier};

use super::{Board, BoardError};

impl Board {
    /// The slot a task asked of a role and tier goes to: that slot when a member holds it, or
    /// the nearest held non-Critical tier, falling back to `Critical` only when no non-Critical
    /// tier holds the role (`A2-02`). Tier-less roles resolve directly to `tier: None`.
    ///
    /// Compares effective role pools (`Advisor` pooled with `Architect`) while returning the
    /// **input `role`** so existing legacy `advisor` routes are never rewritten on dispatch.
    pub(super) fn route_for(
        &self,
        project_id: i64,
        role: MemberRole,
        asked: Option<Tier>,
    ) -> Result<Route, BoardError> {
        let effective = role.effective();
        if !effective.has_tier() {
            return Ok(Route { role, tier: None, asked: None });
        }
        let asked = asked.unwrap_or_default();
        let held: Vec<Tier> = self
            .ledger
            .members(project_id)?
            .iter()
            .flat_map(Member::slots)
            .filter(|(held, _)| *held == effective)
            .filter_map(|(_, tier)| tier)
            .collect();
        Ok(match asked.nearest_first().into_iter().find(|tier| held.contains(tier)) {
            Some(tier) => Route { role, tier: Some(tier), asked: (tier != asked).then_some(asked) },
            None => Route { role, tier: Some(asked), asked: None },
        })
    }

    /// Resolves the primary slot-holding member for `member` (either `member` itself or the
    /// primary whose backup it is).
    pub(super) fn slot_primary_of(&self, member: &Member) -> Result<Member, BoardError> {
        match member.backup_of {
            Some(primary_id) => Ok(self.ledger.member(primary_id)?.unwrap_or_else(|| member.clone())),
            None => Ok(member.clone()),
        }
    }

    /// Single source of truth for whether a slot (primary + backup combined) is free to take
    /// a new active task (`A2-01`). Upgraded stores with >1 active task in a slot keep them
    /// running and stay busy until every active task in the slot is accepted or cancelled.
    pub(super) fn slot_is_free(&self, member: &Member) -> Result<bool, BoardError> {
        if !member.role.takes_tasks() {
            return Ok(self.ledger.open_task_of(member.id)?.is_none());
        }
        let primary = self.slot_primary_of(member)?;
        if self.ledger.open_task_of(primary.id)?.is_some() {
            return Ok(false);
        }
        if let Some(backup) = self.ledger.backup_of(primary.id)? {
            if self.ledger.open_task_of(backup.id)?.is_some() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Who executes the next routed task for `primary`'s slot right now: `None` when the primary
    /// is stopped/left or the slot (primary or backup) already holds an active task; while the
    /// primary rests (an active cooldown), its unstopped, un-resting backup, or `None` when it
    /// has none (a lead, or a worker without a backup: the task waits in line for the rest to
    /// end); else the primary (`A2-01`, `ARCH-21`, `A11-06`).
    fn slot_runner(&self, primary: &Member) -> Result<Option<Member>, BoardError> {
        if primary.left || primary.stopped || !self.slot_is_free(primary)? {
            return Ok(None);
        }
        let now = self.now();
        if self.ledger.member_cooldown_active(primary.id, now)?.is_some() {
            return self.eligible_backup_for(primary, now);
        }
        Ok(Some(primary.clone()))
    }

    /// What `member`'s slot does with its next new task (`QM-07`), read from the slot rule
    /// itself: the task in hand that keeps the slot busy (a held one by the ledger's one test,
    /// [`cf_ledger::Ledger::task_held`]), or else whether [`Self::slot_runner`] would give it to
    /// `member`. A member that holds no work (a lead's backup row included: it swaps in place),
    /// is stopped or has left, or whose free slot runs another member next, takes nothing:
    /// [`NextTry::NotRunning`]. Whether its project is paused is the host's to add.
    pub fn next_try(&self, member: &Member) -> Result<NextTry, BoardError> {
        let swaps_in_place = member.backup_of.is_some() && !member.role.takes_tasks();
        if member.left || member.stopped || !member.role.holds_work() || swaps_in_place {
            return Ok(NextTry::NotRunning);
        }
        let primary = self.slot_primary_of(member)?;
        if primary.left || primary.stopped {
            return Ok(NextTry::NotRunning);
        }
        // The same members, in the same order, as `slot_is_free` asks.
        let backup = if primary.role.takes_tasks() { self.ledger.backup_of(primary.id)? } else { None };
        for holder in std::iter::once(&primary).chain(backup.as_ref()) {
            if let Some(task) = self.ledger.open_task_of(holder.id)? {
                let label = task_label(task.id);
                return Ok(if self.ledger.task_held(task.id)? {
                    NextTry::AfterHeld { task: label }
                } else {
                    NextTry::AfterTask { task: label, on: holder.name.clone() }
                });
            }
        }
        Ok(match self.slot_runner(&primary)? {
            Some(runner) if runner.id == member.id => NextTry::TriesFirst,
            _ => NextTry::NotRunning,
        })
    }

    /// The backup that runs `primary`'s next task while `primary` rests: its unstopped,
    /// un-resting backup. Only taking roles move a task to a separate backup row (a lead swaps
    /// runs in place), and a backup has none of its own (`A11-06`).
    pub(super) fn eligible_backup_for(&self, primary: &Member, now: u64) -> Result<Option<Member>, BoardError> {
        if !primary.role.takes_tasks() {
            return Ok(None);
        }
        match self.ledger.backup_of(primary.id)? {
            Some(b) if !b.stopped && !b.left && self.ledger.member_cooldown_active(b.id, now)?.is_none() => Ok(Some(b)),
            _ => Ok(None),
        }
    }

    /// Who runs a task given by name to `member` now, its slot being free: `member`; while
    /// `member` rests, its eligible backup, except for a continuation (`--after`), whose
    /// archived session is `member`'s, and for a held task moved to `member` by whoever asked
    /// (QM-05), whose move named `member`; else nobody, and the task waits in `member`'s line.
    pub(super) fn named_runner(&self, task: &Task, member: &Member, now: u64) -> Result<Option<Member>, BoardError> {
        if self.ledger.member_cooldown_active(member.id, now)?.is_none() {
            return Ok(Some(member.clone()));
        }
        if task.continue_from_task_id.is_some() || self.held_move_waits_for_its_member(task)? {
            return Ok(None);
        }
        self.eligible_backup_for(member, now)
    }

    /// Who takes a task of a role and tier now: checks every instance holding `(role, tier)` in
    /// order, preferring the first free primary (not on cooldown), else the first free unstopped
    /// backup of an instance currently on cooldown. Returns `None` when every instance is stopped
    /// or busy so the task lines up in FIFO order.
    #[cfg(test)]
    #[allow(dead_code)]
    pub(super) fn free_member_for(&self, project_id: i64, route: &Route) -> Result<Option<Member>, BoardError> {
        self.free_member_for_blind(project_id, route, false).map(|(runner, _)| runner)
    }

    /// As [`Self::free_member_for`], and when `blind == true` skips any free runner whose harness
    /// arguments explicitly name/resume a conversation, returning `(runner, saw_resume_blocked)`
    /// so callers can refuse rather than strand a routed blind task (`B2` / T-1500).
    pub(super) fn free_member_for_blind(
        &self,
        project_id: i64,
        route: &Route,
        blind: bool,
    ) -> Result<(Option<Member>, Option<Member>), BoardError> {
        if route.role.effective() == MemberRole::Architect && self.has_architect_rules_conflict()? {
            return Ok((None, None));
        }
        let holders = self.holders(project_id, route.role, route.tier)?;
        let mut fallback_backup = None;
        let mut blocked_runner = None;
        for primary in &holders {
            if let Some(runner) = self.slot_runner(primary)? {
                if blind && self.member_blocks_blind(&runner) {
                    if blocked_runner.is_none() {
                        blocked_runner = Some(runner);
                    }
                    continue;
                }
                if runner.id == primary.id {
                    return Ok((Some(runner), blocked_runner));
                }
                if fallback_backup.is_none() {
                    fallback_backup = Some(runner);
                }
            }
        }
        Ok((fallback_backup, blocked_runner))
    }

    /// Returns `true` when `member` (or its primary, if `member` is a backup) currently holds the
    /// resolved slot for a waiting routed task `was`, used to keep `MemberChange` from adding
    /// conversation-naming/resume args onto a member targeted by an open/lined blind task.
    pub fn member_holds_route_slot(&self, project_id: i64, member: &Member, was: Route) -> Result<bool, BoardError> {
        let primary = self.slot_primary_of(member)?;
        let resolved = self.route_for(project_id, was.role, was.asked.or(was.tier))?;
        Ok(self.holders(project_id, resolved.role, resolved.tier)?.iter().any(|h| h.id == primary.id))
    }

    /// Unified FIFO dispatcher for one slot (`A2-01`): if the slot (primary + backup) is free,
    /// picks the single unblocked `Lined` task with the lowest `(lined_seq, id)` across BOTH
    /// named tasks for the slot and routed waiting tasks targeting the slot, and gives it.
    pub(super) fn dispatch_next_for_slot(&self, member_id: i64) -> Result<(), BoardError> {
        self.dispatch_next_for_slot_but(member_id, None)
    }

    /// [`Self::dispatch_next_for_slot`], never giving `but`: a task the change that frees the slot
    /// has just put in line for a member of that slot, before its own fact says whose it is
    /// ([`Board::move_held_task`]). Every other task goes as that dispatch gives it.
    pub(super) fn dispatch_next_for_slot_but(&self, member_id: i64, but: Option<i64>) -> Result<(), BoardError> {
        let Some(member) = self.ledger.member(member_id)?.filter(|m| !m.left && m.role.holds_work()) else {
            return Ok(());
        };
        let primary = self.slot_primary_of(&member)?;
        if primary.left || !self.slot_is_free(&primary)? {
            return Ok(());
        }
        let backup = if primary.role.takes_tasks() { self.ledger.backup_of(primary.id)? } else { None };

        enum Candidate {
            Named { task: Task, target: Member },
            Routed { task: Task, route: Route, was: Route, runner: Member },
        }
        impl Candidate {
            fn fifo_key(&self) -> (i64, i64) {
                let task = match self {
                    Self::Named { task, .. } | Self::Routed { task, .. } => task,
                };
                (task.lined_seq.unwrap_or(i64::MAX), task.id)
            }
        }

        let mut best: Option<Candidate> = None;
        let mut consider = |cand: Candidate| {
            let take = match &best {
                None => true,
                Some(current) => cand.fifo_key() < current.fifo_key(),
            };
            if take {
                best = Some(cand);
            }
        };

        // 1. Named tasks lined for this slot's primary (or legacy backup line): the first that can
        // run now. While its member rests one goes to the backup, or waits; a continuation, or a
        // held task moved to its member by hand, waits for its own member, and the next behind
        // it may go.
        let now = self.now();
        let lines = [Some(&primary).filter(|p| !p.stopped), backup.as_ref().filter(|b| !b.stopped && !b.left)];
        for member in lines.into_iter().flatten() {
            for task in self.ledger.lined_for(member.id)? {
                if Some(task.id) == but || !self.ledger.task_dependencies_unfinished(task.id)?.is_empty() {
                    continue;
                }
                if let Some(target) = self.named_runner(&task, member, now)? {
                    if task.blind == Some(true) && self.member_blocks_blind(&target) {
                        continue;
                    }
                    consider(Candidate::Named { task, target });
                    break;
                }
            }
        }

        // 2. Routed tasks waiting for a slot that currently resolves to `primary`.
        if let Some(runner) = self.slot_runner(&primary)? {
            let architect_conflict =
                primary.role.effective() == MemberRole::Architect && self.has_architect_rules_conflict()?;
            for task in self.ledger.waiting_for_a_slot(primary.project_id)? {
                if Some(task.id) == but || !self.ledger.task_dependencies_unfinished(task.id)?.is_empty() {
                    continue;
                }
                if task.blind == Some(true) && self.member_blocks_blind(&runner) {
                    continue;
                }
                let Some(was) = task.route else { continue };
                // Hold unassigned waiting Architect / Advisor routes in place while a global rules
                // conflict is unresolved (preserving FIFO and `needs`).
                if architect_conflict && was.role.effective() == MemberRole::Architect {
                    continue;
                }
                let route = self.route_for(primary.project_id, was.role, was.asked.or(was.tier))?;
                let holds_route = self
                    .holders(primary.project_id, route.role, route.tier)?
                    .iter()
                    .any(|holder| holder.id == primary.id);
                if holds_route {
                    consider(Candidate::Routed { task, route, was, runner: runner.clone() });
                    break;
                }
            }
        }

        match best {
            Some(Candidate::Named { task, target }) => {
                // Moved to the backup while its member rests: the task keeps who it was first given to.
                if task.assignee != Some(target.id) {
                    self.ledger.task_set_assignee(task.id, Some(target.id), now)?;
                }
                let from = task.given_by.map_or(Party::Person, Party::Member);
                let task = self.reread(task.id)?;
                self.given_now(&task, &target, from)?;
            }
            Some(Candidate::Routed { task, route, was, runner }) => {
                if route != was {
                    self.ledger.task_set_route(task.id, Some(route))?;
                }
                self.ledger.task_set_assignee(task.id, Some(runner.id), self.now())?;
                let from = task.given_by.map_or(Party::Person, Party::Member);
                let task = self.reread(task.id)?;
                self.given_now(&task, &runner, from)?;
            }
            None => {}
        }
        Ok(())
    }

    /// Re-evaluates routes on all waiting routed tasks and dispatches at most one FIFO task
    /// to every free taking slot in `project_id` (`A2-01`).
    pub(super) fn dispatch_all_free_slots(&self, project_id: i64) -> Result<(), BoardError> {
        let architect_conflict = self.has_architect_rules_conflict()?;
        for task in self.ledger.waiting_for_a_slot(project_id)? {
            let Some(was) = task.route else { continue };
            if architect_conflict && was.role.effective() == MemberRole::Architect {
                continue;
            }
            let route = self.route_for(project_id, was.role, was.asked.or(was.tier))?;
            if route != was {
                self.ledger.task_set_route(task.id, Some(route))?;
            }
        }
        for member in self.ledger.members(project_id)? {
            if member.backup_of.is_none() && member.role.holds_work() {
                self.dispatch_next_for_slot(member.id)?;
            }
        }
        Ok(())
    }
}
