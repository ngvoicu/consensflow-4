//! The board: who may do what, and what each step does to a task.

mod consensus;
pub use consensus::ConsensusAsk;
mod default_counsel;
mod default_team;
pub use default_team::SlotPlan;
mod handover;
pub mod inspection;
pub use inspection::{
    compact_preview, reads_diagnostics, task_matches_filter, COMPACT_PREVIEW_CHARS, COUNSEL_COPY_MAX_BYTES,
};
mod members;
pub mod memory;
pub use memory::{
    memory_record_view, normalize_search_text, tokenize_query, validate_memory_summary, MemorySaveInput,
    MemorySearchQuery, MemorySearchResult, BLIND_MEMORY_HANDLE,
};
mod messages;
mod projects;
mod quota;
mod routines;
pub use routines::RoutineTick;
mod routing;
pub mod specs;
pub use specs::{project_spec_blind, NativeSpecCreateInput, NativeSpecUpdateInput};
mod tasks;
pub use tasks::{ExhaustedDispatch, ExhaustedStage, TaskNewOptions, TASK_SPECS_MAX};
mod views;
pub use views::retry_key_shown;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use cf_base::time::Clock;
use cf_ledger::{Ledger, LedgerError, Member, Message, NewMessage, Party, Project, Task};
use cf_proto::board::{task_label, BOARD, PERSON};
use cf_proto::{MemberRole, MessageKind, TaskOutcome, TaskState, Tier};
use thiserror::Error;

use crate::delivery::GaveUp;
use crate::text;

#[derive(Debug, Error)]
pub enum BoardError {
    #[error(transparent)]
    Ledger(#[from] LedgerError),
    /// The caller did not reach the board through a current run's verified connection.
    #[error("{text}")]
    Route { code: &'static str, text: &'static str },
    /// The caller is not who may do this.
    #[error("{0}")]
    NotAllowed(String),
    /// The thing named is not on the board.
    #[error("{0}")]
    NotFound(String),
    /// The thing named is there, and this cannot be done to it as it stands.
    #[error("{0}")]
    Refused(String),
    /// A slot that is already at capacity (`MemberRole::slot_cap`).
    #[error("{0}")]
    SlotTaken(String),
    /// A finish refused while notes or answers on the task wait unread: a refusal (`refused`
    /// on the wire), told apart so the host knows the member is to read first (`A11-07`).
    #[error("{0}")]
    UnreadBeforeFinish(String),
}

impl BoardError {
    /// A short fixed word for the kind of refusal, for a caller that is a program.
    pub fn code(&self) -> &'static str {
        match self {
            BoardError::Ledger(_) => "store-failed",
            BoardError::Route { code, .. } => code,
            BoardError::NotAllowed(_) => "not-allowed",
            BoardError::NotFound(_) => "not-found",
            BoardError::Refused(_) | BoardError::UnreadBeforeFinish(_) => "refused",
            BoardError::SlotTaken(_) => "slot-taken",
        }
    }
}

/// What a `say` did (`BFR-07`): a message written, or a task's brief told more before its
/// member reads it.
#[derive(Debug, Clone)]
pub enum Said {
    Message(Message),
    Brief(Task),
}

/// Rejects retired non-selectable roles (specifically legacy `advisor`) on every new typed input,
/// pointing the caller to `architect` (`Architect / Advisor`).
pub fn require_selectable_role(role: MemberRole) -> Result<(), BoardError> {
    if role.is_selectable() {
        return Ok(());
    }
    refused("the `advisor` role has been merged into `architect` (Architect / Advisor): use `architect` instead")
}

