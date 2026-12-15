//! `task assign` of a proven-exhausted, unread, non-quota `Queued` task (`BCC-01`):
//! retires any live terminal behind `T-700`'s `StopGuard`, revokes its run grant atomically
//! before dropping the board turn, and commits the reassignment + `op_id` receipt in one SQLite
//! transaction only once the previous execution is confirmed stopped.

use super::*;
use cf_engine::{ExhaustedDispatch, ExhaustedStage};
use cf_ledger::{HandoffOutcome, HandoffRequest, HandoffRun, LedgerError, StopRun};
use cf_proto::TaskState;
use held_assignment::ReceiptKey;
use member_link::LinkState;

fn json(reply: &BoardReply) -> Result<String, BoardError> {
    serde_json::to_string(reply).map_err(|e| BoardError::Refused(format!("failed to serialize receipt: {e}")))
}

/// What a `BCC-01` `task assign` carries across the board turn.
pub(super) struct ExhaustedAsk {
    pub(super) receipt: Option<ReceiptKey>,
    /// Live pane detached behind `StopGuard`; awaited off the turn and finished with the turn back.
    pub(super) stop: Option<ExhaustedStop>,
}

impl ExhaustedAsk {
    pub(super) fn new(receipt: Option<ReceiptKey>) -> Self {
        Self { receipt, stop: None }
    }
}

/// A live exhausted terminal detached behind `StopGuard` to be ended off the board turn.
pub(super) struct ExhaustedStop {
    pub(super) key: PaneKey,
    pub(super) run: StopRun,
    task_id: i64,
    holder_name: String,
    to_id: i64,
    to_name: String,
    project_id: i64,
    asked_by: Party,
    proof: ExhaustedDispatch,
    why: &'static str,
    stage: i64,
    receipt: Option<ReceiptKey>,
    /// Keeps `manual_owner` alive across the off-turn stop wait so `after_turn_moves` never
    /// hijacks this stage before `finish_exhausted_stop` runs.
    owner: Arc<()>,
}

impl BoardRuntime {
    /// Whether this `task assign` targets a `Queued` task in the project that is NOT held by a
    /// usage or credit refusal (`QM-05`). Such calls run outside `pure_ledger` so any live
    /// terminal teardown happens behind `StopGuard` off the board turn.
    pub(super) fn queued_to_reassign(&self, caller: &Caller, project: Option<&str>, task_id: &str) -> bool {
        let (Ok(project), Ok(id)) = (self.project_for(caller, project), Self::task_id(task_id)) else {
            return false;
        };
        let ledger = self.board.ledger();
        let Ok(Some(task)) = ledger.task(id) else { return false };
        task.project_id == project.id
            && task.state == TaskState::Queued
            && !self.held_to_give(caller, Some(&project.slug), task_id)
    }

    /// Under the board's turn: validates host exclusions and exhaustion proof for a `Queued` task.
    ///
    /// - Dead pane (`slot.live == None`): confirms no leftover processes (`end_removed_pane`) and
    ///   commits `move_exhausted_task` + `op_id` receipt in one atomic transaction.
    /// - Live pane (`slot.live == Some`): acquires the pane's `PaneInputOwner` gate, detaches the
    ///   pane behind `StopGuard` (`detach_protected`) with atomic grant revocation and handoff
    ///   staging, and hands [`ExhaustedStop`] back via `ask.stop` to be awaited off the turn.
    pub(super) fn assign_exhausted(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        member: &str,
        ask: &mut ExhaustedAsk,
    ) -> Result<BoardReply, BoardError> {
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(refused("the board is closing"));
        }
        // Pure-ledger authorization, ownership, Queued/unread, holder, QM-05 and stop checks live
        // in `Board::exhausted_holder` (shared with `Board::may_assign_exhausted`).
        let (task, holder, proven_blocked) = self.board.exhausted_holder(caller, project, task_id)?;
        let ledger = self.board.ledger();
        let label = cf_proto::board::task_label(task.id);
        let key = PaneKey { member: holder.id, task: Some(task.id) };
        if let Some(why) = self.start_blocked(key) {
            return Err(refused(format!(
                "{label} cannot be reassigned while @{}'s previous terminal stop is pending: {why}",
                holder.name
            )));
        }
        if self.sibling_owns_turn(key)? {
            return Err(refused(format!(
                "{label} cannot be reassigned while another terminal of @{} owns a turn",
                holder.name
            )));
        }
        if ledger.turn_under_way(holder.id)?.is_some() {
            return Err(refused(format!("{label} cannot be reassigned while @{} has a turn under way", holder.name)));
        }

