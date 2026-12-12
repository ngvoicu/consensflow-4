//! SQLite schema DDL, layout constants, row decoders, and column helpers (`ARCH-25`).

use cf_proto::{MemberRole, MessageKind, TaskState, Tier, Withheld};
use rusqlite::Row;

use crate::{Check, LedgerError, Member, Message, Party, Project, Route, Task};

/// The store's layout as this code reads and writes it, made whole when the store is new.
pub const SCHEMA_VERSION: i64 = 38;

/// The first layout a store is brought up from (the owner, 2026-12-01: "preserve the previous
/// board layout before asking me to put a real project on it"). A store of it or of a later
/// one is brought up in-place to [`SCHEMA_VERSION`] by [`UPGRADES`], inside one transaction;
/// one of an earlier layout of this alpha is refused. Each kept layout is in `layouts/`, as it
/// was made new, never changed: a test brings each up and compares it with a new store.
pub(crate) const KEPT_FROM: i64 = 21;

/// What brings a store from one layout to the next: the first from [`KEPT_FROM`].
pub(crate) const UPGRADES: &[&str] = &[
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
    include_str!("../upgrades/32.sql"),
    include_str!("../upgrades/33.sql"),
    include_str!("../upgrades/34.sql"),
    include_str!("../upgrades/35.sql"),
    include_str!("../upgrades/36.sql"),
    include_str!("../upgrades/37.sql"),
    include_str!("../upgrades/38.sql"),
];

