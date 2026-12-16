//! A Lead keeps its seat. Only a proven end of its outgoing execution
//! permits the board to exchange the two rows' runs.
use super::*;
use cf_ledger::{HeldWhy, Refusal, RefusalCoverage as Coverage, StopRun, Switch};

/// Optional context for an automatic Lead exchange (refusal or error-streak failover).
#[derive(Default)]
pub(super) struct AutoExchange {
    pub fact: Option<Refusal>,
    pub cause: Option<OwnedCause>,
    pub cooldown: Option<EpochMs>,
}

#[derive(Clone)]
pub(super) struct Exchange {
    pub member: Member,
    backup: Member,
    request: Switch,
    run: StopRun,
    conversation: Option<(String, String)>,
    /// Outgoing conversation registered before detach for synchronous off-turn `copy_said`.
    sync_copy: Option<Arc<said::Pending>>,
    fact: Option<Refusal>,
    /// Typed cause of an automatic Lead exchange, carried for full `Party::Person` diagnostics
    /// if the stop is blocked or the backup becomes unavailable (`m-4431`).
    cause: Option<OwnedCause>,
    /// Whether `Party::Person` was already sent the blocked-stop diagnostic note for this exchange.
    told_person_blocked: bool,
    /// The original waiter has first claim on the result, even if a
    /// simultaneous positive observation releases the guard first.
    pub waiting: bool,
    pub cooldown: Option<EpochMs>,
    pub cut: Option<(Option<EpochMs>, Option<i64>)>,
}

impl Exchange {
    fn owns_fact(&self, fact: &Refusal) -> bool {
        // A blocked stop can already have notified the person.
        self.fact.as_ref().is_some_and(|original| *fact == Refusal { told: fact.told, ..original.clone() })
    }
}

fn protects_runs(f: &Refusal) -> bool {
    matches!(f.coverage, Coverage::Swapped | Coverage::Held(HeldWhy::AlreadySwapped))
}

impl BoardRuntime {
    pub(super) fn exchange_request(&self, backup: &Member, why: Option<String>) -> Switch {
        Switch {
            harness: backup.harness.clone(),
            model: backup.model.clone(),
            effort: backup.effort.clone(),
            model_name: backup.model_name.clone(),
            asked_at_ms: self.board.now(),
            swap: true,
            why,
            skip_history: false,
        }
    }

    pub(super) fn automatic_swap_allowed(&self, id: i64) -> bool {
        matches!(self.board.ledger().refusal(id, None), Ok(f) if !f.as_ref().is_some_and(protects_runs))
    }

    pub(super) fn mark_standing_refusal(&self, id: i64) -> Result<(), BoardError> {
        let newest = self.board.ledger().newest_unread(id)?.unwrap_or(0);
        self.slots().entry(PaneKey::own(id)).or_default().refused_through = Some(newest);
        Ok(())
    }

