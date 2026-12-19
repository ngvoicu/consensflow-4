//! Backup failover (`ARCH-03`): a Lead exchanging runs with its backup in place, a worker's task
//! moved to its backup in two stop-confirmed phases, the manual `MemberToBackup` call, and the
//! coordinator's attention note.

use super::*;
use cf_harness::record::{Refusal as Observation, Refused as Kind};
use cf_ledger::{HandoffOutcome, HandoffRequest, HandoffRun, HeldWhy, Refusal, RefusalCoverage, RefusalKind, StopRun};
use cf_proto::{MoveOutcome, MoveView};

/// Why a move did not happen, where the host knows it for sure (`QM-07`).
const STOP_NOT_CONFIRMED: &str = "its terminal could not be confirmed stopped";

impl FailoverOutcome {
    /// What one task's move came to, as a reply reports it (`QM-07`), and why it did not move
    /// where that is known. Nothing moved unless it was committed: a stale trigger is not eligible.
    pub(super) fn as_move(self) -> (MoveOutcome, Option<&'static str>) {
        match self {
            FailoverOutcome::Moved => (MoveOutcome::Moved, None),
            FailoverOutcome::Blocked => (MoveOutcome::Blocked, Some(STOP_NOT_CONFIRMED)),
            FailoverOutcome::NotEligible | FailoverOutcome::Stale => (MoveOutcome::NotEligible, None),
        }
    }
}

impl BoardRuntime {
    /// Stop-confirmed backup failover (`ARCH-03`) for callers NOT holding `self.turn`: a
    /// running terminal is taken under T-700's guard and the move made only on that run's proven
    /// end ([`Self::move_task_to_backup`], [`Self::exchange_lead_with_backup`]); an end not
    /// confirmed blocks it, with a durable `failover_blocked_notice` to the person and owner.
    pub(super) fn moved_to_backup(self: &Arc<Self>, key: PaneKey, cause: &Cause<'_>) -> FailoverOutcome {
        self.moved_to_backup_for(key, cause, None, None)
    }

    /// Automatic failover for a live pane trigger, verifying `expected_pane_id` and applying an
    /// unavailable model's `cooldown` to its member alone under `self.turn` ([`Self::rest_member`]).
    pub(super) fn moved_to_backup_for(
        self: &Arc<Self>,
        key: PaneKey,
        cause: &Cause<'_>,
        expected_pane_id: Option<&str>,
        cooldown: Option<Cooldown<'_>>,
    ) -> FailoverOutcome {
        let outcome = self.move_to_backup_core(key, cause, false, expected_pane_id, cooldown);
        self.finish_failover_slot(key, outcome);
        outcome
    }

    /// Same two-phase stop-confirmed failover for callers that already hold `self.turn`
    /// (`start_pane` when `try_start` failed `START_TRIES` times).
    pub(super) fn moved_to_backup_under_turn(self: &Arc<Self>, key: PaneKey, cause: &Cause<'_>) -> FailoverOutcome {
        let outcome = self.move_to_backup_core(key, cause, true, None, None);
        self.finish_failover_slot(key, outcome);
        outcome
    }

