//! The change a call makes and the receipt of its reply: saved together where the change is of the
//! ledger alone, and after its terminals ended where it ends some; then what may only follow from a
//! change that is saved.

use super::*;

impl BoardRuntime {
    /// Carries out a call that changes the ledger alone, in one transaction with its receipt.
    pub(super) fn commit_in_ledger(
        self: &Arc<Self>,
        running: &Running<'_>,
        call: BoardCall,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let Running { request, kind, caller, legacy, receipt, .. } = running;
        // Validate the run last, inside the same transaction as mark_read, the
        // turn marker and any op_id. A lost pane rolls all of them back.
        self.board.ledger().atomic(|| -> Result<BoardReply, BoardError> {
            let reply = shown_to(caller, self.execute(running, call, changes)?, kind.explicit_task_read);
            if let Some((scope, id, digest)) = receipt {
                let reply_json = serde_json::to_string(&reply)
                    .map_err(|e| BoardError::Refused(format!("failed to serialize receipt: {e}")))?;
                self.board.ledger().operation_receipt_put(scope, id, digest, &reply_json, self.board.now())?;
            }
            if let Some(run) = legacy {
                run.check(self, request.pass)?;
            }
            if let Some(scope) = request.bound.filter(|_| kind.guarded) {
                self.bound_caller(scope, request.pass)?;
            }
            Ok(reply)
        })
    }

