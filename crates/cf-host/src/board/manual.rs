//! A taking worker's manual move to its configured backup (`cf4 team use-backup`,
//! `MemberToBackup`; `QM-05`, m-1822): its tasks under way only, at once or once its terminal's
//! turn has ended. Never a rest or a lasting preference, and for a worker with nothing under way,
//! nothing at all.
//!
//! A move commits only on its own run's positive whole-tree result (`SPEC` A19). Every terminal
//! a move ends is ended through T-700's guard ([`BoardRuntime::detach_protected`]): under the
//! person's input gate and the board's turn, its run, its stage and the stage's stop protection
//! are written before the pane is let go; that run alone is waited for off the turn; and its
//! positive result is recorded before the guard is lifted. A result that is not confirmed
//! freezes the stage (`blocked`), and nothing moves or starts until an explicit recovery.
//!
//! A request "After turn" is the ledger's own (`pending_handoffs.after_turn`), bound from the
//! moment it is accepted to the exact run it waits for, through that run's stop protection
//! ([`HandoffRun::AwaitTurn`]). The binding holds the run back from nothing while it is in its
//! turn. Whatever ends that run begins the request's stop on that same protection: a pass at
//! rest; a quota stop, a lost board link or a change at rest (`Ledger::protect_stop`); the
//! person's Stop, a member's removal or a project's Close, and the program's own exit
//! ([`BoardRuntime::pin_bound_run`]); and the host's own close ([`BoardRuntime::pin_bound_runs`]).
//! Anything else that lets that run go blocks the request ([`BoardRuntime::bound_run_let_go`]).
//! Each pass ([`BoardRuntime::after_turn_moves`]) settles what is left, before any ordinary start
//! of that pass: a request whose run is at rest is taken; a stop whose run's end is proven is
//! made once, whoever still may ask for it; one not proven is blocked. A request whose run is
//! gone with no proof to come (lost to no stop of the board's, bound in a host before this one,
//! or never bound) is blocked too. One at rest that may not be made is withdrawn with its
//! unbegun binding, and its run goes on.
//!
//! A worker and its backup are one slot (`A2-01`): a backup that holds a task takes no other,
//! and a move whose commit finds it so is not made ([`cf_engine::Board::failover_candidate`]).

use super::*;
use cf_ledger::{HandoffOutcome, HandoffRequest, HandoffRun, PendingHandoff, StopProtection, StopRun};
use cf_proto::{MoveOutcome, TaskState};

/// Why a task did not move, where the host knows it (`QM-07`).
const STOP_UNDER_WAY: &str = "its terminal's stop is already under way";
const RECEIVING_INPUT: &str = "its terminal is receiving input";
const STARTING: &str = "its terminal is being started";
const RUN_UNKNOWN: &str = "its terminal's run could not be confirmed";

/// One task's move as its reply says it (`QM-07`).
type Outcome = (MoveOutcome, Option<&'static str>);

const NOT_ELIGIBLE: Outcome = (MoveOutcome::NotEligible, None);

fn blocked() -> Outcome {
    FailoverOutcome::Blocked.as_move()
}

/// What a request may take the place of. Never a stage whose terminal is still being stopped.
#[derive(Clone, Copy)]
enum Replaces {
    /// A request of its own, bound to the run that still runs, waiting for its turn to end.
    Waiting(i64),
    /// A stage whose stop is proven, that nothing waits on any more: blocked, or interrupted.
    Proven(i64),
}

impl Replaces {
    fn stage(self) -> i64 {
        match self {
            Replaces::Waiting(stage) | Replaces::Proven(stage) => stage,
        }
    }
}

/// One task's move as it was asked for.
struct Request<'a> {
    key: PaneKey,
    /// The configured backup it was asked to go to.
    to: i64,
    by: Party,
    why: &'a str,
    /// The task's owner where it is not told of the move: the person, who is never told of a
    /// success, or the coordinator whose own reply says so: a move made in its call.
    quiet: Option<Party>,
}

/// A task whose terminal a manual move took, or whose bound run something else began to end:
/// the run, and the stage that waits for its end ([`BoardRuntime::finish_manual_stop`]).
pub(super) struct ManualStop {
    key: PaneKey,
    run: StopRun,
    stage: i64,
    to: i64,
    by: Party,
    why: String,
    quiet: Option<Party>,
    /// Asked "After turn": nobody waits for its reply, and a host that closes on its proof
    /// leaves it to be made once by the host that opens next.
    waited: bool,
    /// Held by the operation that took its run ([`TerminalSlot::manual_owner`]): let go with
    /// this stop, however that operation ends.
    owner: Option<Arc<()>>,
}

impl ManualStop {
    /// `h`'s stage, stopping on `run`, with no operation of its own to reply to: asked "After
    /// turn", or begun by something else.
    fn of(h: &PendingHandoff, run: StopRun, quiet: Option<Party>) -> Self {
        ManualStop {
            key: PaneKey { member: h.from_member, task: Some(h.task_id) },
            run,
            stage: h.stage_id,
            to: h.to_member,
            by: h.asked_by,
            why: h.why.clone(),
            quiet,
            waited: true,
            owner: None,
        }
    }

    fn request(&self) -> Request<'_> {
        Request { key: self.key, to: self.to, by: self.by, why: &self.why, quiet: self.quiet }
    }

    /// Whether `h` is still this stop's own stage, begun on `proof`, its run's protection: a
    /// cancelled, accepted or replaced stage is not.
    fn owns(&self, h: &PendingHandoff, proof: &StopProtection) -> bool {
        h.stage_id == self.stage
            && h.from_member == self.key.member
            && h.to_member == self.to
            && h.asked_by == self.by
            && h.protection_id == Some(proof.id)
            && !h.after_turn
            && !h.blocked
    }
}

/// A task's terminal, as a move sees it.
#[derive(Default)]
struct Terminal {
    /// The pane that runs, and whether it is at rest.
    live: Option<(String, bool)>,
    /// An end awaited there: still under way (`true`), or not confirmed (`false`).
    ending: Option<bool>,
    /// A start is making its pane.
    starting: bool,
}

enum Step {
    Done(Outcome),
    Stop(ManualStop),
}