    /// Sends a coordinator attention note at most once per rest window (`until_ms`, rule B3),
    /// announcing and waking delivery so idle recipients receive it immediately. The note is
    /// kept as the seat's open one, for a turn its terminal completes later to be added to.
    pub(super) fn notify_coordinator_attention(
        &self,
        op: &'static str,
        key: PaneKey,
        attention: Attention<'_>,
        until_ms: EpochMs,
    ) {
        let now = self.wall_now();
        let runs = {
            let mut slots = self.slots();
            let slot = slots.entry(key).or_default();
            if slot.attention_until_ms.is_some_and(|prev| prev > now) {
                return;
            }
            slot.attention_until_ms = Some(until_ms);
            slot.live.as_ref().map(OpenAttention::runs_of)
        };
        match self.board.alert_coordinator(key.member, attention) {
            Ok(Some(message_id)) => {
                if let (Some(runs), Some(slot)) = (runs, self.slots().get_mut(&key)) {
                    slot.open_attention = Some(OpenAttention { message_id, runs });
                }
                self.announce(key.member);
                self.wake.notify_one();
            }
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(op, error = %err, "board side-effect failed");
            }
        }
    }

    /// Rests `member_id` alone until `cooldown.until_ms`, never shortening a longer operative
    /// hold it is on: for a model that is unavailable, or its harness's errors in a row. A
    /// provider's usage or credit refusal rests no one, its siblings and its account included:
    /// each member's own attempt decides (`QM-11`).
    pub(super) fn rest_member(&self, member_id: i64, cooldown: Cooldown<'_>) {
        let Ok(Some(member)) = self.board.ledger().member(member_id) else {
            return;
        };
        if self.rest_at_least(&member, cooldown) {
            // Shown on the board at once, and the delivery loop wakes for when the rest ends.
            self.announce(member.id);
        }
    }

    /// Rests `member` until `cooldown.until_ms` unless its operative hold is longer. Whether it
    /// did. A history row ([`cf_ledger::Ledger::member_cooldown_active`]) is never carried over.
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

    /// One task's move as a reply reports it (`QM-07`), whichever path moved it or left it: the
    /// host's own `outcome` and why, the backup `to` it was asked to go to, and its assignee read
    /// back from the ledger now, never taken from `to` or from the member that changed.
    pub(super) fn move_reply(
        &self,
        task: i64,
        to: i64,
        (outcome, why): (MoveOutcome, Option<&str>),
    ) -> Result<MoveView, BoardError> {
        self.board.move_view(task, to, outcome, why.map(str::to_owned))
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
        cause: &Cause<'_>,
        holds_turn: bool,
        expected_pane_id: Option<&str>,
        cooldown: Option<Cooldown<'_>>,
    ) -> FailoverOutcome {
        match key.task {
            None => self.exchange_lead_with_backup(key, cause, holds_turn, expected_pane_id, cooldown),
            Some(_) => self.move_task_to_backup(key, cause, holds_turn, expected_pane_id, cooldown),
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
        cause: &Cause<'_>,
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
        if self.start_blocked(key).is_some() {
            return FailoverOutcome::Blocked;
        }
        // Only ordinary failures (including unavailable models) take this path.
        if let Some(cooldown) = cooldown.filter(|_| member.standing()) {
            self.rest_member(member.id, cooldown);
        }
        if !member.standing() || member.role != MemberRole::Lead || member.stopped || self.is_paused(member.project_id)
        {
            return FailoverOutcome::NotEligible;
        }
        if !self.automatic_swap_allowed(member.id) || !matches!(ledger.switch_of(member.id), Ok(None)) {
            return FailoverOutcome::NotEligible;
        }
        let Ok(Some(backup)) = self.board.backup_to_use(&member) else {
            return FailoverOutcome::NotEligible;
        };
        let now = self.wall_now();
        let failed_until = cooldown.map_or_else(|| now.saturating_add_ms(DEFAULT_QUOTA_COOLDOWN_MS), |c| c.until_ms);
        let switch = self.exchange_request(&backup, Some(cause.stored_reason()));
        let existing = self.board.active_cooldown(member.id).ok().flatten().map_or(0, |c| c.until_ms);
        let until = Some(failed_until.max(EpochMs::from_raw(existing)));
        let live = self.slots().get(&key).and_then(|s| s.live.as_ref()).map(|l| l.pane_id.clone());
        if let Some(pane) = live {
            // The under-turn caller handles a start which never had a pane.
            if holds_turn || expected_pane_id.is_none() {
                return FailoverOutcome::Stale;
            }
            let gate = self.input_owner.gate(&pane);
            let Ok(held) = gate.try_lock() else { return FailoverOutcome::Stale };
            let Ok(run) = self.take_exchange(
                &member,
                backup,
                switch,
                &pane,
                AutoExchange { fact: None, cause: Some(cause.to_owned_cause()), cooldown: until },
            ) else {
                return FailoverOutcome::Stale;
            };
            // Its terminal is no longer the seat's: shown now, not once the backup runs.
            self.announce_ended(key.member);
            drop(held);
            drop(_turn);
            return self.wait_exchange(&run);
        }
        if ledger.switch_set(member.id, &switch).is_err() {
            return FailoverOutcome::NotEligible;
        }
        match self.switch_member_with(member.id, until, &lifecycle::ConvCheck::Unchecked) {
            Ok(_) => FailoverOutcome::Moved,
            Err(_) => FailoverOutcome::Blocked,
        }
    }

    /// Stop-confirmed automatic move of a worker's task to its backup (`ARCH-03`): for an
    /// unavailable model, a sign-in, errors in a row, a terminal given up on or one that would not
    /// start, never a quota refusal ([`Self::on_refusal`]). A terminal that runs is taken as a
    /// refused task's is, through T-700's guard ([`Self::detach_protected`]): under its input gate
    /// and the turn, its run, the board's stage and that stage's stop protection are one change;
    /// that run alone is waited for off the turn; and the stage is finished on that run's own end
    /// ([`Self::finish_stage`]). Where nothing runs, what its earlier terminals left is ended
    /// under the same turn, no terminal taken, and the move is made at once on that end; an end
    /// not confirmed holds the task ([`Self::automatic_not_running`]). The manual move
    /// (`cf4 team use-backup`) has its own path (`manual.rs`, `QM-05`).
    fn move_task_to_backup(
        self: &Arc<Self>,
        key: PaneKey,
        cause: &Cause<'_>,
        holds_turn: bool,
        expected_pane_id: Option<&str>,
        cooldown: Option<Cooldown<'_>>,
    ) -> FailoverOutcome {
        let Some(task) = key.task else {
            return FailoverOutcome::NotEligible;
        };
        let ledger = self.board.ledger();
        let turn = (!holds_turn).then(|| self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        if let Some(expected) = expected_pane_id {
            if !self.pane_is(key, expected) {
                return FailoverOutcome::Stale;
            }
        }
        if self.closing.load(std::sync::atomic::Ordering::SeqCst)
            || self.start_blocked(key).is_some()
            || self.task_awaits_recovery(key)
        {
            return FailoverOutcome::NotEligible;
        }
        // An unavailable model rests its member alone, before the backup is looked at.
        if let Some(cooldown) = cooldown {
            self.rest_member(key.member, cooldown);
        }
        let Ok(Some(member)) = ledger.member(key.member) else {
            return FailoverOutcome::NotEligible;
        };
        if member.stopped || self.is_paused(member.project_id) {
            return FailoverOutcome::NotEligible;
        }
        let Ok(Some(backup)) = self.board.failover_candidate(key.member, task, false) else {
            return FailoverOutcome::NotEligible;
        };
        let live = self.slots().get(&key).and_then(|s| s.live.as_ref()).map(|l| l.pane_id.clone());
        let Some(pane) = live else {
            // Nothing runs there: what its earlier terminals left is ended under this turn, no
            // terminal taken, so that nothing starts there before the move is decided.
            let stopped = self.end_removed_pane(key, None);
            return self.automatic_not_running(key, &backup, stopped, cause, cooldown);
        };
        // The under-turn caller handles a start that never had a pane: its turn is not let go.
        if holds_turn {
            return FailoverOutcome::Stale;
        }
        let gate = self.input_owner.gate(&pane);
        let Ok(held) = gate.try_lock() else { return FailoverOutcome::NotEligible };
        let now = self.board.now();
        let stored_why = cause.stored_reason();
        let taken = self.detach_protected(key, &pane, |run| {
            let request = HandoffRequest {
                task_id: task,
                from_member: key.member,
                to_member: backup.id,
                why: &stored_why,
                asked_by: Party::Board,
                run: HandoffRun::Begin(run),
                reservation: None,
            };
            Ok(ledger.pending_handoff_stage(request, None, None, now)?)
        });
        let Ok((run, stage)) = taken else { return FailoverOutcome::NotEligible };
        self.slots().entry(key).or_default().automatic_move = Some(stage);
        self.announce(key.member);
        drop(held);
        drop(turn);
        let gone = self.end_protected_run(&run);
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.stop_guard_end(key, &pane, run.run_gen, gone);
        let mut copy = None;
        let finished = self.automatic_end(key, &run, stage, backup.project_id, gone).and_then(|(spent, proven)| {
            let commit = || -> Result<bool, BoardError> {
                if spent {
                    return Ok(false);
                }
                ledger.pending_handoff_finish(task, stage, HandoffOutcome::Moved, None, now)?;
                copy = self.active_copy(key);
                self.commit_automatic(key, &backup, cause, cooldown)
            };
            let held = || {
                if !spent {
                    self.automatic_held(key, &backup.name, cause);
                }
                Ok(())
            };
            Ok((self.finish_stage(task, stage, proven, commit, held)?, proven))
        });
        match finished {
            Ok((true, _)) => self.automatic_moved(key, backup.id, copy),
            Ok((false, false)) => FailoverOutcome::Blocked,
            Ok((false, true)) => FailoverOutcome::NotEligible,
            Err(err) => {
                tracing::warn!(member_id = key.member, task_id = task, error = %err, "automatic move not settled");
                FailoverOutcome::NotEligible
            }
        }
    }

    /// With the turn, a task whose terminal no longer runs (given up on, or never started), once
    /// what its earlier terminals left was ended (`stopped`): moved at once, where nothing started
    /// there meanwhile and nothing else came first. An end not confirmed holds it, told once,
    /// until the person's Start sees all of it gone ([`Self::task_awaits_recovery`]).
    fn automatic_not_running(
        self: &Arc<Self>,
        key: PaneKey,
        backup: &Member,
        stopped: bool,
        cause: &Cause<'_>,
        cooldown: Option<Cooldown<'_>>,
    ) -> FailoverOutcome {
        let ledger = self.board.ledger();
        let started = self.slots().get(&key).is_some_and(|s| s.live.is_some() || s.launching_dir.is_some());
        let member = ledger.member(key.member).ok().flatten();
        if started
            || self.closing.load(std::sync::atomic::Ordering::SeqCst)
            || member.is_none_or(|m| m.stopped || self.is_paused(m.project_id))
        {
            return FailoverOutcome::NotEligible;
        }
        if !stopped {
            // Nothing else runs the task until that end is confirmed: no pass, move or start.
            self.slots().entry(key).or_default().ends_unconfirmed = true;
            self.automatic_held(key, &backup.name, cause);
            return FailoverOutcome::Blocked;
        }
        // Its active conversation, read before it is archived, is copied off the turn (`A2-16`).
        let copy = self.active_copy(key);
        match ledger.atomic(|| self.commit_automatic(key, backup, cause, cooldown)) {
            Ok(true) => self.automatic_moved(key, backup.id, copy),
            _ => FailoverOutcome::NotEligible,
        }
    }

    /// In the caller's change: the task moved to `backup`, and its failed primary rested (rule
    /// B2) at least until the unavailable model's or an ordinary error's `cooldown`, over its
    /// operative hold only. Whether it moved there; an error writes nothing.
    fn commit_automatic(
        &self,
        key: PaneKey,
        backup: &Member,
        cause: &Cause<'_>,
        cooldown: Option<Cooldown<'_>>,
    ) -> Result<bool, BoardError> {
        let Some(task) = key.task else { return Ok(false) };
        let ledger = self.board.ledger();
        if self.board.moved_to_backup_with(key.member, task, cause, false, None)?.is_none_or(|b| b.id != backup.id) {
            return Err(cf_ledger::LedgerError::StaleHandoff.into());
        }
        let now = self.wall_now();
        let stored_why = cause.stored_reason();
        let (until, reason) = cooldown
            .map_or((now.saturating_add_ms(DEFAULT_QUOTA_COOLDOWN_MS), stored_why.as_str()), |c| {
                (c.until_ms, c.reason)
            });
        let existing = ledger.member_cooldown_active(key.member, now.as_u64())?.map_or(0, |c| c.until_ms);
        if until > EpochMs::from_raw(existing) {
            ledger.member_cooldown_set(key.member, until.as_u64(), reason)?;
        }
        Ok(true)
    }

    /// An automatic move held for an end that is not confirmed: the person and the task's
    /// owner are told why, and its terminal says so.
    fn automatic_held(&self, key: PaneKey, backup: &str, cause: &Cause<'_>) {
        let Some(task) = key.task else { return };
        tracing::warn!(member_id = key.member, task_id = task, backup, "failover blocked: stop not confirmed");
        warn_err("failover_blocked_notice", self.board.failover_blocked_notice(key.member, task, backup, cause));
        if let Some(slot) = self.slots().get_mut(&key) {
            slot.moving = false;
            slot.told_unread = true;
            slot.start_error =
                Some(format!("failover to {backup} held: previous terminal processes could not be confirmed stopped"));
            slot.ended_unread = false;
        }
        self.announce(key.member);
    }

    /// What follows an automatic move's commit.
    fn automatic_moved(self: &Arc<Self>, key: PaneKey, to: i64, copy: Option<Arc<said::Pending>>) -> FailoverOutcome {
        if let Some(copy) = copy {
            self.copy_scheduled(vec![copy], None);
        }
        self.forget_slot(key);
        tracing::info!(
            from_member = key.member,
            to_member = to,
            task_id = key.task,
            "failover committed after confirmed stop"
        );
        self.announce(key.member);
        self.announce(to);
        self.wake.notify_one();
        FailoverOutcome::Moved
    }

    /// `cf4 team use-backup` (`MemberToBackup`): a Lead exchanges runs with its backup in place;
    /// a worker's tasks under way move to its configured backup, now or once its terminal's turn
    /// has ended (`manual.rs`). A worker's terminal taken for the move is ended by the caller off
    /// the turn ([`Self::end_manual_runs`]), which then finishes the call with the reply
    /// ([`Self::finish_manual_moves`]); `manual` holds what it takes.
    pub(super) fn member_to_backup_call(
        self: &Arc<Self>,
        caller: &Caller,
        project: &Project,
        name: &str,
        now: bool,
        exchange: &mut Option<StopRun>,
        manual: &mut Option<super::manual::ManualMoves>,
    ) -> Result<BoardReply, BoardError> {
        let board = &self.board;
        let (member, backup) = board.member_to_backup_with_hold(caller, project, name, |id| self.start_hold(id))?;
        if !member.standing() {
            // Each task says whether it moved, and why not (`manual.rs`).
            let moves = self.take_worker_moves(caller, project, &member, &backup, now)?;
            if !moves.takes_terminals() {
                return self.manual_moves_reply(caller, moves);
            }
            *manual = Some(moves);
            // The caller replies once the terminals it took are ended.
            return Ok(BoardReply::MemberSwitched {
                member: self.member_view(&member, Viewer::of(caller, &member))?,
                moves: Vec::new(),
                start: None,
            });
        }
        let key = PaneKey::own(member.id);
        if matches!(caller, Caller::Member(_)) && !self.automatic_swap_allowed(member.id) {
            return Err(refused(format!(
                "@{name} already tried its backup. Send one message to retry the current route or ask the user to change it."
            )));
        }
        if let Some(why) = self.start_blocked(key) {
            return Err(refused(format!("{}: {why}", member.name)));
        }
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(refused("host is closing"));
        }
        if self.slots().get(&key).is_some_and(|slot| slot.exchange.is_some()) {
            return Err(refused("a backup exchange is already pending"));
        }
        let request = self.exchange_request(&backup, None);
        let by = caller.party();
        let live = self.slots().get(&key).and_then(|s| s.live.as_ref()).map(|l| l.pane_id.clone());
        let immediate = now || live.is_none() || self.is_paused(project.id);
        if let Some(pane) = live.filter(|_| immediate) {
            let gate = self.input_owner.gate(&pane);
            let _held = gate.try_lock().map_err(|_| refused("the terminal is receiving input"))?;
            *exchange = Some(self.take_exchange(&member, backup, request, &pane, AutoExchange::default())?);
        } else {
            board.ledger().switch_set(member.id, &request)?;
        }
        {
            let mut slots = self.slots();
            let slot = slots.entry(key).or_default();
            slot.change_at_rest = false;
            slot.swap_by = Some(by);
        }
        let start = if immediate && exchange.is_none() {
            self.switch_member(member.id, &lifecycle::ConvCheck::Unchecked)?
        } else if !immediate {
            self.wake.notify_one();
            Some(cf_proto::SwitchStart::Deferred)
        } else {
            None
        };
        let refreshed = board
            .ledger()
            .member(member.id)?
            .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
        // A Lead's swap moves no task: its reply has none.
        Ok(BoardReply::MemberSwitched {
            member: self.member_view(&refreshed, Viewer::of(caller, &refreshed))?,
            moves: Vec::new(),
            start,
        })
    }
}

