-- Layout 40. Projects may share a folder: `dir` is no longer UNIQUE, `slug` stays so. SQLite
-- drops no constraint in place, so the table is made again under another name and given the
-- old one. Never `ALTER TABLE projects RENAME`: that turns every child's REFERENCES projects(id)
-- to the new name. Foreign keys are off while it runs (`Ledger::prepared`), so the drop leaves
-- the children's rows as they are; every row keeps its id.
CREATE TABLE projects_new (
    id            INTEGER PRIMARY KEY,
    slug          TEXT NOT NULL UNIQUE,
    name          TEXT NOT NULL,
    dir           TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    description   TEXT,
    specs_on      INTEGER CHECK (specs_on IS NULL OR specs_on IN (0, 1)),
    specs_folder  TEXT,
    specs_variant TEXT CHECK (specs_variant IS NULL OR specs_variant IN ('core', 'core-html', 'tdd', 'tdd-html'))
);
INSERT INTO projects_new (id, slug, name, dir, created_at_ms, description, specs_on, specs_folder, specs_variant)
    SELECT id, slug, name, dir, created_at_ms, description, specs_on, specs_folder, specs_variant FROM projects;
DROP TABLE projects;
ALTER TABLE projects_new RENAME TO projects;
CREATE INDEX projects_dir ON projects (dir);
-- A message, and an earlier conversation, keeps the task it was about once the task is deleted:
-- `archived_task_id`, read by its history alone. Not guessed for a task deleted before: none.
ALTER TABLE messages ADD COLUMN archived_task_id INTEGER;
ALTER TABLE earlier_conversations ADD COLUMN archived_task_id INTEGER;
DROP INDEX messages_of_project_task;
CREATE INDEX messages_of_project_task ON messages (project_id, coalesce(task_id, archived_task_id), id);
