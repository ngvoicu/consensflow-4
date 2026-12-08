//! Backup failover (`ARCH-03`): a Lead exchanging runs with its backup in place, a worker's task
//! moved to its backup in two stop-confirmed phases, the manual `MemberToBackup` call, and the
//! coordinator's attention note.

use super::*;

impl BoardRuntime {
    /// Two-phase stop-confirmed backup failover (`ARCH-03`) for callers NOT holding `self.turn`:
    ///
    /// - Phase A (short `self.turn`): verify failover eligibility, persist `pending_handoffs`,
    ///   and revoke outgoing `run_grants`.
    /// - Phase B (no `self.turn`): call `end_pane(key)` and inspect its confirmation `bool`.
    /// - Phase C (short `self.turn`): re-verify the pending handoff wasn't superseded by `accept`,
    ///   `MemberStop`, or `ProjectClose`. If exit was NOT confirmed, keep `pending_handoffs` and
    ///   emit a durable `failover_blocked_notice` to the person & owner. Only when exit IS
    ///   confirmed, commit `moved_to_backup` + clear `pending_handoffs` atomically.
    pub(super) fn moved_to_backup(self: &Arc<Self>, key: PaneKey, why: &str) -> FailoverOutcome {
        self.moved_to_backup_for(key, why, None, None)
    }

    /// Automatic failover for a live pane trigger, verifying `expected_pane_id` and applying any
    /// refusal `cooldown` `(until_ms, reason)` atomically under `self.turn`.
    pub(super) fn moved_to_backup_for(
        self: &Arc<Self>,
        key: PaneKey,
        why: &str,
        expected_pane_id: Option<&str>,
        cooldown: Option<(u64, &str)>,
    ) -> FailoverOutcome {
        let outcome = self.move_to_backup_core(key, why, false, expected_pane_id, cooldown);
        self.finish_failover_slot(key, outcome);
        outcome
    }

    /// Same two-phase stop-confirmed failover for callers that already hold `self.turn`
    /// (`start_pane` when `try_start` failed `START_TRIES` times).
    pub(super) fn moved_to_backup_under_turn(self: &Arc<Self>, key: PaneKey, why: &str) -> FailoverOutcome {
        let outcome = self.move_to_backup_core(key, why, true, None, None);
        self.finish_failover_slot(key, outcome);
        outcome
    }

    /// Manual worker backup move (`cf4 team use-backup`), supporting both routed and named
    /// (`--to`) tasks and permitting (while clearing) a resting backup (rule B5).
    pub(super) fn move_worker_to_backup_manual(
        self: &Arc<Self>,
        key: PaneKey,
        why: &str,
        holds_turn: bool,
    ) -> FailoverOutcome {
        let outcome = self.move_task_to_backup(key, why, holds_turn, true, None, None);
        self.finish_failover_slot(key, outcome);
        outcome
    }

