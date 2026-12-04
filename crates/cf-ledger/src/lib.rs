//! The board's durable store: one SQLite file holding projects, their team members, tasks,
//! messages, conversations and what a terminal was seen to run. It keeps what is so; the rules
//! about what may happen are `cf-engine`'s.

use std::cell::Cell;
use std::path::Path;

use cf_proto::{MemberRole, MessageKind, TaskState, Tier, Withheld};
use parking_lot::{ReentrantMutex, ReentrantMutexGuard};
use rusqlite::{params, Connection, OptionalExtension, Row};
use thiserror::Error;

/// The store's layout as this code reads and writes it, made whole when the store is new.
pub const SCHEMA_VERSION: i64 = 31;

/// The first layout a store is brought up from (the owner, 2026-12-01: "preserve the previous
/// board layout before asking me to put a real project on it"). A store of it or of a later
/// one is copied aside and brought up to [`SCHEMA_VERSION`] by [`UPGRADES`], in one change; one
/// of an earlier layout of this alpha is refused. Each kept layout is in `layouts/`, as it
/// was made new, never changed: a test brings each up and compares it with a new store.
const KEPT_FROM: i64 = 21;

/// What brings a store from one layout to the next: the first from [`KEPT_FROM`].
const UPGRADES: &[&str] = &[
    include_str!("../upgrades/22.sql"),
    include_str!("../upgrades/23.sql"),
    include_str!("../upgrades/24.sql"),
    include_str!("../upgrades/25.sql"),
    include_str!("../upgrades/26.sql"),
    include_str!("../upgrades/27.sql"),
    include_str!("../upgrades/28.sql"),
    include_str!("../upgrades/29.sql"),
    include_str!("../upgrades/30.sql"),
    include_str!("../upgrades/31.sql"),
];

const SCHEMA: &str = "
-- A project: a folder the person added. Its short name names it to cf4 and never changes;
-- its name and description are the person's own, to show it by.
CREATE TABLE projects (
    id            INTEGER PRIMARY KEY,
    slug          TEXT NOT NULL UNIQUE,
    name          TEXT NOT NULL,
    dir           TEXT NOT NULL UNIQUE,
    created_at_ms INTEGER NOT NULL,
    description   TEXT
);
-- A team member: its role, the harness it runs on, and the pass its terminal is handed.
-- One the person stopped stays stopped when the host is started again. own_hands: a Chief's
-- or a lead's 'do with your own hands', set by the person. tier: the work tier of a member that
-- takes tasks (critical, complex, standard, light); none for a Chief or a lead. model: what its
-- launch passes (Devin's id with the effort in it, Pi's provider/id); effort: the effort picked
-- from the model's list; model_name: the model as its harness's list names it. None of the
-- three: the harness's own. roles: every role it holds, a JSON list, its first its role; a member
-- that takes tasks holds each at its one tier, a slot each (a role and tier holds one member).
-- backup_of: the member it is the backup of; a backup holds no slot (roles empty), and its role
-- and tier are its member's. left_at_ms: when the person removed it from the team; its row stays
-- for what it did on the board, and the same name added again brings it back.
CREATE TABLE members (
    id            INTEGER PRIMARY KEY,
    project_id    INTEGER NOT NULL REFERENCES projects(id),
    name          TEXT NOT NULL,
    role          TEXT NOT NULL,
    harness       TEXT NOT NULL,
    model         TEXT,
    args          TEXT NOT NULL,
    pass          TEXT NOT NULL UNIQUE,
    created_at_ms INTEGER NOT NULL,
    stopped       INTEGER NOT NULL DEFAULT 0,
    own_hands     INTEGER NOT NULL DEFAULT 0,
    tier          TEXT,
    effort        TEXT,
    model_name    TEXT,
    roles         TEXT NOT NULL DEFAULT '[]',
    backup_of     INTEGER REFERENCES members(id),
    left_at_ms    INTEGER,
    UNIQUE (project_id, name)
);
-- A task. told: whoever decides on it was told, in this round, that its worker is not
-- getting on (once for each such time). said: what its worker said as a turn ended with
-- nothing reported, kept until they are told, in the worker's own words. given_by: the
-- member that gave it (a coordinator), or 0 for the person: whoever gave it hears what
-- comes of it and decides on it. checked: what the Chief (or the person) recorded it
-- verified itself of a lead's finished feature; checked_by: who, 0 for the person.
-- lined_seq: when it went into its worker's line, as a count over the store: the order of the
-- line. first_given_to: the member it was first given to (0 for none), whoever has it now.
-- route_role, route_tier: the role and tier it was given by, when the board picked its member;
-- with no member yet it waits in that tier's line. route_asked: the tier asked, when it went to
-- the nearest one held.
CREATE TABLE tasks (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id    INTEGER NOT NULL REFERENCES projects(id),
    title         TEXT NOT NULL,
    brief         TEXT NOT NULL,
    state         TEXT NOT NULL,
    assignee      INTEGER REFERENCES members(id),
    result        TEXT,
    nudged        INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    told          INTEGER NOT NULL DEFAULT 0,
    said          TEXT,
    given_by      INTEGER NOT NULL DEFAULT 0,
    checked       TEXT,
    checked_by    INTEGER NOT NULL DEFAULT 0,
    lined_seq     INTEGER NOT NULL DEFAULT 0,
    first_given_to INTEGER NOT NULL DEFAULT 0,
    route_role    TEXT,
    route_tier    TEXT,
    route_asked   TEXT,
    parent_feature_id INTEGER REFERENCES tasks(id)
);
-- A message. To and from a member, or the person where none is named; from the board where
-- from_board is set. read_at_ms is the receipt: the member's own read. said_unreached:
-- somebody was told it did not get to its member, and is told when it is read after all.
-- withheld: kept, and never brought: 1 a Switch's hand-over that a later Switch replaced before
-- it was read; 2 declined by the person, when the board still had human approval (layout 26 and
-- before).
CREATE TABLE messages (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id     INTEGER NOT NULL REFERENCES projects(id),
    to_member      INTEGER REFERENCES members(id),
    from_member    INTEGER REFERENCES members(id),
    from_board     INTEGER NOT NULL DEFAULT 0,
    task_id        INTEGER REFERENCES tasks(id),
    kind           TEXT NOT NULL,
    body           TEXT NOT NULL,
    reply_to       INTEGER REFERENCES messages(id),
    created_at_ms  INTEGER NOT NULL,
    read_at_ms     INTEGER,
    said_unreached INTEGER NOT NULL DEFAULT 0,
    withheld       INTEGER NOT NULL DEFAULT 0
);
-- What a harness calls the conversation a member is in, so that it comes back to it after
-- its terminal, or the host, is gone: a member that outlives its tasks (the Chief) has one
-- of its own, under task 0; a worker one for each task it holds. With the harness it was
-- started on: a name means nothing to another harness. began_at_ms: when it was written down
-- under that name (none for one written before layout 26). launched_model, launched_effort,
-- launched_at_ms: what its last terminal was started on, and when, to tell the person's own
-- /model in the terminal since then from the board's at a reopen.
CREATE TABLE conversations (
    member_id       INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    task_id         INTEGER NOT NULL DEFAULT 0,
    harness         TEXT NOT NULL,
    name            TEXT NOT NULL,
    began_at_ms     INTEGER,
    launched_model  TEXT,
    launched_effort TEXT,
    launched_at_ms  INTEGER,
    PRIMARY KEY (member_id, task_id)
);
-- A Chief's or a lead's earlier conversations, each ended by a Switch: on which harness, by
-- the harness's own name for it (none where the harness had not named it), what it ran on, when
-- it began and ended, and whether a turn of it was cut off. Read by cf4 history, from the
-- harness's own record.
CREATE TABLE earlier_conversations (
    id          INTEGER PRIMARY KEY,
    member_id   INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    harness     TEXT NOT NULL,
    name        TEXT,
    model       TEXT,
    effort      TEXT,
    began_at_ms INTEGER,
    ended_at_ms INTEGER NOT NULL,
    cut         INTEGER NOT NULL DEFAULT 0
);
-- A member's turn under way, as its terminal last reported it: when it began, and the message
-- it read in it. A host started again knows by it that its turn was cut off as the host ended.
-- Kept until a start of the member uses it up. cut_by: what ended the terminal in the middle of
-- that turn: 0 the host's own ending (or nothing yet), 1 a Switch, 2 the person (Stop, Close).
CREATE TABLE turns_under_way (
    member_id    INTEGER PRIMARY KEY REFERENCES members(id) ON DELETE CASCADE,
    began_at_ms  INTEGER NOT NULL,
    read_message INTEGER,
    cut_by       INTEGER NOT NULL DEFAULT 0
);
-- A Chief's or a lead's Switch, asked for after its turn and not yet done: kept here so that a
-- host started again does it. model: what its launch passes; model_name: as its list names it.
CREATE TABLE switches (
    member_id   INTEGER PRIMARY KEY REFERENCES members(id) ON DELETE CASCADE,
    harness     TEXT NOT NULL,
    model       TEXT,
    effort      TEXT,
    model_name  TEXT,
    asked_at_ms INTEGER NOT NULL
);
-- The processes of a member's terminal, as the system itself tells them apart, written down
-- while the terminal lives. A host that comes after one that was killed knows by these what
-- that terminal left running. boot names the run of the machine: unique ids and versions
-- begin again with each. terminal: the unique id of that terminal's own program. closed:
-- a host itself ended that terminal while it lived (see Closed).
CREATE TABLE member_processes (
    member_id INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    boot      TEXT NOT NULL,
    pid       INTEGER NOT NULL,
    unique_id INTEGER NOT NULL,
    version   INTEGER NOT NULL,
    closed    INTEGER NOT NULL DEFAULT 0,
    terminal  INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (member_id, boot, unique_id, version)
);
CREATE INDEX messages_unread ON messages (to_member, read_at_ms);
-- What was said in a Chief's or a lead's conversations, copied from each harness's own record at
-- each turn's end and at a Switch, so that it is kept when the record is not: the person's words,
-- the coordinator's, and the summaries its harness wrote. conversation: the harness's own name
-- for it. place: where the record had it when it was last read whole; none once the record was
-- found rewritten before it, or when only the record's end was read. who: person, agent,
-- summary. text: what looks like a credential's value masked before it was kept. In the order
-- it was first copied (id).
CREATE TABLE said (
    id           INTEGER PRIMARY KEY,
    member_id    INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    harness      TEXT NOT NULL,
    conversation TEXT NOT NULL,
    place        INTEGER,
    who          TEXT NOT NULL,
    text         TEXT NOT NULL,
    at_ms        INTEGER,
    copied_at_ms INTEGER NOT NULL
);
CREATE INDEX said_of_conversation ON said (member_id, harness, conversation, id);
CREATE UNIQUE INDEX said_at_place ON said (member_id, harness, conversation, place) WHERE place IS NOT NULL;
-- Each conversation's last copy: when, and what of it could not be copied and why (none when
-- all of it was).
CREATE TABLE said_copies (
    member_id    INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    harness      TEXT NOT NULL,
    conversation TEXT NOT NULL,
    copied_at_ms INTEGER NOT NULL,
    missing      TEXT,
    PRIMARY KEY (member_id, harness, conversation)
);
CREATE INDEX tasks_of_project ON tasks (project_id, id);
CREATE INDEX tasks_by_assignee_state ON tasks (assignee, state);
CREATE INDEX tasks_by_given_by ON tasks (given_by);
CREATE INDEX tasks_by_first_given_to ON tasks (first_given_to);
CREATE INDEX messages_of_project_to ON messages (project_id, to_member, id);
CREATE INDEX messages_from_kind ON messages (from_member, kind, id);
CREATE INDEX messages_by_reply_to ON messages (reply_to);
CREATE INDEX members_by_backup_of ON members (backup_of);
CREATE INDEX earlier_conversations_of_member ON earlier_conversations (member_id, id);
CREATE TABLE task_dependencies (
    task_id       INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    needs_task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    PRIMARY KEY (task_id, needs_task_id)
);
CREATE INDEX task_dependencies_by_needs ON task_dependencies (needs_task_id);
CREATE TABLE operation_receipts (
    caller_scope   TEXT NOT NULL,
    op_id          TEXT NOT NULL,
    request_digest TEXT NOT NULL,
    reply_json     TEXT NOT NULL,
    created_at_ms  INTEGER NOT NULL,
    PRIMARY KEY (caller_scope, op_id)
);
CREATE TABLE pending_handoffs (
    task_id       INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
    from_member   INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    to_member     INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    why           TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);
CREATE TABLE member_cooldowns (
    member_id INTEGER PRIMARY KEY REFERENCES members(id) ON DELETE CASCADE,
    until_ms  INTEGER NOT NULL,
    reason    TEXT NOT NULL
);
CREATE TABLE run_grants (
    token         TEXT PRIMARY KEY,
    member_id     INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    task_id       INTEGER REFERENCES tasks(id) ON DELETE CASCADE,
    run_gen       INTEGER NOT NULL,
    created_at_ms INTEGER NOT NULL,
    revoked_at_ms INTEGER
);
CREATE INDEX run_grants_by_member_task ON run_grants (member_id, task_id);
";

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
    fn stored(self) -> i64 {
        match self {
            Self::No => 0,
            Self::ByAHost => 1,
        }
    }

    fn read(stored: i64) -> Self {
        match stored {
            0 => Self::No,
            _ => Self::ByAHost,
        }
    }
}

/// In `conversations.task_id`: the member's own conversation, not a task's. Tasks are numbered
/// from 1.
const NO_TASK: i64 = 0;

/// In `tasks.given_by`: the person, who is not a member. Members are numbered from 1.
const THE_PERSON: i64 = 0;

#[derive(Debug, Error)]
pub enum LedgerError {
    #[error("the board's store failed: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("the board's store file operation failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("the board's store holds a value this ConsensFlow does not know: {0}")]
    Unknown(String),
    #[error("the board's store was left locked by a writer that failed")]
    Poisoned,
    #[error("the board's store was written by a newer ConsensFlow (layout {found}; this one reads {known})")]
    Newer { found: i64, known: i64 },
    #[error("the board's store is of an earlier layout of this alpha ({found}), which is not brought up to this one ({known}): move it away and a new one is made")]
    Older { found: i64, known: i64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub id: i64,
    /// The short name it was added under. It names the project to `cf4`, and its copies'
    /// and launches' folders: it never changes.
    pub slug: String,
    /// The name it is shown by, which the person may change.
    pub name: String,
    pub dir: String,
    /// What the person wrote of it, for themselves. No member is told it.
    pub description: Option<String>,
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
    /// A Chief's or a lead's "do with your own hands".
    pub own_hands: bool,
    /// The work tier of a member that takes tasks; none for a Chief or a lead.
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
    /// tier, a slot each. A backup holds none.
    pub roles: Vec<MemberRole>,
    /// The member it is the backup of: it takes a task of that member's only when the task is
    /// moved to it. Its role and tier are that member's.
    pub backup_of: Option<i64>,
    /// The person removed it from the team. Its row stays, for what it did on the board.
    pub left: bool,
}

impl Member {
    /// The slots it holds: each of its roles at its tier (the image designer's at none). A
    /// backup, and a member that left, hold none.
    pub fn slots(&self) -> Vec<(MemberRole, Option<Tier>)> {
        if self.backup_of.is_some() || self.left {
            return Vec::new();
        }
        self.roles
            .iter()
            .filter(|role| role.takes_tasks())
            .map(|role| (*role, role.has_tier().then(|| self.tier.unwrap_or_default())))
            .collect()
    }

