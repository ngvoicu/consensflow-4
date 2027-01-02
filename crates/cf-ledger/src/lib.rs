//! The board's durable store: one SQLite file holding projects, their team members, tasks,
//! messages, conversations and what a terminal was seen to run. It keeps what is so; the rules
//! about what may happen are `cf-engine`'s.
//!
//! Organized into domain submodules (`schema`, `migrate`, `projects`, `members`, `consensus`,
//! `default_team`, `default_counsel`, `rule_sets`, `blocks`, `tasks`, `stops`, `messages`, `reminders`, `routines`, `said`, `processes`, `receipts`) with
//! `prepare_cached()` on hot queries (`ARCH-25`).

use std::cell::Cell;

use cf_proto::{MemberRole, MessageKind, TaskOutcome, TaskState, Tier, Withheld};
use parking_lot::{ReentrantMutex, ReentrantMutexGuard};
use rusqlite::{Connection, OptionalExtension, Row};
use thiserror::Error;

mod blocks;
mod capabilities;
mod consensus;
mod default_counsel;
mod default_team;
mod external_sessions;
mod members;
mod memory;
mod messages;
mod migrate;
mod processes;
mod projects;
mod receipts;
mod reminders;
mod routines;
mod rule_sets;
mod said;
mod schema;
mod specs;
mod stops;
mod tasks;
#[cfg(test)]
mod tests;

pub use blocks::{
    BlockEvidence, BlockedTask, MemberBlock, RefusalKind, RefusalProvenance, Resolution, RetryAttempt, RetryKey,
    RetrySchedule, RetrySource, RetryTrigger, RetryWhen,
};
pub use consensus::{
    ConsensusEntry, ConsensusOrigin, ConsensusParticipant, ConsensusReader, ConsensusRound, NewConsensusRound,
};
pub use default_team::{DefaultMember, DefaultTeam};
pub use external_sessions::ExternalSession;
pub use memory::{MemoryRecord, NewMemoryRecord};
pub use migrate::{inspect_readonly, LedgerHealth};
pub use projects::GlobalRulesState;
pub use receipts::{project_incarnation_receipt_scope, Reservation};
pub use reminders::{Reminder, ReminderSet};
pub use routines::{NewRoutineRun, Routine, RoutineRun, RoutineSettings};
pub use rule_sets::RuleSet;
pub use schema::SCHEMA_VERSION;
pub use specs::{
    decode_spec_milestones, encode_spec_milestones, NeutralCriterion, NeutralSpec, NewProjectSpec, ProjectSpec,
    SpecCriterion, SpecCriterionInputRow, SpecMemoryEntry, UpdateProjectSpec,
};
pub use stops::{StopProtection, StopRun};
pub use tasks::{HandoffOutcome, HandoffRequest, HandoffRun};

use schema::Raw;

/// One process of a member's terminal, as it was seen: see `member_processes` in the layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenProcess {
    /// The run of the machine it was seen in.
    pub boot: String,
    pub pid: u32,
    /// The system's unique id for it, never reused in that run.
    pub unique: u64,
    /// Its version then: with the number, one process at one moment.
    pub version: u32,
    /// Whether a host has dealt with what it names: see [`Closed`].
    pub closed: Closed,
    /// The terminal it was written down for, by the unique id of the terminal's own
    /// program; 0 where that was not written.
    pub terminal: u64,
    /// The task that terminal was of, where known. It outlives the task: the number may be one
    /// of a task deleted since.
    pub task_id: Option<i64>,
    /// Whether the member's line said already that it was left alone
    /// ([`Ledger::member_processes_set_left_alone_said`]).
    pub left_alone_said: bool,
}

/// What a host has done about a process that was written down for a member's terminal. What
/// is marked is said at the member's next start and left alone; what is not is ended there
/// where the host ends what was left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    /// Nothing: no host ended its terminal (the host was killed, or the terminal ended by
    /// itself).
    No,
    /// A host itself ended its terminal while that terminal lived (a stop, an accept, a
    /// close, the host's own orderly end), and ended then what it ends of what the
    /// terminal had started. What still runs was left on purpose or was out of its reach.
    ByAHost,
}

impl Closed {
    pub(crate) fn stored(self) -> i64 {
        match self {
            Self::No => 0,
            Self::ByAHost => 1,
        }
    }

    pub(crate) fn read(stored: i64) -> Self {
        match stored {
            0 => Self::No,
            _ => Self::ByAHost,
        }
    }
}

