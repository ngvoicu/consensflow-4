//! Carries out a board call, from the pass it comes with to its reply. [`BoardRuntime::dispatch_raw`]
//! is the whole way, a stage after another, and each stage's order is part of what it promises:
//!
//! 1. who calls, and whether it may (`access`);
//! 2. the reply kept for the same call made before (`receipts`);
//! 3. what must be read of harnesses and disk, before the board's turn is taken;
//! 4. the turn: all of it that could have changed is looked at again, and the `op_id` claimed;
//! 5. the change and its receipt: in one transaction, or with the terminals it ends (`commit`);
//! 6. what may follow only from a change that is saved, and then the turn let go.
//!
//! What a call does is in the module of its kind, found by [`BoardRuntime::execute`] and
//! [`BoardRuntime::in_project`].

use super::*;
use crate::desktop::board_bridge::desktop_needs_peer_pid;
use cf_proto::{AudienceCheck, BoardCallEffect, CallAudience, Callers, HostErrorCode as Code, ReceiptScope};
use held_assignment::ReceiptKey;
use member_link::route;

mod access;
mod commit;
mod consensus_routines;
mod history;
mod inbox;
mod kind;
mod messages;
mod projects;
mod receipts;
mod sessions;
mod settings;
mod specs_memory;
mod tasks;
mod team;

use access::{check_audience, LegacyRun, BLIND_DENIED};
use inbox::InboxRead;
use kind::{is_explicit_task_read, is_guarded, is_memory_call, Announces, CallKind, Rearms};
#[cfg(test)]
pub(super) use receipts::{caller_scope, request_digest};
use sessions::SessionLook;

/// The board's turn, where the call holds it: let go for a wait, and taken again
/// ([`BoardRuntime::off_turn`]).
type Turn<'a> = Option<std::sync::MutexGuard<'a, ()>>;

/// A call as it came: over which line, and with what beside the call itself.
#[derive(Clone, Copy)]
struct Request<'a> {
    /// The member whose dedicated socket it came over.
    bound: Option<&'a BoundMember>,
    pass: Option<&'a str>,
    project: Option<&'a str>,
    session: Option<&'a str>,
    op_id: Option<&'a str>,
}

impl Request<'_> {
    /// That the dedicated socket it came over, if any, is still its terminal's.
    fn check_line(&self, rt: &BoardRuntime) -> Result<(), BoardError> {
        self.bound.map_or(Ok(()), |scope| rt.check_member_line(scope, self.pass).map_err(route))
    }
}

/// What a call needs of harnesses and disk, read before the turn is taken.
struct Prepared {
    /// The models its harnesses list.
    prefetched: HashMap<String, cf_proto::ModelListing>,
    /// What is on disk of the conversations its terminals would take up.
    pre_convs: HashMap<PaneKey, lifecycle::ConvCheck>,
    /// The specs a thread begun as a fork goes on with.
    specs_of_source: Option<String>,
    imports: external_sessions::Imports,
    session: SessionLook,
    /// A pre-turn refusal, held until the receipt is looked at again under `self.turn`: the first
    /// try of the same call may hold the turn still.
    refused: Option<BoardError>,
}

/// A call let through, as it is carried out: all of it but the call itself.
struct Running<'a> {
    request: Request<'a>,
    kind: CallKind,
    caller: Caller,
    legacy: Option<LegacyRun>,
    receipt: Option<ReceiptKey>,
    prepared: Prepared,
}

/// A call about one project, as its handler is given it.
struct OnProject<'a> {
    caller: &'a Caller,
    pass: Option<&'a str>,
    project: &'a Project,
    prepared: &'a Prepared,
}

fn terminal_gone(member: &Member) -> BoardError {
    refused(format!("{}'s terminal is gone: what was asked from it is not carried out", member.name))
}

/// Agents reach the desktop only through `call_for_desktop`, which holds the caller's OS-verified peer
/// PID. No call on this path has one (`BCU-09`).
fn desktop_refused(request: &Request<'_>) -> BoardError {
    if request.bound.is_none() {
        return desktop_needs_peer_pid();
    }
    BoardError::NotAllowed(
        "desktop tools are isolated from the member MCP connection; use the local cf4 desktop CLI".to_owned(),
    )
}

/// A call the router gave to handlers that do not know it: a mistake of the board's own.
fn misrouted(handlers: &str) -> BoardError {
    refused(format!("unexpected call routed to {handlers} handler"))
}