struct TakenWorker {
    run: StopRun,
    task: i64,
    movement: Option<(i64, Member)>,
    cause: OwnedCause,
    said: String,
}

impl BoardRuntime {
    /// One decision for a settled observation. TI-11's explicit safety-stop
    /// decision belongs here, before ordinary provider failure handling.
    /// True consumes the event, including stale observations. False leaves the
    /// existing error-turn bookkeeping and ordinary notice to the caller.
    pub(super) fn on_refusal(
        self: &Arc<Self>,
        key: PaneKey,
        pane_id: &str,
        observed: &Observation,
        current: impl FnOnce(&LivePane) -> bool,
    ) -> bool {
        let gate = self.input_owner.gate(pane_id);
        let held = gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let ledger = self.board.ledger();
        {
            let mut slots = self.slots();
            let Some(slot) = slots.get_mut(&key) else { return true };
            let Some(live) = slot.live.as_ref().filter(|l| l.pane_id == pane_id) else { return true };
            if !current(live)
                || slot.dismissed.as_ref().is_some_and(|d| d.matches(live))
                || slot.move_to_backup_at_rest.is_some()
                || slot.moving
            {
                return true;
            }
            // Even if it exits before we can bind its handle, a provider
            // refusal must never turn into a second, generic startup failure.
            if observed.refused != Kind::ModelUnavailable {
                slot.dismissed = Some(Dismissed::of(live));
            }
        }
        let Some(member) = ledger.member(key.member).ok().flatten() else { return true };
        if self.closing.load(std::sync::atomic::Ordering::SeqCst)
            || member.left
            || member.stopped
            || self.is_paused(member.project_id)
            || self.start_blocked(key).is_some()
            || self.task_awaits_recovery(key)
            || (key.task.is_some() && !self.board.work_under_way(key.member, key.task).unwrap_or(false))
        {
            return true;
        }
        let now = self.wall_now();
        let refusal = self.refused(key.member, observed, now);
        let kind = match observed.refused {
            Kind::Rate => {
                // Retried only by Try again, or by a message written after it: never by what
                // waits already, a timer or a later pass (`QM-06`).
                let newest = self.newest_for_retry(key).map_or(i64::MAX, |newest| newest.unwrap_or(0));
                let mut slots = self.slots();
                let slot = slots.entry(key).or_default();
                slot.rate_limited = true;
                slot.refused_through = Some(newest);
                drop(slots);
                if key.task.is_some() {
                    warn_err(
                        "tell_of_rate",
                        self.board.tell_of(key.member, key.task, &Trouble::Refused(refusal.as_cause())),
                    );
                }
                return false;
            }
            Kind::Usage => RefusalKind::Usage,
            Kind::Credits => RefusalKind::Credit,
            Kind::ModelUnavailable => {
                drop(turn);
                drop(held);
                return self.moved_to_backup_for(key, &refusal.as_cause(), Some(pane_id), refusal.cooldown())
                    != FailoverOutcome::NotEligible;
            }
        };
        let heading = Refused::heading(observed.refused, refusal.scope);
        let diagnostic_detail = refusal.diagnostic_detail(&heading);
        let fact = Refusal {
            member_id: key.member,
            task_id: key.task,
            kind,
            heading,
            at_ms: now.as_u64(),
            provider_reset_ms: observed.resets_at_ms,
            coverage: RefusalCoverage::Moving,
            told: false,
            stage_id: None,
            to_member_id: None,
        };
        let refusal_cause = Cause::ProviderRefusal {
            kind: refusal.refusal_cause(),
            detail: &diagnostic_detail,
            said: Some(&refusal.raw_said),
            backup_why: None,
        };
        let Some(task) = key.task else {
            let taken = self.refuse_seat(&member, pane_id, fact, Some(&refusal_cause));
            drop(turn);
            drop(held);
            match taken {
                Ok(Some(run)) => {
                    self.wait_exchange(&run);
                }
                Ok(None) => {}
                Err(err) => tracing::warn!(error = %err, "could not settle standing refusal"),
            }
            self.announce(key.member);
            self.wake.notify_one();
            return true;
        };
        let taken = self.take_refused_worker(key, &member, task, pane_id, fact, &refusal_cause, &refusal.raw_said);
        let taken = match taken {
            Ok(taken) => taken,
            Err(err) => {
                tracing::warn!(error = %err, "could not protect refused attempt");
                return true;
            }
        };
        // No rest: not on the member, its backup, its siblings or its account (`QM-11`).
        self.announce(key.member);
        self.wake.notify_one();
        drop(turn);
        drop(held);
        let gone = self.end_protected_run(&taken.run);
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.stop_guard_end(key, pane_id, taken.run.run_gen, gone);
        warn_err("finish_refusal", self.finish_refused_worker(key, taken, gone));
        true
    }