#[derive(Debug, Error)]
pub enum LedgerError {
    #[error("another team member already holds this session")]
    SessionClaimed,
    #[error("the handoff or its protected run is no longer current")]
    StaleHandoff,
    #[error("the original terminal stop is unconfirmed")]
    StopUnconfirmed,
    #[error("the member's block, its retry or its work is no longer as it was read")]
    StaleBlock,
    #[error("its provider stated no reset: choose a time for the retry")]
    ResetUnknown,
    #[error("the member holds no work to try again on")]
    NoRetryTarget,
    #[error("this operation id belongs to a different request")]
    ReceiptMismatch,
    #[error("this operation is already reserved or final")]
    ReceiptExists,
    #[error("{0}")]
    RulesRepairRequired(String),
    #[error(
        "your rule sets on this host cannot be read ({0}): they are left as they are, not overwritten; repair \
         app_settings.rule_sets first"
    )]
    RuleSetsUnreadable(String),
    #[error("memory {0} does not belong to this project")]
    MemoryCrossProject(&'static str),
    #[error("this memory record has already been superseded")]
    MemoryAlreadySuperseded,
    #[error("this memory record has already been withdrawn")]
    MemoryAlreadyWithdrawn,
    #[error("check target does not belong to this project")]
    TaskCheckCrossProject,
    #[error("a task cannot check itself")]
    TaskCheckSelfReference,
    #[error("a spec with this slug already exists in this project")]
    SpecSlugExists,
    #[error("spec {0} does not belong to this project")]
    SpecCrossProject(&'static str),
    #[error("{0}")]
    ConsensusMember(&'static str),
    #[error("this project already has an active consensus round")]
    ConsensusRoundActive,
    #[error("the board's store failed: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("the board's store file operation failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("the board's store holds a value this ConsensFlow does not know: {0}")]
    Unknown(String),
    #[error("the board's store was written by a newer ConsensFlow (layout {found}; this one reads {known})")]
    Newer { found: i64, known: i64 },
    #[error("Incompatible older alpha database (schema {found}, expected {known}). Move board.sqlite3 and any matching -wal and -shm files to a backup folder to start fresh.")]
    Older { found: i64, known: i64 },
}

/// One thread of a workspace: a board of its own. A workspace, the project the person sees it under, is
/// only an id and a name, and most have one thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub id: i64,
    pub workspace_id: i64,
    pub workspace_name: String,
    /// What it shares its memory and specs by: threads of one store read and write the same.
    pub store_id: i64,
    /// The short name of the thread it was forked from; none where it was not, or where that one was
    /// removed since.
    pub forked_from: Option<String>,
    /// The short name it was added under. It names the project to `cf4`, and its copies'
    /// and launches' folders: it never changes.
    pub slug: String,
    /// The name it is shown by, which the person may change.
    pub name: String,
    pub dir: String,
    /// What the person wrote of it, for themselves. No member is told it.
    pub description: Option<String>,
    /// The project's own specs setting, as an earlier build saved it; none where it has the host's
    /// ([`Ledger::effective_specs`]).
    pub specs_on: Option<bool>,
    pub specs_folder: Option<String>,
    /// Whether new quota incidents can schedule one recovery at a reported reset.
    pub auto_quota_recovery: bool,
    /// Archived by the person: kept whole and out of the way, and never started, until restored.
    pub archived: bool,
    /// When the person closed it; none while it is open, and none where only the host was started
    /// again since.
    pub closed_at_ms: Option<u64>,
    /// Wall-clock creation timestamp of this project row (binds incarnation-scoped receipts).
    pub created_at_ms: u64,
}

impl Project {
    /// The name to tell it by where it stands alone: "Workspace / Thread", or its name where that is its
    /// workspace's too.
    pub fn said(&self) -> String {
        if self.name == self.workspace_name {
            self.name.clone()
        } else {
            format!("{} / {}", self.workspace_name, self.name)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub id: i64,
    pub project_id: i64,
    pub name: String,
    pub role: MemberRole,
    pub harness: String,
    pub model: Option<String>,
    pub args: Vec<String>,
    /// What this member's pane is handed at launch, and shows to make a call as this member.
    pub pass: String,
    /// The person stopped it: its terminal is not started until they start it again.
    pub stopped: bool,
    /// The work tier of a member that takes tasks; none for a Chief or Counsel.
    pub tier: Option<Tier>,
    /// The effort it runs at, picked from its model's list; the harness's own when none.
    pub effort: Option<String>,
    /// Its model as its harness's list names it, where that is not what its launch passes
    /// (Devin's, whose launch id holds the effort).
    pub model_name: Option<String>,
    /// The task whose terminal a call comes from, for a member that takes tasks: each of its
    /// open tasks has a terminal of its own. Never stored: the board sets it from the pass the
    /// call came with.
    pub scope: Option<i64>,
    /// Every role it holds, its first `role`. A member that takes tasks holds each at its one
    /// tier.
    pub roles: Vec<MemberRole>,
    /// The person removed it from the team. Its row stays, for what it did on the board.
    pub left: bool,
    /// The project's Consensus Coordinator: a Counsel beside its Counsels, at most one on a team.
    pub is_consensus_coordinator: bool,
    /// A Counsel the Coordinator's questions go to ([`Ledger::member_set_consensus`]).
    pub in_consensus: bool,
}

impl Member {
    /// Whether it is a standing seat: a Chief or Counsel.
    pub fn standing(&self) -> bool {
        self.role.outlives_tasks()
    }

    /// The slot it holds: its effective `role` (projecting legacy `Advisor` onto `Architect`) at
    /// its `tier` (`None` for tier-less roles). A member that left holds none.
    pub fn slots(&self) -> Vec<(MemberRole, Option<Tier>)> {
        if self.left {
            return Vec::new();
        }
        let role = self.role.effective();
        vec![(role, role.takes_tasks().then(|| self.tier.unwrap_or_default()))]
    }

    /// Whether it holds the slot of `role` at `tier` (for tier-less roles, any `tier`), pooling
    /// legacy `Advisor` and `Architect` into one effective pool.
    pub fn holds(&self, role: MemberRole, tier: Option<Tier>) -> bool {
        if self.left {
            return false;
        }
        let role = role.effective();
        self.role.effective() == role
            && (!role.takes_tasks() || self.tier.unwrap_or_default() == tier.unwrap_or_default())
    }
}

/// A member as it is first written down.
#[derive(Debug, Clone)]
pub struct NewMember<'a> {
    pub project_id: i64,
    pub name: &'a str,
    pub role: MemberRole,
    pub harness: &'a str,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub model_name: Option<&'a str>,
    pub args: &'a [String],
    pub pass: &'a str,
    pub tier: Option<Tier>,
    /// Every role it holds, its first `role`; none named: `role` alone.
    pub roles: &'a [MemberRole],
}

impl NewMember<'_> {
    /// The roles it is written down with: those named, or its role.
    pub(crate) fn roles_held(&self) -> Vec<MemberRole> {
        if self.roles.is_empty() {
            vec![self.role]
        } else {
            self.roles.to_vec()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub id: i64,
    pub project_id: i64,
    pub title: String,
    pub brief: String,
    pub state: TaskState,
    pub assignee: Option<i64>,
    pub result: Option<String>,
    /// Whether its member was already told that a turn ended without the task being finished.
    pub nudged: bool,
    /// Whether whoever decides on it was told, in this round, that its worker is not
    /// getting on: silent after its reminder, not reached by what was written to it, or
    /// its terminal ended.
    pub told: bool,
    /// What its worker said as its turn ended with nothing reported, where its harness
    /// hands that over; none once the worker has reported, asked, or been written to.
    pub said: Option<String>,
    /// The member that gave the task (a coordinator); `None` when the person did.
    pub given_by: Option<i64>,
    /// When its state, its worker or its result last changed: for a finished task, when it
    /// was accepted.
    pub changed_at_ms: u64,
    /// The member it was first given to, whoever has it now.
    pub first_given_to: Option<i64>,
    /// The role and tier it was given by, when the board picked its member.
    pub route: Option<Route>,
    /// Global FIFO position assigned when this task entered `Lined`.
    pub lined_seq: Option<i64>,
    /// Earlier task whose archived worker conversation this task continues (`--after`, `A2-04`).
    pub continue_from_task_id: Option<i64>,
    /// The reported outcome, if any. See [`Task::effective_outcome`].
    pub outcome: Option<TaskOutcome>,
    /// Blind review flag. Unclassified tasks (`None`) cannot read project memory.
    pub blind: Option<bool>,
}

impl Task {
    /// How its work came out: a success unless it was said otherwise.
    pub fn effective_outcome(&self) -> TaskOutcome {
        self.outcome.unwrap_or_default()
    }

    /// Whether a task that needs this one may start: this one is finished and came
    /// out a success. [`Ledger::task_dependencies_unfinished`] is the same rule in the store.
    pub fn satisfies_need(&self) -> bool {
        self.state == TaskState::Finished && self.effective_outcome() == TaskOutcome::Success
    }
}

/// An opaque, revocable board pass issued for one terminal launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunGrant {
    pub token: String,
    pub member_id: i64,
    pub task_id: Option<i64>,
    pub run_gen: i64,
    pub created_at_ms: u64,
    pub revoked_at_ms: Option<u64>,
}

/// A caller-scoped idempotency record for durable board mutations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationReceipt {
    pub caller_scope: String,
    pub op_id: String,
    pub request_digest: String,
    /// Empty only as a compatibility projection of a pending SQL NULL. Check pending_stage
    /// before decoding any reply. Existing readers of final replies keep the same API.
    pub reply_json: String,
    pub pending_stage: Option<i64>,
    pub created_at_ms: u64,
}

/// A move the person requested, staged before the outgoing terminal is ended and made only on that
/// stop's proof.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingHandoff {
    pub stage_id: i64,
    pub after_turn: bool,
    pub asked_by: Party,
    pub blocked: bool,
    pub protection_id: Option<i64>,
    pub task_id: i64,
    pub from_member: i64,
    pub to_member: i64,
    pub why: String,
    pub created_at_ms: u64,
}