/// A worker's `use-backup`, each task's move as far as it got under the turn. The caller ends
/// the terminals it took off the turn ([`BoardRuntime::end_manual_runs`]) and then finishes it
/// ([`BoardRuntime::finish_manual_moves`]).
pub(super) struct ManualMoves {
    member: i64,
    to: i64,
    moves: Vec<(i64, Step)>,
}

impl ManualMoves {
    fn stops(&self) -> impl Iterator<Item = &ManualStop> {
        self.moves.iter().filter_map(|(_, step)| match step {
            Step::Stop(stop) => Some(stop),
            Step::Done(_) => None,
        })
    }

    pub(super) fn takes_terminals(&self) -> bool {
        self.stops().next().is_some()
    }
}

/// The runs a person's Stop, a member's removal or a project's Close took from requests that
/// waited for them, under the turn ([`BoardRuntime::pin_bound_ends`]): the call ends them off
/// the turn ([`BoardRuntime::end_bound_runs`]) and finishes them with it again
/// ([`BoardRuntime::finish_bound_ends`]).
#[derive(Default)]
pub(super) struct BoundEnds {
    members: Vec<i64>,
    stops: Vec<ManualStop>,
}

impl BoundEnds {
    pub(super) fn is_empty(&self) -> bool {
        self.stops.is_empty()
    }
}

impl BoardRuntime {
    /// Under the board's turn: each task under way of `member`'s that `caller` may move (a lead
    /// those it is responsible for), moved, its move staged for after the terminal's turn, or
    /// its terminal taken for the move. Nothing else changes: no rest, no note, no hold. A task
    /// that cannot move says why in its own outcome. Whatever can fail is looked at before any
    /// terminal is taken: once one is, the call ends with every taken run to be waited for.
    pub(super) fn take_worker_moves(
        self: &Arc<Self>,
        caller: &Caller,
        project: &Project,
        member: &Member,
        backup: &Member,
        now: bool,
    ) -> Result<ManualMoves, BoardError> {
        let ledger = self.board.ledger();
        let by = caller.party();
        let why = match caller {
            Caller::Person => "switched to backup by the user".to_owned(),
            Caller::Member(c) => format!("switched to backup by @{}", c.name),
        };
        let lead = matches!(caller, Caller::Member(c) if c.role == MemberRole::Lead);
        // In a paused project nothing runs a turn to wait for.
        let at_once = now || self.is_paused(project.id);
        let mut asked = Vec::new();
        for task in ledger.open_tasks_of(member.id)? {
            if !matches!(task.state, TaskState::Queued | TaskState::Working | TaskState::Waiting) {
                continue;
            }
            let owner = self.board.owner_of(&task)?;
            if !lead || owner == by {
                asked.push((task.id, owner));
            }
        }
        let mut moves = Vec::new();
        for (task, owner) in asked {
            let request = Request {
                key: PaneKey { member: member.id, task: Some(task) },
                to: backup.id,
                by,
                why: &why,
                // Told of a move made in this call by the coordinator's own reply, whatever it
                // asked; the person never. One made after the turn is told by its own commit.
                quiet: (owner == Party::Person || owner == by).then_some(owner),
            };
            let step = self.take_worker_move(&request, at_once).unwrap_or_else(|err| {
                tracing::warn!(member_id = member.id, task_id = task, error = %err, "manual move not taken");
                Step::Done(NOT_ELIGIBLE)
            });
            moves.push((task, step));
        }
        Ok(ManualMoves { member: member.id, to: backup.id, moves })
    }

    /// Ends, off the turn, each terminal a manual move took: that run only, never a member's.
    /// Where another look proved that run's end first, its proof is its end
    /// ([`Self::end_protected_run`]).
    pub(super) fn end_manual_runs(&self, manual: &ManualMoves) -> Vec<bool> {
        manual.stops().map(|stop| self.end_protected_run(&stop.run)).collect()
    }

    /// With the turn back after [`Self::end_manual_runs`]: each move finished on its own run's
    /// result, and the reply, every assignee read back once every move is made.
    pub(super) fn finish_manual_moves(
        self: &Arc<Self>,
        caller: &Caller,
        manual: ManualMoves,
        ends: &[bool],
    ) -> Result<BoardReply, BoardError> {
        let mut ends = ends.iter().copied();
        let done = manual
            .moves
            .into_iter()
            .map(|(task, step)| match step {
                Step::Done(outcome) => (task, outcome),
                Step::Stop(stop) => (task, self.finish_manual_stop(&stop, ends.next().unwrap_or(false))),
            })
            .collect();
        self.manual_reply(caller, manual.member, manual.to, done)
    }

    /// A worker's `use-backup` reply with no terminal to wait for.
    pub(super) fn manual_moves_reply(&self, caller: &Caller, manual: ManualMoves) -> Result<BoardReply, BoardError> {
        let done = manual
            .moves
            .into_iter()
            .map(|(task, step)| match step {
                Step::Done(outcome) => (task, outcome),
                Step::Stop(stop) => {
                    self.manual_owner_done(&stop);
                    (task, NOT_ELIGIBLE)
                }
            })
            .collect();
        self.manual_reply(caller, manual.member, manual.to, done)
    }

    fn manual_reply(
        &self,
        caller: &Caller,
        member: i64,
        to: i64,
        done: Vec<(i64, Outcome)>,
    ) -> Result<BoardReply, BoardError> {
        let moves =
            done.into_iter().map(|(task, outcome)| self.move_reply(task, to, outcome)).collect::<Result<_, _>>()?;
        let member = self
            .board
            .ledger()
            .member(member)?
            .ok_or_else(|| BoardError::NotFound(format!("no team member {member}")))?;
        Ok(BoardReply::MemberSwitched { member: self.member_view(&member, Viewer::of(caller, &member))?, moves })
    }

