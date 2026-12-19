//! `task assign` of a task held on a blocked member (quota-management criterion 14, Team
//! criterion 7): an explicit, authorized reassignment, given on to another member through the
//! hold's own stop, never through a stop of its own, and never while a run of it may still be
//! under way (a retry attempt claimed on it, or its terminal running, starting or exiting). The
//! member stays blocked: only its own successful retry ends that, and the move takes from its
//! incident only the task moved (the ledger's own triggers). Under the board's turn the request
//! is checked ([`cf_engine::Board::may_assign_held`], which the caller has resolved by role,
//! tier or the person's name) and takes exactly one of three cases:
//!
//! 1. The hold's run is still `Ending`, its original wait under way in this host. The request is
//!    staged (`HandoffRun::Join` of that run), its reply reserved when it came with an `op_id`,
//!    in one transaction. The task stays held. Off the turn, holding nothing, the request waits
//!    for the word of that wait's owner, given once it has recorded the run's proof or its end
//!    as not confirmed ([`BoardRuntime::held_stop_told`]). Back under the turn it is checked
//!    again as things are now, and only the task's current stage commits or blocks, with its
//!    receipt, in one transaction ([`BoardRuntime::finish_held_join`]).
//! 2. The run's end is already proven: one transaction stages it and commits, with the receipt.
//! 3. Otherwise (its end not confirmed, or its proof lost with no wait to join): one transaction
//!    stages it and blocks it, with the receipt.
//!
//! Every outcome answers with the task as the store records it ([`BoardReply::Task`]). The
//! ledger writes where the work came from in the commit itself, and who it was not moved to
//! where a confirmed move was kept from being made.

use std::sync::Condvar;

use super::*;
use cf_ledger::{HandoffOutcome, HandoffRequest, HandoffRun, LedgerError, MemberBlock, Reservation, StopRun};
use cf_proto::TaskState;

/// A caller's `op_id` receipt key: its scope, the `op_id` and its request's digest.
pub(super) type ReceiptKey = (String, String, String);

/// What makes a reserved reply of the task as an outcome records it: it only reads.
type ReplyFrom<'a> = &'a dyn Fn(&cf_ledger::Task) -> Result<String, BoardError>;

/// What the board turn's own `task assign` of a held task carries through the call.
pub(super) struct HeldAsk {
    pub(super) receipt: Option<ReceiptKey>,
    /// Case 1: the stage waiting for the hold's own stop, finished once the turn is back.
    pub(super) join: Option<HeldJoin>,
}

impl HeldAsk {
    pub(super) fn new(receipt: Option<ReceiptKey>) -> Self {
        Self { receipt, join: None }
    }
}

/// A staged request that waits, off the turn, for the hold's own stop.
pub(super) struct HeldJoin {
    task: i64,
    stage: i64,
    run: StopRun,
    to: i64,
    project: i64,
    asked_by: Party,
    reads_diagnostics: bool,
    reserved: bool,
    receipt: Option<ReceiptKey>,
    word: Arc<StopWord>,
}

impl HeldJoin {
    /// Waits, holding no turn, lock or transaction, for the word of the original wait's owner:
    /// whether it confirmed the run's end.
    pub(super) fn wait(&self) -> bool {
        self.word.heard()
    }
}

/// The word of the one original wait on a hold's run: given once its owner has recorded the
/// run's proof, or its end as not confirmed.
#[derive(Default)]
pub(super) struct StopWord {
    said: Mutex<Option<bool>>,
    heard: Condvar,
}

impl StopWord {
    fn say(&self, confirmed: bool) {
        let mut said = self.said.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        said.get_or_insert(confirmed);
        self.heard.notify_all();
    }