pub(crate) const SCHEMA: &str = "
-- A project: a folder the person added. Its short name names it to cf4 and never changes;
-- its name and description are the person's own, to show it by.
CREATE TABLE projects (
    id            INTEGER PRIMARY KEY,
    slug          TEXT NOT NULL UNIQUE,
    name          TEXT NOT NULL,
    dir           TEXT NOT NULL UNIQUE,
    created_at_ms INTEGER NOT NULL,
    description   TEXT,
    specs_on      INTEGER CHECK (specs_on IS NULL OR specs_on IN (0, 1)),
    specs_folder  TEXT,
    specs_variant TEXT CHECK (specs_variant IS NULL OR specs_variant IN ('core', 'core-html', 'tdd', 'tdd-html'))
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
    parent_feature_id INTEGER REFERENCES tasks(id),
    continue_from_task_id INTEGER REFERENCES tasks(id)
);
-- A message. To and from a member, or the person where none is named; from the board where
-- from_board is set. read_at_ms is the receipt: the member's own read. said_unreached:
-- somebody was told it did not get to its member, and is told when it is read after all.
-- withheld: kept, and never brought: 1 a Switch's hand-over that a later Switch replaced before
-- it was read; 2 declined by the person, when the board still had human approval (layout 26 and
-- before). 4: a question about a task deleted since, closed with it: never brought nor answered
-- again. 3: a Counsel's draft to the Chief, waiting for the person's approval. revision: how many
-- times its Counsel wrote such a draft again, in place; the person approves the revision reviewed.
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
    withheld       INTEGER NOT NULL DEFAULT 0,
    revision       INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0)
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
    cut         INTEGER NOT NULL DEFAULT 0,
    task_id     INTEGER REFERENCES tasks(id)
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
-- skip_history: no hand-over is written to the new conversation (its earlier one is still kept).
CREATE TABLE switches (
    member_id    INTEGER PRIMARY KEY REFERENCES members(id) ON DELETE CASCADE,
    harness      TEXT NOT NULL,
    model        TEXT,
    effort       TEXT,
    model_name   TEXT,
    asked_at_ms  INTEGER NOT NULL,
    swap         INTEGER NOT NULL DEFAULT 0 CHECK (swap IN (0, 1)),
    why          TEXT,
    skip_history INTEGER NOT NULL DEFAULT 0 CHECK (skip_history IN (0, 1))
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
-- summary. text: as the record says it (a build before BFR-09 kept what looked like a
-- credential's value as [masked]; healed where the record still says it). In the order it was
-- first copied (id).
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
CREATE INDEX tasks_by_parent_feature ON tasks (parent_feature_id);
CREATE INDEX tasks_by_continue_from ON tasks (continue_from_task_id);
CREATE INDEX messages_of_project_to ON messages (project_id, to_member, id);
CREATE INDEX messages_from_kind ON messages (from_member, kind, id);
CREATE INDEX messages_by_reply_to ON messages (reply_to);
CREATE INDEX messages_of_project ON messages (project_id, id);
CREATE INDEX messages_of_project_task ON messages (project_id, task_id, id);
CREATE INDEX messages_by_task ON messages (task_id);
CREATE INDEX members_by_backup_of ON members (backup_of);
CREATE INDEX earlier_conversations_of_member ON earlier_conversations (member_id, id);
CREATE INDEX earlier_conversations_by_task ON earlier_conversations (member_id, task_id, id);
CREATE INDEX earlier_conversations_by_task_id ON earlier_conversations (task_id);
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
CREATE INDEX operation_receipts_created_at ON operation_receipts (created_at_ms);
CREATE TABLE pending_handoffs (
    task_id       INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
    from_member   INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    to_member     INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    why           TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);
CREATE INDEX pending_handoffs_by_from_member ON pending_handoffs (from_member);
CREATE INDEX pending_handoffs_by_to_member ON pending_handoffs (to_member);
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
CREATE INDEX run_grants_by_task ON run_grants (task_id);
CREATE TABLE app_settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
";

/// In `conversations.task_id`: the member's own conversation, not a task's. Tasks are numbered
/// from 1.
pub(crate) const NO_TASK: i64 = 0;

/// In `tasks.given_by`: the person, who is not a member. Members are numbered from 1.
pub(crate) const THE_PERSON: i64 = 0;

pub(crate) const PROJECT_COLS: &str = "id, slug, name, dir, description, specs_on, specs_folder, specs_variant";
pub(crate) const MEMBER_COLS: &str =
    "id, project_id, name, role, harness, model, args, pass, stopped, own_hands, tier, effort, \
     model_name, roles, backup_of, left_at_ms";
pub(crate) const TASK_COLS: &str =
    "id, project_id, title, brief, state, assignee, result, nudged, told, said, given_by, updated_at_ms, \
     checked, checked_by, first_given_to, route_role, route_tier, route_asked, parent_feature_id, lined_seq, \
     continue_from_task_id";
pub(crate) const MESSAGE_COLS: &str = "id, project_id, to_member, from_member, from_board, task_id, kind, body, \
                                       reply_to, created_at_ms, read_at_ms, said_unreached, withheld, \
                                       revision";

/// `messages.withheld` of a question about a task deleted since (`T-378`): closed with the task,
/// kept for its history, and never brought nor answered again. It was brought to whom it was
/// put, so it reads as asked: no [`Withheld`].
pub(crate) const CLOSED_WITH_ITS_TASK: i64 = 4;

/// A row as SQLite hands it over, before the text in it is read as this code's own types.
pub(crate) type Raw<T> = rusqlite::Result<Result<T, LedgerError>>;

pub(crate) fn role_text(role: MemberRole) -> &'static str {
    role.word()
}

pub(crate) fn role_from(text: &str) -> Result<MemberRole, LedgerError> {
    MemberRole::from_word(text).ok_or_else(|| LedgerError::Unknown(format!("team member role {text:?}")))
}

/// A member's roles as they are stored: a JSON list of their words.
pub(crate) fn roles_text(roles: &[MemberRole]) -> String {
    let words: Vec<String> = roles.iter().map(|role| role.word().to_owned()).collect();
    list_text(&words)
}

pub(crate) fn roles_from(text: &str) -> Result<Vec<MemberRole>, LedgerError> {
    list(text)?.iter().map(|word| role_from(word)).collect()
}

pub(crate) fn tier_from(text: Option<String>) -> Result<Option<Tier>, LedgerError> {
    text.map(|text| Tier::from_word(&text).ok_or_else(|| LedgerError::Unknown(format!("work tier {text:?}"))))
        .transpose()
}

pub(crate) fn state_text(state: TaskState) -> &'static str {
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

pub(crate) fn state_from(text: &str) -> Result<TaskState, LedgerError> {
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

pub(crate) fn kind_text(kind: MessageKind) -> &'static str {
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

pub(crate) fn kind_from(text: &str) -> Result<MessageKind, LedgerError> {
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

pub(crate) fn ms(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

pub(crate) fn from_ms(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

pub(crate) fn list(text: &str) -> Result<Vec<String>, LedgerError> {
    serde_json::from_str(text).map_err(|e| LedgerError::Unknown(format!("list {text:?}: {e}")))
}

pub(crate) fn list_text(items: &[String]) -> String {
    serde_json::to_string(items).unwrap_or_else(|_| "[]".to_owned())
}

pub(crate) fn project_row(row: &Row<'_>) -> rusqlite::Result<Project> {
    let specs_on = row.get::<_, Option<i64>>(5)?.map(|v| v != 0);
    let specs_folder: Option<String> = row.get(6)?;
    let specs_variant = row.get::<_, Option<String>>(7)?.and_then(|s| cf_proto::SpecVariant::from_name(&s));
    Ok(Project {
        id: row.get(0)?,
        slug: row.get(1)?,
        name: row.get(2)?,
        dir: row.get(3)?,
        description: row.get(4)?,
        specs_on,
        specs_folder,
        specs_variant,
    })
}

pub(crate) fn member_row(row: &Row<'_>) -> Raw<Member> {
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

pub(crate) fn task_row(row: &Row<'_>) -> Raw<Task> {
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
    let lined_seq: Option<i64> = row.get(19)?;
    let continue_from_task_id: Option<i64> = row.get(20)?;
    let parsed_role = match route_role.as_deref() {
        Some(role) => match role_from(role) {
            Ok(role) => Some(role),
            Err(e) => return Ok(Err(e)),
        },
        None => None,
    };
    let route = match (parsed_role, tier_from(route_tier)) {
        (Some(role), Ok(tier)) => match tier_from(route_asked) {
            Ok(asked) => Some(Route { role, tier, asked }),
            Err(e) => return Ok(Err(e)),
        },
        (_, Err(e)) => return Ok(Err(e)),
        (None, Ok(_)) => None,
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
        parent_feature_id,
        lined_seq,
        continue_from_task_id,
    }))
}

pub(crate) fn message_row(row: &Row<'_>) -> Raw<Message> {
    let to_member: Option<i64> = row.get(2)?;
    let from_member: Option<i64> = row.get(3)?;
    let from_board: i64 = row.get(4)?;
    let kind: String = row.get(6)?;
    let created: i64 = row.get(9)?;
    let read: Option<i64> = row.get(10)?;
    let said_unreached: i64 = row.get(11)?;
    let withheld: i64 = row.get(12)?;
    let revision: i64 = row.get(13)?;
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
            3 => Some(Withheld::Pending),
            // Brought; or brought, and closed with its deleted task (`CLOSED_WITH_ITS_TASK`).
            _ => None,
        },
        revision: u32::try_from(revision).unwrap_or(u32::MAX),
    }))
}