    /// One task's move, under the turn, as its terminal and its stage are now.
    fn take_worker_move(self: &Arc<Self>, r: &Request<'_>, at_once: bool) -> Result<Step, BoardError> {
        let ledger = self.board.ledger();
        let key = r.key;
        let Some(task) = key.task else { return Ok(Step::Done(NOT_ELIGIBLE)) };
        // Its configured backup, free and not stopped; a resting one too (rule B5).
        if self.board.failover_candidate(key.member, task, true)?.is_none_or(|b| b.id != r.to) {
            return Ok(Step::Done(NOT_ELIGIBLE));
        }
        let Terminal { live, ending, starting } = self.terminal_of(key);
        // A stop already under way is never begun again; one not confirmed moves nothing.
        match ending {
            Some(true) => return Ok(Step::Done((MoveOutcome::NotEligible, Some(STOP_UNDER_WAY)))),
            Some(false) => return Ok(Step::Done(blocked())),
            None => {}
        }
        if ledger.stop_unproven(key.member, key.task)? {
            return Ok(Step::Done(blocked()));
        }
        let latest = ledger.latest_stop(key.member, key.task)?;
        let proven = |protection: Option<i64>| {
            latest.as_ref().is_some_and(|p| Some(p.id) == protection && p.proven_at_ms.is_some())
        };
        let replaces = match ledger.pending_handoff_get(task)? {
            None => None,
            Some(h) if h.from_member != key.member => return Ok(Step::Done(NOT_ELIGIBLE)),
            // A request waits for a run that is no longer there, or was never bound to one: no
            // proof of its end can come, and nothing moves.
            Some(h) if h.after_turn => match (&live, h.protection_id) {
                (Some((pane, _)), Some(bound))
                    if latest.as_ref().is_some_and(|p| {
                        p.id == bound
                            && p.proven_at_ms.is_none()
                            && p.run.pane_id == *pane
                            && p.run.host_open == ledger.host_open()
                    }) =>
                {
                    Some(Replaces::Waiting(h.stage_id))
                }
                // Its run's end proven as its host closed: a request joins that proof.
                (None, _) if proven(h.protection_id) => Some(Replaces::Proven(h.stage_id)),
                _ => return Ok(Step::Done(blocked())),
            },
            // A stage written before stop protection: only the person's Start retries it.
            Some(h) if h.protection_id.is_none() => return Ok(Step::Done(NOT_ELIGIBLE)),
            // Its own run's end proven: a new, explicit request may join it, blocked or not.
            Some(h) if proven(h.protection_id) => Some(Replaces::Proven(h.stage_id)),
            Some(_) => return Ok(Step::Done(blocked())),
        };
        let held = ledger.task_held(task)?;
        match live {
            Some((pane, at_rest)) => {
                // A terminal running beside a held task or a stage of its own is not this
                // request's to end.
                if held || matches!(replaces, Some(Replaces::Proven(_))) {
                    return Ok(Step::Done(NOT_ELIGIBLE));
                }
                if !at_once && !at_rest {
                    return self.stage_after_turn(r, &pane, replaces.map(Replaces::stage));
                }
                self.take_for_move(r, &pane, replaces, false)
            }
            // A start under way is not raced: its terminal is looked at once it runs.
            None if starting => Ok(Step::Done((MoveOutcome::NotEligible, Some(STARTING)))),
            // Its own stop already proven (a held task's, or a stage's nothing waits on): the
            // request joins it and commits once, under a stage of its own.
            None if held || matches!(replaces, Some(Replaces::Proven(_))) => match latest {
                Some(stop) if stop.proven_at_ms.is_some() => {
                    Ok(Step::Done(self.join_proven_stop(r, &stop.run, replaces.map(Replaces::stage))))
                }
                _ => Ok(Step::Done(NOT_ELIGIBLE)),
            },
            None => Ok(Step::Done(self.move_not_running(r, replaces))),
        }
    }

    /// `key`'s terminal as it is now.
    fn terminal_of(&self, key: PaneKey) -> Terminal {
        let now = self.uptime_ms();
        let slots = self.slots();
        let Some(slot) = slots.get(&key) else { return Terminal::default() };
        Terminal {
            live: slot.live.as_ref().map(|live| (live.pane_id.clone(), live.is_at_rest(now))),
            ending: slot.stop_guard.as_ref().map(|guard| guard.state == StopState::Ending),
            starting: slot.launching_dir.is_some(),
        }
    }

    /// The run `pane` is in `key`, as its own unrevoked grant says, while nothing ends it.
    fn live_run(&self, key: PaneKey, pane: &str) -> Option<StopRun> {
        let (token, generation) = {
            let slots = self.slots();
            let slot = slots.get(&key).filter(|slot| slot.pending_exit.is_none() && slot.stop_guard.is_none())?;
            let live = slot.live.as_ref().filter(|live| live.pane_id == pane)?;
            (live.grant.clone(), live.run_gen())
        };
        let ledger = self.board.ledger();
        let grant = ledger.run_grant_lookup(&token).ok()??;
        (grant.revoked_at_ms.is_none()
            && grant.member_id == key.member
            && grant.task_id == key.task
            && generation.is_none_or(|n| n == grant.run_gen))
        .then(|| StopRun {
            member_id: key.member,
            task_id: key.task,
            pane_id: pane.to_owned(),
            run_gen: grant.run_gen,
            host_open: ledger.host_open(),
        })
    }

    /// A move that waits for its terminal's turn to end: the ledger's request, bound to the run
    /// that is in that turn, shown as the terminal's `moving_to`, and kept across a restart. A
    /// run whose grant cannot be confirmed is not waited for.
    fn stage_after_turn(&self, r: &Request<'_>, pane: &str, expected: Option<i64>) -> Result<Step, BoardError> {
        let Some(task) = r.key.task else { return Ok(Step::Done(NOT_ELIGIBLE)) };
        let Some(run) = self.live_run(r.key, pane) else {
            return Ok(Step::Done((MoveOutcome::NotEligible, Some(RUN_UNKNOWN))));
        };
        let request = HandoffRequest {
            task_id: task,
            from_member: r.key.member,
            to_member: r.to,
            why: r.why,
            asked_by: r.by,
            run: HandoffRun::AwaitTurn(&run),
            reservation: None,
        };
        self.board.ledger().pending_handoff_stage(request, expected, None, self.board.now())?;
        self.slots().entry(r.key).or_default().move_to_backup_at_rest = Some(r.why.to_owned());
        self.announce(r.key.member);
        self.wake.notify_one();
        Ok(Step::Done((MoveOutcome::AfterTurn, None)))
    }