    pub(super) fn heard(&self) -> bool {
        let mut said = self.said.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if let Some(confirmed) = *said {
                return confirmed;
            }
            said = self.heard.wait(said).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

/// The current stage of a held task that waits for its hold's stop, by task.
pub(super) struct Joined {
    run: StopRun,
    word: Arc<StopWord>,
    stage: i64,
    asked_by: Party,
    reserved: bool,
    reads_diagnostics: bool,
    project: i64,
    /// Spent by a pause or a close of its project, or the person's Stop of the held member, while
    /// it waits, even if resumed or started since.
    authorized: bool,
}

/// What the ledger would write is read in a savepoint that is then rolled back: the reply a
/// request's reservation keeps for a host that does not finish it.
enum Trial {
    Said(String),
    Failed(BoardError),
}

impl From<LedgerError> for Trial {
    fn from(error: LedgerError) -> Self {
        Self::Failed(error.into())
    }
}

impl From<BoardError> for Trial {
    fn from(error: BoardError) -> Self {
        Self::Failed(error)
    }
}

fn json(reply: &BoardReply) -> Result<String, BoardError> {
    serde_json::to_string(reply).map_err(|e| BoardError::Refused(format!("failed to serialize receipt: {e}")))
}

fn reply_of(said: &str) -> Result<BoardReply, BoardError> {
    serde_json::from_str(said).map_err(|e| BoardError::Refused(format!("corrupt held assignment reply: {e}")))
}

fn no_longer(label: &str) -> BoardError {
    refused(format!("{label}'s move is no longer the one asked for: nothing was done"))
}

impl BoardRuntime {
    /// Whether this `task assign` is of a task held on a blocked member, by the store as it is
    /// now: a task of the project given out (queued, working or waiting) that its assignee's
    /// current block holds. Only such a task takes the held path; any other, and any request
    /// whose project or task does not resolve, is the ordinary assignment's, unchanged.
    pub(super) fn held_to_give(&self, caller: &Caller, project: Option<&str>, task_id: &str) -> bool {
        let (Ok(project), Ok(id)) = (self.project_for(caller, project), Self::task_id(task_id)) else {
            return false;
        };
        let ledger = self.board.ledger();
        let Ok(Some(task)) = ledger.task(id) else { return false };
        let given_out = matches!(task.state, TaskState::Queued | TaskState::Working | TaskState::Waiting);
        let Some(holder) = task.assignee.filter(|_| given_out && task.project_id == project.id) else {
            return false;
        };
        matches!(ledger.member_block(holder), Ok(Some(block)) if holds(&block, id))
    }

    /// Under the board's turn: the held task's request, by its case. Cases 2 and 3 are done here,
    /// each in one transaction with its receipt. Case 1 is staged here and finished by the caller
    /// once the hold's stop has its word ([`HeldAsk::join`]); what this returns then is replaced.
    pub(super) fn assign_held(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        member: &str,
        ask: &mut HeldAsk,
    ) -> Result<BoardReply, BoardError> {
        let ledger = self.board.ledger();
        let (task, to, block) = self.board.may_assign_held(caller, project, task_id, member)?;
        if task.blind == Some(true) && self.member_names_a_conversation(&to) {
            return Err(refused(format!(
                "cannot assign blind task {} to @{}: its harness arguments specify a conversation or resume flag",
                cf_proto::board::task_label(task.id),
                to.name
            )));
        }
        let holder = block.member_id;
        let key = PaneKey { member: holder, task: Some(task.id) };
        let label = cf_proto::board::task_label(task.id);
        let holder_name = self.board.party_name(Party::Member(holder))?;
        if let Some(why) = self.held_run_under_way(&block, key) {
            return Err(refused(format!("{label} was not moved: {why} on @{holder_name}")));
        }
        // The hold's own run: the stop it began is the only one a request joins.
        let Some(stop) = ledger.latest_stop(holder, Some(task.id))? else {
            return Err(refused(format!("{label} was not moved: @{holder_name}'s terminal did not confirm its stop")));
        };
        let run = stop.run.clone();
        let staged = ledger.pending_handoff_get(task.id)?;
        if staged.as_ref().is_some_and(|h| h.from_member != holder) {
            return Err(no_longer(&label));
        }
        let expected = staged.as_ref().map(|h| h.stage_id);
        let now = self.board.now();
        let view_for = |id: i64, party: Party, settling| -> Result<BoardReply, BoardError> {
            let task = ledger.task(id)?.ok_or_else(|| BoardError::NotFound(format!("{label} is gone")))?;
            let mut reply = BoardReply::Task { task: self.board.task_view_for_receipt(&task, party, settling)? };
            views::strip_checks_from_reply(&mut reply);
            Ok(reply)
        };
        // Held while the case is decided and a waiting stage registered: the word of the stop's
        // owner is given only once this is let go, so it is never given to nobody.
        let mut joins = self.held_joins.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // A request still waiting on the task's current stage is replaced: its reply, reserved,
        // is finished with the task as it is recorded, not moved.
        let replaced = joins
            .get(&task.id)
            .filter(|j| expected == Some(j.stage))
            .map(|j| (j.reserved, j.reads_diagnostics, j.asked_by));
        let superseded = match replaced {
            Some((true, diag, who)) => {
                Some(json(&views::scope_reply_for_flag(diag, view_for(task.id, who, expected)?))?)
            }
            _ => None,
        };
        let reply_from = |task: &cf_ledger::Task| -> Result<String, BoardError> {
            let mut reply = views::scope_reply(
                caller,
                BoardReply::Task { task: self.board.task_view_for_party(task, caller.party())? },
            );
            views::strip_checks_from_reply(&mut reply);
            json(&reply)
        };
        let proven = stop.proven_at_ms.is_some() && !ledger.stop_unproven(holder, Some(task.id))?;
        let ending = !proven && self.ends_now(key, &run);
        let request = |reservation| HandoffRequest {
            task_id: task.id,
            from_member: holder,
            to_member: to.id,
            why: &block.heading,
            asked_by: caller.party(),
            run: HandoffRun::Join(&run),
            reservation,
        };
        if ending {
            // Case 1. The reply a host that does not finish it gives: the task as blocked.
            let interrupted = match &ask.receipt {
                Some((scope, op_id, digest)) => {
                    let placeholder =
                        Reservation { caller_scope: scope, op_id, request_digest: digest, interrupted_json: "" };
                    let trial = ledger.atomic(|| -> Result<std::convert::Infallible, Trial> {
                        let stage = ledger.pending_handoff_stage(
                            request(Some(placeholder)),
                            expected,
                            superseded.as_deref(),
                            now,
                        )?;
                        let said =
                            self.board.block_held_move(caller, project, &run, to.id, stage, Some(&reply_from))?.1;
                        Err(said.map_or_else(|| Trial::Failed(LedgerError::StaleHandoff.into()), Trial::Said))
                    });
                    match trial {
                        Ok(never) => match never {},
                        Err(Trial::Said(said)) => Some(said),
                        Err(Trial::Failed(error)) => return Err(error),
                    }
                }
                None => None,
            };
            let reservation = ask.receipt.as_ref().zip(interrupted.as_deref()).map(|((scope, op_id, digest), json)| {
                Reservation { caller_scope: scope, op_id, request_digest: digest, interrupted_json: json }
            });
            let stage = ledger.pending_handoff_stage(request(reservation), expected, superseded.as_deref(), now)?;
            let word = match joins.get(&task.id) {
                Some(j) if j.run == run => j.word.clone(),
                _ => Arc::new(StopWord::default()),
            };
            joins.insert(
                task.id,
                Joined {
                    run: run.clone(),
                    word: word.clone(),
                    stage,
                    asked_by: caller.party(),
                    reserved: ask.receipt.is_some(),
                    reads_diagnostics: caller.reads_diagnostics(),
                    project: project.id,
                    authorized: true,
                },
            );
            ask.join = Some(HeldJoin {
                task: task.id,
                stage,
                run,
                to: to.id,
                project: project.id,
                asked_by: caller.party(),
                reads_diagnostics: caller.reads_diagnostics(),
                reserved: ask.receipt.is_some(),
                receipt: ask.receipt.clone(),
                word,
            });
            drop(joins);
            self.announce(holder);
            return view_for(task.id, caller.party(), None);
        }
        // Cases 2 and 3: staged and finished at once, in one transaction with the receipt.
        let reply = ledger.atomic(|| -> Result<BoardReply, BoardError> {
            let stage = ledger.pending_handoff_stage(request(None), expected, superseded.as_deref(), now)?;
            let recorded = if proven {
                self.board.move_held_task(caller, project, &run, to.id, stage, None)?.0
            } else {
                self.board.block_held_move(caller, project, &run, to.id, stage, None)?.0
            };
            let mut reply = views::scope_reply(
                caller,
                BoardReply::Task { task: self.board.task_view_for_party(&recorded, caller.party())? },
            );
            views::strip_checks_from_reply(&mut reply);
            if let Some((scope, op_id, digest)) = &ask.receipt {
                ledger.operation_receipt_put(scope, op_id, digest, &json(&reply)?, now)?;
            }
            Ok(reply)
        })?;
        // The replaced request's registration goes with its stage.
        if replaced.is_some() {
            joins.remove(&task.id);
        }
        drop(joins);
        if proven {
            self.forget_slot(key);
            self.announce(to.id);
        }
        self.announce(holder);
        Ok(reply)
    }

    /// What of a held task may still run in this host, so that it is not given on now: a retry
    /// attempt claimed on it (its launch may be under way, and only its own end says how it
    /// went), or a terminal of it running, being started or exiting. A move made then could leave
    /// two members on the same work.
    fn held_run_under_way(&self, block: &MemberBlock, key: PaneKey) -> Option<&'static str> {
        if block.attempt.is_some_and(|attempt| attempt.task_id == key.task) {
            return Some("a retry of it is under way");
        }
        let slots = self.slots();
        let slot = slots.get(&key)?;
        (slot.live.is_some() || slot.launching_dir.is_some() || slot.pending_exit.is_some())
            .then_some("its terminal is running")
    }

    /// Whether the hold's own run's original wait is under way in this host: its terminal's stop
    /// guard is that run's, still `Ending`, with that run protected.
    pub(super) fn ends_now(&self, key: PaneKey, run: &StopRun) -> bool {
        if run.host_open != self.board.ledger().host_open() {
            return false;
        }
        let slots = self.slots();
        slots.get(&key).is_some_and(|slot| {
            slot.protected_run.as_ref() == Some(run)
                && slot.guarded_tree.is_some()
                && slot.stop_guard.as_ref().is_some_and(|guard| {
                    guard.state == StopState::Ending && guard.pane_id == run.pane_id && guard.run_gen == run.run_gen
                })
        })
    }

    /// Called by the original wait's owner once it has recorded the run's proof or its end as not
    /// confirmed ([`BoardRuntime::stop_guard_end`]): every request waiting on that run hears it.
    pub(super) fn held_stop_told(&self, key: PaneKey, pane_id: &str, run_gen: i64, confirmed: bool) {
        let joins = self.held_joins.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for joined in joins.values() {
            let run = &joined.run;
            if run.member_id == key.member
                && run.task_id == key.task
                && run.pane_id == pane_id
                && run.run_gen == run_gen
            {
                joined.word.say(confirmed);
            }
        }
    }

    /// A pause or a close of `project` spends what its waiting requests were authorized to do.
    pub(super) fn held_joins_paused(&self, project: i64) {
        let mut joins = self.held_joins.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for joined in joins.values_mut().filter(|joined| joined.project == project) {
            joined.authorized = false;
        }
    }

    /// Under the turn, the person's Stop of `member`: the requests then waiting to give on a task
    /// held from it are spent, as by a pause. A request made after the Stop is not.
    pub(super) fn held_joins_stopped(&self, member: i64) {
        let mut joins = self.held_joins.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for joined in joins.values_mut().filter(|joined| joined.run.member_id == member) {
            joined.authorized = false;
        }
    }

    /// Under the turn, a held task's assignment from a terminal with no bound line: the caller its
    /// pass named before the turn, named again. A pass revoked while the call waited for the turn
    /// is refused as any call with it is, and one that names another caller now is refused too.
    pub(super) fn held_caller_again(&self, caller: &Caller, pass: Option<&str>) -> Result<Caller, BoardError> {
        let now = self.board.caller(pass)?;
        if now.party() != caller.party() {
            return Err(BoardError::NotAllowed("this terminal's pass names another caller now".to_owned()));
        }
        Ok(now)
    }

    /// The board's turn, where it is free now. A pass that finds it taken marks the turn
    /// contended, so that the next pass looks again.
    pub(super) fn turn_if_free(&self) -> Option<std::sync::MutexGuard<'_, ()>> {
        match self.turn.try_lock() {
            Ok(turn) => Some(turn),
            Err(std::sync::TryLockError::Poisoned(held)) => Some(held.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => {
                self.turn_contended.store(true, std::sync::atomic::Ordering::Release);
                None
            }
        }
    }

    /// Back under the turn after the word of the hold's stop (`confirmed`): case 1's outcome.
    /// `now` is the caller and its project as they are now, or why they no longer may ask.
    ///
    /// A request whose stage is no longer the task's (replaced, or ended by an accept, a cancel, a
    /// delete or a restart) changes nothing: a caller that may still ask is given its finished
    /// receipt, or told nothing was done; one that may not is refused as such. While the host
    /// closes nothing is done: the next host finishes it blocked. Otherwise the original wait's own
    /// word decides, and only the current stage is finished: confirmed, it commits (its run proven,
    /// the caller, the project, the held task, its block and the member named all as they were, and
    /// nothing of the task under way again); not confirmed, it is blocked, whatever proof came
    /// after that word. Any other ends it not made, with its receipt: held, its move not
    /// committed, where it was confirmed and proven, and blocked otherwise.
    pub(super) fn finish_held_join(
        &self,
        join: HeldJoin,
        confirmed: bool,
        now: Result<(Caller, Project), BoardError>,
    ) -> Result<BoardReply, BoardError> {
        let ledger = self.board.ledger();
        let label = cf_proto::board::task_label(join.task);
        let authorized = {
            let mut joins = self.held_joins.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            match joins.get(&join.task) {
                Some(joined) if joined.stage == join.stage => joins.remove(&join.task).is_some_and(|j| j.authorized),
                _ => false,
            }
        };
        let current = ledger
            .pending_handoff_get(join.task)?
            .is_some_and(|h| h.stage_id == join.stage && !h.blocked && !h.after_turn);
        if !current {
            // A caller that may no longer ask is refused, not told what was recorded.
            let (caller, _) = now?;
            if caller.party() != join.asked_by {
                return Err(no_longer(&label));
            }
            if let Some((scope, op_id, digest)) = &join.receipt {
                if let Some(reply) = self.replay_receipt(scope, op_id, digest)? {
                    return Ok(reply);
                }
            }
            return Err(no_longer(&label));
        }
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(refused(format!(
                "{label} was not moved: the board is closing, and finishes this request when it opens again"
            )));
        }
        let key = PaneKey { member: join.run.member_id, task: Some(join.task) };
        let proven = ledger
            .latest_stop(join.run.member_id, Some(join.task))?
            .is_some_and(|stop| stop.run == join.run && stop.proven_at_ms.is_some())
            && !ledger.stop_unproven(join.run.member_id, Some(join.task))?;
        let still = now.and_then(|(caller, project)| {
            let target = ledger
                .member(join.to)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member {} is on this board", join.to)))?;
            let (task, named, block) = self.board.may_assign_held(&caller, &project, join.task, &target.name)?;
            if task.blind == Some(true) && self.member_names_a_conversation(&named) {
                return Err(refused(format!(
                    "cannot assign blind task {label} to @{}: its harness arguments specify a conversation or resume flag",
                    named.name
                )));
            }
            if caller.party() != join.asked_by
                || project.id != join.project
                || named.id != join.to
                || task.assignee != Some(join.run.member_id)
                || block.member_id != join.run.member_id
            {
                return Err(no_longer(&label));
            }
            if let Some(why) = self.held_run_under_way(&block, key) {
                return Err(refused(format!("{label} was not moved: {why}")));
            }
            Ok((caller, project))
        });
        // A pause or a close of its project, or the person's Stop of the held member, while it
        // waited ([`Self::held_joins_stopped`]), or that member's removal: what it was authorized
        // to do is spent, and it is not made.
        let interrupted = !authorized || ledger.member(join.run.member_id)?.is_none_or(|member| member.left);
        // The original wait's word: confirmed, it moves with the run's proof; not confirmed, it is
        // blocked, a proof come since or not: only a fresh request moves it after that.
        let moves = confirmed && proven;
        let reply_from = |task: &cf_ledger::Task| -> Result<String, BoardError> {
            let mut reply = views::scope_reply_for_flag(
                join.reads_diagnostics,
                BoardReply::Task { task: self.board.task_view_for_party(task, join.asked_by)? },
            );
            views::strip_checks_from_reply(&mut reply);
            json(&reply)
        };
        let reply: Option<ReplyFrom<'_>> = join.reserved.then_some(&reply_from);
        let made = match &still {
            Ok((caller, project)) if !interrupted && (moves || !confirmed && !proven) => {
                Some(ledger.atomic(|| -> Result<BoardReply, BoardError> {
                    let (recorded, said) = if moves {
                        self.board.move_held_task(caller, project, &join.run, join.to, join.stage, reply)?
                    } else {
                        self.board.block_held_move(caller, project, &join.run, join.to, join.stage, reply)?
                    };
                    match said {
                        Some(said) => reply_of(&said),
                        None => {
                            let mut reply =
                                BoardReply::Task { task: self.board.task_view_for_party(&recorded, join.asked_by)? };
                            views::strip_checks_from_reply(&mut reply);
                            Ok(reply)
                        }
                    }
                }))
            }
            _ => None,
        };
        let reply = match made {
            Some(Ok(reply)) => {
                if moves {
                    self.forget_slot(key);
                    self.announce(join.to);
                }
                reply
            }
            Some(Err(error)) => {
                tracing::warn!(task_id = join.task, error = %error, "held assignment not made");
                self.unmade(&join, moves)?
            }
            None => self.unmade(&join, moves)?,
        };
        self.announce(join.run.member_id);
        still.map(|_| reply)
    }

