//! Current-run refusal evidence, protected teardown and coordinator notices.

use super::*;
use cf_harness::record::{Refusal as Observation, Refused as Kind};
use cf_ledger::{BlockEvidence, RefusalKind};

impl BoardRuntime {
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

    /// A later completed turn answers the attention note only on the same route.
    pub(super) fn standing_success(&self, id: i64) -> Result<(), BoardError> {
        let answered = self.slots().get_mut(&PaneKey::own(id)).and_then(|slot| {
            let open = slot.open_attention.take()?;
            let same_runs = slot.live.as_ref().is_some_and(|live| OpenAttention::runs_of(live) == open.runs);
            same_runs.then_some(open.message_id)
        });
        if let Some(message_id) = answered {
            if self.board.note_coordinator_later_turn(id, message_id)? {
                self.announce(id);
            }
        }
        Ok(())
    }

    /// The transcript reader runs off the turn. Recheck the exact observation under
    /// the input gate and turn, then commit the incident, notice and stop together.
    /// Only rate and model errors on ordinary runs need further turn bookkeeping.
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
        let (runs, attempt, stamp) = {
            let slots = self.slots();
            let Some(slot) = slots.get(&key) else { return true };
            let Some(live) = slot.live.as_ref().filter(|l| l.pane_id == pane_id) else { return true };
            if !current(live) || slot.dismissed.as_ref().is_some_and(|d| d.matches(live)) {
                return true;
            }
            (OpenAttention::runs_of(live), slot.retry_attempt, Dismissed::of(live))
        };
        let Some(member) = ledger.member(key.member).ok().flatten() else { return true };
        if self.is_closing()
            || member.left
            || member.stopped
            || self.is_paused(member.project_id)
            || !matches!(ledger.project(member.project_id), Ok(Some(p)) if !p.archived)
            || self.start_blocked(key).is_some()
            || key.task.is_some_and(|task| !matches!(ledger.pending_handoff_get(task), Ok(None)))
            || (key.task.is_some() && !self.board.work_under_way(key.member, key.task).unwrap_or(false))
        {
            return true;
        }
        let now = self.wall_now();
        let refusal = self.refused(key.member, observed, now);
        let kind = match observed.refused {
            Kind::Rate | Kind::ModelUnavailable => {
                if let Some(cooldown) = refusal.cooldown() {
                    self.rest_member(key.member, cooldown);
                }
                if attempt.is_some() {
                    drop(turn);
                    drop(held);
                    self.fail_retry(key, pane_id, |live| stamp.matches(live));
                    return true;
                }
                if observed.refused == Kind::Rate {
                    // Only a later message may rearm a transient rate error. Any
                    // work already waiting when the provider refused stays unread.
                    let newest = self.board.newest_unread(key.member, key.task).unwrap_or(Some(i64::MAX));
                    if let Some(slot) = self.slots().get_mut(&key) {
                        slot.newest_seen = newest;
                        slot.rate_limited = true;
                        slot.dismissed = Some(stamp);
                    }
                    if key.task.is_some() {
                        warn_err(
                            "tell_of_rate",
                            self.board.tell_of(key.member, key.task, &Trouble::Refused(refusal.as_cause())),
                        );
                    }
                }
                return false;
            }
            Kind::Usage => RefusalKind::Usage,
            Kind::Credits => RefusalKind::Credit,
        };
        let heading = Refused::heading(observed.refused, refusal.scope);
        let detail = refusal.diagnostic_detail(&heading);
        let evidence = BlockEvidence {
            kind,
            heading: &heading,
            at_ms: observed.at_ms.unwrap_or(now.as_u64()),
            provider_reset_ms: observed.resets_at_ms,
        };
        let cause =
            Cause::ProviderRefusal { kind: refusal.refusal_cause(), detail: &detail, said: Some(&refusal.raw_said) };
        let taken = self.detach_protected(key, pane_id, |run| {
            ledger.protect_stop(run)?;
            let automatic = if let Some(attempt) = &attempt {
                ledger.member_retry_failed(attempt, Some(&evidence))?;
                ledger.project(member.project_id)?.is_some_and(|p| p.auto_quota_recovery)
            } else {
                let task = if member.role == MemberRole::Lead && member.standing() {
                    ledger.open_task_of(member.id)?.map(|t| t.id)
                } else {
                    key.task
                };
                ledger.member_refused(&member, task, &evidence, now.as_u64())?
            };
            if automatic {
                return Ok(None);
            }
            if member.standing() {
                self.board.alert_coordinator(member.id, Attention::Blocked(cause))
            } else {
                self.board.tell_of(member.id, key.task, &Trouble::Refused(cause))?;
                Ok(None)
            }
        });
        let (run, message) = match taken {
            Ok(taken) => taken,
            Err(error) => {
                // A stale grant cannot authorize a block or a second generic exit
                // notice. Keep a database failure eligible for a later observation.
                if matches!(error, BoardError::Ledger(cf_ledger::LedgerError::StaleHandoff)) {
                    if let Some(slot) = self.slots().get_mut(&key) {
                        slot.dismissed = Some(stamp);
                    }
                }
                tracing::warn!(%error, "could not protect refused attempt");
                return true;
            }
        };
        self.quota_refused(key, &member, refusal.scope, observed);
        if let Some(slot) = self.slots().get_mut(&key) {
            slot.retry_attempt = None;
            if let Some(message_id) = message {
                slot.open_attention = Some(OpenAttention { message_id, runs });
            }
        }
        self.announce(key.member);
        drop(turn);
        drop(held);
        self.finish_block_stop(key, &run);
        true
    }

    /// A definitive failed retry consumes only the claim attached to this run.
    /// The member stays blocked even if the failure was unrelated to quota.
    pub(super) fn fail_retry(&self, key: PaneKey, pane_id: &str, current: impl FnOnce(&LivePane) -> bool) -> bool {
        if self.slots().get(&key).is_none_or(|s| s.retry_attempt.is_none()) {
            return false;
        }
        let gate = self.input_owner.gate(pane_id);
        let held = gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (attempt, needs_pin) = {
            let slots = self.slots();
            let Some(slot) = slots.get(&key) else { return true };
            let Some(live) = slot.live.as_ref().filter(|l| l.pane_id == pane_id) else { return true };
            if !current(live) {
                return true;
            }
            let Some(attempt) = slot.retry_attempt else { return false };
            (attempt, slot.reported_run.is_none())
        };
        // Failure may be the first report, after EOF. A dead pane may never
        // supply refusal or success evidence, but can still be stopped here.
        if needs_pin {
            let pin = self.run_for_stop(key, pane_id);
            if let Some(slot) = self.slots().get_mut(&key) {
                slot.reported_run = pin;
            }
        }
        let ledger = self.board.ledger();
        let taken = self.detach_protected(key, pane_id, |run| {
            ledger.protect_stop(run)?;
            // A cancellation can already have retired the claim. Its run still
            // needs to stop, but it can no longer resolve any member incident.
            match ledger.member_retry_failed(&attempt, None) {
                Ok(_) | Err(cf_ledger::LedgerError::StaleBlock) => Ok(()),
                Err(error) => Err(error.into()),
            }
        });
        match taken {
            Ok((run, ())) => {
                if let Some(slot) = self.slots().get_mut(&key) {
                    slot.retry_attempt = None;
                }
                drop(turn);
                drop(held);
                self.finish_block_stop(key, &run);
            }
            Err(error) => {
                if needs_pin {
                    if let Some(slot) = self.slots().get_mut(&key) {
                        slot.reported_run = None;
                    }
                }
                tracing::warn!(%error, "could not protect failed retry");
            }
        }
        true
    }

    fn finish_block_stop(&self, key: PaneKey, run: &cf_ledger::StopRun) {
        let gone = self.end_protected_run(run);
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.stop_guard_end(key, &run.pane_id, run.run_gen, gone);
        let ledger = self.board.ledger();
        if let Ok(Some(block)) = ledger.member_block(key.member) {
            if !self.is_closing()
                && !self.is_paused(block.project_id)
                && matches!(ledger.project(block.project_id), Ok(Some(p)) if p.auto_quota_recovery && !p.archived)
            {
                warn_err("route_after_refusal", self.board.give_project_in_line(block.project_id));
                warn_err("quota_attention", self.board.quota_attention(key.member));
            }
        }
        self.announce(key.member);
        self.wake.notify_one();
    }
}