    /// Under the turn: takes `pane`'s run for the move. The input gate is held through the
    /// detach, and the stage, its stop protection and the grant's revocation are one change. A
    /// request that waited for this run joins the protection it is bound to.
    fn take_for_move(
        &self,
        r: &Request<'_>,
        pane: &str,
        replaces: Option<Replaces>,
        waited: bool,
    ) -> Result<Step, BoardError> {
        let Some(task) = r.key.task else { return Ok(Step::Done(NOT_ELIGIBLE)) };
        let gate = self.input_owner.gate(pane);
        let Ok(_held) = gate.try_lock() else {
            return Ok(Step::Done((MoveOutcome::NotEligible, Some(RECEIVING_INPUT))));
        };
        let ledger = self.board.ledger();
        let now = self.board.now();
        let (run, stage) = self.detach_protected(r.key, pane, |run| {
            let request = HandoffRequest {
                task_id: task,
                from_member: r.key.member,
                to_member: r.to,
                why: r.why,
                asked_by: r.by,
                run: match replaces {
                    Some(Replaces::Waiting(_)) => HandoffRun::Join(run),
                    _ => HandoffRun::Begin(run),
                },
                reservation: None,
            };
            Ok(ledger.pending_handoff_stage(request, replaces.map(Replaces::stage), None, now)?)
        })?;
        // This operation finishes its stage itself, with the turn again: an end confirmed
        // meanwhile by another look leaves it to this operation ([`Self::settle_begun`]).
        let owner = Arc::new(());
        {
            let mut slots = self.slots();
            let slot = slots.entry(r.key).or_default();
            slot.move_to_backup_at_rest = None;
            slot.manual_owner = Some((stage, Arc::downgrade(&owner)));
        }
        self.announce(r.key.member);
        Ok(Step::Stop(ManualStop {
            key: r.key,
            run,
            stage,
            to: r.to,
            by: r.by,
            why: r.why.to_owned(),
            quiet: r.quiet,
            waited,
            owner: Some(owner),
        }))
    }

    /// In a transaction: moves the task to the backup the request named, or writes nothing.
    fn commit_move(&self, r: &Request<'_>) -> Result<(), BoardError> {
        let Some(task) = r.key.task else { return Err(cf_ledger::LedgerError::StaleHandoff.into()) };
        match self.board.moved_to_backup_with(r.key.member, task, r.why, true, r.quiet)? {
            Some(backup) if backup.id == r.to => Ok(()),
            _ => Err(cf_ledger::LedgerError::StaleHandoff.into()),
        }
    }

    /// A task whose terminal does not run in this host (never started, or ended before) with
    /// no end unconfirmed and no request bound to a run: nothing of it is left to stop here.
    /// The move commits at once.
    fn move_not_running(self: &Arc<Self>, r: &Request<'_>, replaces: Option<Replaces>) -> Outcome {
        let ledger = self.board.ledger();
        let mut copy = None;
        let moved = ledger.atomic(|| -> Result<(), BoardError> {
            if replaces.is_some() {
                return Err(cf_ledger::LedgerError::StaleHandoff.into());
            }
            copy = self.active_copy(r.key);
            self.commit_move(r)
        });
        self.after_commit(r.key, r.to, moved, copy)
    }

    /// A task whose own stop is proven already: the request joins that stop under a new stage
    /// of its own, and that stage commits at once, or nothing is written.
    fn join_proven_stop(self: &Arc<Self>, r: &Request<'_>, run: &StopRun, expected: Option<i64>) -> Outcome {
        let ledger = self.board.ledger();
        let Some(task) = r.key.task else { return NOT_ELIGIBLE };
        let now = self.board.now();
        let mut copy = None;
        let moved = ledger.atomic(|| -> Result<(), BoardError> {
            let request = HandoffRequest {
                task_id: task,
                from_member: r.key.member,
                to_member: r.to,
                why: r.why,
                asked_by: r.by,
                run: HandoffRun::Join(run),
                reservation: None,
            };
            let stage = ledger.pending_handoff_stage(request, expected, None, now)?;
            ledger.pending_handoff_finish(task, stage, HandoffOutcome::Moved, None, now)?;
            copy = self.active_copy(r.key);
            self.commit_move(r)
        });
        self.after_commit(r.key, r.to, moved, copy)
    }

    /// What follows a move's commit, made or not.
    fn after_commit(
        self: &Arc<Self>,
        key: PaneKey,
        to: i64,
        moved: Result<(), BoardError>,
        copy: Option<Arc<said::Pending>>,
    ) -> Outcome {
        if let Err(err) = moved {
            tracing::info!(member_id = key.member, task_id = key.task, error = %err, "manual move not made");
            return NOT_ELIGIBLE;
        }
        // A move made, and only then: its worker's errors in a row start again.
        self.error_streaks.clear(key.member);
        if let Some(copy) = copy {
            self.copy_scheduled(vec![copy], None);
        }
        self.forget_slot(key);
        tracing::info!(from_member = key.member, to_member = to, task_id = key.task, "manual move committed");
        self.announce(key.member);
        self.announce(to);
        self.wake.notify_one();
        (MoveOutcome::Moved, None)
    }

    /// Whether `by` may still move `task` as it is now: the person; the project's current
    /// Chief; or the lead it answers to now. Never a member that left, or is no longer so.
    fn may_still_move(&self, by: Party, task: i64) -> Result<bool, BoardError> {
        let ledger = self.board.ledger();
        let Some(task) = ledger.task(task)? else { return Ok(false) };
        Ok(match by {
            Party::Person => true,
            Party::Board => false,
            Party::Member(id) => {
                let Some(member) = ledger.member(id)? else { return Ok(false) };
                if member.left || member.project_id != task.project_id {
                    return Ok(false);
                }
                match member.role {
                    MemberRole::Chief => ledger.chief(task.project_id)?.is_some_and(|chief| chief.id == id),
                    MemberRole::Lead => self.board.owner_of(&task)? == Party::Member(id),
                    _ => false,
                }
            }
        })
    }

    /// Who is not told of a move made after its turn: the person, never told of a success. A
    /// coordinator is told once, on the commit: what it was told before was no success.
    fn quiet_after_turn(&self, task: i64) -> Option<Party> {
        let task = self.board.ledger().task(task).ok().flatten()?;
        self.board.owner_of(&task).ok().filter(|owner| *owner == Party::Person)
    }