/// The refusal of a slot at capacity (`role.slot_cap()`).
fn slot_taken(role: MemberRole, tier: Option<Tier>, holders: &[cf_ledger::Member]) -> BoardError {
    let role = role.effective();
    let cap = role.slot_cap();
    let names = holders.iter().map(|h| format!("@{}", h.name)).collect::<Vec<_>>().join(", ");
    BoardError::SlotTaken(match (role, tier) {
        (MemberRole::Chief, _) => format!("this project already has a Chief: {names}"),
        (MemberRole::Counsel, _) => format!("a project has at most {cap} Counsel: {names}"),
        (_, Some(tier)) => format!(
            "the {} {} slot is full ({}/{cap} instances: {names}). Pick another tier or remove one first",
            tier.word(),
            role.name(),
            holders.len()
        ),
        (_, None) => unreachable!("taking roles always have a tier"),
    })
}

/// Who is making a call: the person at the command line or the window, or a member's agent.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant, reason = "one is made for each call, and read where it was made")]
pub enum Caller {
    Person,
    Member(Member),
}

impl Caller {
    /// Who the caller is, as the store names a party.
    pub fn party(&self) -> Party {
        match self {
            Caller::Person => Party::Person,
            Caller::Member(member) => Party::Member(member.id),
        }
    }

    /// The caller's role (`None` for the user).
    pub fn role(&self) -> Option<MemberRole> {
        match self {
            Caller::Person => None,
            Caller::Member(member) => Some(member.role),
        }
    }

    /// Whether this caller may read provider/harness diagnostics ([`reads_diagnostics`]).
    pub fn reads_diagnostics(&self) -> bool {
        reads_diagnostics(self.role())
    }
}

/// Host-supplied predicate telling whether `(harness_id, args)` explicitly names or resumes a
/// harness conversation (used to enforce fresh-session isolation for persisted `--blind` tasks
/// inside atomic board mutations and deferred slot dispatch, `B2` / T-1500).
pub type NamesConversation = Arc<dyn Fn(&str, &[String]) -> bool + Send + Sync>;

/// What a member's harness runs on, as it is told apart from what another's does: its model as it
/// is listed, where it is.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RunsAs {
    pub harness: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub args: Vec<String>,
}

