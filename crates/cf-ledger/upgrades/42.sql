-- Layout 42. How a task's work came out (`tasks.outcome`), none for every task finished before: none
-- reads as success. Of a process written down for a member's terminal, the task that terminal was
-- of, where known (a record, not a key), and whether it was said to be left alone.
ALTER TABLE tasks ADD COLUMN outcome TEXT CHECK (outcome IS NULL OR outcome IN ('success', 'partial', 'blocked'));
ALTER TABLE member_processes ADD COLUMN task_id INTEGER;
ALTER TABLE member_processes ADD COLUMN left_alone_said INTEGER NOT NULL DEFAULT 0 CHECK (left_alone_said IN (0, 1));
