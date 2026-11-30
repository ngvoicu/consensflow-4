//! The board's durable store: one SQLite file holding projects, members, tasks, each task's
//! copy, and messages. It keeps what is so; the rules about what may happen are `cf-engine`'s.

use std::cell::Cell;
use std::path::Path;

use cf_proto::{MessageKind, MemberRole, TaskState};
use parking_lot::{ReentrantMutex, ReentrantMutexGuard};
use rusqlite::{params, Connection, OptionalExtension, Row};
use thiserror::Error;

/// The store's layout as this code reads and writes it.
const SCHEMA_VERSION: i64 = 17;

/// What a store of an earlier layout needs to become the next one, by the layout it has.
const UPGRADES: &[(i64, &str)] = &[
    (1, ONE_OPEN_TASK),
    (2, NO_TOLD_MARKS),
    (3, MEMBER_STOPPED),
    (4, COPY_NAME),
    (5, PROJECT_DESCRIPTION),
    (6, TASK_TOLD),
    (7, TASK_SAID),
    (8, MESSAGE_SAID_UNREACHED),
    (9, TASK_SHOWN),
    (10, ACCEPTING),
    (11, CONVERSATIONS),
    (12, TASK_GIVEN_BY),
    (13, MEMBER_PROCESSES),
    (14, MEMBER_PROCESSES_CLOSED),
    (15, MEMBER_PROCESSES_TERMINAL),
    (16, NO_GIT),
];

/// The board does no git (the owner, 2026-11-30): a task has no copy of the project, no
/// picture of what it changed and no merge. What was kept of those goes; a process row
/// that said "an accept kept the member's copy with it" says "a host ended its terminal",
/// which is what that was.
const NO_GIT: &str = "
DROP TABLE IF EXISTS task_copies;
DROP TABLE IF EXISTS task_shown;
DROP TABLE IF EXISTS accepting;
UPDATE seat_processes SET closed = 1 WHERE closed = 2;
";

/// Which terminal a process was written down for: the system's unique id of that
/// terminal's own program (0 where it was not written). A member has one terminal after
/// another, and what is so of one is not so of the next: a host that ends the member's
/// terminal marks that terminal's rows, and not those of an earlier one that ended by
/// itself with its command still running.
const MEMBER_PROCESSES_TERMINAL: &str = "
ALTER TABLE seat_processes ADD COLUMN terminal INTEGER NOT NULL DEFAULT 0;
";

/// Whether the terminal a process was written down for was ended by a host itself (a stop,
/// an accept, the host's own orderly end), which then ended what it ends of what the
/// terminal had started. What is still running of such a terminal was left on purpose, or
/// was out of the host's reach: it is said at the member's next start, and not ended. What
/// is written down for a terminal that no host saw end, or that ended by itself, is ended.
const MEMBER_PROCESSES_CLOSED: &str = "
ALTER TABLE seat_processes ADD COLUMN closed INTEGER NOT NULL DEFAULT 0;
";

/// The processes of a member's terminal, as the system itself tells them apart, written down
/// while the terminal lives: its program and whatever was seen under it. A host that comes
/// after one that was killed knows by these what that terminal left running, and what is
/// none of its: a process is the member's when it is one of these, or names one of these as
/// whoever started or forked it. `boot` names the run of the machine: unique ids and
/// versions begin again with each, so rows of another run name nothing.
const MEMBER_PROCESSES: &str = "
CREATE TABLE seat_processes (
    seat_id   INTEGER NOT NULL REFERENCES seats(id) ON DELETE CASCADE,
    boot      TEXT NOT NULL,
    pid       INTEGER NOT NULL,
    unique_id INTEGER NOT NULL,
    version   INTEGER NOT NULL,
    PRIMARY KEY (seat_id, boot, unique_id, version)
);
";

/// Who gave a task: the member that wrote it (a coordinator), or 0 for the person. Whoever
/// owns a piece of work hears what comes of it and decides on it.
const TASK_GIVEN_BY: &str = "ALTER TABLE tasks ADD COLUMN given_by INTEGER NOT NULL DEFAULT 0;";

/// What a harness calls the conversation a member is in, so that the member comes back to it
/// after its terminal, or the host, is gone. A member that outlives its tasks (the Chief) has
/// one of its own, under task 0; a worker has one for each task it holds. With the harness
/// it was started on: a name means nothing to another harness.
const CONVERSATIONS: &str = "
CREATE TABLE conversations (
    seat_id INTEGER NOT NULL REFERENCES seats(id) ON DELETE CASCADE,
    task_id INTEGER NOT NULL DEFAULT 0,
    harness TEXT NOT NULL,
    name    TEXT NOT NULL,
    PRIMARY KEY (seat_id, task_id)
);
";

/// A merge that is about to be made: written when every check of an accept has passed,
/// taken away when the task is written down as accepted. One that is still here when the
/// board opens is an accept nobody heard the end of: whether its commit is in its branch
/// says whether the merge was made.
const ACCEPTING: &str = "
CREATE TABLE accepting (
    task_id   INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
    commit_id TEXT NOT NULL,
    branch    TEXT NOT NULL,
    asked_by  INTEGER NOT NULL,
    told      INTEGER NOT NULL DEFAULT 0,
    at_ms     INTEGER NOT NULL
);
";

/// What of a task's work was last shown to whoever may accept it: the tree a look at its
/// copy gave, for the person and for each member that looked. Accept merges that tree and no
/// other: work that changed since the look is shown again first.
const TASK_SHOWN: &str = "
CREATE TABLE task_shown (
    task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    reader  INTEGER NOT NULL,
    tree    TEXT NOT NULL,
    PRIMARY KEY (task_id, reader)
);
";

/// Whether somebody was told that this message did not get to its member. When it is read
/// after all, they are told that as well: of this message, and of no other. A member is
/// brought one message at a time, and the one it reads next need not be the one that did
/// not arrive.
const MESSAGE_SAID_UNREACHED: &str = "
ALTER TABLE messages ADD COLUMN said_unreached INTEGER NOT NULL DEFAULT 0;
";

/// What a worker said as its turn ended with its task unfinished and nothing reported, as
/// its harness handed it over: kept until whoever decides on the task is told, so that
/// they are told in the worker's own words what it did.
const TASK_SAID: &str = "
ALTER TABLE tasks ADD COLUMN said TEXT;
";

/// Whether whoever decides on a task (the Chief, or the person) was told that its worker is
/// not getting on. Told once for each such time: the mark is kept here, where a terminal or
/// a host started again finds it.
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
/// is marked is said at the member's next start and left alone; what is not is ended there,
/// where it works in the member's own copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    /// Nothing: no host ended its terminal (the host was killed, or the terminal ended by
    /// itself), and no accept looked at what it left.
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

/// In `task_shown.reader`: the person, who holds no member. Members are numbered from 1.
const THE_PERSON: i64 = 0;

/// In `tasks.told`: nobody was told of this round (0), or somebody was (1). A store that an
/// earlier build wrote may hold 2 (told that it was not reached: told) or 3 (told so in a
/// round that is over: not told); which message was not reached is kept with the message.
const TOLD_AS_NOT_REACHED: i64 = 2;

const TASK_TOLD: &str = "
ALTER TABLE tasks ADD COLUMN told INTEGER NOT NULL DEFAULT 0;
";