/// Host-supplied reading of what a harness given `Runs` runs on: a model or an effort that the
/// person's own arguments pick is its own, and only the rest are arguments.
pub type ReadsRuns = Arc<dyn Fn(Runs<'_>) -> RunsAs + Send + Sync>;

/// Host-supplied transient state of a member that the store does not hold (`QM-15`): `Paused` or
/// `Stopping` while the host's own terminals say so, none otherwise. Read by
/// [`Board::availability`]; it never reads the store.
pub type RuntimeState = Arc<dyn Fn(&Member) -> Option<cf_proto::Availability> + Send + Sync>;

/// Host's in-memory quota decision for new assignments only. Never reads the store.
pub type QuotaReserved = Arc<dyn Fn(&Member) -> bool + Send + Sync>;

pub struct Board {
    ledger: Ledger,
    clock: Arc<dyn Clock>,
    names_conversation: Option<NamesConversation>,
    reads_runs: Option<ReadsRuns>,
    runtime_state: Option<RuntimeState>,
    quota_reserved: Option<QuotaReserved>,
    #[cfg(any(test, feature = "fault-inject"))]
    stop: Option<StopAt>,
}

/// What is done as a change reaches one of its named steps: a test's host ends there, as a
/// crash would, to show what a crash at that step leaves. A board has none outside a test.
#[cfg(any(test, feature = "fault-inject"))]
pub type StopAt = Arc<dyn Fn(&'static str) + Send + Sync>;

/// What kind of provider refusal caused a turn or task to stop (`m-4431`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalCause {
    /// Usage / quota limit reached.
    Usage,
    /// Account out of credit.
    Credit,
    /// Temporary rate limit (429 / too many requests).
    Rate,
    /// Configured model is unavailable or moved.
    ModelUnavailable,
}

impl RefusalCause {
    /// Converts a durable ledger refusal kind (`Usage` or `Credit`) into a [`RefusalCause`].
    pub const fn from_ledger(kind: cf_ledger::RefusalKind) -> Self {
        match kind {
            cf_ledger::RefusalKind::Usage => Self::Usage,
            cf_ledger::RefusalKind::Credit => Self::Credit,
        }
    }

    /// Whether a confirmed refusal of this kind blocks its member (`QM-02`): a usage or credit
    /// exhaustion, which only an attempt the person allowed ends. A message never retries it.
    pub const fn blocks(self) -> bool {
        matches!(self, Self::Usage | Self::Credit)
    }
}

/// Typed cause for provider refusals, harness errors, terminal failures and the board's own
/// operational reasons (`m-4431`).
///
/// Diagnostic text (`detail`, `said`, cooldown info) travels strictly inside these variants and
/// is worded per [`crate::text::Reader`] in `cf-engine/src/text/bodies.rs`: only the person reads
/// it. Every other reader never receives provider names, quota/credit headings, reset times,
/// cooldown durations, or raw harness quotes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause<'a> {
    /// Provider refused a turn (`usage`, `credit`, `rate`, or `model unavailable`).
    ProviderRefusal {
        kind: RefusalCause,
        /// Board-worded diagnostic summary for the user (e.g. `"quota reached; resets in about 1 h 5 min"`,
        /// `"Fable limit reached"`, `"account out of credit"`, `"temporary rate limit"`,
        /// `"model unavailable or moved"`).
        detail: &'a str,
        /// What the harness/provider wrote, when available.
        said: Option<&'a str>,
    },
    /// Harness reported an error that is not a classified provider refusal.
    HarnessError {
        /// Raw words from the harness or turn error record, when any.
        said: Option<&'a str>,
        /// Optional cooldown note for the user (e.g. `"@w1 was placed in cooldown (15 min)..."`).
        rested_note: Option<&'a str>,
    },
    /// Harness is waiting to be signed in (fixed board reason: only the user can sign in).
    SignIn,
    /// Terminal failed to start or exited before reading (`why` is host/OS error text).
    TerminalFailure { why: &'a str },
    /// Fixed board-authored operational reason (e.g. delivery exhaustion).
    Board(&'a str),
}

impl Cause<'_> {
    /// Diagnostic string stored in ledger columns (`pending_handoffs.why`, `member_cooldowns.reason`)
    /// — visible only to diagnostic readers via host-exit projection.
    pub fn stored_reason(&self) -> String {
        match *self {
            Cause::ProviderRefusal { detail, said, .. } => {
                let mut out = detail.to_owned();
                if let Some(said) = said.map(str::trim).filter(|s| !s.is_empty() && *s != detail) {
                    out.push_str(": ");
                    out.push_str(said);
                }
                out
            }
            Cause::HarnessError { said, .. } => match said.map(str::trim).filter(|s| !s.is_empty()) {
                Some(said) => format!("harness reported an error: {said}"),
                None => "harness reported an error".to_owned(),
            },
            Cause::SignIn => "harness is waiting to be signed in".to_owned(),
            Cause::TerminalFailure { why } => why.to_owned(),
            Cause::Board(why) => why.to_owned(),
        }
    }
}

/// Why a worker is not getting on with its task, as whoever decides on the task is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble<'a> {
    /// Its turn ended, after its one reminder, with no result reported and no question.
    /// What it said as its turn ended the first time, and what it said after the reminder,
    /// where its harness hands that over.
    Silent {
        said_then: Option<&'a str>,
        said_after: Option<&'a str>,
        /// What its harness hands over is the first line of what the agent said, and no
        /// more: the note says so, and does not pass a line off as the whole reply.
        first_line: bool,
    },
    /// What was written to it did not get to it, and the board has stopped trying: what the
    /// board saw, and how it gave up, which says what would get it going again.
    NotReached { why: &'a str, gave_up: GaveUp },
    /// Its terminal ended while the task was under way, with nothing waiting that would
    /// start it.
    TerminalEnded,
    /// Its harness reported an error while it held the task: not a question that waits for
    /// the person, an error of the harness's own. Worded per reader from [`Cause`].
    HarnessError(Cause<'a>),
    /// Its provider refused its turn (quota, credit, rate, or model unavailable), worded per
    /// reader from [`Cause`]. A usage or credit refusal holds the task with its blocked member.
    Refused(Cause<'a>),
}

/// What a standing seat's attention alert says of it (`ARCH-21`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attention<'a> {
    /// It cannot go on by itself, and why: its provider refused it (a usage or credit refusal
    /// blocks it), or its harness waits to be signed in. Worded per reader from [`Cause`].
    Blocked(Cause<'a>),
    /// A turn of its ended in a harness error that is no refusal: its work may be stalled until
    /// somebody has it continue. Worded per reader from [`Cause`].
    TurnFailed(Cause<'a>),
}

/// The most characters in a project's name, and in what the person writes of it.
const NAME_MOST: usize = 100;
const DESCRIPTION_MOST: usize = 200;

fn refused<T>(why: impl Into<String>) -> Result<T, BoardError> {
    Err(BoardError::Refused(why.into()))
}

fn slug_of(name: &str) -> String {
    let mut slug = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-').to_owned();
    if slug.is_empty() {
        "project".to_owned()
    } else {
        slug
    }
}

fn member_name_is_plain(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name.chars().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
        && !name.starts_with('-')
        && name != PERSON
        && name != BOARD
        // The person's other names on the board: a member so named could never be written to.
        && name != "person"
        && name != "human"
}

fn check_member_name(name: &str) -> Result<(), BoardError> {
    if member_name_is_plain(name) {
        return Ok(());
    }
    refused(format!(
        "a team member's name is lowercase letters, digits and hyphens, up to 32 characters, not starting with a \
         hyphen, and not one that means the user or the board: {name:?}"
    ))
}

/// Whether a task in this state is in its member's hand: given and not accepted/cancelled, as
/// `Ledger::open_tasks_of` has it.
fn in_hand(state: TaskState) -> bool {
    matches!(state, TaskState::Queued | TaskState::Working | TaskState::Waiting | TaskState::Done)
}

/// A task's state as a hand-over says it.
fn state_word(state: TaskState) -> &'static str {
    match state {
        TaskState::Backlog => "not given to anyone yet",
        TaskState::Queued => "not read yet",
        TaskState::Working => "working",
        TaskState::Waiting => "waiting for an answer",
        TaskState::Lined => "waiting in line",
        TaskState::Done => "done, its result waiting",
        TaskState::Finished => "finished",
        TaskState::Cancelled => "cancelled",
    }
}

/// Whether `name` addresses the person (`person` is canonical; `you` and `human` are aliases, `ARCH-19`).
pub fn is_person_target(name: &str) -> bool {
    name.eq_ignore_ascii_case(PERSON) || name.eq_ignore_ascii_case("person") || name.eq_ignore_ascii_case("human")
}

/// The person's Switch of a Chief or Counsel, as it is done: what it runs on next, and what
/// is known of the conversation it leaves.
#[derive(Debug, Clone, Copy)]
pub struct Switching<'a> {
    /// What it runs on next. A Switch to another harness clears the old harness's arguments.
    pub to: Runs<'a>,
    /// What it ran on, and what it runs on next, as the hand-over says them ("Pi · m · low").
    pub from_words: &'a str,
    pub to_words: &'a str,
    /// What the conversation it leaves ran on: the model as its list names it, and the effort.
    pub from_model: Option<&'a str>,
    pub from_effort: Option<&'a str>,
    /// A turn was under way when its terminal was ended: when it began (where known), whether
    /// the host's ending ended it, and the message it had read in it.
    pub cut: bool,
    pub cut_began_ms: Option<u64>,
    pub cut_by: text::CutBy,
    pub read_in_cut_turn: Option<i64>,
    /// No hand-over is written (`cf4 team switch --fresh`): all else is done as for one that
    /// writes it.
    pub skip_history: bool,
    /// Compact active-specs pointer/summary resolved off-turn by the host (`SW-03`), when specs
    /// are enabled and `<specs-folder>/registry.md` exists and is readable.
    pub active_specs: Option<&'a str>,
    /// Whether an outgoing session existed (a live used terminal, cut turn, or named conversation)
    /// so `send_handover` can report when the outgoing harness saved no readable transcript.
    pub had_outgoing_session: bool,
}

/// A thread the person starts beside another ([`Board::project_thread_start`]).
#[derive(Clone, Copy)]
pub struct ThreadStart<'a> {
    pub name: &'a str,
    /// What the person writes of it. The source's own is not copied.
    pub description: Option<&'a str>,
    /// It goes on from what the source knows: its memory, specs and routines are copied, and its Chief
    /// and Counsels are handed over to. Otherwise it begins with the team alone.
    pub fork: bool,
    /// A fresh pass for each member on the source's team, in the team's order.
    pub passes: &'a [String],
    /// The arguments a copy of a member of the source runs with: the member's own without those that
    /// name a conversation, as no two threads share one. Which do is the host's to tell.
    pub args_of: &'a dyn Fn(&Member) -> Vec<String>,
    /// The source's active specs, as [`Switching::active_specs`], for a fork's Chief.
    pub active_specs: Option<&'a str>,
}

/// What a team member runs on: its harness, the model its launch passes, the effort and the
/// model's listed name where they were picked from the harness's list, and the person's own
/// arguments.
#[derive(Debug, Clone, Copy)]
pub struct Runs<'a> {
    pub harness: &'a str,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub model_name: Option<&'a str>,
    pub args: &'a [String],
}