/// A timed rest holding a member out of new work until `until_ms`: for a model that is
/// unavailable, or its harness's errors in a row. Never a usage or credit refusal: that is a
/// [`MemberBlock`], which no time ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberCooldown {
    pub member_id: i64,
    pub until_ms: u64,
    pub reason: String,
}

/// The role and tier the board selected. `asked` records the original tier on fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Route {
    pub role: MemberRole,
    pub tier: Tier,
    pub asked: Option<Tier>,
}

/// Who a message is from or for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Party {
    Person,
    Board,
    Member(i64),
}

impl Party {
    pub(crate) fn stored(self) -> Option<i64> {
        match self {
            Self::Person => Some(schema::THE_PERSON),
            Self::Member(id) => Some(id),
            Self::Board => None,
        }
    }

    pub(crate) fn from_stored(id: Option<i64>) -> Self {
        match id {
            None => Self::Board,
            Some(schema::THE_PERSON) => Self::Person,
            Some(id) => Self::Member(id),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: i64,
    pub project_id: i64,
    pub to: Party,
    pub from: Party,
    pub task_id: Option<i64>,
    pub kind: MessageKind,
    pub body: String,
    pub reply_to: Option<i64>,
    pub created_at_ms: u64,
    /// When its member read it: the receipt.
    pub read_at_ms: Option<u64>,
    /// Whether somebody was told that it did not get to its member.
    pub said_unreached: bool,
    /// Kept, and never brought to its member, and why; `None` for every other message.
    pub withheld: Option<Withheld>,
    /// How many times its Counsel wrote this draft again while it waited for the person's
    /// approval (`T-606`); 0 as first written, and for every other message.
    pub revision: u32,
    /// The member a board diagnostic/alert message is about (`None` for regular person/member
    /// messages and pre-layout-45 rows).
    pub subject_member_id: Option<i64>,
}

/// A Chief's conversation that a Switch ended (or a worker's archived task
/// conversation): kept for its history and `--after` reuse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EarlierConversation {
    pub harness: String,
    /// The harness's own name for it; none where the harness had not named it.
    pub name: Option<String>,
    /// What it ran on: the model as its list names it, and the effort.
    pub model: Option<String>,
    pub effort: Option<String>,
    pub began_at_ms: Option<u64>,
    pub ended_at_ms: u64,
    /// A turn of it was under way when it was ended.
    pub cut: bool,
    /// Task id for an archived worker task conversation (`None` for coordinator conversations, `A2-04`).
    pub task_id: Option<i64>,
    /// The thread it was held in, for a conversation a fork keeps of its source's: whole as it is, under a name
    /// no harness knows. None for the member's own.
    pub origin_thread: Option<String>,
}

/// An active conversation row held by a member (`task_id = None` for coordinators, `Some(id)` for
/// task-taking workers, `A2-16`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveConversation {
    pub task_id: Option<i64>,
    pub harness: String,
    pub name: String,
    pub began_at_ms: Option<u64>,
    /// What its last terminal was started on, where that was written down.
    pub launched: Option<Launched>,
}

