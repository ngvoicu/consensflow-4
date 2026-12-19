//! A task held for a usage or credit limit, started again on the member it is held on (`QM-06`,
//! `QM-A11`, `QM-A28`, `QM-A33`). Its hold ended its terminal (`QM-04`), so no pane is left in an
//! error for a quota recovery to find. Once that stop is proven, one fresh committed action starts
//! it again, once: the person's Try again or Start, or a new message to that task from its
//! coordinator or the person. It is the ordinary start, a fresh launch with a run grant of its
//! own; the held run and its grant stay ended.
//!
//! The evidence is the store's: the member's own fact on the task (`held`, or for a Start a
//! `blocked` move with the stage it gives up) and the proven protection of its hold's run. It is
//! read under the board's turn before the launch, and the start lets the task through only while
//! it is still exactly that ([`BoardRuntime::start_pane_as`]). The hold ends with the launch's
//! success alone, in one transaction that reads the same evidence again. A launch that fails
//! leaves the hold, its proof, its stage and what waits unread as they were, and says why. A
//! launch that ran, but whose hold could not be ended with it, has its run taken back under that
//! run's own stop protection, as any protected stop: its grant revoked at once, its end awaited
//! off the turn, and nothing started in that terminal again until that end is proven
//! ([`BoardRuntime::held_taken_ended`]). Its hold, stage and unread are kept, and it says why.
//!
//! A message is a note, or an answer to the member's own question, written to the task. Never a
//! trigger: a timer, a pass, an old unread message, a receipt replay, a project resumed or a host
//! reopened. A message wakes no interrupted transfer (`MoveNotCommitted`), no blocked move, and no
//! paused or stopped work: it waits unread.

use super::lifecycle::ConvCheck;
use super::*;
use cf_ledger::{HeldWhy, LedgerError, Message, Refusal, RefusalCoverage, StopProtection, StopRun};
use cf_proto::{MessageKind, TaskState};

/// Said when the hold is no longer the one its relaunch was asked on.
const HOLD_CHANGED: &str = "its hold changed while it was being started again: not started";

/// What asks for a held task to start again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Relaunch {
    /// The person's Try again or Start of the member it is held on.
    Start,
    /// A new message to the task, committed after its hold's stop was proven.
    Message,
}

/// What a held task is started again on, as the store records it: the member's own fact on the
/// task, the proven protection of its hold's run, and for a Start of a blocked move, the stage it
/// gives up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HeldRestart {
    by: Relaunch,
    fact: Refusal,
    proof: StopProtection,
    stage: Option<i64>,
}

/// A held task a fresh message woke: started once that message is committed.
pub(super) struct HeldWake {
    key: PaneKey,
    hold: HeldRestart,
}

/// A run a held task's start took back, its hold not ended with it ([`BoardRuntime::take_back`]):
/// its terminal, pane and generation, and the stop protection it was taken under, if the store
/// could record one. Ended off the board's turn, that run alone.
pub(super) struct HeldTaken {
    key: PaneKey,
    pane_id: String,
    run_gen: i64,
    run: Option<StopRun>,
}

