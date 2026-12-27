//! What each [`BoardCall`] is to those that carry it: the host, `cf4` and the app's window.
//!
//! `rules_of` is the one table. The host and `cf4` ask it through [`BoardCall::policy`], and the
//! window reads `apps/ui/src/bindings/BoardCallPolicy.ts`, which the tests write from the same rules.

use ts_rs::TS;

use crate::board::BoardCall;
use crate::host::{
    CONSENSUS_SEARCH_CAPABILITY, PROJECT_THREADS_CAPABILITY, ROUTINES_CAPABILITY, ROUTINE_DRAFT_CAPABILITY,
    ROUTINE_ON_DEMAND_CAPABILITY,
};

/// What carrying a call out changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardCallEffect {
    /// It only looks: it changes nothing on the board and announces nothing.
    ReadOnly,
    /// It changes the board's store alone, so its receipt is saved in the same transaction
    /// (`ARCH-08`). A terminal it lets start is started once that is committed.
    PureLedger,
    /// It changes the board, and starts or ends terminals as it is carried out.
    PaneIo,
    /// It acts on what runs now: a terminal, a browser or the desktop. Its caller sends no `op_id`,
    /// as a kept reply could say what is no longer so.
    LiveSideEffect,
}

/// Where the host keeps the receipt of a call that carries an `op_id` (`operation_receipts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptScope {
    /// It keeps none, whatever `op_id` the call carries.
    None,
    /// By its caller.
    Global,
    /// By its caller and the very project it was asked of, so that one made anew under the same
    /// name never answers with a receipt of the one before.
    ProjectIncarnation,
}

/// Who may make a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallAudience {
    /// Whom the board's own rules let, as it carries the call out.
    BoardDecides,
    /// These callers alone: the host refuses anyone else in these words, before it looks at more.
    Only { callers: Callers, checked: AudienceCheck, refusal: &'static str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Callers {
    Person,
    Counsel,
    PersonAndCounsel,
}

/// When the host refuses a caller outside a call's audience.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudienceCheck {
    /// Before it looks at the session the call names, or at whether a `--blind` task makes it.
    BeforeSession,
    /// Once a `--blind` task's call has been refused as one.
    AfterBlindGate,
}

/// Whether a call whose reply was lost may go again to another host than it was first sent to, or
/// to one that does not say which it is. Named by what `cf4` says of a call it does not send again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostIdRetry {
    /// It may, from `cf4` and from the window.
    AnyHost,
    /// It may from `cf4`, and not from the window.
    SameHostFromWindow,
    /// A Counsel's draft approved, declined or revised. It may from the window, and not from `cf4`,
    /// as is so of the two reads below.
    Draft,
    MemoryRead,
    NativeSpecRead,
    /// It may not. A write of the memory, checks, blind tasks, linked specs, threads and drafts.
    W2bWrite,
    /// It may not.
    NativeSpecWrite,
}

impl HostIdRetry {
    /// Whether the window sends the call again only to the very host it was first sent to.
    pub const fn same_host_from_window(self) -> bool {
        match self {
            Self::SameHostFromWindow | Self::W2bWrite | Self::NativeSpecWrite => true,
            Self::AnyHost | Self::Draft | Self::MemoryRead | Self::NativeSpecRead => false,
        }
    }
}

/// What was added to the board under the protocol spoken now: a host of it may be from before, so
/// each is asked only of one that advertises it at hello.
#[derive(Debug, Clone, Copy, PartialEq, Eq, TS)]
#[ts(export, rename_all = "kebab-case")]
pub enum BoardCapability {
    ProjectThreads,
    ConsensusSearch,
    Routines,
    RoutineDraft,
    RoutineOnDemand,
}

impl BoardCapability {
    /// The word a host advertises it with.
    pub const fn word(self) -> &'static str {
        match self {
            Self::ProjectThreads => PROJECT_THREADS_CAPABILITY,
            Self::ConsensusSearch => CONSENSUS_SEARCH_CAPABILITY,
            Self::Routines => ROUTINES_CAPABILITY,
            Self::RoutineDraft => ROUTINE_DRAFT_CAPABILITY,
            Self::RoutineOnDemand => ROUTINE_ON_DEMAND_CAPABILITY,
        }
    }
}