/// The revisions of the role brief and of the rules a conversation is known to have been given, each
/// none where that is not known.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AckedRevisions {
    pub role: Option<u64>,
    pub rules: Option<u64>,
}

/// Who said a line of a conversation, as its harness's record has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sayer {
    /// The person, typing into the coordinator's terminal.
    Person,
    /// The coordinator.
    Agent,
    /// A summary its harness wrote when it compacted the conversation.
    Summary,
    /// A tool call of the coordinator's: its name and what was asked of it, on one line.
    Tool,
    /// The coordinator's reasoning, in the words its harness wrote of it; none where its
    /// harness kept it unreadable.
    Reasoning,
    /// The Chief, writing to the Consensus Coordinator on the board of the thread a fork was made from. Found in
    /// the conversations a fork keeps alone: no harness's record has it.
    Chief,
}

impl Sayer {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Agent => "agent",
            Self::Summary => "summary",
            Self::Tool => "tool",
            Self::Reasoning => "reasoning",
            Self::Chief => "chief",
        }
    }

    /// A kind a later build added is none here: its lines are read past.
    pub(crate) fn of_code(code: &str) -> Option<Self> {
        match code {
            "person" => Some(Self::Person),
            "agent" => Some(Self::Agent),
            "summary" => Some(Self::Summary),
            "tool" => Some(Self::Tool),
            "reasoning" => Some(Self::Reasoning),
            "chief" => Some(Self::Chief),
            _ => None,
        }
    }
}