impl BoardRuntime {
    /// Only current usage or credit holds in this project. A member can
    /// have several unrelated terminals, including healthy siblings. Never
    /// use a blanket MemberStart here: it can undo Stop and start lined work.
    pub(super) fn project_quota_retries(&self, project: &Project) -> Result<Vec<(Member, PaneKey)>, BoardError> {
        if project.archived || self.is_paused(project.id) || self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(refused("Resume the project before retrying quota holds."));
        }
        let ledger = self.board.ledger();
        let mut retries = Vec::new();
        for member in ledger.members(project.id)? {
            if member.left
                || member.stopped
                || ledger.switch_of(member.id)?.is_some()
                || self.board.active_cooldown(member.id)?.is_some()
            {
                continue;
            }
            for fact in ledger.member_refusals(member.id)? {
                let RefusalCoverage::Held(why) = fact.coverage else { continue };
                let key = PaneKey { member: member.id, task: fact.task_id };
                if why == HeldWhy::MoveNotCommitted
                    || self.start_blocked(key).is_some()
                    || ledger.stop_unproven(key.member, key.task)?
                    || self.slots().get(&key).is_some_and(|s| {
                        s.ends_unconfirmed
                            || s.link_incident.is_some()
                            || s.link_restart.is_some()
                            || s.exchange.is_some()
                            || s.person_switch.is_some()
                            || s.launching_dir.is_some()
                            || s.moving
                            || s.move_to_backup_at_rest.is_some()
                            || s.change_at_rest
                            || s.start_as_new
                            || s.rate_limited
                    })
                {
                    continue;
                }
                if let Some(task) = key.task {
                    if !ledger.project_task_blocked_by_paused_spec(project.id, task)?.is_empty()
                        || self.held_restart(key, Relaunch::Start).is_none()
                    {
                        continue;
                    }
                } else if !member.standing()
                    || !self.seat_work_current(&member)?
                    || self.slots().get(&key).is_none_or(|s| {
                        s.refused_through.is_none()
                            || s.live.as_ref().is_some_and(|live| {
                                live.telling.in_turn()
                                    || live.command_running()
                                    || live.refusal_check
                                    || live.error_check
                                    || live.early_read.is_some()
                            })
                    })
                {
                    continue;
                }
                retries.push((member.clone(), key));
            }
        }
        Ok(retries)
    }

    /// A Lead can lose its feature while a stop is being confirmed. Inbox
    /// work may also exist independently of any assigned feature.
    pub(super) fn seat_work_current(&self, member: &Member) -> Result<bool, BoardError> {
        if member.role != MemberRole::Lead {
            return Ok(true);
        }
        let ledger = self.board.ledger();
        let Some(task) = ledger.open_task_of(member.id)? else {
            return Ok(self.board.next_unread(member.id, None)?.is_some());
        };
        Ok(matches!(task.state, TaskState::Queued | TaskState::Working | TaskState::Waiting)
            && ledger.project_task_blocked_by_paused_spec(member.project_id, task.id)?.is_empty())
    }

    /// The same protected stop, relaunch and inbox paths used by Try again.
    /// No process starts until the project request and its receipt commit.
    pub(super) fn retry_quota(
        self: &Arc<Self>,
        member: &Member,
        key: PaneKey,
        check: ConvCheck,
    ) -> Result<(), BoardError> {
        if key.task.is_none() && self.schedule_seat_retry(member, key)? {
            return Ok(());
        }
        if let Some(why) = self.start_by_the_person(member, key, check, lifecycle::StartRequest::MemberStart)? {
            return Err(refused(why));
        }
        Ok(())
    }

    /// The store's evidence that `key`'s task may start again on its member for `by`: the task
    /// given out to that member, its own fact on it, and its run's end proven with no run of that
    /// terminal's unproven. Never an absent, an unconfirmed or a mismatched proof, and never a
    /// transfer still under way: a stage is given up only by a Start, and only a blocked one bound
    /// to that proven run.
    fn held_evidence(&self, key: PaneKey, by: Relaunch) -> Result<Option<HeldRestart>, LedgerError> {
        let Some(task_id) = key.task else { return Ok(None) };
        let ledger = self.board.ledger();
        let given = ledger.task(task_id)?.is_some_and(|task| {
            task.assignee == Some(key.member)
                && matches!(task.state, TaskState::Queued | TaskState::Working | TaskState::Waiting)
        });
        let Some(fact) = ledger.refusal(key.member, Some(task_id))?.filter(|_| given) else { return Ok(None) };
        let Some(proof) = ledger.latest_stop(key.member, Some(task_id))?.filter(|p| p.proven_at_ms.is_some()) else {
            return Ok(None);
        };
        if ledger.stop_unproven(key.member, Some(task_id))? {
            return Ok(None);
        }
        let stage = match (fact.coverage, ledger.pending_handoff_get(task_id)?) {
            (RefusalCoverage::Held(why), None) if fact.stage_id.is_none() => {
                if by == Relaunch::Message && why == HeldWhy::MoveNotCommitted {
                    return Ok(None);
                }
                None
            }
            (RefusalCoverage::Blocked, Some(h))
                if by == Relaunch::Start
                    && h.blocked
                    && !h.after_turn
                    && h.from_member == key.member
                    && fact.stage_id == Some(h.stage_id)
                    && h.protection_id == Some(proof.id) =>
            {
                Some(h.stage_id)
            }
            _ => return Ok(None),
        };
        Ok(Some(HeldRestart { by, fact, proof, stage }))
    }

    /// Whether `key`'s held task starts again now for `by`, and on what: its member neither gone,
    /// stopped nor paused, no end of that terminal's awaited, no pane running there, start tries
    /// not spent for a message relaunch, and the store's evidence ([`Self::held_evidence`]).
    /// Anything that cannot be read says no.
    pub(super) fn held_restart(&self, key: PaneKey, by: Relaunch) -> Option<HeldRestart> {
        let member = self.board.ledger().member(key.member).ok()??;
        let slot_blocked = self.slots().get(&key).is_some_and(|slot| {
            slot.live.is_some()
                || slot.ends_unconfirmed
                || slot.link_restart.is_some()
                || (by == Relaunch::Message && slot.failed_starts >= START_TRIES)
        });
        if self.closing.load(std::sync::atomic::Ordering::SeqCst)
            || member.left
            || member.stopped
            || self.is_paused(member.project_id)
            || self.is_archived(member.project_id)
            || self.start_blocked(key).is_some()
            || slot_blocked
        {
            return None;
        }
        self.held_evidence(key, by).ok().flatten()
    }

    /// In the transaction that commits `message`: the held task it wakes (if any) AND the honest
    /// retry outcome (`Option<cf_proto::HeldRetry>`) for `BoardReply::Message` (`m-4492`).
    ///
    /// Returns `(None, None)` for every message that does not target a task with an active hold,
    /// moving, or blocked refusal on its holder. When the message DOES target such a task from
    /// an authorized sender (the user or the task's owner), returns either:
    /// - `(Some(HeldWake), Some(HeldRetry::Taken))` when a fresh launch is scheduled, or
    /// - `(None, Some(HeldRetry::NotTaken { why }))` with a plain state reason (never provider or
    ///   quota cause!).
    pub(super) fn held_wake_of(
        &self,
        message: &Message,
    ) -> Result<(Option<HeldWake>, Option<cf_proto::HeldRetry>), BoardError> {
        use cf_proto::HeldRetry;
        let (Party::Member(holder), Some(task_id)) = (&message.to, message.task_id) else {
            return Ok((None, None));
        };
        if !matches!(message.kind, MessageKind::Note | MessageKind::Answer)
            || message.withheld.is_some()
            || message.read_at_ms.is_some()
        {
            return Ok((None, None));
        }
        let ledger = self.board.ledger();
        let Some(task) = ledger.task(task_id)? else {
            return Ok((None, None));
        };
        let given = task.assignee == Some(*holder)
            && matches!(task.state, TaskState::Queued | TaskState::Working | TaskState::Waiting);
        if !given {
            return Ok((None, None));
        }
        let Some(fact) = ledger.refusal(*holder, Some(task_id))? else {
            return Ok((None, None));
        };
        if matches!(fact.coverage, RefusalCoverage::Moved(_) | RefusalCoverage::Swapped) {
            return Ok((None, None));
        }
        let owner = self.board.owner_of(&task)?;
        if message.from != Party::Person && message.from != owner {
            let why = match owner {
                Party::Member(id) => format!(
                    "only the task's owner (@{}) or the user can retry it",
                    self.board.party_name(Party::Member(id))?
                ),
                Party::Person | Party::Board => "only the user can retry it".to_owned(),
            };
            return Ok((None, Some(HeldRetry::NotTaken { why })));
        }
        let Some(member) = ledger.member(*holder)? else {
            return Ok((None, Some(HeldRetry::NotTaken { why: "its worker left the team".to_owned() })));
        };
        let key = PaneKey { member: *holder, task: Some(task_id) };
        let not_taken = |why: String| Ok((None, Some(HeldRetry::NotTaken { why })));
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return not_taken("the host is closing".to_owned());
        }
        if member.left {
            return not_taken(format!("@{} left the team", member.name));
        }
        if self.is_archived(member.project_id) {
            return not_taken("the project is archived".to_owned());
        }
        if self.is_paused(member.project_id) {
            return not_taken("the project is paused".to_owned());
        }
        if member.stopped {
            return not_taken(format!("@{} is stopped", member.name));
        }
        // Check non-retryable refusal coverage BEFORE stop confirmation so blocked / interrupted
        // moves report their exact state reason rather than a generic stop wait.
        match fact.coverage {
            RefusalCoverage::Blocked => {
                return not_taken(format!("its move is blocked: only the user can stop @{}", member.name));
            }
            RefusalCoverage::Held(HeldWhy::MoveNotCommitted) => {
                return not_taken("its move was interrupted".to_owned());
            }
            RefusalCoverage::Moving => {
                return not_taken("its stop is not confirmed yet".to_owned());
            }
            RefusalCoverage::Held(_) => {
                if let Some(h) = ledger.pending_handoff_get(task_id)? {
                    if h.blocked {
                        return not_taken(format!("its move is blocked: only the user can stop @{}", member.name));
                    }
                    return not_taken("its stop is not confirmed yet".to_owned());
                }
                if fact.stage_id.is_some() {
                    return not_taken("its stop is not confirmed yet".to_owned());
                }
            }
            RefusalCoverage::Moved(_) | RefusalCoverage::Swapped => return Ok((None, None)),
        }
        let (has_live, ends_unconfirmed, failed_starts, link_held) = {
            let slots = self.slots();
            match slots.get(&key) {
                Some(slot) => (
                    slot.live.is_some(),
                    slot.ends_unconfirmed,
                    slot.failed_starts >= START_TRIES,
                    slot.link_restart.is_some(),
                ),
                None => (false, false, false, false),
            }
        };
        let stop_unconfirmed = self.start_blocked(key).is_some()
            || ends_unconfirmed
            || ledger.stop_unproven(key.member, key.task)?
            || ledger.latest_stop(key.member, key.task)?.is_none_or(|p| p.proven_at_ms.is_none());
        if stop_unconfirmed {
            return not_taken("its stop is not confirmed yet".to_owned());
        }
        if has_live {
            return not_taken(format!("@{}'s terminal is already running", member.name));
        }
        if failed_starts {
            return not_taken("it did not start twice: only the user can start it".to_owned());
        }
        if link_held {
            return not_taken("its terminal is held: only the user can start it".to_owned());
        }
        match self.held_restart(key, Relaunch::Message) {
            Some(hold) => Ok((Some(HeldWake { key, hold }), Some(HeldRetry::Taken))),
            None => not_taken("its stop is not confirmed yet".to_owned()),
        }
    }

    /// Once the message that woke it is committed, under the same turn: the task starts again,
    /// once. Its reply is the message's; why it did not start is its terminal's to show. Gives
    /// the run it took back, if it did, for the caller to end off the turn.
    pub(super) fn wake_held(self: &Arc<Self>, wake: HeldWake) -> Option<HeldTaken> {
        let HeldWake { key, hold } = wake;
        let Ok(Some(member)) = self.board.ledger().member(key.member) else { return None };
        let taken = match self.relaunch_held(&member, key, ConvCheck::Unchecked, &hold) {
            Ok(None) => {
                tracing::info!(member_id = key.member, task_id = key.task, "held task started again");
                None
            }
            Ok(Some(why)) => {
                tracing::warn!(member_id = key.member, task_id = key.task, %why, "held task not started");
                self.held_taken_back(key)
            }
            Err(error) => {
                tracing::warn!(member_id = key.member, task_id = key.task, %error, "held task not started");
                self.held_taken_back(key)
            }
        };
        self.announce(key.member);
        taken
    }

    /// Starts `key`'s held task again, once, as the ordinary start does, on `hold` as it still is.
    /// Says why it did not start: the launch's own reason. Its hold ends only with that start.
    pub(super) fn relaunch_held(
        self: &Arc<Self>,
        member: &Member,
        key: PaneKey,
        pre_conv: ConvCheck,
        hold: &HeldRestart,
    ) -> Result<Option<String>, BoardError> {
        if self.held_restart(key, hold.by).as_ref() != Some(hold) {
            return Ok(Some(HOLD_CHANGED.to_owned()));
        }
        self.start_pane_as(member, key, None, pre_conv, Some(hold));
        let failed = match self.slots().get(&key) {
            Some(slot) if slot.live.is_some() => None,
            slot => Some(slot.and_then(|slot| slot.start_error.clone())),
        };
        if let Some(why) = failed {
            return Ok(Some(why.unwrap_or_else(|| "terminal failed to start".to_owned())));
        }
        if let Err(error) = self.end_hold(key, hold) {
            // Not ended with its start: the run just started is taken back, so that no terminal
            // runs a task still held, nor is one started there before that run's end is proven.
            tracing::warn!(member_id = key.member, task_id = key.task, %error, "held task's hold not ended");
            let why = format!("its hold could not be ended with its start ({error}): that run is stopped again");
            self.take_back(key, &why);
            return Ok(Some(why));
        }
        // `end_hold` removed any standing command-door reminder in its transaction (`CID-08`).
        if let Some(live) = self.slots().get_mut(&key).and_then(|slot| slot.live.as_mut()) {
            live.telling.reminder_unresolved(false);
        }
        Ok(None)
    }

    /// Under the turn, the run `key` just started and whose hold was not ended with it: taken
    /// under its own stop protection, as any protected stop, its grant revoked in the same
    /// transaction ([`Self::detach_protected`]). Where that cannot be had (the person's input is
    /// being written, or the store refuses the protection), under the stop guard alone, its grant
    /// revoked as far as the store allows, as a lost link's run is taken. Either way nothing is
    /// started in that terminal before the run's own end is confirmed. Its terminal says `why`.
    /// Its end is the caller's, off the turn ([`Self::held_taken_back`]).
    fn take_back(&self, key: PaneKey, why: &str) {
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
        self.announce(key.member);
    }

    /// Under the turn, after a start of `key` that did not come up: the run its held start took
    /// back ([`Self::take_back`]), its end not yet looked at. Only that start could have put one
    /// there: a held start goes ahead only with no end of that terminal awaited
    /// ([`Self::held_restart`]), and the person's Start of a member only with none of its
    /// terminals' ends awaited.
    pub(super) fn held_taken_back(&self, key: PaneKey) -> Option<HeldTaken> {
        let slots = self.slots();
        let slot = slots.get(&key).filter(|slot| slot.live.is_none())?;
        let guard = slot.stop_guard.as_ref().filter(|guard| guard.state == StopState::Ending)?;
        if !slot.guarded_tree.as_ref()?.result.try_lock().is_ok_and(|result| result.is_none()) {
            return None;
        }
        let run = slot.protected_run.clone().filter(|run| run.pane_id == guard.pane_id && run.run_gen == guard.run_gen);
        Some(HeldTaken { key, pane_id: guard.pane_id.clone(), run_gen: guard.run_gen, run })
    }

    /// Off the turn, holding nothing: ends the run taken back, that run alone, and says whether
    /// its end is confirmed.
    pub(super) fn end_held_taken(&self, taken: &HeldTaken) -> bool {
        match &taken.run {
            Some(run) => self.end_protected_run(run),
            None => self.end_detached_run(taken.key, &taken.pane_id),
        }
    }

    /// Under the turn again: what came of the end of the run taken back. Confirmed, its proof is
    /// recorded and its terminal may be started again. Not confirmed, its terminal stays held by
    /// it (and, where it was taken under its protection, by the store across a reopen), and its
    /// terminal says so too: gives what it said before and what it says now.
    pub(super) fn held_taken_ended(&self, taken: &HeldTaken, gone: bool) -> Option<(String, String)> {
        self.stop_guard_end(taken.key, &taken.pane_id, taken.run_gen, gone);
        let still = self.start_blocked(taken.key)?;
        let mut slots = self.slots();
        let slot = slots.get_mut(&taken.key)?;
        let before = slot.start_error.clone()?;
        let now = format!("{before}; {still}");
        slot.start_error = Some(now.clone());
        Some((before, now))
    }

    /// Whether the start of `key` may go past its task's hold: only the relaunch that read
    /// `hold`, while the hold is still exactly that.
    pub(super) fn held_start_allowed(&self, key: PaneKey, hold: &HeldRestart) -> bool {
        self.held_restart(key, hold.by).as_ref() == Some(hold)
    }

    /// With its launch's success, in one transaction: the same evidence read again, the blocked
    /// move given up, the member's own fact on the task ended (another member's, such as where it
    /// was moved from, is kept), and a new round for the task, as for any start of the person's.
    fn end_hold(&self, key: PaneKey, hold: &HeldRestart) -> Result<(), BoardError> {
        let ledger = self.board.ledger();
        ledger.atomic(|| -> Result<(), BoardError> {
            let task = key.task.ok_or(LedgerError::StaleHandoff)?;
            if self.held_evidence(key, hold.by)?.as_ref() != Some(hold) {
                return Err(LedgerError::StaleHandoff.into());
            }
            if let Some(stage) = hold.stage {
                ledger.pending_handoff_discard(task, stage)?;
            }
            ledger.refusal_end(key.member, Some(task))?;
            if ledger.refusal(key.member, Some(task))?.is_some() {
                return Err(LedgerError::StaleHandoff.into());
            }
            ledger.reminder_clear(key.member, Some(task))?;
            self.board.started_again(key.member, Some(task))?;
            Ok(())
        })
    }
}
