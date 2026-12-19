//! SQLite schema DDL, layout constants, row decoders, and column helpers (`ARCH-25`).

use cf_proto::{MemberRole, MessageKind, TaskOutcome, TaskState, Tier, Withheld};
use rusqlite::Row;

use crate::{Check, LedgerError, Member, Message, Party, Project, Route, Task};

/// The store's layout as this code reads and writes it, made whole when the store is new.
pub const SCHEMA_VERSION: i64 = 47;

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
    include_str!("../upgrades/39.sql"),
    include_str!("../upgrades/40.sql"),
    include_str!("../upgrades/41.sql"),
    include_str!("../upgrades/42.sql"),
    include_str!("../upgrades/43.sql"),
    include_str!("../upgrades/44.sql"),
    include_str!("../upgrades/45.sql"),
    include_str!("../upgrades/46.sql"),
    include_str!("../upgrades/47.sql"),
];

/// The layout whose upgrade makes every member independent: before its SQL runs, each former
/// backup is given the roles it served under ([`crate::migrate`]).
pub(crate) const INDEPENDENT_MEMBERS: i64 = 47;

pub(crate) const SCHEMA: &str = "
-- A project: a folder the person added. Its short name names it to cf4 and never changes;
-- its name and description are the person's own, to show it by. Projects may share a folder:
-- each is a board of its own, found there by its short name. archived_at_ms: when the person
-- archived it, kept whole and out of the way until restored; none while it is not.
CREATE TABLE projects (
    id             INTEGER PRIMARY KEY,
    slug           TEXT NOT NULL UNIQUE,
    name           TEXT NOT NULL,
    dir            TEXT NOT NULL,
    created_at_ms  INTEGER NOT NULL,
    description    TEXT,
    specs_on       INTEGER CHECK (specs_on IS NULL OR specs_on IN (0, 1)),
    specs_folder   TEXT,
    specs_variant  TEXT CHECK (specs_variant IS NULL OR specs_variant IN ('core', 'core-html', 'tdd', 'tdd-html')),
    archived_at_ms INTEGER,
    auto_quota_recovery INTEGER NOT NULL DEFAULT 1 CHECK (auto_quota_recovery IN (0, 1))
);
CREATE INDEX projects_dir ON projects (dir);
-- A team member: its role, the harness it runs on, and the pass its terminal is handed.
-- One the person stopped stays stopped when the host is started again. tier: the work tier of a
-- member that takes tasks (critical, complex, standard, light); none for a Chief or a lead.
-- model: what its launch passes (Devin's id with the effort in it, Pi's provider/id); effort: the effort picked
-- from the model's list; model_name: the model as its harness's list names it. None of the
-- three: the harness's own. roles: every role it holds, a JSON list, its first its role; a member
-- that takes tasks holds each at its one tier. Every member is one of its own: several may share a
-- role and tier. left_at_ms: when the person removed it from the team; its row stays for what it
-- did on the board, and the same name added again brings it back.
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
    tier          TEXT,
    effort        TEXT,
    model_name    TEXT,
    roles         TEXT NOT NULL DEFAULT '[]',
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
-- the nearest one held. outcome: how the work came out, as whoever finished or decided on it said
-- (none: not said, which reads as success); apart from state, which is where the task stands.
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
    continue_from_task_id INTEGER REFERENCES tasks(id),
    outcome       TEXT CHECK (outcome IS NULL OR outcome IN ('success', 'partial', 'blocked')),
    blind         INTEGER CHECK (blind IS NULL OR blind IN (0, 1))
);
-- A message. To and from a member, or the person where none is named; from the board where
-- from_board is set. read_at_ms is the receipt: the member's own read. said_unreached:
-- somebody was told it did not get to its member, and is told when it is read after all.
-- withheld: kept, and never brought: 1 a Switch's hand-over that a later Switch replaced before
-- it was read; 2 declined by the person, when the board still had human approval (layout 26 and
-- before). 4: a question about a task deleted since, closed with it: never brought nor answered
-- again. 3: a Counsel's draft to the Chief, waiting for the person's approval. revision: how many
-- times its Counsel wrote such a draft again, in place; the person approves the revision reviewed.
-- archived_task_id: the task it was about, once that task is deleted (its task_id is then none):
-- read by its history alone, never by what is still to deliver, read or answer. Not a key: the
-- task is gone. None for every message of a task deleted before layout 40: never guessed.
-- subject_member_id: the member a board diagnostic/alert message is about (none for regular
-- person/member messages or pre-layout-45 rows), so sibling Counsels never read another
-- Counsel's board-to-person alerts.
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
    revision       INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    archived_task_id INTEGER,
    subject_member_id INTEGER REFERENCES members(id)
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
-- A reminder sent to a member's terminal by its harness's own command (Codex's queue), whose fate
-- is not known: one for a member and task at a time, under task 0 for the member's own, as in
-- conversations. Written before the command starts; while it stands, nothing more is sent or typed
-- for that member and task. head: the message at the head of its inbox then: a record, not a key.
-- run_gen, thread: the run of the terminal it was sent from, and the conversation it named.
CREATE TABLE reminders (
    member_id  INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    task_id    INTEGER NOT NULL DEFAULT 0,
    head       INTEGER NOT NULL,
    run_gen    INTEGER NOT NULL,
    thread     TEXT NOT NULL,
    sent_at_ms INTEGER NOT NULL,
    PRIMARY KEY (member_id, task_id)
);
-- A Chief's or a lead's earlier conversations, each ended by a Switch: on which harness, by
-- the harness's own name for it (none where the harness had not named it), what it ran on, when
-- it began and ended, and whether a turn of it was cut off. Read by cf4 history, from the
-- harness's own record. archived_task_id: as a message's, the task it was of, once deleted.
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
    task_id     INTEGER REFERENCES tasks(id),
    archived_task_id INTEGER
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
    skip_history INTEGER NOT NULL DEFAULT 0 CHECK (skip_history IN (0, 1))
);
-- The processes of a member's terminal, as the system itself tells them apart, written down
-- while the terminal lives. A host that comes after one that was killed knows by these what
-- that terminal left running. boot names the run of the machine: unique ids and versions
-- begin again with each. terminal: the unique id of that terminal's own program. closed:
-- a host itself ended that terminal while it lived (see Closed). task_id: the task the terminal
-- was of, where known. Not a key: it outlives the task. left_alone_said: the member's line said
-- already that this process was left alone, and does not say it again while it runs.
CREATE TABLE member_processes (
    member_id INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    boot      TEXT NOT NULL,
    pid       INTEGER NOT NULL,
    unique_id INTEGER NOT NULL,
    version   INTEGER NOT NULL,
    closed    INTEGER NOT NULL DEFAULT 0,
    terminal  INTEGER NOT NULL DEFAULT 0,
    task_id   INTEGER,
    left_alone_said INTEGER NOT NULL DEFAULT 0 CHECK (left_alone_said IN (0, 1)),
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
CREATE INDEX messages_of_project_task ON messages (project_id, coalesce(task_id, archived_task_id), id);
CREATE INDEX messages_by_task ON messages (task_id);
CREATE INDEX messages_by_subject ON messages (subject_member_id);
CREATE INDEX earlier_conversations_of_member ON earlier_conversations (member_id, id);
CREATE INDEX earlier_conversations_by_task ON earlier_conversations (member_id, task_id, id);
CREATE INDEX earlier_conversations_by_task_id ON earlier_conversations (task_id);
CREATE TABLE task_dependencies (
    task_id       INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    needs_task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    PRIMARY KEY (task_id, needs_task_id)
);
CREATE INDEX task_dependencies_by_needs ON task_dependencies (needs_task_id);
-- A ledger open has its own generation, even when the process-local run counter restarts.
CREATE TABLE host_generation (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    host_open INTEGER NOT NULL CHECK (typeof(host_open) = 'integer')
);
INSERT INTO host_generation VALUES (1, 0);
-- A task id can outlive the task. Its original stop must still guard the retired key.
CREATE TABLE stop_protections (
    id           INTEGER PRIMARY KEY,
    member_id    INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    task_id      INTEGER,
    pane_id      TEXT NOT NULL,
    run_gen      INTEGER NOT NULL,
    host_open    INTEGER NOT NULL,
    stage_id     INTEGER,
    proven_at_ms INTEGER,
    UNIQUE (host_open, pane_id, run_gen)
);
CREATE INDEX stop_protections_by_key ON stop_protections (member_id, task_id, proven_at_ms);
-- A task's move from one member to another that someone asked for (never the board's own), staged
-- before the run it leaves is stopped and made only once that stop is proven. after_turn: it
-- waits for that run's turn to end. asked_by: who asked, 0 for the person. blocked: frozen, its
-- stop not proven; nothing moves or starts until an explicit recovery with a matching proof.
CREATE TABLE pending_handoffs (
    stage_id      INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id       INTEGER NOT NULL UNIQUE REFERENCES tasks(id) ON DELETE CASCADE,
    from_member   INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    to_member     INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    why           TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    after_turn    INTEGER NOT NULL DEFAULT 0,
    asked_by      INTEGER,
    protection_id INTEGER REFERENCES stop_protections(id) ON DELETE CASCADE,
    blocked       INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX pending_handoffs_by_from_member ON pending_handoffs (from_member);
CREATE INDEX pending_handoffs_by_to_member ON pending_handoffs (to_member);
CREATE INDEX pending_handoffs_by_protection ON pending_handoffs (protection_id);
CREATE TABLE operation_receipts (
    caller_scope   TEXT NOT NULL,
    op_id          TEXT NOT NULL,
    request_digest TEXT NOT NULL,
    reply_json     TEXT,
    interrupted_json TEXT,
    created_at_ms  INTEGER NOT NULL,
    state          TEXT NOT NULL DEFAULT 'final',
    stage_id       INTEGER UNIQUE REFERENCES pending_handoffs(stage_id) ON DELETE CASCADE,
    CHECK ((state = 'pending' AND reply_json IS NULL AND interrupted_json IS NOT NULL AND stage_id IS NOT NULL)
        OR (state = 'final' AND reply_json IS NOT NULL AND interrupted_json IS NULL AND stage_id IS NULL)),
    PRIMARY KEY (caller_scope, op_id)
);
CREATE INDEX operation_receipts_created_at ON operation_receipts (created_at_ms);
-- A member's usage or credit block: from a refusal of its own run, as its harness's record
-- confirms it, until an attempt the person allowed is seen to succeed. Nothing else ends it: no
-- time, message, reconnect, new work or transfer. One incident a member at a time; an incident's
-- number is never used again. blocked_at_ms: its first refusal; kind, heading, at_ms and
-- provider_reset_ms: its latest, and the reset its provider stated (none where it stated none).
-- told: its one notice was written. target_task_id: the work its retry is for, the earliest it
-- interrupted that is still the member's, in hand and not reported done (none for a standing
-- seat's own run, or when there is none). version: moves on with every change of its retry and
-- target, so that what a caller read before is stale. retry_at_ms, retry_source: its one retry
-- opportunity, at the provider's stated reset or at a time the person chose. attempt_*: the one
-- attempt claimed and not yet seen to end, the version it was claimed at, its work, the host
-- generation that claimed it, when, and what claimed it.
CREATE TABLE member_blocks (
    incident          INTEGER PRIMARY KEY AUTOINCREMENT,
    member_id         INTEGER NOT NULL UNIQUE REFERENCES members(id) ON DELETE CASCADE,
    kind              TEXT NOT NULL CHECK (kind IN ('usage', 'credit')),
    heading           TEXT NOT NULL,
    blocked_at_ms     INTEGER NOT NULL,
    at_ms             INTEGER NOT NULL,
    provider_reset_ms INTEGER,
    told              INTEGER NOT NULL DEFAULT 0 CHECK (told IN (0, 1)),
    target_task_id    INTEGER,
    version           INTEGER NOT NULL DEFAULT 0,
    retry_at_ms       INTEGER,
    retry_source      TEXT CHECK (retry_source IN ('provider', 'owner', 'automatic')),
    attempt_version   INTEGER,
    attempt_task_id   INTEGER,
    attempt_host_open INTEGER,
    attempt_at_ms     INTEGER,
    attempt_trigger   TEXT CHECK (attempt_trigger IN ('manual', 'scheduled', 'verify_access')),
    CHECK (attempt_trigger != 'verify_access' OR attempt_task_id IS NULL),
    CHECK ((retry_at_ms IS NULL) = (retry_source IS NULL)),
    CHECK ((attempt_version IS NULL) = (attempt_host_open IS NULL)
        AND (attempt_version IS NULL) = (attempt_at_ms IS NULL)
        AND (attempt_version IS NULL) = (attempt_trigger IS NULL)),
    CHECK (retry_at_ms IS NULL OR attempt_version IS NULL)
);
CREATE INDEX member_blocks_by_target ON member_blocks (target_task_id);
CREATE INDEX member_blocks_by_attempt ON member_blocks (attempt_task_id);
-- The target change already advances the version. An access check cannot recover
-- a task that became eligible while the check was running.
CREATE TRIGGER member_block_verify_target AFTER UPDATE OF target_task_id ON member_blocks
WHEN NEW.attempt_trigger = 'verify_access' AND NEW.target_task_id IS NOT NULL BEGIN
    UPDATE member_blocks SET attempt_version = NULL, attempt_task_id = NULL, attempt_host_open = NULL,
        attempt_at_ms = NULL, attempt_trigger = NULL WHERE incident = NEW.incident;
END;
-- The work an incident interrupted, while it is still its member's and in hand: each task its
-- member's refused runs held, from when. not_moved_to: the member a move of it was asked to, which
-- was not made.
CREATE TABLE member_block_tasks (
    incident          INTEGER NOT NULL REFERENCES member_blocks(incident) ON DELETE CASCADE,
    task_id           INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    interrupted_at_ms INTEGER NOT NULL,
    not_moved_to      INTEGER REFERENCES members(id) ON DELETE SET NULL,
    PRIMARY KEY (incident, task_id)
);
CREATE INDEX member_block_tasks_by_task ON member_block_tasks (task_id);
CREATE INDEX member_block_tasks_by_not_moved_to ON member_block_tasks (not_moved_to);
-- A refused attempt whose work was moved to another member, or whose seat's runs were exchanged
-- with its backup's (before layout 47): kept for where the work came from, whatever became of the
-- refused member since. Never a block. moved_by: who moved it, 0 the person, none the board's own
-- move of an earlier build. resolved_at_ms: when it was moved; none where no build wrote it down.
CREATE TABLE refusal_provenance (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    member_id         INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    task_id           INTEGER REFERENCES tasks(id) ON DELETE CASCADE,
    kind              TEXT NOT NULL CHECK (kind IN ('usage', 'credit')),
    heading           TEXT NOT NULL,
    at_ms             INTEGER NOT NULL,
    provider_reset_ms INTEGER,
    resolution        TEXT NOT NULL CHECK (resolution IN ('moved', 'swapped')),
    to_member_id      INTEGER REFERENCES members(id) ON DELETE SET NULL,
    moved_by          INTEGER,
    resolved_at_ms    INTEGER,
    CHECK (resolution = 'moved' OR task_id IS NULL)
);
CREATE INDEX refusal_provenance_by_task ON refusal_provenance (task_id);
CREATE INDEX refusal_provenance_by_member ON refusal_provenance (member_id);
CREATE INDEX refusal_provenance_by_target ON refusal_provenance (to_member_id);
-- Work that leaves its blocked member's hand (reassigned, cancelled, finished, put back in line or
-- deleted) leaves the incident: an attempt on it is over and counts for nothing, however it ends.
-- Whenever the work the retry is for changes (that work left or was reported done, or earlier
-- work came back to be worked on), its schedule is withdrawn and every key read before is stale;
-- an attempt under way stays on the work it was claimed for. A retry whose work is unchanged is
-- left as it was.
CREATE TRIGGER member_block_work_changed AFTER UPDATE OF assignee, state ON tasks
WHEN NEW.assignee IS NOT OLD.assignee OR NEW.state IS NOT OLD.state BEGIN
    UPDATE member_blocks SET attempt_version = NULL, attempt_task_id = NULL, attempt_host_open = NULL,
        attempt_at_ms = NULL, attempt_trigger = NULL, version = version + 1
    WHERE attempt_task_id = NEW.id
        AND (member_id IS NOT NEW.assignee OR NEW.state NOT IN ('queued', 'working', 'waiting', 'done'));
    DELETE FROM member_block_tasks WHERE task_id = NEW.id
        AND (NEW.state NOT IN ('queued', 'working', 'waiting', 'done')
            OR incident NOT IN (SELECT incident FROM member_blocks WHERE member_id IS NEW.assignee));
    UPDATE member_blocks SET retry_at_ms = NULL, retry_source = NULL, version = version + 1,
        target_task_id = (SELECT x.task_id FROM member_block_tasks AS x JOIN tasks AS t ON t.id = x.task_id
            WHERE x.incident = member_blocks.incident AND t.state IN ('queued', 'working', 'waiting')
            ORDER BY x.interrupted_at_ms, x.task_id LIMIT 1)
    WHERE member_id IN (OLD.assignee, NEW.assignee) AND target_task_id IS NOT (
        SELECT x.task_id FROM member_block_tasks AS x JOIN tasks AS t ON t.id = x.task_id
        WHERE x.incident = member_blocks.incident AND t.state IN ('queued', 'working', 'waiting')
        ORDER BY x.interrupted_at_ms, x.task_id LIMIT 1);