/// What the person wrote of a project, for themselves: one line under its name in the list.
/// A project from before has none.
const PROJECT_DESCRIPTION: &str = "
ALTER TABLE projects ADD COLUMN description TEXT;
";

/// Git's own name for a task's copy, by which the copy is found when it was moved. A copy
/// made before this has none, and is looked for at its folder.
const COPY_NAME: &str = "
ALTER TABLE task_copies ADD COLUMN git_name TEXT;
";

/// A member the person stopped stays stopped when the host is started again: its terminal is
/// not started for a message until the person starts it.
const MEMBER_STOPPED: &str = "
ALTER TABLE seats ADD COLUMN stopped INTEGER NOT NULL DEFAULT 0;
";

/// What a member's terminal was told is known to that terminal's own telling, in the host, and
/// ends with the terminal. The store keeps what was sent and what was read.
const NO_TOLD_MARKS: &str = "
ALTER TABLE messages DROP COLUMN pointed_at_ms;
";

/// A worker holds one task at a time. The board's rules say so before they write; the store
/// says so too, for the call that got past the rules.
const ONE_OPEN_TASK: &str = "
CREATE UNIQUE INDEX one_open_task_a_seat ON tasks (assignee)
    WHERE assignee IS NOT NULL AND state NOT IN ('backlog', 'finished');
";

const SCHEMA: &str = "
CREATE TABLE projects (
    id            INTEGER PRIMARY KEY,
    slug          TEXT NOT NULL UNIQUE,
    name          TEXT NOT NULL,
    dir           TEXT NOT NULL UNIQUE,
    created_at_ms INTEGER NOT NULL,
    description   TEXT
);
CREATE TABLE seats (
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
    UNIQUE (project_id, name)
);
CREATE TABLE tasks (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id    INTEGER NOT NULL REFERENCES projects(id),
    title         TEXT NOT NULL,
    brief         TEXT NOT NULL,
    state         TEXT NOT NULL,
    assignee      INTEGER REFERENCES seats(id),
    result        TEXT,
    nudged        INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    told          INTEGER NOT NULL DEFAULT 0,
    said          TEXT,
    given_by      INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE messages (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id    INTEGER NOT NULL REFERENCES projects(id),
    to_seat       INTEGER REFERENCES seats(id),
    from_seat     INTEGER REFERENCES seats(id),
    from_board    INTEGER NOT NULL DEFAULT 0,
    task_id       INTEGER REFERENCES tasks(id),
    kind          TEXT NOT NULL,
    body          TEXT NOT NULL,
    reply_to      INTEGER REFERENCES messages(id),
    created_at_ms INTEGER NOT NULL,
    read_at_ms    INTEGER,
    said_unreached INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE conversations (
    seat_id INTEGER NOT NULL REFERENCES seats(id) ON DELETE CASCADE,
    task_id INTEGER NOT NULL DEFAULT 0,
    harness TEXT NOT NULL,
    name    TEXT NOT NULL,
    PRIMARY KEY (seat_id, task_id)
);
CREATE TABLE seat_processes (
    seat_id   INTEGER NOT NULL REFERENCES seats(id) ON DELETE CASCADE,
    boot      TEXT NOT NULL,
    pid       INTEGER NOT NULL,
    unique_id INTEGER NOT NULL,
    version   INTEGER NOT NULL,
    closed    INTEGER NOT NULL DEFAULT 0,
    terminal  INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (seat_id, boot, unique_id, version)
);
CREATE INDEX messages_unread ON messages (to_seat, read_at_ms);
CREATE UNIQUE INDEX one_open_task_a_seat ON tasks (assignee)
    WHERE assignee IS NOT NULL AND state NOT IN ('backlog', 'finished');
";

#[derive(Debug, Error)]
pub enum LedgerError {
    #[error("the board's store failed: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("the board's store holds a value this ConsensFlow does not know: {0}")]
    Unknown(String),
    #[error("the board's store was left locked by a writer that failed")]
    Poisoned,
    #[error("the board's store was written by a newer ConsensFlow (layout {found}; this one reads {known})")]
    Newer { found: i64, known: i64 },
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
}

/// A member as it is first written down.
#[derive(Debug, Clone)]
pub struct NewMember<'a> {
    pub project_id: i64,
    pub name: &'a str,
    pub role: MemberRole,
    pub harness: &'a str,
    pub model: Option<&'a str>,
    pub args: &'a [String],
    pub pass: &'a str,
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
    /// Whether the holding thread is inside [`Ledger::atomic`].
    in_change: Cell<bool>,
}

/// The connection, for as long as this is kept.
struct Conn<'a>(ReentrantMutexGuard<'a, Held>);

impl std::ops::Deref for Conn<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.0.conn
    }
}

/// A change that has begun. Undone when it is dropped without having been kept: by an error,
/// or by a panic on the way.
struct Begun<'a> {
    held: &'a Held,
    kept: bool,
}

impl Drop for Begun<'_> {
    fn drop(&mut self) {
        self.held.in_change.set(false);
        if !self.kept {
            let _ = self.held.conn.execute_batch("ROLLBACK");
        }
    }
}

fn role_text(role: MemberRole) -> &'static str {
    match role {
        MemberRole::Chief => "chief",
        MemberRole::Worker => "worker",
    }
}

fn role_from(text: &str) -> Result<MemberRole, LedgerError> {
    match text {
        "chief" => Ok(MemberRole::Chief),
        "worker" => Ok(MemberRole::Worker),
        other => Err(LedgerError::Unknown(format!("team member role {other:?}"))),
    }
}

fn state_text(state: TaskState) -> &'static str {
    match state {
        TaskState::Backlog => "backlog",
        TaskState::Queued => "queued",
        TaskState::Working => "working",
        TaskState::Waiting => "waiting",
        TaskState::Done => "done",
        TaskState::Finished => "finished",
    }
}

fn state_from(text: &str) -> Result<TaskState, LedgerError> {
    match text {
        "backlog" => Ok(TaskState::Backlog),
        "queued" => Ok(TaskState::Queued),
        "working" => Ok(TaskState::Working),
        "waiting" => Ok(TaskState::Waiting),
        "done" => Ok(TaskState::Done),
        "finished" => Ok(TaskState::Finished),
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
        other => Err(LedgerError::Unknown(format!("message kind {other:?}"))),
    }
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
const MEMBER_COLS: &str = "id, project_id, name, role, harness, model, args, pass, stopped";
const TASK_COLS: &str =
    "id, project_id, title, brief, state, assignee, result, nudged, told, said, given_by";
const MESSAGE_COLS: &str = "id, project_id, to_seat, from_seat, from_board, task_id, kind, body, \
                            reply_to, created_at_ms, read_at_ms, said_unreached";

/// A row as SQLite hands it over, before the text in it is read as this code's own types.
type Raw<T> = rusqlite::Result<Result<T, LedgerError>>;

fn project_row(row: &Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: row.get(0)?,
        slug: row.get(1)?,
        name: row.get(2)?,
        dir: row.get(3)?,
        description: row.get(4)?,
    })
}

