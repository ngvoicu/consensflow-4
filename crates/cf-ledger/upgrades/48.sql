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
CREATE TEMP TABLE lead_tasks_touched AS
    SELECT DISTINCT task_id FROM messages
    WHERE id IN lead_messages_gone AND task_id IS NOT NULL;
-- Preserve unanswered questions asked by surviving workers to a removed Lead on active waiting
-- tasks, so they can be re-homed cleanly to the task's new owner (the person) after Lead deletion.
CREATE TEMP TABLE stranded_waiting_questions AS
    SELECT m.project_id, m.from_member, m.task_id, m.body, m.created_at_ms
    FROM messages AS m
    JOIN tasks AS t ON t.id = m.task_id
    WHERE m.kind = 'question'
      AND m.withheld = 0
      AND m.to_member IN leads_gone
      AND m.from_member IS NOT NULL
      AND m.from_member NOT IN leads_gone
      AND t.state = 'waiting'
      AND t.assignee = m.from_member
      AND NOT EXISTS (
          SELECT 1 FROM messages AS a
          WHERE a.kind = 'answer' AND a.reply_to = m.id AND a.withheld = 0
      )
    ORDER BY m.id;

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

-- Finalize any pending operation receipts tied to staged moves whose endpoint is a departing Lead
-- before DELETE FROM members cascades pending_handoffs away.
UPDATE operation_receipts
    SET state = 'final', reply_json = interrupted_json, interrupted_json = NULL, stage_id = NULL
    WHERE state = 'pending' AND stage_id IN (
        SELECT stage_id FROM pending_handoffs
        WHERE from_member IN leads_gone OR to_member IN leads_gone
    );

DELETE FROM members WHERE id IN leads_gone;

-- Repair surviving worker tasks whose Lead dispatch or pending question/answer was removed:
-- 1) Re-home unanswered questions from surviving workers to the person (new task owner).
INSERT INTO messages (project_id, to_member, from_member, from_board, task_id, kind, body, created_at_ms)
SELECT project_id, NULL, from_member, 0, task_id, 'question', body, created_at_ms
FROM stranded_waiting_questions;

-- 2) If a surviving waiting task lost its unread Lead answer (so neither an open question nor an
-- unread answer remains), deliver a board answer so the worker resumes cleanly or re-asks the user.
INSERT INTO messages (project_id, to_member, from_member, from_board, task_id, kind, body, created_at_ms)
SELECT t.project_id, t.assignee, NULL, 1, t.id, 'answer',
       'The Lead role was removed by the Schema 48 upgrade before their reply reached you. Continue T-'
       || t.id || ' or use cf4 ask if you still need an answer from the user.',
       CAST(unixepoch('subsec') * 1000 AS INTEGER)
FROM tasks AS t
WHERE t.state = 'waiting'
  AND t.assignee IS NOT NULL
  AND t.id IN (SELECT task_id FROM lead_tasks_touched)
  AND NOT EXISTS (
      SELECT 1 FROM messages AS q
      WHERE q.task_id = t.id AND q.kind = 'question' AND q.withheld = 0
        AND NOT EXISTS (
            SELECT 1 FROM messages AS a
            WHERE a.kind = 'answer' AND a.reply_to = q.id AND a.withheld = 0
        )
  )
  AND NOT EXISTS (
      SELECT 1 FROM messages AS a
      WHERE a.to_member = t.assignee AND a.task_id = t.id
        AND a.kind = 'answer' AND a.read_at_ms IS NULL AND a.withheld = 0
  )
ORDER BY t.id;

-- 3) If a surviving queued task lost its unread Lead assignment dispatch, regenerate a fresh
-- unread task message from the task's title and brief so host delivery wakes the worker cleanly.
INSERT INTO messages (project_id, to_member, from_member, from_board, task_id, kind, body, created_at_ms)
SELECT t.project_id, t.assignee, NULL, 1, t.id, 'task',
       'T-' || t.id || ': ' || t.title
       || CASE WHEN trim(t.brief) <> '' THEN char(10) || char(10) || t.brief ELSE '' END,
       CAST(unixepoch('subsec') * 1000 AS INTEGER)
FROM tasks AS t
WHERE t.state = 'queued'
  AND t.assignee IS NOT NULL
  AND t.id IN (SELECT task_id FROM lead_tasks_touched)
  AND NOT EXISTS (
      SELECT 1 FROM messages AS m
      WHERE m.to_member = t.assignee AND m.task_id = t.id
        AND m.kind = 'task' AND m.read_at_ms IS NULL AND m.withheld = 0
  )
ORDER BY t.id;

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

DROP TABLE stranded_waiting_questions;
DROP TABLE lead_tasks_touched;
DROP TABLE leads_gone;
DROP TABLE lead_messages_gone;