    /// With the turn held, once the run a manual move took has been waited for: its result is
    /// recorded before its guard is lifted, and then only the stage this request made finishes.
    /// Not confirmed: the stage is frozen and nothing moves. Confirmed: the move commits once,
    /// whoever asked for it still may and it is still to be made, or the stage ends and the
    /// task stays where it is.
    pub(super) fn finish_manual_stop(self: &Arc<Self>, stop: &ManualStop, gone: bool) -> Outcome {
        self.manual_owner_done(stop);
        self.stop_guard_end(stop.key, &stop.run.pane_id, stop.run.run_gen, gone);
        self.settle_manual_stop(stop, gone).unwrap_or_else(|err| {
            tracing::warn!(member_id = stop.key.member, task_id = stop.key.task, error = %err, "manual move not settled");
            NOT_ELIGIBLE
        })
    }

    /// Under the turn: `stop`'s stage, finished or let go by the operation that took its run, is
    /// that operation's no more ([`TerminalSlot::manual_owner`]). Another stage is left as it is.
    fn manual_owner_done(&self, stop: &ManualStop) {
        let Some(owner) = &stop.owner else { return };
        let mut slots = self.slots();
        let held = slots.get_mut(&stop.key).filter(|slot| {
            slot.manual_owner
                .as_ref()
                .is_some_and(|(stage, held)| *stage == stop.stage && held.ptr_eq(&Arc::downgrade(owner)))
        });
        if let Some(slot) = held {
            slot.manual_owner = None;
        }
    }

    /// Whether the operation that took `key`'s run for the stage `stage` is still to finish it.
    fn manually_owned(&self, key: PaneKey, stage: i64) -> bool {
        self.slots()
            .get(&key)
            .and_then(|slot| slot.manual_owner.as_ref())
            .is_some_and(|(owned, owner)| *owned == stage && owner.strong_count() > 0)
    }

    fn settle_manual_stop(self: &Arc<Self>, stop: &ManualStop, gone: bool) -> Result<Outcome, BoardError> {
        let ledger = self.board.ledger();
        let Some(task) = stop.key.task else { return Ok(NOT_ELIGIBLE) };
        // A late result proves its run. Only the stage bound to that run may finish on it.
        let Some(proof) = ledger.stop_protection(&stop.run)? else { return Ok(NOT_ELIGIBLE) };
        if !ledger.pending_handoff_get(task)?.is_some_and(|h| stop.owns(&h, &proof)) {
            return Ok(NOT_ELIGIBLE);
        }
        // Not proven, it is kept, frozen, with its guard: nothing moves, starts or is replayed
        // until the person's explicit recovery after a confirmed end.
        let proven = gone && proof.proven_at_ms.is_some() && !ledger.stop_unproven(stop.key.member, stop.key.task)?;
        let closing = self.closing.load(std::sync::atomic::Ordering::SeqCst);
        if proven && closing && stop.waited {
            // Its end is proven and recorded, but the move is not made as the host closes. The
            // next host opens its ledger with every begun stage frozen, this one too, for an
            // explicit recovery; only a request still waiting on its proven run is made there.
            return Ok(NOT_ELIGIBLE);
        }
        let now = self.board.now();
        let mut copy = None;
        // Its end is proven: the move is made once, whoever asked for it still may, or the stage
        // is over, and the task stays with its worker.
        let commit = || -> Result<bool, BoardError> {
            if closing {
                return Err(refused("the host is closing"));
            }
            if !self.may_still_move(stop.by, task).unwrap_or(false) {
                return Err(refused("who asked for the move may no longer ask for it"));
            }
            ledger.pending_handoff_finish(task, stop.stage, HandoffOutcome::Moved, None, now)?;
            copy = self.active_copy(stop.key);
            self.commit_move(&stop.request())?;
            Ok(true)
        };
        let held = || {
            self.tell_blocked(stop.key, stop.to, &stop.why);
            Ok(())
        };
        if self.finish_stage(task, stop.stage, proven, commit, held)? {
            return Ok(self.after_commit(stop.key, stop.to, Ok(()), copy));
        }
        Ok(if proven { NOT_ELIGIBLE } else { blocked() })
    }

    /// A move held for an end that is not confirmed: its worker's owner and the person are told
    /// why, and its terminal says so.
    fn tell_blocked(&self, key: PaneKey, to: i64, why: &str) {
        let Some(task) = key.task else { return };
        let backup = self.board.ledger().member(to).ok().flatten().map_or_else(String::new, |b| b.name);
        warn_err("failover_blocked_notice", self.board.failover_blocked_notice(key.member, task, &backup, why));
        if let Some(slot) = self.slots().get_mut(&key) {
            slot.told_unread = true;
            slot.start_error =
                Some(format!("its move to {backup} is held: its terminal could not be confirmed stopped"));
            slot.ended_unread = false;
            slot.move_to_backup_at_rest = None;
        }
        tracing::warn!(member_id = key.member, task_id = task, "manual move blocked: stop not confirmed");
        self.announce(key.member);
    }

    /// A request "After turn" whose run cannot be proven ended any more is frozen, blocked.
    fn block_waiting(&self, h: &PendingHandoff) {
        let key = PaneKey { member: h.from_member, task: Some(h.task_id) };
        match self.board.ledger().pending_after_turn_block(h.task_id, h.stage_id) {
            Ok(()) => self.tell_blocked(key, h.to_member, &h.why),
            Err(err) => tracing::warn!(task_id = h.task_id, error = %err, "waiting manual move not blocked"),
        }
    }

    /// The request "After turn" of `key`'s, if one waits.
    fn waiting_request(&self, key: PaneKey) -> Option<PendingHandoff> {
        let task = key.task?;
        let h = self.board.ledger().pending_handoff_get(task).ok().flatten()?;
        (h.after_turn && !h.blocked && h.from_member == key.member).then_some(h)
    }

    /// Under the turn, before anything lets `pane_id` go (its grant revoked, its pane detached
    /// or ended, its handle dropped): where a manual request "After turn" waits for that very
    /// run, its stop begins now on the request's own protection. Its guard is set, its handle
    /// pinned for the whole-tree wait, and the request staged as that run's stop; what follows
    /// ends that run alone and records its positive result before the guard is lifted. A
    /// request bound to another run, or to none, or whose handle is no longer held, cannot be
    /// proven any more: it is blocked.
    pub(super) fn pin_bound_run(&self, key: PaneKey, pane_id: &str) -> Option<ManualStop> {
        // The host's own close has pinned each such run already ([`Self::pin_bound_runs`]).
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        self.pin_run(key, pane_id, true)
    }

