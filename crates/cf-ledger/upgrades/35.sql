-- Layout 34 -> 35 (2026-12-09, v4.0.0-alpha.17):
-- 1. messages_of_project + messages_of_project_task for Ledger::messages_page pagination.
-- 2. operation_receipts_created_at for TTL pruning of operation_receipts.
CREATE INDEX IF NOT EXISTS messages_of_project ON messages (project_id, id);
CREATE INDEX IF NOT EXISTS messages_of_project_task ON messages (project_id, task_id, id);
CREATE INDEX IF NOT EXISTS operation_receipts_created_at ON operation_receipts (created_at_ms);
