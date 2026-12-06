-- The store's layout 31 (2026-12-05, v4.0.0-alpha.1), as it was made new: kept to test bringing
-- a store of it up to the current one. Never changed.
CREATE TABLE projects (
    id            INTEGER PRIMARY KEY,
    slug          TEXT NOT NULL UNIQUE,
    name          TEXT NOT NULL,
    dir           TEXT NOT NULL UNIQUE,
    created_at_ms INTEGER NOT NULL,
    description   TEXT
);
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
CREATE TABLE turns_under_way (
    member_id    INTEGER PRIMARY KEY REFERENCES members(id) ON DELETE CASCADE,
    began_at_ms  INTEGER NOT NULL,
    read_message INTEGER,
    cut_by       INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE switches (
    member_id   INTEGER PRIMARY KEY REFERENCES members(id) ON DELETE CASCADE,
    harness     TEXT NOT NULL,
    model       TEXT,
    effort      TEXT,
    model_name  TEXT,
    asked_at_ms INTEGER NOT NULL
);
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