END;
CREATE TRIGGER member_block_work_deleted BEFORE DELETE ON tasks BEGIN
    UPDATE member_blocks SET attempt_version = NULL, attempt_task_id = NULL, attempt_host_open = NULL,
        attempt_at_ms = NULL, attempt_trigger = NULL, version = version + 1
    WHERE attempt_task_id = OLD.id;
    DELETE FROM member_block_tasks WHERE task_id = OLD.id;
    UPDATE member_blocks SET retry_at_ms = NULL, retry_source = NULL, version = version + 1,
        target_task_id = (SELECT x.task_id FROM member_block_tasks AS x JOIN tasks AS t ON t.id = x.task_id
            WHERE x.incident = member_blocks.incident AND t.state IN ('queued', 'working', 'waiting')
            ORDER BY x.interrupted_at_ms, x.task_id LIMIT 1)
    WHERE member_id = OLD.assignee AND target_task_id IS NOT (
        SELECT x.task_id FROM member_block_tasks AS x JOIN tasks AS t ON t.id = x.task_id
        WHERE x.incident = member_blocks.incident AND t.state IN ('queued', 'working', 'waiting')
        ORDER BY x.interrupted_at_ms, x.task_id LIMIT 1);
END;
-- A member stopped or started again, or run on another harness, model, effort or arguments: no
-- retry scheduled or under way before is current. The incident stays until an attempt succeeds.
CREATE TRIGGER member_block_runs_changed AFTER UPDATE OF stopped, harness, model, effort, args ON members
WHEN NEW.stopped IS NOT OLD.stopped OR NEW.harness IS NOT OLD.harness OR NEW.model IS NOT OLD.model
    OR NEW.effort IS NOT OLD.effort OR NEW.args IS NOT OLD.args BEGIN
    UPDATE member_blocks SET retry_at_ms = NULL, retry_source = NULL, attempt_version = NULL,
        attempt_task_id = NULL, attempt_host_open = NULL, attempt_at_ms = NULL, attempt_trigger = NULL,
        version = version + 1
    WHERE member_id = NEW.id;