    /// Whether it holds the slot of `role` at `tier` (the image designer's at any).
    pub fn holds(&self, role: MemberRole, tier: Option<Tier>) -> bool {
        self.slots().into_iter().any(|(held, at)| held == role && (!role.has_tier() || at == tier))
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
    /// Every role it holds, its first `role`; none named: `role` alone. A backup holds none.
    pub roles: &'a [MemberRole],
    /// The member it is the backup of.
    pub backup_of: Option<i64>,
}

impl NewMember<'_> {
    /// The roles it is written down with: none for a backup; else those named, or its role.
    fn roles_held(&self) -> Vec<MemberRole> {
        if self.backup_of.is_some() {
            Vec::new()
        } else if self.roles.is_empty() {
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
    /// What was recorded as verified of a lead's finished feature, while it is checked.
    pub check: Option<Check>,
    /// The member it was first given to, whoever has it now.
    pub first_given_to: Option<i64>,
    /// The role and tier it was given by, when the board picked its member.
    pub route: Option<Route>,
    /// Explicit role requested on a named assignment (`--to <name> --role <role>`, `ARCH-21`),
    /// stored in `route_role` with `route_tier IS NULL` so failover rules stay unchanged.
    pub named_role: Option<MemberRole>,
    /// The lead's feature that spawned this subtask, when given by a lead holding a feature.
    pub parent_feature_id: Option<i64>,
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
    pub reply_json: String,
    pub created_at_ms: u64,
}

/// Two-phase failover record persisted before terminating the outgoing terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingHandoff {
    pub task_id: i64,
    pub from_member: i64,
    pub to_member: i64,
    pub why: String,
    pub created_at_ms: u64,
}

/// Quota/credit cooldown holding a slot primary out of routing until reset time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberCooldown {
    pub member_id: i64,
    pub until_ms: u64,
    pub reason: String,
}

/// The role and tier a task was given by: the tier it went to, and the one asked when that
/// was not held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Route {
    pub role: MemberRole,
    pub tier: Tier,
    pub asked: Option<Tier>,
}

/// A check of a lead's feature: what was verified, by whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub what: String,
    /// The Chief, or the person.
    pub by: Party,
}

/// Who a message is from or for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Party {
    Person,
    Board,
    Member(i64),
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
}

/// A Chief's or a lead's conversation that a Switch ended: kept for its history.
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
}

impl Sayer {
    fn code(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Agent => "agent",
            Self::Summary => "summary",
            Self::Tool => "tool",
            Self::Reasoning => "reasoning",
        }
    }

    /// A kind a later build added is none here: its lines are read past.
    fn of_code(code: &str) -> Option<Self> {
        match code {
            "person" => Some(Self::Person),
            "agent" => Some(Self::Agent),
            "summary" => Some(Self::Summary),
            "tool" => Some(Self::Tool),
            "reasoning" => Some(Self::Reasoning),
            _ => None,
        }
    }
}

/// A line of a conversation, as it is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaidLine {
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
}

pub struct Ledger {
    /// One connection, held by one thread at a time. The thread that holds it may take it
    /// again: a change made of several writes holds it from its first write to its last, and
    /// everyone else, readers too, waits and then sees all of the change or none of it.
    held: ReentrantMutex<Held>,
}

struct Held {
    conn: Connection,
    /// Nesting depth of [`Ledger::atomic`]: 0 = outside transaction, 1 = root transaction,
    /// >=2 = SQLite SAVEPOINT.
    tx_depth: Cell<u32>,
}

/// The connection, for as long as this is kept.
struct Conn<'a>(ReentrantMutexGuard<'a, Held>);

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

fn role_text(role: MemberRole) -> &'static str {
    role.word()
}

fn role_from(text: &str) -> Result<MemberRole, LedgerError> {
    MemberRole::from_word(text).ok_or_else(|| LedgerError::Unknown(format!("team member role {text:?}")))
}

/// A member's roles as they are stored: a JSON list of their words.
fn roles_text(roles: &[MemberRole]) -> String {
    let words: Vec<String> = roles.iter().map(|role| role.word().to_owned()).collect();
    list_text(&words)
}

fn roles_from(text: &str) -> Result<Vec<MemberRole>, LedgerError> {
    list(text)?.iter().map(|word| role_from(word)).collect()
}

fn tier_from(text: Option<String>) -> Result<Option<Tier>, LedgerError> {
    text.map(|text| Tier::from_word(&text).ok_or_else(|| LedgerError::Unknown(format!("work tier {text:?}"))))
        .transpose()
}

fn state_text(state: TaskState) -> &'static str {
    match state {
        TaskState::Backlog => "backlog",
        TaskState::Queued => "queued",
        TaskState::Working => "working",
        TaskState::Waiting => "waiting",
        TaskState::Lined => "lined",
        TaskState::Done => "done",
        TaskState::Finished => "finished",
        TaskState::Checked => "checked",
        TaskState::Reopened => "reopened",
        TaskState::Cancelled => "cancelled",
    }
}

fn state_from(text: &str) -> Result<TaskState, LedgerError> {
    match text {
        "backlog" => Ok(TaskState::Backlog),
        "queued" => Ok(TaskState::Queued),
        "working" => Ok(TaskState::Working),
        "waiting" => Ok(TaskState::Waiting),
        "lined" => Ok(TaskState::Lined),
        "done" => Ok(TaskState::Done),
        "finished" => Ok(TaskState::Finished),
        "checked" => Ok(TaskState::Checked),
        "reopened" => Ok(TaskState::Reopened),
        "cancelled" => Ok(TaskState::Cancelled),
        other => Err(LedgerError::Unknown(format!("task state {other:?}"))),
    }
}

fn kind_text(kind: MessageKind) -> &'static str {
    match kind {
        MessageKind::Task => "task",
        MessageKind::Result => "result",
        MessageKind::Question => "question",
        MessageKind::Answer => "answer",
        MessageKind::Note => "note",
        MessageKind::Nudge => "nudge",
        MessageKind::Handover => "handover",
    }
}

fn kind_from(text: &str) -> Result<MessageKind, LedgerError> {
    match text {
        "task" => Ok(MessageKind::Task),
        "result" => Ok(MessageKind::Result),
        "question" => Ok(MessageKind::Question),
        "answer" => Ok(MessageKind::Answer),
        "note" => Ok(MessageKind::Note),
        "nudge" => Ok(MessageKind::Nudge),
        "handover" => Ok(MessageKind::Handover),
        other => Err(LedgerError::Unknown(format!("message kind {other:?}"))),
    }
}

/// Keeps a line of a conversation as copied.
fn said_add(
    conn: &Connection,
    copy: &SaidCopy<'_>,
    place: Option<usize>,
    line: &SaidLine,
    now_ms: u64,
) -> Result<(), LedgerError> {
    conn.execute(
        "INSERT INTO said (member_id, harness, conversation, place, who, text, at_ms, copied_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            copy.member_id,
            copy.harness,
            copy.conversation,
            place.and_then(|place| i64::try_from(place).ok()),
            line.who.code(),
            line.text,
            line.at_ms.map(ms),
            ms(now_ms)
        ],
    )?;
    Ok(())
}

/// Keeps what was copied of a conversation from `place` on apart from its record's places: the
/// record no longer has it there.
/// Puts back at `place` the first line kept apart that is `line` (the same words, by the same,
/// at the same time); says whether there was one.
fn said_back_at(conn: &Connection, copy: &SaidCopy<'_>, place: usize, line: &SaidLine) -> Result<bool, LedgerError> {
    let back = conn.execute(
        "UPDATE said SET place = ?7 WHERE id = (SELECT id FROM said WHERE member_id = ?1 AND harness = ?2
         AND conversation = ?3 AND place IS NULL AND who = ?4 AND text = ?5 AND at_ms IS ?6 ORDER BY id LIMIT 1)",
        params![
            copy.member_id,
            copy.harness,
            copy.conversation,
            line.who.code(),
            line.text,
            line.at_ms.map(ms),
            i64::try_from(place).unwrap_or(i64::MAX)
        ],
    )?;
    Ok(back > 0)
}

fn said_apart_from(conn: &Connection, copy: &SaidCopy<'_>, place: usize) -> Result<(), LedgerError> {
    conn.execute(
        "UPDATE said SET place = NULL WHERE member_id = ?1 AND harness = ?2 AND conversation = ?3 AND place >= ?4",
        params![copy.member_id, copy.harness, copy.conversation, i64::try_from(place).unwrap_or(i64::MAX)],
    )?;
    Ok(())
}

fn ms(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn from_ms(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

fn list(text: &str) -> Result<Vec<String>, LedgerError> {
    serde_json::from_str(text).map_err(|e| LedgerError::Unknown(format!("list {text:?}: {e}")))
}

fn list_text(items: &[String]) -> String {
    serde_json::to_string(items).unwrap_or_else(|_| "[]".to_owned())
}

const PROJECT_COLS: &str = "id, slug, name, dir, description";
const MEMBER_COLS: &str = "id, project_id, name, role, harness, model, args, pass, stopped, own_hands, tier, effort, \
                           model_name, roles, backup_of, left_at_ms";
const TASK_COLS: &str =
    "id, project_id, title, brief, state, assignee, result, nudged, told, said, given_by, updated_at_ms, \
     checked, checked_by, first_given_to, route_role, route_tier, route_asked, parent_feature_id";
const MESSAGE_COLS: &str = "id, project_id, to_member, from_member, from_board, task_id, kind, body, \
                            reply_to, created_at_ms, read_at_ms, said_unreached, withheld";

/// A row as SQLite hands it over, before the text in it is read as this code's own types.
type Raw<T> = rusqlite::Result<Result<T, LedgerError>>;

fn project_row(row: &Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project { id: row.get(0)?, slug: row.get(1)?, name: row.get(2)?, dir: row.get(3)?, description: row.get(4)? })
}

fn member_row(row: &Row<'_>) -> Raw<Member> {
    let role: String = row.get(3)?;
    let args: String = row.get(6)?;
    let (id, project_id, name) = (row.get(0)?, row.get(1)?, row.get(2)?);
    let (harness, model, pass) = (row.get(4)?, row.get(5)?, row.get(7)?);
    let stopped: i64 = row.get(8)?;
    let own_hands: i64 = row.get(9)?;
    let tier: Option<String> = row.get(10)?;
    let (effort, model_name) = (row.get(11)?, row.get(12)?);
    let roles: String = row.get(13)?;
    let backup_of: Option<i64> = row.get(14)?;
    let left_at: Option<i64> = row.get(15)?;
    Ok((|| {
        Ok(Member {
            id,
            project_id,
            name,
            role: role_from(&role)?,
            harness,
            model,
            args: list(&args)?,
            pass,
            stopped: stopped != 0,
            own_hands: own_hands != 0,
            tier: tier_from(tier)?,
            effort,
            model_name,
            scope: None,
            roles: roles_from(&roles)?,
            backup_of,
            left: left_at.is_some(),
        })
    })())
}

fn task_row(row: &Row<'_>) -> Raw<Task> {
    let state: String = row.get(4)?;
    let nudged: i64 = row.get(7)?;
    let told: i64 = row.get(8)?;
    let (id, project_id, title, brief) = (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?);
    let (assignee, result) = (row.get(5)?, row.get(6)?);
    let said = row.get(9)?;
    let given_by: i64 = row.get(10)?;
    let changed: i64 = row.get(11)?;
    let checked: Option<String> = row.get(12)?;
    let checked_by: i64 = row.get(13)?;
    let first_given_to: i64 = row.get(14)?;
    let (route_role, route_tier, route_asked): (Option<String>, Option<String>, Option<String>) =
        (row.get(15)?, row.get(16)?, row.get(17)?);
    let parent_feature_id: Option<i64> = row.get(18)?;
    let parsed_role = match route_role.as_deref() {
        Some(role) => match role_from(role) {
            Ok(role) => Some(role),
            Err(e) => return Ok(Err(e)),
        },
        None => None,
    };
    let (route, named_role) = match (parsed_role, tier_from(route_tier)) {
        (Some(role), Ok(Some(tier))) => match tier_from(route_asked) {
            Ok(asked) => (Some(Route { role, tier, asked }), None),
            Err(e) => return Ok(Err(e)),
        },
        (Some(role), Ok(None)) => (None, Some(role)),
        (_, Err(e)) => return Ok(Err(e)),
        (None, Ok(_)) => (None, None),
    };
    Ok(state_from(&state).map(|state| Task {
        id,
        project_id,
        title,
        brief,
        state,
        assignee,
        result,
        nudged: nudged != 0,
        told: told != 0,
        said,
        given_by: (given_by != THE_PERSON).then_some(given_by),
        changed_at_ms: u64::try_from(changed).unwrap_or(0),
        check: checked.map(|what| Check {
            what,
            by: if checked_by == THE_PERSON { Party::Person } else { Party::Member(checked_by) },
        }),
        first_given_to: (first_given_to != 0).then_some(first_given_to),
        route,
        named_role,
        parent_feature_id,
    }))
}

fn message_row(row: &Row<'_>) -> Raw<Message> {
    let to_member: Option<i64> = row.get(2)?;
    let from_member: Option<i64> = row.get(3)?;
    let from_board: i64 = row.get(4)?;
    let kind: String = row.get(6)?;
    let created: i64 = row.get(9)?;
    let read: Option<i64> = row.get(10)?;
    let said_unreached: i64 = row.get(11)?;
    let withheld: i64 = row.get(12)?;
    let (id, project_id, task_id, body, reply_to) = (row.get(0)?, row.get(1)?, row.get(5)?, row.get(7)?, row.get(8)?);
    let from = match (from_member, from_board != 0) {
        (Some(member), _) => Party::Member(member),
        (None, true) => Party::Board,
        (None, false) => Party::Person,
    };
    Ok(kind_from(&kind).map(|kind| Message {
        id,
        project_id,
        to: to_member.map_or(Party::Person, Party::Member),
        from,
        task_id,
        kind,
        body,
        reply_to,
        created_at_ms: from_ms(created),
        read_at_ms: read.map(from_ms),
        said_unreached: said_unreached != 0,
        withheld: match withheld {
            1 => Some(Withheld::Replaced),
            2 => Some(Withheld::Declined),
            _ => None,
        },
    }))
}

/// What a store of layout 26 lacks of the last build of it: layout 26 was made by two builds
/// that were each given to the owner to run (`e1ead30`, `e930be0`), and by others between them
/// that were not. The later added a hand-over a later Switch replaced (`messages.superseded`),
/// what a conversation's last terminal was started on (`conversations.launched_*`) and a member's
/// turn under way (`turns_under_way`, kept anew: what it held is only a cut turn's note). Each is
/// added where it is not there, so that `upgrades/27.sql` finds the same store from either.
fn layout_26_whole(conn: &Connection) -> Result<String, LedgerError> {
    let columns = |table: &str| -> Result<Vec<String>, LedgerError> {
        let mut statement = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let names = statement.query_map([], |row| row.get::<_, String>(1))?;
        Ok(names.collect::<Result<_, _>>()?)
    };
    let mut sql = String::new();
    if !columns("messages")?.iter().any(|column| column == "superseded") {
        sql.push_str("ALTER TABLE messages ADD COLUMN superseded INTEGER NOT NULL DEFAULT 0;\n");
    }
    let conversations = columns("conversations")?;
    for (column, kind) in [("launched_model", "TEXT"), ("launched_effort", "TEXT"), ("launched_at_ms", "INTEGER")] {
        if !conversations.iter().any(|there| there == column) {
            sql.push_str(&format!("ALTER TABLE conversations ADD COLUMN {column} {kind};\n"));
        }
    }
    sql.push_str(
        "DROP TABLE IF EXISTS turns_under_way;
         CREATE TABLE turns_under_way (
             member_id    INTEGER PRIMARY KEY REFERENCES members(id) ON DELETE CASCADE,
             began_at_ms  INTEGER NOT NULL,
             read_message INTEGER,
             cut_by       INTEGER NOT NULL DEFAULT 0
         );\n",
    );
    Ok(sql)
}

/// Content-free read-only diagnostic summary of a SQLite ledger file (`cf4 doctor`, `ARCH-10`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerHealth {
    pub schema_version: i64,
    pub expected_schema_version: i64,
    pub integrity_ok: bool,
    pub integrity_detail: String,
    pub projects_count: i64,
    pub open_tasks_count: i64,
    pub active_run_grants: i64,
    pub pending_handoffs: i64,
}