    /// [`Self::pin_bound_run`]; where `begin` is false (the host's close), the request is left
    /// waiting, bound to that run: the next host makes it on that run's proof, or blocks it.
    fn pin_run(&self, key: PaneKey, pane_id: &str, begin: bool) -> Option<ManualStop> {
        let h = self.waiting_request(key)?;
        let ledger = self.board.ledger();
        let bound = h.protection_id.and_then(|id| {
            ledger.latest_stop(key.member, key.task).ok().flatten().filter(|p| {
                p.id == id
                    && p.proven_at_ms.is_none()
                    && p.run.pane_id == pane_id
                    && p.run.host_open == ledger.host_open()
            })
        });
        let (Some(StopProtection { id, run, .. }), Some(pane)) = (bound, self.panes.get(pane_id)) else {
            self.block_waiting(&h);
            return None;
        };
        {
            let mut slots = self.slots();
            let slot = slots.entry(key).or_default();
            if slot.stop_guard.as_ref().is_some_and(|guard| guard.pane_id != pane_id || guard.run_gen != run.run_gen) {
                drop(slots);
                self.block_waiting(&h);
                return None;
            }
            if slot.stop_guard.is_none() {
                Self::stop_guard_begin(slot, pane_id, run.run_gen);
            }
            slot.guarded_tree.get_or_insert_with(|| Arc::new(GuardedTree { pane, result: Mutex::new(None) }));
            slot.protected_run.get_or_insert_with(|| run.clone());
            slot.move_to_backup_at_rest = None;
        }
        if begin && !matches!(ledger.protect_stop(&run), Ok(begun) if begun == id) {
            self.block_waiting(&h);
        }
        tracing::info!(member_id = key.member, task_id = key.task, pane_id, "waiting manual move's run taken");
        self.announce(key.member);
        Some(ManualStop::of(&h, run, self.quiet_after_turn(h.task_id)))
    }

    /// Under the turn: [`Self::pin_bound_run`] for each running terminal of `member` that a
    /// waiting manual request is bound to; where `None`, as the host closes, every member's,
    /// each request left waiting for the next host ([`Self::pin_run`]).
    pub(super) fn pin_bound_runs(&self, member: Option<i64>) -> Vec<ManualStop> {
        let running: Vec<(PaneKey, String)> = self
            .slots()
            .iter()
            .filter(|(key, _)| key.task.is_some() && member.is_none_or(|m| key.member == m))
            .filter_map(|(key, slot)| Some((*key, slot.live.as_ref()?.pane_id.clone())))
            .collect();
        let begin = member.is_some();
        running.into_iter().filter_map(|(key, pane)| self.pin_run(key, &pane, begin)).collect()
    }

    /// Off the turn, as the watcher of `pane_id` begins its whole-tree wait: the manual stop that
    /// run's own exit pinned ([`Self::pin_bound_run`]), where that is what the wait is for. That
    /// wait is the only one for such a run, and its result is said by nothing else. A run another
    /// stop took (a Stop, a Close, an automatic move, a lost link, a change at rest) was detached
    /// by that stop before any exit of it was taken, and its result is that stop's to say.
    pub(super) fn exit_pinned_stop(&self, pane_id: &str) -> Option<ManualStop> {
        let (key, run) = self.slots().iter().find_map(|(key, slot)| {
            let guard = slot.stop_guard.as_ref().filter(|g| g.pane_id == pane_id && g.state == StopState::Ending)?;
            let run =
                slot.protected_run.as_ref().filter(|run| run.pane_id == pane_id && run.run_gen == guard.run_gen)?;
            let exit_taken = slot.live.is_none() && slot.ended_pane.as_deref() == Some(pane_id);
            exit_taken.then(|| (*key, run.clone()))
        })?;
        let task = key.task?;
        let ledger = self.board.ledger();
        let proof = ledger.stop_protection(&run).ok()??;
        let h = ledger.pending_handoff_get(task).ok()??;
        let begun = h.from_member == key.member && h.asked_by != Party::Board && proof.proven_at_ms.is_none();
        let stop = ManualStop::of(&h, run, None);
        (begun && stop.owns(&h, &proof)).then_some(stop)
    }

    /// The pinned handle of `key`'s run that its own exit pinned for a manual move
    /// ([`Self::exit_pinned_stop`]), while that end is still awaited.
    pub(super) fn exit_pinned_handle(&self, key: PaneKey, pane_id: &str) -> Option<Arc<PaneHandle>> {
        self.exit_pinned_stop(pane_id).filter(|stop| stop.key == key)?;
        let slots = self.slots();
        let tree = slots.get(&key)?.guarded_tree.as_ref().filter(|tree| tree.pane.pane_id() == pane_id)?;
        Some(Arc::clone(&tree.pane))
    }

    /// With the turn held, once that wait did not confirm the end: said once, as a Stop's result
    /// is ([`Self::finish_manual_stop`]). The guard is kept, not confirmed, and the stage the exit
    /// began is frozen, blocked, with its one notice. An end proven meanwhile, and a guard, run or
    /// stage other than this one, are left as they are.
    pub(super) fn exit_stop_unconfirmed(&self, stop: &ManualStop) {
        self.stop_guard_end(stop.key, &stop.run.pane_id, stop.run.run_gen, false);
        let Some(task) = stop.key.task else { return };
        let ledger = self.board.ledger();
        let Ok(Some(proof)) = ledger.stop_protection(&stop.run) else { return };
        if proof.proven_at_ms.is_some()
            || !ledger.pending_handoff_get(task).ok().flatten().is_some_and(|h| stop.owns(&h, &proof))
        {
            return;
        }
        let held = || {
            self.tell_blocked(stop.key, stop.to, &stop.why);
            Ok(())
        };
        if let Err(err) = self.finish_stage(task, stop.stage, false, || Ok(false), held) {
            tracing::warn!(task_id = task, error = %err, "manual stage not blocked");
        }
    }

    /// Under the turn, as anything not named in [`Self::pin_bound_run`] lets `pane_id` go: a
    /// request still waiting for that run can no longer be proven, and is blocked.
    pub(super) fn bound_run_let_go(&self, key: PaneKey) {
        let Some(h) = self.waiting_request(key) else { return };
        // Pinned as the host closes: that run's own end decides.
        let pinned = self.slots().get(&key).and_then(|slot| slot.protected_run.clone());
        let bound = self.board.ledger().latest_stop(key.member, key.task).ok().flatten();
        if pinned.is_some_and(|run| bound.is_some_and(|p| Some(p.id) == h.protection_id && p.run == run)) {
            return;
        }
        self.block_waiting(&h);
    }

