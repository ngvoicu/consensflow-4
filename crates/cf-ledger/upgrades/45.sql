-- Layout 45. Project-scoped CF4 Memory (`project_memory`), optional non-blocking check
-- references (`task_checks`), persisted blind-review isolation (`tasks.blind`, NULL on
-- pre-upgrade rows, explicitly 0 or 1 on new tasks), and subject-member attribution on
-- board diagnostic messages (`messages.subject_member_id`, NULL on pre-upgrade rows).
ALTER TABLE tasks ADD COLUMN blind INTEGER CHECK (blind IS NULL OR blind IN (0, 1));
ALTER TABLE messages ADD COLUMN subject_member_id INTEGER REFERENCES members(id);
CREATE INDEX messages_by_subject ON messages (subject_member_id);
CREATE TABLE task_checks (
    task_id   INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    target_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    PRIMARY KEY (task_id, target_id),
    CHECK (task_id <> target_id)
);
CREATE INDEX checks_by_target ON task_checks (target_id);
CREATE TABLE project_memory (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id     INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    seq            INTEGER NOT NULL CHECK (seq > 0),
    author_id      INTEGER REFERENCES members(id),
    author_name    TEXT NOT NULL,
    author_role    TEXT NOT NULL,
    created_at_ms  INTEGER NOT NULL,
    origin         TEXT NOT NULL CHECK (origin IN ('save', 'finish', 'check')),
    scope          TEXT NOT NULL CHECK (scope IN ('project', 'task')),
    source_task_id INTEGER REFERENCES tasks(id) ON DELETE SET NULL,
    kind           TEXT NOT NULL CHECK (kind IN ('decision', 'finding', 'attempt', 'verification')),
    topic          TEXT NOT NULL CHECK (topic IN ('requirement', 'choice', 'change', 'risk', 'test', 'gap')),
    summary        TEXT CHECK (summary IS NULL OR length(CAST(summary AS BLOB)) BETWEEN 1 AND 1024),
    limitation     TEXT NOT NULL DEFAULT 'unknown' CHECK (limitation IN ('unknown', 'partial', 'sample', 'environment', 'none_stated')),
    basis          TEXT NOT NULL DEFAULT 'reported' CHECK (basis IN ('reported', 'observed')),
    task_outcome   TEXT CHECK (task_outcome IS NULL OR task_outcome IN ('success', 'partial', 'blocked')),
    attempt        TEXT CHECK ((kind = 'attempt' AND attempt IS NOT NULL AND attempt IN ('tried', 'failed', 'succeeded', 'cancelled')) OR (kind <> 'attempt' AND attempt IS NULL)),
    verdict        TEXT CHECK ((kind = 'verification' AND verdict IS NOT NULL AND verdict IN ('pass', 'fail', 'inconclusive', 'not_run')) OR (kind <> 'verification' AND verdict IS NULL)),
    supersedes_id  INTEGER UNIQUE REFERENCES project_memory(id) ON DELETE SET NULL,
    UNIQUE (project_id, seq),
    CHECK (scope = 'task' OR (source_task_id IS NULL AND origin = 'save'))
);
CREATE INDEX memory_by_project ON project_memory (project_id, created_at_ms DESC, id DESC);
CREATE INDEX memory_by_author ON project_memory (author_id);
CREATE INDEX memory_by_source ON project_memory (source_task_id);
