//! An owner request and a due deadline use the same one-shot claim. The claim is
//! durable before any process starts. Only evidence from its own run may resolve it.

use super::*;
use cf_ledger::{LedgerError, MemberBlock, RetryAttempt, RetryTrigger, RetryWhen};
use cf_proto::{Availability, TaskState};

fn retry_error(error: LedgerError) -> BoardError {
    match error {
        LedgerError::StaleBlock => refused("The block changed. Refresh the board and try again."),
        LedgerError::ResetUnknown => refused("No provider reset is known. Choose a retry time."),
        LedgerError::NoRetryTarget => refused("There is no interrupted task to retry."),
        other => other.into(),
    }
}

fn retry_pane(member: &Member, target: Option<i64>) -> PaneKey {
    PaneKey { member: member.id, task: if member.standing() { None } else { target } }
}

impl BoardRuntime {
    pub(super) fn retry_eligible(&self, member: &Member, block: &MemberBlock) -> Result<bool, BoardError> {
        Ok(block.attempt.is_none() && self.retry_ready(member, block, false)?)
    }

    pub(super) fn verify_eligible(&self, member: &Member, block: &MemberBlock) -> Result<bool, BoardError> {
        Ok(block.attempt.is_none() && self.retry_ready(member, block, true)? && self.supports_access_check(member))
    }

    /// The same checks govern presentation, claim and launch. An attempt can authorize
    /// just one terminal. An idle task taker can only verify access, never resume a task.
    fn retry_ready(&self, member: &Member, block: &MemberBlock, verify: bool) -> Result<bool, BoardError> {
        let ledger = self.board.ledger();
        if self.is_closing()
            || member.id != block.member_id
            || member.project_id != block.project_id
            || member.left
            || !matches!(self.board.availability(member)?, Availability::Blocked { .. })
            || ledger.switch_of(member.id)?.is_some()
            || self.board.active_cooldown(member.id)?.is_some()
        {
            return Ok(false);
        }
        let key = retry_pane(member, block.task_id);
        if verify {
            return Ok(member.role.takes_tasks()
                && block.task_id.is_none()
                && block.scheduled.is_none()
                && !self.checking_access(member.id)
                && ledger.open_task_ids_of(member.id)?.is_empty()
                && self.member_start_blocked(member).is_none()
                && !self.slots().iter().any(|(k, slot)| {
                    k.member == member.id
                        && (slot.live.is_some() || slot.launching_dir.is_some() || slot.ends_unconfirmed)
                }));
        }
        if !member.standing() && key.task.is_none() {
            return Ok(false);
        }
        // A refusal may predate stop tracking. start_blocked checks the in-memory guard
        // and every unproven stop, including older runs on this pane.
        let latest = ledger.latest_stop(member.id, key.task)?;
        if latest.as_ref().is_some_and(|stop| stop.proven_at_ms.is_none())
            || self.start_blocked(key).is_some()
            || self.slots().get(&key).is_some_and(|slot| {
                slot.live.is_some()
                    || slot.ends_unconfirmed
                    || slot.link_restart.is_some()
                    || slot.person_switch.is_some()
                    || slot.launching_dir.is_some()
                    || slot.change_at_rest
                    || slot.changing.is_some()
            })
        {
            return Ok(false);
        }
        if let Some(id) = block.task_id {
            let Some(task) = ledger.task(id)? else { return Ok(false) };
            if task.project_id != member.project_id
                || task.assignee != Some(member.id)
                || !matches!(task.state, TaskState::Queued | TaskState::Working | TaskState::Waiting)
                || !ledger.project_task_blocked_by_paused_spec(member.project_id, id)?.is_empty()
            {
                return Ok(false);
            }
            if let Some(stage) = ledger.pending_handoff_get(id)? {
                // A proven stop can release a failed move, never a move still in flight.
                let Some(proof) = latest else { return Ok(false) };
                if !stage.blocked || stage.from_member != member.id || stage.protection_id != Some(proof.id) {
                    return Ok(false);
                }
            }
        } else if member.role == MemberRole::Lead {
            // A seat retry cannot release a feature's handoff or wake paused work on its own.
            if let Some(feature) = ledger.open_task_of(member.id)? {
                if ledger.pending_handoff_get(feature.id)?.is_some() {
                    return Ok(false);
                }
                return Ok(ledger.project_task_blocked_by_paused_spec(member.project_id, feature.id)?.is_empty()
                    || self.board.waiting_for(member.id, None)? > 0);
            }
        }
        Ok(true)
    }

