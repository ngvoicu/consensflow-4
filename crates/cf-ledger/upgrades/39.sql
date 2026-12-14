-- Layout 39. Preserve every old final reply and give each old handoff a durable identity.
ALTER TABLE pending_handoffs RENAME TO old_handoffs;
DROP INDEX pending_handoffs_by_from_member;
DROP INDEX pending_handoffs_by_to_member;
ALTER TABLE operation_receipts RENAME TO old_receipts;
DROP INDEX operation_receipts_created_at;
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
    guarded       INTEGER NOT NULL DEFAULT 0,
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
CREATE TABLE refusals (
    member_id         INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    task_id           INTEGER REFERENCES tasks(id) ON DELETE CASCADE,
    kind              TEXT NOT NULL CHECK (kind IN ('usage', 'credit')),
    heading           TEXT NOT NULL,
    at_ms             INTEGER NOT NULL,
    provider_reset_ms INTEGER,
    coverage          TEXT NOT NULL CHECK (coverage IN ('held', 'moving', 'blocked', 'moved', 'swapped')),
    held_why          TEXT,
    why_task_id       INTEGER,
    to_member_id      INTEGER REFERENCES members(id) ON DELETE SET NULL,
    moved_by          INTEGER,
    told              INTEGER NOT NULL DEFAULT 0 CHECK (task_id IS NULL OR told = 0),
    stage_id          INTEGER,
    CHECK ((coverage = 'held') = (held_why IS NOT NULL)),
    CHECK (coverage != 'moving' OR (stage_id IS NOT NULL AND task_id IS NOT NULL)),
    CHECK (coverage != 'swapped' OR task_id IS NULL),
    UNIQUE (member_id, task_id)
);
CREATE UNIQUE INDEX refusals_standing ON refusals (member_id) WHERE task_id IS NULL;
CREATE INDEX refusals_by_task ON refusals (task_id);
CREATE INDEX refusals_by_target ON refusals (to_member_id);
-- Deleting a target can cascade away a stage. Never strand a moving fact.
CREATE TRIGGER refusal_stage_deleted AFTER DELETE ON pending_handoffs BEGIN
    UPDATE refusals SET coverage = 'held', held_why = 'backup_left', stage_id = NULL, to_member_id = NULL
    WHERE task_id = OLD.task_id AND stage_id = OLD.stage_id AND coverage = 'moving';
    -- The stage can disappear without resolving the original stop.
    UPDATE refusals SET stage_id = NULL, to_member_id = NULL
    WHERE task_id = OLD.task_id AND member_id = OLD.from_member AND stage_id = OLD.stage_id AND coverage = 'blocked';
END;
-- A new guarded stage binds its protection after insertion. Only a join can
-- take over a blocked attempt that lost its stage when the target was deleted.
CREATE TRIGGER refusal_rejoin AFTER UPDATE OF protection_id ON pending_handoffs
WHEN NEW.guarded AND OLD.protection_id IS NULL AND EXISTS (
    SELECT 1 FROM refusals WHERE task_id = NEW.task_id AND member_id = NEW.from_member
        AND coverage = 'blocked' AND stage_id IS NULL
) BEGIN
    SELECT RAISE(ABORT, 'blocked handoff requires its original stop') WHERE NOT EXISTS (
        SELECT 1 FROM stop_protections WHERE id = NEW.protection_id AND member_id = NEW.from_member
            AND task_id = NEW.task_id AND stage_id IS NOT NEW.stage_id
    );
    UPDATE refusals SET stage_id = NEW.stage_id, to_member_id = NEW.to_member
    WHERE task_id = NEW.task_id AND member_id = NEW.from_member AND coverage = 'blocked' AND stage_id IS NULL;
END;
INSERT INTO pending_handoffs (task_id, from_member, to_member, why, created_at_ms)
    SELECT task_id, from_member, to_member, why, created_at_ms FROM old_handoffs ORDER BY task_id;
INSERT INTO operation_receipts (caller_scope, op_id, request_digest, reply_json, created_at_ms)
    SELECT caller_scope, op_id, request_digest, reply_json, created_at_ms FROM old_receipts;
DROP TABLE old_handoffs;
DROP TABLE old_receipts;

-- Only the complete manual-switch spellings. SQLite length and GLOB stop at NUL,
-- so reject NUL anywhere before checking the historical name alphabet.
DELETE FROM member_cooldowns WHERE reason = 'switched to backup by you'
    OR member_id IN (
        SELECT member_id FROM (
            SELECT member_id, reason, substr(reason, length('switched to backup by @') + 1) AS name
            FROM member_cooldowns
            WHERE instr(reason, char(0)) = 0
        )
        WHERE reason = 'switched to backup by @' || name
          AND length(name) BETWEEN 1 AND 32
          AND name NOT IN ('you', 'board')
          AND substr(name, 1, 1) != '-'
          AND name NOT GLOB '*[^a-z0-9-]*'
    );