    /// Keep the first notice across retries and host opens. An incident on
    /// the swapped-in runs must still name the row with the refused runs.
    pub(super) fn tell_seat_hold(
        &self,
        fact: &Refusal,
        why: HeldWhy,
        refusal_cause: Option<&Cause<'_>>,
        notify_person: bool,
    ) -> Result<(), BoardError> {
        use cf_ledger::BackupHold;
        let backup_why = match why {
            HeldWhy::BackupHeld(BackupHold::Model) => Some("backup model unavailable"),
            HeldWhy::BackupHeld(BackupHold::Errors) => Some("backup on hold after repeated harness errors"),
            HeldWhy::BackupHeld(BackupHold::Other) => Some("backup on hold"),
            HeldWhy::BackupStopped => Some("backup stopped"),
            HeldWhy::BackupBusy(_) => Some("backup busy"),
            HeldWhy::BackupLeft => Some("backup left the team"),
            _ => None,
        };
        let (detail, said) = match refusal_cause {
            Some(Cause::ProviderRefusal { detail, said, .. }) => ((*detail).to_owned(), *said),
            _ => {
                let now = self.board.now();
                let detail = match fact.provider_reset_ms.filter(|&at| at > now) {
                    Some(at) => {
                        let minutes = at.saturating_sub(now).div_ceil(60_000);
                        format!("{}; resets in about {} h {} min", fact.heading, minutes / 60, minutes % 60)
                    }
                    None => fact.heading.clone(),
                };
                (detail, None)
            }
        };
        let cause =
            Cause::ProviderRefusal { kind: RefusalCause::from_ledger(fact.kind), detail: &detail, said, backup_why };
        self.board.tell_coordinator_attention_with_person(fact.member_id, cause, notify_person)?;
        Ok(())
    }

