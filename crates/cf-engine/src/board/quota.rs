//! Recover refused work without starting a second copy or moving a task that was read.

use cf_ledger::{Member, Party, RetrySource, Task};
use cf_proto::{board::task_label, Availability, MemberRole, MessageKind, TaskState};

use super::{Board, BoardError};

impl Board {
    /// Keep a retry in place until a compatible replacement is actually available.
    pub(super) fn release_unstarted(&self, project: i64) -> Result<(), BoardError> {
        let mut blocks = self.ledger.member_blocks_in_project(project)?;
        if blocks.is_empty() || !self.ledger.project(project)?.is_some_and(|p| p.auto_quota_recovery && !p.archived) {
            return Ok(());
        }
        // Each parked task goes to the head. Restore older assignments first.
        blocks.sort_unstable_by_key(|b| b.task_id);
        for block in blocks.into_iter().rev() {
            let Some(id) = block.task_id else { continue };
            if block.attempt.is_some() || block.scheduled.is_some_and(|s| s.source != RetrySource::Automatic) {
                continue;
            }
            let Some(holder) = self.ledger.member(block.member_id)? else { continue };
            let Some(task) = self.ledger.task(id)? else { continue };
            let Some(was) = task.route else { continue };
            if !self.can_return_to_queue(&task, &holder)? {
                continue;
            }
            let blind = task.blind == Some(true);
            let route = self.waiting_route(project, was, blind)?;
            if self.free_member_for_blind(project, &route, blind)?.0.is_some() {
                let now = self.now();
                self.park_unread_task(&task, holder.id, now)?;
                self.ledger.task_set_assignee(id, None, now)?;
            }
        }
        Ok(())
    }

    /// Leads run in their own terminal. Workers have one terminal per task.
    fn can_return_to_queue(&self, task: &Task, holder: &Member) -> Result<bool, BoardError> {
        let id = task.id;
        if task.state != TaskState::Queued
            || task.assignee != Some(holder.id)
            || task.project_id != holder.project_id
            || task.result.is_some()
            || task.continue_from_task_id.is_some()
            || !matches!(self.availability(holder)?, Availability::Blocked { .. })
            || self.ledger.pending_handoff_get(id)?.is_some()
            || self.ledger.switch_of(holder.id)?.is_some()
            || self.held_by_paused_spec(task)?
            || !self.ledger.task_dependencies_unfinished(id)?.is_empty()
            || !self.ledger.tasks_of_feature(task.project_id, id)?.is_empty()
        {
            return Ok(false);
        }
        let target = (!holder.standing()).then_some(id);
        if self.ledger.latest_stop(holder.id, target)?.is_none_or(|s| s.proven_at_ms.is_none())
            || self.ledger.stop_unproven(holder.id, target)?
        {
            return Ok(false);
        }
        self.unread_assignment(id, holder.id)
    }

    /// A reissued brief can be unread even though an earlier assignee started the work.
    /// Check the full history, including instructions withdrawn by a previous transfer.
    fn unread_assignment(&self, task: i64, holder: i64) -> Result<bool, BoardError> {
        let member = Party::Member(holder);
        let mut assigned = false;
        for message in self.ledger.task_messages(task)? {
            if message.from == member {
                return Ok(false);
            }
            if message.kind == MessageKind::Task {
                if message.read_at_ms.is_some() {
                    return Ok(false);
                }
                if message.withheld.is_none() {
                    if assigned || message.to != member {
                        return Ok(false);
                    }
                    assigned = true;
                }
            } else if message.to == member
                && (message.read_at_ms.is_some() || !matches!(message.kind, MessageKind::Note | MessageKind::Nudge))
            {
                return Ok(false);
            }
        }
        Ok(assigned)
    }

    /// Automatic recovery is silent. Only the owner can restore access when
    /// no automatic attempt remains. Never wake coordinators for a quota decision.
    pub fn quota_attention(&self, id: i64) -> Result<(), BoardError> {
        self.ledger.atomic(|| {
            let Some(member) = self.ledger.member(id)?.filter(|m| !m.left && !m.stopped) else { return Ok(()) };
            let Some(block) = self.ledger.member_block(id)? else { return Ok(()) };
            let task = block.task_id;
            let target = if member.standing() { None } else { task };
            let unconfirmed = self.ledger.stop_unproven(id, target)?;
            if (block.scheduled.is_some() && !unconfirmed)
                || block.attempt.is_some()
                || (task.is_none() && member.role != MemberRole::Chief)
                || !self.ledger.member_block_mark_told(id, block.incident)?
            {
                return Ok(());
            }
            let work = task.map(|id| format!(" · {}", task_label(id))).unwrap_or_default();
            let body = if unconfirmed {
                format!(
                    "The previous terminal for @{}{work} may still be running. Check its stop in Blocked.",
                    member.name
                )
            } else {
                format!("@{}{work} needs attention. Open Blocked to restore access.", member.name)
            };
            self.note_with_person_copy(&member, task, Party::Person, &body, None)?;
            Ok(())
        })
    }
}
