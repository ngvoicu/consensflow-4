//! Who may make a call, settled before anything is looked up, replayed or done for it: the audience of
//! its kind, the isolation of a `--blind` task, and the very terminal an Ask or an Inbox came from.

use super::*;

/// Refuses a caller outside the audience of its call ([`BoardCall::policy`]), where that is looked at
/// `now`.
pub(super) fn check_audience(audience: CallAudience, caller: &Caller, now: AudienceCheck) -> Result<(), BoardError> {
    let CallAudience::Only { callers, checked, refusal } = audience else { return Ok(()) };
    let allowed = match caller {
        Caller::Person => callers != Callers::Counsel,
        Caller::Member(member) => member.role.is_counsel() && callers != Callers::Person,
    };
    if allowed || checked != now {
        return Ok(());
    }
    Err(BoardError::NotAllowed(refusal.to_owned()))
}

/// Uniform content-free refusal used whenever a persisted `--blind` task caller attempts an
/// unauthorized read or references any foreign/non-own task or member (`B2`).
pub(super) const BLIND_DENIED: &str =
    "blind tasks are isolated to their own task and cannot access other tasks, memory, or history";

/// Plain CLI/MCP calls have no bound socket. Pin the original pane for Ask and
/// Inbox before waiting for the turn, and check it again inside their commit.
pub(super) struct LegacyRun {
    key: PaneKey,
    pane_id: String,
    inbox: bool,
}

impl LegacyRun {
    pub(super) fn check(&self, rt: &BoardRuntime, pass: Option<&str>) -> Result<(), BoardError> {
        let granted = rt.board.ledger().run_grant_lookup(pass.unwrap_or_default())?.is_some_and(|run| {
            run.revoked_at_ms.is_none() && run.member_id == self.key.member && run.task_id == self.key.task
        });
        let (same, opted_in) = rt.slots().get(&self.key).and_then(|s| s.live.as_ref()).map_or((false, false), |live| {
            (live.pane_id == self.pane_id && Some(live.grant.as_str()) == pass, live.link.is_some())
        });
        if self.inbox && opted_in {
            return Err(route(Code::LinkNotReady));
        }
        // The PTY may already have exited while its exit event waits behind this call.
        // Unit tests also use synthetic live slots with no registered PTY.
        let alive = rt.panes.get(&self.pane_id).map_or(cfg!(test), |pane| pane.snapshot().alive);
        if !granted || !same || !alive || rt.closing.load(std::sync::atomic::Ordering::SeqCst) {
            // Preserve the plain Inbox refusal for a retired run.
            return Err(if self.inbox {
                refused("the terminal that asked for its inbox is gone")
            } else {
                route(Code::PaneGone)
            });
        }
        Ok(())
    }
}

impl BoardRuntime {
    /// Who calls: by its dedicated socket, or by the pass it comes with, with the generation of its run.
    pub(super) fn authenticate(&self, request: &Request<'_>) -> Result<(Caller, Option<i64>), BoardError> {
        let pass = request.pass;
        if let Some(scope) = request.bound {
            return Ok((Caller::Member(self.bound_caller(scope, pass)?), Some(scope.run_gen())));
        }
        if pass.is_some_and(|token| !token.starts_with(GRANT_PREFIX)) {
            return Err(BoardError::NotAllowed("a team member calls with its terminal's pass".to_owned()));
        }
        self.board.caller_with_run_gen(pass)
    }

    /// A member that continues an imported session calls from that session alone.
    pub(super) fn check_imported_session(&self, caller: &Caller, session: Option<&str>) -> Result<(), BoardError> {
        if let (Caller::Member(member), Some(id)) = (caller, session) {
            if member.standing()
                && self.board.ledger().external_session_get(member.id)?.is_some_and(|bound| bound.session_id != id)
            {
                // Its agent reads this, and the person hears of it from the agent alone.
                return Err(refused(format!(
                    "@{0}'s terminal has left the session it was set up to continue (/clear and /new begin another \
                     one), and the board takes calls from that session only. Tell the user: to go back to it, Stop \
                     @{0}, then Start it",
                    member.name
                )));
            }
        }
        Ok(())
    }

    /// The pane an Ask or an Inbox over no bound socket came from, as it is now.
    pub(super) fn pin_legacy_run(
        &self,
        request: &Request<'_>,
        caller: &Caller,
        call: &BoardCall,
    ) -> Result<Option<LegacyRun>, BoardError> {
        let inbox = matches!(call, BoardCall::Inbox);
        let (Caller::Member(member), None) = (caller, request.bound) else { return Ok(None) };
        if !is_guarded(call) {
            return Ok(None);
        }
        let key = self.key_of_caller(member);
        let slots = self.slots();
        let live = slots.get(&key).and_then(|s| s.live.as_ref()).ok_or_else(|| route(Code::PaneGone))?;
        Ok(Some(LegacyRun { key, pane_id: live.pane_id.clone(), inbox }))
    }

