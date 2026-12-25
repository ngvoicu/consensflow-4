use super::*;
use crate::desktop::board_bridge::desktop_needs_peer_pid;
use cf_proto::HostErrorCode as Code;
use member_link::route;

/// Whether a call only looks. A call that only looks changes nothing on the board and announces
/// nothing (a history told copies what was said first: `crate::said`).
fn only_looks(call: &BoardCall) -> bool {
    call.is_read_only()
}

/// Whether a call is a pure SQLite board mutation (no pane spawn/kill I/O) so its
/// `operation_receipts` row can commit inside the exact same SQLite transaction (`ARCH-08`).
fn is_pure_ledger_mutation(call: &BoardCall) -> bool {
    matches!(
        call,
        // The terminals of a new thread are started once it is committed.
        BoardCall::ProjectThreadStart { .. }
            | BoardCall::ProjectRename { .. }
            | BoardCall::ProjectDescribe { .. }
            | BoardCall::ProjectAutoQuotaRecovery { .. }
            | BoardCall::ProjectRetryQuota
            | BoardCall::MemberRetry { .. }
            | BoardCall::MemberRetrySchedule { .. }
            | BoardCall::MemberRetryCancel { .. }
            | BoardCall::MemberVerifyAccess { .. }
            | BoardCall::ProjectArchive
            | BoardCall::ProjectRestore
            | BoardCall::SpecsSet { .. }
            | BoardCall::ProjectSpecsSet { .. }
            | BoardCall::GlobalRulesSet { .. }
            | BoardCall::DefaultTeamSet { .. }
            | BoardCall::DefaultCounselSet { .. }
            | BoardCall::TeamApplyDefault { .. }
            | BoardCall::MemberChange { .. }
            | BoardCall::MemberTier { .. }
            | BoardCall::MemberConsensusSet { .. }
            | BoardCall::MemberAdd { .. }
            | BoardCall::MembersAdd { .. }
            | BoardCall::Say { .. }
            | BoardCall::TaskNew { .. }
            | BoardCall::TaskAssign { .. }
            | BoardCall::TaskEdit { .. }
            | BoardCall::TaskRework { .. }
            | BoardCall::TaskFinish { .. }
            | BoardCall::TaskDelete { .. }
            | BoardCall::TasksDeleteFinished
            | BoardCall::Inbox
            | BoardCall::Ask { .. }
            | BoardCall::Answer { .. }
            | BoardCall::QuestionDismiss { .. }
            | BoardCall::MessageApprove { .. }
            | BoardCall::MessageRevise { .. }
            | BoardCall::MessageDecline { .. }
            | BoardCall::CounselCopy { .. }
            | BoardCall::MemorySave { .. }
            | BoardCall::MemoryWithdraw { .. }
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
            | BoardCall::ConsensusReply { .. }
            | BoardCall::ConsensusClarify { .. }
            | BoardCall::ConsensusSkip { .. }
            | BoardCall::ConsensusSummarizeNow { .. }
            | BoardCall::RoutineSave { .. }
            | BoardCall::RoutineDraft { .. }
            | BoardCall::RoutineSetEnabled { .. }
            | BoardCall::RoutineRemove { .. }
            | BoardCall::RoutineRunNow { .. }
    )
}

fn is_incarnation_scoped_receipt(call: &BoardCall) -> bool {
    matches!(
        call,
        BoardCall::Inbox
            | BoardCall::MemorySave { .. }
            // Asked of the thread it is made from: its receipt goes as that one is removed.
            | BoardCall::ProjectThreadStart { .. }
            | BoardCall::ProjectRetryQuota
            | BoardCall::MemberRetry { .. }
            | BoardCall::MemberRetrySchedule { .. }
            | BoardCall::MemberRetryCancel { .. }
            | BoardCall::MemberVerifyAccess { .. }
            | BoardCall::MemoryWithdraw { .. }
            | BoardCall::NativeSpecCreate { .. }
            | BoardCall::NativeSpecUpdate { .. }
            | BoardCall::NativeSpecSetStatus { .. }
            | BoardCall::NativeSpecCriterionAccept { .. }
            | BoardCall::NativeSpecLinkTask { .. }
            | BoardCall::NativeSpecUnlinkTask { .. }
            | BoardCall::NativeSpecLinkMemory { .. }
            | BoardCall::NativeSpecUnlinkMemory { .. }
            | BoardCall::RoutineSave { .. }
            | BoardCall::RoutineDraft { .. }
            | BoardCall::RoutineSetEnabled { .. }
            | BoardCall::RoutineRemove { .. }
            | BoardCall::RoutineRunNow { .. }
    ) || matches!(call, BoardCall::TaskNew { specs: Some(specs), .. } if !specs.is_empty())
}

/// Resolves and authorizes `BoardCall::History`'s optional `participant` filter BEFORE reading,
/// filtering, searching, or paginating history (`ITCS-02`, `T-1380`).
///
/// - Normalizes whitespace (empty/whitespace-only or lone `"@"` becomes `None`).
/// - When prefixed explicitly with `@` (e.g. `"@user"`), checks `all_members` (including former
///   members) for a real team member handle FIRST before falling back to `"user"` / `"board"`
///   aliases. Unprefixed `"user" | "you" | "person" | "the user"` and `"board" | "the board"`
///   map directly to `User` / `Board`.
/// - Strict Counsel isolation: if `caller` is a Counsel and any matching member row (active or
///   former) is a sibling Counsel, returns `Refused("Counsel does not read another Counsel")`
///   immediately before any history data is read or searched.
fn resolve_participant(
    caller: &Caller,
    all_members: &[Member],
    inspected: &Member,
    raw: Option<&str>,
) -> Result<Option<crate::history::ParticipantFilter>, BoardError> {
    let Some(raw_trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let explicit_handle = raw_trimmed.starts_with('@');
    let trimmed = raw_trimmed.trim_start_matches('@').trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let find_member = || -> Result<Option<crate::history::ParticipantFilter>, BoardError> {
        let matching: Vec<&Member> = all_members.iter().filter(|m| m.name.eq_ignore_ascii_case(trimmed)).collect();
        if let Caller::Member(c) = caller {
            if c.role.is_counsel() && matching.iter().any(|m| m.role.is_counsel() && m.id != c.id) {
                return Err(refused("Counsel does not read another Counsel"));
            }
        }
        let found = matching.iter().copied().find(|m| !m.left).or_else(|| matching.first().copied());
        Ok(found.map(|m| crate::history::ParticipantFilter::Member {
            handle: format!("@{}", m.name),
            is_inspected_seat: inspected.name.eq_ignore_ascii_case(&m.name),
        }))
    };
    if explicit_handle {
        if let Some(member_filter) = find_member()? {
            return Ok(Some(member_filter));
        }
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "user" | "you" | "person" | "the user" => return Ok(Some(crate::history::ParticipantFilter::User)),
        "board" | "the board" => return Ok(Some(crate::history::ParticipantFilter::Board)),
        _ => {}
    }
    if !explicit_handle {
        if let Some(member_filter) = find_member()? {
            return Ok(Some(member_filter));
        }
    }
    Err(BoardError::NotFound(format!("no team member is named {trimmed}")))
}

fn format_history_filter_summary(
    participant: Option<&crate::history::ParticipantFilter>,
    dialogue: bool,
    find: Option<&str>,
) -> String {
    let mut parts = Vec::new();
    if let Some(p) = participant {
        parts.push(format!("participant={}", p.label()));
    }
    if dialogue {
        parts.push("dialogue".to_owned());
    }
    if let Some(words) = find {
        parts.push(format!("find=\"{words}\""));
    }
    parts.join(", ")
}

/// The global rules as the window and `cf4 rules` are given them, with the cap on each block,
/// the board's own built-in prompts, and any read-only Architect / Advisor rules backup.
fn global_rules_view(state: cf_ledger::GlobalRulesState) -> cf_proto::GlobalRulesView {
    let block_max_bytes = u32::try_from(cf_proto::GLOBAL_RULES_BLOCK_MAX_BYTES).unwrap_or(u32::MAX);
    let built_in = Some(cf_engine::text::built_in_role_prompts());
    cf_proto::GlobalRulesView {
        rules: state.rules,
        block_max_bytes,
        built_in,
        architect_archive: state.architect_archive,
    }
}

/// Stable scope key for caller-scoped `op_id` receipts (`ARCH-08`).
pub(super) fn caller_scope(caller: &Caller) -> String {
    match caller {
        Caller::Person => "person".to_owned(),
        Caller::Member(member) => match member.scope {
            Some(task_id) => format!("m:{}:t:{task_id}", member.id),
            None => format!("m:{}", member.id),
        },
    }
}

/// Uniform content-free refusal used whenever a persisted `--blind` task caller attempts an
/// unauthorized read or references any foreign/non-own task or member (`B2`).
const BLIND_DENIED: &str =
    "blind tasks are isolated to their own task and cannot access other tasks, memory, or history";

/// SHA-256 hex digest of `(project, call)` so reusing an `op_id` for a different request is refused.
pub(super) fn request_digest(project: Option<&str>, call: &BoardCall) -> String {
    request_digest_with_incarnation(project, None, call)
}

/// SHA-256 hex digest of `(project, incarnation, call)` — binds `MemorySave`/`MemoryWithdraw`
/// and Native Spec digests to the exact project incarnation `(project.id, project.created_at_ms)`
/// so deleting and recreating a project with the same slug can never replay an earlier
/// incarnation's receipt.
fn request_digest_with_incarnation(project: Option<&str>, incarnation: Option<(i64, u64)>, call: &BoardCall) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    let mut hasher = Sha256::new();
    let encoded = match incarnation {
        Some((id, created_at_ms)) => serde_json::to_vec(&(project, id, created_at_ms, call)),
        None => serde_json::to_vec(&(project, call)),
    };
    if let Ok(bytes) = encoded {
        hasher.update(bytes);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// A call's `op_id` while the call is carried out (`ARCH-08`, T-943): from its look at its
/// receipt under the turn, through every off-turn wait, until its reply is saved. Released on
/// every return, before the turn is let go: a call that fails leaves nothing claimed.
///
/// A host's alone, never saved. A host that ends while a call waits leaves no receipt of it, and
/// none is made up: after a reopen the same `op_id` is a new request, met by the ledger's stages
/// and stop protections as any other is (`QM-05`: blocked without its run's proof, made once with
/// it). A held assignment's reservation is the ledger's own, pending until its owner finishes it
/// ([`BoardRuntime::replay_receipt`]).
struct OpClaim<'a> {
    claims: &'a Mutex<HashMap<(String, String), String>>,
    key: (String, String),
}

impl Drop for OpClaim<'_> {
    fn drop(&mut self) {
        self.claims.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&self.key);
    }
}

/// The same request again while it is carried out: nothing is done again, and nothing claimed.
fn still_under_way(op_id: &str) -> BoardError {
    refused(format!("op_id {op_id:?} is still being carried out: nothing was done again; ask again for its reply"))
}

fn used_for_another(op_id: &str) -> BoardError {
    refused(format!("op_id {op_id:?} was already used for a different request"))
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
    briefs: BriefChanges,
    /// The role brief this call answers was built without the global rules, which could not be
    /// read ([`LivePane::rules_owed`]).
    rules_owed: bool,
    inbox: Option<InboxRead>,
    /// The projects whose change is announced only once it is committed with its receipt: a
    /// question dismissed, a Counsel's draft revised, the Default Team saved.
    pub(super) touched_after_commit: Vec<Project>,
    /// Desktop revocations fenced under `self.turn` whose worker exit confirmation runs off-turn
    /// (`BCU-09`).
    desktop_revocations: Vec<crate::lease::DesktopRevocation>,
}

pub(super) struct InboxRead {
    pub(super) key: PaneKey,
    pane_id: String,
    pub(super) brief_revision: u64,
    /// [`LivePane::rules_owed`], as this read leaves it.
    rules_owed: bool,
    pub(super) roster: Option<BTreeMap<String, String>>,
    brought: Option<Brought>,
    early_read: Option<EarlyRead>,
}

/// Plain CLI/MCP calls have no bound socket. Pin the original pane for Ask and
/// Inbox before waiting for the turn, and check it again inside their commit.
struct LegacyRun {
    key: PaneKey,
    pane_id: String,
    inbox: bool,
}