/// What a call needs its host to advertise, in the order it is looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallCapabilities {
    from_person: &'static [BoardCapability],
    from_member: &'static [BoardCapability],
}

impl CallCapabilities {
    /// `by_member`: a team member calls, not the person.
    pub const fn of(self, by_member: bool) -> &'static [BoardCapability] {
        if by_member {
            self.from_member
        } else {
            self.from_person
        }
    }
}

/// What a call is to those that carry it, its payload looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardCallPolicy {
    pub effect: BoardCallEffect,
    pub receipt_scope: ReceiptScope,
    pub audience: CallAudience,
    pub host_id_retry: HostIdRetry,
    pub capabilities: CallCapabilities,
}

impl BoardCallPolicy {
    const fn with(mut self, change: PolicyChange) -> Self {
        match change {
            PolicyChange::Only(callers, refusal) => {
                self.audience = CallAudience::Only { callers, checked: AudienceCheck::AfterBlindGate, refusal };
            }
            PolicyChange::Receipt(scope) => self.receipt_scope = scope,
            PolicyChange::Retry(retry) => self.host_id_retry = retry,
            PolicyChange::Needs(all) => self.capabilities = CallCapabilities { from_person: all, from_member: all },
        }
        self
    }

    /// Whether the window may send the call again under the `op_id` it carries: not one that acts
    /// at once and of which the host keeps no receipt, as it would be done twice.
    pub const fn replayable(&self) -> bool {
        !matches!((self.effect, self.receipt_scope), (BoardCallEffect::LiveSideEffect, ReceiptScope::None))
    }
}

/// What in a call's payload its policy can turn on: the only way it can ([`rules_of`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayloadCase {
    Assignee,
    Blind,
    Checks,
    Memory,
    OnDemand,
    SessionId,
    Sessions,
    Specs,
    Workspace,
}

/// How a [`PayloadCase`] is read of a call that is not yet a [`BoardCall`], as the window holds it. A
/// field left out and one that is null are the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseReading {
    IsTrue,
    /// It is there, and may be an empty list: an empty `checks` clears a task's checks.
    IsGiven,
    /// It is a list with something in it: an empty one says no more than none.
    HasItems,
    /// The routine has no schedule ([`crate::RoutineSchedule::is_on_demand`]).
    IsOnDemand,
}

impl PayloadCase {
    /// The name the window knows the case by, which is its field's but for `onDemand`, and how it is
    /// read there: as [`BoardCall::matches_case`] reads it here.
    pub const fn on_the_wire(self) -> (&'static str, CaseReading) {
        match self {
            Self::Assignee => ("assignee", CaseReading::IsGiven),
            Self::Blind => ("blind", CaseReading::IsTrue),
            Self::Checks => ("checks", CaseReading::IsGiven),
            Self::Memory => ("memory", CaseReading::IsGiven),
            Self::OnDemand => ("onDemand", CaseReading::IsOnDemand),
            Self::SessionId => ("session_id", CaseReading::IsGiven),
            Self::Sessions => ("sessions", CaseReading::HasItems),
            Self::Specs => ("specs", CaseReading::HasItems),
            Self::Workspace => ("workspace", CaseReading::IsTrue),
        }
    }
}

/// What a [`PayloadCase`] changes in the policy of a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PolicyChange {
    /// These callers alone, looked at after the blind gate.
    Only(Callers, &'static str),
    Receipt(ReceiptScope),
    Retry(HostIdRetry),
    /// It needs all of these: what it needs in any case, and then more.
    Needs(&'static [BoardCapability]),
}

/// The policy of one kind of call, and what its payload changes in it, in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CallRules {
    always: BoardCallPolicy,
    when: &'static [(PayloadCase, PolicyChange)],
}