END;
-- A timed rest of a member, for what is no usage or credit refusal: a model that is unavailable,
-- or its harness's errors in a row. It holds the member out of new work until until_ms.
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
CREATE TABLE task_checks (
    task_id   INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    target_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    PRIMARY KEY (task_id, target_id),
    CHECK (task_id <> target_id)
);
CREATE INDEX checks_by_target ON task_checks (target_id);
CREATE TABLE project_memory (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id        INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    seq               INTEGER NOT NULL CHECK (seq > 0),
    author_id         INTEGER REFERENCES members(id),
    author_name       TEXT NOT NULL,
    author_role       TEXT NOT NULL,
    created_at_ms     INTEGER NOT NULL,
    origin            TEXT NOT NULL CHECK (origin IN ('save', 'finish', 'check')),
    scope             TEXT NOT NULL CHECK (scope IN ('project', 'task')),
    source_task_id    INTEGER REFERENCES tasks(id) ON DELETE SET NULL,
    kind              TEXT NOT NULL CHECK (kind IN ('decision', 'finding', 'attempt', 'verification')),
    topic             TEXT NOT NULL CHECK (topic IN ('requirement', 'choice', 'change', 'risk', 'test', 'gap')),
    summary           TEXT CHECK (summary IS NULL OR length(CAST(summary AS BLOB)) BETWEEN 1 AND 1024),
    limitation        TEXT NOT NULL DEFAULT 'unknown' CHECK (limitation IN ('unknown', 'partial', 'sample', 'environment', 'none_stated')),
    basis             TEXT NOT NULL DEFAULT 'reported' CHECK (basis IN ('reported', 'observed')),
    task_outcome      TEXT CHECK (task_outcome IS NULL OR task_outcome IN ('success', 'partial', 'blocked')),
    attempt           TEXT CHECK ((kind = 'attempt' AND attempt IS NOT NULL AND attempt IN ('tried', 'failed', 'succeeded', 'cancelled')) OR (kind <> 'attempt' AND attempt IS NULL)),
    verdict           TEXT CHECK ((kind = 'verification' AND verdict IS NOT NULL AND verdict IN ('pass', 'fail', 'inconclusive', 'not_run')) OR (kind <> 'verification' AND verdict IS NULL)),
    supersedes_id     INTEGER UNIQUE REFERENCES project_memory(id) ON DELETE SET NULL,
    source_cancelled  INTEGER NOT NULL DEFAULT 0 CHECK (source_cancelled IN (0, 1)),
    withdrawn_at_ms   INTEGER,
    withdrawn_by_name TEXT,
    withdrawn_by_role TEXT,
    UNIQUE (project_id, seq),
    CHECK (scope = 'task' OR (source_task_id IS NULL AND origin = 'save')),
    CHECK ((withdrawn_at_ms IS NULL AND withdrawn_by_name IS NULL AND withdrawn_by_role IS NULL) OR (withdrawn_at_ms IS NOT NULL AND withdrawn_by_name IS NOT NULL AND withdrawn_by_role IS NOT NULL))
);
CREATE INDEX memory_by_project ON project_memory (project_id, created_at_ms DESC, id DESC);
CREATE INDEX memory_by_author ON project_memory (author_id);
CREATE INDEX memory_by_source ON project_memory (source_task_id);
CREATE TABLE project_specs (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id      INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    slug            TEXT NOT NULL,
    title           TEXT NOT NULL,
    status          TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'paused', 'completed', 'archived')),
    priority        TEXT NOT NULL DEFAULT 'medium' CHECK (priority IN ('high', 'medium', 'low')),
    objective       TEXT NOT NULL DEFAULT '',
    body_md         TEXT NOT NULL DEFAULT '',
    milestones_json TEXT NOT NULL DEFAULT '[]',
    created_at_ms   INTEGER NOT NULL,
    updated_at_ms   INTEGER NOT NULL,
    UNIQUE (project_id, slug)
);
CREATE INDEX project_specs_by_project ON project_specs (project_id, updated_at_ms DESC, id DESC);
CREATE TABLE spec_criteria (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    spec_id        INTEGER NOT NULL REFERENCES project_specs(id) ON DELETE CASCADE,
    seq            INTEGER NOT NULL CHECK (seq > 0),
    text           TEXT NOT NULL,
    accepted       INTEGER NOT NULL DEFAULT 0 CHECK (accepted IN (0, 1)),
    accepted_by    TEXT,
    accepted_at_ms INTEGER,
    needs_recheck  INTEGER NOT NULL DEFAULT 0 CHECK (needs_recheck IN (0, 1)),
    updated_at_ms  INTEGER NOT NULL,
    UNIQUE (spec_id, seq),
    CHECK ((accepted = 1 AND accepted_by IS NOT NULL AND accepted_at_ms IS NOT NULL) OR (accepted = 0 AND accepted_by IS NULL AND accepted_at_ms IS NULL))
);
CREATE TABLE spec_task_links (
    spec_id INTEGER NOT NULL REFERENCES project_specs(id) ON DELETE CASCADE,
    task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    PRIMARY KEY (spec_id, task_id)
);
CREATE INDEX spec_task_links_by_task ON spec_task_links (task_id);
CREATE TABLE spec_memory_links (
    spec_id   INTEGER NOT NULL REFERENCES project_specs(id) ON DELETE CASCADE,
    memory_id INTEGER NOT NULL REFERENCES project_memory(id) ON DELETE CASCADE,
    PRIMARY KEY (spec_id, memory_id)
);
CREATE INDEX spec_memory_links_by_memory ON spec_memory_links (memory_id);
";