/// A line of a conversation, as it is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaidLine {
    /// Durable SQLite row id (`0` before persistence).
    pub id: i64,
    pub who: Sayer,
    pub text: String,
    pub at_ms: Option<u64>,
}

/// One copy of a conversation's record into the store.
#[derive(Debug, Clone, Copy)]
pub struct SaidCopy<'a> {
    pub member_id: i64,
    pub harness: &'a str,
    /// The harness's own name for the conversation.
    pub conversation: &'a str,
    /// What its record says, in order; none where nothing of it could be read.
    pub lines: Option<&'a [SaidLine]>,
    /// The lines are the whole record's, from its start: each is matched with what was copied
    /// at its place. Where only the record's end was read, a line is kept unless the same one
    /// is (by who, time and words).
    pub from_start: bool,
    /// What of it could not be copied, and why; none when all of it was.
    pub missing: Option<&'a str>,
}

/// A conversation as the store keeps what was said in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaidConversation {
    pub harness: String,
    pub conversation: String,
    pub lines: Vec<SaidLine>,
    pub copied_at_ms: Option<u64>,
    pub missing: Option<String>,
    /// Kept by a fork of its source's conversation ([`EarlierConversation::origin_thread`]).
    pub frozen: bool,
}

/// What a conversation's last terminal was started on, and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launched {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub at_ms: u64,
}

/// A Switch asked for after the coordinator's turn, not yet done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switch {
    pub harness: String,
    /// What its launch passes, and the model as its harness's list names it.
    pub model: Option<String>,
    pub effort: Option<String>,
    pub model_name: Option<String>,
    pub asked_at_ms: u64,
    /// When `true`, no hand-over is written to the new conversation (`cf4 team switch --fresh`):
    /// the one it leaves is still kept for its history.
    pub skip_history: bool,
}

#[derive(Debug, Clone)]
pub struct NewMessage<'a> {
    pub project_id: i64,
    pub to: Party,
    pub from: Party,
    pub task_id: Option<i64>,
    pub kind: MessageKind,
    pub body: &'a str,
    pub reply_to: Option<i64>,
    pub subject_member_id: Option<i64>,
}

pub struct Ledger {
    host_open: i64,
    /// One connection, held by one thread at a time. The thread that holds it may take it
    /// again: a change made of several writes holds it from its first write to its last, and
    /// everyone else, readers too, waits and then sees all of the change or none of it.
    pub(crate) held: ReentrantMutex<Held>,
}

pub(crate) struct Held {
    pub(crate) conn: Connection,
    /// Nesting depth of [`Ledger::atomic`]: 0 = outside transaction, 1 = root transaction,
    /// >=2 = SQLite SAVEPOINT.
    pub(crate) tx_depth: Cell<u32>,
}

/// The connection, for as long as this is kept.
pub(crate) struct Conn<'a>(ReentrantMutexGuard<'a, Held>);