/// `reply` as `caller` may be given it: a task's `checks` only in a read of the task itself.
fn shown_to(caller: &Caller, reply: BoardReply, explicit_task_read: bool) -> BoardReply {
    let mut reply = views::scope_reply(caller, reply);
    if !explicit_task_read || !views::may_see_checks(caller) {
        views::strip_checks_from_reply(&mut reply);
    }
    reply
}

/// Changes published only after the ledger commits.
#[derive(Default)]
pub(super) struct Changes {
    /// An immediate person Switch (`MemberSwitch` / `MemberSwitchNow`) detached under the
    /// turn whose outgoing terminal is stopped and synced off-turn before committing (`SW-01`).
    person_switch: Option<Box<lifecycle::TakenPersonSwitch>>,
    /// A pending person Switch committed by `MemberStart` when `slot.live.is_none()`,
    /// completed off the board turn.
    start_person_switch: Option<Box<lifecycle::TakenPersonSwitch>>,
    quota_retries: Vec<cf_ledger::RetryAttempt>,
    /// Members changed to another harness, each with its tasks that begin a new conversation there
    /// ([`BoardRuntime::relaunch_moved`]).
    moved_tasks: Vec<(i64, Vec<i64>)>,
    /// Members taken off with their slot ([`BoardRuntime::clear_after_removal`]).
    pub(super) removed: Vec<i64>,
    /// Members whose terminals that failed to start may be tried again.
    pub(super) rearmed: HashSet<i64>,
    /// A `task assign` of a task held for a usage or credit limit, given on through the hold's
    /// own stop (`QM-05`): one that waits for that stop is finished with the turn again.
    held: Option<super::held_assignment::HeldAsk>,
    /// A `task assign` of a proven-exhausted, unread `Queued` task (`BCC-01`): a live terminal
    /// detached behind `StopGuard` is awaited off the turn and finished with the turn again.
    exhausted: Option<super::exhausted_assignment::ExhaustedAsk>,
    /// `EndUnconfirmed` protected runs (standing seats and blocked `BCC-01` stages) collected by
    /// `MemberStop` or `ProjectClose` to be re-probed off-turn (`BLKR-1`, `BCC-01`).
    unconfirmed_recheck: Option<lifecycle::UnconfirmedRecheck>,
    /// The files that hold the role brief of each standing member whose rules this call changed, as
    /// they are to be.
    role_files: Vec<cf_harness::LaunchFile>,
    /// What the session that called holds of its role brief with this reply.
    acked: Option<AckedRevisions>,
    inbox: Option<InboxRead>,
    /// The terminal that gains an unread draft once its approval is saved.
    approved_for: Option<PaneKey>,
    /// The Chief, Counsel or Coordinator hired into this project, whose terminal starts once that is
    /// committed.
    hired: Option<(Project, String)>,
    /// A thread begun, with its team, whose standing members start once it is committed.
    new_thread: Option<(Project, Vec<Member>)>,
    /// The session the call named lets what waits for its terminal be told to it now.
    woke_proof: bool,
    /// The projects whose change is announced only once it is committed with its receipt: a
    /// question dismissed, a Counsel's draft revised, the Default Team saved, or a spec changed in another
    /// thread that shares it.
    pub(super) touched_after_commit: Vec<Project>,
    /// The other threads that show what the call changed of the memory and specs they share
    /// ([`BoardRuntime::others_shown`]). Their windows alone are told, once it is committed.
    shown_elsewhere: Vec<Project>,
    /// Desktop revocations fenced under `self.turn` whose worker exit confirmation runs off-turn
    /// (`BCU-09`).
    desktop_revocations: Vec<crate::lease::DesktopRevocation>,
}

impl BoardRuntime {
    pub fn handle(
        self: &Arc<Self>,
        pass: Option<&str>,
        project: Option<&str>,
        session: Option<&str>,
        op_id: Option<&str>,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        self.dispatch(Request { bound: None, pass, project, session, op_id }, call)
    }

    /// Only the dedicated socket calls here, after Ready. Even a missing grant
    /// on the new frame must go through the bound check before waiting.
    pub(crate) fn handle_member(
        self: &Arc<Self>,
        scope: &BoundMember,
        pass: Option<&str>,
        project: Option<&str>,
        session: Option<&str>,
        op_id: Option<&str>,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        self.check_member_line(scope, pass).map_err(route)?;
        self.dispatch(Request { bound: Some(scope), pass, project, session, op_id }, call)
    }