    fn hold_seat(&self, mut fact: Refusal, why: HeldWhy, refusal_cause: Option<&Cause<'_>>) -> Result<(), BoardError> {
        let ledger = self.board.ledger();
        let id = fact.member_id;
        ledger.atomic(|| -> Result<(), BoardError> {
            if let Some(previous) = ledger.refusal(id, None)? {
                if matches!(previous.coverage, RefusalCoverage::Held(_)) && previous.told {
                    return Ok(());
                }
                if previous.coverage == RefusalCoverage::Swapped {
                    fact.to_member_id = previous.to_member_id;
                    fact.told = previous.told;
                    if previous.told {
                        self.board.update_lead_blocked(id, previous.at_ms)?;
                    }
                }
                ledger.refusal_end(id, None)?;
            }
            fact.coverage = RefusalCoverage::Held(why);
            ledger.refusal_record(&fact)?;
            if ledger.refusal_mark_told(id)? {
                self.tell_seat_hold(&fact, why, refusal_cause, true)?;
            }
            Ok(())
        })?;
        self.mark_standing_refusal(id)
    }

    /// Caller holds this pane's input gate and the turn. No timer or
    /// bucket state belongs to this decision.
    fn refuse_seat(
        &self,
        member: &Member,
        pane: &str,
        mut fact: Refusal,
        refusal_cause: Option<&Cause<'_>>,
    ) -> Result<Option<StopRun>, BoardError> {
        let ledger = self.board.ledger();
        let id = member.id;
        let key = PaneKey::own(id);
        if !member.standing()
            || ledger.switch_of(id)?.is_some()
            || self.slots().get(&key).is_some_and(|s| s.change_at_rest || s.start_as_new)
        {
            return Ok(None);
        }
        // Even a seat with no backup needs a current grant. After EOF only
        // the pinned grant revoked by the watcher still owns this decision.
        let (token, generation, exited, pin) = {
            let slots = self.slots();
            let Some(slot) = slots.get(&key) else { return Ok(None) };
            let Some(live) = slot.live.as_ref().filter(|l| l.pane_id == pane) else { return Ok(None) };
            (live.grant.clone(), live.run_gen(), slot.pending_exit.as_deref() == Some(pane), slot.reported_run.clone())
        };
        let Some(grant) = ledger.run_grant_lookup(&token)? else { return Ok(None) };
        if grant.member_id != id
            || grant.task_id.is_some()
            || generation.is_some_and(|g| g != grant.run_gen)
            || grant.revoked_at_ms.is_some() != exited
            || exited && pin.is_none()
            || pin.is_some_and(|p| p.grant != grant || p.pane.pane_id() != pane)
        {
            return Ok(None);
        }
        let choice = if member.role != MemberRole::Lead {
            Err(HeldWhy::NoBackup)
        } else if !self.automatic_swap_allowed(id) {
            Err(HeldWhy::AlreadySwapped)
        } else {
            self.board.refusal_reserve(member)?
        };
        match choice {
            Ok(backup) => {
                let mut request = self.exchange_request(&backup, Some(fact.heading.clone()));
                // Keep the durable request paired with this refusal even when
                // the waiter has gone and only a proven stop remains.
                request.asked_at_ms = fact.at_ms;
                fact.coverage = RefusalCoverage::Blocked;
                fact.to_member_id = Some(backup.id);
                self.take_exchange(
                    member,
                    backup,
                    request,
                    pane,
                    AutoExchange { fact: Some(fact), cause: refusal_cause.map(Cause::to_owned_cause), cooldown: None },
                )
                .map(Some)
            }
            Err(why) => {
                self.hold_seat(fact, why, refusal_cause)?;
                let submitted = {
                    let mut slots = self.slots();
                    let Some(live) = slots.get_mut(&key).and_then(|s| s.live.as_mut()) else { return Ok(None) };
                    if live.telling.state() != Some(ProgramState::Error) {
                        return Ok(None);
                    }
                    live.telling.error_stood(false);
                    live.early_read = None;
                    live.read_this_turn = None;
                    live.submitted_after.take()
                };
                self.finish_reported_turn(key, submitted)?;
                Ok(None)
            }
        }
    }

    /// The input gate and turn cover validation through detach. No tree wait,
    /// slot lock or external I/O is needed inside the transaction.
    #[allow(clippy::too_many_arguments)]
    fn take_refused_worker(
        &self,
        key: PaneKey,
        member: &Member,
        task: i64,
        pane_id: &str,
        mut fact: Refusal,
        cause: &Cause<'_>,
        said: &str,
    ) -> Result<TakenWorker, BoardError> {
        let ledger = self.board.ledger();
        let (run, movement) = self.detach_protected(key, pane_id, |run| {
            let now = self.board.now();
            let movement = match self.board.refusal_backup(member, task)? {
                Ok(backup) => {
                    let stage = ledger.pending_handoff_stage(
                        HandoffRequest {
                            task_id: task,
                            from_member: key.member,
                            to_member: backup.id,
                            why: &fact.heading,
                            asked_by: Party::Board,
                            run: HandoffRun::Begin(run),
                            reservation: None,
                        },
                        None,
                        None,
                        now,
                    )?;
                    fact.stage_id = Some(stage);
                    fact.to_member_id = Some(backup.id);
                    Some((stage, backup))
                }
                Err(why) => {
                    ledger.protect_stop(run)?;
                    fact.coverage = RefusalCoverage::Held(why);
                    None
                }
            };
            ledger.refusal_record(&fact)?;
            if movement.is_none() {
                self.board.tell_of(key.member, key.task, &Trouble::Refused(*cause))?;
            }
            Ok(movement)
        })?;
        if let Some((stage, _)) = &movement {
            self.slots().entry(key).or_default().automatic_move = Some(*stage);
        }
        Ok(TakenWorker { run, task, movement, cause: cause.to_owned_cause(), said: said.to_owned() })
    }