impl std::ops::Deref for Conn<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.0.conn
    }
}

/// A change that has begun (root transaction at depth 0, or `SAVEPOINT` at depth >= 1).
/// Undone when dropped without having been committed/released.
struct Begun<'a> {
    held: &'a Held,
    depth: u32,
    kept: bool,
}

impl Drop for Begun<'_> {
    fn drop(&mut self) {
        self.held.tx_depth.set(self.depth);
        if !self.kept {
            if self.depth == 0 {
                let _ = self.held.conn.execute_batch("ROLLBACK");
            } else {
                let sp = format!("cf_sp_{}", self.depth);
                let _ = self.held.conn.execute_batch(&format!("ROLLBACK TO SAVEPOINT {sp}; RELEASE SAVEPOINT {sp}"));
            }
        }
    }
}

/// A read-only snapshot transaction begun by [`Ledger::read_snapshot`] (`BEGIN DEFERRED` at depth
/// 0). Always rolls back on drop so it never commits writes or acquires a write lock.
struct ReadSnapshot<'a> {
    held: &'a Held,
    depth: u32,
}

impl Drop for ReadSnapshot<'_> {
    fn drop(&mut self) {
        self.held.tx_depth.set(self.depth);
        if self.depth == 0 {
            let _ = self.held.conn.execute_batch("ROLLBACK");
        }
    }
}

impl Ledger {
    pub(crate) fn conn(&self) -> Conn<'_> {
        Conn(self.held.lock())
    }

    /// Runs `read` inside one consistent read-only SQLite snapshot (`BEGIN DEFERRED` / `ROLLBACK`
    /// on exit, never taking a write lock). When already nested inside an open transaction or
    /// snapshot (`tx_depth > 0`), reuses the surrounding consistent snapshot without touching its
    /// transaction boundary.
    pub fn read_snapshot<T, E: From<LedgerError>>(&self, read: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
        let held = self.held.lock();
        let depth = held.tx_depth.get();
        if depth == 0 {
            held.conn.execute_batch("BEGIN DEFERRED").map_err(LedgerError::from)?;
        }
        held.tx_depth.set(depth + 1);
        let _guard = ReadSnapshot { held: &held, depth };
        read()
    }

    /// Makes one change of several writes: all of what `change` writes is kept, or, when it
    /// ends in an error, none of it. Nobody else reads or writes the store until it is over.
    /// Nested calls use SQLite `SAVEPOINT`s so an inner error rolls back its own partial writes
    /// cleanly even if the outer caller handles the error and commits.
    pub fn atomic<T, E: From<LedgerError>>(&self, change: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
        let held = self.held.lock();
        let depth = held.tx_depth.get();
        if depth == 0 {
            held.conn.execute_batch("BEGIN IMMEDIATE").map_err(LedgerError::from)?;
        } else {
            let sp = format!("cf_sp_{depth}");
            held.conn.execute_batch(&format!("SAVEPOINT {sp}")).map_err(LedgerError::from)?;
        }
        held.tx_depth.set(depth + 1);
        let mut begun = Begun { held: &held, depth, kept: false };
        let done = change();
        if done.is_ok() {
            if depth == 0 {
                held.conn.execute_batch("COMMIT").map_err(LedgerError::from)?;
            } else {
                let sp = format!("cf_sp_{depth}");
                held.conn.execute_batch(&format!("RELEASE SAVEPOINT {sp}")).map_err(LedgerError::from)?;
            }
            begun.kept = true;
        }
        done
    }

    pub(crate) fn exec(&self, sql: &str, args: impl rusqlite::Params) -> Result<(), LedgerError> {
        self.conn().prepare_cached(sql)?.execute(args)?;
        Ok(())
    }

    pub(crate) fn one<T>(
        &self,
        sql: &str,
        args: impl rusqlite::Params,
        read: impl FnOnce(&Row<'_>) -> Raw<T>,
    ) -> Result<Option<T>, LedgerError> {
        self.conn().prepare_cached(sql)?.query_row(args, read).optional()?.transpose()
    }

    pub(crate) fn many<T>(
        &self,
        sql: &str,
        args: impl rusqlite::Params,
        read: impl Fn(&Row<'_>) -> Raw<T>,
    ) -> Result<Vec<T>, LedgerError> {
        let conn = self.conn();
        let mut statement = conn.prepare_cached(sql)?;
        let rows = statement.query_map(args, read)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }
}