/// Each starts from [`CallRules::new`]: what a call of the table says nothing more of is decided by
/// the board's own rules, may go again to any host, and needs no capability.
impl CallRules {
    const LOOKS: Self = Self::new(BoardCallEffect::ReadOnly, ReceiptScope::None);
    const LEDGER: Self = Self::new(BoardCallEffect::PureLedger, ReceiptScope::Global);
    const LEDGER_OF_PROJECT: Self = Self::new(BoardCallEffect::PureLedger, ReceiptScope::ProjectIncarnation);
    const PANES: Self = Self::new(BoardCallEffect::PaneIo, ReceiptScope::Global);
    /// `cf4` and the window send no `op_id` with it. One that comes with it is kept a receipt all
    /// the same.
    const LIVE_TERMINAL: Self = Self::new(BoardCallEffect::LiveSideEffect, ReceiptScope::Global);
    const LIVE_TOOL: Self = Self::new(BoardCallEffect::LiveSideEffect, ReceiptScope::None);

    /// The defaults of the other three: [`CallAudience::BoardDecides`], [`HostIdRetry::AnyHost`] and
    /// no capabilities. A call that is to be narrower must say so: nothing asks for it.
    const fn new(effect: BoardCallEffect, receipt_scope: ReceiptScope) -> Self {
        let always = BoardCallPolicy {
            effect,
            receipt_scope,
            audience: CallAudience::BoardDecides,
            host_id_retry: HostIdRetry::AnyHost,
            capabilities: CallCapabilities { from_person: &[], from_member: &[] },
        };
        Self { always, when: &[] }
    }

    const fn only(mut self, callers: Callers, refusal: &'static str) -> Self {
        self.always = self.always.with(PolicyChange::Only(callers, refusal));
        self
    }

    /// As [`Self::only`], looked at before the session the call names.
    const fn only_before_session(mut self, callers: Callers, refusal: &'static str) -> Self {
        self.always.audience = CallAudience::Only { callers, checked: AudienceCheck::BeforeSession, refusal };
        self
    }

    const fn retry(mut self, retry: HostIdRetry) -> Self {
        self.always = self.always.with(PolicyChange::Retry(retry));
        self
    }

    const fn needs(mut self, all: &'static [BoardCapability]) -> Self {
        self.always = self.always.with(PolicyChange::Needs(all));
        self
    }

    const fn needs_by_caller(
        mut self,
        from_person: &'static [BoardCapability],
        from_member: &'static [BoardCapability],
    ) -> Self {
        self.always.capabilities = CallCapabilities { from_person, from_member };
        self
    }

    const fn when(mut self, when: &'static [(PayloadCase, PolicyChange)]) -> Self {
        self.when = when;
        self
    }
}

/// Makes [`rules_of`]: a `match` on the call with no catch-all, so that a call left out of the table
/// does not compile. It takes each kind by its name alone and its rules as a constant: rules that
/// look at the payload do not compile either, but for the cases they name with `when`, which the
/// window's table is written from too.
macro_rules! rules_by_kind {
    ($($($kind:ident)|+ => $rules:expr,)+) => {
        fn rules_of(call: &BoardCall) -> CallRules {
            use BoardCapability::{ConsensusSearch, ProjectThreads, RoutineDraft, RoutineOnDemand, Routines};
            use CallRules as R;
            use Callers::{Counsel, Person, PersonAndCounsel};
            use HostIdRetry::{Draft, MemoryRead, NativeSpecRead, NativeSpecWrite, SameHostFromWindow, W2bWrite};
            use PayloadCase::{Assignee, Blind, Checks, Memory, OnDemand, SessionId, Sessions, Specs, Workspace};
            use PolicyChange::{Needs, Only, Receipt, Retry};

            match call {
                $($(BoardCall::$kind { .. })|+ => {
                    const RULES: CallRules = $rules;
                    RULES
                })+
            }
        }
    };
}

const CHANGES_A_MEMBER: &str = "only the person may change or retry a team member";
const DEFAULT_TEAM: &str = "only the person may use the Default Team";
const DEFAULT_COUNSEL: &str = "only the person may use the Default Counsel";
const LISTS_HARNESSES: &str = "only the user may list harnesses and models";
const READS_ROUTINE_RUNS: &str = "only the user may read a routine's runs and times";
const CHANGES_A_ROUTINE: &str = "only the person may change or run a routine";