    fn dispatch(self: &Arc<Self>, request: Request<'_>, call: BoardCall) -> Result<BoardReply, BoardError> {
        let explicit_task_read = is_explicit_task_read(&call);
        let (caller, reply) = self.dispatch_raw(request, call)?;
        let mut reply = shown_to(&caller, reply, explicit_task_read);
        if self.calls_from_a_blind_task(&caller) {
            views::mask_blind_reply(&mut reply);
        }
        Ok(reply)
    }

    /// The hook that gives a session its role can run while its terminal is still being launched, with
    /// the board's turn held, before its pane is in its slot: it waits for that, or what it hands on
    /// would be taken for nobody's.
    fn wait_for_its_pane(&self, caller: &Caller, request: &Request<'_>, call: &BoardCall) {
        let (Caller::Member(member), BoardCall::TeamNews { starts: true, .. }) = (caller, call) else { return };
        let key = self.key_of_caller(member);
        let installed = |live: &LivePane| Some(live.grant.as_str()) == request.pass;
        if !self.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some_and(installed) {
            drop(self.lock_turn());
        }
    }

    fn lock_turn(&self) -> std::sync::MutexGuard<'_, ()> {
        self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Every stage of a call, in order (see the module). Gives who made it with its reply.
    fn dispatch_raw(
        self: &Arc<Self>,
        request: Request<'_>,
        call: BoardCall,
    ) -> Result<(Caller, BoardReply), BoardError> {
        let kind = CallKind::of(&call);
        let policy = call.policy();

        // Who calls, and whether it may. A dedicated socket never uses the legacy caller lookup
        // (including its person fallback). Serialize even a fast retry with Ready, replacement and
        // retirement. A plain terminal can also call during launch, before installation: wait for
        // that turn before pinning the pane its Ask or Inbox came from. And a standing hire commits
        // its receipt with the member, then updates it with the launch result before releasing the
        // turn: even fast replay must wait for that update.
        let hire_receipt = kind.standing_hire.is_some() && request.op_id.is_some();
        let auth = (request.bound.is_some() || kind.guarded && request.pass.is_some() || hire_receipt)
            .then(|| self.lock_turn());
        let (mut caller, run_gen) = self.authenticate(&request)?;
        self.note_call_from(&caller, request.pass, &call);
        if auth.is_none() {
            self.wait_for_its_pane(&caller, &request, &call);
        }
        // Refuse owner-only reads before inspecting or recording a member's session.
        check_audience(policy.audience, &caller, AudienceCheck::BeforeSession)?;
        self.check_imported_session(&caller, request.session)?;
        let legacy = self.pin_legacy_run(&request, &caller, &call)?;
        // Persisted `--blind` (`B2`): authorize from the authenticated terminal's persisted task
        // BEFORE receipt lookup/replay, model/conversation prefetch, or any task/message lookup.
        let _ = self.authorize_blind_call(&caller, &call)?;
        // Refuse the rest before recording a session, and leave failed terminal starts alone.
        check_audience(policy.audience, &caller, AudienceCheck::AfterBlindGate)?;
        match call {
            BoardCall::BrowserRun { .. } | BoardCall::BrowserDiagnose { .. } => {
                let reply = self.browse_off_turn(&request, &caller, run_gen, auth, call)?;
                return Ok((caller, reply));
            }
            BoardCall::DesktopRun { .. } | BoardCall::DesktopStatus | BoardCall::DesktopDone => {
                return Err(desktop_refused(&request));
            }
            _ => {}
        }

        // The reply kept for the same call. Fast-path replay before any pre-turn checks (e.g. a
        // retried `TaskAccept` whose task is already finished).
        let skips_session = is_memory_call(&call) || self.calls_from_a_blind_task(&caller);
        let mut receipt = self.receipt_key_for(&caller, request.project, request.op_id, &call);
        if let Some(reply) = self.replay(&request, legacy.as_ref(), receipt.as_ref())? {
            return Ok((caller, reply));
        }
        drop(auth);

        let mut prepared = self.prepare(&request, &caller, &call, skips_session, receipt.is_some())?;

        // A look can probe a harness or read history. Keep that work off the turn,
        // then validate its result before returning it or adopting its session.
        let mut turn: Turn<'_> = (!kind.looks).then(|| self.lock_turn());
        if let Some(scope) = request.bound {
            // Only a mutation keeps the lock through execution. Session probes
            // may have waited while this connection or its pane was replaced.
            let _look = kind.looks.then(|| self.lock_turn());
            caller = Caller::Member(self.bound_caller(scope, request.pass)?);
        }
        // Re-enforce persisted `--blind` (`B2`) under `self.turn` after re-validating `caller`
        // and BEFORE any second receipt replay or ledger mutation.
        let _ = self.authorize_blind_call(&caller, &call)?;
        // A person's move of a held or exhausted task can wait off the turn for a verified stop.
        let (held_ask, exhausted_ask) = match &call {
            BoardCall::TaskAssign { task_id, .. } => {
                let held = self.held_to_give(&caller, request.project, task_id);
                (held, !held && self.queued_to_reassign(&caller, request.project, task_id))
            }
            _ => (false, false),
        };
        if !kind.looks {
            // Recompute incarnation-bound receipt key under `self.turn` so a project removed &
            // recreated while waiting on `self.turn` never matches a stale incarnation.
            if policy.receipt_scope == ReceiptScope::ProjectIncarnation {
                receipt = self.receipt_key_for(&caller, request.project, request.op_id, &call);
            }
            if let Some(reply) = self.replay(&request, legacy.as_ref(), receipt.as_ref())? {
                return Ok((caller, reply));
            }
        }
        // Its `op_id` is this call's until its receipt is saved, through any wait off the turn:
        // claimed here alone, with the turn held and no receipt saved (`claim_op`). Declared
        // after `turn`, so that every return gives it up before the turn.
        let claim = receipt.as_ref().map(|(scope, id, digest)| self.claim_op(scope, id, digest)).transpose()?;
        if let Some(err) = prepared.refused.take() {
            return Err(err);
        }
        if !kind.looks {
            self.reprobe_unconfirmed_before_call(&mut turn, &caller, request.project, &call);
        }

        // Inbox can itself be the first call at an open prompt. Close it before taking
        // the replay snapshot below. Execution rechecks the line after any ledger wait.
        request.check_line(self)?;
        self.note_turn_by_hook(&caller, request.pass, request.session, &call);

        // The change, with its receipt.
        let mut changes = Changes::default();
        if let (Caller::Member(member), false) = (&caller, kind.looks) {
            changes.inbox = self.live_terminal_of(member, &call)?;
        }
        // A rolled-back Inbox or Ask must leave no trace of the caller's session.
        if !(request.bound.is_some() && kind.looks || kind.guarded) {
            changes.woke_proof = self.hear_session(&request, &caller, &prepared.session);
        }
        changes.held = held_ask.then(|| held_assignment::HeldAsk::new(receipt.clone()));
        changes.exhausted = exhausted_ask.then(|| exhausted_assignment::ExhaustedAsk::new(receipt.clone()));
        let pure_ledger = policy.effect == BoardCallEffect::PureLedger && !held_ask && !exhausted_ask;
        let running = Running { request, kind, caller, legacy, receipt, prepared };
        let mut reply = if pure_ledger {
            self.commit_in_ledger(&running, call, &mut changes)?
        } else {
            self.commit_with_panes(&running, call, &mut changes, &mut turn)?
        };

        // The change and its receipt are saved: what may follow only then.
        if running.kind.guarded && request.check_line(self).is_ok() {
            changes.woke_proof = self.hear_session(&request, &running.caller, &running.prepared.session);
        }
        let woke_proof = changes.woke_proof;
        self.after_commit(&running, changes, &mut reply, &mut turn);
        // Its receipt is saved: the `op_id` is given up while the turn is still held.
        drop(claim);
        // Release `self.turn` BEFORE notifying the delivery loop so any `try_lock()` in `deliver()`
        // that raced with this mutation is guaranteed a fresh pass after `turn` is free.
        let wake = (turn.is_some() && !running.kind.mutates_memory) || woke_proof;
        // A reply, a Stop or a run begun by hand changes whom a routine waits for.
        if turn.is_some() {
            self.wake_awaited();
        }
        drop(turn);
        if wake {
            self.wake.notify_one();
        }
        Ok((running.caller, reply))
    }

