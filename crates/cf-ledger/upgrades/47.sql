-- Layout 47. Remove backup seats using the same departed-member records as
-- team removal. Only historical references remain. No file in a project is touched.
-- Cancel unfinished work held by departing members and children of cancelled
-- features. Dependencies, completed results and unrelated projects stay intact.
CREATE TEMP TABLE retiring AS SELECT id FROM members WHERE backup_of IS NOT NULL;
CREATE TEMP TABLE cancelled_work AS
WITH RECURSIVE affected(id) AS (
    SELECT id FROM tasks WHERE assignee IN retiring AND state NOT IN ('finished', 'checked', 'cancelled')
    UNION
    SELECT t.id FROM tasks t JOIN affected a ON t.parent_feature_id = a.id
    WHERE t.state NOT IN ('finished', 'checked', 'cancelled')
) SELECT id FROM affected;
UPDATE tasks SET state = 'cancelled', outcome = NULL, updated_at_ms = CAST(unixepoch('subsec') * 1000 AS INTEGER)
WHERE id IN cancelled_work;
UPDATE project_memory SET source_cancelled = 1 WHERE source_task_id IN cancelled_work;
UPDATE messages SET read_at_ms = CAST(unixepoch('subsec') * 1000 AS INTEGER)
WHERE read_at_ms IS NULL AND to_member IS NOT NULL AND (to_member IN retiring OR task_id IN cancelled_work);
UPDATE run_grants SET revoked_at_ms = CAST(unixepoch('subsec') * 1000 AS INTEGER)
WHERE revoked_at_ms IS NULL AND (member_id IN retiring OR task_id IN cancelled_work);
DELETE FROM reminders WHERE member_id IN retiring OR task_id IN cancelled_work;
DELETE FROM switches WHERE member_id IN retiring;
DELETE FROM member_cooldowns WHERE member_id IN retiring;
INSERT INTO earlier_conversations (member_id, harness, name, model, effort, began_at_ms, ended_at_ms, cut, task_id)
SELECT c.member_id, c.harness, c.name, COALESCE(c.launched_model, m.model_name, m.model),
       COALESCE(c.launched_effort, m.effort), c.began_at_ms, CAST(unixepoch('subsec') * 1000 AS INTEGER), 1, c.task_id
FROM conversations c JOIN members m ON m.id = c.member_id
WHERE c.member_id IN retiring OR c.task_id IN cancelled_work;
DELETE FROM conversations WHERE member_id IN retiring OR task_id IN cancelled_work;
UPDATE members SET left_at_ms = CAST(unixepoch('subsec') * 1000 AS INTEGER)
WHERE id IN retiring AND left_at_ms IS NULL;
-- Resolve outstanding handoffs involving a removed seat as interrupted below.
UPDATE pending_handoffs SET guarded = 0 WHERE task_id IN cancelled_work OR from_member IN retiring OR to_member IN retiring;
DROP TABLE cancelled_work;
DROP TABLE retiring;

