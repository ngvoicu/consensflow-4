-- On-demand routines: one with no weekday, no time and no timezone runs only as the person runs it by
-- hand, so it is never on and has no next run. SQLite changes a check only with its table, and dropping
-- the table deletes the members and runs of its routines with it (ON DELETE CASCADE): all three are set
-- aside and put back, with the last ids given out, which are never given again.
CREATE TEMP TABLE kept_routines AS SELECT * FROM project_routines;
CREATE TEMP TABLE kept_routine_members AS SELECT * FROM project_routine_members;
CREATE TEMP TABLE kept_routine_runs AS SELECT * FROM project_routine_runs;
CREATE TEMP TABLE kept_routine_ids AS
    SELECT name, seq FROM sqlite_sequence WHERE name IN ('project_routines', 'project_routine_runs') ORDER BY rowid;
DROP TABLE project_routines;
-- A prompt sent to one to three Counsels, by itself or on demand. weekdays: a bit for each day it runs
-- on, bit 0 Monday; 0 for one on demand. times: a JSON list of "HH:MM" by the clock of timezone, an
-- IANA name, sorted, each once. paused_reason: why the board turned it off; none where the person did.
-- next_run_at_ms: none while it is off.
CREATE TABLE project_routines (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id     INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    name           TEXT NOT NULL,
    prompt         TEXT NOT NULL,
    coordinated    INTEGER NOT NULL DEFAULT 0 CHECK (coordinated IN (0, 1)),
    weekdays       INTEGER NOT NULL CHECK (weekdays BETWEEN 0 AND 127),
    times          TEXT NOT NULL,
    timezone       TEXT NOT NULL,
    timeout_min    INTEGER NOT NULL CHECK (timeout_min BETWEEN 5 AND 240),
    enabled        INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    paused_reason  TEXT,
    next_run_at_ms INTEGER,
    created_at_ms  INTEGER NOT NULL,
    updated_at_ms  INTEGER NOT NULL,
    CHECK (weekdays > 0 OR (times = '[]' AND timezone = '' AND enabled = 0 AND paused_reason IS NULL AND next_run_at_ms IS NULL)),
    CHECK (enabled = 0 OR paused_reason IS NULL)
);
CREATE INDEX project_routines_by_project ON project_routines (project_id);
CREATE INDEX project_routines_due ON project_routines (next_run_at_ms) WHERE enabled = 1;
INSERT INTO project_routines SELECT * FROM kept_routines;
INSERT INTO project_routine_members SELECT * FROM kept_routine_members;
INSERT INTO project_routine_runs SELECT * FROM kept_routine_runs;
DELETE FROM sqlite_sequence WHERE name IN ('project_routines', 'project_routine_runs');
INSERT INTO sqlite_sequence (name, seq) SELECT name, seq FROM kept_routine_ids;
DROP TABLE kept_routine_ids;
DROP TABLE kept_routine_runs;
DROP TABLE kept_routine_members;
DROP TABLE kept_routines;
