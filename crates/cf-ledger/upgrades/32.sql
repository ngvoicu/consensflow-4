-- From layout 31 to 32 (A2-04):
-- - tasks.continue_from_task_id: earlier task whose archived worker session this task continues (`--after`)
-- - earlier_conversations.task_id: preserves ended worker task conversations for `--after` and Worker History
-- - flatten legacy multi-role members to their primary `role` so upgraded stores hold one role per member
ALTER TABLE tasks ADD COLUMN continue_from_task_id INTEGER REFERENCES tasks(id);
ALTER TABLE earlier_conversations ADD COLUMN task_id INTEGER REFERENCES tasks(id);
CREATE INDEX earlier_conversations_by_task ON earlier_conversations (member_id, task_id, id);
UPDATE members
   SET roles = '["' || role || '"]'
 WHERE backup_of IS NULL AND roles != '["' || role || '"]';