impl<'a> Runs<'a> {
    /// What `member` is to run on, with its model's listed name.
    pub fn of_spec(member: &'a cf_proto::board::MemberSpec, model_name: Option<&'a str>) -> Self {
        Self {
            harness: &member.harness,
            model: member.model.as_deref(),
            effort: member.effort.as_deref(),
            model_name,
            args: &member.args,
        }
    }

    /// As given, with nothing read out of the arguments.
    fn as_given(&self) -> RunsAs {
        RunsAs {
            harness: self.harness.to_owned(),
            model: self.model_name.or(self.model).map(str::to_owned),
            effort: self.effort.map(str::to_owned),
            args: self.args.to_vec(),
        }
    }
}

impl<'a> From<&'a Member> for Runs<'a> {
    fn from(member: &'a Member) -> Self {
        Self {
            harness: &member.harness,
            model: member.model.as_deref(),
            effort: member.effort.as_deref(),
            model_name: member.model_name.as_deref(),
            args: &member.args,
        }
    }
}

impl<'a> From<&'a cf_ledger::DefaultMember> for Runs<'a> {
    fn from(member: &'a cf_ledger::DefaultMember) -> Self {
        Self {
            harness: &member.harness,
            model: member.model.as_deref(),
            effort: member.effort.as_deref(),
            model_name: member.model_name.as_deref(),
            args: &member.args,
        }
    }
}