-- A usage or credit refusal now blocks its member (`member_blocks`), one incident at a time,
-- until an attempt the person allowed succeeds; no move proved a recovery. Each member on the
-- team whose exhaustion layout 46 left unresolved is blocked as of its latest refusal, since its
-- first: a refusal still holding its work (held, moving or blocked), a refusal whose work was
-- moved away (on the member refused, never on the one the work went to), and no departed member. Every task such
-- a refusal held that is still the member's and in hand is the incident's, with the member a move
-- of it went unmade to; its retry is for the earliest not reported done. A move or an exchange is
-- kept as provenance (`refusal_provenance`), whoever it names.
--
-- The board makes no move of its own any more: a move it staged (asked by no one, or written
-- before stop protection) is dropped, its task left with its member as it was, its pending reply
-- finished as interrupted, and its stop protection, proven or not, kept. A move someone asked for
-- stays as it was. An exchange with a backup asked for and not done is not done: who asked is not
-- known, and only the person changes what a member runs on. The person is told of it once; the
-- board's own exchanges go.
-- A member's usage or credit block: from a refusal of its own run, as its harness's record
-- confirms it, until an attempt the person allowed is seen to succeed. Nothing else ends it: no
-- time, message, reconnect, new work or transfer. One incident a member at a time; an incident's
-- number is never used again. blocked_at_ms: its first refusal; kind, heading, at_ms and
-- provider_reset_ms: its latest, and the reset its provider stated (none where it stated none).
-- told: its one notice was written. target_task_id: the work its retry is for, the earliest it
-- interrupted that is still the member's, in hand and not reported done (none for a standing
-- seat's own run, or when there is none). version: moves on with every change of its retry and
-- target, so that what a caller read before is stale. retry_at_ms, retry_source: its one retry
-- opportunity, at the provider's stated reset or at a time the person chose. attempt_*: the one
-- attempt claimed and not yet seen to end, the version it was claimed at, its work, the host
-- generation that claimed it, when, and what claimed it.
ALTER TABLE projects ADD COLUMN auto_quota_recovery INTEGER NOT NULL DEFAULT 1 CHECK (auto_quota_recovery IN (0, 1));
CREATE TABLE member_blocks (
    incident          INTEGER PRIMARY KEY AUTOINCREMENT,
    member_id         INTEGER NOT NULL UNIQUE REFERENCES members(id) ON DELETE CASCADE,
    kind              TEXT NOT NULL CHECK (kind IN ('usage', 'credit')),
    heading           TEXT NOT NULL,
    blocked_at_ms     INTEGER NOT NULL,
    at_ms             INTEGER NOT NULL,
    provider_reset_ms INTEGER,
    told              INTEGER NOT NULL DEFAULT 0 CHECK (told IN (0, 1)),
    target_task_id    INTEGER,
    version           INTEGER NOT NULL DEFAULT 0,
    retry_at_ms       INTEGER,
    retry_source      TEXT CHECK (retry_source IN ('provider', 'owner', 'automatic')),
    attempt_version   INTEGER,
    attempt_task_id   INTEGER,
    attempt_host_open INTEGER,
    attempt_at_ms     INTEGER,
    attempt_trigger   TEXT CHECK (attempt_trigger IN ('manual', 'scheduled', 'verify_access')),
    CHECK (attempt_trigger != 'verify_access' OR attempt_task_id IS NULL),
    CHECK ((retry_at_ms IS NULL) = (retry_source IS NULL)),
    CHECK ((attempt_version IS NULL) = (attempt_host_open IS NULL)
        AND (attempt_version IS NULL) = (attempt_at_ms IS NULL)
        AND (attempt_version IS NULL) = (attempt_trigger IS NULL)),
    CHECK (retry_at_ms IS NULL OR attempt_version IS NULL)
);
CREATE INDEX member_blocks_by_target ON member_blocks (target_task_id);
CREATE INDEX member_blocks_by_attempt ON member_blocks (attempt_task_id);
-- The target change already advances the version. An access check cannot recover
-- a task that became eligible while the check was running.
CREATE TRIGGER member_block_verify_target AFTER UPDATE OF target_task_id ON member_blocks
WHEN NEW.attempt_trigger = 'verify_access' AND NEW.target_task_id IS NOT NULL BEGIN
    UPDATE member_blocks SET attempt_version = NULL, attempt_task_id = NULL, attempt_host_open = NULL,
        attempt_at_ms = NULL, attempt_trigger = NULL WHERE incident = NEW.incident;
END;
-- The work an incident interrupted, while it is still its member's and in hand: each task its
-- member's refused runs held, from when. not_moved_to: the member a move of it was asked to, which
-- was not made.
CREATE TABLE member_block_tasks (
    incident          INTEGER NOT NULL REFERENCES member_blocks(incident) ON DELETE CASCADE,
    task_id           INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    interrupted_at_ms INTEGER NOT NULL,
    not_moved_to      INTEGER REFERENCES members(id) ON DELETE SET NULL,
    PRIMARY KEY (incident, task_id)
);
CREATE INDEX member_block_tasks_by_task ON member_block_tasks (task_id);
CREATE INDEX member_block_tasks_by_not_moved_to ON member_block_tasks (not_moved_to);
-- A refused attempt whose work was moved to another member, or whose seat's runs were exchanged
-- with its backup's (before layout 47): kept for where the work came from, whatever became of the
-- refused member since. Never a block. moved_by: who moved it, 0 the person, none the board's own
-- move of an earlier build. resolved_at_ms: when it was moved; none where no build wrote it down.
CREATE TABLE refusal_provenance (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    member_id         INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    task_id           INTEGER REFERENCES tasks(id) ON DELETE CASCADE,
    kind              TEXT NOT NULL CHECK (kind IN ('usage', 'credit')),
    heading           TEXT NOT NULL,
    at_ms             INTEGER NOT NULL,
    provider_reset_ms INTEGER,
    resolution        TEXT NOT NULL CHECK (resolution IN ('moved', 'swapped')),
    to_member_id      INTEGER REFERENCES members(id) ON DELETE SET NULL,
    moved_by          INTEGER,
    resolved_at_ms    INTEGER,
    CHECK (resolution = 'moved' OR task_id IS NULL)
);
CREATE INDEX refusal_provenance_by_task ON refusal_provenance (task_id);
CREATE INDEX refusal_provenance_by_member ON refusal_provenance (member_id);
CREATE INDEX refusal_provenance_by_target ON refusal_provenance (to_member_id);
INSERT INTO refusal_provenance (member_id, task_id, kind, heading, at_ms, provider_reset_ms, resolution, to_member_id,
                                moved_by)
