//! Resolve the requested role and tier against configured members before filtering
//! for availability. Only unstarted work may move to the nearest available tier when
//! quota blocks or reserves an entire tier.

use cf_ledger::{Member, Party, Route, Task};
use cf_proto::{Availability, MemberRole, Tier};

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
        blind: bool,
    ) -> Result<Route, BoardError> {
        let effective = role.effective();
        if !effective.has_tier() {
            return Ok(Route { role, tier: None, asked: None });
        }
        let asked = asked.unwrap_or_default();
        let members = self.ledger.members(project_id)?;
        let held: Vec<Tier> = members
            .iter()
            .flat_map(Member::slots)
            .filter(|(held, _)| *held == effective)
            .filter_map(|(_, tier)| tier)
            .collect();
        let Some(tier) = asked.nearest_first().into_iter().find(|tier| held.contains(tier)) else {
            return Ok(Route { role, tier: Some(asked), asked: None });
        };
        let route = Route { role, tier: Some(tier), asked: (tier != asked).then_some(asked) };
        // Only a hard block or a reservation on an otherwise available member allows fallback.
        for member in members.iter().filter(|m| m.holds(role, Some(tier))) {
            match self.availability(member)? {
                Availability::Blocked { .. } => {}
                Availability::Available if self.is_quota_reserved(member) => {}
                _ => return Ok(route),
            }
        }
        if self.ledger.project(project_id)?.is_some_and(|p| p.auto_quota_recovery) {
            // Try nearest tiers first (`Tier::nearest_first`: closest non-Critical tiers before
            // falling back to Critical as a last resort). A blind assignment must never resume
            // another task's private conversation.
            for fallback in asked.nearest_first().into_iter().filter(|candidate| *candidate != tier) {
                for member in members.iter().filter(|m| m.holds(role, Some(fallback))) {
                    if self.can_take_work(member)? && !(blind && self.member_blocks_blind(member)) {
                        return Ok(Route { role, tier: Some(fallback), asked: Some(asked) });
                    }
                }
            }
        }
        Ok(route)
    }

    pub(super) fn waiting_route(&self, project: i64, was: Route, blind: bool) -> Result<Route, BoardError> {
        self.route_for(project, was.role, was.asked.or(was.tier), blind)
    }

    pub(super) fn slot_is_free(&self, member: &Member) -> Result<bool, BoardError> {
        Ok(self.ledger.open_task_of(member.id)?.is_none())
    }

    pub(super) fn can_take_work(&self, member: &Member) -> Result<bool, BoardError> {
        Ok(!member.left
            && member.role.holds_work()
            && !self.is_quota_reserved(member)
            && self.slot_is_free(member)?
            && self.availability(member)? == Availability::Available)
    }

    /// Whether a spec linked to `task` is paused: it starts nobody until every such spec is
    /// resumed or unlinked (`m-4662` #1, pause wins).
    pub(super) fn held_by_paused_spec(&self, task: &Task) -> Result<bool, BoardError> {
        Ok(!self.ledger.project_task_blocked_by_paused_spec(task.project_id, task.id)?.is_empty())
    }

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
        let mut blocked_runner = None;
        for member in self.holders(project_id, route.role, route.tier)? {
            if !self.can_take_work(&member)? {
                continue;
            }
            if blind && self.member_blocks_blind(&member) {
                blocked_runner.get_or_insert(member);
                continue;
            }
            return Ok((Some(member), blocked_runner));
        }
        Ok((None, blocked_runner))
    }

    /// Keep a blind route from acquiring a runner that would resume a conversation.
    pub fn member_holds_route_slot(&self, project_id: i64, member: &Member, was: Route) -> Result<bool, BoardError> {
        let resolved = self.waiting_route(project_id, was, true)?;
        Ok(member.project_id == project_id && member.holds(resolved.role, resolved.tier))
    }

    /// Named and routed tasks share one FIFO order on each eligible member.
    pub(super) fn dispatch_next_for_slot(&self, member_id: i64) -> Result<(), BoardError> {
        self.dispatch_next_for_slot_but(member_id, None)
    }

    /// When reassignment frees a slot, skip the task being reassigned until the transfer commits.
    pub(super) fn dispatch_next_for_slot_but(&self, member_id: i64, but: Option<i64>) -> Result<(), BoardError> {
        let Some(member) = self.ledger.member(member_id)? else { return Ok(()) };
        if !self.can_take_work(&member)? {
            return Ok(());
        }
        let mut tasks = self.ledger.lined_for(member.id)?;
        tasks.extend(self.ledger.waiting_for_a_slot(member.project_id)?);
        tasks.sort_unstable_by_key(|task| (task.lined_seq.unwrap_or(i64::MAX), task.id));
        for task in tasks {
            if Some(task.id) == but
                || task.blind == Some(true) && self.member_blocks_blind(&member)
                || !self.ledger.task_dependencies_unfinished(task.id)?.is_empty()
                || self.held_by_paused_spec(&task)?
            {
                continue;
            }
            if task.assignee.is_none() {
                let Some(was) = task.route else { continue };
                let route = self.waiting_route(member.project_id, was, task.blind == Some(true))?;
                if !member.holds(route.role, route.tier) {
                    continue;
                }
                if route != was {
                    self.ledger.task_set_route(task.id, Some(route))?;
                }
                self.ledger.task_set_assignee(task.id, Some(member.id), self.now())?;
            }
            let from = task.given_by.map_or(Party::Person, Party::Member);
            self.given_now(&self.reread(task.id)?, &member, from)?;
            break;
        }
        Ok(())
    }

    /// Re-evaluates routes on all waiting routed tasks and dispatches at most one FIFO task
    /// to every free taking slot in `project_id` (`A2-01`).
    pub fn dispatch_all_free_slots(&self, project_id: i64) -> Result<(), BoardError> {
        // Capacity updates can arrive outside a board mutation. Claim slots and send briefs together.
        self.ledger.atomic(|| {
            self.release_unstarted(project_id)?;
            self.dispatch_waiting(project_id)
        })
    }

    pub(super) fn dispatch_waiting(&self, project_id: i64) -> Result<(), BoardError> {
        for task in self.ledger.waiting_for_a_slot(project_id)? {
            let Some(was) = task.route else { continue };
            let route = self.waiting_route(project_id, was, task.blind == Some(true))?;
            if route != was {
                self.ledger.task_set_route(task.id, Some(route))?;
            }
        }
        for member in self.ledger.members(project_id)? {
            if member.role.holds_work() {
                self.dispatch_next_for_slot(member.id)?;
            }
        }
        Ok(())
    }
}