impl Board {
    pub fn new(ledger: Ledger, clock: Arc<dyn Clock>) -> Self {
        Self {
            ledger,
            clock,
            names_conversation: None,
            reads_runs: None,
            runtime_state: None,
            quota_reserved: None,
            #[cfg(any(test, feature = "fault-inject"))]
            stop: None,
        }
    }

    /// Installs the host's transient member state ([`RuntimeState`]) that [`Board::availability`]
    /// adds to what the store holds.
    #[must_use]
    pub fn with_runtime_state(mut self, state: RuntimeState) -> Self {
        self.runtime_state = Some(state);
        self
    }

    /// Installs the host's reservation check without changing running members' availability.
    #[must_use]
    pub fn with_quota_reserved(mut self, reserved: QuotaReserved) -> Self {
        self.quota_reserved = Some(reserved);
        self
    }

    pub fn is_quota_reserved(&self, member: &Member) -> bool {
        self.quota_reserved.as_ref().is_some_and(|reserved| reserved(member))
    }

    /// Installs the host's harness-level conversation/resume flag predicate so atomic task
    /// creation, assignment, handoff, and deferred slot dispatch refuse or skip any
    /// runner whose own harness arguments name/resume a conversation for a persisted `--blind`
    /// task (`B2` / T-1500).
    #[must_use]
    pub fn with_names_conversation(mut self, check: NamesConversation) -> Self {
        self.names_conversation = Some(check);
        self
    }