    /// Under the turn, before a person's Stop, a member's removal or a project's Close revokes
    /// `member`'s grants: its runs that requests wait for, taken.
    pub(super) fn pin_bound_ends(&self, ends: &mut BoundEnds, member: i64) {
        ends.members.push(member);
        ends.stops.extend(self.pin_bound_runs(Some(member)));
    }

    /// Under the turn, as a Stop, a removal or a Close ends `key`'s terminal, `pane_id` the run
    /// it takes there: whether that run is one [`Self::pin_bound_ends`] took in this very call,
    /// its stop begun on the protection of the waiting move bound to it. Nothing of its end is
    /// known under the turn: it is ended alone off it ([`Self::end_bound_runs`]), and its result
    /// is said with the call's answer ([`Self::finish_bound_ends`]). Only such a run is pinned
    /// with its pane still in its slot; every other stop takes the pane as it is pinned.
    pub(super) fn bound_end_owed(&self, key: PaneKey, pane_id: &str) -> bool {
        let Some(task) = key.task else { return false };
        let run = {
            let slots = self.slots();
            let Some(slot) = slots.get(&key) else { return false };
            let Some(guard) = slot.stop_guard.as_ref().filter(|g| g.pane_id == pane_id && g.state == StopState::Ending)
            else {
                return false;
            };
            match slot.protected_run.as_ref().filter(|run| run.pane_id == pane_id && run.run_gen == guard.run_gen) {
                Some(run) => run.clone(),
                None => return false,
            }
        };
        let ledger = self.board.ledger();
        let Ok(Some(proof)) = ledger.stop_protection(&run) else { return false };
        matches!(ledger.pending_handoff_get(task), Ok(Some(h))
            if h.from_member == key.member && h.protection_id == Some(proof.id) && !h.after_turn)
    }

    /// Off the turn: each run [`Self::pin_bound_ends`] took, that run alone, ended and waited for.
    pub(super) fn end_bound_runs(&self, ends: &BoundEnds) -> Vec<bool> {
        ends.stops.iter().map(|stop| self.end_protected_run(&stop.run)).collect()
    }

    /// With the turn again: each run's result recorded and its move settled once. The call's own
    /// answer of whether everything it ended is gone left those runs to them
    /// ([`Self::bound_end_owed`]): it is said again with what they resolve, each run's own end
    /// and its terminal as that end leaves it, and nothing else. An end the call did not see,
    /// another execution's included, stays as the call said it.
    pub(super) fn finish_bound_ends(self: &Arc<Self>, ends: BoundEnds, gone: &[bool], reply: Option<&mut BoardReply>) {
        for (stop, gone) in ends.stops.iter().zip(gone) {
            self.finish_manual_stop(stop, *gone);
        }
        let all = gone.iter().all(|gone| *gone)
            && ends.stops.iter().all(|stop| self.start_blocked(stop.key).is_none())
            && ends.members.iter().all(|member| self.nothing_left_of(*member));
        if let Some(BoardReply::MemberStopped { all_ended, .. } | BoardReply::ProjectClosed { all_ended, .. }) = reply {
            *all_ended &= all;
        }
    }

    /// Whether nothing of `member`'s is left that the board is to end or awaits the end of.
    fn nothing_left_of(&self, member: i64) -> bool {
        let programs = {
            let programs = self.programs();
            programs.known.iter().any(|known| known.member_id == member)
                || programs.unknown.iter().any(|(of, _)| *of == member)
        };
        !programs && !self.slots().iter().any(|(key, slot)| key.member == member && slot.stop_guard.is_some())
    }

    /// Each pass, before any ordinary start (`QM-05`): every manual move still to settle, as the
    /// ledger keeps it. A request whose terminal is at rest is taken through the same stop as a
    /// move at once; one still in its turn waits; one whose run is gone unproven is blocked. A
    /// stop whose run's end is proven is made once; one not proven is blocked.
    pub(super) fn after_turn_moves(self: &Arc<Self>) {
        let unsettled = match self.board.ledger().manual_moves_unsettled() {
            Ok(unsettled) => unsettled,
            Err(err) => {
                tracing::warn!(error = %err, "manual moves to settle not read");
                return;
            }
        };
        // What holds a terminal's other work back is the ledger's waiting request alone.
        for (key, slot) in self.slots().iter_mut() {
            if slot.move_to_backup_at_rest.is_some()
                && !unsettled.iter().any(|h| h.after_turn && key.member == h.from_member && key.task == Some(h.task_id))
            {
                slot.move_to_backup_at_rest = None;
            }
        }
        for handoff in unsettled {
            if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            if handoff.after_turn {
                self.after_turn_move(&handoff);
            } else {
                self.settle_begun(&handoff);
            }
        }
    }

    /// The turn, where it is free now.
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