    /// A browser action, dispatched completely OUTSIDE `self.turn` so slow browser operations
    /// never block `Stop` or concurrent board calls. It skips receipts/replay, session
    /// proofs, `rearm_failed_starts`, `touched`, and `wake.notify_one()` (`BCU-08`).
    fn browse_off_turn(
        &self,
        request: &Request<'_>,
        caller: &Caller,
        run_gen: Option<i64>,
        auth: Turn<'_>,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        if let Caller::Member(member) = caller {
            let key = self.key_of_caller(member);
            let has_live = self.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some();
            if !has_live {
                return Err(terminal_gone(member));
            }
        }
        drop(auth);
        let in_project = self.project_for(caller, request.project)?;
        if in_project.archived {
            return Err(BoardError::Refused(
                "this project is archived: browser tools cannot run on an archived project".to_owned(),
            ));
        }
        self.handle_browser_call(caller, run_gen, &in_project, call)
    }

    /// Reads what the call needs of harnesses and disk. Probes harness model lists and saved session
    /// records OUTSIDE `self.turn` so slow subprocesses and disk checks never stall concurrent board
    /// calls.
    fn prepare(
        self: &Arc<Self>,
        request: &Request<'_>,
        caller: &Caller,
        call: &BoardCall,
        skips_session: bool,
        keeps_receipt: bool,
    ) -> Result<Prepared, BoardError> {
        let project = request.project;
        let prefetched = self.prefetch_models(caller, project, call);
        let pre_convs = self.prefetch_conversations(caller, project, call);
        self.copy_before_leaving_harness(caller, project, call);
        let specs_of_source = self.capture_for_fork(caller, project, call);
        let (imports, mut refused) = match self.prepare_imports(caller, project, call) {
            Ok(imports) => (imports, None),
            Err(err) => (external_sessions::Imports::default(), Some(err)),
        };
        if let BoardCall::TaskAccept { task_id, .. } = call {
            if let Err(err) = self.wait_to_accept(caller, project, task_id) {
                // An accept retried with its `op_id` while the first try still ends the task's
                // terminal (the task is finished, its receipt not yet written) waits for that
                // try's turn and is given its reply.
                if !keeps_receipt && request.bound.is_none() {
                    return Err(err);
                }
                refused = Some(err);
            }
        }
        let session = self.look_at_session(request, caller, call, skips_session);
        Ok(Prepared { prefetched, pre_convs, specs_of_source, imports, session, refused })
    }

    /// Carries the call out: one that is about no project of the board's here, any other on its project.
    fn execute(
        self: &Arc<Self>,
        running: &Running<'_>,
        call: BoardCall,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        // Socket cancellation is independent of the turn, including while
        // waiting to enter the ledger transaction.
        running.request.check_line(self)?;
        match call {
            BoardCall::ProjectLookup { .. }
            | BoardCall::ProjectStart { .. }
            | BoardCall::ProjectThreadStart { .. }
            | BoardCall::ProjectList => self.host_project_call(running, call, changes),
            BoardCall::Harnesses
            | BoardCall::Models { .. }
            | BoardCall::RuleSetsList
            | BoardCall::RuleSetSave { .. }
            | BoardCall::RuleSetDelete { .. }
            | BoardCall::DefaultTeamGet
            | BoardCall::DefaultTeamSet { .. }
            | BoardCall::DefaultCounselGet
            | BoardCall::DefaultCounselSet { .. } => self.settings_call(running, call, changes),
            _ => self.execute_on_project(running, call, changes),
        }
    }

    fn execute_on_project(
        self: &Arc<Self>,
        running: &Running<'_>,
        call: BoardCall,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let Running { request, kind, caller, prepared, .. } = running;
        let project = self.project_for(caller, request.project)?;
        // A reassignment depends on the existing delivery or stop evidence.
        // Resetting it here would change a refusal and could restart the old holder.
        let moves = changes.held.is_some() || changes.exhausted.is_some();
        if *caller == Caller::Person && !project.archived && !moves && !matches!(kind.rearms, Rearms::Never) {
            // Reset failed_starts ONLY for this project's members (`ARCH-09`).
            let member_ids: HashSet<i64> =
                self.board.ledger().members(project.id)?.into_iter().map(|member| member.id).collect();
            match kind.rearms {
                Rearms::OnceSaved => changes.rearmed = member_ids,
                _ => self.rearm_failed_starts(&member_ids),
            }
        }
        let on = OnProject { caller, pass: request.pass, project: &project, prepared };
        // Read before the call is carried out: a thread removed shares nothing any more.
        changes.shown_elsewhere = self.others_shown(&project, &call)?;
        let reply = self.in_project(&on, call, changes)?;
        if let Some(name) = &kind.standing_hire {
            changes.hired = Some((project.clone(), name.clone()));
        }
        match kind.announces {
            Announces::InTheList => self.touched_in_the_list(&project),
            Announces::OnceSaved => changes.touched_after_commit.push(project),
            Announces::Now => self.touched(&project),
            Announces::Never => {}
        }
        Ok(reply)
    }

    /// The other threads that share the store of `project`, where `call` changes what they show of its memory and
    /// specs. A change of a spec itself can hold or give their tasks too, and is announced in them in full
    /// ([`Changes::touched_after_commit`]).
    fn others_shown(&self, project: &Project, call: &BoardCall) -> Result<Vec<Project>, BoardError> {
        let ledger = self.board.ledger();
        let changes_the_store = match call {
            BoardCall::MemorySave { .. }
            | BoardCall::MemoryWithdraw { .. }
            | BoardCall::ProjectRemove { .. }
            | BoardCall::ProjectArchive
            | BoardCall::ProjectRestore
            | BoardCall::TasksDeleteFinished => true,
            BoardCall::TaskNew { specs, .. } => specs.as_ref().is_some_and(|specs| !specs.is_empty()),
            BoardCall::TaskFinish { memory, .. } => memory.is_some(),
            BoardCall::TaskAccept { task_id, .. }
            | BoardCall::TaskCancel { task_id, .. }
            | BoardCall::TaskDelete { task_id } => {
                let id = Self::task_id(task_id)?;
                !ledger.task_spec_ids(project.id, id)?.is_empty()
                    || !ledger.task_memory_seqs(project.id, id)?.is_empty()
            }
            _ => false,
        };
        if changes_the_store {
            self.other_threads_of_store(project)
        } else {
            Ok(Vec::new())
        }
    }

    fn other_threads_of_store(&self, project: &Project) -> Result<Vec<Project>, BoardError> {
        let mut threads = self.board.ledger().threads_of_store(project.id)?;
        threads.retain(|thread| thread.id != project.id);
        Ok(threads)
    }

    /// Hands a call about one project to the handlers of its kind. Every call is named here: a new
    /// one does not compile until it is given to one of them.
    fn in_project(
        self: &Arc<Self>,
        on: &OnProject<'_>,
        call: BoardCall,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        match call {
            BoardCall::ProjectLookup { .. }
            | BoardCall::ProjectStart { .. }
            | BoardCall::ProjectThreadStart { .. }
            | BoardCall::ProjectList
            | BoardCall::Harnesses
            | BoardCall::Models { .. }
            | BoardCall::RuleSetsList
            | BoardCall::RuleSetSave { .. }
            | BoardCall::RuleSetDelete { .. }
            | BoardCall::DefaultTeamGet
            | BoardCall::DefaultTeamSet { .. }
            | BoardCall::DefaultCounselGet
            | BoardCall::DefaultCounselSet { .. } => Err(refused("this call is not about one project")),
            BoardCall::ProjectRename { .. }
            | BoardCall::ProjectDescribe { .. }
            | BoardCall::ProjectAutoQuotaRecovery { .. }
            | BoardCall::ProjectClose
            | BoardCall::ProjectResume
            | BoardCall::ProjectArchive
            | BoardCall::ProjectRestore
            | BoardCall::ProjectRemove { .. }
            | BoardCall::ThreadRulesGet
            | BoardCall::ThreadRulesSet { .. } => self.project_call(on, call, changes),
            BoardCall::TeamApplyDefault { .. }
            | BoardCall::MembersAdd { .. }
            | BoardCall::MemberAdd { .. }
            | BoardCall::MemberChange { .. }
            | BoardCall::MemberTier { .. }
            | BoardCall::MemberSwitch { .. }
            | BoardCall::MemberSwitchNow { .. }
            | BoardCall::MemberRemove { .. }
            | BoardCall::MemberStop { .. }
            | BoardCall::MemberStart { .. }
            | BoardCall::MemberRetry { .. }
            | BoardCall::MemberVerifyAccess { .. }
            | BoardCall::MemberRetrySchedule { .. }
            | BoardCall::MemberRetryCancel { .. }
            | BoardCall::ProjectRetryQuota => self.team_call(on, call, changes),
            BoardCall::Show { .. }
            | BoardCall::TaskNew { .. }
            | BoardCall::TaskAssign { .. }
            | BoardCall::TaskEdit { .. }
            | BoardCall::TaskShow { .. }
            | BoardCall::TaskFinish { .. }
            | BoardCall::TaskAccept { .. }
            | BoardCall::TaskRework { .. }
            | BoardCall::TaskCancel { .. }
            | BoardCall::TaskDelete { .. }
            | BoardCall::TasksDeleteFinished => self.task_call(on, call, changes),
            BoardCall::Inbox | BoardCall::TeamNews { .. } | BoardCall::MidTurnCheck => {
                self.inbox_call(on, call, changes)
            }
            BoardCall::Say { .. }
            | BoardCall::Ask { .. }
            | BoardCall::Answer { .. }
            | BoardCall::QuestionDismiss { .. }
            | BoardCall::ForYou
            | BoardCall::LogPage { .. }
            | BoardCall::MessageApprove { .. }
            | BoardCall::MessageRevise { .. }
            | BoardCall::MessageDecline { .. }
            | BoardCall::CounselCopy { .. } => self.message_call(on, call, changes),
            BoardCall::History { .. }
            | BoardCall::Screen { .. }
            | BoardCall::RoleBrief
            | BoardCall::Started
            | BoardCall::PromptOpen => self.history_call(on, call, changes),
            BoardCall::SpecsTree | BoardCall::SpecsFile { .. } => self.specs_call(on, call),
            BoardCall::MemorySearch { .. } | BoardCall::MemorySave { .. } | BoardCall::MemoryWithdraw { .. } => {
                self.memory_call(on, call)
            }
            BoardCall::NativeSpecList { .. }
            | BoardCall::NativeSpecGet { .. }
            | BoardCall::NativeSpecExport { .. }
            | BoardCall::NativeSpecCreate { .. }
            | BoardCall::NativeSpecUpdate { .. }
            | BoardCall::NativeSpecSetStatus { .. }
            | BoardCall::NativeSpecCriterionAccept { .. }
            | BoardCall::NativeSpecLinkTask { .. }
            | BoardCall::NativeSpecUnlinkTask { .. }
            | BoardCall::NativeSpecLinkMemory { .. }
            | BoardCall::NativeSpecUnlinkMemory { .. } => {
                let writes = !call.is_read_only();
                let reply = self.handle_native_spec(on.caller, on.project, call)?;
                if writes {
                    // The other threads that share the spec show it too, and may have had tasks held or given.
                    changes.touched_after_commit.extend(self.other_threads_of_store(on.project)?);
                }
                Ok(reply)
            }
            BoardCall::ConsensusAsk { .. }
            | BoardCall::ConsensusAmend { .. }
            | BoardCall::ConsensusNote { .. }
            | BoardCall::ConsensusClose { .. }
            | BoardCall::ConsensusReply { .. }
            | BoardCall::ConsensusClarify { .. }
            | BoardCall::ConsensusSkip { .. }
            | BoardCall::ConsensusSummarizeNow { .. }
            | BoardCall::ConsensusShow { .. }
            | BoardCall::ConsensusSearch { .. }
            | BoardCall::ConsensusList
            | BoardCall::MemberConsensusSet { .. } => self.consensus_call(on, call),
            BoardCall::RoutineList
            | BoardCall::RoutineRuns { .. }
            | BoardCall::RoutinePreview { .. }
            | BoardCall::RoutineSave { .. }
            | BoardCall::RoutineDraft { .. }
            | BoardCall::RoutineSetEnabled { .. }
            | BoardCall::RoutineRemove { .. }
            | BoardCall::RoutineRunNow { .. } => self.routine_call(on, call),
            BoardCall::BrowserRun { .. } | BoardCall::BrowserDiagnose { .. } => {
                let run_gen = on
                    .pass
                    .and_then(|token| self.board.ledger().run_grant_lookup(token).ok().flatten())
                    .map(|grant| grant.run_gen);
                self.handle_browser_call(on.caller, run_gen, on.project, call)
            }
            BoardCall::DesktopRun { .. } | BoardCall::DesktopStatus | BoardCall::DesktopDone => {
                Err(desktop_needs_peer_pid())
            }
        }
    }
}