rules_by_kind! {
    // Projects and the settings of the app.
    ProjectLookup | ProjectList | SpecsGet | SpecsTree | SpecsFile | GlobalRulesGet => R::LOOKS,
    ProjectStart => R::PANES
        .only(Person, "only the person may start a project")
        .when(&[(Sessions, Retry(SameHostFromWindow))]),
    // Asked of the thread it is made from: its receipt goes as that one is removed.
    ProjectThreadStart => R::LEDGER_OF_PROJECT
        .only(Person, "only the person may start a thread")
        .retry(W2bWrite)
        .needs(&[ProjectThreads]),
    ProjectResume | ProjectClose | ProjectRemove => R::PANES,
    // Any host gives a thread a name of its own.
    ProjectRename => R::LEDGER.when(&[(Workspace, Needs(&[ProjectThreads]))]),
    ProjectArchive | ProjectRestore | ProjectDescribe | ProjectAutoQuotaRecovery => R::LEDGER,
    SpecsSet | ProjectSpecsSet | GlobalRulesSet => R::LEDGER,
    DefaultTeamGet => R::LOOKS.only(Person, DEFAULT_TEAM),
    DefaultTeamSet | TeamApplyDefault => R::LEDGER.only(Person, DEFAULT_TEAM),
    DefaultCounselGet => R::LOOKS.only(Person, DEFAULT_COUNSEL),
    DefaultCounselSet => R::LEDGER.only(Person, DEFAULT_COUNSEL),

    // The team.
    Harnesses | Models => R::LOOKS.only_before_session(Person, LISTS_HARNESSES),
    MemberAdd => R::LEDGER
        .only(Person, CHANGES_A_MEMBER)
        .when(&[(SessionId, Retry(SameHostFromWindow))]),
    MembersAdd | MemberChange => R::LEDGER.only(Person, CHANGES_A_MEMBER),
    MemberRetry | MemberVerifyAccess | MemberRetrySchedule | MemberRetryCancel | ProjectRetryQuota =>
        R::LEDGER_OF_PROJECT.only(Person, CHANGES_A_MEMBER),
    MemberConsensusSet =>
        R::LEDGER.only(Person, "only the person may change who takes part in the Consensus Group"),
    MemberTier => R::LEDGER,
    MemberSwitch => R::PANES.only(Person, CHANGES_A_MEMBER),
    MemberRemove => R::PANES,
    // Repeating a stop, a start or a pending switch reports the terminal as it is now.
    MemberSwitchNow => R::LIVE_TERMINAL.only(Person, CHANGES_A_MEMBER),
    MemberStop | MemberStart => R::LIVE_TERMINAL,

    // Tasks and messages.
    Show | TaskShow | ForYou | Started | TeamNews | MidTurnCheck => R::LOOKS,
    LogPage | History | RoleBrief | Screen => R::LOOKS,
    TaskNew => R::LEDGER.when(&[
        (Assignee, Only(Person, "only the person may assign a task by name. Use role and tier")),
        (Checks, Retry(W2bWrite)),
        (Specs, Retry(W2bWrite)),
        (Specs, Receipt(ReceiptScope::ProjectIncarnation)),
        (Blind, Retry(W2bWrite)),
    ]),
    TaskAssign => R::LEDGER.only(Person, "only the person may reassign tasks"),
    TaskEdit => R::LEDGER.when(&[(Checks, Retry(W2bWrite))]),
    TaskFinish => R::LEDGER.when(&[(Memory, Retry(W2bWrite))]),
    TaskRework | TaskDelete | TasksDeleteFinished | Say | Ask | Answer => R::LEDGER,
    TaskAccept | TaskCancel => R::PANES,
    Inbox => R::LEDGER_OF_PROJECT,
    QuestionDismiss => R::LEDGER.only(Person, "only the person may dismiss a question"),
    MessageApprove | MessageDecline => R::LEDGER.retry(Draft),
    MessageRevise => R::LEDGER
        .only(Counsel, "only the Counsel that wrote a draft to the Chief may revise it")
        .retry(Draft),
    CounselCopy => R::LEDGER.only(Person, "only the user may send a copy to Counsel"),

    // Memory and Native Specs.
    MemorySearch => R::LOOKS.retry(MemoryRead),
    MemorySave | MemoryWithdraw => R::LEDGER_OF_PROJECT.retry(W2bWrite),
    NativeSpecList | NativeSpecGet => R::LOOKS.retry(NativeSpecRead),
    NativeSpecExport => R::LOOKS
        .only_before_session(Person, "only the user may export project specs")
        .retry(NativeSpecRead),
    NativeSpecCreate | NativeSpecUpdate | NativeSpecSetStatus | NativeSpecCriterionAccept =>
        R::LEDGER_OF_PROJECT.retry(NativeSpecWrite),
    NativeSpecLinkTask | NativeSpecUnlinkTask | NativeSpecLinkMemory | NativeSpecUnlinkMemory =>
        R::LEDGER_OF_PROJECT.retry(NativeSpecWrite),

    // The browser and the desktop.
    BrowserRun | BrowserDiagnose | DesktopRun | DesktopDone => R::LIVE_TOOL,
    DesktopStatus => R::LOOKS,

    // Consensus rounds.
    ConsensusList | ConsensusShow => R::LOOKS,
    ConsensusSearch => R::LOOKS.needs(&[ConsensusSearch]),
    ConsensusAsk | ConsensusAmend | ConsensusNote | ConsensusClose => R::LEDGER,
    ConsensusReply | ConsensusClarify | ConsensusSkip | ConsensusSummarizeNow => R::LEDGER,

    // Routines. A host from before drafts lists them for the person alone, and one from before
    // routines on demand refuses those as having no day to run on.
    RoutineList => R::LOOKS
        .only_before_session(PersonAndCounsel, "only the user and Counsels may list routines")
        .needs_by_caller(&[Routines], &[RoutineDraft]),
    RoutineRuns | RoutinePreview => R::LOOKS
        .only_before_session(Person, READS_ROUTINE_RUNS)
        .needs(&[Routines]),
    RoutineSave => R::LEDGER_OF_PROJECT
        .only(Person, CHANGES_A_ROUTINE)
        .retry(SameHostFromWindow)
        .needs(&[Routines])
        .when(&[(OnDemand, Needs(&[Routines, RoutineOnDemand]))]),
    RoutineDraft => R::LEDGER_OF_PROJECT
        .only_before_session(Counsel, "only a Counsel may draft a routine")
        .retry(W2bWrite)
        .needs(&[RoutineDraft])
        .when(&[(OnDemand, Needs(&[RoutineDraft, RoutineOnDemand]))]),
    RoutineSetEnabled | RoutineRemove | RoutineRunNow => R::LEDGER_OF_PROJECT
        .only(Person, CHANGES_A_ROUTINE)
        .retry(SameHostFromWindow)
        .needs(&[Routines]),
}

