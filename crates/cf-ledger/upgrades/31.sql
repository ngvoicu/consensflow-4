-- From layout 30 to 31 (ARCH-08): missing performance indexes, feature provenance,
-- task dependencies, caller-scoped idempotent operation receipts, two-phase stop-confirmed
-- failover handoffs, quota cooldowns, and revocable per-run task grants.
ALTER TABLE tasks ADD COLUMN parent_feature_id INTEGER REFERENCES tasks(id);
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
