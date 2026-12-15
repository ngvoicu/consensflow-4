-- Layout 41. A reminder whose fate is not known is kept (`reminders`), one for a member and task.
-- None stood before: nothing is written into it.
CREATE TABLE reminders (
    member_id  INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    task_id    INTEGER NOT NULL DEFAULT 0,
    head       INTEGER NOT NULL,
    run_gen    INTEGER NOT NULL,
    thread     TEXT NOT NULL,
    sent_at_ms INTEGER NOT NULL,
    PRIMARY KEY (member_id, task_id)
);
