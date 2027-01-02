-- Memory and specs that the threads of a project share. A store is what they share: a thread begun from
-- another, or forked from it, is in the store of that one, a new project has a store of its own, and a
-- store goes with the last thread in it. Every thread from before keeps what it has in a store of its
-- own, forks too: nothing is merged. An id is never given again, as one of projects is.
CREATE TABLE project_stores (
    id INTEGER PRIMARY KEY AUTOINCREMENT
);
-- store_id: every project has one; it is nullable only because SQLite adds no column that is NOT NULL
-- and names another table.
ALTER TABLE projects ADD COLUMN store_id INTEGER REFERENCES project_stores(id);
CREATE INDEX projects_by_store ON projects (store_id);
INSERT INTO project_stores (id) SELECT id FROM projects ORDER BY id;
UPDATE projects SET store_id = id;
-- frozen: a conversation of the thread this one was forked from, copied as it was then. Its name is made
-- up, no harness knows it, and no record is read for it again. origin_thread: what that thread was called.
ALTER TABLE earlier_conversations ADD COLUMN frozen INTEGER NOT NULL DEFAULT 0 CHECK (frozen IN (0, 1));
ALTER TABLE earlier_conversations ADD COLUMN origin_thread TEXT CHECK ((origin_thread IS NOT NULL) = frozen);
-- SQLite changes a key only with its table, and dropping a table deletes what names its rows with it (ON
-- DELETE CASCADE): all five are set aside and put back, with the last ids given out, which are never
-- given again.
CREATE TEMP TABLE kept_memory AS SELECT * FROM project_memory;
CREATE TEMP TABLE kept_specs AS SELECT * FROM project_specs;
CREATE TEMP TABLE kept_spec_criteria AS SELECT * FROM spec_criteria;
CREATE TEMP TABLE kept_spec_task_links AS SELECT * FROM spec_task_links;
CREATE TEMP TABLE kept_spec_memory_links AS SELECT * FROM spec_memory_links;
CREATE TEMP TABLE kept_store_ids AS
    SELECT name, seq FROM sqlite_sequence WHERE name IN ('project_memory', 'project_specs', 'spec_criteria') ORDER BY rowid;
DROP TABLE project_memory;
-- seq: M-<seq> in the store. project_id: the thread it was saved in, whose member and task author_id and
-- source_task_id are; none of the three once that thread is removed. origin_thread: what the thread was
-- called then; none while it is there, as it may be renamed.
CREATE TABLE project_memory (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    store_id          INTEGER NOT NULL REFERENCES project_stores(id) ON DELETE CASCADE,
    seq               INTEGER NOT NULL CHECK (seq > 0),
    project_id        INTEGER REFERENCES projects(id) ON DELETE SET NULL,
    origin_thread     TEXT,
    author_id         INTEGER REFERENCES members(id) ON DELETE SET NULL,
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
    UNIQUE (store_id, seq),
    CHECK (project_id IS NOT NULL OR origin_thread IS NOT NULL),
    CHECK (scope = 'task' OR (source_task_id IS NULL AND origin = 'save')),
    CHECK ((withdrawn_at_ms IS NULL AND withdrawn_by_name IS NULL AND withdrawn_by_role IS NULL) OR (withdrawn_at_ms IS NOT NULL AND withdrawn_by_name IS NOT NULL AND withdrawn_by_role IS NOT NULL))
);
CREATE INDEX memory_by_store ON project_memory (store_id, created_at_ms DESC, id DESC);
CREATE INDEX memory_by_thread ON project_memory (project_id);
CREATE INDEX memory_by_author ON project_memory (author_id);
CREATE INDEX memory_by_source ON project_memory (source_task_id);
INSERT INTO project_memory (
    id, store_id, seq, project_id, author_id, author_name, author_role, created_at_ms, origin, scope,
    source_task_id, kind, topic, summary, limitation, basis, task_outcome, attempt, verdict, supersedes_id,
    source_cancelled, withdrawn_at_ms, withdrawn_by_name, withdrawn_by_role
)
SELECT id, project_id, seq, project_id, author_id, author_name, author_role, created_at_ms, origin, scope,
    source_task_id, kind, topic, summary, limitation, basis, task_outcome, attempt, verdict, supersedes_id,
    source_cancelled, withdrawn_at_ms, withdrawn_by_name, withdrawn_by_role
FROM kept_memory ORDER BY id;
DROP TABLE project_specs;
-- revision: counts the changes of what it says, so that no change made meanwhile is lost; not those of its
-- status, nor of what is accepted or linked.
CREATE TABLE project_specs (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    store_id        INTEGER NOT NULL REFERENCES project_stores(id) ON DELETE CASCADE,
    slug            TEXT NOT NULL,
    title           TEXT NOT NULL,
    status          TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'paused', 'completed', 'archived')),
    priority        TEXT NOT NULL DEFAULT 'medium' CHECK (priority IN ('high', 'medium', 'low')),
    objective       TEXT NOT NULL DEFAULT '',
    body_md         TEXT NOT NULL DEFAULT '',
    milestones_json TEXT NOT NULL DEFAULT '[]',
    revision        INTEGER NOT NULL DEFAULT 1 CHECK (revision > 0),
    created_at_ms   INTEGER NOT NULL,
    updated_at_ms   INTEGER NOT NULL,
    UNIQUE (store_id, slug)
);
CREATE INDEX project_specs_by_store ON project_specs (store_id, updated_at_ms DESC, id DESC);
INSERT INTO project_specs (
    id, store_id, slug, title, status, priority, objective, body_md, milestones_json, created_at_ms, updated_at_ms
)
SELECT id, project_id, slug, title, status, priority, objective, body_md, milestones_json, created_at_ms, updated_at_ms
FROM kept_specs ORDER BY id;
INSERT INTO spec_criteria SELECT * FROM kept_spec_criteria;
INSERT INTO spec_task_links SELECT * FROM kept_spec_task_links;
INSERT INTO spec_memory_links SELECT * FROM kept_spec_memory_links;
DELETE FROM sqlite_sequence WHERE name IN ('project_memory', 'project_specs', 'spec_criteria');
INSERT INTO sqlite_sequence (name, seq) SELECT name, seq FROM kept_store_ids;
DROP TABLE kept_store_ids;
DROP TABLE kept_spec_memory_links;
DROP TABLE kept_spec_task_links;
DROP TABLE kept_spec_criteria;
DROP TABLE kept_specs;
DROP TABLE kept_memory;