impl BoardCall {
    /// What the call is to those that carry it: the rules of its kind, and those of the cases its
    /// payload is of. A call added to [`BoardCall`] is decided once, in the table above.
    pub fn policy(&self) -> BoardCallPolicy {
        let CallRules { always, when } = rules_of(self);
        let of_its_payload = when.iter().filter(|(case, _)| self.matches_case(*case));
        of_its_payload.fold(always, |policy, (_, change)| policy.with(*change))
    }

    /// Whether the call's payload is of this case.
    pub fn matches_case(&self, case: PayloadCase) -> bool {
        match case {
            PayloadCase::Assignee => matches!(self, Self::TaskNew { assignee: Some(_), .. }),
            PayloadCase::Blind => matches!(self, Self::TaskNew { blind: true, .. }),
            PayloadCase::Checks => {
                matches!(self, Self::TaskNew { checks: Some(_), .. } | Self::TaskEdit { checks: Some(_), .. })
            }
            PayloadCase::Memory => matches!(self, Self::TaskFinish { memory: Some(_), .. }),
            PayloadCase::OnDemand => {
                matches!(self, Self::RoutineSave { routine, .. } | Self::RoutineDraft { routine }
                    if routine.schedule.is_on_demand())
            }
            PayloadCase::SessionId => matches!(self, Self::MemberAdd { session_id: Some(_), .. }),
            PayloadCase::Sessions => matches!(self, Self::ProjectStart { sessions, .. } if !sessions.is_empty()),
            PayloadCase::Specs => matches!(self, Self::TaskNew { specs: Some(specs), .. } if !specs.is_empty()),
            PayloadCase::Workspace => matches!(self, Self::ProjectRename { workspace: true, .. }),
        }
    }
}

#[cfg(test)]
#[path = "policy_tests.rs"]
mod tests;
