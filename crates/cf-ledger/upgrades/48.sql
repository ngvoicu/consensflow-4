-- Layout 47 -> 48: the Lead role is gone. Every Lead is deleted with everything that was
-- only its own (conversations, what was said in them, processes, blocks, staged moves: by
-- their ON DELETE CASCADE), and with every message to, from or about it. What it touched of
-- other members' work stays: a task it gave reads as given by the person, a task it held
-- waits unassigned in the backlog, a memory it wrote keeps its author's name and role.
-- A lead's feature check (checked, checked_by) and a subtask's feature (parent_feature_id)
-- are dropped with their columns; a checked feature reads as finished, a reopened one waits
-- in the backlog. Runs inside one transaction with foreign keys on.

CREATE TEMP TABLE leads_gone AS SELECT id FROM members WHERE role = 'lead';
CREATE TEMP TABLE lead_messages_gone AS
    SELECT id FROM messages
    WHERE to_member IN leads_gone OR from_member IN leads_gone OR subject_member_id IN leads_gone;

UPDATE messages SET reply_to = NULL
    WHERE reply_to IN lead_messages_gone AND id NOT IN lead_messages_gone;
DELETE FROM messages WHERE id IN lead_messages_gone;

UPDATE tasks SET state = 'backlog', lined_seq = 0
    WHERE assignee IN leads_gone AND state IN ('queued', 'working', 'waiting', 'lined', 'done', 'reopened');
UPDATE tasks SET assignee = NULL WHERE assignee IN leads_gone;
UPDATE tasks SET given_by = 0 WHERE given_by IN leads_gone;
UPDATE tasks SET first_given_to = 0 WHERE first_given_to IN leads_gone;
UPDATE project_memory SET author_id = NULL WHERE author_id IN leads_gone;
UPDATE refusal_provenance SET moved_by = NULL WHERE moved_by IN leads_gone;
UPDATE pending_handoffs SET asked_by = 0 WHERE asked_by IN leads_gone;

DELETE FROM members WHERE id IN leads_gone;

-- A member that held Lead among its other roles keeps the others.
UPDATE members SET roles = (SELECT json_group_array(value) FROM json_each(members.roles) WHERE value <> 'lead')
    WHERE EXISTS (SELECT 1 FROM json_each(members.roles) WHERE value = 'lead');

UPDATE tasks SET state = 'finished' WHERE state = 'checked';
UPDATE tasks SET state = 'backlog', lined_seq = 0 WHERE state = 'reopened';

-- Every role that takes tasks now has a tier (the Image Designer's included).
UPDATE members SET tier = 'standard' WHERE role = 'designer' AND tier IS NULL;
UPDATE tasks SET route_tier = 'standard' WHERE route_role IS NOT NULL AND route_tier IS NULL;
UPDATE tasks SET route_role = NULL, route_tier = NULL, route_asked = NULL WHERE route_role = 'lead';

DROP INDEX IF EXISTS tasks_by_parent_feature;
ALTER TABLE tasks DROP COLUMN parent_feature_id;
ALTER TABLE tasks DROP COLUMN checked;
ALTER TABLE tasks DROP COLUMN checked_by;

DROP TABLE leads_gone;
DROP TABLE lead_messages_gone;