    /// Installs the host's reading of what a harness runs on ([`ReadsRuns`]), by which the Default
    /// Team is compared with a project's.
    #[must_use]
    pub fn with_reads_runs(mut self, reads: ReadsRuns) -> Self {
        self.reads_runs = Some(reads);
        self
    }

    /// What two members are told apart by, however each was given it.
    fn runs_as<'a>(&self, runs: impl Into<Runs<'a>>) -> RunsAs {
        let runs = runs.into();
        self.reads_runs.as_ref().map_or_else(|| runs.as_given(), |read| read(runs))
    }

    /// Returns `true` when `member`'s persisted harness arguments explicitly name or resume a
    /// conversation, disqualifying `member` from running a persisted `--blind` task.
    pub fn member_blocks_blind(&self, member: &Member) -> bool {
        self.names_conversation.as_ref().is_some_and(|check| check(&member.harness, &member.args))
    }

    pub(super) fn refuse_blind_resume_runner(&self, label: Option<&str>, member: &Member) -> Result<(), BoardError> {
        if !self.member_blocks_blind(member) {
            return Ok(());
        }
        let what = label.map_or_else(|| "a blind task".to_owned(), |l| format!("blind task {l}"));
        refused(format!(
            "cannot assign {what} to @{}: its harness arguments specify a conversation or resume flag",
            member.name
        ))
    }

    /// A board that does `stop` at each named step of a change: for a test of a crash there.
    #[cfg(any(test, feature = "fault-inject"))]
    #[must_use]
    pub fn stopping_at(mut self, stop: StopAt) -> Self {
        self.stop = Some(stop);
        self
    }

    /// A named step of a change, where a test may stop the process.
    #[inline]
    pub fn step(&self, #[allow(unused_variables)] name: &'static str) {
        #[cfg(any(test, feature = "fault-inject"))]
        if let Some(stop) = &self.stop {
            stop(name);
        }
    }

    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    /// The board's clock: wall-clock milliseconds since the epoch (cooldowns are kept by it).
    pub fn now(&self) -> u64 {
        self.clock.now_ms()
    }

    /// Who a call is from. A pass that no member holds is refused; it is never taken for the
    /// person. A task's terminal is handed its member's pass and the task's number
    /// (`<pass>/<n>`): its calls are that task's ([`Member::scope`]), which must be a task its
    /// member holds open. The Chief's and Counsel's terminal is its own, and no task's.
    pub fn caller(&self, pass: Option<&str>) -> Result<Caller, BoardError> {
        self.caller_with_run_gen(pass).map(|(caller, _)| caller)
    }

    /// Like [`Board::caller`], also returning `Some(grant.run_gen)` when authenticated via a
    /// revocable per-run terminal grant (`ARCH-02`) so off-turn handlers (such as browser calls)
    /// bind strictly to the validated grant's run generation rather than re-sampling a restarted
    /// member's generation (`T-1660` #3).
    pub fn caller_with_run_gen(&self, pass: Option<&str>) -> Result<(Caller, Option<i64>), BoardError> {
        let Some(pass) = pass else {
            return Ok((Caller::Person, None));
        };
        let nobody = || BoardError::NotAllowed("no team member holds this pass".to_owned());
        // First check opaque revocable per-run grants issued for terminal launches (ARCH-02).
        if let Some(grant) = self.ledger.run_grant_lookup(pass)? {
            if grant.revoked_at_ms.is_some() {
                return Err(BoardError::NotAllowed("this terminal's pass was revoked".to_owned()));
            }
            let mut member = self.ledger.member(grant.member_id)?.ok_or_else(nobody)?;
            if let Some(task_id) = grant.task_id {
                let holds = member.role.takes_tasks()
                    && self
                        .ledger
                        .task(task_id)?
                        .is_some_and(|task| task.assignee == Some(member.id) && in_hand(task.state));
                if !holds {
                    return refused(format!(
                        "this terminal's task, {}, is not this team member's open task",
                        task_label(task_id)
                    ));
                }
                member.scope = Some(task_id);
            }
            return Ok((Caller::Member(member), Some(grant.run_gen)));
        }
        let (pass, task) = match pass.rsplit_once('/') {
            Some((pass, task)) => (pass, Some(task.parse::<i64>().map_err(|_| nobody())?)),
            None => (pass, None),
        };
        let mut member = self.ledger.member_by_pass(pass)?.ok_or_else(nobody)?;
        if let Some(task_id) = task {
            let holds = member.role.takes_tasks()
                && self
                    .ledger
                    .task(task_id)?
                    .is_some_and(|task| task.assignee == Some(member.id) && in_hand(task.state));
            if !holds {
                return refused(format!(
                    "this terminal's task, {}, is not this team member's open task",
                    task_label(task_id)
                ));
            }
            member.scope = Some(task_id);
        }
        Ok((Caller::Member(member), None))
    }

    /// Resolves the effective task ID for a member mutation, enforcing strict task-terminal
    /// scoping: a terminal scoped to T-1 cannot act on T-2.
    fn resolve_scoped_task(&self, member: &Member, named_task: Option<i64>) -> Result<Option<i64>, BoardError> {
        match member.scope {
            Some(scoped) => {
                if let Some(named) = named_task {
                    if named != scoped {
                        return refused(format!(
                            "this terminal is scoped to {} and cannot act on {}",
                            task_label(scoped),
                            task_label(named)
                        ));
                    }
                }
                Ok(Some(scoped))
            }
            None => Ok(named_task),
        }
    }

    /// The task the calling member holds: the task of the terminal its call came from
    /// or the oldest open task for an unscoped member.
    pub fn held_task(&self, member: &Member) -> Result<Option<Task>, BoardError> {
        match member.scope {
            Some(id) => {
                Ok(self.ledger.task(id)?.filter(|task| task.assignee == Some(member.id) && in_hand(task.state)))
            }
            None => Ok(self.ledger.open_task_of(member.id)?),
        }
    }

    /// A member as one of its terminals is: `task`'s, for a member that takes tasks (none: its
    /// oldest open task's); the Chief's or Counsel's one terminal, whatever `task` says.
    fn in_terminal(&self, member_id: i64, task: Option<i64>) -> Result<Option<Member>, BoardError> {
        Ok(self.ledger.member(member_id)?.map(|mut member| {
            member.scope = task.filter(|_| member.role.takes_tasks());
            member
        }))
    }

    fn is_cancel_note(msg: &Message) -> bool {
        msg.from == Party::Board && msg.kind == MessageKind::Note && text::is_cancelled_still_needed_body(&msg.body)
    }

    fn is_outcome_note(msg: &Message) -> bool {
        msg.from == Party::Board && msg.kind == MessageKind::Note && text::is_outcome_still_needed_body(&msg.body)
    }

    /// Older boards may have left a warning unread after the last dependent was cancelled or a
    /// prerequisite's non-success outcome was resolved. What the board wrote of a consensus round
    /// waits only as long as the round does.
    fn board_note_waits(&self, msg: &Message) -> Result<bool, BoardError> {
        if let Some(head) = text::ConsensusHead::of(&msg.body).filter(|_| msg.from == Party::Board) {
            return self.consensus_note_waits(msg, head);
        }
        if Self::is_cancel_note(msg) {
            return match msg.task_id {
                Some(id) => Ok(!self.waiting_dependents(id)?.is_empty()),
                None => Ok(false),
            };
        }
        if Self::is_outcome_note(msg) {
            let Some(id) = msg.task_id else {
                return Ok(false);
            };
            let Some(prereq) = self.ledger.task(id)? else {
                return Ok(false);
            };
            if !matches!(prereq.state, TaskState::Finished) || prereq.effective_outcome() == TaskOutcome::Success {
                return Ok(false);
            }
            return Ok(msg.to == self.owner_of(&prereq)? && !self.pending_dependents(id)?.is_empty());
        }
        Ok(true)
    }

    /// What waits for a member in one terminal of its, as it came: everything, for the Chief
    /// and Counsel, which have one terminal. For a member that takes tasks, what is about the
    /// task of that terminal ([`Member::scope`], else its oldest open task); and in its oldest
    /// task's terminal, what is about no task it holds (the person's line, one about a task
    /// accepted since). A member that holds no task has no terminal: all of it waits there.
    /// Never a question that waits for no answer ([`Board::question_waits`]).
    fn unread_in(&self, member: &Member) -> Result<Vec<Message>, BoardError> {
        let all = self.ledger.unread_for_member(member.id)?;
        if !member.role.takes_tasks() {
            // Not a question that waits for no answer any more: about a task over or deleted,
            // left unread by a store written before such a question was read as its task ended
            // (`T-378`).
            let mut waiting = Vec::with_capacity(all.len());
            for message in all {
                if self.board_note_waits(&message)?
                    && (message.kind != MessageKind::Question || self.question_waits(&message)?)
                {
                    waiting.push(message);
                }
            }
            return Ok(waiting);
        }
        let open = self.ledger.open_task_ids_of(member.id)?;
        let Some(&oldest) = open.first() else {
            // Exclude stale messages tied to already finished/cancelled tasks (`A1`).
            let mut active = Vec::with_capacity(all.len());
            for message in all {
                let closed = match message.task_id {
                    Some(tid) => self
                        .ledger
                        .task(tid)?
                        .is_some_and(|t| matches!(t.state, TaskState::Finished | TaskState::Cancelled)),
                    None => false,
                };
                if !closed && self.board_note_waits(&message)? {
                    active.push(message);
                }
            }
            return Ok(active);
        };
        let terminal = member.scope.unwrap_or(oldest);
        if !open.contains(&terminal) {
            return Ok(Vec::new());
        }
        let mut waiting = Vec::new();
        for message in all {
            // Never leak a closed or other task's message into this task's terminal (`A1`).
            if message.task_id.unwrap_or(oldest) == terminal && self.board_note_waits(&message)? {
                waiting.push(message);
            }
        }
        Ok(waiting)
    }

    fn require_coordinator(&self, caller: &Caller, project: &Project, doing: &str) -> Result<(), BoardError> {
        match caller {
            Caller::Person => Ok(()),
            Caller::Member(member) if member.role == MemberRole::Chief && member.project_id == project.id => Ok(()),
            Caller::Member(_) => Err(BoardError::NotAllowed(format!("only the Chief or the person may {doing}"))),
        }
    }

    fn person_only(caller: &Caller, doing: &str) -> Result<(), BoardError> {
        match caller {
            Caller::Person => Ok(()),
            Caller::Member(_) => Err(BoardError::NotAllowed(format!("only the person may {doing}"))),
        }
    }

    fn task_in(&self, project: &Project, task_id: i64) -> Result<Task, BoardError> {
        self.ledger
            .task(task_id)?
            .filter(|task| task.project_id == project.id)
            .ok_or_else(|| BoardError::NotFound(format!("{} is not on this board", task_label(task_id))))
    }

    /// Writes a message.
    fn send(&self, new: &NewMessage<'_>, now_ms: u64) -> Result<Message, BoardError> {
        if let (Party::Person, Party::Member(to)) = (new.from, new.to) {
            self.consensus_person_wrote(to)?;
        }
        Ok(self.ledger.message_add(new, now_ms)?)
    }

    fn reread(&self, task_id: i64) -> Result<Task, BoardError> {
        self.ledger
            .task(task_id)?
            .ok_or_else(|| BoardError::NotFound(format!("{} is not on this board", task_label(task_id))))
    }
}