    /// Host-enforced persisted `--blind` (`B2`) pre-lookup / pre-prefetch / pre-receipt gate.
    ///
    /// Runs from the authenticated terminal's persisted task before ANY lookup, prefetch, or
    /// receipt replay across CLI, MCP, remote transport, and raw `HostRequest::Board` frames.
    /// Exhaustively classifies every [`BoardCall`] variant so new calls fail to compile until
    /// explicitly reviewed for blind-task isolation.
    pub(in crate::board) fn authorize_blind_call(
        &self,
        caller: &Caller,
        call: &BoardCall,
    ) -> Result<Option<cf_ledger::Task>, BoardError> {
        let Some(own_blind) = self.board.blind_caller_task(caller)? else {
            return Ok(None);
        };
        let deny = || Err(BoardError::NotAllowed(BLIND_DENIED.to_owned()));
        let own_task_ok =
            |task_id: &Option<String>| task_id.as_deref().is_none_or(|raw| parse_label('T', raw) == Some(own_blind.id));
        match call {
            // Browser Use and Computer Use are the same for a blind task as for any other: what
            // they are set to on this host decides, not the board's isolation of its records.
            BoardCall::Inbox
            | BoardCall::Started
            | BoardCall::MidTurnCheck
            | BoardCall::PromptOpen
            | BoardCall::RoleBrief
            // Its own role brief, and never a team: that is a standing member's.
            | BoardCall::TeamNews { .. }
            | BoardCall::Show { .. }
            | BoardCall::NativeSpecGet { .. }
            | BoardCall::BrowserRun { .. }
            | BoardCall::BrowserDiagnose { .. }
            | BoardCall::DesktopRun { .. }
            | BoardCall::DesktopStatus
            | BoardCall::DesktopDone => Ok(Some(own_blind)),
            BoardCall::TaskShow { task_id } | BoardCall::Ask { task_id, .. } => {
                if !own_task_ok(task_id) {
                    return deny();
                }
                Ok(Some(own_blind))
            }
            BoardCall::TaskFinish { task_id, memory, .. } => {
                if !own_task_ok(task_id) || memory.as_ref().is_some_and(|m| m.supersedes.is_some()) {
                    return deny();
                }
                Ok(Some(own_blind))
            }
            BoardCall::MemorySave { task_id, supersedes, .. } => {
                if !own_task_ok(task_id) || supersedes.is_some() {
                    return deny();
                }
                Ok(Some(own_blind))
            }
            BoardCall::Say { to, task_id, .. } => {
                if !own_task_ok(task_id) {
                    return deny();
                }
                let to_trimmed = to.trim();
                if to_trimmed.is_empty() || to_trimmed.starts_with("T-") {
                    return deny();
                }
                let owner = self.board.owner_of(&own_blind)?;
                let target_ok = match owner {
                    Party::Person => {
                        matches!(to_trimmed.to_ascii_lowercase().as_str(), "person" | "you" | "human")
                    }
                    Party::Member(owner_id) => self.board.ledger().member(owner_id)?.is_some_and(|owner_m| {
                        to_trimmed == owner_m.name
                            || (owner_m.role == MemberRole::Chief && to_trimmed.eq_ignore_ascii_case("chief"))
                    }),
                    Party::Board => false,
                };
                if !target_ok {
                    return deny();
                }
                Ok(Some(own_blind))
            }
            // Hard-deny every other board call (memory search, history, log page, screen,
            // for_you, project lookup/list, specs, rules, coordinator/person
            // mutations) with a uniform content-free error before any lookup or receipt replay.
            BoardCall::MemorySearch { .. }
            | BoardCall::MemoryWithdraw { .. }
            | BoardCall::History { .. }
            | BoardCall::LogPage { .. }
            | BoardCall::Screen { .. }
            | BoardCall::ForYou
            | BoardCall::ProjectLookup { .. }
            | BoardCall::ProjectList
            | BoardCall::Harnesses
            | BoardCall::Models { .. }
            | BoardCall::SpecsTree
            | BoardCall::SpecsFile { .. }
            | BoardCall::RuleSetsList
            | BoardCall::RuleSetSave { .. }
            | BoardCall::RuleSetDelete { .. }
            | BoardCall::ThreadRulesGet
            | BoardCall::ThreadRulesSet { .. }
            | BoardCall::DefaultTeamGet
            | BoardCall::DefaultTeamSet { .. }
            | BoardCall::DefaultCounselGet
            | BoardCall::DefaultCounselSet { .. }
            | BoardCall::TeamApplyDefault { .. }
            | BoardCall::ProjectStart { .. }
            | BoardCall::ProjectThreadStart { .. }
            | BoardCall::ProjectRename { .. }
            | BoardCall::ProjectDescribe { .. }
            | BoardCall::ProjectAutoQuotaRecovery { .. }
            | BoardCall::ProjectRemove { .. }
            | BoardCall::ProjectResume
            | BoardCall::ProjectRetryQuota
            | BoardCall::MemberRetry { .. }
            | BoardCall::MemberRetrySchedule { .. }
            | BoardCall::MemberRetryCancel { .. }
            | BoardCall::MemberVerifyAccess { .. }
            | BoardCall::ProjectClose
            | BoardCall::ProjectArchive
            | BoardCall::ProjectRestore
            | BoardCall::MemberAdd { .. }
            | BoardCall::MembersAdd { .. }
            | BoardCall::MemberChange { .. }
            | BoardCall::MemberSwitch { .. }
            | BoardCall::MemberSwitchNow { .. }
            | BoardCall::MemberTier { .. }
            | BoardCall::MemberConsensusSet { .. }
            | BoardCall::MemberRemove { .. }
            | BoardCall::MemberStop { .. }
            | BoardCall::MemberStart { .. }
            | BoardCall::TaskNew { .. }
            | BoardCall::TaskAssign { .. }
            | BoardCall::TaskEdit { .. }
            | BoardCall::TaskAccept { .. }
            | BoardCall::TaskRework { .. }
            | BoardCall::TaskCancel { .. }
            | BoardCall::TaskDelete { .. }
            | BoardCall::TasksDeleteFinished
            | BoardCall::Answer { .. }
            | BoardCall::QuestionDismiss { .. }
            | BoardCall::MessageApprove { .. }
            | BoardCall::MessageRevise { .. }
            | BoardCall::MessageDecline { .. }
            | BoardCall::CounselCopy { .. }
            | BoardCall::NativeSpecList { .. }
            | BoardCall::NativeSpecExport { .. }
            | BoardCall::NativeSpecCreate { .. }
            | BoardCall::NativeSpecUpdate { .. }
            | BoardCall::NativeSpecSetStatus { .. }
            | BoardCall::NativeSpecCriterionAccept { .. }
            | BoardCall::NativeSpecLinkTask { .. }
            | BoardCall::NativeSpecUnlinkTask { .. }
            | BoardCall::NativeSpecLinkMemory { .. }
            | BoardCall::NativeSpecUnlinkMemory { .. }
            | BoardCall::ConsensusAsk { .. }
            | BoardCall::ConsensusAmend { .. }
            | BoardCall::ConsensusNote { .. }
            | BoardCall::ConsensusClose { .. }
            | BoardCall::ConsensusList
            | BoardCall::ConsensusSearch { .. }
            | BoardCall::ConsensusShow { .. }
            | BoardCall::ConsensusReply { .. }
            | BoardCall::ConsensusClarify { .. }
            | BoardCall::ConsensusSkip { .. }
            | BoardCall::ConsensusSummarizeNow { .. }
            | BoardCall::RoutineList
            | BoardCall::RoutineRuns { .. }
            | BoardCall::RoutinePreview { .. }
            | BoardCall::RoutineSave { .. }
            | BoardCall::RoutineDraft { .. }
            | BoardCall::RoutineSetEnabled { .. }
            | BoardCall::RoutineRemove { .. }
            | BoardCall::RoutineRunNow { .. } => deny(),
        }
    }

