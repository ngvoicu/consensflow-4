-- Project Routines. closed_at_ms: when the person closed the project; none while it is open, and
-- none where only the host was started again, as routines go on then.
ALTER TABLE projects ADD COLUMN closed_at_ms INTEGER;
UPDATE projects SET closed_at_ms = archived_at_ms WHERE archived_at_ms IS NOT NULL;
-- origin: who a round is of, the Coordinator's own or a routine's. One of each may be active at once.
ALTER TABLE consensus_rounds ADD COLUMN origin TEXT NOT NULL DEFAULT 'manual' CHECK (origin IN ('manual', 'routine'));
DROP INDEX consensus_rounds_one_active;
CREATE UNIQUE INDEX consensus_rounds_one_active_of_origin ON consensus_rounds (project_id, origin) WHERE state = 'active';
-- A prompt sent to one to three Counsels by itself. weekdays: a bit for each day it runs on, bit 0
-- Monday. times: a JSON list of "HH:MM" by the clock of timezone, an IANA name, sorted, each once.
-- paused_reason: why the board turned it off; none where the person did. next_run_at_ms: none while
-- it is off.
CREATE TABLE project_routines (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id     INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    name           TEXT NOT NULL,
    prompt         TEXT NOT NULL,
    coordinated    INTEGER NOT NULL DEFAULT 0 CHECK (coordinated IN (0, 1)),
    weekdays       INTEGER NOT NULL CHECK (weekdays BETWEEN 1 AND 127),
    times          TEXT NOT NULL,
    timezone       TEXT NOT NULL,
    timeout_min    INTEGER NOT NULL CHECK (timeout_min BETWEEN 5 AND 240),
    enabled        INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    paused_reason  TEXT,
    next_run_at_ms INTEGER,
    created_at_ms  INTEGER NOT NULL,
    updated_at_ms  INTEGER NOT NULL,
    CHECK (enabled = 0 OR paused_reason IS NULL)
);
CREATE INDEX project_routines_by_project ON project_routines (project_id);
CREATE INDEX project_routines_due ON project_routines (next_run_at_ms) WHERE enabled = 1;
CREATE TABLE project_routine_members (
    routine_id INTEGER NOT NULL REFERENCES project_routines(id) ON DELETE CASCADE,
    member_id  INTEGER NOT NULL REFERENCES members(id),
    PRIMARY KEY (routine_id, member_id)
);
CREATE INDEX project_routine_members_by_member ON project_routine_members (member_id);
-- What came of each time a routine was to run. slot_at_ms: the time it was set for, which one run
-- can have; none for one started by hand. coordinated: as the routine was when it ran. round_id: the
-- round that asked it; none where nobody was asked.
CREATE TABLE project_routine_runs (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    routine_id     INTEGER NOT NULL REFERENCES project_routines(id) ON DELETE CASCADE,
    slot_at_ms     INTEGER,
    state          TEXT NOT NULL CHECK (state IN ('running', 'done', 'partial', 'no_reply', 'missed', 'skipped', 'cancelled')),
    coordinated    INTEGER NOT NULL CHECK (coordinated IN (0, 1)),
    round_id       INTEGER UNIQUE REFERENCES consensus_rounds(id),
    deadline_at_ms INTEGER,
    note           TEXT,
    started_at_ms  INTEGER NOT NULL,
    ended_at_ms    INTEGER,
    UNIQUE (routine_id, slot_at_ms),
    CHECK ((state = 'running') = (ended_at_ms IS NULL))
);
CREATE INDEX project_routine_runs_open ON project_routine_runs (state) WHERE state = 'running';