/// Inspects an existing ledger file strictly read-only (never creates or migrates the database).
pub fn inspect_readonly(path: &Path) -> Result<LedgerHealth, LedgerError> {
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let _ = conn.pragma_update(None, "busy_timeout", 2000);
    let schema_version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let integrity_detail: String =
        conn.query_row("PRAGMA quick_check(1)", [], |row| row.get(0)).unwrap_or_else(|e| e.to_string());
    let integrity_ok = integrity_detail.eq_ignore_ascii_case("ok");
    let count_of = |sql: &str| -> i64 { conn.query_row(sql, [], |row| row.get(0)).unwrap_or(0) };
    let projects_count = count_of("SELECT COUNT(*) FROM projects");
    let open_tasks_count = count_of(
        "SELECT COUNT(*) FROM tasks WHERE state NOT IN ('backlog', 'lined', 'finished', 'checked', 'cancelled')",
    );
    let active_run_grants = count_of("SELECT COUNT(*) FROM run_grants WHERE revoked_at_ms IS NULL");
    let pending_handoffs = count_of("SELECT COUNT(*) FROM pending_handoffs");
    Ok(LedgerHealth {
        schema_version,
        expected_schema_version: SCHEMA_VERSION,
        integrity_ok,
        integrity_detail,
        projects_count,
        open_tasks_count,
        active_run_grants,
        pending_handoffs,
    })
}

impl Ledger {
    /// Opens the store at `path`, making it when it is not there.
    pub fn open(path: &Path) -> Result<Self, LedgerError> {
        if let Some(parent) = path.parent() {
            // A folder that cannot be made shows as the open's own error just below.
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // A store of a kept layout is copied aside, as it is, before it is brought up: staged
        // via a temporary file and atomically renamed to `<file>.layout-<n>` so an interrupted
        // backup never leaves a corrupt partial snapshot.
        let found: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if (KEPT_FROM..SCHEMA_VERSION).contains(&found) {
            let mut kept = path.as_os_str().to_owned();
            kept.push(format!(".layout-{found}"));
            let kept = std::path::PathBuf::from(kept);
            if !kept.exists() {
                let mut tmp = kept.as_os_str().to_owned();
                tmp.push(".tmp");
                let tmp = std::path::PathBuf::from(tmp);
                if tmp.exists() {
                    let _ = std::fs::remove_file(&tmp);
                }
                conn.execute("VACUUM INTO ?1", [tmp.to_string_lossy()])?;
                std::fs::rename(&tmp, &kept)?;
            }
        }
        Self::prepared(conn)
    }

    /// A store that lives in memory, for tests.
    pub fn in_memory() -> Result<Self, LedgerError> {
        Self::prepared(Connection::open_in_memory()?)
    }

    fn prepared(conn: Connection) -> Result<Self, LedgerError> {
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let found: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        match found {
            0 => {
                conn.execute_batch(&format!("BEGIN; {SCHEMA} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"))?;
            }
            SCHEMA_VERSION => {}
            kept if (KEPT_FROM..SCHEMA_VERSION).contains(&kept) => {
                // Brought up a layout at a time, all of it in one change. A store of layout 26
                // is first made whole: two builds made layout 26 (see `layout_26_whole`).
                let whole = if kept == 26 { layout_26_whole(&conn)? } else { String::new() };
                let steps: Vec<&str> =
                    UPGRADES.iter().skip(usize::try_from(kept - KEPT_FROM).unwrap_or(usize::MAX)).copied().collect();
                conn.execute_batch(&format!(
                    "BEGIN; {whole} {} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;",
                    steps.join("\n")
                ))?;
            }
            newer if newer > SCHEMA_VERSION => return Err(LedgerError::Newer { found: newer, known: SCHEMA_VERSION }),
            older => return Err(LedgerError::Older { found: older, known: SCHEMA_VERSION }),
        }
        Ok(Self { held: ReentrantMutex::new(Held { conn, tx_depth: Cell::new(0) }) })
    }

    fn conn(&self) -> Result<Conn<'_>, LedgerError> {
        Ok(Conn(self.held.lock()))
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

    fn one<T>(
        &self,
        sql: &str,
        args: impl rusqlite::Params,
        read: impl FnOnce(&Row<'_>) -> Raw<T>,
    ) -> Result<Option<T>, LedgerError> {
        self.conn()?.query_row(sql, args, read).optional()?.transpose()
    }

    fn many<T>(
        &self,
        sql: &str,
        args: impl rusqlite::Params,
        read: impl Fn(&Row<'_>) -> Raw<T>,
    ) -> Result<Vec<T>, LedgerError> {
        let conn = self.conn()?;
        let mut statement = conn.prepare(sql)?;
        let rows = statement.query_map(args, read)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    // Projects

    pub fn project_add(&self, slug: &str, name: &str, dir: &str, now_ms: u64) -> Result<Project, LedgerError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO projects (slug, name, dir, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![slug, name, dir, ms(now_ms)],
        )?;
        Ok(Project {
            id: conn.last_insert_rowid(),
            slug: slug.to_owned(),
            name: name.to_owned(),
            dir: dir.to_owned(),
            description: None,
        })
    }

    /// Gives a project another name to be shown by. Its short name and its folder stay.
    pub fn project_rename(&self, id: i64, name: &str) -> Result<(), LedgerError> {
        self.conn()?.execute("UPDATE projects SET name = ?2 WHERE id = ?1", params![id, name])?;
        Ok(())
    }

    /// Writes down what the person says of a project, or takes it away.
    pub fn project_describe(&self, id: i64, description: Option<&str>) -> Result<(), LedgerError> {
        self.conn()?.execute("UPDATE projects SET description = ?2 WHERE id = ?1", params![id, description])?;
        Ok(())
    }

    pub fn projects(&self) -> Result<Vec<Project>, LedgerError> {
        self.many(&format!("SELECT {PROJECT_COLS} FROM projects ORDER BY id"), [], |row| project_row(row).map(Ok))
    }

    pub fn project(&self, id: i64) -> Result<Option<Project>, LedgerError> {
        self.one(&format!("SELECT {PROJECT_COLS} FROM projects WHERE id = ?1"), [id], |row| project_row(row).map(Ok))
    }

    pub fn project_by_slug(&self, slug: &str) -> Result<Option<Project>, LedgerError> {
        self.one(&format!("SELECT {PROJECT_COLS} FROM projects WHERE slug = ?1"), [slug], |row| {
            project_row(row).map(Ok)
        })
    }

    // Members

    /// Writes down a Chief's or a lead's "do with your own hands".
    pub fn member_set_own_hands(&self, id: i64, on: bool) -> Result<(), LedgerError> {
        self.conn()?.execute("UPDATE members SET own_hands = ?2 WHERE id = ?1", params![id, i64::from(on)])?;
        Ok(())
    }

    /// Writes a member down. One of the same name that the person removed comes back as itself,
    /// on what it is given now: what it did on the board stays its.
    pub fn member_add(&self, member: &NewMember<'_>, now_ms: u64) -> Result<Member, LedgerError> {
        let conn = self.conn()?;
        let roles = member.roles_held();
        let role = roles.first().copied().unwrap_or(member.role);
        let left: Option<i64> = conn
            .query_row(
                "SELECT id FROM members WHERE project_id = ?1 AND name = ?2 AND left_at_ms IS NOT NULL",
                params![member.project_id, member.name],
                |row| row.get(0),
            )
            .optional()?;
        let id = match left {
            Some(id) => {
                conn.execute(
                    "UPDATE members SET role = ?2, harness = ?3, model = ?4, args = ?5, pass = ?6, tier = ?7, effort = ?8,
                         model_name = ?9, roles = ?10, backup_of = ?11, stopped = 0, own_hands = 0, left_at_ms = NULL
                     WHERE id = ?1",
                    params![
                        id,
                        role_text(role),
                        member.harness,
                        member.model,
                        list_text(member.args),
                        member.pass,
                        member.tier.map(Tier::word),
                        member.effort,
                        member.model_name,
                        roles_text(&roles),
                        member.backup_of
                    ],
                )?;
                id
            }
            None => {
                conn.execute(
                    "INSERT INTO members (project_id, name, role, harness, model, args, pass, created_at_ms, tier, effort, model_name, roles, backup_of)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                    params![
                        member.project_id,
                        member.name,
                        role_text(role),
                        member.harness,
                        member.model,
                        list_text(member.args),
                        member.pass,
                        ms(now_ms),
                        member.tier.map(Tier::word),
                        member.effort,
                        member.model_name,
                        roles_text(&roles),
                        member.backup_of
                    ],
                )?;
                conn.last_insert_rowid()
            }
        };
        drop(conn);
        self.member(id)?.ok_or_else(|| LedgerError::Unknown(format!("team member {id}, just written")))
    }

    /// Every role a member holds, its first its role. Its backup's role follows its first.
    pub fn member_set_roles(&self, id: i64, roles: &[MemberRole]) -> Result<(), LedgerError> {
        let Some(first) = roles.first() else {
            return Err(LedgerError::Unknown("a team member with no role".to_owned()));
        };
        let conn = self.conn()?;
        conn.execute(
            "UPDATE members SET role = ?2, roles = ?3 WHERE id = ?1",
            params![id, role_text(*first), roles_text(roles)],
        )?;
        conn.execute(
            "UPDATE members SET role = ?2 WHERE backup_of = ?1 AND left_at_ms IS NULL",
            params![id, role_text(*first)],
        )?;
        Ok(())
    }

    /// The person removes a member from the team, and its backup with it. Its row stays, for
    /// what it did on the board; its conversations are forgotten.
    pub fn member_leave(&self, id: i64, now_ms: u64) -> Result<(), LedgerError> {
        let conn = self.conn()?;
        conn.execute(
            "UPDATE members SET left_at_ms = ?2 WHERE (id = ?1 OR backup_of = ?1) AND left_at_ms IS NULL",
            params![id, ms(now_ms)],
        )?;
        conn.execute(
            "DELETE FROM conversations WHERE member_id = ?1 OR member_id IN (SELECT id FROM members WHERE backup_of = ?1)",
            [id],
        )?;
        Ok(())
    }

    /// A member's backup, while it is on the team.
    pub fn backup_of(&self, member_id: i64) -> Result<Option<Member>, LedgerError> {
        self.one(
            &format!(
                "SELECT {MEMBER_COLS} FROM members WHERE backup_of = ?1 AND left_at_ms IS NULL ORDER BY id LIMIT 1"
            ),
            [member_id],
            member_row,
        )
    }

    /// What a member runs on from its next start: its harness, its model, its effort, the
    /// model's listed name, and the person's own arguments. Its name, its role and its pass
    /// stay.
    pub fn member_change(
        &self,
        id: i64,
        harness: &str,
        model: Option<&str>,
        effort: Option<&str>,
        model_name: Option<&str>,
        args: &[String],
    ) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE members SET harness = ?2, model = ?3, args = ?4, effort = ?5, model_name = ?6 WHERE id = ?1",
            params![id, harness, model, list_text(args), effort, model_name],
        )?;
        Ok(())
    }

    /// Writes down that the person stopped a member, or started it again.
    pub fn member_set_stopped(&self, id: i64, stopped: bool) -> Result<(), LedgerError> {
        self.conn()?.execute("UPDATE members SET stopped = ?2 WHERE id = ?1", params![id, i64::from(stopped)])?;
        Ok(())
    }

    pub fn member(&self, id: i64) -> Result<Option<Member>, LedgerError> {
        self.one(&format!("SELECT {MEMBER_COLS} FROM members WHERE id = ?1"), [id], member_row)
    }

    /// The member a pass names, while it is on the team: a removed member's pass names nobody.
    pub fn member_by_pass(&self, pass: &str) -> Result<Option<Member>, LedgerError> {
        self.one(
            &format!("SELECT {MEMBER_COLS} FROM members WHERE pass = ?1 AND left_at_ms IS NULL"),
            [pass],
            member_row,
        )
    }

    /// The member of a name, while it is on the team.
    pub fn member_by_name(&self, project_id: i64, name: &str) -> Result<Option<Member>, LedgerError> {
        self.one(
            &format!("SELECT {MEMBER_COLS} FROM members WHERE project_id = ?1 AND name = ?2 AND left_at_ms IS NULL"),
            params![project_id, name],
            member_row,
        )
    }

    /// The project's team: every member on it, backups too, the earliest added first.
    pub fn members(&self, project_id: i64) -> Result<Vec<Member>, LedgerError> {
        self.many(
            &format!("SELECT {MEMBER_COLS} FROM members WHERE project_id = ?1 AND left_at_ms IS NULL ORDER BY id"),
            [project_id],
            member_row,
        )
    }

    pub fn chief(&self, project_id: i64) -> Result<Option<Member>, LedgerError> {
        self.one(
            &format!(
                "SELECT {MEMBER_COLS} FROM members WHERE project_id = ?1 AND role = 'chief' AND left_at_ms IS NULL LIMIT 1"
            ),
            [project_id],
            member_row,
        )
    }

    // Tasks