fn member_row(row: &Row<'_>) -> Raw<Member> {
    let role: String = row.get(3)?;
    let args: String = row.get(6)?;
    let (id, project_id, name) = (row.get(0)?, row.get(1)?, row.get(2)?);
    let (harness, model, pass) = (row.get(4)?, row.get(5)?, row.get(7)?);
    let stopped: i64 = row.get(8)?;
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
    Ok(state_from(&state).map(|state| Task {
        id,
        project_id,
        title,
        brief,
        state,
        assignee,
        result,
        nudged: nudged != 0,
        told: told == 1 || told == TOLD_AS_NOT_REACHED,
        said,
        given_by: (given_by != THE_PERSON).then_some(given_by),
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
    let (id, project_id, task_id, body, reply_to) =
        (row.get(0)?, row.get(1)?, row.get(5)?, row.get(7)?, row.get(8)?);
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
    }))
}

impl Ledger {
    /// Opens the store at `path`, making it when it is not there.
    pub fn open(path: &Path) -> Result<Self, LedgerError> {
        if let Some(parent) = path.parent() {
            // A folder that cannot be made shows as the open's own error just below.
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::prepared(conn)
    }

    /// A store that lives in memory, for tests.
    pub fn in_memory() -> Result<Self, LedgerError> {
        Self::prepared(Connection::open_in_memory()?)
    }

    fn prepared(conn: Connection) -> Result<Self, LedgerError> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let found: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        match found {
            0 => {
                conn.execute_batch(&format!(
                    "BEGIN; {SCHEMA} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"
                ))?;
            }
            SCHEMA_VERSION => {}
            newer if newer > SCHEMA_VERSION => {
                return Err(LedgerError::Newer {
                    found: newer,
                    known: SCHEMA_VERSION,
                })
            }
            older => {
                // Each step in its turn, all of them or none.
                let steps: String = UPGRADES
                    .iter()
                    .filter(|(from, _)| *from >= older)
                    .map(|(_, sql)| *sql)
                    .collect();
                conn.execute_batch(&format!(
                    "BEGIN; {steps} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"
                ))?;
            }
        }
        Ok(Self {
            held: ReentrantMutex::new(Held {
                conn,
                in_change: Cell::new(false),
            }),
        })
    }

