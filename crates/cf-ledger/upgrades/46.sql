-- Layout 46. Project-scoped Native Specs (`project_specs`, `spec_criteria`,
-- `spec_task_links`, `spec_memory_links`) and CF4 Memory Maintenance columns on
-- `project_memory` (`source_cancelled`, `withdrawn_at_ms`, `withdrawn_by_name`,
-- `withdrawn_by_role` + all-NULL/all-NOT-NULL CHECK invariant, `[OE-10]`/`[OE-11]`).
-- Foreign keys are off while upgrades run (`Ledger::prepared`), so rebuilding
-- `project_memory` under a temporary name preserves IDs, `sqlite_sequence`
-- high-water mark, and self-references while backfilling `source_cancelled = 1`
-- for existing entries citing a cancelled task.
CREATE TEMP TABLE _cf4_pm_seq AS
    SELECT seq FROM sqlite_sequence WHERE name = 'project_memory';
CREATE TABLE project_memory_new (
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
INSERT INTO project_memory_new (
    id, project_id, seq, author_id, author_name, author_role, created_at_ms,
    origin, scope, source_task_id, kind, topic, summary, limitation, basis,
    task_outcome, attempt, verdict, supersedes_id,
    source_cancelled, withdrawn_at_ms, withdrawn_by_name, withdrawn_by_role
)
SELECT
    m.id, m.project_id, m.seq, m.author_id, m.author_name, m.author_role, m.created_at_ms,
    m.origin, m.scope, m.source_task_id, m.kind, m.topic, m.summary, m.limitation, m.basis,
    m.task_outcome, m.attempt, m.verdict, m.supersedes_id,
    CASE WHEN EXISTS (
        SELECT 1 FROM tasks AS t
        WHERE t.id = m.source_task_id AND t.project_id = m.project_id AND t.state = 'cancelled'
    ) THEN 1 ELSE 0 END,
    NULL, NULL, NULL
FROM project_memory AS m;
DROP TABLE project_memory;
ALTER TABLE project_memory_new RENAME TO project_memory;
DELETE FROM sqlite_sequence
    WHERE name = 'project_memory' AND NOT EXISTS (SELECT 1 FROM _cf4_pm_seq);
UPDATE sqlite_sequence
    SET seq = MAX(seq, (SELECT seq FROM _cf4_pm_seq))
    WHERE name = 'project_memory' AND EXISTS (SELECT 1 FROM _cf4_pm_seq);
INSERT INTO sqlite_sequence (name, seq)
    SELECT 'project_memory', seq FROM _cf4_pm_seq
    WHERE NOT EXISTS (SELECT 1 FROM sqlite_sequence WHERE name = 'project_memory');
DROP TABLE _cf4_pm_seq;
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