    /// Carries out a call that ends or starts terminals, or that only looks. What it took under the
    /// turn is waited for with the turn let go, and its receipt is saved after that.
    pub(super) fn commit_with_panes<'a>(
        self: &'a Arc<Self>,
        running: &Running<'_>,
        call: BoardCall,
        changes: &mut Changes,
        turn: &mut Turn<'a>,
    ) -> Result<BoardReply, BoardError> {
        let Running { request, kind, caller, receipt, prepared, .. } = running;
        let mut result = self.execute(running, call, changes);
        if let Some(join) = changes.held.as_mut().and_then(|ask| ask.join.take()) {
            // Recheck the project after the wait. Only the person can reach either move.
            let confirmed = self.off_turn(turn, || join.wait());
            let now = self.project_for(caller, request.project).map(|p| (caller.clone(), p));
            result = self.finish_held_join(join, confirmed, now);
        }
        if let Some(stop) = changes.exhausted.as_mut().and_then(|ask| ask.stop.take()) {
            let gone = self.off_turn(turn, || self.end_protected_run(&stop.run));
            let now = self.project_for(caller, request.project).map(|p| (caller.clone(), p));
            result = self.finish_exhausted_stop(stop, gone, now);
        }
        if let Some(taken) = changes.person_switch.take() {
            result = Ok(self.end_and_switch(*taken, turn)?);
        }
        if let Some(taken) = changes.start_person_switch.take() {
            result = Ok(self.switch_and_start(*taken, turn)?);
        }
        if let Some(recheck) = changes.unconfirmed_recheck.take() {
            let gone: Vec<bool> =
                self.off_turn(turn, || recheck.runs.iter().map(|(_, run)| self.end_protected_run(run)).collect());
            self.finish_unconfirmed_protected_rechecks(&recheck, &gone, result.as_mut().ok());
        }
        let desktop_revs = std::mem::take(&mut changes.desktop_revocations);
        if !desktop_revs.is_empty() {
            let desktop_gone = self
                .off_turn(turn, || desktop_revs.into_iter().fold(true, |acc, rev| acc & rev.wait_sync(Some(&self.rt))));
            if !desktop_gone {
                if let Ok(
                    BoardReply::MemberStopped { all_ended, .. }
                    | BoardReply::ProjectClosed { all_ended, .. }
                    | BoardReply::ProjectRemoved { all_ended, .. },
                ) = result.as_mut()
                {
                    *all_ended = false;
                }
            }
        }
        let _look = (kind.looks && request.bound.is_some()).then(|| self.lock_turn());
        if let Some(scope) = request.bound.filter(|_| kind.looks) {
            self.bound_caller(scope, request.pass)?;
            changes.woke_proof = self.hear_session(request, caller, &prepared.session);
        }
        let reply = result?;
        if let (Caller::Member(member), Some(acked)) = (caller, changes.acked.take()) {
            // Given to its own terminal, by the grant it runs with: the session it is in has the
            // brief now, and its next read does not bring it again.
            let key = self.key_of_caller(member);
            if let Some(live) = self
                .slots()
                .get_mut(&key)
                .and_then(|slot| slot.live.as_mut())
                .filter(|live| Some(live.grant.as_str()) == request.pass)
            {
                live.acked = acked;
                live.offered = None;
            }
            self.acked_kept(key);
        }
        let reply = shown_to(caller, reply, kind.explicit_task_read);
        if let Some((scope, id, digest)) = receipt {
            if let Ok(reply_json) = serde_json::to_string(&reply) {
                let _ = self.board.ledger().operation_receipt_put(scope, id, digest, &reply_json, self.board.now());
            }
        }
        Ok(reply)
    }

    /// Retire-before-replace off the turn (`SW-01`): stop outgoing terminal/leftovers,
    /// sync outgoing transcript & resolve specs off-turn, then commit only on proven stop.
    fn end_and_switch<'a>(
        self: &'a Arc<Self>,
        taken: lifecycle::TakenPersonSwitch,
        turn: &mut Turn<'a>,
    ) -> Result<BoardReply, BoardError> {
        let member_id = taken.member_id;
        let outcome = self.off_turn(turn, || self.end_person_switch(&taken));
        let start = self.finish_person_switch(taken, outcome)?;
        let member = self
            .board
            .ledger()
            .member(member_id)?
            .ok_or_else(|| BoardError::NotFound(format!("no team member {member_id}")))?;
        Ok(BoardReply::MemberSwitched { member: self.member_view(&member, Viewer::Person)?, start })
    }

    /// `MemberStart` with a pending Switch and `slot.live.is_none()` (`BLKR-2`):
    /// reap leftovers, sync transcript and specs off-turn, commit to the new harness,
    /// and start the new harness directly — never launching the old outgoing harness.
    fn switch_and_start<'a>(
        self: &'a Arc<Self>,
        taken: lifecycle::TakenPersonSwitch,
        turn: &mut Turn<'a>,
    ) -> Result<BoardReply, BoardError> {
        let member_id = taken.member_id;
        let key = taken.key;
        let outcome = self.off_turn(turn, || self.end_person_switch(&taken));
        let failed = match self.finish_person_switch(taken, outcome) {
            Err(why) => Some(why.to_string()),
            Ok(Some(cf_proto::SwitchStart::Spawned)) => None,
            Ok(Some(cf_proto::SwitchStart::StartFailed { why })) => Some(why),
            Ok(_) => {
                let current = self
                    .board
                    .ledger()
                    .member(member_id)?
                    .ok_or_else(|| BoardError::NotFound(format!("no team member {member_id}")))?;
                if !current.stopped && !self.is_paused(current.project_id) && self.has_place_for(&current, key) {
                    self.board.started_again(current.id, None)?;
                    self.start_pane_with(&current, key, None, lifecycle::ConvCheck::ForceNew);
                    self.slots()
                        .get(&key)
                        .filter(|slot| slot.live.is_none())
                        .map(|slot| slot.start_error.clone().unwrap_or_else(|| "terminal failed to start".to_owned()))
                } else {
                    None
                }
            }
        };
        let current = self
            .board
            .ledger()
            .member(member_id)?
            .ok_or_else(|| BoardError::NotFound(format!("no team member {member_id}")))?;
        Ok(BoardReply::MemberStarted { member: self.member_view(&current, Viewer::Person)?, failed })
    }

    /// Publishes what the call changed, and starts what it let start, before its turn is released.
    pub(super) fn after_commit<'a>(
        self: &'a Arc<Self>,
        running: &Running<'_>,
        mut changes: Changes,
        reply: &mut BoardReply,
        turn: &mut Turn<'a>,
    ) {
        let Running { request, kind, receipt, prepared, .. } = running;
        // Rearmed before the turn is released, so the
        // pass it wakes may start a terminal that had given up, to bring an approved draft say.
        self.rearm_failed_starts(&changes.rearmed);
        // Approval keeps the draft's original ID, possibly older than a message already announced.
        // Let the next hook or reply report the new count only once approval has committed.
        if let Some(key) = changes.approved_for {
            if let Some(live) = self.slots().get_mut(&key).and_then(|slot| slot.live.as_mut()) {
                live.announced = None;
            }
        }
        if let Some(read) = changes.inbox {
            read.committed(self, matches!(reply, BoardReply::Inbox { again: true, .. }), request.bound.is_some());
        }
        for member_id in changes.removed {
            changes.desktop_revocations.push(self.clear_after_removal(member_id));
        }
        for project in &changes.touched_after_commit {
            self.touched(project);
        }
        // Nothing of theirs is to be delivered or started for it.
        for thread in &changes.shown_elsewhere {
            self.tell_watchers(thread, false);
        }
        brief::write_role_files(&changes.role_files);
        // A process may only start after the entire claim and its receipt commit.
        for attempt in changes.quota_retries {
            let key = PaneKey { member: attempt.member_id, task: attempt.task_id };
            let checked = prepared.pre_convs.get(&key).cloned();
            self.launch_retry(attempt, checked);
        }
        for (member_id, tasks) in changes.moved_tasks {
            self.relaunch_moved(member_id, &tasks);
            self.show_member_again(reply, member_id, receipt.as_ref());
        }
        if let Some((proj, coord_name)) = changes.hired {
            // Start newly hired standing seats AFTER SQLite commit so no process spawn ever runs
            // inside `ledger.atomic` (`A2-03`, `#6`).
            if !self.is_paused(proj.id) {
                if let Ok(Some(member)) = self.board.ledger().member_by_name(proj.id, &coord_name) {
                    if member.standing() {
                        self.start_added(&member, &prepared.imports);
                        self.touched(&proj);
                        self.show_member_again(reply, member.id, receipt.as_ref());
                    }
                }
            }
        }
        if let Some((thread, team)) = changes.new_thread {
            let _ = self.register_project_incarnation(&thread);
            self.touched_in_the_list(&thread);
            let starts = self.start_standing(&team, &external_sessions::Imports::default());
            if let BoardReply::ProjectStarted { chief_failed, not_started, .. } = reply {
                (*chief_failed, *not_started) = starts;
            }
            self.keep_reply_again(reply, receipt.as_ref());
        }
        if kind.gives_a_task {
            self.board.step("a task given, not yet answered");
        }
        if !changes.desktop_revocations.is_empty() {
            self.off_turn(turn, || {
                for revocation in changes.desktop_revocations {
                    revocation.wait_sync(Some(&self.rt));
                }
            });
        }
    }
}
