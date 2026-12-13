//! Backup failover (`ARCH-03`): a Lead exchanging runs with its backup in place, a worker's task
//! moved to its backup in two stop-confirmed phases, the manual `MemberToBackup` call, and the
//! coordinator's attention note.

use super::*;

/// A fixed heading emitted by `Refused::of` for model or account limits.
fn scoped_heading(reason: &str) -> Option<&str> {
    reason.split_once(ROUTING_PAUSE).map(|(heading, _)| heading)
}

/// Legacy rows have no scope. A member's own rest never belongs to its siblings.
fn member_only(reason: &str) -> bool {
    reason.starts_with("switched to backup by ") || matches!(reason, REPEATED_ERRORS | "model unavailable or moved")
}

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
    /// refusal `cooldown` atomically under `self.turn` ([`Self::record_refusal_cooldown`]).
    pub(super) fn moved_to_backup_for(
        self: &Arc<Self>,
        key: PaneKey,
        why: &str,
        expected_pane_id: Option<&str>,
        cooldown: Option<Cooldown<'_>>,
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
    /// (`--to`) tasks and permitting (while clearing) a resting backup (rule B5). The task's
    /// owner is not told of the move where it is `skip_notify` (the coordinator that moved it at
    /// once, already told by its own reply).
    pub(super) fn move_worker_to_backup_manual(
        self: &Arc<Self>,
        key: PaneKey,
        why: &str,
        holds_turn: bool,
        skip_notify: Option<Party>,
    ) -> FailoverOutcome {
        let outcome = self.move_task_to_backup(key, why, holds_turn, true, skip_notify, None, None);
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
        until_ms: EpochMs,
    ) {
        let now = self.wall_now();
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

    /// Rests `member_id` until `cooldown.until_ms`, never shortening a longer rest it is on.
    /// On a shared rest the members of its project running the same harness on the same limit
    /// ([`cf_harness::Harness::quota_bucket`], by the model each runs on) rest with it, each
    /// to the later of the two: they would be refused the same. Of those, only the members a
    /// rest holds work back from: a lead, a member that takes tasks, and a backup of either;
    /// the Chief and Counsel are given nothing by a rest (`slot_runner`, `backup_to_use`).
    /// Without a known bucket only an explicit account refusal is shared.
    pub(super) fn record_refusal_cooldown(&self, member_id: i64, cooldown: Cooldown<'_>) {
        let ledger = self.board.ledger();
        let Ok(Some(source)) = ledger.member(member_id) else {
            return;
        };
        let mut rested = self.rest_at_least(&source, cooldown);
        let bucket = match cooldown.scope {
            QuotaScope::Bucket => self.quota_bucket_of(&source),
            QuotaScope::Model(name) => Some(name),
            QuotaScope::Account => Some("account"),
            QuotaScope::Member => None,
        };
        if let Some(bucket) = bucket {
            let siblings = ledger.members(source.project_id).unwrap_or_default();
            for sibling in siblings
                .iter()
                .filter(|m| !m.left && m.id != source.id && m.harness == source.harness && m.role.holds_work())
            {
                let shared = cooldown.scope == QuotaScope::Account || self.quota_bucket_of(sibling) == Some(bucket);
                if shared && self.rest_at_least(sibling, cooldown) {
                    tracing::info!(
                        member_id = sibling.id,
                        from_member = source.id,
                        harness = %source.harness,
                        bucket,
                        until_ms = cooldown.until_ms.as_u64(),
                        "quota bucket cooldown shared"
                    );
                    rested = true;
                }
            }
        }
        if rested {
            // Shown on the board at once, and the delivery loop wakes for when the rest ends.
            self.announce(source.id);
        }
    }

    /// The person's "Try again now" (`MemberStart`): `member_id`'s rest ends, and where it runs
    /// on a quota bucket, so does that of each member of its project that rests on the same
    /// harness and bucket ([`Self::record_refusal_cooldown`] rests them together): topping up
    /// credit, or a limit that reset early, frees them all. Each cleared is given what waits for
    /// it in line (`Board::clear_cooldown`). A harness with no bucket (`None`) clears the
    /// member alone. Says whose rests it cleared: the member's first.
    pub(super) fn clear_bucket_cooldown(&self, member_id: i64) -> Vec<i64> {
        let rest = self.board.active_cooldown(member_id).ok().flatten();
        warn_err("clear_cooldown", self.board.clear_cooldown(member_id));
        let mut cleared = vec![member_id];
        let ledger = self.board.ledger();
        let Ok(Some(source)) = ledger.member(member_id) else {
            return cleared;
        };
        // The ledger stores one reason per member. Match only our own scoped headings:
        // a credit top-up clears credit rests, never a separate model or manual hold.
        let reason = rest.as_ref().map_or("", |c| c.reason.as_str());
        if member_only(reason) {
            return cleared;
        }
        let heading = scoped_heading(reason);
        let bucket = self.quota_bucket_of(&source);
        if heading.is_none() && bucket.is_none() {
            return cleared;
        }
        let siblings = ledger.members(source.project_id).unwrap_or_default();
        // Any role: a Chief or Counsel a refusal of its own rested on the same bucket is freed
        // with it too; one that rests not is left alone.
        for sibling in siblings.iter().filter(|m| !m.left && m.id != source.id && m.harness == source.harness) {
            let Ok(Some(other)) = self.board.active_cooldown(sibling.id) else {
                continue;
            };
            let shared = match (heading, scoped_heading(&other.reason)) {
                (Some(a), Some(b)) => {
                    a == b
                        && (a.ends_with(" limit reached")
                            || matches!(a, "account out of credit" | "account quota reached"))
                }
                (None, None) => {
                    !member_only(&other.reason)
                        && (reason == "account out of credit") == (other.reason == "account out of credit")
                        && self.quota_bucket_of(sibling) == bucket
                }
                _ => false,
            };
            if shared {
                let done = self.board.clear_cooldown(sibling.id);
                if done.is_ok() {
                    tracing::info!(
                        member_id = sibling.id,
                        from_member = source.id,
                        harness = %source.harness,
                        bucket,
                        "quota bucket cooldown cleared"
                    );
                    cleared.push(sibling.id);
                }
                warn_err("clear_bucket_cooldown", done);
            }
        }
        if cleared.len() > 1 {
            self.announce(source.id);
        }
        cleared
    }

    /// Rests `member` until `cooldown.until_ms` unless it already rests longer. Whether it did.
    fn rest_at_least(&self, member: &Member, cooldown: Cooldown<'_>) -> bool {
        let existing = self.board.active_cooldown(member.id).ok().flatten().map_or(0, |c| c.until_ms);
        if cooldown.until_ms <= EpochMs::from_raw(existing) {
            return false;
        }
        let recorded = self.board.record_cooldown(member.id, cooldown.until_ms.as_u64(), cooldown.reason);
        let ok = recorded.is_ok();
        warn_err("record_cooldown", recorded);
        ok
    }

    /// The quota bucket `member` runs on: its harness's, by the model it runs on.
    fn quota_bucket_of(&self, member: &Member) -> Option<&'static str> {
        self.harnesses.get(member.harness.as_str())?.quota_bucket(self.runs_on(member).model.as_deref())
    }

    /// Executes a deferred manual worker backup move once its terminal is at rest.
    pub(super) fn move_worker_to_backup_at_rest(self: &Arc<Self>, key: PaneKey) {
        let now = self.uptime_ms();
        let why = {
            let mut slots = self.slots();
            let Some(slot) = slots.get_mut(&key) else {
                return;
            };
            let busy = slot.live.as_ref().is_some_and(|live| !live.is_at_rest(now));
            if busy {
                return;
            }
            slot.move_to_backup_at_rest.take()
        };
        if let Some(why) = why {
            // Moved after its caller's turn: its owner is told, whoever asked.
            self.move_worker_to_backup_manual(key, &why, false, None);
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
        cooldown: Option<Cooldown<'_>>,
    ) -> FailoverOutcome {
        match key.task {
            None => self.exchange_lead_with_backup(key, why, holds_turn, expected_pane_id, cooldown),
            Some(_) => self.move_task_to_backup(key, why, holds_turn, false, None, expected_pane_id, cooldown),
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
        cooldown: Option<Cooldown<'_>>,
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
        // The seat rests for what refused it, before its backup is looked at: where the refusal
        // is the account's, a backup running on the same quota bucket rests with it, and is not
        // exchanged onto the spent limit. An exchange made clears the seat's rest and puts its
        // backup row, which then holds the failed runs, on it (`Board::member_switch`).
        if let Some(cooldown) = cooldown.filter(|_| member.standing()) {
            self.record_refusal_cooldown(member.id, cooldown);
        }
        if !member.standing() || member.role != MemberRole::Lead || member.stopped || self.is_paused(member.project_id)
        {
            return FailoverOutcome::NotEligible;
        }
        if ledger.switch_of(member.id).ok().flatten().is_some() {
            return FailoverOutcome::NotEligible;
        }
        let Ok(Some(backup)) = self.board.backup_to_use(&member) else {
            return FailoverOutcome::NotEligible;
        };
        let now = self.wall_now();
        let failed_until = cooldown.map_or_else(|| now.saturating_add_ms(DEFAULT_QUOTA_COOLDOWN_MS), |c| c.until_ms);
        let switch = cf_ledger::Switch {
            harness: backup.harness.clone(),
            model: backup.model.clone(),
            effort: backup.effort.clone(),
            model_name: backup.model_name.clone(),
            asked_at_ms: now.as_u64(),
            swap: true,
            why: Some(why.to_owned()),
            skip_history: false,
        };
        if ledger.switch_set(member.id, &switch).is_err() {
            return FailoverOutcome::NotEligible;
        }
        // The backup row takes the failed runs, and the rest they are on: never shorter than a
        // longer one the seat already rests (a weekly limit's, say), which the exchange clears.
        let existing = self.board.active_cooldown(member.id).ok().flatten().map_or(0, |c| c.until_ms);
        match self.switch_member_with(
            member.id,
            Some(failed_until.max(EpochMs::from_raw(existing))),
            &lifecycle::ConvCheck::Unchecked,
        ) {
            Ok(()) => {
                tracing::info!(
                    member_id = member.id,
                    backup_id = backup.id,
                    "lead automatic backup exchange committed"
                );
                FailoverOutcome::Moved
            }
            Err(err) => {
                tracing::warn!(member_id = member.id, error = %err, "lead backup exchange failed");
                warn_err("lead_swap_clear", ledger.switch_clear(member.id));
                FailoverOutcome::NotEligible
            }
        }
    }

    /// Two-phase stop-confirmed move of a worker's task to its backup (`ARCH-03`). `allow_named`
    /// is the manual move (`cf4 team use-backup`): named tasks move too, and a stopped or paused
    /// primary does not hold the move back. `skip_notify`: see [`Board::moved_to_backup_with`].
    #[allow(clippy::too_many_arguments, reason = "stop-confirmed move parameters plus who is not told")]
    fn move_task_to_backup(
        self: &Arc<Self>,
        key: PaneKey,
        why: &str,
        holds_turn: bool,
        allow_named: bool,
        skip_notify: Option<Party>,
        expected_pane_id: Option<&str>,
        cooldown: Option<Cooldown<'_>>,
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
            // Before the backup is looked at: one running on the same spent quota bucket rests
            // too, and the task is not moved onto the same limit.
            if let Some(cooldown) = cooldown {
                self.record_refusal_cooldown(key.member, cooldown);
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
            let now = self.board.now();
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
        let ended_conv = self.active_copy(key);
        let now = self.wall_now();
        let committed = ledger.atomic(|| -> Result<Option<Member>, BoardError> {
            let moved = self.board.moved_to_backup_with(key.member, task, why, allow_named, skip_notify)?;
            if moved.is_some() && !allow_named {
                // Rule B2: every automatic move rests the failed primary runs at least `target_until`.
                let (target_until, reason) = cooldown
                    .map_or((now.saturating_add_ms(DEFAULT_QUOTA_COOLDOWN_MS), why), |c| (c.until_ms, c.reason));
                let existing = ledger.member_cooldown_active(key.member, now.as_u64())?.map_or(0, |c| c.until_ms);
                if target_until > EpochMs::from_raw(existing) {
                    ledger.member_cooldown_set(key.member, target_until.as_u64(), reason)?;
                }
            }
            ledger.pending_handoff_clear(task)?;
            Ok(moved)
        });
        let Ok(Some(backup)) = committed else {
            warn_err("pending_handoff_clear_uncommitted", ledger.pending_handoff_clear(task));
            return FailoverOutcome::NotEligible;
        };
        if let Some(copy) = ended_conv {
            self.copy_scheduled(vec![copy], None);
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
        let (member, backup) = board.member_to_backup_with_hold(caller, project, name, |id| self.start_hold(id))?;
        // Its work goes to its backup: what its harness's errors in a row were is over.
        self.error_streaks.clear(member.id);
        let now_ms = self.wall_now();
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
                    asked_at_ms: now_ms.as_u64(),
                    swap: true,
                    why: None,
                    skip_history: false,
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
                self.switch_member(member.id, &lifecycle::ConvCheck::Unchecked)?;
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
            self.record_refusal_cooldown(
                member.id,
                Cooldown {
                    until_ms: now_ms.saturating_add_ms(MANUAL_COOLDOWN_MS),
                    reason: &by_text,
                    scope: QuotaScope::Member,
                },
            );
            warn_err("clear_backup_cooldown", board.clear_cooldown(backup.id));
            // A coordinator moving a task at once is told so by this reply: no note of the move
            // to itself. One moved later (at rest) or by the person is told of all the same.
            let skip_notify = match caller {
                Caller::Person => None,
                Caller::Member(c) => Some(Party::Member(c.id)),
            };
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
                    .is_some_and(|live| !live.is_at_rest(self.uptime_ms()));
                if now || !busy || self.is_paused(project.id) {
                    self.move_worker_to_backup_manual(key, &by_text, true, skip_notify);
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
        Ok(BoardReply::MemberSwitched { member: self.member_view(&refreshed, Viewer::of(caller, &refreshed))? })
    }
}