    /// A turn of standing seat `id` completed, neither refused nor failed. Its open attention
    /// note, where its terminal is still on the harness and model the note was about, says it
    /// later completed a turn, once and in place: nobody is told anything new, and a note read
    /// stays read.
    pub(super) fn standing_success(&self, id: i64) -> Result<(), BoardError> {
        let ledger = self.board.ledger();
        if let Some(f) = ledger.refusal(id, None)? {
            let tried = self.slots().get(&PaneKey::own(id)).is_some_and(|s| s.tried_swapped);
            if matches!(f.coverage, Coverage::Held(_)) && (!protects_runs(&f) || tried) {
                ledger.refusal_end(id, None)?;
            }
        }
        let answered = self.slots().get_mut(&PaneKey::own(id)).and_then(|slot| {
            slot.refused_through = None;
            slot.tried_swapped = false;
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

    pub(super) fn seat_started_by_person(&self, id: i64) -> Result<(), BoardError> {
        let ledger = self.board.ledger();
        if let Some(f) = ledger.refusal(id, None)? {
            if f.coverage == Coverage::Held(HeldWhy::AlreadySwapped) {
                self.slots().entry(PaneKey::own(id)).or_default().tried_swapped = true;
            } else if matches!(f.coverage, Coverage::Held(_)) {
                ledger.refusal_end(id, None)?;
            }
        }
        Ok(())
    }

    /// Called under the input gate and turn, including for a deferred
    /// request. Publish everything before releasing the live slot.
    pub(super) fn take_exchange(
        &self,
        member: &Member,
        backup: Member,
        request: Switch,
        pane: &str,
        auto: AutoExchange,
    ) -> Result<StopRun, BoardError> {
        let AutoExchange { fact, cause, cooldown } = auto;
        let key = PaneKey::own(member.id);
        let ledger = self.board.ledger();
        let conversation = ledger.conversation_of(member.id, None)?;
        let began = ledger.conversation_began(member.id, None)?;
        let sync_copy = (!request.skip_history)
            .then(|| {
                conversation.as_ref().map(|(harness, name)| {
                    self.pending_copies.register(
                        said::Conversation::new(member, harness.clone(), name.clone(), None),
                        began,
                        true,
                    )
                })
            })
            .flatten();
        // Tasks and their unread notices belong to the seat. A new assignment
        // changes neither the outgoing execution nor the requested backup.
        let cut = self.slots().get(&key).and_then(|s| s.live.as_ref()).and_then(|l| {
            (l.telling.in_turn() || l.early_read.is_some()).then(|| {
                (
                    l.early_read.map(|early| early.began).or(l.turn_began_ms),
                    l.read_this_turn.as_ref().and_then(Brought::kept),
                )
            })
        });
        let (run, ()) = self.detach_protected(key, pane, |run| {
            ledger.protect_stop(run)?;
            ledger.switch_set(member.id, &request)?;
            if let Some(fact) = &fact {
                ledger.refusal_end(member.id, None)?;
                ledger.refusal_record(fact)?;
            }
            Ok(())
        })?;
        let mut slots = self.slots();
        let slot = slots.entry(key).or_default();
        slot.exchange = Some(Exchange {
            member: member.clone(),
            backup,
            request,
            run: run.clone(),
            conversation,
            sync_copy,
            fact,
            cause,
            told_person_blocked: false,
            waiting: true,
            cooldown,
            cut,
        });
        slot.change_at_rest = false;
        Ok(run)
    }

    /// Off-turn teardown + fresh transcript copy + specs lookup for a detached Lead backup
    /// exchange (`SW-01`/`SW-03`).
    pub(super) fn end_exchange_off_turn(&self, run: &StopRun) -> (bool, bool, Option<String>) {
        let gone = self.end_protected_run(run);
        if !gone {
            return (false, false, None);
        }
        let key = PaneKey::own(run.member_id);
        let (sync_copy, project_id) = {
            let slots = self.slots();
            slots
                .get(&key)
                .and_then(|s| s.exchange.as_ref())
                .filter(|x| x.run == *run)
                .map_or((None, None), |x| (x.sync_copy.clone(), Some(x.member.project_id)))
        };
        let mut synced = false;
        if let Some(copy) = sync_copy {
            self.copy_said(&[copy]);
            synced = true;
        }
        let active_specs = project_id.and_then(|pid| self.active_specs_for_handover(pid));
        (true, synced, active_specs)
    }

    /// With the turn back after [`Self::end_exchange_off_turn`]. A proof delivered late
    /// may release the guard, never commit somebody else's request.
    pub(super) fn finish_exchange(
        self: &Arc<Self>,
        run: &StopRun,
        gone: bool,
        synced_copy: bool,
        active_specs: Option<&str>,
    ) -> Result<Option<cf_proto::SwitchStart>, BoardError> {
        let key = PaneKey::own(run.member_id);
        self.stop_guard_end(key, &run.pane_id, run.run_gen, gone);
        let current = {
            let mut slots = self.slots();
            let x = slots
                .get_mut(&key)
                .and_then(|s| s.exchange.as_mut())
                .filter(|x| x.run == *run && x.waiting)
                .ok_or_else(|| refused("the Lead exchange was superseded"))?;
            x.waiting = false;
            x.clone()
        };
        if !gone || self.start_blocked(key).is_some() {
            let why = lifecycle::STOP_NOT_CONFIRMED;
            self.slots().entry(key).or_default().start_error = Some(why.into());
            let alive_request =
                !self.op_spent(key) && self.board.ledger().switch_of(key.member)?.as_ref() == Some(&current.request);
            if alive_request {
                let cause = current.cause.as_ref().map(OwnedCause::as_cause);
                let sent = if current.fact.is_some()
                    && self.board.ledger().refusal(key.member, None)?.is_some_and(|f| current.owns_fact(&f))
                {
                    self.board.tell_blocked_exchange(key.member, cause.as_ref())?
                } else if let Some(cause) = cause.filter(|_| !current.told_person_blocked) {
                    self.board.tell_blocked_exchange_for_failure(key.member, &cause)?
                } else {
                    false
                };
                if sent {
                    if let Some(x) = self.slots().get_mut(&key).and_then(|s| s.exchange.as_mut()) {
                        if x.run == *run {
                            x.told_person_blocked = true;
                        }
                    }
                }
            }
            self.announce(key.member);
            return Err(refused(why));
        }
        if self.board.ledger().switch_of(key.member)?.as_ref() != Some(&current.request) {
            self.cancel_proven_exchange(&current)?;
            return Err(refused("the Lead exchange was superseded"));
        }
        self.switch_member_prepared(
            key.member,
            None,
            &lifecycle::ConvCheck::Unchecked,
            lifecycle::SwitchPrep { already_ended: true, synced_copy, active_specs },
        )
    }

    pub(super) fn wait_exchange(self: &Arc<Self>, run: &StopRun) -> FailoverOutcome {
        let (gone, synced_copy, active_specs) = self.end_exchange_off_turn(run);
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match self.finish_exchange(run, gone, synced_copy, active_specs.as_deref()) {
            Ok(_) => FailoverOutcome::Moved,
            Err(why) => {
                tracing::warn!(error = %why, "Lead exchange not committed");
                FailoverOutcome::Blocked
            }
        }
    }

    /// Close may publish proof before the original waiter returns, or after
    /// an earlier unconfirmed end. Neither may leave a runnable quota switch.
    pub(super) fn finish_closing_exchanges(&self) {
        let pending: Vec<_> =
            self.slots().values().filter_map(|s| s.exchange.as_ref().filter(|x| x.fact.is_some()).cloned()).collect();
        for x in pending {
            warn_err("close_exchange", self.cancel_proven_exchange(&x));
        }
    }

    /// Under the turn, retire only this proven run. A superseding request
    /// owns its own actor and must not be completed by this waiter.
    pub(super) fn cancel_proven_exchange(&self, x: &Exchange) -> Result<(), BoardError> {
        let ledger = self.board.ledger();
        let id = x.member.id;
        let key = PaneKey::own(id);
        if self.start_blocked(key).is_some()
            || self.slots().get(&key).is_none_or(|s| {
                s.live.is_some()
                    || s.exchange.as_ref().is_none_or(|current| current.run != x.run || current.request != x.request)
            })
            || !ledger.latest_stop(id, None)?.is_some_and(|p| p.run == x.run && p.proven_at_ms.is_some())
        {
            return Ok(());
        }
        let request = ledger.switch_of(id)?;
        // A request cleared, not replaced (a change of just what the seat runs with clears it
        // and keeps the fact), still leaves this incident's own fact to retire: as not
        // committed, its target kept. Another request is its own actor's.
        let cleared = request.is_none() && ledger.refusal(id, None)?.is_some_and(|f| x.owns_fact(&f));
        if request.as_ref() != Some(&x.request) && !cleared {
            if let Some(slot) = self.slots().get_mut(&key) {
                slot.exchange = None;
            }
            return Ok(());
        }
        let held = ledger.atomic(|| -> Result<Option<HeldWhy>, BoardError> {
            ledger.switch_clear(id)?;
            let interrupted = cleared
                || self.op_spent(key)
                || self.closing.load(std::sync::atomic::Ordering::SeqCst)
                || self.is_paused(x.member.project_id)
                || ledger.member(id)?.as_ref() != Some(&x.member)
                || ledger.conversation_of(id, None)? != x.conversation;
            let Some(mut f) = ledger.refusal(id, None)?.filter(|f| x.owns_fact(f)) else {
                // Non-refusal automatic Lead exchange (harness error / unavailable model / sign-in):
                // if the backup became unavailable during stop, alert Chief and send ONE diagnostic
                // note to Person (deduplicated if blocked-stop already notified Person).
                if let Some(cause) = &x.cause {
                    let lost = !interrupted
                        && (ledger.backup_of(id)?.is_none_or(|b| b.id != x.backup.id)
                            || self.board.backup_to_use(&x.member)?.as_ref() != Some(&x.backup));
                    if lost {
                        self.board.tell_coordinator_attention_with_person(
                            id,
                            cause.as_cause(),
                            !x.told_person_blocked,
                        )?;
                    }
                }
                return Ok(None);
            };
            let lost = if interrupted {
                None
            } else if ledger.backup_of(id)?.is_none_or(|b| b.id != x.backup.id) {
                Some(HeldWhy::BackupLeft)
            } else {
                self.board.refusal_reserve(&x.member)?.err()
            };
            let why = lost.unwrap_or(HeldWhy::MoveNotCommitted);
            let person_already_told = f.told || x.told_person_blocked;
            f.coverage = Coverage::Held(why);
            // The blocked-stop notice was for the person. The transition to
            // an unusable backup owes the Chief a separate, single notice,
            // while deduplicating the technical diagnostic note to Person.
            let tell = lost.is_some();
            f.told |= tell;
            ledger.refusal_end(id, None)?;
            ledger.refusal_record(&f)?;
            if tell {
                let cause = x.cause.as_ref().map(OwnedCause::as_cause);
                self.tell_seat_hold(&f, why, cause.as_ref(), !person_already_told)?;
            }
            Ok(Some(why))
        })?;
        if held.is_some() {
            self.mark_standing_refusal(id)?;
        }
        if let Some(slot) = self.slots().get_mut(&key) {
            // A cleared request had no caller of its own here to forget.
            if !cleared {
                slot.swap_by = None;
            }
            slot.exchange = None;
            slot.start_error = Some(
                match held {
                    Some(HeldWhy::MoveNotCommitted) | None => "its backup exchange was interrupted",
                    _ => "its backup is unavailable",
                }
                .into(),
            );
        }
        self.announce(id);
        Ok(())
    }

    /// Whether what took `key`'s run was spent since ([`TerminalSlot::op_spent`]).
    pub(super) fn op_spent(&self, key: PaneKey) -> bool {
        self.slots().get(&key).is_some_and(|slot| slot.op_spent)
    }

    pub(super) fn validate_exchange(
        &self,
        member: &Member,
        request: &Switch,
        pending: Option<&Exchange>,
    ) -> Result<Member, BoardError> {
        let ledger = self.board.ledger();
        let key = PaneKey::own(member.id);
        let stale = || refused("the Lead exchange is no longer eligible");
        if self.start_blocked(key).is_some()
            || self.closing.load(std::sync::atomic::Ordering::SeqCst)
            || member.role != MemberRole::Lead
            || !member.standing()
            || member.left
            || self.slots().get(&key).is_some_and(|s| s.live.is_some())
        {
            return Err(stale());
        }
        let backup = ledger.backup_of(member.id)?.filter(|b| !b.left && !b.stopped).ok_or_else(stale)?;
        if let Some(x) = pending {
            if x.member != *member
                || x.backup != backup
                || x.request != *request
                || self.op_spent(key)
                || self.is_paused(member.project_id)
                || member.stopped
                || ledger.conversation_of(member.id, None)? != x.conversation
                || !ledger.latest_stop(member.id, None)?.is_some_and(|p| p.run == x.run && p.proven_at_ms.is_some())
            {
                return Err(stale());
            }
        }
        if request.why.is_some() {
            if self.is_paused(member.project_id) || member.stopped || !self.automatic_swap_allowed(member.id) {
                return Err(stale());
            }
            if let Some(f) = ledger.refusal(member.id, None)?.filter(|f| f.coverage == Coverage::Blocked) {
                if f.to_member_id != Some(backup.id)
                    || request.asked_at_ms != f.at_ms
                    || pending.is_some_and(|x| !x.owns_fact(&f))
                    || request.why.as_ref() != Some(&f.heading)
                    || self.board.refusal_reserve(member)?.as_ref().ok() != Some(&backup)
                    || ledger.latest_stop(member.id, None)?.is_none_or(|p| p.proven_at_ms.is_none())
                {
                    return Err(stale());
                }
            } else if pending.is_some_and(|x| x.fact.is_some())
                || self.board.backup_to_use(member)?.as_ref() != Some(&backup)
            {
                return Err(stale());
            }
        }
        Ok(backup)
    }
}