        // Read ledger state and live pane id BEFORE locking `input_owner` / `slots` (strict lock order).
        let newest = self.next_unread(key);
        let staged = ledger.pending_handoff_get(task.id)?;
        let live_pane_id = self.slots().get(&key).and_then(|slot| slot.live.as_ref()).map(|live| live.pane_id.clone());

        if let Some(pane_id) = live_pane_id {
            // A live pane never uses a proven-blocked dead-pane retry stage (and `holder.stopped`
            // is only permitted by `exhausted_holder` when `proven_blocked.is_some()`).
            if staged.is_some() {
                return Err(refused(format!("{label} already has a handoff pending")));
            }
            let gate = self.input_owner.gate(&pane_id);
            let Ok(_held_gate) = gate.try_lock() else {
                return Err(refused(format!(
                    "{label} cannot be reassigned while @{}'s terminal is receiving protected input",
                    holder.name
                )));
            };
            let now = self.uptime_ms();
            let proof = {
                let slots = self.slots();
                let Some(slot) = slots.get(&key) else {
                    return Err(refused(format!("{label}'s terminal slot changed while checking; try again")));
                };
                self.check_slot_exclusions(slot, &label, &holder.name)?;
                let Some(live) = slot.live.as_ref().filter(|l| l.pane_id == pane_id) else {
                    return Err(refused(format!("{label}'s terminal changed while checking; try again")));
                };
                self.live_exhausted_proof(slot, live, now, newest, &label, &holder.name)?
            };
            let (task, holder, to, _sole) = self.board.may_assign_exhausted(caller, project, task_id, member, proof)?;
            let why = proof.handoff_why();
            let now_wall = self.board.now();
            let (run, stage) = self
                .detach_protected(key, &pane_id, |run| {
                    let request = HandoffRequest {
                        task_id: task.id,
                        from_member: holder.id,
                        to_member: to.id,
                        why,
                        asked_by: caller.party(),
                        run: HandoffRun::Begin(run),
                        reservation: None,
                    };
                    Ok(ledger.pending_handoff_stage(request, None, None, now_wall)?)
                })
                .map_err(|err| match err {
                    BoardError::Ledger(LedgerError::StaleHandoff | LedgerError::StopUnconfirmed) => {
                        refused(format!("{label}'s terminal changed or exited while preparing reassignment; try again"))
                    }
                    other => other,
                })?;
            let owner = Arc::new(());
            {
                let mut slots = self.slots();
                let slot = slots.entry(key).or_default();
                slot.manual_owner = Some((stage, Arc::downgrade(&owner)));
            }
            ask.stop = Some(ExhaustedStop {
                key,
                run,
                task_id: task.id,
                holder_name: holder.name.clone(),
                to_id: to.id,
                to_name: to.name.clone(),
                project_id: project.id,
                asked_by: caller.party(),
                proof,
                why,
                stage,
                receipt: ask.receipt.clone(),
                owner,
            });
            self.announce(holder.id);
            return Ok(BoardReply::Task { task: self.board.task_view(&task)? });
        }