/// In `conversations.task_id` and `reminders.task_id`: the member's own, not a task's. Tasks are
/// numbered from 1.
pub(crate) const NO_TASK: i64 = 0;

/// In `tasks.given_by`: the person, who is not a member. Members are numbered from 1.
pub(crate) const THE_PERSON: i64 = 0;

pub(crate) const PROJECT_COLS: &str =
    "id, slug, name, dir, description, specs_on, specs_folder, specs_variant, archived_at_ms, created_at_ms, auto_quota_recovery";
pub(crate) const MEMBER_COLS: &str = "id, project_id, name, role, harness, model, args, pass, stopped, tier, effort, \
     model_name, roles, left_at_ms";
pub(crate) const TASK_COLS: &str =
    "id, project_id, title, brief, state, assignee, result, nudged, told, said, given_by, updated_at_ms, \
     checked, checked_by, first_given_to, route_role, route_tier, route_asked, parent_feature_id, lined_seq, \
     continue_from_task_id, outcome, blind";
/// A message's columns as [`message_row`] reads them, with `$task` for the task it is about.
macro_rules! message_cols {
    ($task:literal) => {
        concat!(
            "id, project_id, to_member, from_member, from_board, ",
            $task,
            ", kind, body, reply_to, created_at_ms, read_at_ms, said_unreached, withheld, revision, subject_member_id"
        )
    };
}
/// A message as what is still to deliver, read or answer reads it: about its task while the
/// task is on the board, and about none once it is deleted.
pub(crate) const MESSAGE_COLS: &str = message_cols!("task_id");
/// A message as its history reads it: about its task, deleted since or not.
pub(crate) const HISTORY_MESSAGE_COLS: &str = message_cols!("coalesce(task_id, archived_task_id)");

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
    MemberRole::from_stored_word(text).ok_or_else(|| LedgerError::Unknown(format!("team member role {text:?}")))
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