    pub fn task_add(&self, project_id: i64, title: &str, brief: &str, now_ms: u64) -> Result<Task, LedgerError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO tasks (project_id, title, brief, state, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, 'backlog', ?4, ?4)",
            params![project_id, title, brief, ms(now_ms)],
        )?;
        Ok(Task {
            id: conn.last_insert_rowid(),
            project_id,
            title: title.to_owned(),
            brief: brief.to_owned(),
            state: TaskState::Backlog,
            assignee: None,
            result: None,
            nudged: false,
            told: false,
            said: None,
            given_by: None,
            changed_at_ms: now_ms,
            check: None,
            first_given_to: None,
            route: None,
            named_role: None,
            parent_feature_id: None,
        })
    }

    /// Writes down who gave a task: the member that wrote it, or `None` for the person.
    pub fn task_set_given_by(&self, id: i64, member: Option<i64>) -> Result<(), LedgerError> {
        self.conn()?
            .execute("UPDATE tasks SET given_by = ?2 WHERE id = ?1", params![id, member.unwrap_or(THE_PERSON)])?;
        Ok(())
    }

    pub fn task(&self, id: i64) -> Result<Option<Task>, LedgerError> {
        self.one(&format!("SELECT {TASK_COLS} FROM tasks WHERE id = ?1"), [id], task_row)
    }

    pub fn tasks(&self, project_id: i64) -> Result<Vec<Task>, LedgerError> {
        self.many(&format!("SELECT {TASK_COLS} FROM tasks WHERE project_id = ?1 ORDER BY id"), [project_id], task_row)
    }

    /// The oldest task a member holds in hand, if it holds one: a worker's that is not
    /// accepted, a lead's feature that is not finished. A lead's features sent back to it are
    /// not in its hand ([`Ledger::reopened_of`]).
    pub fn open_task_of(&self, member_id: i64) -> Result<Option<Task>, LedgerError> {
        self.one(
            &format!(
                "SELECT {TASK_COLS} FROM tasks
                 WHERE assignee = ?1 AND state NOT IN ('backlog', 'lined', 'finished', 'checked', 'reopened', 'cancelled')
                 ORDER BY id LIMIT 1"
            ),
            [member_id],
            task_row,
        )
    }

    /// Every task a member holds in hand, oldest first: a member that takes tasks holds as
    /// many as it is given, each in a terminal of its own; a lead one feature at a time.
    pub fn open_tasks_of(&self, member_id: i64) -> Result<Vec<Task>, LedgerError> {
        self.many(
            &format!(
                "SELECT {TASK_COLS} FROM tasks
                 WHERE assignee = ?1 AND state NOT IN ('backlog', 'lined', 'finished', 'checked', 'reopened', 'cancelled')
                 ORDER BY id"
            ),
            [member_id],
            task_row,
        )
    }

    /// Puts a task at the end of its worker's line: in line, after every task that went into
    /// a line before it.
    pub fn task_line_up(&self, id: i64, now_ms: u64) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE tasks SET state = 'lined', updated_at_ms = ?2,
                 lined_seq = (SELECT COALESCE(MAX(lined_seq), 0) + 1 FROM tasks)
             WHERE id = ?1",
            params![id, ms(now_ms)],
        )?;
        Ok(())
    }

    /// The first task in a member's own line, kept from a store of the time a member held one
    /// task at a time.
    pub fn next_in_line(&self, member_id: i64) -> Result<Option<Task>, LedgerError> {
        self.one(
            &format!(
                "SELECT {TASK_COLS} FROM tasks WHERE state = 'lined' AND assignee = ?1 ORDER BY lined_seq, id LIMIT 1"
            ),
            [member_id],
            task_row,
        )
    }

    /// All tasks waiting in a member's own line, in FIFO order (`lined_seq, id`).
    pub fn lined_for(&self, member_id: i64) -> Result<Vec<Task>, LedgerError> {
        self.many(
            &format!("SELECT {TASK_COLS} FROM tasks WHERE state = 'lined' AND assignee = ?1 ORDER BY lined_seq, id"),
            [member_id],
            task_row,
        )
    }

    /// The tasks of a project that wait for a slot (given by role and tier while it was empty,
    /// or its member stopped), nobody's yet, in the order they went in.
    pub fn waiting_for_a_slot(&self, project_id: i64) -> Result<Vec<Task>, LedgerError> {
        self.many(
            &format!(
                "SELECT {TASK_COLS} FROM tasks
                 WHERE project_id = ?1 AND state = 'lined' AND assignee IS NULL
                   AND route_role IS NOT NULL AND route_tier IS NOT NULL
                 ORDER BY lined_seq, id"
            ),
            [project_id],
            task_row,
        )
    }

    /// A member's work tier, and its backup's, which is its member's.
    pub fn member_set_tier(&self, id: i64, tier: Tier) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE members SET tier = ?2 WHERE id = ?1 OR (backup_of = ?1 AND left_at_ms IS NULL)",
            params![id, tier.word()],
        )?;
        Ok(())
    }

    /// Writes down the role and tier a task is given by.
    pub fn task_set_route(&self, id: i64, route: Option<Route>) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE tasks SET route_role = ?2, route_tier = ?3, route_asked = ?4 WHERE id = ?1",
            params![
                id,
                route.map(|route| role_text(route.role)),
                route.map(|route| route.tier.word()),
                route.and_then(|route| route.asked).map(Tier::word)
            ],
        )?;
        Ok(())
    }

    /// Writes down an explicit role for a named assignment (`--to <name> --role <role>`, `ARCH-21`),
    /// leaving `route_tier` NULL so the task remains a named assignment.
    pub fn task_set_named_role(&self, id: i64, role: Option<MemberRole>) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE tasks SET route_role = ?2, route_tier = NULL, route_asked = NULL WHERE id = ?1",
            params![id, role.map(role_text)],
        )?;
        Ok(())
    }

    /// Marks all unread messages belonging to `task_id` for `member_id` as read (used when
    /// cancelling a task so its terminal is never woken for cancelled work, `ARCH-21`).
    pub fn mark_task_messages_read(&self, member_id: i64, task_id: i64, now_ms: u64) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE messages SET read_at_ms = ?3 WHERE to_member = ?1 AND task_id = ?2 AND read_at_ms IS NULL",
            params![member_id, task_id, ms(now_ms)],
        )?;
        Ok(())
    }

    /// How many tasks a member was given, ever: those it holds or held, and those first given to
    /// it.
    pub fn tasks_taken_by(&self, member_id: i64) -> Result<i64, LedgerError> {
        Ok(self.conn()?.query_row(
            "SELECT COUNT(*) FROM tasks WHERE assignee = ?1 OR first_given_to = ?1",
            [member_id],
            |row| row.get(0),
        )?)
    }

    /// A lead's features that were sent back to it after they were finished, oldest first.
    pub fn reopened_of(&self, member_id: i64) -> Result<Vec<Task>, LedgerError> {
        self.many(
            &format!(
                "SELECT {TASK_COLS} FROM tasks
                 WHERE assignee = ?1 AND state = 'reopened' ORDER BY id"
            ),
            [member_id],
            task_row,
        )
    }

    /// The tasks a member gave that are open: given out, and not accepted.
    pub fn open_tasks_given_by(&self, member_id: i64) -> Result<Vec<Task>, LedgerError> {
        self.many(
            &format!(
                "SELECT {TASK_COLS} FROM tasks
                 WHERE given_by = ?1 AND assignee IS NOT NULL AND assignee != ?1
                   AND state NOT IN ('backlog', 'finished', 'checked', 'cancelled') ORDER BY id"
            ),
            [member_id],
            task_row,
        )
    }

    /// Writes down what was verified of a lead's feature, and by whom; `None` takes it away.
    pub fn task_set_check(&self, id: i64, check: Option<(&str, Party)>, now_ms: u64) -> Result<(), LedgerError> {
        let (what, by) = match check {
            Some((what, Party::Member(member))) => (Some(what), member),
            Some((what, _)) => (Some(what), THE_PERSON),
            None => (None, THE_PERSON),
        };
        self.conn()?.execute(
            "UPDATE tasks SET checked = ?2, checked_by = ?3, updated_at_ms = ?4 WHERE id = ?1",
            params![id, what, by, ms(now_ms)],
        )?;
        Ok(())
    }

    pub fn task_set_state(&self, id: i64, state: TaskState, now_ms: u64) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE tasks SET state = ?2, updated_at_ms = ?3 WHERE id = ?1",
            params![id, state_text(state), ms(now_ms)],
        )?;
        Ok(())
    }

    /// Gives a task to a member; the first member it is given to is kept as that.
    pub fn task_set_assignee(&self, id: i64, member_id: Option<i64>, now_ms: u64) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE tasks SET assignee = ?2, updated_at_ms = ?3,
                 first_given_to = CASE WHEN first_given_to = 0 THEN COALESCE(?2, 0) ELSE first_given_to END
             WHERE id = ?1",
            params![id, member_id, ms(now_ms)],
        )?;
        Ok(())
    }

    pub fn task_set_result(&self, id: i64, result: &str, now_ms: u64) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE tasks SET result = ?2, updated_at_ms = ?3 WHERE id = ?1",
            params![id, result, ms(now_ms)],
        )?;
        Ok(())
    }

    /// Writes down that whoever decides on a task was told its worker is not getting on,
    /// or that the worker got on since.
    pub fn task_set_told(&self, id: i64, told: bool) -> Result<(), LedgerError> {
        self.conn()?.execute("UPDATE tasks SET told = ?2 WHERE id = ?1", params![id, i64::from(told)])?;
        Ok(())
    }

    /// Writes down one process of a member's terminal as it was seen: once for each identity,
    /// however often it is seen. A row for a terminal a host has already marked as ended by
    /// itself is marked so too, in the same statement: a write that was under way while the
    /// host ended the terminal cannot leave one row of that terminal unmarked.
    pub fn member_process_seen(&self, member_id: i64, seen: &SeenProcess) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "INSERT OR IGNORE INTO member_processes (member_id, boot, pid, unique_id, version, closed, terminal)
             VALUES (?1, ?2, ?3, ?4, ?5,
                     max(?6, coalesce((SELECT max(closed) FROM member_processes
                                       WHERE member_id = ?1 AND terminal = ?7 AND ?7 != 0), 0)),
                     ?7)",
            params![
                member_id,
                seen.boot,
                i64::from(seen.pid),
                seen.unique.cast_signed(),
                i64::from(seen.version),
                seen.closed.stored(),
                seen.terminal.cast_signed()
            ],
        )?;
        Ok(())
    }

    /// Every process that was written down for a member's terminals.
    pub fn member_processes(&self, member_id: i64) -> Result<Vec<SeenProcess>, LedgerError> {
        self.many(
            "SELECT boot, pid, unique_id, version, closed, terminal FROM member_processes WHERE member_id = ?1
             ORDER BY unique_id, version",
            [member_id],
            |row| {
                let (pid, unique, version): (i64, i64, i64) = (row.get(1)?, row.get(2)?, row.get(3)?);
                let (closed, terminal): (i64, i64) = (row.get(4)?, row.get(5)?);
                Ok(Ok(SeenProcess {
                    boot: row.get(0)?,
                    pid: u32::try_from(pid).unwrap_or(0),
                    unique: unique.cast_unsigned(),
                    version: u32::try_from(version).unwrap_or(0),
                    closed: Closed::read(closed),
                    terminal: terminal.cast_unsigned(),
                }))
            },
        )
    }

    /// Forgets what was written down of a member's terminals: nothing of theirs is running.
    pub fn member_processes_forget(&self, member_id: i64) -> Result<(), LedgerError> {
        self.conn()?.execute("DELETE FROM member_processes WHERE member_id = ?1", [member_id])?;
        Ok(())
    }

    /// Marks what is written down for **one terminal** of a member's as of a terminal a host
    /// itself ended: what still runs of it is said at the member's next start, and not
    /// ended. Rows of the member's other terminals stay as they are.
    pub fn member_processes_closed(&self, member_id: i64, terminal: u64) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE member_processes SET closed = ?3 WHERE member_id = ?1 AND terminal = ?2 AND closed = 0",
            params![member_id, terminal.cast_signed(), Closed::ByAHost.stored()],
        )?;
        Ok(())
    }

    /// Forgets these of a member's rows, each by its unique id and version: they name
    /// nothing that runs any more.
    pub fn member_processes_drop(&self, member_id: i64, boot: &str, gone: &[(u64, u32)]) -> Result<(), LedgerError> {
        self.atomic(|| {
            let conn = self.conn()?;
            for (unique, version) in gone {
                conn.execute(
                    "DELETE FROM member_processes
                     WHERE member_id = ?1 AND boot = ?2 AND unique_id = ?3 AND version = ?4",
                    params![member_id, boot, unique.cast_signed(), i64::from(*version)],
                )?;
            }
            Ok(())
        })
    }

    /// Forgets what was written down in any run of the machine but `boot`: the system's
    /// ids begin again with each run, so those rows name nothing that runs now.
    pub fn member_processes_forget_other_runs(&self, boot: &str) -> Result<(), LedgerError> {
        self.conn()?.execute("DELETE FROM member_processes WHERE boot != ?1", [boot])?;
        Ok(())
    }

    /// Writes down what a harness calls the conversation a member is in: the member's own
    /// (`task` is `None`) or the one it has for a task it holds. `now_ms`: when it began, kept
    /// while it goes on under the same name.
    pub fn conversation_set(
        &self,
        member_id: i64,
        task: Option<i64>,
        harness: &str,
        name: &str,
        now_ms: u64,
    ) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "INSERT INTO conversations (member_id, task_id, harness, name, began_at_ms) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (member_id, task_id) DO UPDATE SET harness = excluded.harness,
                 name = excluded.name,
                 began_at_ms = CASE WHEN conversations.harness = excluded.harness AND conversations.name = excluded.name
                     THEN conversations.began_at_ms ELSE excluded.began_at_ms END",
            params![member_id, task.unwrap_or(NO_TASK), harness, name, ms(now_ms)],
        )?;
        Ok(())
    }

    /// What the terminal that took a member's conversation was last started on: its model and
    /// effort as the launch passed them.
    pub fn conversation_launched(
        &self,
        member_id: i64,
        task: Option<i64>,
        model: Option<&str>,
        effort: Option<&str>,
        at_ms: u64,
    ) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE conversations SET launched_model = ?3, launched_effort = ?4, launched_at_ms = ?5 WHERE member_id = ?1 AND task_id = ?2",
            params![member_id, task.unwrap_or(NO_TASK), model, effort, ms(at_ms)],
        )?;
        Ok(())
    }

    /// What the terminal that took a member's conversation was last started on, and when,
    /// where that was written down (from layout 26).
    pub fn conversation_launched_on(&self, member_id: i64, task: Option<i64>) -> Result<Option<Launched>, LedgerError> {
        Ok(self
            .one(
                "SELECT launched_model, launched_effort, launched_at_ms FROM conversations WHERE member_id = ?1 AND task_id = ?2",
                params![member_id, task.unwrap_or(NO_TASK)],
                |row| {
                    Ok(Ok(row.get::<_, Option<i64>>(2)?.map(|at| Launched {
                        model: row.get(0).ok().flatten(),
                        effort: row.get(1).ok().flatten(),
                        at_ms: from_ms(at),
                    })))
                },
            )?
            .flatten())
    }

    /// When the conversation a member is in was written down under its name: none for one
    /// written before layout 26.
    pub fn conversation_began(&self, member_id: i64, task: Option<i64>) -> Result<Option<u64>, LedgerError> {
        Ok(self
            .one(
                "SELECT began_at_ms FROM conversations WHERE member_id = ?1 AND task_id = ?2",
                params![member_id, task.unwrap_or(NO_TASK)],
                |row| Ok(Ok(row.get::<_, Option<i64>>(0)?)),
            )?
            .flatten()
            .map(from_ms))
    }

    /// Keeps a Chief's or a lead's conversation that a Switch ended, for its history.
    pub fn earlier_conversation_add(&self, member_id: i64, earlier: &EarlierConversation) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "INSERT INTO earlier_conversations (member_id, harness, name, model, effort, began_at_ms, ended_at_ms, cut)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                member_id,
                earlier.harness,
                earlier.name,
                earlier.model,
                earlier.effort,
                earlier.began_at_ms.map(ms),
                ms(earlier.ended_at_ms),
                earlier.cut
            ],
        )?;
        Ok(())
    }

    /// A Chief's or a lead's earlier conversations, the most recently ended first.
    pub fn earlier_conversations(&self, member_id: i64) -> Result<Vec<EarlierConversation>, LedgerError> {
        self.many(
            "SELECT harness, name, model, effort, began_at_ms, ended_at_ms, cut FROM earlier_conversations
             WHERE member_id = ?1 ORDER BY ended_at_ms DESC, id DESC",
            [member_id],
            |row| {
                Ok(Ok(EarlierConversation {
                    harness: row.get(0)?,
                    name: row.get(1)?,
                    model: row.get(2)?,
                    effort: row.get(3)?,
                    began_at_ms: row.get::<_, Option<i64>>(4)?.map(from_ms),
                    ended_at_ms: from_ms(row.get(5)?),
                    cut: row.get(6)?,
                }))
            },
        )
    }

    /// Copies what a conversation's record says into the store, as one change, and says how
    /// many lines were added or grew. Read from its start, a line is matched with the one copied
    /// at its place: the same one is left as it is; one whose words go on from the copied ones
    /// grew (a harness that writes a reply as it comes); any other means the record was
    /// rewritten from there, and what was copied of it from there on is kept apart, in the order
    /// it came, never lost: a line of it the record still says (the same words, by the same, at
    /// the same time) takes its new place, and is not kept twice. A record that holds fewer
    /// lines than were copied of it is treated the same at its end.
    pub fn said_copy(&self, copy: &SaidCopy<'_>, now_ms: u64) -> Result<usize, LedgerError> {
        self.atomic(|| {
            let conn = self.conn()?;
            let key = params![copy.member_id, copy.harness, copy.conversation];
            let mut changed = 0;
            if let Some(lines) = copy.lines {
                if copy.from_start {
                    let held: Vec<(i64, String, String)> = conn
                        .prepare(
                            "SELECT id, who, text FROM said WHERE member_id = ?1 AND harness = ?2 AND conversation = ?3
                             AND place IS NOT NULL ORDER BY place",
                        )?
                        .query_map(key, |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                        .collect::<Result<_, _>>()?;
                    let mut held_now = held.len();
                    for (place, line) in lines.iter().enumerate() {
                        let at_place = held.get(place).filter(|_| place < held_now);
                        match at_place {
                            Some((_, who, text)) if who == line.who.code() && *text == line.text => {}
                            Some((id, who, text)) if who == line.who.code() && line.text.starts_with(text.as_str()) => {
                                conn.execute(
                                    "UPDATE said SET text = ?2, at_ms = ?3, copied_at_ms = ?4 WHERE id = ?1",
                                    params![id, line.text, line.at_ms.map(ms), ms(now_ms)],
                                )?;
                                changed += 1;
                            }
                            found => {
                                if found.is_some() {
                                    said_apart_from(&conn, copy, place)?;
                                    held_now = place;
                                }
                                // The same line kept apart (it came after the one that changed)
                                // takes its place again; any other is new.
                                if !said_back_at(&conn, copy, place, line)? {
                                    said_add(&conn, copy, Some(place), line, now_ms)?;
                                    changed += 1;
                                }
                            }
                        }
                    }
                    if held_now > lines.len() {
                        said_apart_from(&conn, copy, lines.len())?;
                    }
                } else {
                    for line in lines {
                        let kept: bool = conn.query_row(
                            "SELECT EXISTS (SELECT 1 FROM said WHERE member_id = ?1 AND harness = ?2 AND conversation = ?3
                             AND who = ?4 AND text = ?5 AND at_ms IS ?6)",
                            params![
                                copy.member_id,
                                copy.harness,
                                copy.conversation,
                                line.who.code(),
                                line.text,
                                line.at_ms.map(ms)
                            ],
                            |row| row.get(0),
                        )?;
                        if !kept {
                            said_add(&conn, copy, None, line, now_ms)?;
                            changed += 1;
                        }
                    }
                }
            }
            conn.execute(
                "INSERT INTO said_copies (member_id, harness, conversation, copied_at_ms, missing) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (member_id, harness, conversation) DO UPDATE SET copied_at_ms = excluded.copied_at_ms,
                     missing = excluded.missing",
                params![copy.member_id, copy.harness, copy.conversation, ms(now_ms), copy.missing],
            )?;
            Ok(changed)
        })
    }

    /// What was said in each of a member's conversations the store holds a copy of, each in the
    /// order it was first copied; the conversations in the order their first line was, those of
    /// which nothing was copied after them.
    pub fn said_of(&self, member_id: i64) -> Result<Vec<SaidConversation>, LedgerError> {
        let conn = self.conn()?;
        let mut conversations: Vec<SaidConversation> = conn
            .prepare(
                "SELECT harness, conversation, copied_at_ms, missing FROM said_copies WHERE member_id = ?1
                 ORDER BY COALESCE((SELECT MIN(id) FROM said WHERE said.member_id = said_copies.member_id
                     AND said.harness = said_copies.harness AND said.conversation = said_copies.conversation),
                     9223372036854775807), copied_at_ms",
            )?
            .query_map([member_id], |row| {
                Ok(SaidConversation {
                    harness: row.get(0)?,
                    conversation: row.get(1)?,
                    lines: Vec::new(),
                    copied_at_ms: row.get::<_, Option<i64>>(2)?.map(from_ms),
                    missing: row.get(3)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        let mut lines = conn.prepare(
            "SELECT who, text, at_ms FROM said WHERE member_id = ?1 AND harness = ?2 AND conversation = ?3 ORDER BY id",
        )?;
        for one in &mut conversations {
            one.lines = lines
                .query_map(params![member_id, one.harness, one.conversation], |row| {
                    let who: String = row.get(0)?;
                    Ok(Sayer::of_code(&who).map(|who| SaidLine {
                        who,
                        text: row.get(1).unwrap_or_default(),
                        at_ms: row.get::<_, Option<i64>>(2).ok().flatten().map(from_ms),
                    }))
                })?
                .filter_map(|line| line.transpose())
                .collect::<Result<_, _>>()?;
        }
        Ok(conversations)
    }

    /// A Switch asked for after the coordinator's turn: kept until it is done, or another is
    /// asked for in its place.
    pub fn switch_set(&self, member_id: i64, switch: &Switch) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "INSERT INTO switches (member_id, harness, model, effort, model_name, asked_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (member_id) DO UPDATE SET harness = excluded.harness, model = excluded.model,
                 effort = excluded.effort, model_name = excluded.model_name, asked_at_ms = excluded.asked_at_ms",
            params![member_id, switch.harness, switch.model, switch.effort, switch.model_name, ms(switch.asked_at_ms)],
        )?;
        Ok(())
    }

    /// The Switch that waits for a member's turn to end, if one does.
    pub fn switch_of(&self, member_id: i64) -> Result<Option<Switch>, LedgerError> {
        Ok(self.switches_where("WHERE member_id = ?1", [member_id])?.into_iter().next().map(|(_, switch)| switch))
    }

    /// Every Switch that waits, with its member.
    pub fn switches(&self) -> Result<Vec<(i64, Switch)>, LedgerError> {
        self.switches_where("", [])
    }

    fn switches_where(&self, filter: &str, args: impl rusqlite::Params) -> Result<Vec<(i64, Switch)>, LedgerError> {
        self.many(
            &format!("SELECT member_id, harness, model, effort, model_name, asked_at_ms FROM switches {filter} ORDER BY asked_at_ms"),
            args,
            |row| {
                Ok(Ok((
                    row.get(0)?,
                    Switch {
                        harness: row.get(1)?,
                        model: row.get(2)?,
                        effort: row.get(3)?,
                        model_name: row.get(4)?,
                        asked_at_ms: from_ms(row.get(5)?),
                    },
                )))
            },
        )
    }

    /// Forgets the Switch that waited for a member: done, or not wanted now.
    pub fn switch_clear(&self, member_id: i64) -> Result<(), LedgerError> {
        self.conn()?.execute("DELETE FROM switches WHERE member_id = ?1", [member_id])?;
        Ok(())
    }

    /// The harness and the name of the conversation a member is in, its own or a task's.
    pub fn conversation_of(&self, member_id: i64, task: Option<i64>) -> Result<Option<(String, String)>, LedgerError> {
        self.one(
            "SELECT harness, name FROM conversations WHERE member_id = ?1 AND task_id = ?2",
            params![member_id, task.unwrap_or(NO_TASK)],
            |row| Ok(Ok((row.get(0)?, row.get(1)?))),
        )
    }

    /// Forgets one conversation of a member: its own, or a task's.
    pub fn conversation_forget(&self, member_id: i64, task: Option<i64>) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "DELETE FROM conversations WHERE member_id = ?1 AND task_id = ?2",
            params![member_id, task.unwrap_or(NO_TASK)],
        )?;
        Ok(())
    }

    /// Forgets every conversation of a task, whoever held it: it is accepted, and its
    /// conversation is over.
    pub fn conversations_forget_for_task(&self, task_id: i64) -> Result<(), LedgerError> {
        self.conn()?.execute("DELETE FROM conversations WHERE task_id = ?1", [task_id])?;
        Ok(())
    }

    /// Forgets every conversation of a member: it is changed to another harness or model, and
    /// starts afresh.
    pub fn conversations_forget_for_member(&self, member_id: i64) -> Result<(), LedgerError> {
        self.conn()?.execute("DELETE FROM conversations WHERE member_id = ?1", [member_id])?;
        Ok(())
    }

    /// Writes down that somebody was told a message did not get to its member, or that it
    /// did after all.
    pub fn message_set_said_unreached(&self, id: i64, said: bool) -> Result<(), LedgerError> {
        self.conn()?.execute("UPDATE messages SET said_unreached = ?2 WHERE id = ?1", params![id, i64::from(said)])?;
        Ok(())
    }

    /// Keeps what a worker said as its turn ended with nothing reported; `None` forgets it.
    pub fn task_set_said(&self, id: i64, said: Option<&str>) -> Result<(), LedgerError> {
        self.conn()?.execute("UPDATE tasks SET said = ?2 WHERE id = ?1", params![id, said])?;
        Ok(())
    }

    pub fn task_set_nudged(&self, id: i64, nudged: bool) -> Result<(), LedgerError> {
        self.conn()?.execute("UPDATE tasks SET nudged = ?2 WHERE id = ?1", params![id, i64::from(nudged)])?;
        Ok(())
    }

    // Each task's copy

    // Messages

    pub fn message_add(&self, new: &NewMessage<'_>, now_ms: u64) -> Result<Message, LedgerError> {
        let to_member = match new.to {
            Party::Member(id) => Some(id),
            Party::Person | Party::Board => None,
        };
        let (from_member, from_board) = match new.from {
            Party::Member(id) => (Some(id), 0_i64),
            Party::Board => (None, 1),
            Party::Person => (None, 0),
        };
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO messages
                 (project_id, to_member, from_member, from_board, task_id, kind, body, reply_to,
                  created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                new.project_id,
                to_member,
                from_member,
                from_board,
                new.task_id,
                kind_text(new.kind),
                new.body,
                new.reply_to,
                ms(now_ms)
            ],
        )?;
        Ok(Message {
            id: conn.last_insert_rowid(),
            project_id: new.project_id,
            to: to_member.map_or(Party::Person, Party::Member),
            from: new.from,
            task_id: new.task_id,
            kind: new.kind,
            body: new.body.to_owned(),
            reply_to: new.reply_to,
            created_at_ms: now_ms,
            read_at_ms: None,
            said_unreached: false,
            withheld: None,
        })
    }

    pub fn message(&self, id: i64) -> Result<Option<Message>, LedgerError> {
        self.one(&format!("SELECT {MESSAGE_COLS} FROM messages WHERE id = ?1"), [id], message_row)
    }

    /// What a member has not read, oldest first.
    pub fn unread_for_member(&self, member_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!(
                "SELECT {MESSAGE_COLS} FROM messages
                 WHERE to_member = ?1 AND read_at_ms IS NULL AND withheld = 0 ORDER BY id"
            ),
            [member_id],
            message_row,
        )
    }

    /// Everything a member was told to do about a task, oldest first: the task itself, then
    /// each note that sent it back.
    pub fn instructions(&self, member_id: i64, task_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!(
                "SELECT {MESSAGE_COLS} FROM messages
                 WHERE to_member = ?1 AND task_id = ?2 AND kind = 'task' AND withheld = 0
                 ORDER BY id"
            ),
            params![member_id, task_id],
            message_row,
        )
    }

    /// What the person has not read in one project, oldest first.
    /// Every message written to the person in a project, read or not, oldest first.
    pub fn messages_for_person(&self, project_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!(
                "SELECT {MESSAGE_COLS} FROM messages
                 WHERE project_id = ?1 AND to_member IS NULL ORDER BY id"
            ),
            [project_id],
            message_row,
        )
    }

    /// The questions a member put that nobody has answered yet, oldest first.
    pub fn unanswered_questions_from(&self, member_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!(
                "SELECT {MESSAGE_COLS} FROM messages AS q
                 WHERE q.from_member = ?1 AND q.kind = 'question'
                   AND NOT EXISTS (SELECT 1 FROM messages AS a WHERE a.reply_to = q.id AND a.kind = 'answer')
                 ORDER BY q.id"
            ),
            [member_id],
            message_row,
        )
    }

    /// Every message of a project, to anyone, oldest first.
    pub fn messages_of(&self, project_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!("SELECT {MESSAGE_COLS} FROM messages WHERE project_id = ?1 ORDER BY id"),
            [project_id],
            message_row,
        )
    }

    pub fn unread_for_person(&self, project_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!(
                "SELECT {MESSAGE_COLS} FROM messages
                 WHERE project_id = ?1 AND to_member IS NULL AND read_at_ms IS NULL ORDER BY id"
            ),
            [project_id],
            message_row,
        )
    }

    /// Every member that has something it has not read.
    pub fn members_with_unread(&self) -> Result<Vec<i64>, LedgerError> {
        self.many(
            "SELECT DISTINCT to_member FROM messages
             WHERE to_member IS NOT NULL AND read_at_ms IS NULL AND withheld = 0
             ORDER BY to_member",
            [],
            |row| row.get(0).map(Ok),
        )
    }

    /// The newest message a member has not read; `None` when it has read everything.
    pub fn newest_unread(&self, member_id: i64) -> Result<Option<i64>, LedgerError> {
        Ok(self
            .one(
                "SELECT max(id) FROM messages WHERE to_member = ?1 AND read_at_ms IS NULL AND withheld = 0",
                [member_id],
                |row| Ok(Ok(row.get::<_, Option<i64>>(0)?)),
            )?
            .flatten())
    }

    /// A member's hand-overs not yet read: replaced by the one a later Switch writes, kept, and
    /// never brought.
    pub fn handovers_supersede(&self, member_id: i64) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE messages SET withheld = 1 WHERE to_member = ?1 AND kind = 'handover' AND read_at_ms IS NULL AND withheld = 0",
            [member_id],
        )?;
        Ok(())
    }

    /// A member's turn began: kept until it ends, so that a host started again knows it was cut.
    pub fn turn_began(&self, member_id: i64, at_ms: u64) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "INSERT INTO turns_under_way (member_id, began_at_ms, read_message, cut_by) VALUES (?1, ?2, NULL, 0)
             ON CONFLICT (member_id) DO UPDATE SET began_at_ms = excluded.began_at_ms, read_message = NULL, cut_by = 0",
            params![member_id, ms(at_ms)],
        )?;
        Ok(())
    }

    /// The message a member read in its turn under way.
    pub fn turn_read(&self, member_id: i64, message_id: i64) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE turns_under_way SET read_message = ?2 WHERE member_id = ?1",
            params![member_id, message_id],
        )?;
        Ok(())
    }

    /// A member's turn ended, or its terminal did.
    pub fn turn_ended(&self, member_id: i64) -> Result<(), LedgerError> {
        self.conn()?.execute("DELETE FROM turns_under_way WHERE member_id = ?1", [member_id])?;
        Ok(())
    }

    /// The turn a member had under way, as its terminal last reported it: when it began, the
    /// message it read in it, and what ended its terminal in the middle of it (`cut_by`).
    pub fn turn_under_way(&self, member_id: i64) -> Result<Option<(u64, Option<i64>, i64)>, LedgerError> {
        self.one(
            "SELECT began_at_ms, read_message, cut_by FROM turns_under_way WHERE member_id = ?1",
            [member_id],
            |row| Ok(Ok((from_ms(row.get(0)?), row.get(1)?, row.get(2)?))),
        )
    }

    /// A turn whose terminal was ended in the middle of it, and by what (`cut_by`: 0 the host,
    /// 1 a Switch, 2 the person): kept until a start of the member uses it up.
    pub fn turn_cut(
        &self,
        member_id: i64,
        began_at_ms: u64,
        read: Option<i64>,
        cut_by: i64,
    ) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "INSERT INTO turns_under_way (member_id, began_at_ms, read_message, cut_by) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (member_id) DO UPDATE SET began_at_ms = excluded.began_at_ms, read_message = excluded.read_message,
                 cut_by = excluded.cut_by",
            params![member_id, ms(began_at_ms), read, cut_by],
        )?;
        Ok(())
    }

    /// A message read in a turn that was cut off, brought again to whoever comes after.
    pub fn mark_unread(&self, id: i64) -> Result<(), LedgerError> {
        self.conn()?.execute("UPDATE messages SET read_at_ms = NULL WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn mark_read(&self, ids: &[i64], now_ms: u64) -> Result<(), LedgerError> {
        self.atomic(|| {
            let conn = self.conn()?;
            for id in ids {
                conn.execute(
                    "UPDATE messages SET read_at_ms = ?2 WHERE id = ?1 AND read_at_ms IS NULL",
                    params![id, ms(now_ms)],
                )?;
            }
            Ok(())
        })
    }

    // ── Layout 31 additions: feature provenance, dependencies, receipts, handoffs, cooldowns, run grants ──

    pub fn task_set_parent_feature(&self, task_id: i64, parent_feature_id: Option<i64>) -> Result<(), LedgerError> {
        self.conn()?
            .execute("UPDATE tasks SET parent_feature_id = ?2 WHERE id = ?1", params![task_id, parent_feature_id])?;
        Ok(())
    }

    pub fn task_dependencies_add(&self, task_id: i64, needs: &[i64]) -> Result<(), LedgerError> {
        self.atomic(|| {
            let conn = self.conn()?;
            for &need in needs {
                conn.execute(
                    "INSERT OR IGNORE INTO task_dependencies (task_id, needs_task_id) VALUES (?1, ?2)",
                    params![task_id, need],
                )?;
            }
            Ok(())
        })
    }

    pub fn task_dependencies_of(&self, task_id: i64) -> Result<Vec<i64>, LedgerError> {
        self.many(
            "SELECT needs_task_id FROM task_dependencies WHERE task_id = ?1 ORDER BY needs_task_id",
            [task_id],
            |row| row.get(0).map(Ok),
        )
    }

    pub fn task_dependents_of(&self, needs_task_id: i64) -> Result<Vec<i64>, LedgerError> {
        self.many(
            "SELECT task_id FROM task_dependencies WHERE needs_task_id = ?1 ORDER BY task_id",
            [needs_task_id],
            |row| row.get(0).map(Ok),
        )
    }

    pub fn task_dependencies_unfinished(&self, task_id: i64) -> Result<Vec<i64>, LedgerError> {
        self.many(
            "SELECT d.needs_task_id
             FROM task_dependencies AS d
             JOIN tasks AS t ON t.id = d.needs_task_id
             WHERE d.task_id = ?1 AND t.state NOT IN ('finished', 'checked')
             ORDER BY d.needs_task_id",
            [task_id],
            |row| row.get(0).map(Ok),
        )
    }

    pub fn operation_receipt_get(
        &self,
        caller_scope: &str,
        op_id: &str,
    ) -> Result<Option<OperationReceipt>, LedgerError> {
        self.one(
            "SELECT caller_scope, op_id, request_digest, reply_json, created_at_ms
             FROM operation_receipts WHERE caller_scope = ?1 AND op_id = ?2",
            params![caller_scope, op_id],
            |row| {
                Ok(Ok(OperationReceipt {
                    caller_scope: row.get(0)?,
                    op_id: row.get(1)?,
                    request_digest: row.get(2)?,
                    reply_json: row.get(3)?,
                    created_at_ms: from_ms(row.get(4)?),
                }))
            },
        )
    }

    pub fn operation_receipt_put(
        &self,
        caller_scope: &str,
        op_id: &str,
        request_digest: &str,
        reply_json: &str,
        now_ms: u64,
    ) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "INSERT OR IGNORE INTO operation_receipts (caller_scope, op_id, request_digest, reply_json, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![caller_scope, op_id, request_digest, reply_json, ms(now_ms)],
        )?;
        Ok(())
    }

    pub fn pending_handoff_set(
        &self,
        task_id: i64,
        from_member: i64,
        to_member: i64,
        why: &str,
        now_ms: u64,
    ) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "INSERT INTO pending_handoffs (task_id, from_member, to_member, why, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (task_id) DO UPDATE SET
                 from_member = excluded.from_member,
                 to_member = excluded.to_member,
                 why = excluded.why,
                 created_at_ms = excluded.created_at_ms",
            params![task_id, from_member, to_member, why, ms(now_ms)],
        )?;
        Ok(())
    }

    pub fn pending_handoff_get(&self, task_id: i64) -> Result<Option<PendingHandoff>, LedgerError> {
        self.one(
            "SELECT task_id, from_member, to_member, why, created_at_ms FROM pending_handoffs WHERE task_id = ?1",
            [task_id],
            |row| {
                Ok(Ok(PendingHandoff {
                    task_id: row.get(0)?,
                    from_member: row.get(1)?,
                    to_member: row.get(2)?,
                    why: row.get(3)?,
                    created_at_ms: from_ms(row.get(4)?),
                }))
            },
        )
    }

    pub fn pending_handoff_clear(&self, task_id: i64) -> Result<(), LedgerError> {
        self.conn()?.execute("DELETE FROM pending_handoffs WHERE task_id = ?1", [task_id])?;
        Ok(())
    }

    pub fn member_cooldown_set(&self, member_id: i64, until_ms: u64, reason: &str) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "INSERT INTO member_cooldowns (member_id, until_ms, reason) VALUES (?1, ?2, ?3)
             ON CONFLICT (member_id) DO UPDATE SET until_ms = excluded.until_ms, reason = excluded.reason",
            params![member_id, ms(until_ms), reason],
        )?;
        Ok(())
    }

    pub fn member_cooldown_active(&self, member_id: i64, now_ms: u64) -> Result<Option<MemberCooldown>, LedgerError> {
        self.one(
            "SELECT member_id, until_ms, reason FROM member_cooldowns WHERE member_id = ?1 AND until_ms > ?2",
            params![member_id, ms(now_ms)],
            |row| {
                Ok(Ok(MemberCooldown { member_id: row.get(0)?, until_ms: from_ms(row.get(1)?), reason: row.get(2)? }))
            },
        )
    }

    pub fn member_cooldown_clear(&self, member_id: i64) -> Result<(), LedgerError> {
        self.conn()?.execute("DELETE FROM member_cooldowns WHERE member_id = ?1", [member_id])?;
        Ok(())
    }

    pub fn run_grant_issue(
        &self,
        token: &str,
        member_id: i64,
        task_id: Option<i64>,
        run_gen: i64,
        now_ms: u64,
    ) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "INSERT INTO run_grants (token, member_id, task_id, run_gen, created_at_ms, revoked_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL)",
            params![token, member_id, task_id, run_gen, ms(now_ms)],
        )?;
        Ok(())
    }

    pub fn run_grant_lookup(&self, token: &str) -> Result<Option<RunGrant>, LedgerError> {
        self.one(
            "SELECT token, member_id, task_id, run_gen, created_at_ms, revoked_at_ms
             FROM run_grants WHERE token = ?1",
            [token],
            |row| {
                let revoked: Option<i64> = row.get(5)?;
                Ok(Ok(RunGrant {
                    token: row.get(0)?,
                    member_id: row.get(1)?,
                    task_id: row.get(2)?,
                    run_gen: row.get(3)?,
                    created_at_ms: from_ms(row.get(4)?),
                    revoked_at_ms: revoked.map(from_ms),
                }))
            },
        )
    }

    pub fn run_grant_revoke_for(&self, member_id: i64, task_id: Option<i64>, now_ms: u64) -> Result<(), LedgerError> {
        match task_id {
            Some(tid) => {
                self.conn()?.execute(
                    "UPDATE run_grants SET revoked_at_ms = ?3
                     WHERE member_id = ?1 AND task_id = ?2 AND revoked_at_ms IS NULL",
                    params![member_id, tid, ms(now_ms)],
                )?;
            }
            None => {
                self.conn()?.execute(
                    "UPDATE run_grants SET revoked_at_ms = ?2
                     WHERE member_id = ?1 AND task_id IS NULL AND revoked_at_ms IS NULL",
                    params![member_id, ms(now_ms)],
                )?;
            }
        }
        Ok(())
    }

    pub fn run_grant_revoke_token(&self, token: &str, now_ms: u64) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE run_grants SET revoked_at_ms = ?2 WHERE token = ?1 AND revoked_at_ms IS NULL",
            params![token, ms(now_ms)],
        )?;
        Ok(())
    }

    pub fn run_grant_revoke_all_for_member(&self, member_id: i64, now_ms: u64) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE run_grants SET revoked_at_ms = ?2 WHERE member_id = ?1 AND revoked_at_ms IS NULL",
            params![member_id, ms(now_ms)],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member<'a>(project_id: i64, name: &'a str, role: MemberRole, pass: &'a str) -> NewMember<'a> {
        NewMember {
            project_id,
            name,
            role,
            harness: "pi",
            model: None,
            effort: None,
            model_name: None,
            args: &[],
            pass,
            tier: None,
            roles: &[],
            backup_of: None,
        }
    }

    #[test]
    fn what_is_written_is_read_back_after_the_store_is_closed_and_opened() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("deep").join("board.sqlite3");
        {
            let ledger = Ledger::open(&path).unwrap();
            let project = ledger.project_add("demo", "Demo", "/work/demo", 10).unwrap();
            let args = vec!["--no-session".to_owned()];
            let mut worker = member(project.id, "w1", MemberRole::Worker, "pass-w1");
            worker.model = Some("small");
            worker.args = &args;
            let worker = ledger.member_add(&worker, 11).unwrap();
            let task = ledger.task_add(project.id, "Say hi", "Write hi.", 12).unwrap();
            ledger.task_set_assignee(task.id, Some(worker.id), 13).unwrap();
            ledger.task_set_state(task.id, TaskState::Queued, 13).unwrap();
        }
        let ledger = Ledger::open(&path).unwrap();
        let project = ledger.project_by_slug("demo").unwrap().unwrap();
        assert_eq!(project.dir, "/work/demo");
        let worker = ledger.member_by_pass("pass-w1").unwrap().unwrap();
        assert_eq!(worker.role, MemberRole::Worker);
        assert_eq!(worker.model.as_deref(), Some("small"));
        assert_eq!(worker.args, vec!["--no-session".to_owned()]);
        let task = ledger.open_task_of(worker.id).unwrap().unwrap();
        assert_eq!(task.state, TaskState::Queued);
    }

    #[test]
    fn a_member_holds_as_many_open_tasks_as_it_is_given_oldest_first() {
        let ledger = Ledger::in_memory().unwrap();
        let project = ledger.project_add("demo", "Demo", "/work/demo", 1).unwrap();
        let worker = ledger.member_add(&member(project.id, "w1", MemberRole::Worker, "pass-w"), 1).unwrap();
        let mut given = Vec::new();
        for (title, state) in [
            ("One", TaskState::Working),
            ("Two", TaskState::Queued),
            ("Three", TaskState::Done),
            ("Four", TaskState::Finished),
        ] {
            let task = ledger.task_add(project.id, title, "", 2).unwrap();
            ledger.task_set_assignee(task.id, Some(worker.id), 3).unwrap();
            ledger.task_set_state(task.id, state, 3).unwrap();
            given.push(task.id);
        }
        // Three open at once, each in a terminal of its own; the accepted one is not in hand.
        let open: Vec<i64> = ledger.open_tasks_of(worker.id).unwrap().iter().map(|task| task.id).collect();
        assert_eq!(open, given[..3]);
        assert_eq!(ledger.open_task_of(worker.id).unwrap().map(|task| task.id), Some(given[0]));
        // A member read from the store is no task's terminal: that is the call's to say.
        assert_eq!(ledger.member(worker.id).unwrap().unwrap().scope, None);
    }

    #[test]
    fn a_message_is_unread_until_its_member_reads_it() {
        let ledger = Ledger::in_memory().unwrap();
        let project = ledger.project_add("demo", "Demo", "/work/demo", 1).unwrap();
        let chief = ledger.member_add(&member(project.id, "chief", MemberRole::Chief, "pass-c"), 1).unwrap();
        let worker = ledger.member_add(&member(project.id, "w1", MemberRole::Worker, "pass-w"), 1).unwrap();
        let sent = ledger
            .message_add(
                &NewMessage {
                    project_id: project.id,
                    to: Party::Member(worker.id),
                    from: Party::Member(chief.id),
                    task_id: None,
                    kind: MessageKind::Note,
                    body: "hello",
                    reply_to: None,
                },
                5,
            )
            .unwrap();
        assert_eq!(ledger.members_with_unread().unwrap(), vec![worker.id]);
        assert_eq!(ledger.newest_unread(worker.id).unwrap(), Some(sent.id));
        assert_eq!(ledger.newest_unread(chief.id).unwrap(), None);
        assert_eq!(ledger.unread_for_member(worker.id).unwrap().len(), 1);

        ledger.mark_read(&[sent.id], 7).unwrap();
        assert!(ledger.unread_for_member(worker.id).unwrap().is_empty());
        assert!(ledger.members_with_unread().unwrap().is_empty());
        assert_eq!(ledger.newest_unread(worker.id).unwrap(), None);
        let read = ledger.message(sent.id).unwrap().unwrap();
        assert_eq!(read.read_at_ms, Some(7));
        assert_eq!(read.from, Party::Member(chief.id));

        // A message for the person is the person's to read, and owes no pane a pointer.
        ledger
            .message_add(
                &NewMessage {
                    project_id: project.id,
                    to: Party::Person,
                    from: Party::Board,
                    task_id: None,
                    kind: MessageKind::Note,
                    body: "for you",
                    reply_to: None,
                },
                8,
            )
            .unwrap();
        let mine = ledger.unread_for_person(project.id).unwrap();
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].from, Party::Board);
        assert!(ledger.members_with_unread().unwrap().is_empty());
    }

    #[test]
    fn a_change_of_several_writes_is_kept_whole_or_not_at_all() {
        let ledger = Ledger::in_memory().unwrap();
        let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();

        // The second write is made, and then the change fails: neither is kept.
        let failed: Result<(), LedgerError> = ledger.atomic(|| {
            let task = ledger.task_add(project.id, "One", "", 2)?;
            ledger.task_set_result(task.id, "half done", 3)?;
            assert_eq!(ledger.tasks(project.id)?.len(), 1, "seen from inside the change");
            Err(LedgerError::Unknown("it went wrong".to_owned()))
        });
        assert!(failed.is_err());
        assert!(ledger.tasks(project.id).unwrap().is_empty());

        // A change that ends well is kept, and so is one made inside it.
        let made: Result<Task, LedgerError> = ledger.atomic(|| {
            let task = ledger.task_add(project.id, "Two", "", 4)?;
            ledger.atomic(|| ledger.task_set_result(task.id, "done", 5))?;
            Ok(task)
        });
        let made = made.unwrap();
        let kept = ledger.task(made.id).unwrap().unwrap();
        assert_eq!(kept.result.as_deref(), Some("done"));

        // An inner change that fails takes the whole change with it.
        let failed: Result<(), LedgerError> = ledger.atomic(|| {
            ledger.task_add(project.id, "Three", "", 6)?;
            ledger.atomic(|| Err(LedgerError::Unknown("inside".to_owned())))
        });
        assert!(failed.is_err());
        assert_eq!(ledger.tasks(project.id).unwrap().len(), 1);
    }

    #[test]
    fn a_members_effort_and_its_models_listed_name_are_kept_and_changed_with_its_model() {
        let ledger = Ledger::in_memory().unwrap();
        let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
        // Devin's launch id holds the effort; the name its list gives the model does not.
        let added = ledger
            .member_add(
                &NewMember {
                    model: Some("swe-2-low"),
                    effort: Some("low"),
                    model_name: Some("swe-2"),
                    harness: "devin",
                    ..member(project.id, "w1", MemberRole::Worker, "pass-w1")
                },
                1,
            )
            .unwrap();
        assert_eq!((added.effort.as_deref(), added.model_name.as_deref()), (Some("low"), Some("swe-2")));
        let read = ledger.member(added.id).unwrap().unwrap();
        assert_eq!(read, added);
        ledger.member_change(added.id, "codex", Some("gpt-5.6-luna"), Some("high"), Some("gpt-5.6-luna"), &[]).unwrap();
        let changed = ledger.member(added.id).unwrap().unwrap();
        assert_eq!(
            (
                changed.harness.as_str(),
                changed.model.as_deref(),
                changed.effort.as_deref(),
                changed.model_name.as_deref()
            ),
            ("codex", Some("gpt-5.6-luna"), Some("high"), Some("gpt-5.6-luna"))
        );
        // A member of the harness's own model and effort keeps none.
        ledger.member_change(added.id, "pi", None, None, None, &[]).unwrap();
        let plain = ledger.member(added.id).unwrap().unwrap();
        assert_eq!((plain.model, plain.effort, plain.model_name), (None, None, None));
    }

    #[test]
    fn the_store_itself_takes_a_second_open_task_of_a_worker_beside_the_first() {
        let ledger = Ledger::in_memory().unwrap();
        let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
        let worker = ledger
            .member_add(
                &NewMember {
                    project_id: project.id,
                    name: "w1",
                    role: MemberRole::Worker,
                    harness: "pi",
                    model: None,
                    effort: None,
                    model_name: None,
                    args: &[],
                    pass: "pass-w1",
                    tier: None,
                    roles: &[],
                    backup_of: None,
                },
                1,
            )
            .unwrap();
        let first = ledger.task_add(project.id, "One", "", 2).unwrap();
        let second = ledger.task_add(project.id, "Two", "", 2).unwrap();
        ledger.task_set_assignee(first.id, Some(worker.id), 3).unwrap();
        ledger.task_set_state(first.id, TaskState::Queued, 3).unwrap();

        // A store of layout 27 said one at a time; this one holds both, each in hand.
        ledger.task_set_assignee(second.id, Some(worker.id), 4).unwrap();
        ledger.task_set_state(second.id, TaskState::Queued, 4).unwrap();
        let open: Vec<i64> = ledger.open_tasks_of(worker.id).unwrap().iter().map(|task| task.id).collect();
        assert_eq!(open, [first.id, second.id]);

        // The first accepted, the second is still in hand.
        ledger.task_set_state(first.id, TaskState::Finished, 5).unwrap();
        assert_eq!(ledger.open_task_of(worker.id).unwrap().map(|task| task.id), Some(second.id));
    }

    #[test]
    fn a_project_keeps_its_short_name_and_folder_when_it_is_renamed_and_described() {
        let tmp = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(&tmp.path().join("board.sqlite3")).unwrap();
        let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
        assert_eq!(project.description, None);

        ledger.project_rename(project.id, "The demo").unwrap();
        ledger.project_describe(project.id, Some("what it is for")).unwrap();
        let now = ledger.project(project.id).unwrap().unwrap();
        assert_eq!(
            now,
            Project { name: "The demo".to_owned(), description: Some("what it is for".to_owned()), ..project.clone() }
        );
        // Found by its short name as before, and listed with what it has now.
        assert_eq!(ledger.project_by_slug("demo").unwrap(), Some(now.clone()));
        assert_eq!(ledger.projects().unwrap(), vec![now]);

        // No description takes it away.
        ledger.project_describe(project.id, None).unwrap();
        assert_eq!(ledger.project(project.id).unwrap().unwrap().description, None);
    }

    #[test]
    fn a_member_that_is_changed_keeps_its_name_its_role_and_its_pass() {
        let tmp = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(&tmp.path().join("board.sqlite3")).unwrap();
        let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
        let member = ledger
            .member_add(
                &NewMember {
                    project_id: project.id,
                    name: "w1",
                    role: MemberRole::Worker,
                    harness: "codex",
                    model: Some("small"),
                    effort: None,
                    model_name: None,
                    args: &["-a".to_owned(), "never".to_owned()],
                    pass: "s-1",
                    tier: None,
                    roles: &[],
                    backup_of: None,
                },
                1,
            )
            .unwrap();
        ledger
            .member_change(member.id, "claude", None, None, None, &["--permission-mode".to_owned(), "x y".to_owned()])
            .unwrap();
        assert_eq!(
            ledger.member(member.id).unwrap(),
            Some(Member {
                harness: "claude".to_owned(),
                model: None,
                args: vec!["--permission-mode".to_owned(), "x y".to_owned()],
                ..member
            })
        );
    }

    #[test]
    fn a_row_written_after_its_terminal_was_marked_ended_by_a_host_is_marked_too() {
        // From the look at the rule (T-80, its owner's list): a write that was under way
        // while a stop marked the terminal left one row of it unmarked, and the next start
        // ended that process as left by a terminal no host had dealt with.
        let store = Ledger::in_memory().unwrap();
        let project = store.project_add("demo", "Demo", "/demo", 1).unwrap();
        let w1 = store.member_add(&member(project.id, "w1", MemberRole::Worker, "pass-w1"), 1).unwrap().id;
        let row = |unique: u64, terminal: u64| SeenProcess {
            boot: "boot".to_owned(),
            pid: 100 + u32::try_from(unique).unwrap(),
            unique,
            version: 1,
            closed: Closed::No,
            terminal,
        };
        store.member_process_seen(w1, &row(1, 7)).unwrap();
        store.member_processes_closed(w1, 7).unwrap();
        // Written after the mark, for the same terminal: marked; for another: not.
        store.member_process_seen(w1, &row(2, 7)).unwrap();
        store.member_process_seen(w1, &row(3, 8)).unwrap();
        let closed =
            |unique: u64| store.member_processes(w1).unwrap().into_iter().find(|r| r.unique == unique).unwrap().closed;
        assert_eq!(closed(1), Closed::ByAHost);
        assert_eq!(closed(2), Closed::ByAHost);
        assert_eq!(closed(3), Closed::No);
    }

    #[test]
    fn a_store_of_an_earlier_layout_is_not_opened_and_says_what_to_do() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        drop(Ledger::open(&path).unwrap());
        Connection::open(&path).unwrap().pragma_update(None, "user_version", 17).unwrap();
        let refused = Ledger::open(&path).err().expect("an earlier layout was opened");
        assert!(matches!(refused, LedgerError::Older { found: 17, known: SCHEMA_VERSION }));
        assert!(refused.to_string().contains("move it away and a new one is made"), "{refused}");
    }

    /// A store made new at a kept layout, with a project, a member and two tasks waiting in
    /// line for it (the later-written one first in line), as that layout wrote them.
    fn a_store_of_layout(path: &std::path::Path, version: i64) {
        a_store_of_layout_file(path, version, &version.to_string());
    }

    /// As [`a_store_of_layout`], from the kept layout file `layouts/<file>.sql`.
    fn a_store_of_layout_file(path: &std::path::Path, version: i64, file: &str) {
        let layout = std::fs::read_to_string(format!("{}/layouts/{file}.sql", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(&format!("BEGIN; {layout} PRAGMA user_version = {version}; COMMIT;")).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, slug, name, dir, created_at_ms) VALUES (1, 'kept', 'Kept', '/work/kept', 1);
             INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms) VALUES (1, 1, 'w1', 'worker', 'pi', '[]', 'p-1', 1);
             INSERT INTO tasks (id, project_id, title, brief, state, assignee, created_at_ms, updated_at_ms) VALUES
               (1, 1, 'In hand', '', 'working', 1, 1, 1),
               (2, 1, 'Written first', '', 'lined', 1, 2, 2),
               (3, 1, 'Written second', '', 'lined', 1, 3, 3);
             INSERT INTO messages (project_id, to_member, task_id, kind, body, created_at_ms) VALUES (1, 1, 1, 'task', 'T-1: In hand', 1);",
        )
        .unwrap();
    }

    /// The tables, their columns and the indexes of a store, as SQLite describes them.
    fn layout_of(conn: &Connection) -> Vec<String> {
        let mut said = Vec::new();
        let names: Vec<(String, String)> = conn
            .prepare("SELECT type, name FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        for (kind, name) in names {
            if kind == "table" {
                let columns: Vec<String> = conn
                    .prepare(&format!("PRAGMA table_info({name})"))
                    .unwrap()
                    .query_map([], |row| {
                        Ok(format!(
                            "{}:{}:{}:{:?}:{}",
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, i64>(3)?,
                            row.get::<_, Option<String>>(4)?,
                            row.get::<_, i64>(5)?
                        ))
                    })
                    .unwrap()
                    .map(Result::unwrap)
                    .collect();
                said.push(format!("table {name} {}", columns.join(" ")));
            } else {
                let sql: Option<String> =
                    conn.query_row("SELECT sql FROM sqlite_master WHERE name = ?1", [&name], |row| row.get(0)).unwrap();
                said.push(format!(
                    "{kind} {name} {}",
                    sql.unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ")
                ));
            }
        }
        said
    }

    #[test]
    fn a_store_of_a_kept_layout_is_brought_up_whole_and_a_copy_of_it_is_kept_beside_it() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        a_store_of_layout(&path, 21);
        let store = Ledger::open(&path).unwrap();
        // What it held is there, read as this layout reads it.
        assert_eq!(store.projects().unwrap().len(), 1);
        assert_eq!(store.members(1).unwrap()[0].name, "w1");
        // A worker of a layout that had no tiers is a standard one.
        assert_eq!(store.members(1).unwrap()[0].tier, Some(Tier::Standard));
        assert_eq!(store.open_task_of(1).unwrap().map(|t| t.id), Some(1));
        assert_eq!(store.unread_for_member(1).unwrap().len(), 1);
        // Tasks that were in line keep the order they had: the store then knew only the
        // order they were written in.
        assert_eq!(store.next_in_line(1).unwrap().map(|t| t.id), Some(2));
        drop(store);
        // A copy of the store as it was, beside it, untouched.
        let kept = tmp.path().join("board.sqlite3.layout-21");
        let old = Connection::open(&kept).unwrap();
        assert_eq!(old.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), 21);
        assert_eq!(old.query_row("SELECT COUNT(*) FROM tasks", [], |row| row.get::<_, i64>(0)).unwrap(), 3);
        // Opened again, it is the current layout, and nothing is brought up or copied twice.
        let again = Connection::open(&path).unwrap();
        assert_eq!(again.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), SCHEMA_VERSION);
        drop(again);
        drop(Ledger::open(&path).unwrap());
    }

    /// A board made by the build before this one is of layout 27, whose store says a member holds
    /// one task at a time: brought up, it takes a worker's second open task beside the first.
    #[test]
    fn a_store_of_layout_27_brought_up_takes_a_workers_second_open_task_beside_the_first() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        a_store_of_layout(&path, 27);
        // As layout 27 had it: w1 holds T-1, and the store itself refuses it another.
        let old = Connection::open(&path).unwrap();
        old.execute_batch("UPDATE tasks SET state = 'backlog', assignee = NULL WHERE id IN (2, 3);").unwrap();
        assert!(old.execute_batch("UPDATE tasks SET state = 'queued', assignee = 1 WHERE id = 2;").is_err());
        drop(old);
        let store = Ledger::open(&path).unwrap();
        store.task_set_assignee(2, Some(1), 5).unwrap();
        store.task_set_state(2, TaskState::Queued, 5).unwrap();
        let open: Vec<i64> = store.open_tasks_of(1).unwrap().iter().map(|task| task.id).collect();
        assert_eq!(open, [1, 2]);
        assert!(tmp.path().join("board.sqlite3.layout-27").exists(), "a copy of it as it was");
    }

    /// The owner's installed build is of layout 28, where several members may share a role and
    /// tier: brought up, every member keeps who it is and gets its role as its list of roles,
    /// none is a backup or has left, two that share a slot are both there, and its tasks and
    /// messages are as they were.
    #[test]
    fn a_store_of_layout_28_brought_up_keeps_its_team_and_two_members_of_one_slot_as_they_were() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        a_store_of_layout(&path, 28);
        let old = Connection::open(&path).unwrap();
        old.execute_batch(
            "UPDATE members SET tier = 'standard' WHERE id = 1;
             INSERT INTO members (id, project_id, name, role, harness, model, args, pass, created_at_ms, tier, effort, model_name)
               VALUES (2, 1, 'w2', 'worker', 'codex', 'gpt-x', '[]', 'p-2', 2, 'standard', 'high', 'gpt-x'),
                      (3, 1, 'lead1', 'lead', 'pi', NULL, '[]', 'p-3', 3, NULL, NULL, NULL),
                      (4, 1, 'r1', 'reviewer', 'pi', NULL, '[\"--x\"]', 'p-4', 4, 'complex', NULL, NULL);
             INSERT INTO tasks (id, project_id, title, brief, state, assignee, created_at_ms, updated_at_ms, given_by, route_role, route_tier, first_given_to)
               VALUES (4, 1, 'By tier', 'As said.', 'queued', 2, 4, 4, 3, 'worker', 'standard', 2),
                      (5, 1, 'Waits', '', 'lined', NULL, 5, 5, 3, 'reviewer', 'light', 0);
             INSERT INTO messages (project_id, to_member, from_member, task_id, kind, body, created_at_ms) VALUES (1, 2, 3, 4, 'task', 'T-4: By tier', 4);",
        )
        .unwrap();
        drop(old);
        let store = Ledger::open(&path).unwrap();
        let members = store.members(1).unwrap();
        let shown: Vec<String> = members
            .iter()
            .map(|m| format!("{} {:?} {:?} {:?} {:?}", m.name, m.role, m.roles, m.tier, m.backup_of))
            .collect();
        assert_eq!(
            shown,
            [
                "w1 Worker [Worker] Some(Standard) None",
                "w2 Worker [Worker] Some(Standard) None",
                "lead1 Lead [Lead] None None",
                "r1 Reviewer [Reviewer] Some(Complex) None",
            ]
        );
        assert!(members.iter().all(|m| !m.left), "nobody has left");
        let w2 = &members[1];
        assert_eq!(
            (w2.harness.as_str(), w2.model.as_deref(), w2.effort.as_deref(), w2.pass.as_str()),
            ("codex", Some("gpt-x"), Some("high"), "p-2")
        );
        assert_eq!(members[3].args, ["--x"]);
        // Its tasks as they were: the one given by tier to w2, the one waiting for a light reviewer.
        let by_tier = store.task(4).unwrap().unwrap();
        assert_eq!(
            (by_tier.state, by_tier.assignee, by_tier.given_by, by_tier.first_given_to),
            (TaskState::Queued, Some(2), Some(3), Some(2))
        );
        assert_eq!(by_tier.route, Some(Route { role: MemberRole::Worker, tier: Tier::Standard, asked: None }));
        let waits = store.task(5).unwrap().unwrap();
        assert_eq!(
            (waits.state, waits.assignee, waits.route.map(|r| (r.role, r.tier))),
            (TaskState::Lined, None, Some((MemberRole::Reviewer, Tier::Light)))
        );
        assert_eq!(store.unread_for_member(2).unwrap().iter().map(|m| m.task_id).collect::<Vec<_>>(), [Some(4)]);
        assert_eq!(store.tasks(1).unwrap().len(), 5);
        assert!(tmp.path().join("board.sqlite3.layout-28").exists(), "a copy of it as it was");
    }

    #[test]
    fn every_kept_layout_brought_up_is_the_layout_a_new_store_has() {
        let tmp = tempfile::tempdir().unwrap();
        let fresh = Ledger::in_memory().unwrap();
        let want = layout_of(&fresh.conn().unwrap());
        assert_eq!(
            UPGRADES.len(),
            usize::try_from(SCHEMA_VERSION - KEPT_FROM).unwrap(),
            "one upgrade a layout since the first kept"
        );
        for version in KEPT_FROM..SCHEMA_VERSION {
            let path = tmp.path().join(format!("board-{version}.sqlite3"));
            a_store_of_layout(&path, version);
            let store = Ledger::open(&path).unwrap();
            assert_eq!(layout_of(&store.conn().unwrap()), want, "layout {version} brought up");
        }
        // Layout 26 as its second build made it.
        let path = tmp.path().join("board-26-e930be0.sqlite3");
        a_store_of_layout_file(&path, 26, "26-e930be0");
        let store = Ledger::open(&path).unwrap();
        assert_eq!(layout_of(&store.conn().unwrap()), want, "layout 26 of e930be0 brought up");
    }

    /// A store of either build of layout 26, with messages of every kind it could hold: none
    /// needed approval, one approved, one waiting for approval, one declined, and (the second
    /// build) a hand-over a later Switch replaced. Brought up, each is there as it was written;
    /// what waited is brought, what was declined or replaced is kept and never brought.
    #[test]
    fn a_store_of_either_build_of_layout_26_is_brought_up_with_its_messages_intact() {
        for (file, replaced) in [("26", false), ("26-e930be0", true)] {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("board.sqlite3");
            a_store_of_layout_file(&path, 26, file);
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms) VALUES (2, 1, 'lead1', 'lead', 'pi', '[]', 'p-2', 1);
                 INSERT INTO messages (project_id, to_member, from_member, task_id, kind, body, created_at_ms, approval) VALUES
                   (1, 2, NULL, NULL, 'note', 'From the person.', 2, 0),
                   (1, 1, 2, 1, 'task', 'Approved, and brought.', 3, 2),
                   (1, 1, 2, 2, 'task', 'Waiting for approval.', 4, 1),
                   (1, 1, 2, 3, 'task', 'Declined.', 5, 3);",
            )
            .unwrap();
            if replaced {
                conn.execute_batch(
                    "INSERT INTO messages (project_id, to_member, from_board, kind, body, created_at_ms, superseded) VALUES
                       (1, 2, 1, 'handover', 'A hand-over replaced.', 6, 1);",
                )
                .unwrap();
            }
            let before: Vec<(i64, String)> = conn
                .prepare("SELECT id, body FROM messages ORDER BY id")
                .unwrap()
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            drop(conn);
            let store = Ledger::open(&path).unwrap();
            let after: Vec<Message> = store.messages_of(1).unwrap();
            assert_eq!(after.iter().map(|m| (m.id, m.body.clone())).collect::<Vec<_>>(), before, "{file}");
            let withheld = |body: &str| after.iter().find(|m| m.body == body).unwrap().withheld;
            assert_eq!(withheld("Approved, and brought."), None, "{file}");
            assert_eq!(withheld("Waiting for approval."), None, "{file}");
            assert_eq!(withheld("Declined."), Some(Withheld::Declined), "{file}");
            if replaced {
                assert_eq!(withheld("A hand-over replaced."), Some(Withheld::Replaced));
            }
            // What waited is now brought to its member; what was declined is not.
            let unread: Vec<String> = store.unread_for_member(1).unwrap().into_iter().map(|m| m.body).collect();
            assert!(
                unread.contains(&"Waiting for approval.".to_owned()) && !unread.contains(&"Declined.".to_owned()),
                "{file}: {unread:?}"
            );
            assert!(tmp.path().join("board.sqlite3.layout-26").exists(), "{file}: a copy of it as it was");
        }
    }

    #[test]
    fn a_store_from_a_newer_consensflow_is_not_opened() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        drop(Ledger::open(&path).unwrap());
        Connection::open(&path).unwrap().pragma_update(None, "user_version", 99).unwrap();
        assert!(matches!(Ledger::open(&path), Err(LedgerError::Newer { found: 99, .. })));
    }

    fn said(who: Sayer, text: &str, at_ms: Option<u64>) -> SaidLine {
        SaidLine { who, text: text.to_owned(), at_ms }
    }

    /// A store with a lead, and a copy of its conversation `c1` on pi.
    fn a_lead() -> (Ledger, i64) {
        let ledger = Ledger::in_memory().unwrap();
        let project = ledger.project_add("demo", "Demo", "/work/demo", 1).unwrap();
        let lead = ledger.member_add(&member(project.id, "lead1", MemberRole::Lead, "pass-l"), 1).unwrap();
        (ledger, lead.id)
    }

    fn copy<'a>(
        member_id: i64,
        lines: Option<&'a [SaidLine]>,
        from_start: bool,
        missing: Option<&'a str>,
    ) -> SaidCopy<'a> {
        SaidCopy { member_id, harness: "pi", conversation: "c1", lines, from_start, missing }
    }

    fn words(ledger: &Ledger, member_id: i64) -> Vec<String> {
        ledger
            .said_of(member_id)
            .unwrap()
            .iter()
            .flat_map(|one| one.lines.iter().map(|line| line.text.clone()))
            .collect()
    }

    #[test]
    fn a_conversation_copied_again_keeps_each_line_once_a_line_said_twice_twice_and_a_reply_that_grew_grown() {
        let (ledger, lead) = a_lead();
        let first = [
            said(Sayer::Person, "Shall we call it quill?", None),
            said(Sayer::Agent, "Yes", None),
            said(Sayer::Person, "yes", None),
            said(Sayer::Person, "yes", None),
            said(Sayer::Agent, "Quill it is, with", Some(5)),
        ];
        assert_eq!(ledger.said_copy(&copy(lead, Some(&first), true, None), 10).unwrap(), 5);
        assert_eq!(
            ledger.said_copy(&copy(lead, Some(&first), true, None), 11).unwrap(),
            0,
            "nothing new, nothing doubled"
        );
        let mut grown = first.to_vec();
        grown[4].text = "Quill it is, with tests first.".to_owned();
        grown.push(said(Sayer::Person, "Good.", Some(6)));
        assert_eq!(ledger.said_copy(&copy(lead, Some(&grown), true, None), 12).unwrap(), 2);
        assert_eq!(
            words(&ledger, lead),
            ["Shall we call it quill?", "Yes", "yes", "yes", "Quill it is, with tests first.", "Good."]
        );
        let kept = ledger.said_of(lead).unwrap();
        assert_eq!((kept.len(), kept[0].copied_at_ms, kept[0].missing.as_deref()), (1, Some(12), None));
        assert_eq!(kept[0].lines[5].who, Sayer::Person);
    }

    #[test]
    fn a_record_rewritten_or_shortened_keeps_what_was_copied_of_it_and_adds_what_it_says_now_after() {
        let (ledger, lead) = a_lead();
        let first = [said(Sayer::Person, "We decided: Postgres.", Some(1)), said(Sayer::Agent, "Noted.", Some(2))];
        ledger.said_copy(&copy(lead, Some(&first), true, None), 10).unwrap();
        // The harness rewrote its record (a conversation taken up again): a different second line.
        let rewritten = [
            said(Sayer::Person, "We decided: Postgres.", Some(1)),
            said(Sayer::Summary, "The person chose Postgres.", Some(3)),
        ];
        assert_eq!(ledger.said_copy(&copy(lead, Some(&rewritten), true, None), 11).unwrap(), 1);
        assert_eq!(words(&ledger, lead), ["We decided: Postgres.", "Noted.", "The person chose Postgres."]);
        // Shortened to its first line: nothing is lost, and a line at a freed place is new.
        ledger.said_copy(&copy(lead, Some(&rewritten[..1]), true, None), 12).unwrap();
        let after = [said(Sayer::Person, "We decided: Postgres.", Some(1)), said(Sayer::Agent, "Again.", Some(4))];
        assert_eq!(ledger.said_copy(&copy(lead, Some(&after), true, None), 13).unwrap(), 1);
        assert_eq!(words(&ledger, lead), ["We decided: Postgres.", "Noted.", "The person chose Postgres.", "Again."]);
    }

    /// The agent's tool calls and its reasoning are kept as such, an unreadable reasoning with
    /// no words; a line whose kind a later build added is read past by this one.
    #[test]
    fn a_tool_call_and_reasoning_are_kept_as_such_and_a_kind_unknown_here_is_read_past() {
        let (ledger, lead) = a_lead();
        let lines = [
            said(Sayer::Person, "Read the notes.", Some(1)),
            said(Sayer::Reasoning, "", Some(2)),
            said(Sayer::Reasoning, "Read them first.", Some(3)),
            said(Sayer::Tool, "Read file_path: notes.txt", Some(4)),
            said(Sayer::Agent, "Read.", Some(5)),
        ];
        assert_eq!(ledger.said_copy(&copy(lead, Some(&lines), true, None), 10).unwrap(), 5);
        assert_eq!(ledger.said_of(lead).unwrap()[0].lines, lines);
        assert_eq!(ledger.said_copy(&copy(lead, Some(&lines), true, None), 11).unwrap(), 0);
        ledger
            .conn()
            .unwrap()
            .execute(
                "INSERT INTO said (member_id, harness, conversation, place, who, text, at_ms, copied_at_ms)
                 VALUES (?1, 'pi', 'c1', 5, 'a-later-kind', 'x', 6, 12)",
                [lead],
            )
            .unwrap();
        assert_eq!(ledger.said_of(lead).unwrap()[0].lines, lines);
    }

    /// A harness that rewrites one reply in place (Muse Code keeps a message's latest words at
    /// its first place), or puts a line in before others: the old words are kept once, and the
    /// lines after it, the same, are not kept twice.
    #[test]
    fn a_reply_rewritten_in_the_middle_keeps_its_old_words_once_and_the_lines_after_it_once() {
        let (ledger, lead) = a_lead();
        let first = [
            said(Sayer::Person, "Pick a name.", Some(1)),
            said(Sayer::Agent, "Quill, I think.", Some(2)),
            said(Sayer::Person, "Agreed.", Some(3)),
            said(Sayer::Agent, "Done.", Some(4)),
        ];
        ledger.said_copy(&copy(lead, Some(&first), true, None), 10).unwrap();
        let mut rewritten = first.clone();
        rewritten[1] = said(Sayer::Agent, "Plume.", Some(5));
        assert_eq!(ledger.said_copy(&copy(lead, Some(&rewritten), true, None), 11).unwrap(), 1);
        assert_eq!(words(&ledger, lead), ["Pick a name.", "Quill, I think.", "Agreed.", "Done.", "Plume."]);
        // Copied again, nothing changes; a line put in before the others moves them, and they
        // are still kept once.
        assert_eq!(ledger.said_copy(&copy(lead, Some(&rewritten), true, None), 12).unwrap(), 0);
        let mut put_in = rewritten.to_vec();
        put_in.insert(1, said(Sayer::Summary, "The person wants a name.", Some(6)));
        assert_eq!(ledger.said_copy(&copy(lead, Some(&put_in), true, None), 13).unwrap(), 1);
        assert_eq!(
            words(&ledger, lead),
            ["Pick a name.", "Quill, I think.", "Agreed.", "Done.", "Plume.", "The person wants a name."]
        );
        assert_eq!(ledger.said_copy(&copy(lead, Some(&put_in), true, None), 14).unwrap(), 0);
    }

    #[test]
    fn a_record_read_only_at_its_end_adds_the_lines_not_kept_yet_and_says_what_is_missing() {
        let (ledger, lead) = a_lead();
        let start = [said(Sayer::Person, "First.", Some(1)), said(Sayer::Agent, "One.", Some(2))];
        ledger.said_copy(&copy(lead, Some(&start), true, None), 10).unwrap();
        let end = [said(Sayer::Agent, "One.", Some(2)), said(Sayer::Person, "Then.", Some(3))];
        let why = "its record is larger than 64 MiB: only its last 64 MiB was read";
        assert_eq!(ledger.said_copy(&copy(lead, Some(&end), false, Some(why)), 11).unwrap(), 1);
        assert_eq!(words(&ledger, lead), ["First.", "One.", "Then."]);
        assert_eq!(ledger.said_of(lead).unwrap()[0].missing.as_deref(), Some(why));
    }

    #[test]
    fn a_record_that_cannot_be_read_leaves_what_was_copied_and_says_why() {
        let (ledger, lead) = a_lead();
        let lines = [said(Sayer::Person, "Keep this.", Some(1))];
        ledger.said_copy(&copy(lead, Some(&lines), true, None), 10).unwrap();
        let why = "its record was not found under /home/me/.pi/agent/sessions";
        assert_eq!(ledger.said_copy(&copy(lead, None, true, Some(why)), 11).unwrap(), 0);
        let kept = ledger.said_of(lead).unwrap();
        assert_eq!(
            (words(&ledger, lead), kept[0].missing.as_deref(), kept[0].copied_at_ms),
            (vec!["Keep this.".to_owned()], Some(why), Some(11))
        );
        // A conversation of which nothing could ever be read is there, with why.
        let never = SaidCopy {
            conversation: "c2",
            lines: None,
            missing: Some("no record of devin's is read"),
            ..copy(lead, None, true, None)
        };
        ledger.said_copy(&never, 12).unwrap();
        let both = ledger.said_of(lead).unwrap();
        assert_eq!(
            both.iter().map(|one| (one.conversation.as_str(), one.lines.len())).collect::<Vec<_>>(),
            [("c1", 1), ("c2", 0)]
        );
    }

    /// The owner's next build brings his board up from layout 29: what was said starts empty, and
    /// is copied from then on.
    #[test]
    fn a_store_of_layout_29_brought_up_keeps_its_team_and_copies_what_its_coordinators_say() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        a_store_of_layout(&path, 29);
        let store = Ledger::open(&path).unwrap();
        assert_eq!(store.members(1).unwrap()[0].name, "w1");
        assert_eq!(store.said_of(1).unwrap(), []);
        let lines = [said(Sayer::Person, "Decided.", Some(1))];
        assert_eq!(store.said_copy(&copy(1, Some(&lines), true, None), 2).unwrap(), 1);
        assert!(tmp.path().join("board.sqlite3.layout-29").exists(), "a copy of it as it was");
    }

    #[test]
    fn nested_atomic_uses_savepoints_so_inner_errors_do_not_leak_writes() {
        let store = Ledger::in_memory().unwrap();
        let p = store.project_add("demo", "Demo", "/work/demo", 1).unwrap();
        store
            .atomic(|| -> Result<(), LedgerError> {
                store.project_rename(p.id, "Outer").unwrap();
                let inner: Result<(), LedgerError> = store.atomic(|| {
                    store.project_rename(p.id, "InnerShouldRollback").unwrap();
                    Err(LedgerError::Unknown("abort inner".into()))
                });
                assert!(inner.is_err());
                Ok(())
            })
            .unwrap();
        assert_eq!(store.project(p.id).unwrap().unwrap().name, "Outer");
    }

    #[test]
    fn layout_31_tables_and_pragmas_work() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        a_store_of_layout(&path, 30);
        let store = Ledger::open(&path).unwrap();
        assert!(tmp.path().join("board.sqlite3.layout-30").exists());
        assert!(!tmp.path().join("board.sqlite3.layout-30.tmp").exists());
        let timeout: i64 = store.conn().unwrap().query_row("PRAGMA busy_timeout", [], |r| r.get(0)).unwrap();
        assert_eq!(timeout, 5000);

        // Run grants
        store.run_grant_issue("g-1", 1, Some(1), 1, 100).unwrap();
        let g = store.run_grant_lookup("g-1").unwrap().unwrap();
        assert_eq!((g.member_id, g.task_id, g.run_gen, g.revoked_at_ms), (1, Some(1), 1, None));
        store.run_grant_revoke_for(1, Some(1), 200).unwrap();
        assert_eq!(store.run_grant_lookup("g-1").unwrap().unwrap().revoked_at_ms, Some(200));

        // Operation receipts
        store.operation_receipt_put("person", "op-1", "sha256:abc", r#"{"ok":true}"#, 100).unwrap();
        let rec = store.operation_receipt_get("person", "op-1").unwrap().unwrap();
        assert_eq!(rec.request_digest, "sha256:abc");

        // Pending handoffs
        store.pending_handoff_set(1, 1, 1, "quota", 100).unwrap();
        assert_eq!(store.pending_handoff_get(1).unwrap().unwrap().why, "quota");
        store.pending_handoff_clear(1).unwrap();
        assert!(store.pending_handoff_get(1).unwrap().is_none());

        // Cooldowns
        store.member_cooldown_set(1, 500, "quota").unwrap();
        assert!(store.member_cooldown_active(1, 400).unwrap().is_some());
        assert!(store.member_cooldown_active(1, 500).unwrap().is_none());
        store.member_cooldown_clear(1).unwrap();

        // Parent feature & dependencies
        store.task_set_parent_feature(2, Some(1)).unwrap();
        assert_eq!(store.task(2).unwrap().unwrap().parent_feature_id, Some(1));
        store.task_dependencies_add(3, &[1, 2]).unwrap();
        assert_eq!(store.task_dependencies_of(3).unwrap(), [1, 2]);
        assert_eq!(store.task_dependents_of(1).unwrap(), [3]);
        assert_eq!(store.task_dependencies_unfinished(3).unwrap(), [1, 2]);

        // Read-only health inspection
        let health = inspect_readonly(&path).unwrap();
        assert_eq!(health.schema_version, SCHEMA_VERSION);
        assert!(health.integrity_ok);
        assert_eq!(health.projects_count, 1);
    }
}