impl LegacyRun {
    fn check(&self, rt: &BoardRuntime, pass: Option<&str>) -> Result<(), BoardError> {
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

impl InboxRead {
    fn committed(self, rt: &BoardRuntime, again: bool, verified: bool) {
        // The conversation the team it was told goes with (`BCC-05`), read before `slots()`.
        let written = self.roster.as_ref().and_then(|_| rt.written_conversation(self.key));
        let mut slots = rt.slots();
        let Some(slot) = slots.get_mut(&self.key) else { return };
        let Some(live) = slot.live.as_mut().filter(|live| live.pane_id == self.pane_id) else { return };
        // A replay can overlap the next delivery. Only a fresh read
        // acknowledges that attempt and resets its retry budget.
        if !again {
            if verified {
                live.verified_read();
                // A close after the last in-transaction check belongs to a
                // new incident. Don't swallow it while publishing the read.
                if let Some(link) =
                    live.link.as_ref().filter(|link| matches!(link.state, member_link::LinkState::Lost(_)))
                {
                    slot.link_incident = Some(LinkIncident::new(text::BoardLinkNotice::Lost, link.since_ms));
                } else {
                    slot.link_incident = None;
                }
            }
            slot.told_unread = false;
            live.telling.read();
            // What it is told of the team now, or that there is nothing to tell: news its hook
            // was offered before and did not hand on is old.
            live.team_offered = None;
            live.announced = None;
        } else {
            live.telling.read_again();
        }
        live.session_used = true;
        live.has_read = true;
        live.briefed = true;
        live.needs_role_boot = false;
        live.brief_revision = self.brief_revision;
        live.rules_owed = self.rules_owed;
        if self.brought.as_ref().and_then(Brought::kept).is_some() {
            live.submitted_after = None;
        }
        live.read_this_turn = self.brought;
        live.early_read = self.early_read;
        if let Some(roster) = self.roster {
            slot.team_told(roster, written);
        }
    }
}

impl BoardRuntime {
    /// Whether `args` on `harness_id` explicitly specify a conversation or resume flag.
    pub(super) fn harness_names_a_conversation(&self, harness_id: &str, args: &[String]) -> bool {
        self.harnesses.get(harness_id).is_some_and(|harness| harness.names_a_conversation(args))
    }

    /// Whether `member`'s persisted harness arguments explicitly specify a conversation or resume flag.
    pub(super) fn member_names_a_conversation(&self, member: &Member) -> bool {
        self.harness_names_a_conversation(&member.harness, &member.args)
    }

    /// Computes the `(caller_scope, op_id, digest)` receipt key for `call`.
    /// For incarnation-scoped calls (`MemorySave`, `MemoryWithdraw`, Native Specs), binds the
    /// scope and digest to the resolved project incarnation `(project.id, project.created_at_ms)`
    /// so deleting and recreating a project with the same slug can never replay an earlier
    /// incarnation's receipt.
    fn receipt_key_for(
        &self,
        caller: &Caller,
        project: Option<&str>,
        op_id: Option<&str>,
        call: &BoardCall,
    ) -> Option<(String, String, String)> {
        if only_looks(call) || matches!(call, BoardCall::BrowserRun { .. } | BoardCall::BrowserDiagnose { .. }) {
            return None;
        }
        let id = op_id.filter(|id| !id.is_empty())?;
        if is_incarnation_scoped_receipt(call) {
            let proj = self.project_for(caller, project).ok()?;
            let scope = cf_ledger::project_incarnation_receipt_scope(&proj, &caller_scope(caller));
            let digest = request_digest_with_incarnation(project, Some((proj.id, proj.created_at_ms)), call);
            return Some((scope, id.to_owned(), digest));
        }
        Some((caller_scope(caller), id.to_owned(), request_digest(project, call)))
    }

    /// Host-enforced persisted `--blind` (`B2`) pre-lookup / pre-prefetch / pre-receipt gate.
    ///
    /// Runs from the authenticated terminal's persisted task before ANY lookup, prefetch, or
    /// receipt replay across CLI, MCP, remote transport, and raw `HostRequest::Board` frames.
    /// Exhaustively classifies every [`BoardCall`] variant so new calls fail to compile until
    /// explicitly reviewed for blind-task isolation.
    pub(super) fn authorize_blind_call(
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
            | BoardCall::RoleBrief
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
            // for_you, team_news, project lookup/list, specs, global rules, coordinator/person
            // mutations) with a uniform content-free error before any lookup or receipt replay.
            BoardCall::MemorySearch { .. }
            | BoardCall::MemoryWithdraw { .. }
            | BoardCall::History { .. }
            | BoardCall::LogPage { .. }
            | BoardCall::Screen { .. }
            | BoardCall::ForYou
            | BoardCall::TeamNews { .. }
            | BoardCall::ProjectLookup { .. }
            | BoardCall::ProjectList
            | BoardCall::Harnesses
            | BoardCall::Models { .. }
            | BoardCall::SpecsGet
            | BoardCall::SpecsSet { .. }
            | BoardCall::ProjectSpecsSet { .. }
            | BoardCall::SpecsTree
            | BoardCall::SpecsFile { .. }
            | BoardCall::GlobalRulesGet
            | BoardCall::GlobalRulesSet { .. }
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
            | BoardCall::ProjectRemove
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

    // Calls

    /// Decodes a persisted `operation_receipts.reply_json` into [`BoardReply`].
    ///
    /// For backward compatibility with pre-`[OE-09]` (`alpha.34`) receipts whose nested `task`
    /// recorded the now-removed `slotWait: { "reason": "rulesConflict" }`, strips only that
    /// obsolete `slotWait` marker during receipt replay without reviving `SlotWait::RulesConflict`
    /// on the live wire protocol.
    fn decode_receipt_reply(raw: &str) -> Result<BoardReply, serde_json::Error> {
        let first_err = match serde_json::from_str::<BoardReply>(raw) {
            Ok(reply) => return Ok(reply),
            Err(err) => err,
        };
        let Ok(mut val) = serde_json::from_str::<serde_json::Value>(raw) else {
            return Err(first_err);
        };
        let strip_obsolete_wait = |task: &mut serde_json::Map<String, serde_json::Value>| -> bool {
            let is_rules_conflict = task
                .get("slotWait")
                .and_then(serde_json::Value::as_object)
                .and_then(|w| w.get("reason"))
                .and_then(serde_json::Value::as_str)
                == Some("rulesConflict");
            if is_rules_conflict {
                task.remove("slotWait");
                true
            } else {
                false
            }
        };
        let mut normalized = false;
        if let Some(obj) = val.as_object_mut() {
            if let Some(task) = obj.get_mut("task").and_then(serde_json::Value::as_object_mut) {
                normalized |= strip_obsolete_wait(task);
            }
            if let Some(tasks) = obj
                .get_mut("board")
                .and_then(serde_json::Value::as_object_mut)
                .and_then(|b| b.get_mut("tasks"))
                .and_then(serde_json::Value::as_array_mut)
            {
                for entry in tasks {
                    if let Some(task) = entry.as_object_mut() {
                        normalized |= strip_obsolete_wait(task);
                    }
                }
            }
        }
        if normalized {
            serde_json::from_value(val).map_err(|_| first_err)
        } else {
            Err(first_err)
        }
    }

    pub(super) fn replay_receipt(
        &self,
        scope: &str,
        op_id: &str,
        digest: &str,
    ) -> Result<Option<BoardReply>, BoardError> {
        let Some(receipt) = self.board.ledger().operation_receipt_get(scope, op_id)? else {
            return Ok(None);
        };
        if receipt.request_digest != digest {
            return Err(used_for_another(op_id));
        }
        // Reserved, its reply not written yet: a held assignment that waits for its stop. Its
        // owner alone finishes it; nothing of it is done, replayed or removed here.
        if receipt.pending_stage.is_some() {
            return Err(still_under_way(op_id));
        }
        let reply = Self::decode_receipt_reply(&receipt.reply_json)
            .map_err(|e| BoardError::Refused(format!("corrupt operation receipt for {op_id:?}: {e}")))?;
        Ok(Some(reply))
    }

    /// With the turn held, where no receipt of `op_id` is saved: `op_id` made this call's, or
    /// refused (the same request or another) while a call of the same caller is still carried out
    /// under it ([`OpClaim`]). Only ever looked at with the turn held: a claim seen then belongs
    /// to a call that let the turn go for a wait, and one that keeps the turn until its receipt
    /// is saved is waited for, its receipt replayed.
    fn claim_op(&self, scope: &str, op_id: &str, digest: &str) -> Result<OpClaim<'_>, BoardError> {
        let mut claims = self.op_claims.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = (scope.to_owned(), op_id.to_owned());
        match claims.get(&key) {
            Some(claimed) if claimed == digest => Err(still_under_way(op_id)),
            Some(_) => Err(used_for_another(op_id)),
            None => {
                claims.insert(key.clone(), digest.to_owned());
                Ok(OpClaim { claims: &self.op_claims, key })
            }
        }
    }

    /// The session its agent's own call (or its harness's hook) named for `key`'s terminal, as
    /// its pane heard it ([`SessionToKeep`]). Where that is the name its conversation is taken up
    /// by (Codex), it is written down as it is heard: kept in the store, for a host that comes
    /// after this one, with the team its pane was told ([`BoardRuntime::team_told_kept`]). One
    /// that replaces another of the same harness (`/clear`, `/new` in its terminal: the one
    /// written down, or the new one it was started on, before its first idle) keeps the one left
    /// for its history and copies what was said in it, unless it held nothing (`session_used`,
    /// and what was looked at of it on disk before the board's turn: [`left_unused`]); and the
    /// terminal forgets what it knew of the session left ([`BoardRuntime::on_session_switched`]).
    /// Never called with `slots()` held: the ledger is never taken under it.
    pub(super) fn keep_the_agents_session(
        self: &Arc<Self>,
        member: &Member,
        key: PaneKey,
        heard: SessionToKeep,
        session: &str,
        checked: &lifecycle::ConvCheck,
    ) {
        self.keep_the_agents_session_with_proof(member, key, heard, session, checked, None);
    }

    /// Returns `true` when `task_id` names a persisted blind task (`tasks.blind == Some(true)`).
    pub(crate) fn key_is_blind_task(&self, task_id: Option<i64>) -> bool {
        task_id.is_some_and(|tid| self.board.ledger().task(tid).ok().flatten().is_some_and(|t| t.blind == Some(true)))
    }

    fn keep_the_agents_session_with_proof(
        self: &Arc<Self>,
        member: &Member,
        key: PaneKey,
        heard: SessionToKeep,
        session: &str,
        checked: &lifecycle::ConvCheck,
        proved: Option<(String, u64, Option<u64>)>,
    ) {
        // Persisted `--blind` (`B2` / T-1500): NEVER adopt an arbitrary/unverified client-supplied
        // session string into `conversations(member_id, task_id)`.
        if self.key_is_blind_task(key.task) || self.key_is_blind_task(heard.named.0) {
            return;
        }
        let SessionToKeep { named: (of_task, harness), runs, used: session_used, replaced_new } = heard;
        let ledger = self.board.ledger();
        if of_task.is_none() && !matches!(ledger.external_session_get(member.id), Ok(None)) {
            return;
        }
        // Written down already under the same name (each call of an agent's carries it, and
        // agy's hook at each turn's first model call): nothing is written again, and the time
        // its terminal was started on it stays the launch's.
        if matches!(
            ledger.conversation_of(member.id, of_task),
            Ok(Some((on, name))) if on == harness && name == session
        ) {
            return;
        }
        let now = self.board.now();
        type Kept = (Option<(String, String)>, Option<Arc<said::Pending>>);
        let kept = ledger.atomic(|| -> Result<Kept, cf_ledger::LedgerError> {
            if said::Owner::of(member).member(ledger, member.id)?.is_none() {
                return Ok((None, None));
            }
            let written = ledger.conversation_of(member.id, of_task)?;
            let began_at_ms = ledger.conversation_began(member.id, of_task)?;
            let left = conversation_left(written.as_ref(), (&harness, session));
            let unused = match &left {
                Some((on, name)) => left_unused(ledger, member.id, (on, name), session_used, checked)?,
                None => false,
            };
            let archived = keep_the_conversation_left(
                ledger,
                member,
                key,
                (&harness, session),
                written,
                began_at_ms,
                (runs.model.as_deref(), runs.effort.as_deref()),
                now,
                unused,
            )?;
            ledger.conversation_set(member.id, of_task, &harness, session, now)?;
            ledger.conversation_launched(member.id, of_task, runs.model.as_deref(), runs.effort.as_deref(), now)?;
            let archived = archived.map(|(on, name)| {
                let of = said::Conversation::new(member, on, name, None);
                self.pending_copies.register(of, began_at_ms, false)
            });
            Ok((left, archived))
        });
        let (left, archived) = match kept {
            Ok(kept) => kept,
            Err(err) => {
                tracing::warn!(op = "agent_conversation_set", error = %err, "board side-effect failed");
                return;
            }
        };
        if let Some(copy) = archived {
            self.copy_scheduled(vec![copy], None);
        }
        if left.is_some() || replaced_new {
            self.on_session_switched_keeping(
                key,
                session,
                proved.as_ref().map(|(pane_id, sel, conn)| (pane_id.as_str(), *sel, *conn)),
            );
            self.announce(member.id);
            // What waits for it may be told to its new session now.
            self.wake.notify_one();
        } else {
            // Written down after its pane was told the team: a start on it again has seen that
            // team (`BCC-05`).
            self.team_told_kept(key);
        }
    }

    /// What is known on disk of the conversation `member`'s terminal would leave for `session`,
    /// looked at before the board's turn ([`left_unused`]): only where the session is another
    /// than the one written down for it, of the same harness, and the terminal has not used the
    /// one it is in. Each other call (an agent's calls each carry their session) looks at
    /// nothing on disk.
    fn checked_before_leaving(&self, member: &Member, session: &str) -> lifecycle::ConvCheck {
        let key = self.key_of_caller(member);
        let named = self
            .slots()
            .get(&key)
            .and_then(|slot| slot.live.as_ref())
            .filter(|live| !live.session_used)
            .and_then(|live| live.session_slot.clone());
        let Some((of_task, harness)) = named else {
            return lifecycle::ConvCheck::Unchecked;
        };
        match self.board.ledger().conversation_of(member.id, of_task) {
            Ok(Some((on, name))) if on == harness && name != session => {
                self.check_conversation_off_turn(key).unwrap_or_default()
            }
            _ => lifecycle::ConvCheck::Unchecked,
        }
    }

    /// Whether `session` has a Codex rollout on disk whose first line parses as a root
    /// `session_meta` matching `session` (`CID-06`, `record::session_meta`). Called off-turn and
    /// off-slots.
    fn is_codex_root_rollout(&self, session: &str) -> bool {
        let Some(folders) = crate::history::Folders::of(&self.cfg.env) else {
            return false;
        };
        let place = folders.place(Path::new(""), None);
        let Some(path) = crate::history::record_path(&cf_harness::codex::Codex, &place, session) else {
            return false;
        };
        if path.extension().and_then(std::ffi::OsStr::to_str) == Some("zst") {
            return false;
        }
        let Some(first_line) = crate::history::read_first_line(&path) else {
            return false;
        };
        cf_harness::codex::record::session_meta(&first_line).is_some_and(|(id, _, _)| id == session)
    }

    pub fn handle(
        self: &Arc<Self>,
        pass: Option<&str>,
        project: Option<&str>,
        session: Option<&str>,
        op_id: Option<&str>,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        self.dispatch(None, pass, project, session, op_id, call)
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
        self.dispatch(Some(scope), pass, project, session, op_id, call)
    }

    fn dispatch(
        self: &Arc<Self>,
        bound: Option<&BoundMember>,
        pass: Option<&str>,
        project: Option<&str>,
        session: Option<&str>,
        op_id: Option<&str>,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        let is_explicit_task_read = matches!(call, BoardCall::Show { .. } | BoardCall::TaskShow { .. });
        let (caller, reply) = self.dispatch_raw(bound, pass, project, session, op_id, call)?;
        let mut reply = views::scope_reply(&caller, reply);
        if !is_explicit_task_read || !views::may_see_checks(&caller) {
            views::strip_checks_from_reply(&mut reply);
        }
        if matches!(&caller, Caller::Member(member) if self.key_is_blind_task(self.key_of_caller(member).task)) {
            views::mask_blind_reply(&mut reply);
        }
        Ok(reply)
    }

    fn dispatch_raw(
        self: &Arc<Self>,
        bound: Option<&BoundMember>,
        pass: Option<&str>,
        project: Option<&str>,
        session: Option<&str>,
        op_id: Option<&str>,
        call: BoardCall,
    ) -> Result<(Caller, BoardReply), BoardError> {
        // A dedicated socket never uses the legacy caller lookup (including its person
        // fallback). Serialize even a fast retry with Ready, replacement and retirement.
        let lock_turn = || self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let inbox = matches!(call, BoardCall::Inbox);
        let guarded = inbox || matches!(call, BoardCall::Ask { .. });
        // A standing hire commits its receipt with the member, then updates it with the
        // launch result before releasing the turn. Even fast replay must wait for that update.
        let standing_hire = match &call {
            BoardCall::MemberAdd { name, role, .. } if role.outlives_tasks() => Some(name.clone()),
            _ => None,
        };
        let hire_receipt = standing_hire.is_some() && op_id.is_some();
        // A plain terminal can also call during launch, before installation.
        // Wait for that turn before pinning the pane its Ask or Inbox came from.
        let auth = (bound.is_some() || guarded && pass.is_some() || hire_receipt).then(lock_turn);
        let (mut caller, validated_run_gen) = if let Some(scope) = bound {
            (Caller::Member(self.bound_caller(scope, pass)?), Some(scope.run_gen()))
        } else {
            if pass.is_some_and(|token| !token.starts_with(GRANT_PREFIX)) {
                return Err(BoardError::NotAllowed("a team member calls with its terminal's pass".to_owned()));
            }
            self.board.caller_with_run_gen(pass)?
        };
        self.note_call_from(&caller, pass, &call);
        // Refuse owner-only reads before inspecting or recording a member's session.
        if caller != Caller::Person {
            match call {
                BoardCall::Harnesses | BoardCall::Models { .. } => {
                    return Err(BoardError::NotAllowed("only the user may list harnesses and models".into()));
                }
                BoardCall::NativeSpecExport { .. } => {
                    return Err(BoardError::NotAllowed("only the user may export project specs".into()));
                }
                BoardCall::RoutineRuns { .. } | BoardCall::RoutinePreview { .. } => {
                    return Err(BoardError::NotAllowed("only the user may read a routine's runs and times".into()));
                }
                _ => {}
            }
        }
        // A Counsel lists the routines, as the user does, and drafts one for the user: refuse anyone
        // else as early.
        if !matches!(&caller, Caller::Member(member) if member.role.is_counsel()) {
            match call {
                BoardCall::RoutineList if caller != Caller::Person => {
                    return Err(BoardError::NotAllowed("only the user and Counsels may list routines".into()));
                }
                BoardCall::RoutineDraft { .. } => {
                    return Err(BoardError::NotAllowed("only a Counsel may draft a routine".into()));
                }
                _ => {}
            }
        }
        if let (Caller::Member(member), Some(id)) = (&caller, session) {
            if member.standing()
                && self.board.ledger().external_session_get(member.id)?.is_some_and(|bound| bound.session_id != id)
            {
                return Err(refused("this terminal is not running its imported session"));
            }
        }
        let legacy = match (&caller, bound) {
            (Caller::Member(member), None) if guarded => {
                let key = self.key_of_caller(member);
                let slots = self.slots();
                let live = slots.get(&key).and_then(|s| s.live.as_ref()).ok_or_else(|| route(Code::PaneGone))?;
                Some(LegacyRun { key, pane_id: live.pane_id.clone(), inbox })
            }
            _ => None,
        };
        // Persisted `--blind` (`B2`): authorize from the authenticated terminal's persisted task
        // BEFORE receipt lookup/replay, model/conversation prefetch, or any task/message lookup.
        let _ = self.authorize_blind_call(&caller, &call)?;
        let recovery = matches!(
            &call,
            BoardCall::MemberRetry { .. }
                | BoardCall::MemberRetrySchedule { .. }
                | BoardCall::MemberRetryCancel { .. }
                | BoardCall::MemberVerifyAccess { .. }
                | BoardCall::ProjectRetryQuota
        );
        if caller != Caller::Person {
            if matches!(call, BoardCall::TaskAssign { .. }) {
                return Err(BoardError::NotAllowed("only the person may reassign tasks".into()));
            }
            if matches!(call, BoardCall::TaskNew { assignee: Some(_), .. }) {
                return Err(BoardError::NotAllowed(
                    "only the person may assign a task by name. Use role and tier".into(),
                ));
            }
            if recovery
                || matches!(
                    call,
                    BoardCall::MemberSwitch { .. }
                        | BoardCall::MemberSwitchNow { .. }
                        | BoardCall::MemberChange { .. }
                        | BoardCall::MemberConsensusSet { .. }
                        | BoardCall::MemberAdd { .. }
                        | BoardCall::MembersAdd { .. }
                        | BoardCall::DefaultTeamGet
                        | BoardCall::DefaultTeamSet { .. }
                        | BoardCall::DefaultCounselGet
                        | BoardCall::DefaultCounselSet { .. }
                        | BoardCall::TeamApplyDefault { .. }
                        | BoardCall::ProjectStart { .. }
                        | BoardCall::ProjectThreadStart { .. }
                        | BoardCall::RoutineSave { .. }
                        | BoardCall::RoutineSetEnabled { .. }
                        | BoardCall::RoutineRemove { .. }
                        | BoardCall::RoutineRunNow { .. }
                )
            {
                let reason = match call {
                    BoardCall::ProjectStart { .. } => "only the person may start a project",
                    BoardCall::ProjectThreadStart { .. } => "only the person may start a thread",
                    BoardCall::DefaultTeamGet
                    | BoardCall::DefaultTeamSet { .. }
                    | BoardCall::TeamApplyDefault { .. } => "only the person may use the Default Team",
                    BoardCall::DefaultCounselGet | BoardCall::DefaultCounselSet { .. } => {
                        "only the person may use the Default Counsel"
                    }
                    BoardCall::MemberConsensusSet { .. } => {
                        "only the person may change who takes part in the Consensus Group"
                    }
                    BoardCall::RoutineSave { .. }
                    | BoardCall::RoutineSetEnabled { .. }
                    | BoardCall::RoutineRemove { .. }
                    | BoardCall::RoutineRunNow { .. } => "only the person may change or run a routine",
                    _ => "only the person may change or retry a team member",
                };
                return Err(BoardError::NotAllowed(reason.into()));
            }
        }
        // A dismissal changes only the person's read receipt. Refuse a member before
        // recording a session and leave failed terminal starts alone.
        let dismissing = matches!(call, BoardCall::QuestionDismiss { .. });
        if dismissing && caller != Caller::Person {
            return Err(BoardError::NotAllowed("only the person may dismiss a question".to_owned()));
        }
        // A Counsel's draft revised changes only its own text and revision (`T-606`): refuse anyone
        // else before recording a session, and leave failed terminal starts alone.
        let revising = matches!(call, BoardCall::MessageRevise { .. });
        if revising && !matches!(&caller, Caller::Member(member) if member.role.is_counsel()) {
            return Err(BoardError::NotAllowed(
                "only the Counsel that wrote a draft to the Chief may revise it".to_owned(),
            ));
        }
        // Explicit user-initiated copy to Counsel is strictly the person's alone (`ITCS-01`/`ITCS-02`):
        // refuse any member before checking terminal slots or recording a session.
        if matches!(call, BoardCall::CounselCopy { .. }) && caller != Caller::Person {
            return Err(BoardError::NotAllowed("only the user may send a copy to Counsel".to_owned()));
        }
        let is_browser_call = matches!(call, BoardCall::BrowserRun { .. } | BoardCall::BrowserDiagnose { .. });
        if is_browser_call {
            if let Caller::Member(member) = &caller {
                let key = self.key_of_caller(member);
                let has_live = self.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some();
                if !has_live {
                    return Err(BoardError::Refused(format!(
                        "{}'s terminal is gone: what was asked from it is not carried out",
                        member.name
                    )));
                }
            }
            // Dispatch browser actions completely OUTSIDE `self.turn` so slow browser operations
            // never block `Stop` or concurrent board calls, and skip receipts/replay, session
            // proofs, `rearm_failed_starts`, `touched`, and `wake.notify_one()` (`BCU-08`).
            drop(auth);
            let in_project = self.project_for(&caller, project)?;
            if in_project.archived {
                return Err(BoardError::Refused(
                    "this project is archived: browser tools cannot run on an archived project".to_owned(),
                ));
            }
            let reply = self.handle_browser_call(&caller, validated_run_gen, &in_project, call)?;
            return Ok((caller, reply));
        }
        if matches!(call, BoardCall::DesktopRun { .. } | BoardCall::DesktopStatus | BoardCall::DesktopDone) {
            if bound.is_some() {
                return Err(BoardError::NotAllowed(
                    "desktop tools are isolated from the member MCP connection; use the local cf4 desktop CLI"
                        .to_owned(),
                ));
            }
            // Agents reach the desktop only through `call_for_desktop`, which holds the caller's
            // OS-verified peer PID. No call on this path has one (`BCU-09`).
            return Err(desktop_needs_peer_pid());
        }
        let looks = only_looks(&call);
        let is_explicit_task_read = matches!(call, BoardCall::Show { .. } | BoardCall::TaskShow { .. });
        let mutating_memory = matches!(call, BoardCall::MemorySave { .. } | BoardCall::MemoryWithdraw { .. });
        let is_memory_call = matches!(
            call,
            BoardCall::MemorySearch { .. } | BoardCall::MemorySave { .. } | BoardCall::MemoryWithdraw { .. }
        );
        let caller_is_blind_task =
            matches!(&caller, Caller::Member(member) if self.key_is_blind_task(self.key_of_caller(member).task));
        let skip_session_side_effects = is_memory_call || caller_is_blind_task;
        let mut receipt_key = self.receipt_key_for(&caller, project, op_id, &call);
        // Fast-path replay before any pre-turn checks (e.g. a retried `TaskAccept` whose task
        // is already finished).
        let replay = |key: &Option<(String, String, String)>| -> Result<Option<BoardReply>, BoardError> {
            if let Some(run) = &legacy {
                run.check(self, pass)?;
            }
            let Some((scope, id, digest)) = key else { return Ok(None) };
            let reply = self.replay_receipt(scope, id, digest)?;
            if let Some(scope) = bound {
                self.check_member_line(scope, pass).map_err(route)?;
            }
            Ok(reply)
        };
        if let Some(reply) = replay(&receipt_key)? {
            return Ok((caller, reply));
        }
        drop(auth);
        // Probe harness model lists and saved session records OUTSIDE `self.turn` so slow
        // subprocesses and disk checks never stall concurrent board calls.
        let prefetched = self.prefetch_models(&caller, project, &call);
        let pre_convs = self.prefetch_conversations(&caller, project, &call);
        self.copy_before_leaving_harness(&caller, project, &call);
        let specs_of_source = self.capture_for_fork(&caller, project, &call);
        let imports = self.prepare_imports(&caller, project, &call);
        // A pre-turn refusal of a call that carries an `op_id`, held until the receipt is looked
        // at again under `self.turn`: the first try of the same call may hold the turn still.
        let mut refused_before_turn: Option<BoardError> = None;
        if let BoardCall::TaskAccept { task_id, .. } = &call {
            // Whether the caller may accept this task at all comes first: one who may not is
            // told so at once. Then the member's turn is waited for, before the board's own
            // turn is taken: a member that is finishing its turn makes board calls of its own.
            let may_accept = || -> Result<(), BoardError> {
                let named = project.map(str::to_owned);
                let in_project = self.project_for(&caller, named.as_deref())?;
                let task = self.board.may_accept(&caller, &in_project, Self::task_id(task_id)?)?;
                self.wait_for_the_terminal_to_rest(self.key_of_task(&task), task_id)
            };
            if let Err(err) = may_accept() {
                // An accept retried with its `op_id` while the first try still ends the task's
                // terminal (the task is finished, its receipt not yet written) waits for that
                // try's turn and is given its reply.
                if receipt_key.is_none() && bound.is_none() {
                    return Err(err);
                }
                refused_before_turn = Some(err);
            }
        }
        // What is on disk of a conversation the session this call names would leave, looked at
        // before the board's turn, and only where it may be left unused. Never runs on memory
        // calls or blind tasks (`B2` / T-1500).
        let checked_before = match (&caller, session) {
            (Caller::Member(member), Some(session)) if !skip_session_side_effects => {
                self.checked_before_leaving(member, session)
            }
            _ => lifecycle::ConvCheck::Unchecked,
        };
        // Whether `session` names a Codex root rollout on disk (`CID-06`), checked off-turn and
        // off-slots only when a live command-door pane could accept proof from this call.
        let root_rollout = match (&caller, session) {
            (Caller::Member(member), Some(session))
                if !skip_session_side_effects && (bound.is_some() || matches!(call, BoardCall::Started)) =>
            {
                let key = self.key_of_caller(member);
                let is_command_door = self
                    .slots()
                    .get(&key)
                    .and_then(|slot| slot.live.as_ref())
                    .is_some_and(|live| matches!(live.door, DeliveryDoor::Command { .. }));
                is_command_door && self.is_codex_root_rollout(session)
            }
            _ => false,
        };
        // A look can probe a harness or read history. Keep that work off the turn,
        // then validate its result before returning it or adopting its session.
        let mut _turn = (!looks).then(lock_turn);
        if let Some(scope) = bound {
            // Only a mutation keeps the lock through execution. Session probes
            // may have waited while this connection or its pane was replaced.
            let _look = looks.then(lock_turn);
            caller = Caller::Member(self.bound_caller(scope, pass)?);
        }
        // Re-enforce persisted `--blind` (`B2`) under `self.turn` after re-validating `caller`
        // and BEFORE any second receipt replay or ledger mutation.
        let _ = self.authorize_blind_call(&caller, &call)?;
        // A person's move of a held or exhausted task can wait off the turn for a verified stop.
        let held_ask = match &call {
            BoardCall::TaskAssign { task_id, .. } if !looks => self.held_to_give(&caller, project, task_id),
            _ => false,
        };
        let exhausted_ask = match &call {
            BoardCall::TaskAssign { task_id, .. } if !looks && !held_ask => {
                self.queued_to_reassign(&caller, project, task_id)
            }
            _ => false,
        };
        if !looks {
            // Recompute incarnation-bound receipt key under `self.turn` so a project removed &
            // recreated while waiting on `self.turn` never matches a stale incarnation.
            if is_incarnation_scoped_receipt(&call) {
                receipt_key = self.receipt_key_for(&caller, project, op_id, &call);
            }
            if let Some(reply) = replay(&receipt_key)? {
                return Ok((caller, reply));
            }
        }
        // Its `op_id` is this call's until its receipt is saved, through any wait off the turn:
        // claimed here alone, with the turn held and no receipt saved (`claim_op`). Declared
        // after `_turn`, so that every return gives it up before the turn.
        let claim = receipt_key.as_ref().map(|(scope, id, digest)| self.claim_op(scope, id, digest)).transpose()?;
        if let Some(err) = refused_before_turn {
            return Err(err);
        }
        let imports = imports?;
        if !looks {
            self.reprobe_unconfirmed_before_call(&mut _turn, &caller, project, &call);
        }
        let mut changes = Changes::default();
        if let (Caller::Member(member), false) = (&caller, looks) {
            // A member's call that changes something comes from that member's terminal (for a
            // member that takes tasks, the terminal of the task it calls from). One that waited
            // for the board's turn while its terminal was ended (its task was accepted, the
            // person stopped it) is not carried out for a terminal that is gone: a read done
            // then marked as read what nobody read.
            let key = self.key_of_caller(member);
            let slots = self.slots();
            let Some(live) = slots.get(&key).and_then(|slot| slot.live.as_ref()) else {
                return Err(BoardError::Refused(format!(
                    "{}'s terminal is gone: what was asked from it is not carried out",
                    member.name
                )));
            };
            if matches!(call, BoardCall::Inbox) {
                let read = InboxRead {
                    key,
                    pane_id: live.pane_id.clone(),
                    brief_revision: live.brief_revision,
                    rules_owed: live.rules_owed,
                    roster: None,
                    brought: live.read_this_turn.clone(),
                    early_read: live.early_read,
                };
                changes.inbox = Some(read);
            }
        }
        // A rolled-back Inbox or Ask must leave no trace of the caller's session.
        let is_started = matches!(call, BoardCall::Started);
        let mut woke_proof = false;
        let mut hear_session = || {
            // `MemorySearch`, `MemorySave`, and `MemoryWithdraw` NEVER persist sessions, prove
            // threads, or wake delivery; persisted `--blind` tasks NEVER adopt arbitrary
            // client-supplied session strings (`B2` / T-1500).
            if skip_session_side_effects {
                return;
            }
            let (Caller::Member(member), Some(session)) = (&caller, session) else { return };
            let key = self.key_of_caller(member);
            if self.key_is_blind_task(key.task) {
                return;
            }
            // A call made while its terminal is being started (Muse Code starts the board's
            // server as it starts, before its pane is in its slot; Claude Code's and Pi's hooks
            // run as it starts) is kept for that pane, which is told it as it is put in its
            // slot. With no terminal running or being started, nothing is kept.
            let (proved_info, to_keep) = match self.slots().get_mut(&key) {
                Some(TerminalSlot { live: Some(live), .. }) => {
                    let is_command_door = matches!(live.door, DeliveryDoor::Command { .. });
                    let (proved, conn_id, to_keep) = if root_rollout && is_command_door {
                        if let Some(conn_id) = bound.and_then(|scope| scope.proved_conn(live, pass)) {
                            let (proved, to_keep) = live.thread_proved(session, cf_engine::Proof::Call, Some(conn_id));
                            (proved, Some(conn_id), to_keep)
                        } else if bound.is_none() && is_started && pass == Some(live.grant.as_str()) {
                            let (proved, to_keep) = live.thread_proved(session, cf_engine::Proof::TurnEnd, None);
                            (proved, None, to_keep)
                        } else {
                            (false, None, live.session_heard(session))
                        }
                    } else {
                        (false, None, live.session_heard(session))
                    };
                    let info = proved.then(|| (live.pane_id.clone(), live.telling.selection(), conn_id));
                    (info, to_keep)
                }
                Some(slot) if slot.launching_dir.is_some() => {
                    slot.session_before = Some(session.to_owned());
                    (None, None)
                }
                _ => (None, None),
            };
            let proved_now = proved_info.is_some();
            if let Some(heard) = to_keep {
                let replaced_new = heard.replaced_new;
                self.keep_the_agents_session_with_proof(member, key, heard, session, &checked_before, proved_info);
                // Begun anew before its first idle: what waits for it may be told to it now,
                // whether or not its name could be written down.
                if replaced_new {
                    woke_proof = true;
                }
            }
            if proved_now {
                self.announce(member.id);
                woke_proof = true;
            }
        };
        let defer_session = bound.is_some() && looks || guarded;
        if !defer_session {
            hear_session();
        }
        changes.held = held_ask.then(|| super::held_assignment::HeldAsk::new(receipt_key.clone()));
        changes.exhausted = exhausted_ask.then(|| super::exhausted_assignment::ExhaustedAsk::new(receipt_key.clone()));
        let pure_ledger = is_pure_ledger_mutation(&call) && !held_ask && !exhausted_ask;
        let task_given_step = matches!(
            &call,
            BoardCall::TaskNew { assignee: Some(_), tier: None, .. }
                | BoardCall::TaskNew { assignee: None, tier: Some(_), .. }
                | BoardCall::TaskNew { assignee: None, tier: None, role: Some(_), .. }
                | BoardCall::TaskNew { after: Some(_), .. }
        );
        let mut post_commit_start: Option<(Project, String)> = None;
        let mut new_thread: Option<(Project, Vec<Member>)> = None;
        // An approval refused (of a draft revised since it was read, or one already sent) sends
        // nothing: its project's failed starts are rearmed only once it is saved (`T-669`).
        let approving = matches!(call, BoardCall::MessageApprove { .. });
        let execute = |changes: &mut Changes| -> Result<BoardReply, BoardError> {
            // Socket cancellation is independent of the turn, including while
            // waiting to enter the ledger transaction.
            if let Some(scope) = bound {
                self.check_member_line(scope, pass).map_err(route)?;
            }
            match call {
                BoardCall::ProjectLookup { dir } => {
                    let project = self.board.project_lookup(&caller, &self.project_folder(&dir)?)?;
                    Ok(BoardReply::Project { project: self.project_shown(&project, &caller) })
                }
                BoardCall::ProjectStart { dir, name, members, specs, sessions: _ } => {
                    if let Some(folder) =
                        specs.as_ref().and_then(|s| s.folder.as_deref()).map(str::trim).filter(|s| !s.is_empty())
                    {
                        cf_proto::check_specs_folder(folder).map_err(refused)?;
                    }
                    let dir = self.project_folder(&dir)?;
                    imports.check_dir(&dir)?;
                    // Any board already in the folder is another one.
                    let hires = self.checked_hires(&dir, None, members, &prefetched)?;
                    let (mut project, added) = self.board.project_start_with_sessions(
                        &caller,
                        &dir,
                        name.as_deref(),
                        &hires.members,
                        &hires.passes,
                        &hires.model_names,
                        &imports.seats,
                    )?;
                    if let Some(override_specs) = specs.filter(|s| !s.is_empty()) {
                        let (updated, _) = self.board.project_specs_set(
                            &caller,
                            &project,
                            override_specs.on,
                            override_specs.folder.as_deref(),
                            override_specs.variant,
                        )?;
                        project = updated;
                    }
                    let _ = self.register_project_incarnation(&project);
                    self.touched_in_the_list(&project);
                    let (chief_failed, not_started) = self.start_standing(&added, &imports);
                    Ok(BoardReply::ProjectStarted {
                        project: self.project_shown(&project, &caller),
                        chief_failed,
                        not_started,
                    })
                }
                BoardCall::ProjectThreadStart { name, description, fork } => {
                    let source = self.project_for(&caller, project)?;
                    self.project_folder(&source.dir)?;
                    let team = self.board.ledger().members(source.id)?;
                    let passes: Vec<String> = team.iter().map(|_| team::fresh_pass()).collect();
                    // Two threads never share a conversation.
                    let args_of = |member: &Member| match self.harnesses.get(member.harness.as_str()) {
                        Some(harness) => harness.args_without_conversation(&member.args),
                        None => member.args.clone(),
                    };
                    let asked = cf_engine::ThreadStart {
                        name: &name,
                        description: description.as_deref(),
                        fork,
                        passes: &passes,
                        args_of: &args_of,
                        active_specs: specs_of_source.as_deref(),
                    };
                    let (thread, team) = self.board.project_thread_start(&caller, &source, &asked)?;
                    let shown = self.project_shown(&thread, &caller);
                    new_thread = Some((thread, team));
                    Ok(BoardReply::ProjectStarted { project: shown, chief_failed: None, not_started: Vec::new() })
                }
                // A team member is shown its own board alone: not the host's others, those in
                // its very folder included.
                BoardCall::ProjectList => Ok(BoardReply::Projects {
                    projects: self
                        .board
                        .ledger()
                        .projects()?
                        .iter()
                        .filter(|project| match &caller {
                            Caller::Person => true,
                            Caller::Member(member) => project.id == member.project_id,
                        })
                        .map(|project| self.project_shown(project, &caller))
                        .collect(),
                }),
                BoardCall::Harnesses => {
                    let mut harnesses: Vec<HarnessView> = self
                        .harnesses
                        .values()
                        .map(|harness| {
                            let meta = harness.meta();
                            let probe = crate::readiness::probe_harness(&self.cfg.env, meta.program);
                            HarnessView {
                                id: meta.id.to_owned(),
                                display_name: meta.display_name.to_owned(),
                                installed: probe.installed,
                                supports_mcp: meta.capabilities.supports_mcp,
                                can_generate_images: meta.capabilities.can_generate_images,
                                version: probe.version,
                                readiness: Some(probe.readiness),
                                detail: probe.detail,
                            }
                        })
                        .collect();
                    harnesses.sort_by(|a, b| a.id.cmp(&b.id));
                    Ok(BoardReply::Harnesses { harnesses })
                }
                BoardCall::Models { harness, refresh } => {
                    self.known_harness(&harness)?;
                    let (listing, read) = self.models_of(&harness, refresh);
                    Ok(BoardReply::Models { harness, listing, read })
                }
                BoardCall::SpecsGet => {
                    let app = self.board.app_specs(&caller)?;
                    Ok(BoardReply::SpecsSettings { settings: self.specs_settings_view(app) })
                }
                // Kept for legacy callers: the saved setting names the folder the specs viewer reads
                // legacy specs from. No role brief or launch reads it (`[NS-05]`).
                BoardCall::SpecsSet { on, folder, variant } => {
                    let before_app = self.board.app_specs(&caller)?;
                    let projects = self.board.ledger().projects()?;
                    let next_app = self.board.app_specs_set(&caller, on, folder.as_deref(), variant)?;
                    for proj in
                        projects.iter().filter(|p| p.effective_specs(&before_app) != p.effective_specs(&next_app))
                    {
                        self.touched(proj);
                    }
                    Ok(BoardReply::SpecsSettings { settings: self.specs_settings_view(next_app) })
                }
                // Project-less, like the specs defaults: the person's alone (the board refuses
                // any member), for every project on this host.
                BoardCall::GlobalRulesGet => {
                    let state = self.board.global_rules_state(&caller)?;
                    Ok(BoardReply::GlobalRules { settings: global_rules_view(state), notified: Vec::new() })
                }
                BoardCall::GlobalRulesSet { all, roles, consensus_coordinator } => {
                    // Only compared with what is saved, which the board saves for the person alone.
                    let before = self.board.ledger().global_rules_state().unwrap_or_default();
                    let after = self.board.global_rules_set_state(
                        &caller,
                        all.as_deref(),
                        &roles,
                        consensus_coordinator.as_deref(),
                    )?;
                    let notified =
                        self.notify_global_rules_changed(&before.rules, &after.rules, &mut changes.briefs)?;
                    Ok(BoardReply::GlobalRules { settings: global_rules_view(after), notified })
                }
                BoardCall::DefaultTeamGet => {
                    let team = self.board.default_team(&caller)?;
                    Ok(BoardReply::DefaultTeam {
                        members: team.as_ref().map(team::default_specs),
                        revision: team.as_ref().map(cf_ledger::DefaultTeam::revision),
                    })
                }
                BoardCall::DefaultTeamSet { expected_revision, members } => {
                    self.default_team_save(&caller, expected_revision.as_deref(), &members, &prefetched, changes)
                }
                BoardCall::DefaultCounselGet => {
                    Ok(BoardReply::DefaultCounsel { config: self.board.default_counsel(&caller)? })
                }
                BoardCall::DefaultCounselSet { config } => self.default_counsel_save(&caller, config),
                other => {
                    let named = project.map(str::to_owned);
                    let project = self.project_for(&caller, named.as_deref())?;
                    // Start and Switch do it themselves, once the stop guard has passed.
                    let starting = matches!(
                        other,
                        BoardCall::MemberStart { .. }
                            | BoardCall::MemberSwitch { .. }
                            | BoardCall::MemberSwitchNow { .. }
                    );
                    // Archiving, restoring, or maintaining project memory starts nothing: none of
                    // them rearms failed terminal starts or wakes terminals/delivery.
                    let archiving = matches!(other, BoardCall::ProjectArchive | BoardCall::ProjectRestore);
                    // Reading what waits for the person is no act on the team either.
                    if caller == Caller::Person
                        && !project.archived
                        && !looks
                        && !dismissing
                        && !starting
                        && !inbox
                        && !recovery
                        // A reassignment depends on the existing delivery or stop evidence.
                        // Resetting it here would change a refusal and could restart the old holder.
                        && !exhausted_ask
                        && !held_ask
                        && !archiving
                        && !mutating_memory
                    {
                        // Reset failed_starts ONLY for this project's members (`ARCH-09`).
                        let member_ids: HashSet<i64> =
                            self.board.ledger().members(project.id)?.into_iter().map(|member| member.id).collect();
                        if approving {
                            changes.rearmed = member_ids;
                        } else {
                            self.rearm_failed_starts(&member_ids);
                        }
                    }
                    let in_the_list = matches!(
                        other,
                        BoardCall::ProjectRename { .. }
                            | BoardCall::ProjectDescribe { .. }
                            | BoardCall::ProjectAutoQuotaRecovery { .. }
                            | BoardCall::ProjectSpecsSet { .. }
                            | BoardCall::ProjectRemove
                            | BoardCall::ProjectResume
                            | BoardCall::ProjectClose
                            | BoardCall::ProjectArchive
                            | BoardCall::ProjectRestore
                    );
                    let reply =
                        self.in_project((&caller, pass), &project, other, &prefetched, &pre_convs, &imports, changes)?;
                    if let Some(coord_name) = standing_hire {
                        post_commit_start = Some((project.clone(), coord_name));
                    }
                    if in_the_list {
                        self.touched_in_the_list(&project);
                    } else if dismissing || revising || guarded || recovery {
                        // Publish the new unread count, or the draft's new text, only once its
                        // receipt is saved.
                        changes.touched_after_commit.push(project);
                    } else if !looks && !mutating_memory {
                        self.touched(&project);
                    }
                    Ok(reply)
                }
            }
        };
        let mut reply = if pure_ledger {
            // Validate the run last, inside the same transaction as mark_read, the
            // turn marker and any op_id. A lost pane rolls all of them back.
            self.board.ledger().atomic(|| -> Result<BoardReply, BoardError> {
                let mut reply = views::scope_reply(&caller, execute(&mut changes)?);
                if !is_explicit_task_read || !views::may_see_checks(&caller) {
                    views::strip_checks_from_reply(&mut reply);
                }
                if let Some((scope, id, digest)) = &receipt_key {
                    let reply_json = serde_json::to_string(&reply)
                        .map_err(|e| BoardError::Refused(format!("failed to serialize receipt: {e}")))?;
                    self.board.ledger().operation_receipt_put(scope, id, digest, &reply_json, self.board.now())?;
                }
                if let Some(run) = &legacy {
                    run.check(self, pass)?;
                }
                if let Some(scope) = bound.filter(|_| guarded) {
                    self.bound_caller(scope, pass)?;
                }
                Ok(reply)
            })?
        } else {
            let mut result = execute(&mut changes);
            if let Some(join) = changes.held.as_mut().and_then(|ask| ask.join.take()) {
                // Recheck the project after the wait. Only the person can reach either move.
                let confirmed = self.off_turn(&mut _turn, || join.wait());
                let now = self.project_for(&caller, project).map(|p| (caller.clone(), p));
                result = self.finish_held_join(join, confirmed, now);
            }
            if let Some(stop) = changes.exhausted.as_mut().and_then(|ask| ask.stop.take()) {
                let gone = self.off_turn(&mut _turn, || self.end_protected_run(&stop.run));
                let now = self.project_for(&caller, project).map(|p| (caller.clone(), p));
                result = self.finish_exhausted_stop(stop, gone, now);
            }
            if let Some(taken) = changes.person_switch.take() {
                // Retire-before-replace off the turn (`SW-01`): stop outgoing terminal/leftovers,
                // sync outgoing transcript & resolve specs off-turn, then commit only on proven stop.
                let member_id = taken.member_id;
                let outcome = self.off_turn(&mut _turn, || self.end_person_switch(&taken));
                let start = self.finish_person_switch(*taken, outcome)?;
                let member = self
                    .board
                    .ledger()
                    .member(member_id)?
                    .ok_or_else(|| BoardError::NotFound(format!("no team member {member_id}")))?;
                result = Ok(BoardReply::MemberSwitched { member: self.member_view(&member, Viewer::Person)?, start });
            }
            if let Some(taken) = changes.start_person_switch.take() {
                // `MemberStart` with a pending Switch and `slot.live.is_none()` (`BLKR-2`):
                // reap leftovers, sync transcript and specs off-turn, commit to the new harness,
                // and start the new harness directly — never launching the old outgoing harness.
                let member_id = taken.member_id;
                let key = taken.key;
                let outcome = self.off_turn(&mut _turn, || self.end_person_switch(&taken));
                let failed = match self.finish_person_switch(*taken, outcome) {
                    Err(why) => Some(why.to_string()),
                    Ok(Some(cf_proto::SwitchStart::Spawned)) => None,
                    Ok(Some(cf_proto::SwitchStart::StartFailed { why })) => Some(why),
                    Ok(_) => {
                        let current = self
                            .board
                            .ledger()
                            .member(member_id)?
                            .ok_or_else(|| BoardError::NotFound(format!("no team member {member_id}")))?;
                        if !current.stopped && !self.is_paused(current.project_id) && self.has_place_for(&current, key)
                        {
                            self.board.started_again(current.id, None)?;
                            self.start_pane_with(&current, key, None, lifecycle::ConvCheck::ForceNew);
                            self.slots().get(&key).filter(|slot| slot.live.is_none()).map(|slot| {
                                slot.start_error.clone().unwrap_or_else(|| "terminal failed to start".to_owned())
                            })
                        } else {
                            None
                        }
                    }
                };
                let current = self
                    .board
                    .ledger()
                    .member(member_id)?
                    .ok_or_else(|| BoardError::NotFound(format!("no team member {member_id}")))?;
                result = Ok(BoardReply::MemberStarted { member: self.member_view(&current, Viewer::Person)?, failed });
            }
            if let Some(recheck) = changes.unconfirmed_recheck.take() {
                let gone: Vec<bool> = self
                    .off_turn(&mut _turn, || recheck.runs.iter().map(|(_, run)| self.end_protected_run(run)).collect());
                self.finish_unconfirmed_protected_rechecks(&recheck, &gone, result.as_mut().ok());
            }
            let desktop_revs = std::mem::take(&mut changes.desktop_revocations);
            if !desktop_revs.is_empty() {
                let desktop_gone = self.off_turn(&mut _turn, || {
                    desktop_revs.into_iter().fold(true, |acc, rev| acc & rev.wait_sync(Some(&self.rt)))
                });
                if !desktop_gone {
                    if let Ok(
                        BoardReply::MemberStopped { all_ended, .. }
                        | BoardReply::ProjectClosed { all_ended, .. }
                        | BoardReply::ProjectRemoved { all_ended, .. },
                    ) = result.as_mut()
                    {
                        *all_ended = false;
                    }
                }
            }
            let _look = (looks && bound.is_some()).then(lock_turn);
            if let Some(scope) = bound.filter(|_| looks) {
                self.bound_caller(scope, pass)?;
                hear_session();
            }
            let reply = result?;
            if let (Caller::Member(member), BoardReply::RoleBrief { revision, .. }) = (&caller, &reply) {
                // Given to its own terminal, by the grant it runs with: the session it is in has the
                // brief now, and its next read does not bring it again.
                let key = self.key_of_caller(member);
                let mut slots = self.slots();
                let live = slots.get_mut(&key).and_then(|slot| slot.live.as_mut());
                if let Some(live) = live.filter(|live| Some(live.grant.as_str()) == pass) {
                    live.brief_revision = *revision;
                    live.briefed = true;
                    live.needs_role_boot = false;
                    live.rules_owed = changes.rules_owed;
                }
            }
            let mut reply = views::scope_reply(&caller, reply);
            if !is_explicit_task_read || !views::may_see_checks(&caller) {
                views::strip_checks_from_reply(&mut reply);
            }
            if let Some((scope, id, digest)) = &receipt_key {
                if let Ok(reply_json) = serde_json::to_string(&reply) {
                    let _ = self.board.ledger().operation_receipt_put(scope, id, digest, &reply_json, self.board.now());
                }
            }
            reply
        };
        if guarded && bound.is_none_or(|scope| self.check_member_line(scope, pass).is_ok()) {
            hear_session();
        }
        // The change and its receipt are saved. Rearmed before the turn is released, so the
        // pass it wakes may start a terminal that had given up, to bring an approved draft say.
        self.rearm_failed_starts(&changes.rearmed);
        if let Some(read) = changes.inbox {
            read.committed(self, matches!(reply, BoardReply::Inbox { again: true, .. }), bound.is_some());
        }
        for member_id in changes.removed {
            changes.desktop_revocations.push(self.clear_after_removal(member_id));
        }
        for project in &changes.touched_after_commit {
            self.touched(project);
        }
        self.briefs_changed(changes.briefs);
        // A process may only start after the entire claim and its receipt commit.
        for attempt in changes.quota_retries {
            let key = PaneKey { member: attempt.member_id, task: attempt.task_id };
            let checked = pre_convs.get(&key).cloned();
            self.launch_retry(attempt, checked);
        }
        for (member_id, tasks) in changes.moved_tasks {
            self.relaunch_moved(member_id, &tasks);
            self.show_member_again(&mut reply, member_id, receipt_key.as_ref());
        }
        if let Some((proj, coord_name)) = post_commit_start {
            // Start newly hired standing seats AFTER SQLite commit so no process spawn ever runs
            // inside `ledger.atomic` (`A2-03`, `#6`).
            if !self.is_paused(proj.id) {
                if let Ok(Some(member)) = self.board.ledger().member_by_name(proj.id, &coord_name) {
                    if member.standing() {
                        self.start_added(&member, &imports);
                        self.touched(&proj);
                        self.show_member_again(&mut reply, member.id, receipt_key.as_ref());
                    }
                }
            }
        }
        if let Some((thread, team)) = new_thread {
            let _ = self.register_project_incarnation(&thread);
            self.touched_in_the_list(&thread);
            let starts = self.start_standing(&team, &external_sessions::Imports::default());
            if let BoardReply::ProjectStarted { chief_failed, not_started, .. } = &mut reply {
                (*chief_failed, *not_started) = starts;
            }
            self.keep_reply_again(&reply, receipt_key.as_ref());
        }
        if task_given_step {
            self.board.step("a task given, not yet answered");
        }
        if !changes.desktop_revocations.is_empty() {
            self.off_turn(&mut _turn, || {
                for revocation in changes.desktop_revocations {
                    revocation.wait_sync(Some(&self.rt));
                }
            });
        }
        // Its receipt is saved: the `op_id` is given up while the turn is still held.
        drop(claim);
        // Release `self.turn` BEFORE notifying the delivery loop so any `try_lock()` in `deliver()`
        // that raced with this mutation is guaranteed a fresh pass after `_turn` is free.
        // `MemorySave` and `MemoryWithdraw` NEVER wake terminals or the delivery loop.
        let wake = (_turn.is_some() && !mutating_memory) || woke_proof;
        // A reply, a Stop or a run begun by hand changes whom a routine waits for.
        if _turn.is_some() {
            self.wake_awaited();
        }
        drop(_turn);
        if wake {
            self.wake.notify_one();
        }
        Ok((caller, reply))
    }

    /// Starts the terminals of a new project's Chief and Counsels, so that the person can brief them at
    /// once. Gives why the Chief's did not start, and which others did not.
    fn start_standing(
        self: &Arc<Self>,
        team: &[Member],
        imports: &external_sessions::Imports,
    ) -> (Option<String>, Vec<cf_proto::board::NotStarted>) {
        let mut chief_failed = None;
        let mut not_started = Vec::new();
        for member in team.iter().filter(|member| member.standing()) {
            self.start_added(member, imports);
            let failed = self
                .slots()
                .get(&PaneKey::own(member.id))
                .filter(|slot| slot.live.is_none())
                .map(|slot| slot.start_error.clone().unwrap_or_else(|| "terminal failed to start".to_owned()));
            match (member.role, failed) {
                (MemberRole::Chief, failed) => chief_failed = failed,
                (_, Some(why)) => not_started.push(cf_proto::board::NotStarted { member: member.name.clone(), why }),
                (_, None) => {}
            }
        }
        (chief_failed, not_started)
    }

    /// Keeps a reply that says what followed its commit in the receipt, for a retry of its call.
    fn keep_reply_again(&self, reply: &BoardReply, receipt: Option<&(String, String, String)>) {
        if let (Some((scope, id, digest)), Ok(json)) = (receipt, serde_json::to_string(reply)) {
            let kept = self.board.ledger().operation_receipt_update_reply(scope, id, digest, &json);
            warn_err("receipt_reply_again", kept);
        }
    }

    /// Shows a member as it is once what its call's commit let be started is, in the reply to that
    /// call and in its receipt. The change stands: a view that fails leaves both as they were.
    fn show_member_again(&self, reply: &mut BoardReply, member_id: i64, receipt: Option<&(String, String, String)>) {
        let shown = match reply {
            BoardReply::Member { member } | BoardReply::MemberChanged { member } => std::slice::from_mut(member),
            BoardReply::Members { members } => members,
            _ => return,
        };
        let ledger = self.board.ledger();
        let again = || -> Result<Option<cf_proto::MemberView>, BoardError> {
            ledger.member(member_id)?.map(|member| self.member_view(&member, Viewer::Person)).transpose()
        };
        let now = match again() {
            Ok(now) => now,
            Err(error) => return tracing::warn!(member = member_id, %error, "could not show the member again"),
        };
        let Some(now) = now else { return };
        let Some(shown) = shown.iter_mut().find(|shown| shown.name == now.name) else { return };
        *shown = now;
        self.keep_reply_again(reply, receipt);
    }

    /// Before `execute` checks `start_blocked` / `ends_unconfirmed` on explicit person recovery
    /// calls (`MemberSwitch { now: true }`, `MemberSwitchNow`, `MemberStart`): re-probes eligible
    /// `EndUnconfirmed` protected runs (`BLKR-1`) or unconfirmed leftovers (`BLKR-2`) completely
    /// off-turn, never holding `self.turn` during OS process teardown and never calling
    /// `detach_pane(key, None)` (preserving `turns_under_way`).
    fn reprobe_unconfirmed_before_call<'a>(
        &'a self,
        turn: &mut Option<std::sync::MutexGuard<'a, ()>>,
        caller: &Caller,
        project: Option<&str>,
        call: &BoardCall,
    ) {
        if *caller != Caller::Person {
            return;
        }
        let clear_confirmed_slot = |key: PaneKey| {
            if let Some(slot) = self.slots().get_mut(&key) {
                if slot.live.is_none() && slot.stop_guard.is_none() {
                    slot.ends_unconfirmed = false;
                    if slot.start_error.as_deref() == Some(lifecycle::STOP_NOT_CONFIRMED) {
                        slot.start_error = None;
                    }
                }
            }
        };
        let reprobe_protected =
            |turn: &mut Option<std::sync::MutexGuard<'a, ()>>, key: PaneKey, run: cf_ledger::StopRun| {
                let gone = self.off_turn(turn, || self.end_protected_run(&run));
                self.stop_guard_end(key, &run.pane_id, run.run_gen, gone);
                if gone {
                    clear_confirmed_slot(key);
                }
            };
        let reprobe_leftovers = |turn: &mut Option<std::sync::MutexGuard<'a, ()>>, key: PaneKey| {
            warn_err(
                "revoke_slot_grants_reprobe",
                self.board.ledger().run_grant_revoke_for(key.member, key.task, self.board.now()),
            );
            let gone = self.off_turn(turn, || {
                self.end_taken_pane(key, None)
                    && self.desktop.revoke_member_sync(Some(&self.rt), key.member, key.task, "reprobe leftovers")
                    && self.start_blocked(key).is_none()
            });
            if gone {
                clear_confirmed_slot(key);
            }
        };
        let has_unconfirmed_leftovers = |key: PaneKey| {
            self.slots().get(&key).is_some_and(|slot| {
                slot.ends_unconfirmed
                    && slot.live.is_none()
                    && slot.stop_guard.is_none()
                    && slot.person_switch.as_ref().is_none_or(|ps| !ps.waiting)
            })
        };
        match call {
            BoardCall::MemberSwitch { name, harness, now: true, .. } => {
                if self.known_harness(harness).is_err() {
                    return;
                }
                let Ok(in_project) = self.project_for(caller, project) else { return };
                let Ok(member) = self.board.member_to_switch(caller, &in_project, name) else { return };
                let key = PaneKey::own(member.id);
                if let Some(run) = self.standing_unconfirmed_protected_run(key, false) {
                    reprobe_protected(turn, key, run);
                    return;
                }
                if has_unconfirmed_leftovers(key) && self.start_blocked(key).is_none() {
                    reprobe_leftovers(turn, key);
                }
            }
            BoardCall::MemberSwitchNow { name } => {
                let Ok(in_project) = self.project_for(caller, project) else { return };
                let Ok(member) = self.board.member_to_switch(caller, &in_project, name) else { return };
                if self.board.ledger().switch_of(member.id).ok().flatten().is_none() {
                    return;
                }
                let key = PaneKey::own(member.id);
                if let Some(run) = self.standing_unconfirmed_protected_run(key, false) {
                    reprobe_protected(turn, key, run);
                }
            }
            BoardCall::MemberStart { name } => {
                let Ok(in_project) = self.project_for(caller, project) else { return };
                let Ok(member) = self.board.member_to_stop_or_start(caller, &in_project, name, "start a team member")
                else {
                    return;
                };
                if in_project.archived || self.is_paused(in_project.id) {
                    return;
                }
                if member.standing() {
                    let key = PaneKey::own(member.id);
                    if let Some(run) = self.standing_unconfirmed_protected_run(key, true) {
                        reprobe_protected(turn, key, run);
                    }
                }
                if self.member_start_blocked(&member).is_some() {
                    return;
                }
                let leftover_keys: Vec<PaneKey> =
                    self.keys_of(&member).into_iter().filter(|key| has_unconfirmed_leftovers(*key)).collect();
                for key in leftover_keys {
                    reprobe_leftovers(turn, key);
                }
            }
            _ => {}
        }
    }

    /// Changes what a member runs on, with everything that follows from it: what becomes of its
    /// tasks under way is [`Board::member_change_with_stuck`]'s to say, and those that begin again
    /// on another harness are started there once the change is committed. What waits in line is the
    /// caller's to give, once its whole change is made.
    pub(super) fn change_member(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        new_name: Option<&str>,
        runs: &cf_engine::Runs<'_>,
        changes: &mut Changes,
    ) -> Result<Member, BoardError> {
        let board = &self.board;
        let was = board.ledger().member_by_name(project.id, name)?;
        let stuck = was.as_ref().map(|was| self.stuck_tasks(was)).transpose()?.unwrap_or_default();
        let (member, moved) = board.member_change_with_stuck(caller, project, name, new_name, runs, Some(&stuck))?;
        if !moved.is_empty() {
            changes.moved_tasks.push((member.id, moved));
        }
        // The later of the two acts stands: a Switch that waited is not done, where what the
        // member runs on was changed (a Save of its name alone is no such change). Changing
        // harness/model/effort also clears any active cooldown (`TEAM-34`).
        let on = |member: &Member| (member.harness.clone(), self.runs_on(member));
        if was.as_ref().map(on) != Some(on(&member)) {
            board.ledger().switch_clear(member.id)?;
            if let Some(slot) = self.slots().get_mut(&PaneKey::own(member.id)) {
                if slot.person_switch.as_ref().is_some_and(|ps| !ps.waiting) {
                    slot.person_switch = None;
                }
            }
            board.ledger().member_cooldown_clear(member.id)?;
            self.error_streaks.clear(member.id);
        }
        self.change_when_at_rest(&member);
        Ok(member)
    }

    /// The person's act, or a routine that waits for them now, lets these members' terminals that
    /// failed to start be tried again (`ARCH-09`: only the project's own members).
    pub(super) fn rearm_failed_starts(&self, member_ids: &HashSet<i64>) {
        for (key, slot) in self.slots().iter_mut() {
            if member_ids.contains(&key.member) {
                slot.failed_starts = 0;
            }
        }
    }

    /// A cancelled task's terminal is over: its handoff, grant, pane and slot (with any quota
    /// wait of the pane's) are gone, and what it said is copied before its launch folder is
    /// removed. The member retains its account cooldown.
    fn cancelled_terminal_ended(
        self: &Arc<Self>,
        project: &Project,
        cancelled: &cf_ledger::Task,
        pre_conv: Option<Arc<said::Pending>>,
    ) -> Result<Option<crate::lease::DesktopRevocation>, BoardError> {
        let board = &self.board;
        let Some(assignee_id) = cancelled.assignee else {
            return Ok(None);
        };
        let now = board.now();
        let desktop_rev = self.desktop.fence_member(assignee_id, Some(cancelled.id), "task cancelled");
        warn_err("revoke_grant_cancel", board.ledger().run_grant_revoke_for(assignee_id, Some(cancelled.id), now));
        let key = PaneKey { member: assignee_id, task: Some(cancelled.id) };
        let member = board.ledger().member(assignee_id).ok().flatten();
        let own_dir = || member.as_ref().map(|m| self.launch_dir(project, m, key));
        // A terminal the host holds is ended. One with no slot (in line behind its member's other
        // task, not read yet, or run before the host started again) has no pane to end: ending
        // one would end its member's turn under way in another. What it said is copied all the
        // same, and the launch folder it ran in removed: found as its start found it, an agy task
        // that took up an earlier task's conversation in that task's.
        let ran_in = || {
            let kept = pre_conv.as_ref().map(|conv| conv.of.name.as_str());
            member.as_ref().map(|m| self.launch_dir_for_start(project, m, key, kept))
        };
        let cleanup = if self.slots().contains_key(&key) {
            // The folder its pane ran in, read before the pane is ended: a task that took up an
            // earlier task's agy conversation ran in that task's.
            let live_dir = self.live_launch_dir(key);
            let gone = self.end_pane(key);
            self.forget_slot(key);
            if gone {
                live_dir.or_else(own_dir)
            } else {
                None
            }
        } else {
            ran_in()
        };
        if let Some(conv) = pre_conv {
            self.copy_scheduled(vec![conv], cleanup);
        } else if let Some(dir) = cleanup {
            self.remove_launch_dir_if_unused(&dir);
        }
        Ok(Some(desktop_rev))
    }

    pub(super) fn task_id(text: &str) -> Result<i64, BoardError> {
        parse_label('T', text).ok_or_else(|| BoardError::NotFound(format!("{text:?} does not name a task (T-<n>)")))
    }

    fn task_id_no_echo(text: &str, what: &str) -> Result<i64, BoardError> {
        parse_label('T', text).ok_or_else(|| refused(format!("invalid {what} (expected T-<n>)")))
    }

    fn memory_handle_no_echo(text: &str) -> Result<i64, BoardError> {
        cf_proto::parse_memory_label(text).ok_or_else(|| refused("invalid memory handle (expected M-<n>)"))
    }

    /// Whether `msg`'s recipient terminal is currently mid-turn (`Hold::Working`), so the newly
    /// queued message will wait until the current turn ends or before finish (`ITCS-02`).
    ///
    /// Obeys strict lock order (`ledger` -> `slots()`): resolves the recipient member before
    /// acquiring `self.slots()`.
    fn recipient_is_working(&self, msg: &cf_ledger::Message) -> bool {
        if msg.withheld.is_some() {
            return false;
        }
        let Party::Member(member_id) = msg.to else {
            return false;
        };
        let Ok(Some(member)) = self.board.ledger().member(member_id) else {
            return false;
        };
        let key =
            if member.standing() { PaneKey::own(member_id) } else { PaneKey { member: member_id, task: msg.task_id } };
        let now_ms = self.uptime_ms().as_u64();
        self.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some_and(|live| {
            live.telling.held(now_ms, Some(msg.id)) == Some(cf_engine::Hold::Working)
                || (live.telling.in_turn() && live.telling.state() == Some(ProgramState::Working))
        })
    }

    /// One board message, without opening a harness record or acknowledging the inbox.
    /// The person and Counsel may look across the project without naming a member.
    fn history_message(
        &self,
        caller: &Caller,
        project: &Project,
        member: Option<&Member>,
        who: &str,
        raw: &str,
    ) -> Result<cf_ledger::Message, BoardError> {
        let id = parse_label('m', raw)
            .ok_or_else(|| BoardError::NotFound(format!("{raw:?} does not name a message (m-<n>)")))?;
        self.board.authorize_message_by_id(caller, project, member, id, who)
    }

    #[allow(clippy::too_many_arguments)]
    fn in_project(
        self: &Arc<Self>,
        (caller, pass): (&Caller, Option<&str>),
        project: &Project,
        call: BoardCall,
        prefetched: &HashMap<String, cf_proto::ModelListing>,
        pre_convs: &HashMap<PaneKey, lifecycle::ConvCheck>,
        imports: &external_sessions::Imports,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let board = &self.board;
        let message = |m| -> Result<BoardReply, BoardError> {
            Ok(BoardReply::Message { message: board.message_view(&m)?, queued_while_working: false })
        };
        let task = |t| -> Result<BoardReply, BoardError> {
            let mut view = board.task_view(&t)?;
            view.checks.clear();
            Ok(BoardReply::Task { task: view })
        };
        // `task show`'s alone: who owns the task, and whether its caller does, so that the next
        // step it may take is said (`BCC-04`). `checks` (IDs only) are kept ONLY for the person
        // and the Chief.
        let shown = |t| -> Result<BoardReply, BoardError> {
            let mut view = board.task_view(&t)?;
            if !views::may_see_checks(caller) {
                view.checks.clear();
            }
            let owner = board.owner_of(&t)?;
            view.owner = Some(board.party_name(owner)?);
            view.caller_owns = owner == caller.party();
            Ok(BoardReply::Task { task: view })
        };
        match call {
            BoardCall::ProjectLookup { .. }
            | BoardCall::ProjectStart { .. }
            | BoardCall::ProjectThreadStart { .. }
            | BoardCall::ProjectList
            | BoardCall::Harnesses
            | BoardCall::Models { .. }
            | BoardCall::SpecsGet
            | BoardCall::SpecsSet { .. }
            | BoardCall::GlobalRulesGet
            | BoardCall::GlobalRulesSet { .. }
            | BoardCall::DefaultTeamGet
            | BoardCall::DefaultTeamSet { .. }
            | BoardCall::DefaultCounselGet
            | BoardCall::DefaultCounselSet { .. } => Err(refused("this call is not about one project")),
            BoardCall::ConsensusAsk { kind, round, title, question, context, to, parent, replace } => {
                let ask = cf_engine::ConsensusAsk { kind, round, title, question, context, to, parent, replace };
                self.consensus_round(caller, project, board.consensus_ask(caller, project, &ask)?, false)
            }
            BoardCall::ConsensusAmend { round, body } => {
                self.consensus_round(caller, project, board.consensus_amend(caller, project, round, &body)?, false)
            }
            BoardCall::ConsensusNote { title, question, context } => {
                let noted = board.consensus_note(caller, project, &title, &question, context.as_deref())?;
                self.consensus_round(caller, project, noted, false)
            }
            BoardCall::ConsensusClose { round, synthesis } => {
                let closed = board.consensus_close(caller, project, round, synthesis.as_deref())?;
                self.consensus_round(caller, project, closed, false)
            }
            BoardCall::ConsensusReply { round, body } => {
                let (round, amended) = board.consensus_reply(caller, project, round, &body)?;
                self.consensus_round(caller, project, round, amended)
            }
            BoardCall::ConsensusClarify { round, body } => {
                let (round, amended) = board.consensus_clarify(caller, project, round, &body)?;
                self.consensus_round(caller, project, round, amended)
            }
            BoardCall::ConsensusSkip { round, member } => {
                self.consensus_round(caller, project, board.consensus_skip(caller, project, round, &member)?, false)
            }
            BoardCall::ConsensusSummarizeNow { round } => {
                self.consensus_round(caller, project, board.consensus_summarize_now(caller, project, round)?, false)
            }
            BoardCall::ConsensusShow { round } => {
                self.consensus_round(caller, project, board.consensus_show(caller, project, round)?, false)
            }
            BoardCall::ConsensusSearch { query, before, limit } => {
                let (rounds, total_matches, has_more) =
                    board.consensus_search(caller, project, query.as_deref(), before, limit)?;
                Ok(BoardReply::ConsensusSearch { rounds, total_matches, has_more })
            }
            BoardCall::ConsensusList => {
                Ok(BoardReply::ConsensusRounds { rounds: self.consensus_rounds(caller, project)? })
            }
            BoardCall::RoutineList => Ok(BoardReply::Routines { routines: board.routine_list(caller, project)? }),
            BoardCall::RoutineRuns { id, before, limit } => {
                let (runs, has_more) = board.routine_runs(caller, project, id, before, limit)?;
                Ok(BoardReply::RoutineRuns { runs, has_more })
            }
            BoardCall::RoutinePreview { schedule } => {
                Ok(BoardReply::RoutinePreview { next_at_ms: board.routine_preview(caller, &schedule)? })
            }
            BoardCall::RoutineSave { id, routine } => {
                Ok(BoardReply::Routine { routine: board.routine_save(caller, project, id, &routine)? })
            }
            BoardCall::RoutineDraft { routine } => {
                Ok(BoardReply::Routine { routine: board.routine_draft(caller, project, &routine)? })
            }
            BoardCall::RoutineSetEnabled { id, enabled } => {
                Ok(BoardReply::Routine { routine: board.routine_set_enabled(caller, project, id, enabled)? })
            }
            BoardCall::RoutineRemove { id } => {
                board.routine_remove(caller, project, id)?;
                Ok(BoardReply::RoutineRemoved { id })
            }
            BoardCall::RoutineRunNow { id } => {
                Ok(BoardReply::Routine { routine: board.routine_run_now(caller, project, id)? })
            }
            BoardCall::TeamApplyDefault { slots } => {
                self.default_team_apply(caller, project, slots.as_deref(), prefetched, changes)
            }
            BoardCall::MembersAdd { members } => self.members_add(caller, project, members, prefetched),
            BoardCall::ProjectRename { name, workspace: true } => {
                // Every thread of it is shown under the name. The one named is announced with the call.
                for thread in board.workspace_rename(caller, project, &name)? {
                    if let Some(sibling) = board.ledger().project(thread)?.filter(|one| one.id != project.id) {
                        self.touched_in_the_list(&sibling);
                    }
                }
                Ok(BoardReply::ProjectRenamed {
                    project: self.project_shown(&self.project_for(caller, Some(&project.slug))?, caller),
                    was: project.workspace_name.clone(),
                })
            }
            BoardCall::ProjectRename { name, workspace: false } => Ok(BoardReply::ProjectRenamed {
                project: self.project_shown(&board.project_rename(caller, project, &name)?, caller),
                was: project.name.clone(),
            }),
            BoardCall::ProjectAutoQuotaRecovery { enabled } => {
                let updated = board.project_auto_quota_recovery(caller, project, enabled)?;
                Ok(BoardReply::Project { project: self.project_shown(&updated, caller) })
            }
            BoardCall::ProjectDescribe { description } => Ok(BoardReply::ProjectDescribed {
                project: self.project_shown(&board.project_describe(caller, project, &description)?, caller),
            }),
            BoardCall::ProjectRemove => {
                Board::may_resume_or_close(caller, "remove a project")?;
                // Pause first so the delivery loop starts nothing while terminals are being ended.
                self.set_paused(project.id, true);
                changes.desktop_revocations.push(self.desktop.fence_project(project.id, "project removed"));
                let now = self.board.now();
                let (mut ended, mut all_ended) = (Vec::new(), true);
                let members = board.ledger().members(project.id)?;
                for member in &members {
                    warn_err(
                        "revoke_member_grants_remove_project",
                        board.ledger().run_grant_revoke_all_for_member(member.id, now),
                    );
                    let (had_pane, gone) = self.end_panes_of(member.id);
                    all_ended &= gone;
                    if had_pane {
                        ended.push(member.name.clone());
                    }
                    let keys: Vec<PaneKey> =
                        self.slots().keys().filter(|key| key.member == member.id).copied().collect();
                    for key in keys {
                        self.forget_slot(key);
                    }
                }
                let shown = self.project_shown(project, caller);
                board.project_remove(caller, project)?;
                // Retire the deleted project's monotonic in-memory incarnation token and stop/drain
                // ONLY active disposable, controlled, or diagnostic sessions owned by that deleted
                // project incarnation — preserving `<browser_root>/host-profile`, never
                // interrupting another project's active holder, and never interrupting an owner's
                // active `AwaitingLogin` manual browser / remote viewer (`m-5229`).
                if let Some(incarnation) = self.retire_project_incarnation(project.id) {
                    self.browser.invalidate_project_incarnation(incarnation);
                }
                self.browser.remove_login_requesters_for_project(project.id);
                self.set_paused(project.id, false);
                // Clean up only the host's per-project launch directory — never `project.dir`.
                let project_launches = self.cfg.launches_root.join(&project.slug);
                if project_launches.exists() {
                    warn_err("remove_project_launches", std::fs::remove_dir_all(&project_launches));
                }
                Ok(BoardReply::ProjectRemoved { project: shown, ended, all_ended })
            }
            BoardCall::MemberChange { name, new_name, harness, model, effort, read, args } => {
                self.known_harness(&harness)?;
                self.check_latest_in_shared_folder(&project.dir, Some(project.id), &harness, &args)
                    .map_err(|why| refused(format!("{name}: {why}")))?;
                let was = board.ledger().member_by_name(project.id, &name)?;
                if let Some(was) = &was {
                    // Kept on the harness it was given before, whatever that has.
                    if was.harness != harness {
                        self.harness_fits_role(&harness, was.role)?;
                    }
                    let seat = was.id;
                    if let Some(import) = board.ledger().external_session_get(seat)? {
                        if import.harness != harness {
                            return Err(refused("use Switch to leave an imported session"));
                        }
                        let adapter =
                            self.harnesses.get(harness.as_str()).ok_or_else(|| refused("harness unavailable"))?;
                        external_sessions::check_args(adapter.as_ref(), &args).map_err(refused)?;
                    }
                    if board.ledger().member_block(seat)?.is_some() && self.member_start_blocked(was).is_some() {
                        return Err(refused("wait for the previous terminal to stop before changing this member"));
                    }
                    if was.role.outlives_tasks() {
                        let key = PaneKey::own(seat);
                        if let Some(why) = self.start_blocked(key) {
                            return Err(refused(format!("{}: {why}", was.name)));
                        }
                        let (unconfirmed_leftovers, switch_stopping) =
                            self.slots().get(&key).map_or((false, false), |s| {
                                (s.ends_unconfirmed, s.person_switch.as_ref().is_some_and(|ps| ps.waiting))
                            });
                        if unconfirmed_leftovers {
                            return Err(refused(format!("{}: {}", was.name, lifecycle::STOP_NOT_CONFIRMED)));
                        }
                        if switch_stopping {
                            return Err(refused(format!("{}: {}", was.name, lifecycle::STILL_ENDING)));
                        }
                    }
                    // Persisted `--blind` (`B2` / T-1500): refuse adding conversation-naming/resume
                    // args onto a member if any open or lined blind task in the project targets
                    // this member directly, its slot via an
                    // unassigned lined route, or a pending handoff targeting `was`.
                    if self.harness_names_a_conversation(&harness, &args) {
                        let mut targets_blind = false;
                        for t in board.ledger().tasks(project.id)? {
                            let active_or_lined = t.blind == Some(true)
                                && matches!(
                                    t.state,
                                    cf_proto::TaskState::Lined
                                        | cf_proto::TaskState::Queued
                                        | cf_proto::TaskState::Working
                                        | cf_proto::TaskState::Waiting
                                        | cf_proto::TaskState::Done
                                );
                            if !active_or_lined {
                                continue;
                            }
                            if t.assignee == Some(was.id)
                                || board.ledger().pending_handoff_get(t.id)?.is_some_and(|h| h.to_member == was.id)
                            {
                                targets_blind = true;
                                break;
                            }
                            if t.state == cf_proto::TaskState::Lined && t.assignee.is_none() {
                                if let Some(route) = t.route {
                                    if board.member_holds_route_slot(project.id, was, route)? {
                                        targets_blind = true;
                                        break;
                                    }
                                }
                            }
                        }
                        if targets_blind {
                            return Err(refused(format!(
                                "cannot set conversation-naming or resume arguments on @{} while an open or lined \
                                 blind task targets it or its slot",
                                was.name
                            )));
                        }
                    }
                }
                // A Chief or a Counsel goes to another harness by a Switch alone, which hands its
                // work over to the new conversation; a change would leave it with none.
                if let Some(was) = was.as_ref().filter(|was| was.standing() && was.harness != harness) {
                    return Err(refused(format!(
                        "{} runs on {}: another harness is a Switch, which hands its work over to the new \
                         conversation (cf4 team switch {} --harness {harness} --model …; in the window, Switch)",
                        was.name, was.harness, was.name
                    )));
                }
                let (model, effort, model_name) = self.checked(
                    &harness,
                    model.as_deref(),
                    effort.as_deref(),
                    read.as_deref(),
                    was.as_ref(),
                    prefetched.get(&harness),
                )?;
                let runs = cf_engine::Runs {
                    harness: &harness,
                    model: model.as_deref(),
                    effort: effort.as_deref(),
                    model_name: model_name.as_deref(),
                    args: &args,
                };
                let member = self.change_member(caller, project, &name, new_name.as_deref(), &runs, changes)?;
                warn_err("dispatch_change", board.dispatch_all_free_slots(project.id));
                Ok(BoardReply::MemberChanged { member: self.member_view(&member, Viewer::Person)? })
            }
            BoardCall::History { of, page, find, tools, before, limit, message_id, participant, dialogue } => {
                if message_id.is_some()
                    && (find.is_some()
                        || page.is_some()
                        || tools
                        || before.is_some()
                        || limit.is_some()
                        || participant.is_some()
                        || dialogue)
                {
                    return Err(refused(
                        "message_id cannot be combined with find, page, tools, before, limit, participant or dialogue",
                    ));
                }
                if dialogue && tools {
                    return Err(refused("dialogue cannot be combined with tools"));
                }
                let find_words = find.as_deref().map(str::trim).filter(|s| !s.is_empty());
                let ledger = board.ledger();
                // Recheck the grant and the original caller, even on a read-only call.
                // IDs and project slugs can be reused during off-turn file I/O.
                let changed = || refused("the team changed while reading history");
                let target = || -> Result<Option<Member>, BoardError> {
                    match (caller, board.caller(pass)?) {
                        (Caller::Person, Caller::Person) => {}
                        (Caller::Member(was), Caller::Member(now))
                            if !now.left
                                && was.id == now.id
                                && was.scope == now.scope
                                && was.role == now.role
                                && now.project_id == project.id
                                && said::Owner::of(was) == said::Owner::of(&now) => {}
                        _ => return Err(changed()),
                    }
                    if ledger.project(project.id)?.is_none_or(|p| p.slug != project.slug || p.dir != project.dir) {
                        return Err(changed());
                    }
                    Ok(match (caller, of.as_deref()) {
                        (caller, None) if message_id.is_some() && Board::can_read_project_log(caller, project) => None,
                        (Caller::Member(member), None) => Some(member.clone()),
                        (Caller::Member(m), Some(_)) if !m.role.is_counsel() => {
                            return Err(refused("a team member reads only its own history"));
                        }
                        (_, Some(name)) => {
                            let target = board
                                .ledger()
                                .member_by_name(project.id, name)?
                                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
                            board.can_inspect_member_history(caller, project, &target)?;
                            Some(target)
                        }
                        (Caller::Person, None) => None,
                    })
                };
                let (member, copies) = ledger.atomic(|| -> Result<_, BoardError> {
                    let member = target()?;
                    if message_id.is_none() {
                        let Some(inspected) = &member else {
                            return Err(refused("say whose history: cf4 history --of <name>"));
                        };
                        // Authorize and validate `participant` BEFORE copying records,
                        // filtering, searching, or paginating (`ITCS-02`).
                        if participant.is_some() {
                            let all_members = ledger.all_members_in_project(project.id)?;
                            let _ = resolve_participant(caller, &all_members, inspected, participant.as_deref())?;
                        }
                    }
                    let copies = match (&member, &message_id) {
                        (Some(m), None) => self.said_conversations(m.id),
                        _ => Vec::new(),
                    };
                    Ok((member, copies))
                })?;
                let who = match &member {
                    Some(m) if m.role == MemberRole::Chief => "the Chief",
                    Some(m) => &m.name,
                    None => "the project",
                };
                self.copy_said(&copies);
                // Everything used to render the reply, including names of former members,
                // comes from one authorized snapshot. No ledger reads during rendering.
                let (names, mut messages, participant_filter, history) =
                    ledger.atomic(|| -> Result<_, BoardError> {
                        let current = target()?;
                        if current.as_ref().map(said::Owner::of) != member.as_ref().map(said::Owner::of)
                            || current.as_ref().map(|m| (m.id, m.role)) != member.as_ref().map(|m| (m.id, m.role))
                        {
                            return Err(changed());
                        }
                        let all_members = ledger.all_members_in_project(project.id)?;
                        let names: HashMap<_, _> = all_members.iter().map(|m| (m.id, m.name.clone())).collect();
                        if let Some(raw) = &message_id {
                            let message = self.history_message(caller, project, member.as_ref(), who, raw)?;
                            return Ok((names, vec![message], None, None));
                        }
                        let member = current.ok_or_else(|| refused("say whose history: cf4 history --of <name>"))?;
                        let participant_filter =
                            resolve_participant(caller, &all_members, &member, participant.as_deref())?;
                        let messages =
                            board.visible_history_messages(caller, project, &member, ledger.history_of(project.id)?)?;
                        let rows = (
                            ledger.conversations_of_member(member.id)?,
                            ledger.history_earlier_conversations(member.id)?,
                            ledger.said_of(member.id)?,
                            member,
                        );
                        Ok((names, messages, participant_filter, Some(rows)))
                    })?;
                if matches!(caller, Caller::Member(_)) {
                    for msg in &mut messages {
                        if msg.from == Party::Board && msg.kind == cf_proto::MessageKind::Note && msg.task_id.is_some()
                        {
                            views::scope_held_note(&mut msg.body);
                        }
                    }
                }
                let name_of = |party: Party| match party {
                    Party::Person => "the user".to_owned(),
                    Party::Board => "the board".to_owned(),
                    Party::Member(id) => {
                        names.get(&id).map_or_else(|| format!("@member-{id}"), |name| format!("@{name}"))
                    }
                };
                let Some((active_convs, earlier, said, member)) = history else {
                    let draft = &messages[0];
                    let mut entry =
                        crate::history::assemble_board_message(member.as_ref().map(|m| m.id), draft, &name_of, true);
                    // The person reads a draft that waits for approval whole: with the revision of
                    // the very text read, from the same snapshot, and how that one is approved (`T-606`).
                    // Not where the body is withheld (read as the recipient's history).
                    let body_shown = member.as_ref().is_none_or(|m| draft.to != Party::Member(m.id));
                    if matches!(caller, Caller::Person)
                        && draft.withheld == Some(cf_proto::Withheld::Pending)
                        && body_shown
                    {
                        use std::fmt::Write as _;
                        let (label, revision) = (cf_proto::board::message_label(draft.id), draft.revision);
                        let _ = write!(
                            entry.plain,
                            "\n\nThis is revision {revision} of {label}. To send exactly this text: cf4 message \
                             approve {label} --reviewed {revision}; with your edit: cf4 message approve {label} \
                             --reviewed {revision} \"<edited text>\"; or decline it: cf4 message decline {label}. \
                             If its Counsel revises it before, nothing is sent: read it again."
                        );
                    }
                    return Ok(BoardReply::History {
                        text: entry.plain,
                        page: 1,
                        pages: 1,
                        items: vec![entry.view],
                        earlier: None,
                    });
                };
                let member = &member;
                let runs = self.runs_on(member);
                let model = runs.model_name.as_deref().or(runs.model.as_deref());
                let effort = runs.effort.as_deref();
                // A task's is shown on what it goes on on, not on what its member was changed to.
                let active_runs: Vec<RunsOn> = active_convs
                    .iter()
                    .map(|active| PaneKey { member: member.id, task: active.task_id })
                    .map(|key| self.runs_on(&self.member_at(member, key)))
                    .collect();
                let currents: Vec<crate::history::Current<'_>> = if active_convs.is_empty() {
                    if member.standing() {
                        vec![crate::history::Current {
                            harness: member.harness.as_str(),
                            name: None,
                            model,
                            effort,
                            began_at_ms: None,
                            task_id: None,
                        }]
                    } else {
                        Vec::new()
                    }
                } else {
                    active_convs
                        .iter()
                        .zip(&active_runs)
                        .map(|(active, runs)| crate::history::Current {
                            harness: active.harness.as_str(),
                            name: Some(active.name.as_str()),
                            model: runs.model_name.as_deref().or(runs.model.as_deref()),
                            effort: runs.effort.as_deref(),
                            began_at_ms: active.began_at_ms,
                            task_id: active.task_id,
                        })
                        .collect()
                };
                let sections =
                    crate::history::assemble(who, member.id, &earlier, &currents, &said, &messages, &name_of, tools);
                let filters_active = participant_filter.is_some() || dialogue;
                let sections =
                    crate::history::filter_sections(sections, who, participant_filter.as_ref(), dialogue, find_words);
                if (filters_active || find_words.is_some()) && sections.is_empty() {
                    let text = if filters_active {
                        let summary = format_history_filter_summary(participant_filter.as_ref(), dialogue, find_words);
                        format!("No history entries matched your filters for {who} ({summary}).\n")
                    } else {
                        let words = find_words.unwrap_or_default();
                        format!("Nothing in {who}'s history says \"{words}\".\n")
                    };
                    return Ok(BoardReply::History { text, page: 1, pages: 1, items: Vec::new(), earlier: None });
                }
                // `sections` is already filtered by `participant`, `dialogue`, and `find_words` in one
                // unified pass against full unclipped entries (with bounded excerpts for clipped hits).
                let (items, earlier_cursor) = crate::history::slice_items(
                    &sections,
                    None,
                    before.as_deref(),
                    limit,
                    crate::history::MAX_HISTORY_FRAME_BYTES,
                );
                let (text, page_num, total_pages) = if before.is_some() {
                    (String::new(), 1, 1)
                } else {
                    let told = crate::history::sections_to_told(&sections, find_words.is_some());
                    let pages = cf_engine::history::pages(who, &told);
                    let at = usize::try_from(page.unwrap_or(1)).unwrap_or(usize::MAX);
                    let text = pages.get(at.saturating_sub(1)).cloned().ok_or_else(|| {
                        refused(format!(
                            "{who}'s history has {} page{}",
                            pages.len(),
                            if pages.len() == 1 { "" } else { "s" }
                        ))
                    })?;
                    (text, u32::try_from(at).unwrap_or(1), u32::try_from(pages.len()).unwrap_or(1))
                };
                Ok(BoardReply::History { text, page: page_num, pages: total_pages, items, earlier: earlier_cursor })
            }
            BoardCall::MemberSwitch { name, harness, model, effort, read, now, skip_history } => {
                self.known_harness(&harness)?;
                let member = board.member_to_switch(caller, project, &name)?;
                // Its own arguments go along, read now by the harness it goes to: to another,
                // without what its own harness sets itself or merges with its own (`m-3434`).
                let own_args = self.runs_on(&member).args;
                let kept = match self.harnesses.get(member.harness.as_str()) {
                    Some(own) if member.harness != harness => own.args_elsewhere(&own_args),
                    _ => own_args,
                };
                self.check_latest_in_shared_folder(&project.dir, Some(project.id), &harness, &kept)
                    .map_err(|why| refused(format!("{name}: {why}")))?;
                let key = PaneKey::own(member.id);
                let (unconfirmed_leftovers, switch_stopping) = self.slots().get(&key).map_or((false, false), |s| {
                    (s.ends_unconfirmed, s.person_switch.as_ref().is_some_and(|ps| ps.waiting))
                });
                // An immediate request cannot replace a queued Switch while
                // the earlier terminal's end is still outstanding.
                if now
                    || board.ledger().stop_unproven(key.member, key.task)?
                    || unconfirmed_leftovers
                    || switch_stopping
                {
                    if let Some(why) = self.start_blocked(key) {
                        return Err(refused(format!("{}: {why}", member.name)));
                    }
                    if unconfirmed_leftovers {
                        return Err(refused(format!("{}: {}", member.name, lifecycle::STOP_NOT_CONFIRMED)));
                    }
                    if switch_stopping {
                        return Err(refused(format!("{}: {}", member.name, lifecycle::STILL_ENDING)));
                    }
                }
                // Onto what it runs on now, kept as it is: its list is not read again.
                let (model, effort, model_name) = self.checked(
                    &harness,
                    model.as_deref(),
                    effort.as_deref(),
                    read.as_deref(),
                    Some(&member),
                    prefetched.get(&harness),
                )?;
                let request = cf_ledger::Switch {
                    harness,
                    model,
                    effort,
                    model_name,
                    asked_at_ms: self.board.now(),
                    skip_history,
                };
                // At rest as `switch_when_at_rest` sees it, which does the Switch otherwise:
                // shared `slot_rest_blocker` checks stop guard, early read, command, and telling.
                let waits = self.slot_rest_blocker(key, self.uptime_ms()).is_some();
                let start = if now || !waits {
                    let pre_conv = pre_convs.get(&key).cloned().unwrap_or_default();
                    let taken = match self.take_person_switch(&member, request, true, pre_conv, false)? {
                        lifecycle::TakePersonSwitch::Taken(taken) => taken,
                        lifecycle::TakePersonSwitch::Contended => {
                            return Err(refused("the terminal is receiving input"));
                        }
                    };
                    let members = board.ledger().members(project.id)?.iter().map(|one| one.id).collect();
                    self.rearm_failed_starts(&members);
                    warn_err("clear_cooldown_switch", board.clear_cooldown(member.id));
                    self.error_streaks.clear(member.id);
                    changes.person_switch = Some(taken);
                    None
                } else {
                    let members = board.ledger().members(project.id)?.iter().map(|one| one.id).collect();
                    self.rearm_failed_starts(&members);
                    // Onto what it runs on now, it is a new session on the same runs (`A2-04`): no
                    // refusal, and turn-end waiting, History archiving and `copy_said_soon` stay one.
                    board.ledger().switch_set(member.id, &request)?;
                    warn_err("clear_cooldown_switch", board.clear_cooldown(member.id));
                    self.error_streaks.clear(member.id);
                    // The later of the two acts stands: a change that waited for rest is not made.
                    {
                        let mut slots = self.slots();
                        let slot = slots.entry(key).or_default();
                        slot.change_at_rest = false;
                        if slot.person_switch.as_ref().is_some_and(|ps| !ps.waiting) {
                            slot.person_switch = None;
                        }
                    }
                    self.wake.notify_one();
                    Some(cf_proto::SwitchStart::Deferred)
                };
                let member = board
                    .ledger()
                    .member(member.id)?
                    .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
                // What it runs on changes; no task moves (`QM-07`).
                Ok(BoardReply::MemberSwitched { member: self.member_view(&member, Viewer::Person)?, start })
            }
            BoardCall::MemberSwitchNow { name } => {
                let member = board.member_to_switch(caller, project, &name)?;
                let saved = board
                    .ledger()
                    .switch_of(member.id)?
                    .ok_or_else(|| refused(format!("{} has no pending switch", member.name)))?;
                self.known_harness(&saved.harness)?;
                let key = PaneKey::own(member.id);
                if let Some(why) = self.start_blocked(key) {
                    return Err(refused(format!("{}: {why}", member.name)));
                }
                if self.slots().get(&key).is_some_and(|s| s.person_switch.as_ref().is_some_and(|ps| ps.waiting)) {
                    return Err(refused(format!("{}: {}", member.name, lifecycle::STILL_ENDING)));
                }
                let pre_conv = pre_convs.get(&key).cloned().unwrap_or_default();
                let taken = match self.take_person_switch(&member, saved, false, pre_conv, false)? {
                    lifecycle::TakePersonSwitch::Taken(taken) => taken,
                    lifecycle::TakePersonSwitch::Contended => {
                        return Err(refused("the terminal is receiving input"));
                    }
                };
                let members = board.ledger().members(project.id)?.iter().map(|one| one.id).collect();
                self.rearm_failed_starts(&members);
                changes.person_switch = Some(taken);
                Ok(BoardReply::MemberSwitched { member: self.member_view(&member, Viewer::Person)?, start: None })
            }
            BoardCall::MemberTier { name, tier } => Ok(BoardReply::Member {
                member: self.member_view(&board.member_tier(caller, project, &name, tier)?, Viewer::Person)?,
            }),
            BoardCall::MemberConsensusSet { name, in_consensus } => {
                let member = board.member_consensus_set(caller, project, &name, in_consensus)?;
                // Its running terminal gets the group's tools, or loses them, as it is next at rest.
                self.change_when_at_rest(&member);
                Ok(BoardReply::Member { member: self.member_view(&member, Viewer::Person)? })
            }
            BoardCall::MemberRemove { name } => {
                let gone = board.member_remove(caller, project, &name)?;
                changes.desktop_revocations.push(self.clear_after_removal(gone.id));
                Ok(BoardReply::MemberRemoved { name: gone.name })
            }
            BoardCall::MemberAdd {
                name,
                role,
                tier,
                harness,
                model,
                effort,
                read,
                args,
                session_id: _,
                is_consensus_coordinator,
                in_consensus,
            } => {
                imports.check_dir(&project.dir)?;
                let member = cf_proto::board::MemberSpec {
                    name,
                    role,
                    harness,
                    model,
                    effort,
                    read,
                    args,
                    tier,
                    is_consensus_coordinator,
                    in_consensus,
                };
                let (member, model_name) = self.checked_hire(&project.dir, Some(project.id), member, prefetched)?;
                let pass = team::fresh_pass();
                let session = imports.seats.first().map(|(_, session)| session);
                let member = board.member_hire(caller, project, &member, model_name.as_deref(), &pass, session)?;
                Ok(BoardReply::Member { member: self.member_view(&member, Viewer::Person)? })
            }
            BoardCall::MemberStop { name } => {
                let member = board.member_to_stop_or_start(caller, project, &name, "stop a team member")?;
                board.ledger().member_set_stopped(member.id, true)?;
                // Requests then waiting to give on a task held from it are spent (`QM-05`).
                self.held_joins_stopped(member.id);
                changes.desktop_revocations.push(self.desktop.fence_member(member.id, None, "member stopped"));
                warn_err(
                    "revoke_member_grants_stop",
                    board.ledger().run_grant_revoke_all_for_member(member.id, self.board.now()),
                );
                // Its terminals are ended (each task's, for a member that takes tasks), with
                // everything they started. That is the person's doing, and does not count as a
                // harness that ended by itself. Whether all of it is seen to be gone is part of
                // the answer.
                let (_, all_ended) = self.end_panes_of(member.id);
                let recheck_runs = self.unconfirmed_protected_runs_of(member.id);
                if !recheck_runs.is_empty() {
                    changes.unconfirmed_recheck = Some(lifecycle::UnconfirmedRecheck {
                        project_id: project.id,
                        member_id: Some(member.id),
                        runs: recheck_runs,
                    });
                }
                let member = board.member_to_stop_or_start(caller, project, &name, "stop a team member")?;
                Ok(BoardReply::MemberStopped { member: self.member_view(&member, Viewer::Person)?, all_ended })
            }
            op @ (BoardCall::MemberRetry { .. }
            | BoardCall::MemberVerifyAccess { .. }
            | BoardCall::MemberRetrySchedule { .. }
            | BoardCall::MemberRetryCancel { .. }) => self.recovery_request(project, op, &mut changes.quota_retries),
            BoardCall::ProjectRetryQuota => {
                Board::may_resume_or_close(caller, "retry quota holds")?;
                changes.quota_retries = self.claim_project_retries(project)?;
                let requested = u32::try_from(changes.quota_retries.len()).unwrap_or(u32::MAX);
                Ok(BoardReply::QuotaRetries { requested })
            }
            BoardCall::ProjectResume => {
                Board::may_resume_or_close(caller, "resume a project")?;
                // Archived, it stays closed: only a Restore brings it back, to closed.
                if project.archived {
                    return Err(refused(format!(
                        "{} is archived; restore it first before resuming (cf4 project restore)",
                        project.said()
                    )));
                }
                // Routes freed while this project was closed (for instance after a cooldown
                // expired) dispatch now so eligible slots start immediately on resume.
                self.set_paused(project.id, false);
                let resumed =
                    board.give_project_in_line(project.id).and_then(|_| board.project_resume(caller, project));
                let project = &resumed.inspect_err(|_| self.set_paused(project.id, true))?;
                let mut members = board.ledger().members(project.id)?;
                members.sort_by_key(|member| member.role != MemberRole::Chief);
                let (mut started, mut not_started) = (Vec::new(), Vec::new());
                for member in members {
                    if member.stopped || !self.has_place(&member) {
                        continue;
                    }
                    let mut failures = Vec::new();
                    for key in self.keys_of(&member) {
                        if let Some(why) = self.start_by_the_person(
                            &member,
                            key,
                            pre_convs.get(&key).cloned().unwrap_or_default(),
                            lifecycle::StartRequest::ProjectResume,
                        )? {
                            failures.push(why);
                        }
                    }
                    if failures.is_empty() {
                        started.push(member.name);
                    } else {
                        not_started.push(cf_proto::board::NotStarted { member: member.name, why: failures.join("; ") });
                    }
                }
                self.wake.notify_one();
                Ok(BoardReply::ProjectResumed { project: self.project_shown(project, caller), started, not_started })
            }
            BoardCall::ProjectClose => {
                let project = &board.project_close(caller, project)?;
                // Paused first, with nobody awake for a routine: nothing is started again for what is
                // unread while its terminals are being ended.
                self.wake_awaited();
                self.set_paused(project.id, true);
                changes.desktop_revocations.push(self.desktop.fence_project(project.id, "project closed"));
                let now = self.board.now();
                let (mut ended, mut all_ended) = (Vec::new(), true);
                let mut recheck_runs = Vec::new();
                for member in board.ledger().members(project.id)? {
                    warn_err(
                        "revoke_member_grants_close",
                        board.ledger().run_grant_revoke_all_for_member(member.id, now),
                    );
                    // Ended with everything they started, as a Stop ends them; the member is
                    // not marked as stopped, and comes back with the project. Named once,
                    // however many terminals it had.
                    let (had_pane, gone) = self.close_panes_of(member.id);
                    recheck_runs.extend(self.unconfirmed_protected_runs_of(member.id));
                    all_ended &= gone;
                    if had_pane {
                        ended.push(member.name);
                    }
                }
                if !recheck_runs.is_empty() {
                    changes.unconfirmed_recheck = Some(lifecycle::UnconfirmedRecheck {
                        project_id: project.id,
                        member_id: None,
                        runs: recheck_runs,
                    });
                }
                self.browser.remove_login_requesters_for_project(project.id);
                Ok(BoardReply::ProjectClosed { project: self.project_shown(project, caller), ended, all_ended })
            }
            // Only a closed project is archived: one whose terminals all ended. Archived, it stays
            // closed, as nothing resumes it or starts a member of it; restored, it is closed still.
            BoardCall::ProjectArchive => {
                Board::may_resume_or_close(caller, "archive a project")?;
                let team: HashSet<i64> =
                    board.ledger().all_members_in_project(project.id)?.iter().map(|member| member.id).collect();
                let runs = self.slots().iter().any(|(key, slot)| team.contains(&key.member) && slot.live.is_some());
                if runs || !self.is_paused(project.id) {
                    return Err(refused(format!(
                        "{} is active; close it first before archiving (cf4 project close)",
                        project.said()
                    )));
                }
                let archived = board.project_archive(caller, project)?;
                // Nothing of a terminal that ended before is kept to start it again: no start on
                // a new conversation still owed, and no ended pane an exit could still take for
                // its own. One a stop still awaits the end of keeps it: that stop's proof is of it.
                let mut ended = Vec::new();
                for (_, slot) in self.slots().iter_mut().filter(|(key, _)| team.contains(&key.member)) {
                    if std::mem::take(&mut slot.start_as_new) {
                        slot.note = None;
                    }
                    if slot.stop_guard.is_none() {
                        ended.extend(slot.ended_pane.take());
                    }
                }
                for pane_id in ended {
                    self.drop_ended_pane(Some(pane_id));
                }
                self.browser.remove_login_requesters_for_project(project.id);
                Ok(BoardReply::ProjectArchived { project: self.project_shown(&archived, caller) })
            }
            BoardCall::ProjectRestore => Ok(BoardReply::ProjectRestored {
                project: self.project_shown(&board.project_restore(caller, project)?, caller),
            }),
            BoardCall::MemberStart { name } => {
                let member = board.member_to_stop_or_start(caller, project, &name, "start a team member")?;
                // Archived, none of its terminals is started, whatever the member's role.
                if project.archived {
                    return Err(refused(format!(
                        "{} is archived; restore it first before starting {} (cf4 project restore)",
                        project.said(),
                        member.name
                    )));
                }
                if self.is_paused(project.id) {
                    return Err(refused(format!(
                        "{} is paused; resume the project to start {} (cf4 project resume)",
                        project.said(),
                        member.name
                    )));
                }
                // While the end of any of its terminals is awaited. A Start that is refused, for
                // this or for what is above, changes nothing: what follows is its first effect.
                if let Some(why) = self.member_start_blocked(&member) {
                    return Err(refused(why));
                }
                if member.standing()
                    && self
                        .slots()
                        .get(&PaneKey::own(member.id))
                        .is_some_and(|s| s.person_switch.as_ref().is_some_and(|ps| ps.waiting))
                {
                    return Err(refused(format!("{}: {}", member.name, lifecycle::STILL_ENDING)));
                }
                if board.ledger().member_block(member.id)?.is_some() {
                    if !member.stopped {
                        return Err(refused("member is blocked. Use an explicit recovery action"));
                    }
                    board.ledger().member_set_stopped(member.id, false)?;
                    let current = board.member_to_stop_or_start(caller, project, &name, "start a team member")?;
                    return Ok(BoardReply::MemberStarted {
                        member: self.member_view(&current, Viewer::Person)?,
                        failed: None,
                    });
                }
                // Retry ordinary startup errors only.
                let members: HashSet<i64> = board.ledger().members(project.id)?.iter().map(|one| one.id).collect();
                self.rearm_failed_starts(&members);
                board.ledger().member_set_stopped(member.id, false)?;
                board.clear_cooldown(member.id)?;
                self.error_streaks.clear(member.id);
                if let Some(slot) = self.slots().get_mut(&PaneKey::own(member.id)) {
                    slot.attention_until_ms = None;
                }
                self.quota_recovery_now(member.id);
                // It takes what waits in line for it: what was given by its tier while each of
                // the tier was stopped.
                board.member_started(member.id)?;
                let member = board.member_to_stop_or_start(caller, project, &name, "start a team member")?;
                let mut failures = Vec::new();
                // Standing seat with a pending Switch and no live terminal (`BLKR-2`):
                // commit the Switch to the new harness off-turn — never launch the old harness.
                let pending_switch = if member.standing()
                    && self.slots().get(&PaneKey::own(member.id)).is_none_or(|s| s.live.is_none())
                {
                    board.ledger().switch_of(member.id)?
                } else {
                    None
                };
                if let Some(saved) = pending_switch {
                    let key = PaneKey::own(member.id);
                    if self.slots().get(&key).is_some_and(|s| s.ends_unconfirmed) {
                        failures.push(lifecycle::STOP_NOT_CONFIRMED.to_owned());
                    } else if let Err(why) = self.known_harness(&saved.harness) {
                        failures.push(why.to_string());
                    } else {
                        let pre_conv = pre_convs.get(&key).cloned().unwrap_or_default();
                        match self.take_person_switch(&member, saved, false, pre_conv, false) {
                            Ok(lifecycle::TakePersonSwitch::Taken(taken)) => {
                                changes.start_person_switch = Some(taken);
                            }
                            Ok(lifecycle::TakePersonSwitch::Contended) => {
                                failures.push("the terminal is receiving input".to_owned());
                            }
                            Err(why) => failures.push(why.to_string()),
                        }
                    }
                } else if self.has_place(&member) {
                    for key in self.keys_of(&member) {
                        if let Some(why) = self.start_by_the_person(
                            &member,
                            key,
                            pre_convs.get(&key).cloned().unwrap_or_default(),
                            lifecycle::StartRequest::MemberStart,
                        )? {
                            failures.push(why);
                        }
                    }
                }
                let failed = (!failures.is_empty()).then(|| failures.join("; "));
                self.wake.notify_one();
                Ok(BoardReply::MemberStarted { member: self.member_view(&member, Viewer::Person)?, failed })
            }
            // What changed of the team is told with a coordinator's next read alone (`BFR-08`):
            // looking at the board takes nothing of it.
            BoardCall::Show { tasks } => {
                let mut board = self.view(project, caller)?;
                if let Some(filter) = tasks {
                    board.tasks.retain(|t| cf_engine::task_matches_filter(t.state, filter));
                }
                Ok(BoardReply::Board { board })
            }
            // The session it names was heard above, with the call.
            BoardCall::Started => Ok(BoardReply::Heard),
            // A Chief's or a Counsel's hook, as a turn starts in its terminal: what of its
            // team that terminal has not been told, given and kept as offered; then, once its hook
            // handed it to the turn, told (`BCC-05`). A team change wakes nobody: an idle seat is
            // told with its next turn, whatever changed meanwhile, at once. The session it names
            // was heard above, with the call: a `/clear` or `/new` first (`on_session_switched`). A
            // session just compacted is told anew as one begun anew is ([`TerminalSlot::compacted`]).
            BoardCall::TeamNews { told, compacted, role_given } => {
                let Caller::Member(member) = caller else {
                    return Err(BoardError::NotAllowed("team news is for a team member's own terminal".to_owned()));
                };
                let nothing = BoardReply::TeamNews { news: None, revision: None };
                let key = PaneKey::own(member.id);
                if !member.standing() {
                    return Ok(nothing);
                }
                // Its own terminal's, by the grant it runs with: an ended one's hook, still
                // running, neither asks for nor says it handed on its successor's news.
                let own =
                    |slot: &TerminalSlot| slot.live.as_ref().is_some_and(|live| Some(live.grant.as_str()) == pass);
                let Some(revision) = told else {
                    // The brief its session was given, if any. One not given it as it is now is told
                    // to read it before it acts on the turn, at each turn until it has it, with
                    // news of its team or with none.
                    let state = self.slots().get_mut(&key).filter(|slot| own(slot)).and_then(|slot| {
                        if compacted {
                            slot.compacted(role_given, |harness| self.drops_role_when_compacted(harness));
                        }
                        let live = slot.live.as_ref()?;
                        Some((live.briefed.then_some(live.brief_revision), live.supports_mcp))
                    });
                    let Some((given, supports_mcp)) = state else { return Ok(nothing) };
                    let read_first = given.is_none().then(|| text::read_role_brief_first(channel_of(supports_mcp)));
                    let news = self.team_news(project, member, key, given);
                    let parts = read_first.into_iter().chain(news.as_ref().map(|news| news.text.as_str()));
                    let said = parts.collect::<Vec<_>>().join("\n\n");
                    let revision = format!("{:016x}", fnv1a_64(said.as_bytes()));
                    let mut slots = self.slots();
                    let Some(live) = slots.get_mut(&key).filter(|slot| own(slot)).and_then(|slot| slot.live.as_mut())
                    else {
                        return Ok(nothing);
                    };
                    // What it is offered now, alone: news offered before and not handed on is old,
                    // even with nothing to tell now (the team back to what it was told).
                    live.team_offered = news.map(|TeamNews { roster, brief_revision, .. }| TeamOffer {
                        revision: revision.clone(),
                        roster,
                        brief_revision,
                    });
                    if said.is_empty() {
                        return Ok(nothing);
                    }
                    return Ok(BoardReply::TeamNews { news: Some(said), revision: Some(revision) });
                };
                let written = self.written_conversation(key);
                let mut slots = self.slots();
                let Some(slot) = slots.get_mut(&key).filter(|slot| own(slot)) else { return Ok(nothing) };
                // Only what it was offered last, and was not told since: an older revision, or
                // one a read told the team over, is passed over.
                let offered = slot.live.as_mut().and_then(|live| live.team_offered.take_if(|o| o.revision == revision));
                if let Some(offer) = offered {
                    if let Some(live) = slot.live.as_mut() {
                        live.brief_revision = offer.brief_revision;
                    }
                    slot.team_told(offer.roster, written);
                }
                Ok(nothing)
            }
            // Between the tool calls of a turn: how many messages wait, and no more (`m-8191`).
            BoardCall::MidTurnCheck => match caller {
                Caller::Member(member) => self.waits_mid_turn(member, pass),
                Caller::Person => Err(BoardError::NotAllowed(
                    "what waits in a turn is for a team member's own terminal to ask".to_owned(),
                )),
            },
            BoardCall::Say { to, body, task_id } => {
                let tid = task_id.as_deref().map(Self::task_id).transpose()?;
                match board.say_or_tell(caller, project, &to, &body, tid)? {
                    cf_engine::Said::Message(m) => {
                        let queued_while_working = self.recipient_is_working(&m);
                        Ok(BoardReply::Message { message: board.message_view(&m)?, queued_while_working })
                    }
                    cf_engine::Said::Brief(t) => task(t),
                }
            }
            BoardCall::TaskNew { title, brief, assignee, tier, role, needs, after, checks, specs, blind } => {
                if let Some(role) = role {
                    cf_engine::require_selectable_role(role)?;
                }
                let need_ids: Vec<i64> =
                    needs.unwrap_or_default().iter().map(|t| Self::task_id(t)).collect::<Result<_, _>>()?;
                let check_ids: Vec<i64> = checks
                    .unwrap_or_default()
                    .iter()
                    .map(|t| Self::task_id_no_echo(t, "check target task id"))
                    .collect::<Result<_, _>>()?;
                let specs: Vec<_> = specs.iter().flatten().map(String::as_str).collect();
                let opts = cf_engine::TaskNewOptions { needs: &need_ids, checks: &check_ids, specs: &specs, blind };
                if let Some(prev_label) = after {
                    if assignee.is_some() || tier.is_some() {
                        // Said in no channel's own words: an MCP caller has no `--` flags (`T-415`).
                        return Err(refused(
                            "use after alone (with optional role and needs), not together with to or tier",
                        ));
                    }
                    let prev_id = Self::task_id(&prev_label)?;
                    let given =
                        board.task_new_after_with_options(caller, project, &title, &brief, prev_id, role, opts)?;
                    return task(given);
                }
                match (assignee, tier) {
                    (Some(_), Some(_)) => Err(refused("specify either a member (to) or a tier, not both")),
                    // Written and given in one change, optionally selecting one of the member's roles (`ARCH-21`).
                    (Some(member), None) => {
                        if blind {
                            if let Some(target) = board.ledger().member_by_name(project.id, &member)? {
                                if self.member_names_a_conversation(&target) {
                                    return Err(refused(format!(
                                        "cannot assign a blind task to @{}: its harness arguments specify a \
                                         conversation or resume flag",
                                        target.name
                                    )));
                                }
                            }
                        }
                        let given =
                            board.task_new_given_with_options(caller, project, &title, &brief, &member, role, opts)?;
                        task(given)
                    }
                    // The board picks the member: by role and tier (defaulting role to worker).
                    (None, Some(tier)) => {
                        let given = board.task_new_routed_with_options(
                            caller,
                            project,
                            &title,
                            &brief,
                            role.unwrap_or_default(),
                            Some(tier),
                            opts,
                        )?;
                        task(given)
                    }
                    // A role alone can resolve to its only configured tier.
                    (None, None) => {
                        let given = if let Some(role) = role {
                            board.task_new_routed_with_options(caller, project, &title, &brief, role, None, opts)?
                        } else {
                            board.task_new_with_options(caller, project, &title, &brief, opts)?
                        };
                        task(given)
                    }
                }
            }
            BoardCall::TaskAssign { task_id, member, role, tier } => {
                if caller != &Caller::Person {
                    return Err(BoardError::NotAllowed("only the person may reassign tasks".into()));
                }
                let id = Self::task_id(&task_id)?;
                if changes.held.is_none() && changes.exhausted.is_none() && member.is_none() {
                    return task(board.assign_routed(caller, project, id, role, tier)?);
                }
                let target = board.assignment_target(caller, project, id, member.as_deref(), role, tier)?;
                match (changes.held.as_mut(), changes.exhausted.as_mut()) {
                    (Some(ask), _) => self.assign_held(caller, project, id, &target, ask),
                    (_, Some(ask)) => self.assign_exhausted(caller, project, id, &target, ask),
                    (None, None) => task(self.assign(caller, project, id, &target)?),
                }
            }
            BoardCall::TaskEdit { task_id, brief, needs, checks } => {
                let need_ids = needs
                    .map(|needs| needs.iter().map(|t| Self::task_id(t)).collect::<Result<Vec<_>, _>>())
                    .transpose()?;
                let check_ids = checks
                    .map(|checks| {
                        checks
                            .iter()
                            .map(|t| Self::task_id_no_echo(t, "check target task id"))
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .transpose()?;
                let id = Self::task_id(&task_id)?;
                let edited = board.task_edit_with_checks(
                    caller,
                    project,
                    id,
                    brief.as_deref(),
                    need_ids.as_deref(),
                    check_ids.as_deref(),
                )?;
                // A task in line its edit let go may have been given: its terminal comes up.
                self.wake.notify_one();
                task(edited)
            }
            BoardCall::TaskShow { task_id: None } => {
                if let Some(own_blind) = board.blind_caller_task(caller)? {
                    return Ok(BoardReply::Task { task: board.blind_task_view(&own_blind)? });
                }
                match caller {
                    // With none named, a member's own.
                    Caller::Member(member) => shown(board.task_of(member)?),
                    Caller::Person => Err(refused("name the task (T-<n>)")),
                }
            }
            BoardCall::TaskShow { task_id: Some(task_id) } => {
                if let Some(own_blind) = board.blind_caller_task(caller)? {
                    if parse_label('T', &task_id) != Some(own_blind.id) {
                        return Err(BoardError::NotAllowed(BLIND_DENIED.to_owned()));
                    }
                    return Ok(BoardReply::Task { task: board.blind_task_view(&own_blind)? });
                }
                let id = Self::task_id(&task_id)?;
                // Whoever reads the project's log finds a deleted task's messages by its id there.
                let reads_the_log = match caller {
                    Caller::Person => true,
                    Caller::Member(member) => member.role.is_counsel(),
                };
                let found = board.ledger().task(id)?.filter(|t| t.project_id == project.id).ok_or_else(|| {
                    BoardError::NotFound(if reads_the_log {
                        format!(
                            "{task_id} is not on this board (if deleted, its messages are still in the \
                             project's message log: read it by task {task_id})"
                        )
                    } else {
                        format!("{task_id} is not on this board (if deleted, search history for \"{task_id}\" and read by message_id)")
                    })
                })?;
                shown(found)
            }
            BoardCall::TaskAccept { task_id, outcome } => {
                let tid = Self::task_id(&task_id)?;
                let assignee = board.ledger().task(tid)?.and_then(|t| t.assignee);
                let reply = self.accept_with_outcome(caller, project, tid, outcome)?;
                if let Some(assignee_id) = assignee {
                    if board.ledger().member(assignee_id)?.is_some_and(|m| !m.standing()) {
                        changes.desktop_revocations.push(self.desktop.fence_member(
                            assignee_id,
                            Some(tid),
                            "task accepted",
                        ));
                    }
                }
                Ok(reply)
            }
            BoardCall::TaskRework { task_id, note } => {
                task(board.rework(caller, project, Self::task_id(&task_id)?, &note)?)
            }
            BoardCall::TaskCancel { task_id, reason } => {
                let id = Self::task_id(&task_id)?;
                // Capture the active conversation before cancellation archives it.
                let pre_conv = board
                    .ledger()
                    .task(id)?
                    .filter(|t| t.project_id == project.id)
                    .and_then(|t| t.assignee)
                    .and_then(|member| self.active_copy(PaneKey { member, task: Some(id) }));
                let cancelled = board.task_cancel(caller, project, id, reason.as_deref())?;
                self.browser.remove_login_requesters_for_task(project.id, id);
                if let Some(rev) = self.cancelled_terminal_ended(project, &cancelled, pre_conv)? {
                    changes.desktop_revocations.push(rev);
                }
                self.wake.notify_one();
                let mut task = board.task_view(&cancelled)?;
                task.checks.clear();
                Ok(BoardReply::TaskCancelled { task })
            }
            BoardCall::TaskDelete { task_id } => {
                let id = Self::task_id(&task_id)?;
                let deleted_label = board.task_delete(caller, project, id)?;
                self.browser.remove_login_requesters_for_task(project.id, id);
                let stale_keys: Vec<PaneKey> = self
                    .slots()
                    .iter()
                    .filter(|(key, slot)| key.task == Some(id) && slot.live.is_none())
                    .map(|(key, _)| *key)
                    .collect();
                for key in stale_keys {
                    self.forget_slot(key);
                }
                Ok(BoardReply::TasksDeleted { deleted: vec![deleted_label], kept: Vec::new() })
            }
            BoardCall::TasksDeleteFinished => {
                let (deleted_ids, kept) = board.tasks_delete_finished(caller, project)?;
                for tid in &deleted_ids {
                    self.browser.remove_login_requesters_for_task(project.id, *tid);
                }
                if !deleted_ids.is_empty() {
                    let id_set: HashSet<i64> = deleted_ids.iter().copied().collect();
                    let stale_keys: Vec<PaneKey> = self
                        .slots()
                        .iter()
                        .filter(|(key, slot)| key.task.is_some_and(|t| id_set.contains(&t)) && slot.live.is_none())
                        .map(|(key, _)| *key)
                        .collect();
                    for key in stale_keys {
                        self.forget_slot(key);
                    }
                }
                let deleted = deleted_ids.into_iter().map(cf_proto::board::task_label).collect();
                Ok(BoardReply::TasksDeleted { deleted, kept })
            }
            BoardCall::TaskFinish { task_id, result, outcome, memory } => {
                if let Some(raw) = memory.as_ref().and_then(|m| m.supersedes.as_deref()) {
                    Self::memory_handle_no_echo(raw)?;
                }
                let id = task_id.as_deref().map(Self::task_id).transpose()?;
                match board.task_finish_with_memory(caller, id, &result, outcome, memory.as_ref()) {
                    Ok(done) => {
                        // A result: its member got over any harness errors in a row.
                        if let Caller::Member(member) = caller {
                            self.error_streaks.clear(member.id);
                        }
                        // A Chief or a Counsel that finished its work on a fresh
                        // conversation is shown to be well on it.
                        if let Caller::Member(member) = caller {
                            if member.standing() {
                                let key = self.key_of_caller(member);
                                if let Some(slot) = self.slots().get_mut(&key) {
                                    slot.fresh_proven();
                                }
                            }
                        }
                        // Persisted `--blind` (`B2` / T-1500): return strictly the neutral
                        // `blind_task_view` BEFORE building a full `TaskView` and BEFORE
                        // serializing `operation_receipts` so neither the raw reply, stored
                        // receipt, nor `op_id` replay ever exposes `needs`,
                        // `checks`, `refusal`, `outcome`, or `result`.
                        if done.blind == Some(true) {
                            return Ok(BoardReply::Task { task: board.blind_task_view(&done)? });
                        }
                        task(done)
                    }
                    Err(err @ BoardError::UnreadBeforeFinish(_)) => {
                        if let Caller::Member(member) = caller {
                            let key = self.key_of_caller(member);
                            if let Some(live) = self.slots().get_mut(&key).and_then(|s| s.live.as_mut()) {
                                live.read_this_turn = None;
                            }
                        }
                        Err(err)
                    }
                    Err(err) => Err(err),
                }
            }
            BoardCall::ForYou => {
                let raw = board.for_you(caller, project)?;
                let messages = board.message_views(project.id, &raw)?;
                Ok(BoardReply::ForYou { messages })
            }
            BoardCall::LogPage { task_id, before_id, limit, find, compact, message_id } => {
                if let Some(raw) = message_id {
                    if task_id.is_some() || before_id.is_some() || limit.is_some() || find.is_some() || compact {
                        return Err(refused(
                            "message_id cannot be combined with task_id, before_id, limit, find or compact",
                        ));
                    }
                    if !Board::can_read_project_log(caller, project) {
                        return Err(BoardError::NotAllowed(
                            "only the user or Counsel may read every message of the project".to_owned(),
                        ));
                    }
                    let id = parse_label('m', &raw)
                        .ok_or_else(|| BoardError::NotFound(format!("{raw:?} does not name a message (m-<n>)")))?;
                    let msg = board.authorize_message_by_id(caller, project, None, id, "the project")?;
                    return Ok(BoardReply::LogPage { messages: vec![board.message_view(&msg)?], has_more: false });
                }
                if !Board::can_read_project_log(caller, project) {
                    return Err(BoardError::NotAllowed(
                        "only the user or Counsel may read every message of the project".to_owned(),
                    ));
                }
                let task_id = task_id.as_deref().map(Self::task_id).transpose()?;
                let before_id = before_id
                    .as_deref()
                    .map(|text| {
                        parse_label('m', text)
                            .ok_or_else(|| BoardError::NotFound(format!("{text:?} does not name a message (m-<n>)")))
                    })
                    .transpose()?;
                let (raw, has_more) = board.log_page(caller, project, task_id, before_id, limit, find.as_deref())?;
                let mut messages = board.message_views(project.id, &raw)?;
                if compact {
                    for view in &mut messages {
                        let (preview, truncated) =
                            cf_engine::compact_preview(&view.body, cf_engine::COMPACT_PREVIEW_CHARS);
                        view.body = preview;
                        view.truncated = truncated;
                    }
                }
                Ok(BoardReply::LogPage { messages, has_more })
            }
            BoardCall::Inbox => {
                // A member is brought one message a turn (the team's notes about one task,
                // with that task's result after them, together: `T-415`).
                // One that has read in this turn and asks again is brought nothing more for
                // now, and told how many wait: an agent that reads until nothing is left
                // would have the lot in one turn.
                // Each terminal of a member's reads in its own turn: for a member that takes
                // tasks, the terminal of the task it calls from.
                let earlier = changes.inbox.as_mut().and_then(|read| read.brought.take());
                // Asked again in the same turn, it is given what it was brought again, all of
                // it: the answer to its first read may never have arrived, and the messages
                // are marked read by now. Nothing new is brought with them.
                let brought_already: &[i64] = earlier.as_ref().map_or(&[], |brought| brought.messages.as_slice());
                let again = !brought_already.is_empty();
                let read = if again {
                    let mut read = Vec::with_capacity(brought_already.len());
                    for id in brought_already {
                        read.extend(board.ledger().message(*id)?);
                    }
                    read
                } else {
                    board.inbox(caller, project)?
                };
                let more = match caller {
                    Caller::Member(member) => {
                        u32::try_from(board.waiting_for(member.id, member.scope)?).unwrap_or(u32::MAX)
                    }
                    Caller::Person => 0,
                };
                let messages = board.message_views(project.id, &read)?;
                // Prepare the reply without claiming a first read, changing the
                // telling or advancing the roster until the receipt commits.
                let mut brief = None;
                let mut standing = None;
                if let (Caller::Member(member), Some(receipt)) = (caller, changes.inbox.as_mut()) {
                    let key = receipt.key;
                    let (supports_mcp, briefed, first, began, grace_ms) = {
                        let slots = self.slots();
                        let live = slots
                            .get(&key)
                            .and_then(|s| s.live.as_ref())
                            .filter(|live| live.pane_id == receipt.pane_id)
                            .ok_or_else(|| refused("the terminal that asked for its inbox is gone"))?;
                        let first =
                            (!live.has_read).then(|| (live.ended_at_start.clone(), live.cut_turn_at_start.clone()));
                        let began =
                            live.telling.in_turn().then(|| live.turn_began_ms.unwrap_or_else(|| self.wall_now()));
                        (live.supports_mcp, live.briefed, first, began, live.telling.turn_start_grace_ms())
                    };
                    if !briefed || receipt.rules_owed || first.is_some() {
                        let (body, revision, rules_read) = self.brief_given(member, key);
                        // One that has a brief is given none built without the rules: it is
                        // looked at again with its next read.
                        if !briefed || (rules_read && receipt.brief_revision != revision) {
                            receipt.brief_revision = revision;
                            brief = Some(body);
                        }
                        receipt.rules_owed = !rules_read;
                    }
                    // What a Chief or a Counsel has not been told of its team in the
                    // conversation it is in, told beside what it reads; once read, it has seen
                    // it (`BFR-08`, `BCC-05`). Asked again in the same turn, it is given what it
                    // was given.
                    let team =
                        if again { None } else { self.team_news(project, member, key, Some(receipt.brief_revision)) };
                    let team = team.map(|news| {
                        receipt.roster = Some(news.roster);
                        receipt.brief_revision = news.brief_revision;
                        news.text
                    });
                    let channel = channel_of(supports_mcp);
                    let mut parts = Vec::new();
                    if let Some((ended, cut_turn)) = first {
                        parts.extend(board.standing_task(member, &read, channel)?);
                        if !ended.is_empty() {
                            parts.push(text::ended_at_start_body(&ended.join(", ")));
                        }
                        parts.extend(cut_turn);
                    }
                    parts.extend(team);
                    // A task is delivered alone, including in an already running session.
                    // Replays get the exact context saved on the first receipt below.
                    if !again {
                        let task =
                            read.iter().filter(|m| m.kind == cf_proto::MessageKind::Task).find_map(|m| m.task_id);
                        if let Some(id) = task {
                            parts.extend(board.task_spec_context(project, id, channel)?);
                        }
                    }
                    standing = (!parts.is_empty()).then(|| parts.join("\n\n"));
                    // A read can outrun Working on the independent status channel.
                    // Upsert even then, keeping only the result of a batch of notes.
                    if let Some(last) = read.last().filter(|_| !again) {
                        let at = began.unwrap_or_else(|| {
                            let early = receipt.early_read.get_or_insert_with(|| EarlyRead {
                                message_id: last.id,
                                began: self.wall_now(),
                                deliver_at: self.uptime_ms().saturating_add_ms(grace_ms),
                                next_line: false,
                            });
                            // UnreadBeforeFinish lets this turn take another message.
                            // A line already typed now predates that new receipt.
                            early.message_id = last.id;
                            early.next_line = false;
                            early.began
                        });
                        if !self.update_turn(key, |ledger| {
                            ledger.turn_cut(key.member, at.as_u64(), Some(last.id), text::CutBy::Host.code())
                        })? {
                            // Keep the plain terminal's existing rearm for a line
                            // already sent before the sibling took the marker. On a
                            // verified line only a fresh committed read acknowledges.
                            if let Some(live) = self
                                .slots()
                                .get_mut(&key)
                                .and_then(|s| s.live.as_mut())
                                .filter(|live| live.pane_id == receipt.pane_id && live.link.is_none())
                            {
                                live.telling.read();
                            }
                            return Err(refused("another task of this member has a read in progress"));
                        }
                    }
                    // A fresh inbox read resolves any standing command-door reminder in the same
                    // atomic transaction as `mark_read` and the bound-line validation (`CID-08`).
                    if !again {
                        board.ledger().reminder_clear(key.member, key.task)?;
                    }
                }
                // What an earlier read of this turn carried beside its message is given
                // again with it, beside what this one carries; and this read is kept, for a
                // read after it.
                let (earlier_brief, earlier_standing) =
                    earlier.map(|brought| (brought.brief, brought.standing)).unwrap_or_default();
                let brief = brief.or(earlier_brief);
                let standing = match (earlier_standing, standing) {
                    (Some(before), Some(now)) => Some(format!("{before}\n\n{now}")),
                    (before, now) => before.or(now),
                };
                if let Some(receipt) = changes.inbox.as_mut() {
                    if !read.is_empty() || brief.is_some() || standing.is_some() {
                        receipt.brought = Some(Brought {
                            messages: read.iter().map(|m| m.id).collect(),
                            brief: brief.clone(),
                            standing: standing.clone(),
                        });
                    }
                }
                Ok(BoardReply::Inbox { messages, brief, standing, more, again })
            }
            BoardCall::Ask { question, task_id } => {
                let id = task_id.as_deref().map(Self::task_id).transpose()?;
                message(board.ask(caller, id, &question)?)
            }
            BoardCall::Answer { message_id, body } => {
                let id = parse_label('m', &message_id)
                    .ok_or_else(|| BoardError::NotFound(format!("{message_id:?} does not name a message (m-<n>)")))?;
                let answer = board.answer(caller, project, id, &body)?;
                // A fresh answer to the question of a member whose task is held wakes it as a
                // note does, read as committed (`QM-06`).
                Ok(BoardReply::Message { message: board.message_view(&answer)?, queued_while_working: false })
            }
            BoardCall::QuestionDismiss { message_id } => {
                let id = parse_label('m', &message_id)
                    .ok_or_else(|| BoardError::NotFound(format!("{message_id:?} does not name a message (m-<n>)")))?;
                message(board.question_dismiss(caller, project, id)?)
            }
            BoardCall::RoleBrief => match caller {
                Caller::Member(member) => {
                    let (brief, revision, rules_read) = self.brief_given(member, self.key_of_caller(member));
                    changes.rules_owed = !rules_read;
                    Ok(BoardReply::RoleBrief { brief, revision })
                }
                Caller::Person => Err(refused("role brief is for a team member")),
            },
            // Kept for legacy callers, as `SpecsSet` is: no role brief or launch reads it.
            BoardCall::ProjectSpecsSet { on, folder, variant } => {
                let (updated, effective) = board.project_specs_set(caller, project, on, folder.as_deref(), variant)?;
                Ok(BoardReply::ProjectSpecs { project: self.project_shown(&updated, caller), effective })
            }
            BoardCall::SpecsTree => {
                let app = board.app_specs(caller)?;
                let effective = project.effective_specs(&app);
                let tree = crate::specs::read_specs_tree(Path::new(&project.dir), effective).map_err(refused)?;
                Ok(BoardReply::SpecsTree { tree })
            }
            BoardCall::SpecsFile { path } => {
                let app = board.app_specs(caller)?;
                let effective = project.effective_specs(&app);
                let file = crate::specs::read_specs_file(Path::new(&project.dir), &effective.folder, &path)
                    .map_err(refused)?;
                Ok(BoardReply::SpecsFile { file })
            }
            BoardCall::MessageApprove { message_id, body, reviewed } => {
                let id = parse_label('m', &message_id)
                    .ok_or_else(|| BoardError::NotFound(format!("{message_id:?} does not name a message (m-<n>)")))?;
                let approved = board.message_approve(caller, project, id, body.as_deref(), reviewed)?;
                self.wake.notify_one();
                message(approved)
            }
            // Still waiting for the person: nothing is brought, so nobody is woken (`T-606`).
            BoardCall::MessageRevise { message_id, body } => {
                let id = parse_label('m', &message_id)
                    .ok_or_else(|| BoardError::NotFound(format!("{message_id:?} does not name a message (m-<n>)")))?;
                message(board.message_revise(caller, project, id, &body)?)
            }
            BoardCall::MessageDecline { message_id, reason } => {
                let id = parse_label('m', &message_id)
                    .ok_or_else(|| BoardError::NotFound(format!("{message_id:?} does not name a message (m-<n>)")))?;
                let declined = board.message_decline(caller, project, id, reason.as_deref())?;
                self.wake.notify_one();
                message(declined)
            }
            BoardCall::Screen { member: target_name, task_id } => {
                if caller != &Caller::Person {
                    return Err(BoardError::NotAllowed(
                        "only the user may inspect a team member's terminal screen (not allowed from inside a team member's terminal)".to_owned(),
                    ));
                }
                let target = board
                    .ledger()
                    .member_by_name(project.id, &target_name)?
                    .ok_or_else(|| BoardError::NotFound(format!("no team member is named {target_name}")))?;
                let tid = task_id.as_deref().map(Self::task_id).transpose()?;
                let key = match tid {
                    Some(id) if !target.standing() => PaneKey { member: target.id, task: Some(id) },
                    _ => PaneKey::own(target.id),
                };
                let pane_id_of = |slot: &TerminalSlot| {
                    slot.live.as_ref().map(|live| live.pane_id.clone()).or_else(|| slot.ended_pane.clone())
                };
                let any_task = tid.is_none() && target.role.takes_tasks();
                let task_keys = if any_task { self.keys_of(&target) } else { Vec::new() };
                // PaneKill can leave an ID behind. Try the member's own or exact key first,
                // then open tasks in order. Drop the slot lock before each registry lookup.
                let mut keys = std::iter::once(&key).chain(&task_keys);
                let mut preferred = std::iter::from_fn(|| {
                    let slots = self.slots();
                    keys.find_map(|k| slots.get(k).and_then(pane_id_of))
                });
                let mut had_id = false;
                let mut registered = |id: String| {
                    had_id = true;
                    self.panes.get(&id)
                };
                let pane = preferred
                    .find_map(&mut registered)
                    .or_else(|| {
                        if !any_task {
                            return None;
                        }
                        // Remaining slots of this member, live before ended and oldest first within each.
                        let mut rest: Vec<_> = self
                            .slots()
                            .iter()
                            .filter(|(k, _)| k.member == target.id && **k != key && !task_keys.contains(k))
                            .filter_map(|(k, slot)| Some((slot.live.is_none(), k.task, pane_id_of(slot)?)))
                            .collect();
                        rest.sort_unstable_by_key(|(ended, task, _)| (*ended, *task));
                        rest.into_iter().find_map(|(_, _, id)| registered(id))
                    })
                    .ok_or_else(|| {
                        refused(match tid {
                            _ if had_id => format!("{}'s terminal is no longer running", target.name),
                            Some(id) => format!("{} has no terminal running for T-{id}", target.name),
                            None => format!("{} has no terminal running", target.name),
                        })
                    })?;
                let snap = pane.snapshot();
                let replay = pane.replay_since(None);
                let mut parser = vt100::Parser::new(snap.rows.max(1), snap.cols.max(1), 0);
                parser.process(&replay.bytes);
                let mut text = parser.screen().contents();
                while text.ends_with('\n') {
                    text.pop();
                }
                text.push('\n');
                Ok(BoardReply::Screen { member: target.name, task: tid.map(cf_proto::board::task_label), text })
            }
            BoardCall::CounselCopy { to, body, source } => {
                let sent = board.counsel_copy(caller, project, &to, &body, source.as_deref())?;
                let queued_while_working = self.recipient_is_working(&sent);
                Ok(BoardReply::Message { message: board.message_view(&sent)?, queued_while_working })
            }
            BoardCall::MemorySearch { query, task_id, kind, topic, handle, history, limit } => {
                let task_id = task_id.as_deref().map(|raw| Self::task_id_no_echo(raw, "memory task id")).transpose()?;
                let handle_seq = handle.as_deref().map(Self::memory_handle_no_echo).transpose()?;
                // Revalidate live grant, member identity, project incarnation, blind/unclassified
                // state, and search results inside ONE consistent read-only SQLite snapshot.
                let found = board.ledger().read_snapshot(|| -> Result<_, BoardError> {
                    if let Caller::Member(was) = caller {
                        match board.caller(pass)? {
                            Caller::Member(now)
                                if !now.left
                                    && now.id == was.id
                                    && now.scope == was.scope
                                    && now.role == was.role
                                    && now.project_id == project.id => {}
                            _ => {
                                return Err(BoardError::NotAllowed(
                                    "this terminal's pass is no longer valid for memory search".to_owned(),
                                ));
                            }
                        }
                    }
                    if board
                        .ledger()
                        .project(project.id)?
                        .is_none_or(|p| p.created_at_ms != project.created_at_ms || p.slug != project.slug)
                    {
                        return Err(BoardError::NotFound("this project is no longer on this board".to_owned()));
                    }
                    board.memory_search(
                        caller,
                        project,
                        &cf_engine::MemorySearchQuery {
                            query: query.as_deref(),
                            task_id,
                            kind,
                            topic,
                            handle_seq,
                            history,
                            limit,
                        },
                    )
                })?;
                Ok(BoardReply::MemorySearch {
                    hits: found.hits,
                    total_matched: found.total_matched,
                    truncated: found.truncated,
                })
            }
            BoardCall::MemorySave {
                kind,
                topic,
                summary,
                basis,
                limitation,
                attempt,
                verdict,
                task_id,
                supersedes,
            } => {
                let task_id = task_id.as_deref().map(|raw| Self::task_id_no_echo(raw, "memory task id")).transpose()?;
                let supersedes_seq = supersedes.as_deref().map(Self::memory_handle_no_echo).transpose()?;
                let saved = board.memory_save(
                    caller,
                    project,
                    &cf_engine::MemorySaveInput {
                        kind,
                        topic,
                        summary: summary.as_deref(),
                        basis,
                        limitation,
                        attempt,
                        verdict,
                        task_id,
                        supersedes_seq,
                    },
                )?;
                Ok(BoardReply::MemorySaved { saved })
            }
            BoardCall::MemoryWithdraw { handle } => {
                let handle_seq = Self::memory_handle_no_echo(&handle)?;
                let withdrawn = board.memory_withdraw(caller, project, handle_seq)?;
                Ok(BoardReply::MemoryWithdrawn { withdrawn })
            }
            call @ (BoardCall::BrowserRun { .. } | BoardCall::BrowserDiagnose { .. }) => {
                let run_gen = pass
                    .and_then(|token| self.board.ledger().run_grant_lookup(token).ok().flatten())
                    .map(|grant| grant.run_gen);
                self.handle_browser_call(caller, run_gen, project, call)
            }
            BoardCall::DesktopRun { .. } | BoardCall::DesktopStatus | BoardCall::DesktopDone => {
                Err(desktop_needs_peer_pid())
            }
            call @ (BoardCall::NativeSpecList { .. }
            | BoardCall::NativeSpecGet { .. }
            | BoardCall::NativeSpecExport { .. }
            | BoardCall::NativeSpecCreate { .. }
            | BoardCall::NativeSpecUpdate { .. }
            | BoardCall::NativeSpecSetStatus { .. }
            | BoardCall::NativeSpecCriterionAccept { .. }
            | BoardCall::NativeSpecLinkTask { .. }
            | BoardCall::NativeSpecUnlinkTask { .. }
            | BoardCall::NativeSpecLinkMemory { .. }
            | BoardCall::NativeSpecUnlinkMemory { .. }) => self.handle_native_spec(caller, project, call),
        }
    }

    pub(super) fn assign(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        member: &str,
    ) -> Result<cf_ledger::Task, BoardError> {
        let (task, member) = self.board.may_assign(caller, project, task_id, member)?;
        if task.blind == Some(true) && self.member_names_a_conversation(&member) {
            return Err(refused(format!(
                "cannot assign blind task {} to @{}: its harness arguments specify a conversation or resume flag",
                cf_proto::board::task_label(task.id),
                member.name
            )));
        }
        self.board.assigned(caller, &task, &member)
    }

    /// Waits, for a while, until the terminal of a task has ended its turn. A member reports its
    /// task from inside its turn, so whoever accepts at once arrives a moment before that turn
    /// is over. Only that terminal is waited for: its member's other tasks' go on as they are.
    pub(super) fn wait_for_the_terminal_to_rest(&self, key: Option<PaneKey>, task_id: &str) -> Result<(), BoardError> {
        let Some(key) = key else {
            return Ok(());
        };
        let give_up = Instant::now() + ACCEPT_WAIT;
        while self.is_working(key) {
            if Instant::now() >= give_up {
                return Err(refused(format!(
                    "the team member that holds {task_id} is still working; accept it when its turn \
                     has ended"
                )));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    /// Accepts a done task's result: the task is finished. The work is where its worker
    /// did it, in the project's folder: nothing there is changed, and nothing is merged.
    /// The terminal that was started for this task is ended with it; its member's other
    /// tasks' terminals go on.
    #[cfg(test)]
    pub(super) fn accept(
        self: &Arc<Self>,
        caller: &Caller,
        project: &Project,
        task_id: i64,
    ) -> Result<BoardReply, BoardError> {
        self.accept_with_outcome(caller, project, task_id, None)
    }

    pub(super) fn accept_with_outcome(
        self: &Arc<Self>,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        outcome: Option<cf_proto::TaskOutcome>,
    ) -> Result<BoardReply, BoardError> {
        let task = self.board.may_accept(caller, project, task_id)?;
        let label = cf_proto::board::task_label(task.id);
        let key = self.key_of_task(&task);
        // The terminal rested before this call took the board's turn. If it has begun another
        // turn since, it is at work on the task again.
        if key.is_some_and(|key| self.is_working(key)) {
            return Err(refused(format!(
                "the team member that holds {label} is working again; accept it when its turn has ended"
            )));
        }
        // Capture the active worker task conversation before `accepted()` archives it (`A2-16`, `#9`).
        let pre_conv = key.filter(|k| k.task.is_some()).and_then(|k| self.active_copy(k));
        let finished = self.board.accepted_with_outcome(task.id, outcome)?;
        self.browser.remove_login_requesters_for_task(project.id, finished.id);
        // The task terminal ends with its task.
        if let Some(key) = key.filter(|key| key.task.is_some()) {
            // The folder its pane ran in, read before the pane is ended: a task that took up an
            // earlier task's agy conversation ran in that task's.
            let live_dir = self.live_launch_dir(key);
            // No new terminal is started for the task meanwhile: that is a change of the
            // board, and this call holds the board's turn.
            let gone = self.end_pane(key);
            // The task is held no longer: its terminal (and any ended pane buffer) is forgotten,
            // and a start that failed for it is not held against its member.
            self.forget_slot(key);
            // Schedule off-turn copy BEFORE deleting the task's launch dir so exports beside it
            // (e.g. Devin) are preserved for Worker History (`A2-16`, `#9`).
            let cleanup = if gone {
                live_dir.or_else(|| {
                    self.board
                        .ledger()
                        .member(key.member)
                        .ok()
                        .flatten()
                        .map(|member| self.launch_dir(project, &member, key))
                })
            } else {
                None
            };
            if let Some(conv) = pre_conv {
                self.copy_scheduled(vec![conv], cleanup);
            } else if let Some(dir) = cleanup {
                self.remove_launch_dir_if_unused(&dir);
            }
        }
        let mut view = self.board.task_view(&finished)?;
        view.checks.clear();
        Ok(BoardReply::Accept { task: view })
    }
}
