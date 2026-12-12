-- Layout 37 -> 38 (2026-12-12):
-- messages.revision: how many times the Counsel that wrote a draft still waiting for the
-- person's approval wrote it again, in place (`T-606`). 0 for every message written before, and
-- for every draft as first written. Approval is bound to the revision the person reviewed.
ALTER TABLE messages ADD COLUMN revision INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0);