    /// Returns `true` when `task_id` names a persisted blind task (`tasks.blind == Some(true)`).
    pub(crate) fn key_is_blind_task(&self, task_id: Option<i64>) -> bool {
        task_id.is_some_and(|tid| self.board.ledger().task(tid).ok().flatten().is_some_and(|t| t.blind == Some(true)))
    }

    /// Whether `caller` calls from the terminal of a persisted blind task.
    pub(super) fn calls_from_a_blind_task(&self, caller: &Caller) -> bool {
        matches!(caller, Caller::Member(member) if self.key_is_blind_task(self.key_of_caller(member).task))
    }

    /// A member's call that changes something comes from that member's terminal (for a
    /// member that takes tasks, the terminal of the task it calls from). One that waited
    /// for the board's turn while its terminal was ended (its task was accepted, the
    /// person stopped it) is not carried out for a terminal that is gone: a read done
    /// then marked as read what nobody read. Gives what an Inbox starts from in that terminal.
    pub(super) fn live_terminal_of(&self, member: &Member, call: &BoardCall) -> Result<Option<InboxRead>, BoardError> {
        let key = self.key_of_caller(member);
        let slots = self.slots();
        let live = slots.get(&key).and_then(|slot| slot.live.as_ref()).ok_or_else(|| terminal_gone(member))?;
        Ok(matches!(call, BoardCall::Inbox).then(|| InboxRead {
            key,
            pane_id: live.pane_id.clone(),
            acked: None,
            roster: None,
            brought: live.read_this_turn.clone(),
            early_read: live.early_read,
            waits: None,
        }))
    }
}