    fn conn(&self) -> Result<Conn<'_>, LedgerError> {
        Ok(Conn(self.held.lock()))
    }

    /// Makes one change of several writes: all of what `change` writes is kept, or, when it
    /// ends in an error, none of it. Nobody else reads or writes the store until it is over.
    /// A change begun inside another is part of it.
    pub fn atomic<T, E: From<LedgerError>>(
        &self,
        change: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        let held = self.held.lock();
        if held.in_change.get() {
            return change();
        }
        held.conn
            .execute_batch("BEGIN IMMEDIATE")
            .map_err(LedgerError::from)?;
        held.in_change.set(true);
        let mut begun = Begun {
            held: &held,
            kept: false,
        };
        let done = change();
        if done.is_ok() {
            held.conn.execute_batch("COMMIT").map_err(LedgerError::from)?;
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

    pub fn project_add(
        &self,
        slug: &str,
        name: &str,
        dir: &str,
        now_ms: u64,
    ) -> Result<Project, LedgerError> {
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
        self.conn()?
            .execute("UPDATE projects SET name = ?2 WHERE id = ?1", params![id, name])?;
        Ok(())
    }

    /// Writes down what the person says of a project, or takes it away.
    pub fn project_describe(&self, id: i64, description: Option<&str>) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE projects SET description = ?2 WHERE id = ?1",
            params![id, description],
        )?;
        Ok(())
    }

    pub fn projects(&self) -> Result<Vec<Project>, LedgerError> {
        self.many(
            &format!("SELECT {PROJECT_COLS} FROM projects ORDER BY id"),
            [],
            |row| project_row(row).map(Ok),
        )
    }

    pub fn project(&self, id: i64) -> Result<Option<Project>, LedgerError> {
        self.one(
            &format!("SELECT {PROJECT_COLS} FROM projects WHERE id = ?1"),
            [id],
            |row| project_row(row).map(Ok),
        )
    }

    pub fn project_by_slug(&self, slug: &str) -> Result<Option<Project>, LedgerError> {
        self.one(
            &format!("SELECT {PROJECT_COLS} FROM projects WHERE slug = ?1"),
            [slug],
            |row| project_row(row).map(Ok),
        )
    }

    // Members

    pub fn member_add(&self, member: &NewMember<'_>, now_ms: u64) -> Result<Member, LedgerError> {
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO seats (project_id, name, role, harness, model, args, pass, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                member.project_id,
                member.name,
                role_text(member.role),
                member.harness,
                member.model,
                list_text(member.args),
                member.pass,
                ms(now_ms)
            ],
        )?;
        Ok(Member {
            id: conn.last_insert_rowid(),
            project_id: member.project_id,
            name: member.name.to_owned(),
            role: member.role,
            harness: member.harness.to_owned(),
            model: member.model.map(str::to_owned),
            args: member.args.to_vec(),
            pass: member.pass.to_owned(),
            stopped: false,
        })
    }

    /// What a member runs on from its next start: its harness, its model and the person's own
    /// arguments. Its name, its role and its pass stay.
    pub fn member_change(
        &self,
        id: i64,
        harness: &str,
        model: Option<&str>,
        args: &[String],
    ) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE seats SET harness = ?2, model = ?3, args = ?4 WHERE id = ?1",
            params![id, harness, model, list_text(args)],
        )?;
        Ok(())
    }

    /// Writes down that the person stopped a member, or started it again.
    pub fn member_set_stopped(&self, id: i64, stopped: bool) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE seats SET stopped = ?2 WHERE id = ?1",
            params![id, i64::from(stopped)],
        )?;
        Ok(())
    }

    pub fn member(&self, id: i64) -> Result<Option<Member>, LedgerError> {
        self.one(
            &format!("SELECT {MEMBER_COLS} FROM seats WHERE id = ?1"),
            [id],
            member_row,
        )
    }

    pub fn member_by_pass(&self, pass: &str) -> Result<Option<Member>, LedgerError> {
        self.one(
            &format!("SELECT {MEMBER_COLS} FROM seats WHERE pass = ?1"),
            [pass],
            member_row,
        )
    }

    pub fn member_by_name(&self, project_id: i64, name: &str) -> Result<Option<Member>, LedgerError> {
        self.one(
            &format!("SELECT {MEMBER_COLS} FROM seats WHERE project_id = ?1 AND name = ?2"),
            params![project_id, name],
            member_row,
        )
    }

    pub fn members(&self, project_id: i64) -> Result<Vec<Member>, LedgerError> {
        self.many(
            &format!("SELECT {MEMBER_COLS} FROM seats WHERE project_id = ?1 ORDER BY id"),
            [project_id],
            member_row,
        )
    }

    pub fn chief(&self, project_id: i64) -> Result<Option<Member>, LedgerError> {
        self.one(
            &format!(
                "SELECT {MEMBER_COLS} FROM seats WHERE project_id = ?1 AND role = 'chief' LIMIT 1"
            ),
            [project_id],
            member_row,
        )
    }

    // Tasks

    pub fn task_add(
        &self,
        project_id: i64,
        title: &str,
        brief: &str,
        now_ms: u64,
    ) -> Result<Task, LedgerError> {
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
        })
    }

    /// Writes down who gave a task: the member that wrote it, or `None` for the person.
    pub fn task_set_given_by(&self, id: i64, member: Option<i64>) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE tasks SET given_by = ?2 WHERE id = ?1",
            params![id, member.unwrap_or(THE_PERSON)],
        )?;
        Ok(())
    }

    pub fn task(&self, id: i64) -> Result<Option<Task>, LedgerError> {
        self.one(
            &format!("SELECT {TASK_COLS} FROM tasks WHERE id = ?1"),
            [id],
            task_row,
        )
    }

    pub fn tasks(&self, project_id: i64) -> Result<Vec<Task>, LedgerError> {
        self.many(
            &format!("SELECT {TASK_COLS} FROM tasks WHERE project_id = ?1 ORDER BY id"),
            [project_id],
            task_row,
        )
    }

    /// The task a member holds and has not had accepted, if it holds one.
    pub fn open_task_of(&self, member_id: i64) -> Result<Option<Task>, LedgerError> {
        self.one(
            &format!(
                "SELECT {TASK_COLS} FROM tasks
                 WHERE assignee = ?1 AND state NOT IN ('backlog', 'finished')
                 ORDER BY id LIMIT 1"
            ),
            [member_id],
            task_row,
        )
    }

    /// Takes a task off the board that was written and never given to anyone. One that was
    /// given, or worked on, stays.
    pub fn task_withdraw(&self, id: i64) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "DELETE FROM tasks WHERE id = ?1 AND state = 'backlog' AND assignee IS NULL",
            [id],
        )?;
        Ok(())
    }

    pub fn task_set_state(
        &self,
        id: i64,
        state: TaskState,
        now_ms: u64,
    ) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE tasks SET state = ?2, updated_at_ms = ?3 WHERE id = ?1",
            params![id, state_text(state), ms(now_ms)],
        )?;
        Ok(())
    }

    pub fn task_set_assignee(
        &self,
        id: i64,
        member_id: Option<i64>,
        now_ms: u64,
    ) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE tasks SET assignee = ?2, updated_at_ms = ?3 WHERE id = ?1",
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
        self.conn()?.execute(
            "UPDATE tasks SET told = ?2 WHERE id = ?1",
            params![id, i64::from(told)],
        )?;
        Ok(())
    }

    /// Writes down one process of a member's terminal as it was seen: once for each identity,
    /// however often it is seen.
    pub fn member_process_seen(&self, member_id: i64, seen: &SeenProcess) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "INSERT OR IGNORE INTO seat_processes (seat_id, boot, pid, unique_id, version, closed, terminal)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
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
            "SELECT boot, pid, unique_id, version, closed, terminal FROM seat_processes WHERE seat_id = ?1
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
        self.conn()?
            .execute("DELETE FROM seat_processes WHERE seat_id = ?1", [member_id])?;
        Ok(())
    }

    /// Marks what is written down for **one terminal** of a member's as of a terminal a host
    /// itself ended: what still runs of it is said at the member's next start, and not
    /// ended. Rows of the member's other terminals stay as they are.
    pub fn member_processes_closed(&self, member_id: i64, terminal: u64) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE seat_processes SET closed = ?3 WHERE seat_id = ?1 AND terminal = ?2 AND closed = 0",
            params![member_id, terminal.cast_signed(), Closed::ByAHost.stored()],
        )?;
        Ok(())
    }

    /// Forgets these of a member's rows, each by its unique id and version: they name
    /// nothing that runs any more.
    pub fn member_processes_drop(
        &self,
        member_id: i64,
        boot: &str,
        gone: &[(u64, u32)],
    ) -> Result<(), LedgerError> {
        let conn = self.conn()?;
        let all = conn.unchecked_transaction()?;
        for (unique, version) in gone {
            all.execute(
                "DELETE FROM seat_processes
                 WHERE seat_id = ?1 AND boot = ?2 AND unique_id = ?3 AND version = ?4",
                params![member_id, boot, unique.cast_signed(), i64::from(*version)],
            )?;
        }
        all.commit()?;
        Ok(())
    }

    /// Forgets what was written down in any run of the machine but `boot`: the system's
    /// ids begin again with each run, so those rows name nothing that runs now.
    pub fn member_processes_forget_other_runs(&self, boot: &str) -> Result<(), LedgerError> {
        self.conn()?
            .execute("DELETE FROM seat_processes WHERE boot != ?1", [boot])?;
        Ok(())
    }

    /// Writes down what a harness calls the conversation a member is in: the member's own
    /// (`task` is `None`) or the one it has for a task it holds.
    pub fn conversation_set(
        &self,
        member_id: i64,
        task: Option<i64>,
        harness: &str,
        name: &str,
    ) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "INSERT INTO conversations (seat_id, task_id, harness, name) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (seat_id, task_id) DO UPDATE SET harness = excluded.harness,
                 name = excluded.name",
            params![member_id, task.unwrap_or(NO_TASK), harness, name],
        )?;
        Ok(())
    }

    /// The harness and the name of the conversation a member is in, its own or a task's.
    pub fn conversation_of(
        &self,
        member_id: i64,
        task: Option<i64>,
    ) -> Result<Option<(String, String)>, LedgerError> {
        self.one(
            "SELECT harness, name FROM conversations WHERE seat_id = ?1 AND task_id = ?2",
            params![member_id, task.unwrap_or(NO_TASK)],
            |row| Ok(Ok((row.get(0)?, row.get(1)?))),
        )
    }

    /// Forgets one conversation of a member: its own, or a task's.
    pub fn conversation_forget(&self, member_id: i64, task: Option<i64>) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "DELETE FROM conversations WHERE seat_id = ?1 AND task_id = ?2",
            params![member_id, task.unwrap_or(NO_TASK)],
        )?;
        Ok(())
    }

    /// Forgets every conversation of a task, whoever held it: it is accepted, and its
    /// conversation is over.
    pub fn conversations_forget_for_task(&self, task_id: i64) -> Result<(), LedgerError> {
        self.conn()?
            .execute("DELETE FROM conversations WHERE task_id = ?1", [task_id])?;
        Ok(())
    }

    /// Forgets every conversation of a member: it is changed to another harness or model, and
    /// starts afresh.
    pub fn conversations_forget_for_member(&self, member_id: i64) -> Result<(), LedgerError> {
        self.conn()?
            .execute("DELETE FROM conversations WHERE seat_id = ?1", [member_id])?;
        Ok(())
    }

    /// Writes down that somebody was told a message did not get to its member, or that it
    /// did after all.
    pub fn message_set_said_unreached(&self, id: i64, said: bool) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE messages SET said_unreached = ?2 WHERE id = ?1",
            params![id, i64::from(said)],
        )?;
        Ok(())
    }

    /// Keeps what a worker said as its turn ended with nothing reported; `None` forgets it.
    pub fn task_set_said(&self, id: i64, said: Option<&str>) -> Result<(), LedgerError> {
        self.conn()?
            .execute("UPDATE tasks SET said = ?2 WHERE id = ?1", params![id, said])?;
        Ok(())
    }

    pub fn task_set_nudged(&self, id: i64, nudged: bool) -> Result<(), LedgerError> {
        self.conn()?.execute(
            "UPDATE tasks SET nudged = ?2 WHERE id = ?1",
            params![id, i64::from(nudged)],
        )?;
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
                 (project_id, to_seat, from_seat, from_board, task_id, kind, body, reply_to,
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
        })
    }

    pub fn message(&self, id: i64) -> Result<Option<Message>, LedgerError> {
        self.one(
            &format!("SELECT {MESSAGE_COLS} FROM messages WHERE id = ?1"),
            [id],
            message_row,
        )
    }

    /// What a member has not read, oldest first.
    pub fn unread_for_member(&self, member_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!(
                "SELECT {MESSAGE_COLS} FROM messages
                 WHERE to_seat = ?1 AND read_at_ms IS NULL ORDER BY id"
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
                 WHERE to_seat = ?1 AND task_id = ?2 AND kind = 'task'
                 ORDER BY id"
            ),
            params![member_id, task_id],
            message_row,
        )
    }

    /// What the person has not read in one project, oldest first.
    pub fn unread_for_person(&self, project_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!(
                "SELECT {MESSAGE_COLS} FROM messages
                 WHERE project_id = ?1 AND to_seat IS NULL AND read_at_ms IS NULL ORDER BY id"
            ),
            [project_id],
            message_row,
        )
    }

    /// Every member that has something it has not read.
    pub fn members_with_unread(&self) -> Result<Vec<i64>, LedgerError> {
        self.many(
            "SELECT DISTINCT to_seat FROM messages
             WHERE to_seat IS NOT NULL AND read_at_ms IS NULL
             ORDER BY to_seat",
            [],
            |row| row.get(0).map(Ok),
        )
    }

    /// The newest message a member has not read; `None` when it has read everything.
    pub fn newest_unread(&self, member_id: i64) -> Result<Option<i64>, LedgerError> {
        Ok(self
            .one(
                "SELECT max(id) FROM messages WHERE to_seat = ?1 AND read_at_ms IS NULL",
                [member_id],
                |row| Ok(Ok(row.get::<_, Option<i64>>(0)?)),
            )?
            .flatten())
    }

    pub fn mark_read(&self, ids: &[i64], now_ms: u64) -> Result<(), LedgerError> {
        let conn = self.conn()?;
        for id in ids {
            conn.execute(
                "UPDATE messages SET read_at_ms = ?2 WHERE id = ?1 AND read_at_ms IS NULL",
                params![id, ms(now_ms)],
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the board kept of git up to the sixteenth layout, as that layout had it. A
    /// store of an earlier layout is made in these tests from this build's, which has
    /// none of the three: they are put back first, and each test then takes away what
    /// its own layout did not have yet.
    const BEFORE_NO_GIT: &str = "
        CREATE TABLE task_copies (
            task_id               INTEGER PRIMARY KEY REFERENCES tasks(id),
            path                  TEXT NOT NULL,
            branch                TEXT NOT NULL,
            base_commit           TEXT NOT NULL,
            carried_paths         TEXT NOT NULL,
            uncopied_main_changes TEXT NOT NULL,
            git_name              TEXT
        );
        CREATE TABLE task_shown (
            task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
            reader  INTEGER NOT NULL,
            tree    TEXT NOT NULL,
            PRIMARY KEY (task_id, reader)
        );
        CREATE TABLE accepting (
            task_id   INTEGER PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
            commit_id TEXT NOT NULL,
            branch    TEXT NOT NULL,
            asked_by  INTEGER NOT NULL,
            told      INTEGER NOT NULL DEFAULT 0,
            at_ms     INTEGER NOT NULL
        );";

    /// How many of the three tables the board kept of git are in a store.
    fn kept_of_git(path: &std::path::Path) -> i64 {
        Connection::open(path)
            .unwrap()
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name IN ('task_copies', 'task_shown', 'accepting')",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn a_store_of_the_sixteenth_layout_loses_what_the_board_kept_of_git() {
        // The board does no git: a copy for each task, what each reader was shown of a
        // task's changes, and a merge under way are kept no more. A store that has them
        // opens, with its tasks as they were and without the three.
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let ledger = Ledger::open(&path).unwrap();
        let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
        let worker = ledger.member_add(&member(project.id, "w1", MemberRole::Worker, "pass-w1"), 1).unwrap();
        let task = ledger.task_add(project.id, "Work", "Do it.", 1).unwrap();
        let seen = SeenProcess { boot: "boot-1".to_owned(), pid: 4242, unique: 7, version: 1, closed: Closed::No, terminal: 7 };
        ledger.member_process_seen(worker.id, &seen).unwrap();
        drop(ledger);
        let old = Connection::open(&path).unwrap();
        old.execute_batch(BEFORE_NO_GIT).unwrap();
        old.execute_batch(&format!(
            "INSERT INTO task_copies VALUES ({id}, '/copies/demo/T-1', 'cf4/T-1', 'abc', '[]', '[]', 'T-1');
             INSERT INTO task_shown VALUES ({id}, 0, 'tree');
             INSERT INTO accepting VALUES ({id}, 'c1', 'main', 0, 0, 5);
             UPDATE seat_processes SET closed = 2;
             PRAGMA user_version = 16;",
            id = task.id
        ))
        .unwrap();
        drop(old);
        assert_eq!(kept_of_git(&path), 3);

        let ledger = Ledger::open(&path).unwrap();
        assert_eq!(ledger.task(task.id).unwrap(), Some(task));
        // What an accept had kept a copy with is what a host ended the terminal of.
        assert_eq!(ledger.member_processes(worker.id).unwrap()[0].closed, Closed::ByAHost);
        drop(ledger);
        assert_eq!(kept_of_git(&path), 0);
        let version: i64 = Connection::open(&path).unwrap().query_row("PRAGMA user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    fn member<'a>(project_id: i64, name: &'a str, role: MemberRole, pass: &'a str) -> NewMember<'a> {
        NewMember {
            project_id,
            name,
            role,
            harness: "pi",
            model: None,
            args: &[],
            pass,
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
    fn a_message_is_unread_until_its_member_reads_it() {
        let ledger = Ledger::in_memory().unwrap();
        let project = ledger.project_add("demo", "Demo", "/work/demo", 1).unwrap();
        let chief = ledger
            .member_add(&member(project.id, "chief", MemberRole::Chief, "pass-c"), 1)
            .unwrap();
        let worker = ledger
            .member_add(&member(project.id, "w1", MemberRole::Worker, "pass-w"), 1)
            .unwrap();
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
    fn the_store_itself_refuses_a_worker_a_second_open_task() {
        let ledger = Ledger::in_memory().unwrap();
        let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
        let worker = ledger
            .member_add(&NewMember {
                project_id: project.id,
                name: "w1",
                role: MemberRole::Worker,
                harness: "pi",
                model: None,
                args: &[],
                pass: "pass-w1",
            }, 1)
            .unwrap();
        let first = ledger.task_add(project.id, "One", "", 2).unwrap();
        let second = ledger.task_add(project.id, "Two", "", 2).unwrap();
        ledger.task_set_assignee(first.id, Some(worker.id), 3).unwrap();
        ledger.task_set_state(first.id, TaskState::Queued, 3).unwrap();

        ledger.task_set_assignee(second.id, Some(worker.id), 4).unwrap();
        assert!(ledger.task_set_state(second.id, TaskState::Queued, 4).is_err());

        // Once the first is finished, the worker is free for the next.
        ledger.task_set_state(first.id, TaskState::Finished, 5).unwrap();
        ledger.task_set_state(second.id, TaskState::Queued, 6).unwrap();
    }

    #[test]
    fn a_store_of_the_first_layout_is_brought_up_to_this_one() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        drop(Ledger::open(&path).unwrap());
        // As the first layout left it: no rule in the store about a worker's open tasks, a
        // mark on each message for what a terminal was told, and no member that is stopped.
        let old = Connection::open(&path).unwrap();
        old.execute_batch(BEFORE_NO_GIT).unwrap();
        old.execute_batch(
            "DROP INDEX one_open_task_a_seat;
             ALTER TABLE messages ADD COLUMN pointed_at_ms INTEGER;
             ALTER TABLE seats DROP COLUMN stopped;
             ALTER TABLE task_copies DROP COLUMN git_name;
             ALTER TABLE projects DROP COLUMN description;
             ALTER TABLE tasks DROP COLUMN told; ALTER TABLE tasks DROP COLUMN said; ALTER TABLE messages DROP COLUMN said_unreached; DROP TABLE task_shown; DROP TABLE accepting; DROP TABLE conversations; ALTER TABLE tasks DROP COLUMN given_by; DROP TABLE seat_processes;
             PRAGMA user_version = 1;",
        )
        .unwrap();
        drop(old);

        drop(Ledger::open(&path).unwrap());
        let now = Connection::open(&path).unwrap();
        let version: i64 = now.query_row("PRAGMA user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let rules: i64 = now
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = 'one_open_task_a_seat'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(rules, 1);
        assert_eq!(told_marks(&now), 0);
    }

    /// How many columns of the messages table are the mark of what a terminal was told.
    fn told_marks(store: &Connection) -> i64 {
        store
            .query_row(
                "SELECT count(*) FROM pragma_table_info('messages') WHERE name = 'pointed_at_ms'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn a_store_of_the_second_layout_loses_its_marks_of_what_was_told() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        drop(Ledger::open(&path).unwrap());
        let old = Connection::open(&path).unwrap();
        assert_eq!(told_marks(&old), 0, "a new store has none");
        old.execute_batch(BEFORE_NO_GIT).unwrap();
        old.execute_batch(
            "ALTER TABLE messages ADD COLUMN pointed_at_ms INTEGER;
             ALTER TABLE seats DROP COLUMN stopped;
             ALTER TABLE task_copies DROP COLUMN git_name;
             ALTER TABLE projects DROP COLUMN description;
             ALTER TABLE tasks DROP COLUMN told; ALTER TABLE tasks DROP COLUMN said; ALTER TABLE messages DROP COLUMN said_unreached; DROP TABLE task_shown; DROP TABLE accepting; DROP TABLE conversations; ALTER TABLE tasks DROP COLUMN given_by; DROP TABLE seat_processes;
             PRAGMA user_version = 2;",
        )
        .unwrap();
        drop(old);

        // It opens, and what was in it is read as before.
        let ledger = Ledger::open(&path).unwrap();
        assert!(ledger.members_with_unread().unwrap().is_empty());
        drop(ledger);
        let now = Connection::open(&path).unwrap();
        let version: i64 = now.query_row("PRAGMA user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert_eq!(told_marks(&now), 0);
    }

    #[test]
    fn a_store_of_the_third_layout_gets_members_none_of_which_is_stopped() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let ledger = Ledger::open(&path).unwrap();
        let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
        let worker = ledger.member_add(&member(project.id, "w1", MemberRole::Worker, "pass-w1"), 1).unwrap();
        assert!(!worker.stopped);
        drop(ledger);
        let old = Connection::open(&path).unwrap();
        old.execute_batch(BEFORE_NO_GIT).unwrap();
        old.execute_batch(
            "ALTER TABLE seats DROP COLUMN stopped;
             ALTER TABLE task_copies DROP COLUMN git_name;
             ALTER TABLE projects DROP COLUMN description;
             ALTER TABLE tasks DROP COLUMN told; ALTER TABLE tasks DROP COLUMN said; ALTER TABLE messages DROP COLUMN said_unreached; DROP TABLE task_shown; DROP TABLE accepting; DROP TABLE conversations; ALTER TABLE tasks DROP COLUMN given_by; DROP TABLE seat_processes;
             PRAGMA user_version = 3;",
        )
            .unwrap();
        drop(old);

        // It opens, the member is there as before, and it is not stopped.
        let ledger = Ledger::open(&path).unwrap();
        let read = ledger.member(worker.id).unwrap().unwrap();
        assert_eq!((read.name.as_str(), read.stopped), ("w1", false));
        // Stopped by the person, it stays so for whoever opens the store next.
        ledger.member_set_stopped(worker.id, true).unwrap();
        drop(ledger);
        let ledger = Ledger::open(&path).unwrap();
        assert!(ledger.member(worker.id).unwrap().unwrap().stopped);
        ledger.member_set_stopped(worker.id, false).unwrap();
        assert!(!ledger.member(worker.id).unwrap().unwrap().stopped);
        let version: i64 = Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn a_store_of_the_fourth_layout_is_brought_up_with_its_copies_kept_no_more() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let ledger = Ledger::open(&path).unwrap();
        let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
        let task = ledger.task_add(project.id, "Work", "Do it.", 1).unwrap();
        drop(ledger);
        let old = Connection::open(&path).unwrap();
        old.execute_batch(BEFORE_NO_GIT).unwrap();
        old.execute_batch(
            "ALTER TABLE task_copies DROP COLUMN git_name;
             ALTER TABLE projects DROP COLUMN description;
             ALTER TABLE tasks DROP COLUMN told; ALTER TABLE tasks DROP COLUMN said; ALTER TABLE messages DROP COLUMN said_unreached; DROP TABLE task_shown; DROP TABLE accepting; DROP TABLE conversations; ALTER TABLE tasks DROP COLUMN given_by; DROP TABLE seat_processes;
             PRAGMA user_version = 4;",
        )
        .unwrap();
        drop(old);

        // It opens, with its task as before; the copies it kept are kept no more.
        let ledger = Ledger::open(&path).unwrap();
        assert_eq!(ledger.task(task.id).unwrap(), Some(task));
        drop(ledger);
        assert_eq!(kept_of_git(&path), 0);
        let version: i64 = Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn a_store_of_the_fifth_layout_gets_projects_with_no_description() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let ledger = Ledger::open(&path).unwrap();
        let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
        ledger.project_describe(project.id, Some("for the demo")).unwrap();
        drop(ledger);
        let old = Connection::open(&path).unwrap();
        old.execute_batch(BEFORE_NO_GIT).unwrap();
        old.execute_batch(
            "ALTER TABLE projects DROP COLUMN description;
             ALTER TABLE tasks DROP COLUMN told; ALTER TABLE tasks DROP COLUMN said; ALTER TABLE messages DROP COLUMN said_unreached; DROP TABLE task_shown; DROP TABLE accepting; DROP TABLE conversations; ALTER TABLE tasks DROP COLUMN given_by; DROP TABLE seat_processes;
             PRAGMA user_version = 5;",
        )
        .unwrap();
        drop(old);

        // It opens, the project is there as before, and it has no description.
        let ledger = Ledger::open(&path).unwrap();
        assert_eq!(
            ledger.project(project.id).unwrap(),
            Some(Project { description: None, ..project })
        );
        let version: i64 = Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn a_store_of_the_sixth_layout_gets_tasks_nobody_was_told_of() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let ledger = Ledger::open(&path).unwrap();
        let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
        let task = ledger.task_add(project.id, "Work", "Do it.", 1).unwrap();
        ledger.task_set_told(task.id, true).unwrap();
        assert!(ledger.task(task.id).unwrap().unwrap().told);
        ledger.task_set_told(task.id, false).unwrap();
        assert!(!ledger.task(task.id).unwrap().unwrap().told);
        ledger.task_set_told(task.id, true).unwrap();
        drop(ledger);
        let old = Connection::open(&path).unwrap();
        old.execute_batch(BEFORE_NO_GIT).unwrap();
        old.execute_batch("ALTER TABLE tasks DROP COLUMN told; ALTER TABLE tasks DROP COLUMN said; ALTER TABLE messages DROP COLUMN said_unreached; DROP TABLE task_shown; DROP TABLE accepting; DROP TABLE conversations; ALTER TABLE tasks DROP COLUMN given_by; DROP TABLE seat_processes; PRAGMA user_version = 6;")
            .unwrap();
        drop(old);

        // It opens, the task is there as before, and nobody was told of it.
        let ledger = Ledger::open(&path).unwrap();
        assert_eq!(ledger.task(task.id).unwrap(), Some(Task { told: false, ..task }));
        let version: i64 = Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn a_store_of_the_seventh_layout_gets_tasks_with_nothing_said_of_them() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let ledger = Ledger::open(&path).unwrap();
        let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
        let task = ledger.task_add(project.id, "Work", "Do it.", 1).unwrap();
        ledger.task_set_told(task.id, true).unwrap();
        ledger.task_set_said(task.id, Some("I wrote the file.")).unwrap();
        let kept = ledger.task(task.id).unwrap().unwrap();
        assert_eq!(kept.said.as_deref(), Some("I wrote the file."));
        ledger.task_set_said(task.id, None).unwrap();
        assert_eq!(ledger.task(task.id).unwrap().unwrap().said, None);
        drop(ledger);
        let old = Connection::open(&path).unwrap();
        old.execute_batch(BEFORE_NO_GIT).unwrap();
        old.execute_batch("ALTER TABLE tasks DROP COLUMN said; ALTER TABLE messages DROP COLUMN said_unreached; DROP TABLE task_shown; DROP TABLE accepting; DROP TABLE conversations; ALTER TABLE tasks DROP COLUMN given_by; DROP TABLE seat_processes; PRAGMA user_version = 7;")
            .unwrap();
        drop(old);

        // It opens, the task is there as before with what was told of it, and nothing said.
        let ledger = Ledger::open(&path).unwrap();
        assert_eq!(ledger.task(task.id).unwrap(), Some(Task { told: true, said: None, ..task }));
        let version: i64 = Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn a_store_of_the_eighth_layout_gets_messages_nobody_was_told_of() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let ledger = Ledger::open(&path).unwrap();
        let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
        let message = ledger
            .message_add(
                &NewMessage {
                    project_id: project.id,
                    to: Party::Person,
                    from: Party::Board,
                    task_id: None,
                    kind: MessageKind::Note,
                    body: "a note",
                    reply_to: None,
                },
                1,
            )
            .unwrap();
        assert!(!message.said_unreached);
        ledger.message_set_said_unreached(message.id, true).unwrap();
        assert!(ledger.message(message.id).unwrap().unwrap().said_unreached);
        ledger.message_set_said_unreached(message.id, false).unwrap();
        assert!(!ledger.message(message.id).unwrap().unwrap().said_unreached);
        drop(ledger);
        let old = Connection::open(&path).unwrap();
        old.execute_batch(BEFORE_NO_GIT).unwrap();
        old.execute_batch("ALTER TABLE messages DROP COLUMN said_unreached; DROP TABLE task_shown; DROP TABLE accepting; DROP TABLE conversations; ALTER TABLE tasks DROP COLUMN given_by; DROP TABLE seat_processes; PRAGMA user_version = 8;")
            .unwrap();
        drop(old);

        // It opens, the message is there as before, and nobody was told of it.
        let ledger = Ledger::open(&path).unwrap();
        assert_eq!(ledger.message(message.id).unwrap(), Some(message));
        let version: i64 = Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn a_store_of_the_ninth_layout_is_brought_up_to_this_one() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let ledger = Ledger::open(&path).unwrap();
        let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
        let task = ledger.task_add(project.id, "Work", "Do it.", 1).unwrap();
        drop(ledger);
        let old = Connection::open(&path).unwrap();
        old.execute_batch(BEFORE_NO_GIT).unwrap();
        old.execute_batch("DROP TABLE task_shown; DROP TABLE accepting; DROP TABLE conversations; ALTER TABLE tasks DROP COLUMN given_by; DROP TABLE seat_processes; PRAGMA user_version = 9;").unwrap();
        drop(old);

        // It opens, with the task as before; what a reader was shown is kept no more.
        let ledger = Ledger::open(&path).unwrap();
        assert_eq!(ledger.task(task.id).unwrap(), Some(task.clone()));
        drop(ledger);
        assert_eq!(kept_of_git(&path), 0);
        let version: i64 = Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn a_store_of_the_tenth_layout_is_brought_up_to_this_one() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let ledger = Ledger::open(&path).unwrap();
        let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
        let task = ledger.task_add(project.id, "Work", "Do it.", 1).unwrap();
        let other = ledger.task_add(project.id, "More", "Do more.", 1).unwrap();
        drop(ledger);
        let old = Connection::open(&path).unwrap();
        old.execute_batch(BEFORE_NO_GIT).unwrap();
        old.execute_batch("DROP TABLE accepting; DROP TABLE conversations; ALTER TABLE tasks DROP COLUMN given_by; DROP TABLE seat_processes; PRAGMA user_version = 10;").unwrap();
        drop(old);

        let ledger = Ledger::open(&path).unwrap();
        assert_eq!(ledger.task(task.id).unwrap(), Some(task.clone()));
        assert_eq!(ledger.task(other.id).unwrap(), Some(other.clone()));
        drop(ledger);
        assert_eq!(kept_of_git(&path), 0);
        let version: i64 = Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn a_store_of_the_eleventh_layout_gets_no_conversation_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let ledger = Ledger::open(&path).unwrap();
        let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
        let member = ledger
            .member_add(&NewMember { project_id: project.id, name: "w1", role: MemberRole::Worker, harness: "pi", model: None, args: &[], pass: "p" }, 1)
            .unwrap();
        // The member's own, and one for each task; the last one written counts; each is
        // forgotten alone, by task, or with the member's others.
        assert_eq!(ledger.conversation_of(member.id, None).unwrap(), None);
        ledger.conversation_set(member.id, None, "pi", "own").unwrap();
        ledger.conversation_set(member.id, Some(4), "pi", "four").unwrap();
        ledger.conversation_set(member.id, Some(4), "codex", "four-again").unwrap();
        ledger.conversation_set(member.id, Some(5), "pi", "five").unwrap();
        let named = |task| ledger.conversation_of(member.id, task).unwrap();
        assert_eq!(named(None), Some(("pi".to_owned(), "own".to_owned())));
        assert_eq!(named(Some(4)), Some(("codex".to_owned(), "four-again".to_owned())));
        ledger.conversations_forget_for_task(4).unwrap();
        assert_eq!((named(Some(4)), named(Some(5)).is_some(), named(None).is_some()), (None, true, true));
        ledger.conversation_forget(member.id, None).unwrap();
        assert_eq!((named(None), named(Some(5)).is_some()), (None, true));
        ledger.conversations_forget_for_member(member.id).unwrap();
        assert_eq!(named(Some(5)), None);
        ledger.conversation_set(member.id, None, "pi", "own").unwrap();
        drop(ledger);
        let old = Connection::open(&path).unwrap();
        old.execute_batch(BEFORE_NO_GIT).unwrap();
        old.execute_batch("DROP TABLE conversations; ALTER TABLE tasks DROP COLUMN given_by; DROP TABLE seat_processes; PRAGMA user_version = 11;").unwrap();
        drop(old);

        let ledger = Ledger::open(&path).unwrap();
        assert_eq!(ledger.conversation_of(member.id, None).unwrap(), None);
        ledger.conversation_set(member.id, None, "pi", "own").unwrap();
        let version: i64 = Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn a_store_of_the_twelfth_layout_gets_tasks_the_person_gave() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let ledger = Ledger::open(&path).unwrap();
        let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
        let task = ledger.task_add(project.id, "Work", "Do it.", 1).unwrap();
        assert_eq!(task.given_by, None);
        ledger.task_set_given_by(task.id, Some(7)).unwrap();
        assert_eq!(ledger.task(task.id).unwrap().unwrap().given_by, Some(7));
        ledger.task_set_given_by(task.id, None).unwrap();
        assert_eq!(ledger.task(task.id).unwrap().unwrap().given_by, None);
        drop(ledger);
        let old = Connection::open(&path).unwrap();
        old.execute_batch(BEFORE_NO_GIT).unwrap();
        old.execute_batch("ALTER TABLE tasks DROP COLUMN given_by; DROP TABLE seat_processes; PRAGMA user_version = 12;").unwrap();
        drop(old);

        // It opens, and a task that was there is one the person gave: nothing said otherwise.
        let ledger = Ledger::open(&path).unwrap();
        assert_eq!(ledger.task(task.id).unwrap(), Some(task));
        let version: i64 = Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn a_store_of_the_thirteenth_layout_gets_no_process_written_down() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let ledger = Ledger::open(&path).unwrap();
        let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
        let member = ledger
            .member_add(&NewMember { project_id: project.id, name: "w1", role: MemberRole::Worker, harness: "pi", model: None, args: &[], pass: "p" }, 1)
            .unwrap();
        let seen = |unique: u64, version: u32| SeenProcess { boot: "boot-1".to_owned(), pid: 4242, unique, version, closed: Closed::No, terminal: 7 };
        // Each identity once, however often it is seen; a unique id of the whole 64 bits.
        ledger.member_process_seen(member.id, &seen(7, 1)).unwrap();
        ledger.member_process_seen(member.id, &seen(7, 1)).unwrap();
        ledger.member_process_seen(member.id, &seen(7, 2)).unwrap();
        ledger.member_process_seen(member.id, &seen(u64::MAX, 3)).unwrap();
        assert_eq!(ledger.member_processes(member.id).unwrap().len(), 3);
        assert!(ledger.member_processes(member.id).unwrap().contains(&seen(u64::MAX, 3)));
        // Some of them named, to be forgotten: they go, and the rest stays.
        ledger.member_processes_drop(member.id, "boot-1", &[(7, 2), (99, 1)]).unwrap();
        assert_eq!(ledger.member_processes(member.id).unwrap().len(), 2);
        ledger.member_process_seen(member.id, &seen(7, 2)).unwrap();
        // Another run of the machine: its rows go, and this run's stay.
        let earlier = SeenProcess { boot: "boot-0".to_owned(), pid: 4242, unique: 7, version: 1, closed: Closed::No, terminal: 7 };
        ledger.member_process_seen(member.id, &earlier).unwrap();
        assert_eq!(ledger.member_processes(member.id).unwrap().len(), 4);
        ledger.member_processes_forget_other_runs("boot-1").unwrap();
        assert_eq!(ledger.member_processes(member.id).unwrap().len(), 3);
        ledger.member_processes_forget(member.id).unwrap();
        assert!(ledger.member_processes(member.id).unwrap().is_empty());
        ledger.member_process_seen(member.id, &seen(7, 1)).unwrap();
        drop(ledger);
        let old = Connection::open(&path).unwrap();
        old.execute_batch(BEFORE_NO_GIT).unwrap();
        old.execute_batch("DROP TABLE seat_processes; PRAGMA user_version = 13;").unwrap();
        drop(old);

        let ledger = Ledger::open(&path).unwrap();
        assert!(ledger.member_processes(member.id).unwrap().is_empty());
        // A store of the fourteenth layout has the rows, and none of them is marked as of
        // a terminal a host ended; marked, they stay so, and new ones are not.
        ledger.member_process_seen(member.id, &seen(7, 1)).unwrap();
        drop(ledger);
        let old = Connection::open(&path).unwrap();
        old.execute_batch(BEFORE_NO_GIT).unwrap();
        old.execute_batch(
            "ALTER TABLE seat_processes DROP COLUMN terminal; ALTER TABLE seat_processes DROP COLUMN closed; PRAGMA user_version = 14;",
        )
        .unwrap();
        drop(old);
        let ledger = Ledger::open(&path).unwrap();
        // And of no terminal that is known: the terminal was not written then.
        let of_no_terminal = SeenProcess { terminal: 0, ..seen(7, 1) };
        assert_eq!(ledger.member_processes(member.id).unwrap(), std::slice::from_ref(&of_no_terminal));
        drop(ledger);
        // A store of the fifteenth layout has the mark, and no terminal with its rows.
        let old = Connection::open(&path).unwrap();
        old.execute_batch(BEFORE_NO_GIT).unwrap();
        old.execute_batch("ALTER TABLE seat_processes DROP COLUMN terminal; PRAGMA user_version = 15;").unwrap();
        drop(old);
        let ledger = Ledger::open(&path).unwrap();
        assert_eq!(ledger.member_processes(member.id).unwrap(), [of_no_terminal]);
        // Marked terminal by terminal: a host that ended one terminal says nothing of the
        // rows of another, and a row written afterwards is not marked.
        ledger.member_process_seen(member.id, &SeenProcess { terminal: 8, ..seen(8, 1) }).unwrap();
        ledger.member_process_seen(member.id, &SeenProcess { terminal: 9, ..seen(9, 1) }).unwrap();
        ledger.member_processes_closed(member.id, 8).unwrap();
        ledger.member_process_seen(member.id, &SeenProcess { terminal: 8, ..seen(10, 1) }).unwrap();
        let marks = |ledger: &Ledger| -> Vec<(u64, Closed)> {
            ledger.member_processes(member.id).unwrap().iter().map(|row| (row.unique, row.closed)).collect()
        };
        assert_eq!(marks(&ledger), [(7, Closed::No), (8, Closed::ByAHost), (9, Closed::No), (10, Closed::No)]);
        let version: i64 = Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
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
            Project {
                name: "The demo".to_owned(),
                description: Some("what it is for".to_owned()),
                ..project.clone()
            }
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
                    args: &["-a".to_owned(), "never".to_owned()],
                    pass: "s-1",
                },
                1,
            )
            .unwrap();
        ledger
            .member_change(member.id, "claude", None, &["--permission-mode".to_owned(), "x y".to_owned()])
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
    fn a_store_from_a_newer_consensflow_is_not_opened() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        drop(Ledger::open(&path).unwrap());
        Connection::open(&path)
            .unwrap()
            .pragma_update(None, "user_version", 99)
            .unwrap();
        assert!(matches!(
            Ledger::open(&path),
            Err(LedgerError::Newer { found: 99, .. })
        ));
    }
}