    /// A late wait may prove a run, but only its original operation can finish. Replacements,
    /// even to the same backup, keep their own stage: the ledger finishes only this stage, and
    /// [`cf_engine::Board::move_refused_task`] commits only this stage's move, on its own fact,
    /// in the same change.
    fn finish_refused_worker(self: &Arc<Self>, key: PaneKey, taken: TakenWorker, gone: bool) -> Result<(), BoardError> {
        let Some((stage, target)) = taken.movement else { return Ok(()) };
        let ledger = self.board.ledger();
        let task = taken.task;
        let said = taken.said;
        let cause = taken.cause;
        let mut copy = None;
        let moved = ledger.atomic(|| -> Result<bool, BoardError> {
            let (spent, proven) = self.automatic_end(key, &taken.run, stage, target.project_id, gone)?;
            let commit = || -> Result<bool, BoardError> {
                if spent {
                    return Ok(false);
                }
                copy = self.active_copy(key);
                // A disqualified backup has already produced a specific hold.
                Ok(self.board.move_refused_task_with_said(task, stage, Some(&said))?.is_some())
            };
            // A late confirmation releases the execution guard. It cannot turn an unconfirmed
            // wait into an automatic move.
            let held = || -> Result<(), BoardError> {
                if !spent && ledger.task(task)?.is_some_and(|t| !t.told) {
                    self.board.failover_blocked_notice(key.member, task, &target.name, &cause.as_cause())?;
                    ledger.task_set_told(task, true)?;
                }
                Ok(())
            };
            self.finish_stage(task, stage, proven, commit, held)
        })?;
        if moved {
            if let Some(copy) = copy {
                self.copy_scheduled(vec![copy], None);
            }
            self.forget_slot(key);
            self.announce(target.id);
        }
        self.announce(key.member);
        self.wake.notify_one();
        Ok(())
    }

    /// Under the turn, once the run an automatic move took (`run`, for its `stage`, in
    /// `project`) was waited for, its own wait's word `gone`: whether the move is spent (a
    /// pause, the person's Stop, a removal or the host's close came since it was taken), and
    /// whether that run's end is proven for its stage: its own protection proven, nothing of its
    /// terminal unproven, and its own wait confirmed, or the move spent.
    fn automatic_end(
        &self,
        key: PaneKey,
        run: &StopRun,
        stage: i64,
        project: i64,
        gone: bool,
    ) -> Result<(bool, bool), BoardError> {
        let ledger = self.board.ledger();
        let kept = self.slots().get_mut(&key).is_some_and(|s| {
            let kept = s.live.is_none() && !s.op_spent && s.automatic_move == Some(stage);
            s.automatic_move = None;
            kept
        });
        let spent = !kept
            || self.closing.load(std::sync::atomic::Ordering::SeqCst)
            || self.is_paused(project)
            || !ledger.member(key.member)?.is_some_and(|m| !m.stopped && !m.left);
        let proven = ledger.stop_protection(run)?.is_some_and(|p| p.proven_at_ms.is_some())
            && !ledger.stop_unproven(key.member, key.task)?;
        Ok((spent, proven && (gone || spent)))
    }

    /// How a stage whose run a move took ends, with the turn, once that run's end was waited for:
    /// the one rule for a manual and an automatic move (`QM-05`). Not `proven`, it is frozen,
    /// blocked, and `held` says so once. Proven, `commit` makes the move in the same change as
    /// the stage's end; where it may not (`false`, having written only its own hold, or an
    /// error, having written nothing), the stage ends not committed, where it is left. Whether the
    /// move was made.
    pub(super) fn finish_stage(
        &self,
        task: i64,
        stage: i64,
        proven: bool,
        commit: impl FnOnce() -> Result<bool, BoardError>,
        held: impl FnOnce() -> Result<(), BoardError>,
    ) -> Result<bool, BoardError> {
        let ledger = self.board.ledger();
        let now = self.board.now();
        ledger.atomic(|| {
            if !proven {
                ledger.pending_handoff_finish(task, stage, HandoffOutcome::Blocked, None, now)?;
                held()?;
                return Ok(false);
            }
            let moved = ledger.atomic(commit).unwrap_or_else(|err| {
                tracing::info!(task_id = task, error = %err, "move not made");
                false
            });
            if !moved && ledger.pending_handoff_get(task)?.is_some_and(|h| h.stage_id == stage) {
                ledger.pending_handoff_finish(task, stage, HandoffOutcome::MoveNotCommitted, None, now)?;
            }
            Ok(moved)
        })
    }