    fn after_turn_move(self: &Arc<Self>, h: &PendingHandoff) {
        let key = PaneKey { member: h.from_member, task: Some(h.task_id) };
        let in_turn = |rt: &Self| {
            let busy = rt.terminal_of(key).live.is_some_and(|(_, at_rest)| !at_rest);
            if busy {
                // Still in its turn: the move holds the terminal's other work back meanwhile.
                rt.slots().entry(key).or_default().move_to_backup_at_rest.get_or_insert_with(|| h.why.clone());
            }
            busy
        };
        if in_turn(self) {
            return;
        }
        let Some(turn) = self.turn_if_free() else { return };
        // Looked at again under the turn: still this request, and its terminal as it is now.
        let ledger = self.board.ledger();
        if !matches!(ledger.pending_handoff_get(h.task_id), Ok(Some(now)) if now == *h) {
            return;
        }
        let Terminal { live, ending, starting } = self.terminal_of(key);
        // Another stop, or a start, of this terminal under way comes first.
        if ending == Some(true) || (live.is_none() && starting) || in_turn(self) {
            return;
        }
        // A read that fails decides nothing: the request waits, bound to its run, for a later
        // pass. Only a binding read and found missing, or another run's, blocks it below.
        let Ok(latest) = ledger.latest_stop(key.member, key.task) else { return };
        let bound = h.protection_id.and_then(|id| latest.filter(|p| p.id == id));
        let pane = match (live, bound) {
            // Its run's end proven as its host closed, in order: the move is made now, once,
            // whoever asked for it still may.
            (None, Some(proof)) if proof.proven_at_ms.is_some() => {
                self.make_proven_waiting(h, proof);
                return;
            }
            (Some((pane, _)), Some(bound))
                if bound.proven_at_ms.is_none()
                    && bound.run.pane_id == pane
                    && bound.run.host_open == ledger.host_open() =>
            {
                pane
            }
            // Gone with no stop of the board's, bound in a host before this one, or never bound:
            // no proof of its end can come. Nothing moves or starts until an explicit recovery.
            _ => {
                self.block_waiting(h);
                return;
            }
        };
        // Whoever asked may still ask, and the move is still to be made: or the request is
        // over, with nothing stopped, and the terminal goes on as it is. A read that fails
        // decides nothing: the request waits, bound to that run, for a later pass.
        let eligible = match ending {
            Some(_) => false,
            None => {
                let Ok(eligible) = self.after_turn_eligible(h) else { return };
                eligible
            }
        };
        if !eligible {
            self.withdraw_after_turn(h);
            return;
        }
        let r = Request { key, to: h.to_member, by: h.asked_by, why: &h.why, quiet: self.quiet_after_turn(h.task_id) };
        match self.take_for_move(&r, &pane, Some(Replaces::Waiting(h.stage_id)), true) {
            Ok(Step::Stop(stop)) => {
                drop(turn);
                let gone = self.end_protected_run(&stop.run);
                let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                self.finish_manual_stop(&stop, gone);
            }
            // Its input is in use: the request waits, and is looked at on the next pass.
            Ok(Step::Done(_)) => self.turn_contended.store(true, std::sync::atomic::Ordering::Release),
            // Its run could not be taken as it is now (its exit is being looked at, or its grant
            // is no longer the one bound): the request waits, bound to that run. Whatever ends
            // that run begins its stop; a later pass at rest takes it.
            Err(err) => {
                tracing::info!(member_id = key.member, task_id = key.task, error = %err, "waiting manual move not taken yet");
            }
        }
    }

    /// Under the turn: a waiting request whose run's end is proven, made once on that proof.
    fn make_proven_waiting(self: &Arc<Self>, h: &PendingHandoff, proof: StopProtection) {
        if let Err(err) = self.board.ledger().pending_after_turn_begin(h.task_id, h.stage_id) {
            tracing::warn!(task_id = h.task_id, error = %err, "proven manual move not begun");
            return;
        }
        let stop = ManualStop::of(h, proof.run, self.quiet_after_turn(h.task_id));
        if let Err(err) = self.settle_manual_stop(&stop, true) {
            tracing::warn!(task_id = h.task_id, error = %err, "proven manual move not settled");
        }
    }

    /// A stage a person or a member asked for whose run something else began to end: once that
    /// end is confirmed, made once, whoever may still ask for it; not confirmed, blocked. A stage
    /// whose own operation is still to finish it is that operation's ([`Self::manually_owned`]).
    fn settle_begun(self: &Arc<Self>, h: &PendingHandoff) {
        let key = PaneKey { member: h.from_member, task: Some(h.task_id) };
        if self.terminal_of(key).ending == Some(true) {
            return;
        }
        let Some(_turn) = self.turn_if_free() else { return };
        let ledger = self.board.ledger();
        if !matches!(ledger.pending_handoff_get(h.task_id), Ok(Some(now)) if now == *h) {
            return;
        }
        // The operation that took this run finishes its stage itself, with the turn again, and
        // replies with what it did: an end another look confirmed meanwhile is left to it.
        if self.manually_owned(key, h.stage_id) {
            return;
        }
        let Terminal { live, ending, .. } = self.terminal_of(key);
        if ending == Some(true) || live.is_some() {
            return;
        }
        // A read that fails decides nothing: the stage stays as it is, for a later pass. Only a
        // stop read and found missing, or another run's, blocks it.
        let Ok(latest) = ledger.latest_stop(key.member, key.task) else { return };
        let Some(proof) = latest.filter(|p| Some(p.id) == h.protection_id) else {
            match ledger.pending_handoff_finish(h.task_id, h.stage_id, HandoffOutcome::Blocked, None, self.board.now())
            {
                Ok(()) => self.tell_blocked(key, h.to_member, &h.why),
                Err(err) => tracing::warn!(task_id = h.task_id, error = %err, "manual stage not blocked"),
            }
            return;
        };
        let gone = ending.is_none() && proof.proven_at_ms.is_some();
        let stop = ManualStop::of(h, proof.run, self.quiet_after_turn(h.task_id));
        if let Err(err) = self.settle_manual_stop(&stop, gone) {
            tracing::warn!(task_id = h.task_id, error = %err, "manual stage not settled");
        }
    }

    /// Whether the request `h`, its turn over, may be made now: whoever asked may still ask, its
    /// task is not held, and its target is still the worker's backup, free to take it.
    fn after_turn_eligible(&self, h: &PendingHandoff) -> Result<bool, BoardError> {
        Ok(self.may_still_move(h.asked_by, h.task_id)?
            && !self.board.ledger().task_held(h.task_id)?
            && self.board.failover_candidate(h.from_member, h.task_id, true)?.is_some_and(|b| b.id == h.to_member))
    }

    /// A request that waited for its terminal's turn and may not be made when it ends: it is
    /// over, with nothing moved, its binding withdrawn, and the terminal goes on as it is. A read
    /// that fails changes nothing: a later pass looks again.
    fn withdraw_after_turn(&self, h: &PendingHandoff) {
        let ledger = self.board.ledger();
        let ended = ledger.atomic(|| -> Result<(), BoardError> {
            if ledger.pending_handoff_get(h.task_id)?.as_ref() == Some(h) {
                ledger.pending_handoff_discard(h.task_id, h.stage_id)?;
            }
            Ok(())
        });
        if let Err(err) = ended {
            tracing::warn!(task_id = h.task_id, error = %err, "waiting manual move not withdrawn");
            return;
        }
        let key = PaneKey { member: h.from_member, task: Some(h.task_id) };
        if let Some(slot) = self.slots().get_mut(&key) {
            slot.move_to_backup_at_rest = None;
        }
        tracing::info!(member_id = h.from_member, task_id = h.task_id, "manual move after its turn not eligible");
        self.announce(h.from_member);
    }
}
