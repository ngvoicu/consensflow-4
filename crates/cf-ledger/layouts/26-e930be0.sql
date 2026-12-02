-- The store's layout 26 as the build of e930be0 (2026-12-02) made it new, the second of two: the
-- first with a hand-over a later Switch replaced, what a conversation's last terminal was started
-- on, and a member's turn under way. Kept to test bringing a store of it up. Never changed.
-- A project: a folder the person added. Its short name names it to cf4 and never changes;
-- its name and description are the person's own, to show it by. approvals: human approval
-- required, the person's setting: what one team member writes to another waits for them.
CREATE TABLE projects (
    id            INTEGER PRIMARY KEY,
    slug          TEXT NOT NULL UNIQUE,
    name          TEXT NOT NULL,
    dir           TEXT NOT NULL UNIQUE,
    created_at_ms INTEGER NOT NULL,
    description   TEXT,
    approvals     INTEGER NOT NULL DEFAULT 0
);
-- A team member: its role, the harness it runs on, and the pass its terminal is handed.
-- One the person stopped stays stopped when the host is started again. own_hands: a Chief's
-- or a lead's 'do with your own hands', set by the person. tier: the work tier of a member that
-- takes tasks (critical, complex, standard, light); none for a Chief or a lead. model: what its
-- launch passes (Devin's id with the effort in it, Pi's provider/id); effort: the effort picked
-- from the model's list; model_name: the model as its harness's list names it. None of the
-- three: the harness's own.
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
    route_asked   TEXT
);
-- A message. To and from a member, or the person where none is named; from the board where
-- from_board is set. read_at_ms is the receipt: the member's own read. said_unreached:
-- somebody was told it did not get to its member, and is told when it is read after all.
-- approval: 0 none was needed, 1 it waits for the person's approval and is not delivered, 2
-- approved, 3 declined and never delivered. superseded: a Switch's hand-over that a later Switch
-- replaced before it was read: kept, and never brought.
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
    approval       INTEGER NOT NULL DEFAULT 0,
    superseded     INTEGER NOT NULL DEFAULT 0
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
-- A team member holds one task in hand at a time: a worker its task, a lead its feature. A
-- lead's features that are finished, checked or sent back to it are not in its hand. The
-- board's rules say so before they write; the store says so too, for the call that got past
-- the rules. A task in line for a busy worker is not in its hand either.
CREATE UNIQUE INDEX one_open_task_a_member ON tasks (assignee)
    WHERE assignee IS NOT NULL AND state NOT IN ('backlog', 'lined', 'finished', 'checked', 'reopened');