        // Dead pane (`slot.live == None`).
        if self.is_paused(project.id) {
            return Err(refused(format!(
                "{} is paused and @{} has no live terminal; resume the project first",
                project.name, holder.name
            )));
        }
        let (proof, proven_retry) = {
            let slots = self.slots();
            if let Some(slot) = slots.get(&key) {
                if slot.live.is_some() {
                    return Err(refused(format!("{label}'s terminal started while checking; try again")));
                }
                self.check_slot_exclusions(slot, &label, &holder.name)?;
                if let Some((proof, old_stage, run)) = proven_blocked {
                    (proof, Some((old_stage, run)))
                } else if slot.failed_starts >= START_TRIES && slot.start_error.is_some() {
                    (ExhaustedDispatch::StartFailed, None)
                } else if slot.link_incident.is_some_and(|i| i.noticed && i.relaunched && i.restart_failed.is_some())
                    && !slot.link_start_owed
                    && slot.link_stop_since.is_none()
                    && !matches!(slot.link_restart, Some(lifecycle::LinkRestart::Held))
                {
                    (ExhaustedDispatch::BoardLink, None)
                } else if slot.link_start_owed || slot.link_stop_since.is_some() {
                    return Err(refused(format!(
                        "automatic board-link restart is still pending for @{} on {label}",
                        holder.name
                    )));
                } else if matches!(slot.link_restart, Some(lifecycle::LinkRestart::Held)) {
                    return Err(refused(format!(
                        "@{}'s terminal was held on project close; inspect and start @{} instead",
                        holder.name, holder.name
                    )));
                } else {
                    return Err(refused(format!(
                        "{label} is already given out to @{} and automatic delivery is not exhausted",
                        holder.name
                    )));
                }
            } else if let Some((proof, old_stage, run)) = proven_blocked {
                (proof, Some((old_stage, run)))
            } else {
                return Err(refused(format!(
                    "{label} is already given out to @{} and automatic delivery is not exhausted",
                    holder.name
                )));
            }
        };
        let (task, holder, to, _sole) = self.board.may_assign_exhausted(caller, project, task_id, member, proof)?;
        if proven_retry.is_none() && !self.end_removed_pane(key, None) {
            self.slots().entry(key).or_default().ends_unconfirmed = true;
            self.announce(holder.id);
            return Err(refused(format!(
                "{label} was not reassigned: @{}'s earlier terminal processes could not be confirmed stopped",
                holder.name
            )));
        }
        let now_wall = self.board.now();
        let (moved, reply) = ledger.atomic(|| -> Result<(cf_ledger::Task, BoardReply), BoardError> {
            let staged_for_move = match &proven_retry {
                Some((old_stage, run)) => {
                    let request = HandoffRequest {
                        task_id: task.id,
                        from_member: holder.id,
                        to_member: to.id,
                        why: proof.handoff_why(),
                        asked_by: caller.party(),
                        run: HandoffRun::Join(run),
                        reservation: None,
                    };
                    let new_stage = ledger.pending_handoff_stage(request, Some(*old_stage), None, now_wall)?;
                    ExhaustedStage::ProvenRetry { stage_id: new_stage, run }
                }
                None => ExhaustedStage::None,
            };
            let moved = self.board.move_exhausted_task(caller, project, task.id, &to.name, proof, staged_for_move)?;
            let reply = BoardReply::Task { task: self.board.task_view(&moved)? };
            if let Some((scope, op_id, digest)) = &ask.receipt {
                ledger.operation_receipt_put(scope, op_id, digest, &json(&reply)?, now_wall)?;
            }
            Ok((moved, reply))
        })?;
        self.forget_slot(key);
        self.announce(holder.id);
        self.announce(to.id);
        if let Some(actual) = moved.assignee.filter(|id| *id != to.id) {
            self.announce(actual);
        }
        self.wake.notify_one();
        Ok(reply)
    }

    /// Back under the board's turn after ending a detached live terminal off-turn (`BCC-01`).
    pub(super) fn finish_exhausted_stop(
        &self,
        stop: ExhaustedStop,
        gone: bool,
        now: Result<(Caller, Project), BoardError>,
    ) -> Result<BoardReply, BoardError> {
        {
            let mut slots = self.slots();
            if let Some(slot) = slots.get_mut(&stop.key).filter(|slot| {
                slot.manual_owner
                    .as_ref()
                    .is_some_and(|(stage, held)| *stage == stop.stage && held.ptr_eq(&Arc::downgrade(&stop.owner)))
            }) {
                slot.manual_owner = None;
            }
        }
        self.stop_guard_end(stop.key, &stop.run.pane_id, stop.run.run_gen, gone);
        let ledger = self.board.ledger();
        let label = cf_proto::board::task_label(stop.task_id);
        let now_wall = self.board.now();
        let proven = gone
            && ledger.stop_protection(&stop.run)?.is_some_and(|proof| proof.proven_at_ms.is_some())
            && !ledger.stop_unproven(stop.key.member, stop.key.task)?;
        if !proven {
            warn_err(
                "block_exhausted_stage",
                ledger.pending_handoff_finish(stop.task_id, stop.stage, HandoffOutcome::Blocked, None, now_wall),
            );
            warn_err(
                "reassignment_blocked_notice",
                self.board.reassignment_blocked_notice(stop.key.member, stop.task_id, &stop.to_name, stop.why),
            );
            if let Some(slot) = self.slots().get_mut(&stop.key) {
                slot.told_unread = true;
                slot.start_error = Some(format!(
                    "its reassignment to {} is held: its terminal could not be confirmed stopped",
                    stop.to_name
                ));
                slot.ended_unread = false;
            }
            self.announce(stop.key.member);
            return Err(refused(format!(
                "{label} was not reassigned to @{}: @{}'s terminal could not be confirmed stopped. \
                 Stop @{} and retry once all its terminals are confirmed stopped",
                stop.to_name, stop.holder_name, stop.holder_name
            )));
        }
        let discard_uncommitted = || {
            if ledger.pending_handoff_get(stop.task_id).ok().flatten().is_some_and(|h| h.stage_id == stop.stage) {
                warn_err(
                    "uncommit_exhausted_stage",
                    ledger.pending_handoff_finish(
                        stop.task_id,
                        stop.stage,
                        HandoffOutcome::MoveNotCommitted,
                        None,
                        now_wall,
                    ),
                );
            }
            self.announce(stop.key.member);
        };
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            discard_uncommitted();
            return Err(refused(format!("{label} was not reassigned: the board is closing")));
        }
        let (caller, project) = match now {
            Ok((caller, project)) if caller.party() == stop.asked_by && project.id == stop.project_id => {
                (caller, project)
            }
            Ok(_) => {
                discard_uncommitted();
                return Err(refused(format!("{label}'s move is no longer the one asked for: nothing was done")));
            }
            Err(err) => {
                discard_uncommitted();
                return Err(err);
            }
        };
        let committed = ledger.atomic(|| -> Result<(cf_ledger::Task, BoardReply), BoardError> {
            let moved = self.board.move_exhausted_task(
                &caller,
                &project,
                stop.task_id,
                &stop.to_name,
                stop.proof,
                ExhaustedStage::Live { stage_id: stop.stage, run: &stop.run },
            )?;
            let reply = BoardReply::Task { task: self.board.task_view(&moved)? };
            if let Some((scope, op_id, digest)) = &stop.receipt {
                ledger.operation_receipt_put(scope, op_id, digest, &json(&reply)?, now_wall)?;
            }
            Ok((moved, reply))
        });
        match committed {
            Ok((moved, reply)) => {
                self.forget_slot(stop.key);
                self.announce(stop.key.member);
                self.announce(stop.to_id);
                if let Some(actual) = moved.assignee.filter(|id| *id != stop.to_id) {
                    self.announce(actual);
                }
                self.wake.notify_one();
                Ok(reply)
            }
            Err(err) => {
                discard_uncommitted();
                Err(err)
            }
        }
    }

    fn check_slot_exclusions(&self, slot: &TerminalSlot, label: &str, holder_name: &str) -> Result<(), BoardError> {
        if slot.ends_unconfirmed {
            return Err(refused(format!(
                "{label} cannot be reassigned: @{holder_name}'s previous terminal stop is not confirmed"
            )));
        }
        if slot.launching_dir.is_some() {
            return Err(refused(format!("{label} cannot be reassigned while @{holder_name}'s terminal is starting")));
        }
        if slot.pending_exit.is_some() {
            return Err(refused(format!(
                "{label} cannot be reassigned while @{holder_name}'s terminal exit is being processed"
            )));
        }
        if slot.start_as_new {
            return Err(refused(format!("{label} cannot be reassigned while @{holder_name}'s terminal is restarting")));
        }
        if slot.moving
            || slot.automatic_move.is_some()
            || slot.manual_owner.is_some()
            || slot.move_to_backup_at_rest.is_some()
        {
            return Err(refused(format!("{label} already has a move in progress from @{holder_name}")));
        }
        if slot.rate_limited || slot.refused_through.is_some() {
            return Err(refused(format!(
                "{label} cannot be reassigned while @{holder_name} is on a rate limit or refusal"
            )));
        }
        Ok(())
    }

    fn live_exhausted_proof(
        &self,
        slot: &TerminalSlot,
        live: &LivePane,
        now: UptimeMs,
        newest: Option<i64>,
        label: &str,
        holder_name: &str,
    ) -> Result<ExhaustedDispatch, BoardError> {
        if live.has_read {
            return Err(refused(format!("{label} has already been read by @{holder_name}")));
        }
        if live.early_read.is_some() || live.read_this_turn.is_some() {
            return Err(refused(format!("{label} has an inbox read in progress on @{holder_name}")));
        }
        if live.command_running() || live.error_check || live.refusal_check {
            return Err(refused(format!(
                "@{holder_name}'s terminal has a delivery command or status check in progress"
            )));
        }
        if live.first == FirstAttempt::Cancelled {
            return Err(refused(format!(
                "@{holder_name}'s first delivery line was cancelled and awaits user inspection"
            )));
        }
        if let Err(why) = live.telling.calm_for_reassignment(now.as_u64()) {
            return Err(refused(format!("{label} cannot be reassigned right now: {why}")));
        }
        if let Some(link) = &live.link {
            match link.state {
                LinkState::Unverified => {
                    if slot.link_incident.is_some_and(|i| i.noticed) {
                        return Ok(ExhaustedDispatch::BoardLink);
                    }
                    return Err(refused(format!(
                        "@{holder_name}'s board-link unverified notice has not been sent yet"
                    )));
                }
                LinkState::Lost(_) => {
                    if live.link_deadline().is_some_and(|deadline| now < deadline) {
                        return Err(refused(format!(
                            "@{holder_name}'s lost board link is still settling before automatic recovery"
                        )));
                    }
                    let Some(incident) = slot.link_incident.filter(|i| i.noticed) else {
                        return Err(refused(format!(
                            "@{holder_name}'s lost board-link incident has not been noticed yet"
                        )));
                    };
                    if !incident.relaunched
                        && matches!(live.first, FirstAttempt::Unused | FirstAttempt::NotNeeded | FirstAttempt::Done)
                    {
                        return Err(refused(format!(
                            "automatic board-link recovery is still available for @{holder_name} on {label}"
                        )));
                    }
                    return Ok(ExhaustedDispatch::BoardLink);
                }
                LinkState::Pending => {
                    return Err(refused(format!(
                        "{label} is already given out to @{holder_name} and its board link is still connecting"
                    )));
                }
                LinkState::Ready => {}
            }
        }
        match live.telling.exhausted_unread(now.as_u64(), newest) {
            Some(gave_up @ (GaveUp::Stuck | GaveUp::NotRead)) => Ok(ExhaustedDispatch::Telling(gave_up)),
            _ => Err(refused(format!(
                "{label} is already given out to @{holder_name} and automatic delivery is not exhausted"
            ))),
        }
    }

    /// Under the board's turn (during `BoardCall::MemberStop`): collects any `EndUnconfirmed`
    /// protected task runs of `member_id` that belong to a blocked `BCC-01` reassignment stage.
    ///
    /// `end_panes_of` skips `slot.protected_run` under the turn so sweeps never hijack an
    /// in-flight off-turn wait (`StopState::Ending`). Once a `BCC-01` stop has already finished
    /// unconfirmed (`StopState::EndUnconfirmed`), `MemberStop` rechecks its `GuardedTree`
    /// off-turn so confirming the stop proves the `StopRun` and lets the caller retry
    /// `task assign` directly without restarting `member_id`.
    pub(super) fn unconfirmed_exhausted_runs(&self, member_id: i64) -> Option<(i64, Vec<(PaneKey, StopRun)>)> {
        let candidates: Vec<(PaneKey, StopRun)> = self
            .slots()
            .iter()
            .filter(|(key, _)| key.member == member_id && key.task.is_some())
            .filter_map(|(key, slot)| {
                let guard = slot.stop_guard.as_ref().filter(|g| g.state == StopState::EndUnconfirmed)?;
                slot.guarded_tree.as_ref()?;
                let run = slot
                    .protected_run
                    .as_ref()
                    .filter(|run| run.pane_id == guard.pane_id && run.run_gen == guard.run_gen)?;
                Some((*key, run.clone()))
            })
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let ledger = self.board.ledger();
        let runs: Vec<(PaneKey, StopRun)> = candidates
            .into_iter()
            .filter(|(key, run)| {
                let Some(task_id) = key.task else { return false };
                let Ok(Some(stage)) = ledger.pending_handoff_get(task_id) else { return false };
                if !stage.blocked
                    || stage.from_member != member_id
                    || ExhaustedDispatch::from_handoff_why(&stage.why).is_none()
                {
                    return false;
                }
                matches!(
                    ledger.stop_protection(run),
                    Ok(Some(proof)) if Some(proof.id) == stage.protection_id && proof.proven_at_ms.is_none()
                )
            })
            .collect();
        (!runs.is_empty()).then_some((member_id, runs))
    }

    /// Back under the board's turn after off-turn `end_protected_run` for `MemberStop`'s
    /// `EndUnconfirmed` `BCC-01` runs: records stop proofs, lifts cleared guards, and refreshes
    /// `BoardReply::MemberStopped`'s `all_ended` and `member` view.
    pub(super) fn finish_unconfirmed_exhausted_rechecks(
        &self,
        member_id: i64,
        runs: &[(PaneKey, StopRun)],
        gone: &[bool],
        reply: Option<&mut BoardReply>,
    ) {
        for ((key, run), ended) in runs.iter().zip(gone) {
            self.stop_guard_end(*key, &run.pane_id, run.run_gen, *ended);
            if *ended {
                if let Some(slot) = self.slots().get_mut(key) {
                    slot.ends_unconfirmed = false;
                }
            }
        }
        let Some(BoardReply::MemberStopped { member: shown, all_ended }) = reply else {
            return;
        };
        let rechecked_gone = gone.iter().all(|g| *g) && runs.iter().all(|(key, _)| self.start_blocked(*key).is_none());
        let no_programs = {
            let programs = self.programs();
            !programs.known.iter().any(|k| k.member_id == member_id)
                && !programs.unknown.iter().any(|(of, _)| *of == member_id)
        };
        let no_guards = !self
            .slots()
            .iter()
            .any(|(key, slot)| key.member == member_id && (slot.stop_guard.is_some() || slot.ends_unconfirmed));
        let member = self.board.ledger().member(member_id).ok().flatten();
        let no_unproven =
            member.as_ref().is_some_and(|m| self.keys_of(m).into_iter().all(|key| self.start_blocked(key).is_none()));
        if rechecked_gone && no_programs && no_guards && no_unproven {
            *all_ended = true;
        }
        if let Some(current) = member {
            if let Ok(view) = self.member_view(&current, Viewer::Person) {
                *shown = view;
            }
        }
    }
}