SELECT member_id, task_id, kind, heading, at_ms, provider_reset_ms, coverage, to_member_id, moved_by
FROM refusals WHERE coverage IN ('moved', 'swapped')
ORDER BY at_ms, member_id, task_id;
WITH exhaustion (member_id, kind, heading, at_ms, provider_reset_ms, told, task_id) AS (
    SELECT member_id, kind, heading, at_ms, provider_reset_ms, told, task_id FROM refusals
    WHERE coverage IN ('held', 'moving', 'blocked', 'moved')
), latest AS (
    SELECT e.member_id, e.kind, e.heading, e.at_ms, e.provider_reset_ms,
           MIN(e.at_ms) OVER per_member AS blocked_at_ms, MAX(e.told) OVER per_member AS told,
           row_number() OVER (per_member ORDER BY e.at_ms DESC, e.task_id DESC) AS rank
    FROM exhaustion AS e JOIN members AS m ON m.id = e.member_id AND m.left_at_ms IS NULL
    WINDOW per_member AS (PARTITION BY e.member_id)
)
INSERT INTO member_blocks (member_id, kind, heading, blocked_at_ms, at_ms, provider_reset_ms, told)
SELECT member_id, kind, heading, blocked_at_ms, at_ms, provider_reset_ms, told FROM latest WHERE rank = 1
ORDER BY member_id;
INSERT INTO member_block_tasks (incident, task_id, interrupted_at_ms, not_moved_to)
SELECT b.incident, r.task_id, r.at_ms,
       CASE WHEN r.held_why = 'move_not_committed' OR (r.coverage IN ('moving', 'blocked') AND NOT EXISTS (
           SELECT 1 FROM pending_handoffs AS h WHERE h.task_id = r.task_id AND h.from_member = r.member_id
               AND h.asked_by IS NOT NULL AND h.guarded)) THEN r.to_member_id END
FROM refusals AS r
JOIN member_blocks AS b ON b.member_id = r.member_id
JOIN tasks AS t ON t.id = r.task_id AND t.assignee = r.member_id AND t.state IN ('queued', 'working', 'waiting', 'done')
WHERE r.coverage IN ('held', 'moving', 'blocked')
ORDER BY b.incident, r.at_ms, r.task_id;
UPDATE member_blocks SET target_task_id = (
    SELECT x.task_id FROM member_block_tasks AS x JOIN tasks AS t ON t.id = x.task_id
    WHERE x.incident = member_blocks.incident AND t.state IN ('queued', 'working', 'waiting')
    ORDER BY x.interrupted_at_ms, x.task_id LIMIT 1);
DROP TRIGGER refusal_stage_deleted;
DROP TRIGGER refusal_rejoin;
DROP TABLE refusals;
UPDATE operation_receipts SET state = 'final', reply_json = interrupted_json, interrupted_json = NULL, stage_id = NULL
WHERE state = 'pending' AND stage_id IN (SELECT stage_id FROM pending_handoffs WHERE asked_by IS NULL OR NOT guarded);
DELETE FROM pending_handoffs WHERE asked_by IS NULL OR NOT guarded;
ALTER TABLE pending_handoffs DROP COLUMN guarded;
INSERT INTO messages (project_id, to_member, from_member, from_board, task_id, kind, body, created_at_ms, subject_member_id)
SELECT m.project_id, NULL, NULL, 1, NULL, 'note',
       'A switch of @' || m.name || COALESCE(' to the runs of its backup @' || (
           SELECT name FROM members WHERE backup_of = m.id ORDER BY id LIMIT 1),
           ' to its backup''s runs') || ', asked for at ' || strftime('%Y-%m-%d %H:%M UTC', s.asked_at_ms / 1000, 'unixepoch')
           || ', was still waiting when this update retired backups. It was not made: nothing about @' || m.name
           || ' changed. Switch it yourself if you still want it.',
       CAST(unixepoch('subsec') * 1000 AS INTEGER), m.id