    /// Ends a waiting request's stage not made, with its receipt: held, its move not committed,
    /// where its run's end was confirmed and proven (`moves`), and blocked otherwise. Its reply is
    /// the task as that records it.
    fn unmade(&self, join: &HeldJoin, moves: bool) -> Result<BoardReply, BoardError> {
        let ledger = self.board.ledger();
        let outcome = if moves { HandoffOutcome::MoveNotCommitted } else { HandoffOutcome::Blocked };
        let now = self.board.now();
        let view = || -> Result<BoardReply, BoardError> {
            let label = cf_proto::board::task_label(join.task);
            let task = ledger.task(join.task)?.ok_or_else(|| BoardError::NotFound(format!("{label} is gone")))?;
            let mut reply = views::scope_reply_for_flag(
                join.reads_diagnostics,
                BoardReply::Task {
                    task: self.board.task_view_for_receipt(&task, join.asked_by, moves.then_some(join.stage))?,
                },
            );
            views::strip_checks_from_reply(&mut reply);
            Ok(reply)
        };
        ledger.atomic(|| -> Result<BoardReply, BoardError> {
            let said = ledger.pending_handoff_finish_with(join.task, join.stage, outcome, now, || {
                join.reserved.then(|| view().and_then(|view| json(&view))).transpose()
            })?;
            match said {
                Some(said) => reply_of(&said),
                None => view(),
            }
        })
    }
}

/// Whether `block` holds `task`: the task is its member's and in hand, interrupted by its refusal.
fn holds(block: &MemberBlock, task: i64) -> bool {
    block.tasks.iter().any(|held| held.task_id == task)
}