pub(crate) fn outcome_from(text: Option<String>) -> Result<Option<TaskOutcome>, LedgerError> {
    text.map(|text| TaskOutcome::from_word(&text).ok_or_else(|| LedgerError::Unknown(format!("task outcome {text:?}"))))
        .transpose()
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
        archived: row.get::<_, Option<i64>>(8)?.is_some(),
        created_at_ms: from_ms(row.get(9)?),
        auto_quota_recovery: row.get(10)?,
    })
}

pub(crate) fn member_row(row: &Row<'_>) -> Raw<Member> {
    let role: String = row.get(3)?;
    let args: String = row.get(6)?;
    let (id, project_id, name) = (row.get(0)?, row.get(1)?, row.get(2)?);
    let (harness, model, pass) = (row.get(4)?, row.get(5)?, row.get(7)?);
    let stopped: i64 = row.get(8)?;
    let tier: Option<String> = row.get(9)?;
    let (effort, model_name) = (row.get(10)?, row.get(11)?);
    let roles: String = row.get(12)?;
    let left_at: Option<i64> = row.get(13)?;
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
            tier: tier_from(tier)?,
            effort,
            model_name,
            scope: None,
            roles: roles_from(&roles)?,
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
    let outcome = match outcome_from(row.get(21)?) {
        Ok(outcome) => outcome,
        Err(e) => return Ok(Err(e)),
    };
    let blind = match row.get::<_, Option<i64>>(22)? {
        None => None,
        Some(0) => Some(false),
        Some(1) => Some(true),
        Some(other) => return Ok(Err(LedgerError::Unknown(format!("task blind flag {other}")))),
    };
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
        outcome,
        blind,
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
    let subject_member_id: Option<i64> = row.get(14)?;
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
        subject_member_id,
    }))
}