FROM switches AS s JOIN members AS m ON m.id = s.member_id
WHERE s.swap = 1 AND s.why IS NULL
ORDER BY s.asked_at_ms, s.member_id;
DELETE FROM switches WHERE swap = 1 OR why IS NOT NULL;
ALTER TABLE switches DROP COLUMN swap;
ALTER TABLE switches DROP COLUMN why;
DROP INDEX members_by_backup_of;
ALTER TABLE members DROP COLUMN backup_of;
-- Work that leaves its blocked member's hand (reassigned, cancelled, finished, put back in line or
-- deleted) leaves the incident: an attempt on it is over and counts for nothing, however it ends.
-- Whenever the work the retry is for changes (that work left or was reported done, or earlier
-- work came back to be worked on), its schedule is withdrawn and every key read before is stale;
-- an attempt under way stays on the work it was claimed for. A retry whose work is unchanged is
-- left as it was.
CREATE TRIGGER member_block_work_changed AFTER UPDATE OF assignee, state ON tasks
WHEN NEW.assignee IS NOT OLD.assignee OR NEW.state IS NOT OLD.state BEGIN
    UPDATE member_blocks SET attempt_version = NULL, attempt_task_id = NULL, attempt_host_open = NULL,
        attempt_at_ms = NULL, attempt_trigger = NULL, version = version + 1
    WHERE attempt_task_id = NEW.id
        AND (member_id IS NOT NEW.assignee OR NEW.state NOT IN ('queued', 'working', 'waiting', 'done'));
    DELETE FROM member_block_tasks WHERE task_id = NEW.id
        AND (NEW.state NOT IN ('queued', 'working', 'waiting', 'done')
            OR incident NOT IN (SELECT incident FROM member_blocks WHERE member_id IS NEW.assignee));
    UPDATE member_blocks SET retry_at_ms = NULL, retry_source = NULL, version = version + 1,
        target_task_id = (SELECT x.task_id FROM member_block_tasks AS x JOIN tasks AS t ON t.id = x.task_id
            WHERE x.incident = member_blocks.incident AND t.state IN ('queued', 'working', 'waiting')
            ORDER BY x.interrupted_at_ms, x.task_id LIMIT 1)
    WHERE member_id IN (OLD.assignee, NEW.assignee) AND target_task_id IS NOT (
        SELECT x.task_id FROM member_block_tasks AS x JOIN tasks AS t ON t.id = x.task_id
        WHERE x.incident = member_blocks.incident AND t.state IN ('queued', 'working', 'waiting')
        ORDER BY x.interrupted_at_ms, x.task_id LIMIT 1);
END;
CREATE TRIGGER member_block_work_deleted BEFORE DELETE ON tasks BEGIN
    UPDATE member_blocks SET attempt_version = NULL, attempt_task_id = NULL, attempt_host_open = NULL,
        attempt_at_ms = NULL, attempt_trigger = NULL, version = version + 1
    WHERE attempt_task_id = OLD.id;
    DELETE FROM member_block_tasks WHERE task_id = OLD.id;
    UPDATE member_blocks SET retry_at_ms = NULL, retry_source = NULL, version = version + 1,
        target_task_id = (SELECT x.task_id FROM member_block_tasks AS x JOIN tasks AS t ON t.id = x.task_id
            WHERE x.incident = member_blocks.incident AND t.state IN ('queued', 'working', 'waiting')
            ORDER BY x.interrupted_at_ms, x.task_id LIMIT 1)
    WHERE member_id = OLD.assignee AND target_task_id IS NOT (
        SELECT x.task_id FROM member_block_tasks AS x JOIN tasks AS t ON t.id = x.task_id
        WHERE x.incident = member_blocks.incident AND t.state IN ('queued', 'working', 'waiting')
        ORDER BY x.interrupted_at_ms, x.task_id LIMIT 1);
END;
-- A member stopped or started again, or run on another harness, model, effort or arguments: no
-- retry scheduled or under way before is current. The incident stays until an attempt succeeds.
CREATE TRIGGER member_block_runs_changed AFTER UPDATE OF stopped, harness, model, effort, args ON members
WHEN NEW.stopped IS NOT OLD.stopped OR NEW.harness IS NOT OLD.harness OR NEW.model IS NOT OLD.model
    OR NEW.effort IS NOT OLD.effort OR NEW.args IS NOT OLD.args BEGIN
    UPDATE member_blocks SET retry_at_ms = NULL, retry_source = NULL, attempt_version = NULL,
        attempt_task_id = NULL, attempt_host_open = NULL, attempt_at_ms = NULL, attempt_trigger = NULL,
        version = version + 1
    WHERE member_id = NEW.id;
END;