    /// One-shot safe failover after `BoardCall::MemberBackup` configures a new eligible backup
    /// for a primary member (`m-6074`).
    ///
    /// Runs once right after the backup commits, under `self.turn` (releasing `turn` only while
    /// awaiting an active `StopGuard` teardown off-turn). Never creates background timers, never
    /// bypasses stop confirmation, and never touches tasks that were already moved, finished,
    /// cancelled, held for another reason (including `AlreadyMoved`), or paused by project/spec.
    ///
    /// - **Taking workers:** looks for an open task on `primary` still held solely because it
    ///   lacked a backup (`Held(NoBackup | BackupLeft)` with no active stage). Follows the exact
    ///   `StopGuard` three-way rule: proven stop commits atomically; active `Ending` stop joins
    ///   the stop wait off-turn and commits or blocks on its word; unconfirmed stop records
    ///   `Blocked` without launching the backup.
    /// - **Standing Leads:** when held solely for `NoBackup | BackupLeft` with a live terminal
    ///   still attached, triggers the normal stop-confirmed [`Self::take_exchange`] ->
    ///   [`Self::end_exchange_off_turn`] -> [`Self::finish_exchange`] swap once. An already-exited
    ///   Lead terminal with no live pane or proven stop is left held (never bypassing `StopGuard`).
    pub(super) fn recover_held_for_new_backup<'a>(
        self: &'a Arc<Self>,
        turn: &mut Option<std::sync::MutexGuard<'a, ()>>,
        project: &Project,
        added_backup: &Member,
    ) {
        if let Err(err) = self.recover_held_for_new_backup_inner(turn, project, added_backup) {
            tracing::warn!(
                backup_id = added_backup.id,
                backup = %added_backup.name,
                error = %err,
                "new-backup held recovery did not complete"
            );
        }
    }

    fn recover_held_for_new_backup_inner<'a>(
        self: &'a Arc<Self>,
        turn: &mut Option<std::sync::MutexGuard<'a, ()>>,
        project: &Project,
        added_backup: &Member,
    ) -> Result<(), BoardError> {
        if self.closing.load(std::sync::atomic::Ordering::SeqCst)
            || self.is_paused(project.id)
            || self.is_archived(project.id)
        {
            return Ok(());
        }
        let ledger = self.board.ledger();
        let Some(backup) = ledger.member(added_backup.id)?.filter(|b| !b.left && !b.stopped) else {
            return Ok(());
        };
        let Some(primary_id) = backup.backup_of else {
            return Ok(());
        };
        let Some(primary) = ledger.member(primary_id)?.filter(|m| m.project_id == project.id && !m.left && !m.stopped)
        else {
            return Ok(());
        };

        if primary.role == MemberRole::Lead && primary.standing() {
            return self.recover_held_lead_for_new_backup(turn, project, &primary, &backup);
        }
        if !primary.role.takes_tasks() {
            return Ok(());
        }
        self.recover_held_worker_for_new_backup(turn, project, &primary, &backup)
    }

    fn recover_held_lead_for_new_backup<'a>(
        self: &'a Arc<Self>,
        turn: &mut Option<std::sync::MutexGuard<'a, ()>>,
        project: &Project,
        primary: &Member,
        backup: &Member,
    ) -> Result<(), BoardError> {
        let ledger = self.board.ledger();
        let key = PaneKey::own(primary.id);
        if self.start_blocked(key).is_some()
            || ledger.switch_of(primary.id)?.is_some()
            || !self.automatic_swap_allowed(primary.id)
        {
            return Ok(());
        }
        let Some(fact) = ledger
            .refusal(primary.id, None)?
            .filter(|f| matches!(f.coverage, RefusalCoverage::Held(HeldWhy::NoBackup | HeldWhy::BackupLeft)))
        else {
            return Ok(());
        };
        if self.board.refusal_reserve(primary)?.as_ref().ok() != Some(backup) {
            return Ok(());
        }
        // Only auto-swap a Lead whose pane is still waiting on this refusal (`refused_through` is
        // set by `mark_standing_refusal` and cleared by any successful retry launch in
        // `lifecycle.rs`), and never terminate a newer active turn, command, or in-flight check.
        let pane = {
            let slots = self.slots();
            let Some(slot) = slots.get(&key) else {
                return Ok(());
            };
            if slot.refused_through.is_none()
                || slot.exchange.is_some()
                || slot.change_at_rest
                || slot.start_as_new
                || slot.launching_dir.is_some()
            {
                return Ok(());
            }
            let Some(live) = slot.live.as_ref() else {
                return Ok(());
            };
            if live.telling.in_turn()
                || live.command_running()
                || live.refusal_check
                || live.error_check
                || live.early_read.is_some()
            {
                return Ok(());
            }
            live.pane_id.clone()
        };
        let gate = self.input_owner.gate(&pane);
        let Ok(held) = gate.try_lock() else {
            return Ok(());
        };
        let mut request = self.exchange_request(backup, Some(fact.heading.clone()));
        request.asked_at_ms = fact.at_ms;
        let mut swap_fact = fact;
        swap_fact.coverage = RefusalCoverage::Blocked;
        swap_fact.to_member_id = Some(backup.id);
        let run = self.take_exchange(
            primary,
            backup.clone(),
            request,
            &pane,
            AutoExchange { fact: Some(swap_fact), cause: None, cooldown: None },
        )?;
        self.announce_ended(primary.id);
        drop(held);
        let (gone, synced_copy, active_specs) = self.off_turn(turn, || self.end_exchange_off_turn(&run));
        warn_err("finish_new_backup_exchange", self.finish_exchange(&run, gone, synced_copy, active_specs.as_deref()));
        self.announce(primary.id);
        self.touched(project);
        Ok(())
    }

    fn recover_held_worker_for_new_backup<'a>(
        self: &'a Arc<Self>,
        turn: &mut Option<std::sync::MutexGuard<'a, ()>>,
        project: &Project,
        primary: &Member,
        backup: &Member,
    ) -> Result<(), BoardError> {
        let ledger = self.board.ledger();
        let mut open_tasks = ledger.open_tasks_of(primary.id)?;
        open_tasks.sort_by_key(|t| t.id);
        let mut candidate: Option<(cf_ledger::Task, Refusal)> = None;
        for task in open_tasks {
            if task.project_id != project.id
                || task.assignee != Some(primary.id)
                || !matches!(
                    task.state,
                    cf_proto::TaskState::Queued | cf_proto::TaskState::Working | cf_proto::TaskState::Waiting
                )
            {
                continue;
            }
            if ledger.pending_handoff_get(task.id)?.is_some() {
                continue;
            }
            if !ledger.project_task_blocked_by_paused_spec(project.id, task.id)?.is_empty() {
                continue;
            }
            let Some(fact) = ledger.refusal(primary.id, Some(task.id))?.filter(|f| {
                matches!(f.coverage, RefusalCoverage::Held(HeldWhy::NoBackup | HeldWhy::BackupLeft))
                    && f.stage_id.is_none()
            }) else {
                continue;
            };
            if self.board.refusal_backup(primary, task.id)?.as_ref().ok() != Some(backup) {
                continue;
            }
            if task.blind == Some(true) && self.member_names_a_conversation(backup) {
                continue;
            }
            candidate = Some((task, fact));
            break;
        }
        let Some((task, fact)) = candidate else {
            return Ok(());
        };
        let key = PaneKey { member: primary.id, task: Some(task.id) };
        if self.slots().get(&key).is_some_and(|s| s.live.is_some() || s.launching_dir.is_some()) {
            return Ok(());
        }
        let Some(stop) = ledger.latest_stop(primary.id, Some(task.id))? else {
            return Ok(());
        };
        let run = stop.run.clone();
        let proven = stop.proven_at_ms.is_some()
            && !ledger.stop_unproven(primary.id, Some(task.id))?
            && self.start_blocked(key).is_none()
            && self.slots().get(&key).is_none_or(|s| !s.ends_unconfirmed);
        let ending = !proven && self.ends_now(key, &run);
        let now = self.board.now();

        if ending {
            let (stage, word) =
                self.stage_board_held_join(task.id, primary.id, backup.id, &fact.heading, &run, project.id, now)?;
            self.announce(primary.id);
            let confirmed = self.off_turn(turn, || word.heard());
            let authorized = self.take_board_held_join(task.id, stage);
            let settled = self.settle_backup_recovery_join(
                project, primary, backup, &task, &fact, key, &run, stage, confirmed, authorized,
            );
            if let Err(err) = settled {
                // Never leave a committed joined stage stranded if settling failed mid-flight.
                tracing::warn!(
                    member_id = primary.id,
                    task_id = task.id,
                    stage,
                    error = %err,
                    "new-backup joined recovery failed; settling remaining stage"
                );
                if ledger.pending_handoff_get(task.id).ok().flatten().is_some_and(|h| h.stage_id == stage && !h.blocked)
                {
                    if confirmed {
                        warn_err("discard_backup_recovery_stage", ledger.pending_handoff_discard(task.id, stage));
                    } else {
                        warn_err(
                            "block_backup_recovery_stage",
                            ledger.pending_handoff_finish(
                                task.id,
                                stage,
                                HandoffOutcome::Blocked,
                                None,
                                self.board.now(),
                            ),
                        );
                    }
                    self.announce(primary.id);
                }
            }
            return Ok(());
        }

        if proven {
            let mut copy = None;
            let moved = ledger.atomic(|| -> Result<Option<Member>, BoardError> {
                let stage = ledger.pending_handoff_stage(
                    HandoffRequest {
                        task_id: task.id,
                        from_member: primary.id,
                        to_member: backup.id,
                        why: &fact.heading,
                        asked_by: Party::Board,
                        run: HandoffRun::Join(&run),
                        reservation: None,
                    },
                    None,
                    None,
                    now,
                )?;
                copy = self.active_copy(key);
                let moved = self.board.move_held_to_new_backup(task.id, stage)?;
                if moved.is_none() && ledger.pending_handoff_get(task.id)?.is_some_and(|h| h.stage_id == stage) {
                    ledger.pending_handoff_discard(task.id, stage)?;
                }
                Ok(moved)
            })?;
            if let Some(moved) = moved {
                if let Some(copy) = copy {
                    self.copy_scheduled(vec![copy], None);
                }
                self.forget_slot(key);
                self.announce(moved.id);
                self.announce(primary.id);
                self.touched(project);
            }
            return Ok(());
        }

        // Stop is unconfirmed (or lost proof across restart) and not currently ending: follow
        // existing `Blocked` rules without ever bypassing stop confirmation.
        ledger.atomic(|| -> Result<(), BoardError> {
            let stage = ledger.pending_handoff_stage(
                HandoffRequest {
                    task_id: task.id,
                    from_member: primary.id,
                    to_member: backup.id,
                    why: &fact.heading,
                    asked_by: Party::Board,
                    run: HandoffRun::Join(&run),
                    reservation: None,
                },
                None,
                None,
                now,
            )?;
            self.block_backup_recovery(primary, backup, task.id, stage, &fact)
        })?;
        self.announce(primary.id);
        self.touched(project);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn settle_backup_recovery_join(
        self: &Arc<Self>,
        project: &Project,
        primary: &Member,
        backup: &Member,
        task: &cf_ledger::Task,
        fact: &Refusal,
        key: PaneKey,
        run: &StopRun,
        stage: i64,
        confirmed: bool,
        authorized: bool,
    ) -> Result<(), BoardError> {
        let ledger = self.board.ledger();
        let current =
            ledger.pending_handoff_get(task.id)?.is_some_and(|h| h.stage_id == stage && !h.blocked && !h.after_turn);
        if !current || self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(());
        }
        let proven_now =
            ledger.latest_stop(primary.id, Some(task.id))?.is_some_and(|s| s.run == *run && s.proven_at_ms.is_some())
                && !ledger.stop_unproven(primary.id, Some(task.id))?;
        if confirmed && proven_now {
            let still_allowed = authorized
                && !self.is_paused(project.id)
                && !self.is_archived(project.id)
                && self.start_blocked(key).is_none()
                && self
                    .slots()
                    .get(&key)
                    .is_none_or(|s| s.live.is_none() && s.launching_dir.is_none() && !s.ends_unconfirmed);
            let backup_ok = ledger
                .member(backup.id)?
                .is_some_and(|b| !(task.blind == Some(true) && self.member_names_a_conversation(&b)));
            if still_allowed && backup_ok {
                let mut copy = None;
                let moved = match ledger.atomic(|| -> Result<Option<Member>, BoardError> {
                    copy = self.active_copy(key);
                    self.board.move_held_to_new_backup(task.id, stage)
                }) {
                    Ok(moved) => moved,
                    Err(err) => {
                        tracing::warn!(
                            member_id = primary.id,
                            task_id = task.id,
                            stage,
                            error = %err,
                            "new-backup joined transfer rolled back; settling stage"
                        );
                        None
                    }
                };
                if let Some(moved) = moved {
                    if let Some(copy) = copy {
                        self.copy_scheduled(vec![copy], None);
                    }
                    self.forget_slot(key);
                    self.announce(moved.id);
                    self.announce(primary.id);
                    self.touched(project);
                    return Ok(());
                }
            }
            if ledger.pending_handoff_get(task.id)?.is_some_and(|h| h.stage_id == stage && !h.blocked) {
                ledger.pending_handoff_discard(task.id, stage)?;
                self.announce(primary.id);
            }
            return Ok(());
        }
        self.block_backup_recovery(primary, backup, task.id, stage, fact)?;
        self.announce(primary.id);
        self.touched(project);
        Ok(())
    }

    fn block_backup_recovery(
        &self,
        primary: &Member,
        backup: &Member,
        task_id: i64,
        stage: i64,
        fact: &Refusal,
    ) -> Result<(), BoardError> {
        let ledger = self.board.ledger();
        let now = self.board.now();
        let should_notify = ledger.atomic(|| -> Result<bool, BoardError> {
            let still_current = ledger
                .pending_handoff_get(task_id)?
                .is_some_and(|h| h.stage_id == stage && !h.blocked && !h.after_turn)
                && self.board.work_under_way(primary.id, Some(task_id))?;
            if !still_current {
                if ledger.pending_handoff_get(task_id)?.is_some_and(|h| h.stage_id == stage) {
                    ledger.pending_handoff_discard(task_id, stage)?;
                }
                return Ok(false);
            }
            ledger.pending_handoff_finish(task_id, stage, HandoffOutcome::Blocked, None, now)?;
            Ok(ledger.task(task_id)?.is_some_and(|t| !t.told))
        })?;
        if should_notify {
            let detail = match fact.provider_reset_ms.filter(|&at| at > now) {
                Some(at) => {
                    let minutes = at.saturating_sub(now).div_ceil(60_000);
                    format!("{}; resets in about {} h {} min", fact.heading, minutes / 60, minutes % 60)
                }
                None => fact.heading.clone(),
            };
            let cause = Cause::ProviderRefusal {
                kind: RefusalCause::from_ledger(fact.kind),
                detail: &detail,
                said: None,
                backup_why: None,
            };
            let notified = ledger.atomic(|| -> Result<(), BoardError> {
                if ledger.task(task_id)?.is_some_and(|t| !t.told) {
                    self.board.failover_blocked_notice(primary.id, task_id, &backup.name, &cause)?;
                    ledger.task_set_told(task_id, true)?;
                }
                Ok(())
            });
            warn_err("backup_recovery_blocked_notice", notified);
        }
        Ok(())
    }
}
