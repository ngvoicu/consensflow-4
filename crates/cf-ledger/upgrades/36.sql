-- Layout 35 -> 36 (2026-12-09):
-- Leading non-partial indexes for every foreign key, so FK checks and
-- project/task/member removal never scan a whole child table or build
-- a transient autoindex.
CREATE INDEX IF NOT EXISTS tasks_by_parent_feature ON tasks (parent_feature_id);
CREATE INDEX IF NOT EXISTS tasks_by_continue_from ON tasks (continue_from_task_id);
CREATE INDEX IF NOT EXISTS messages_by_task ON messages (task_id);
CREATE INDEX IF NOT EXISTS earlier_conversations_by_task_id ON earlier_conversations (task_id);
CREATE INDEX IF NOT EXISTS run_grants_by_task ON run_grants (task_id);
CREATE INDEX IF NOT EXISTS pending_handoffs_by_from_member ON pending_handoffs (from_member);
CREATE INDEX IF NOT EXISTS pending_handoffs_by_to_member ON pending_handoffs (to_member);
