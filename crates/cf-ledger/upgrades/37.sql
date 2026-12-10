-- Layout 36 -> 37 (2026-12-10):
-- switches.skip_history: a Switch that writes no hand-over (`cf4 team switch --fresh`); the
-- earlier conversation is still kept for its history.
ALTER TABLE switches ADD COLUMN skip_history INTEGER NOT NULL DEFAULT 0 CHECK (skip_history IN (0, 1));
