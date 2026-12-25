-- Threads of a project. A row of projects is one board of its own, a thread: its team, tasks, messages,
-- memory, specs and routines are its alone. A workspace is the project the person sees it under, and
-- goes with its last thread. Every project from before is the one thread of a workspace of its own.
-- projects is only added to, never made anew: dropping it would delete the rows of its threads with it.
CREATE TABLE workspaces (
    id   INTEGER PRIMARY KEY,
    name TEXT NOT NULL
);
-- workspace_id: every project has one; it is nullable only because SQLite adds no column that is NOT
-- NULL and names another table. forked_from_id: the thread this one was forked from, for the person to
-- see; none where it was not, or where that one was removed since. The one reference between threads.
ALTER TABLE projects ADD COLUMN workspace_id INTEGER REFERENCES workspaces(id);
ALTER TABLE projects ADD COLUMN forked_from_id INTEGER REFERENCES projects(id) ON DELETE SET NULL;
CREATE INDEX projects_by_workspace ON projects (workspace_id);
CREATE INDEX projects_by_fork ON projects (forked_from_id);
INSERT INTO workspaces (id, name) SELECT id, name FROM projects;
UPDATE projects SET workspace_id = id;
