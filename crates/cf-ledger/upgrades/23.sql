-- From layout 22 to 23: a project's "human approval required", and each message's approval:
-- 0 none was needed, 1 it waits for the person's approval, 2 approved, 3 declined.
ALTER TABLE projects ADD COLUMN approvals INTEGER NOT NULL DEFAULT 0;
ALTER TABLE messages ADD COLUMN approval INTEGER NOT NULL DEFAULT 0;