    /// Called inside the receipt transaction, after owner authentication and replay.
    pub(super) fn recovery_request(
        &self,
        project: &Project,
        call: BoardCall,
        launches: &mut Vec<RetryAttempt>,
    ) -> Result<BoardReply, BoardError> {
        let (name, key) = match &call {
            BoardCall::MemberRetry { name, key }
            | BoardCall::MemberVerifyAccess { name, key }
            | BoardCall::MemberRetrySchedule { name, key, .. }
            | BoardCall::MemberRetryCancel { name, key } => (name, key),
            _ => unreachable!("member recovery action"),
        };
        let ledger = self.board.ledger();
        let member = self.board.member_to_stop_or_start(&Caller::Person, project, name, "retry a team member")?;
        let block = ledger
            .member_block(member.id)?
            .filter(|b| cf_engine::board::retry_key_shown(b) == *key)
            .ok_or_else(|| retry_error(LedgerError::StaleBlock))?;
        let current = block.key();
        match call {
            BoardCall::MemberRetryCancel { .. } => {
                ledger.member_retry_cancel(current).map_err(retry_error)?;
            }
            BoardCall::MemberVerifyAccess { .. } if self.verify_eligible(&member, &block)? => {
                launches.push(
                    ledger
                        .member_retry_claim(current, RetryTrigger::VerifyAccess, self.board.now())
                        .map_err(retry_error)?,
                );
            }
            BoardCall::MemberRetry { .. } if self.retry_eligible(&member, &block)? => {
                launches.push(
                    ledger.member_retry_claim(current, RetryTrigger::Manual, self.board.now()).map_err(retry_error)?,
                );
            }
            BoardCall::MemberRetrySchedule { at_ms, .. } if self.retry_eligible(&member, &block)? => {
                if at_ms.is_some_and(|at| i64::try_from(at).is_err()) {
                    return Err(refused("Choose a valid retry time."));
                }
                let when = at_ms.map_or(RetryWhen::ProviderReset, RetryWhen::At);
                ledger.member_retry_schedule(current, when).map_err(retry_error)?;
            }
            _ => {
                let key = retry_pane(&member, block.task_id);
                let task =
                    block.task_id.map(|id| format!(" on {}", cf_proto::board::task_label(id))).unwrap_or_default();
                if self.start_blocked(key).is_some() || ledger.stop_unproven(member.id, key.task)? {
                    return Err(refused(format!(
                        "The previous terminal of @{}{task} has not confirmed its stop.",
                        member.name
                    )));
                }
                return Err(refused(format!("@{}{task} is not eligible for that recovery action.", member.name)));
            }
        }
        Ok(BoardReply::Member { member: self.member_view(&member, Viewer::Person)? })
    }

    /// Read-only candidate selection is also used outside the turn to check the
    /// saved conversation. Only the receipt transaction or due wake may claim it.
    pub(super) fn retry_candidate(&self, block: &MemberBlock) -> Result<Option<PaneKey>, BoardError> {
        let Some(member) = self.board.ledger().member(block.member_id)? else { return Ok(None) };
        Ok(self.retry_eligible(&member, block)?.then(|| retry_pane(&member, block.task_id)))
    }

    pub(super) fn claim_project_retries(&self, project: &Project) -> Result<Vec<RetryAttempt>, BoardError> {
        if project.archived || self.is_paused(project.id) || self.is_closing() {
            return Err(refused("Resume the project before retrying quota holds."));
        }
        let ledger = self.board.ledger();
        let mut launches = Vec::new();
        for block in ledger.member_blocks_in_project(project.id)? {
            if self.retry_candidate(&block)?.is_some() {
                launches.push(
                    ledger
                        .member_retry_claim(block.key(), RetryTrigger::Manual, self.board.now())
                        .map_err(retry_error)?,
                );
            }
        }
        Ok(launches)
    }

