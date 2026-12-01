-- From layout 21 to 22: the order tasks went into a worker's line, and the member each task
-- was first given to. Those already in line keep the order they had, the order they were
-- written in; a task given out was first given to the member that holds it.
ALTER TABLE tasks ADD COLUMN lined_seq INTEGER NOT NULL DEFAULT 0;
UPDATE tasks SET lined_seq = id WHERE state = 'lined';
ALTER TABLE tasks ADD COLUMN first_given_to INTEGER NOT NULL DEFAULT 0;
UPDATE tasks SET first_given_to = COALESCE(assignee, 0);