    /// Sends a coordinator attention note at most once per rest window (`until_ms`, rule B3),
    /// announcing and waking delivery so idle recipients receive it immediately.
    pub(super) fn notify_coordinator_attention(
        &self,
        op: &'static str,
        key: PaneKey,
        why: &str,
        said: Option<&str>,
        until_ms: u64,
    ) {
        let now = SystemClock.now_ms();
        {
            let mut slots = self.slots();
            let slot = slots.entry(key).or_default();
            if slot.attention_until_ms.is_some_and(|prev| prev > now) {
                return;
            }
            slot.attention_until_ms = Some(until_ms);
        }
        match self.board.tell_coordinator_attention(key.member, why, said) {
            Ok(true) => {
                self.announce(key.member);
                self.wake.notify_one();
            }
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(op, error = %err, "board side-effect failed");
            }
        }
    }

    /// Executes a deferred manual worker backup move once its terminal is at rest.
    pub(super) fn move_worker_to_backup_at_rest(self: &Arc<Self>, key: PaneKey) {
        let now = self.now_ms();
        let why = {
            let mut slots = self.slots();
            let Some(slot) = slots.get_mut(&key) else {
                return;
            };
            let busy = slot.live.as_ref().is_some_and(|live| live.command_running || !live.telling.at_rest(now));
            if busy {
                return;
            }
            slot.move_to_backup_at_rest.take()
        };
        if let Some(why) = why {
            self.move_worker_to_backup_manual(key, &why, false);
        }
    }

    pub(super) fn finish_failover_slot(&self, key: PaneKey, outcome: FailoverOutcome) {
        if outcome == FailoverOutcome::NotEligible {
            let was_moving = self.slots().get_mut(&key).is_some_and(|slot| std::mem::take(&mut slot.moving));
            if was_moving {
                self.announce(key.member);
            }
        }
    }

    /// Automatic failover of one terminal: a Lead's own terminal exchanges runs with its backup
    /// in place; a task's terminal moves its task to the member's backup.
    fn move_to_backup_core(
        self: &Arc<Self>,
        key: PaneKey,
        why: &str,
        holds_turn: bool,
        expected_pane_id: Option<&str>,
        cooldown: Option<(u64, &str)>,
    ) -> FailoverOutcome {
        match key.task {
            None => self.exchange_lead_with_backup(key, why, holds_turn, expected_pane_id, cooldown),
            Some(_) => self.move_task_to_backup(key, why, holds_turn, false, expected_pane_id, cooldown),
        }
    }

    /// Whether `key`'s live terminal is still the pane `expected` names.
    fn pane_is(&self, key: PaneKey, expected: &str) -> bool {
        self.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some_and(|live| live.pane_id == expected)
    }

    /// Standing seat automatic failover: a Lead exchanges runs + args in place with its backup
    /// row; Chief and Counsel have no backups.
    fn exchange_lead_with_backup(
        self: &Arc<Self>,
        key: PaneKey,
        why: &str,
        holds_turn: bool,
        expected_pane_id: Option<&str>,
        cooldown: Option<(u64, &str)>,
    ) -> FailoverOutcome {
        let ledger = self.board.ledger();
        let _turn = (!holds_turn).then(|| self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        if let Some(expected) = expected_pane_id {
            if !self.pane_is(key, expected) {
                return FailoverOutcome::Stale;
            }
        }
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return FailoverOutcome::NotEligible;
        }
        let Ok(Some(member)) = ledger.member(key.member) else {
            return FailoverOutcome::NotEligible;
        };
        let record_standing_cooldown = || {
            if let Some((until, reason)) = cooldown {
                warn_err("record_cooldown_standing", self.board.record_cooldown(member.id, until, reason));
            }
        };
        if !member.standing() || member.role != MemberRole::Lead || member.stopped || self.is_paused(member.project_id)
        {
            if member.standing() {
                record_standing_cooldown();
            }
            return FailoverOutcome::NotEligible;
        }
        if ledger.switch_of(member.id).ok().flatten().is_some() {
            record_standing_cooldown();
            return FailoverOutcome::NotEligible;
        }
        let Ok(Some(backup)) = self.board.backup_to_use(&member) else {
            record_standing_cooldown();
            return FailoverOutcome::NotEligible;
        };
        let now = SystemClock.now_ms();
        let failed_until = cooldown.map_or_else(|| now.saturating_add(DEFAULT_QUOTA_COOLDOWN_MS), |(u, _)| u);
        let switch = cf_ledger::Switch {
            harness: backup.harness.clone(),
            model: backup.model.clone(),
            effort: backup.effort.clone(),
            model_name: backup.model_name.clone(),
            asked_at_ms: now,
            swap: true,
            why: Some(why.to_owned()),
        };
        if ledger.switch_set(member.id, &switch).is_err() {
            record_standing_cooldown();
            return FailoverOutcome::NotEligible;
        }
        match self.switch_member_with(member.id, Some(failed_until)) {
            Ok(()) => {
                tracing::info!(
                    member_id = member.id,
                    backup_id = backup.id,
                    why,
                    "lead automatic backup exchange committed"
                );
                FailoverOutcome::Moved
            }
            Err(err) => {
                tracing::warn!(member_id = member.id, error = %err, "lead backup exchange failed");
                warn_err("lead_swap_clear", ledger.switch_clear(member.id));
                record_standing_cooldown();
                FailoverOutcome::NotEligible
            }
        }
    }

    /// Two-phase stop-confirmed move of a worker's task to its backup (`ARCH-03`). `allow_named`
    /// is the manual move (`cf4 team use-backup`): named tasks move too, and a stopped or paused
    /// primary does not hold the move back.
    fn move_task_to_backup(
        self: &Arc<Self>,
        key: PaneKey,
        why: &str,
        holds_turn: bool,
        allow_named: bool,
        expected_pane_id: Option<&str>,
        cooldown: Option<(u64, &str)>,
    ) -> FailoverOutcome {
        let Some(task) = key.task else {
            return FailoverOutcome::NotEligible;
        };
        let ledger = self.board.ledger();
        // Phase A: validate eligibility, persist pending_handoffs, and revoke outgoing grant.
        let prepared: Option<Member> = {
            let _turn = (!holds_turn).then(|| self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
            if let Some(expected) = expected_pane_id {
                if !self.pane_is(key, expected) {
                    return FailoverOutcome::Stale;
                }
            }
            if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
                return FailoverOutcome::NotEligible;
            }
            if let Some((until, reason)) = cooldown {
                warn_err("record_cooldown_worker", self.board.record_cooldown(key.member, until, reason));
            }
            let Ok(Some(member)) = ledger.member(key.member) else {
                return FailoverOutcome::NotEligible;
            };
            if !allow_named && (member.stopped || self.is_paused(member.project_id)) {
                return FailoverOutcome::NotEligible;
            }
            // Manual moves (`allow_named`) go on off a stopped primary; one rule for both (`T-123 F7`).
            let candidate = self.board.failover_candidate(key.member, task, allow_named).ok().flatten();
            let Some(backup) = candidate else {
                return FailoverOutcome::NotEligible;
            };
            let now = SystemClock.now_ms();
            let staged = ledger.atomic(|| -> Result<(), cf_ledger::LedgerError> {
                ledger.pending_handoff_set(task, key.member, backup.id, why, now)?;
                ledger.run_grant_revoke_for(key.member, Some(task), now)
            });
            if staged.is_err() {
                return FailoverOutcome::NotEligible;
            }
            Some(backup)
        };
        let Some(backup) = prepared else {
            return FailoverOutcome::NotEligible;
        };

        // Phase B: stop the outgoing terminal and verify its process tree exited (`self.turn` free
        // unless caller already held it).
        let stopped = self.end_pane(key);

        // Phase C: commit assignment ONLY if stop was confirmed and state was not superseded.
        let _turn = (!holds_turn).then(|| self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            warn_err("pending_handoff_clear_closing", ledger.pending_handoff_clear(task));
            return FailoverOutcome::NotEligible;
        }
        let Ok(Some(pending)) = ledger.pending_handoff_get(task) else {
            // Superseded while stopping (e.g. task accepted or cancelled).
            return FailoverOutcome::NotEligible;
        };
        if pending.from_member != key.member || pending.to_member != backup.id {
            return FailoverOutcome::NotEligible;
        }
        let Ok(Some(member)) = ledger.member(key.member) else {
            warn_err("pending_handoff_clear_missing_member", ledger.pending_handoff_clear(task));
            return FailoverOutcome::NotEligible;
        };
        if !allow_named && (member.stopped || self.is_paused(member.project_id)) {
            warn_err("pending_handoff_clear_paused", ledger.pending_handoff_clear(task));
            return FailoverOutcome::NotEligible;
        }
        if !stopped {
            tracing::warn!(
                member_id = key.member,
                task_id = task,
                backup_id = backup.id,
                "failover blocked: outgoing terminal process tree not confirmed stopped"
            );
            warn_err(
                "failover_blocked_notice",
                self.board.failover_blocked_notice(key.member, task, &backup.name, why),
            );
            if let Some(slot) = self.slots().get_mut(&key) {
                slot.moving = false;
                slot.told_unread = true;
                slot.start_error = Some(format!(
                    "failover to {} held: previous terminal processes could not be confirmed stopped",
                    backup.name
                ));
                slot.ended_unread = false;
            }
            self.announce(key.member);
            return FailoverOutcome::Blocked;
        }
        // Capture active worker task conversation before archiving so we copy its record off-turn (`A2-16`).
        let ended_conv = ledger.conversation_of(key.member, Some(task)).ok().flatten();
        let now = SystemClock.now_ms();
        let committed = ledger.atomic(|| -> Result<Option<Member>, BoardError> {
            let moved = self.board.moved_to_backup_with(key.member, task, why, allow_named)?;
            if moved.is_some() && !allow_named {
                // Rule B2: every automatic move rests the failed primary runs at least `target_until`.
                let (target_until, reason) = cooldown.unwrap_or((now.saturating_add(DEFAULT_QUOTA_COOLDOWN_MS), why));
                let existing = ledger.member_cooldown_active(key.member, now)?.map_or(0, |c| c.until_ms);
                if target_until > existing {
                    ledger.member_cooldown_set(key.member, target_until, reason)?;
                }
            }
            ledger.pending_handoff_clear(task)?;
            Ok(moved)
        });
        let Ok(Some(backup)) = committed else {
            warn_err("pending_handoff_clear_uncommitted", ledger.pending_handoff_clear(task));
            return FailoverOutcome::NotEligible;
        };
        if let Some((harness, name)) = ended_conv {
            self.copy_said_soon(vec![said::Conversation { member_id: key.member, harness, name, task_id: Some(task) }]);
        }
        self.forget_slot(key);
        tracing::info!(
            from_member = key.member,
            to_member = backup.id,
            task_id = task,
            manual = allow_named,
            "failover committed after confirmed stop"
        );
        self.announce(key.member);
        self.announce(backup.id);
        self.wake.notify_one();
        FailoverOutcome::Moved
    }

    /// `cf4 team use-backup` (`MemberToBackup`): a Lead exchanges runs with its backup in place;
    /// a worker's tasks under way move to its backup, now or once its terminal is at rest.
    pub(super) fn member_to_backup_call(
        self: &Arc<Self>,
        caller: &Caller,
        project: &Project,
        name: &str,
        now: bool,
    ) -> Result<BoardReply, BoardError> {
        let board = &self.board;
        let (member, backup) = board.member_to_backup(caller, project, name)?;
        let now_ms = SystemClock.now_ms();
        if member.standing() {
            // Lead: atomic run+args exchange via `switch_member` (immediately when `now`,
            // paused, or unstarted; otherwise at the end of the current turn).
            board.ledger().switch_set(
                member.id,
                &cf_ledger::Switch {
                    harness: backup.harness.clone(),
                    model: backup.model.clone(),
                    effort: backup.effort.clone(),
                    model_name: backup.model_name.clone(),
                    asked_at_ms: now_ms,
                    swap: true,
                    why: None,
                },
            )?;
            let has_terminal = {
                let mut slots = self.slots();
                let slot = slots.entry(PaneKey::own(member.id)).or_default();
                slot.change_at_rest = false;
                slot.swap_by = Some(match caller {
                    Caller::Person => Party::Person,
                    Caller::Member(m) => Party::Member(m.id),
                });
                slot.live.is_some()
            };
            if now || !has_terminal || self.is_paused(project.id) {
                self.switch_member(member.id)?;
            } else {
                self.wake.notify_one();
            }
        } else {
            // Taking worker: rest primary for `MANUAL_COOLDOWN_MS`, clear backup rest
            // (rule B5), and move active routed AND named tasks (now or at turn end).
            let by_text = match caller {
                Caller::Person => "switched to backup by you".to_owned(),
                Caller::Member(c) => format!("switched to backup by @{}", c.name),
            };
            warn_err(
                "record_manual_cooldown",
                board.record_cooldown(member.id, now_ms.saturating_add(MANUAL_COOLDOWN_MS), &by_text),
            );
            warn_err("clear_backup_cooldown", board.clear_cooldown(backup.id));
            let open = board.ledger().open_tasks_of(member.id)?;
            for task in open {
                let under_way = matches!(
                    task.state,
                    cf_proto::TaskState::Queued | cf_proto::TaskState::Working | cf_proto::TaskState::Waiting
                );
                if !under_way {
                    continue;
                }
                let key = PaneKey { member: member.id, task: Some(task.id) };
                let busy = self
                    .slots()
                    .get(&key)
                    .and_then(|s| s.live.as_ref())
                    .is_some_and(|live| live.command_running || !live.telling.at_rest(self.now_ms()));
                if now || !busy || self.is_paused(project.id) {
                    self.move_worker_to_backup_manual(key, &by_text, true);
                } else {
                    self.slots().entry(key).or_default().move_to_backup_at_rest = Some(by_text.clone());
                    self.wake.notify_one();
                }
            }
            self.announce(backup.id);
        }
        let refreshed = board
            .ledger()
            .member(member.id)?
            .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
        Ok(BoardReply::MemberSwitched { member: self.member_view(&refreshed, matches!(caller, Caller::Person))? })
    }
}