    /// Rebuild the alarm once per delivery pass. A paused project gets another pass on
    /// resume. A superseded host cannot claim or repeatedly wake on a stale deadline.
    pub(super) fn run_due_retries(self: &Arc<Self>) {
        if self.is_closing() {
            return;
        }
        let ledger = self.board.ledger();
        let scheduled = match ledger.member_retries_scheduled() {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(%error, "could not read scheduled retries");
                return;
            }
        };
        let now = self.board.now();
        let mut next = None;
        for block in scheduled {
            let Some(deadline) = block.scheduled else { continue };
            if self.is_paused(block.project_id) {
                continue;
            }
            if deadline.at_ms > now {
                next = Some(deadline.at_ms);
                break;
            }
            let Ok(Some(key)) = self.retry_candidate(&block) else { continue };
            let checked = self.check_conversation_off_turn(key);
            let Some(_turn) = self.turn_if_free() else { break };
            let claim = ledger.atomic(|| -> Result<Option<RetryAttempt>, BoardError> {
                if self.retry_candidate(&block)? != Some(key) {
                    return Ok(None);
                }
                Ok(Some(ledger.member_retry_claim(block.key(), RetryTrigger::Scheduled, self.board.now())?))
            });
            match claim {
                Ok(Some(attempt)) => self.launch_retry(attempt, checked),
                Ok(None) | Err(BoardError::Ledger(LedgerError::StaleBlock)) => (),
                Err(error) => tracing::warn!(%error, "could not claim scheduled retry"),
            }
        }
        *self.retry_at.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = next;
    }

    pub(super) fn next_retry_at(&self) -> Option<u64> {
        *self.retry_at.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn retry_member(&self, attempt: &RetryAttempt) -> Result<Member, BoardError> {
        let ledger = self.board.ledger();
        let stale = || retry_error(LedgerError::StaleBlock);
        let member = ledger.member(attempt.member_id)?.ok_or_else(stale)?;
        let block = ledger.member_block(member.id)?.ok_or_else(stale)?;
        if attempt.host_open != ledger.host_open()
            || block.attempt.as_ref() != Some(attempt)
            || block.task_id != attempt.task_id
            || !self.retry_ready(&member, &block, attempt.trigger == RetryTrigger::VerifyAccess)?
        {
            return Err(stale());
        }
        Ok(member)
    }

    pub(super) fn held_start_allowed(&self, key: PaneKey, attempt: &RetryAttempt) -> bool {
        attempt.trigger != RetryTrigger::VerifyAccess
            && self.retry_member(attempt).is_ok_and(|member| key == retry_pane(&member, attempt.task_id))
    }

    /// Only after the receipt transaction, under the turn. No retry is inferred from
    /// later messages, a launch failure, or the absence of a terminal.
    pub(super) fn launch_retry(self: &Arc<Self>, attempt: RetryAttempt, checked: Option<(String, bool)>) {
        if let Err(error) = self.start_retry(&attempt, lifecycle::ConvCheck::from(checked)) {
            tracing::warn!(member = attempt.member_id, %error, "retry could not start");
            warn_err("retry_failed", self.board.ledger().member_retry_failed(&attempt, None));
            warn_err("quota_attention", self.board.quota_attention(attempt.member_id));
        }
        self.announce(attempt.member_id);
    }

    fn start_retry(self: &Arc<Self>, attempt: &RetryAttempt, checked: lifecycle::ConvCheck) -> Result<(), BoardError> {
        let member = self.retry_member(attempt)?;
        if attempt.trigger == RetryTrigger::VerifyAccess {
            return self.verify_access(&member, attempt);
        }
        let key = retry_pane(&member, attempt.task_id);
        self.slots().entry(key).or_default().failed_starts = 0;
        self.start_pane_as(&member, key, None, checked, Some(attempt));
        if !self
            .slots()
            .get(&key)
            .is_some_and(|slot| slot.live.is_some() && slot.retry_attempt.as_ref() == Some(attempt))
        {
            return Err(refused("The retry terminal did not start."));
        }
        let ledger = self.board.ledger();
        let wake = ledger.atomic(|| -> Result<(), BoardError> {
            if ledger.member_block(member.id)?.and_then(|b| b.attempt).as_ref() != Some(attempt) {
                return Err(retry_error(LedgerError::StaleBlock));
            }
            if let Some(id) = attempt.task_id {
                if let Some(stage) = ledger.pending_handoff_get(id)? {
                    if !stage.blocked || stage.from_member != member.id {
                        return Err(refused("The transfer is still in progress."));
                    }
                    ledger.pending_handoff_discard(id, stage.stage_id)?;
                }
            }
            ledger.reminder_clear(member.id, key.task)?;
            if member.standing() {
                self.board.wake_retried_seat(&member)?;
            } else {
                self.board.started_again(member.id, key.task)?;
            }
            Ok(())
        });
        if let Err(error) = wake {
            self.take_back(key, "Could not restore the interrupted work.");
            return Err(error);
        }
        if let Some(live) = self.slots().get_mut(&key).and_then(|slot| slot.live.as_mut()) {
            live.telling.reminder_unresolved(false);
        }
        Ok(())
    }

    /// Called under the turn while the evidence producer still owns this pane.
    pub(super) fn retry_ended(&self, key: PaneKey, pane_id: &str, success: bool) -> bool {
        let attempt = {
            let slots = self.slots();
            let Some(slot) = slots.get(&key) else { return false };
            if slot.live.as_ref().is_none_or(|live| live.pane_id != pane_id) {
                return false;
            }
            let Some(attempt) = slot.retry_attempt else { return false };
            attempt
        };
        if !self.settle_retry(&attempt, success) {
            return false;
        }
        if let Some(slot) = self.slots().get_mut(&key).filter(|s| s.retry_attempt.as_ref() == Some(&attempt)) {
            slot.retry_attempt = None;
        }
        true
    }

    pub(super) fn settle_retry(&self, attempt: &RetryAttempt, success: bool) -> bool {
        let ledger = self.board.ledger();
        let result = if success {
            ledger.member_block_recovered(attempt)
        } else {
            ledger.member_retry_failed(attempt, None).map(drop)
        };
        match result {
            Ok(()) => {
                if success {
                    self.quota_retry_succeeded_for(PaneKey { member: attempt.member_id, task: attempt.task_id });
                    if let Some(project) = self.project_of_member(attempt.member_id) {
                        warn_err("route_after_recovery", self.board.give_project_in_line(project.id));
                    }
                } else {
                    warn_err("quota_attention", self.board.quota_attention(attempt.member_id));
                }
                self.announce(attempt.member_id);
                true
            }
            Err(LedgerError::StaleBlock) => false,
            Err(error) => {
                tracing::warn!(%error, "could not settle retry");
                false
            }
        }
    }

    fn take_back(self: &Arc<Self>, key: PaneKey, why: &str) {
        let Some(pane_id) = self.slots().get(&key).and_then(|slot| slot.live.as_ref()).map(|live| live.pane_id.clone())
        else {
            return;
        };
        let ledger = self.board.ledger();
        let gate = self.input_owner.gate(&pane_id);
        let protected = match gate.try_lock() {
            Ok(_held) => match self.detach_protected(key, &pane_id, |run| Ok(ledger.protect_stop(run).map(drop)?)) {
                Ok(_) => true,
                Err(error) => {
                    tracing::warn!(member_id = key.member, task_id = key.task, %error, "taken back unprotected");
                    false
                }
            },
            Err(_) => false,
        };
        if !protected {
            let pane = self.panes.get(&pane_id);
            let live = {
                let mut slots = self.slots();
                let Some(slot) = slots.get_mut(&key) else { return };
                let live = slot.live.take();
                let run_gen = live.as_ref().and_then(|live| live.run_gen()).unwrap_or_default();
                Self::stop_guard_begin(slot, &pane_id, run_gen);
                slot.guarded_tree = pane.map(|pane| Arc::new(GuardedTree::new(pane)));
                live
            };
            self.detach_pane(key, live);
        }
        if let Some(slot) = self.slots().get_mut(&key) {
            slot.start_error = Some(why.to_owned());
        }
        let end = self.slots().get(&key).and_then(|slot| {
            let guard = slot.stop_guard.as_ref()?;
            Some((guard.run_gen, slot.protected_run.clone()))
        });
        if let Some((generation, run)) = end {
            let rt = Arc::clone(self);
            self.rt.spawn_blocking(move || {
                let gone = match run {
                    Some(run) => rt.end_protected_run(&run),
                    None => rt.end_detached_run(key, &pane_id),
                };
                let _turn = rt.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                rt.stop_guard_end(key, &pane_id, generation, gone);
            });
        }
    }
}
