-- Layout 44. When the person archived a project (`projects.archived_at_ms`), none while it is not:
-- an archived project is kept whole, its team, tasks, messages and history with it, out of the way
-- until the person restores it. Every project of a layout before is not archived.
ALTER TABLE projects ADD COLUMN archived_at_ms INTEGER;
