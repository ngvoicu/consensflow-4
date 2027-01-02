
-- A project: a folder the person added. Its short name names it to cf4 and never changes;
-- its name and description are the person's own, to show it by. Projects may share a folder:
-- each is a board of its own, found there by its short name. archived_at_ms: when the person
-- archived it, kept whole and out of the way until restored; none while it is not.
CREATE TABLE projects (
    id             INTEGER PRIMARY KEY,
    slug           TEXT NOT NULL UNIQUE,
    name           TEXT NOT NULL,
    dir            TEXT NOT NULL,
    created_at_ms  INTEGER NOT NULL,
    description    TEXT,
    specs_on       INTEGER CHECK (specs_on IS NULL OR specs_on IN (0, 1)),
    specs_folder   TEXT,
    specs_variant  TEXT CHECK (specs_variant IS NULL OR specs_variant IN ('core', 'core-html', 'tdd', 'tdd-html')),
    archived_at_ms INTEGER,
    auto_quota_recovery INTEGER NOT NULL DEFAULT 1 CHECK (auto_quota_recovery IN (0, 1))
);
CREATE INDEX projects_dir ON projects (dir);
-- A team member: its role, the harness it runs on, and the pass its terminal is handed.
-- One the person stopped stays stopped when the host is started again. tier: the work tier of a
-- member that takes tasks (critical, complex, standard, light); none for a Chief or Counsel.
-- model: what its launch passes (Devin's id with the effort in it, Pi's provider/id); effort: the effort picked
-- from the model's list; model_name: the model as its harness's list names it. None of the
-- three: the harness's own. roles: every role it holds, a JSON list, its first its role; a member
-- that takes tasks holds each at its one tier. Every member is one of its own: several may share a
-- role and tier. left_at_ms: when the person removed it from the team; its row stays for what it
-- did on the board, and the same name added again brings it back. The consensus marks are added
-- after the rest (upgrades/50.sql).
CREATE TABLE members (
    id            INTEGER PRIMARY KEY,
    project_id    INTEGER NOT NULL REFERENCES projects(id),
    name          TEXT NOT NULL,
    role          TEXT NOT NULL,
    harness       TEXT NOT NULL,
    model         TEXT,
    args          TEXT NOT NULL,
    pass          TEXT NOT NULL UNIQUE,
    created_at_ms INTEGER NOT NULL,
    stopped       INTEGER NOT NULL DEFAULT 0,
    tier          TEXT,
    effort        TEXT,
    model_name    TEXT,
    roles         TEXT NOT NULL DEFAULT '[]',
    left_at_ms    INTEGER,
    UNIQUE (project_id, name)
);
-- A task. told: whoever decides on it was told, in this round, that its worker is not
-- getting on (once for each such time). said: what its worker said as a turn ended with
-- nothing reported, kept until they are told, in the worker's own words. given_by: the
-- member that gave it (a coordinator), or 0 for the person: whoever gave it hears what
-- comes of it and decides on it.
-- lined_seq: when it went into its worker's line, as a count over the store: the order of the
-- line. first_given_to: the member it was first given to (0 for none), whoever has it now.
-- route_role, route_tier: the role and tier it was given by, when the board picked its member;
-- with no member yet it waits in that tier's line. route_asked: the tier asked, when it went to
-- the nearest one held. outcome: how the work came out, as whoever finished or decided on it said
-- (none: not said, which reads as success); apart from state, which is where the task stands.
CREATE TABLE tasks (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id    INTEGER NOT NULL REFERENCES projects(id),
    title         TEXT NOT NULL,
    brief         TEXT NOT NULL,
    state         TEXT NOT NULL,
    assignee      INTEGER REFERENCES members(id),
    result        TEXT,
    nudged        INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    told          INTEGER NOT NULL DEFAULT 0,
    said          TEXT,
    given_by      INTEGER NOT NULL DEFAULT 0,
    lined_seq     INTEGER NOT NULL DEFAULT 0,
    first_given_to INTEGER NOT NULL DEFAULT 0,
    route_role    TEXT,
    route_tier    TEXT,
    route_asked   TEXT,
    continue_from_task_id INTEGER REFERENCES tasks(id),
    outcome       TEXT CHECK (outcome IS NULL OR outcome IN ('success', 'partial', 'blocked')),
    blind         INTEGER CHECK (blind IS NULL OR blind IN (0, 1))
);
-- A message. To and from a member, or the person where none is named; from the board where
-- from_board is set. read_at_ms is the receipt: the member's own read. said_unreached:
-- somebody was told it did not get to its member, and is told when it is read after all.
-- withheld: 1 a hand-over replaced before being read, 2 a declined message,
-- 3 a Counsel draft awaiting approval, 4 a question closed by task deletion.
-- revision: how many times its Counsel wrote such a draft again, in place; the person approves the revision reviewed.
-- archived_task_id: the task it was about, once that task is deleted (its task_id is then none):
-- read by its history alone, never by what is still to deliver, read or answer. Not a key: the
-- task is gone.
-- subject_member_id: the member a board diagnostic/alert message is about (none for regular
-- person/member messages), so sibling Counsels never read another
-- Counsel's board-to-person alerts.
CREATE TABLE messages (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id     INTEGER NOT NULL REFERENCES projects(id),
    to_member      INTEGER REFERENCES members(id),
    from_member    INTEGER REFERENCES members(id),
    from_board     INTEGER NOT NULL DEFAULT 0,
    task_id        INTEGER REFERENCES tasks(id),
    kind           TEXT NOT NULL,
    body           TEXT NOT NULL,
    reply_to       INTEGER REFERENCES messages(id),
    created_at_ms  INTEGER NOT NULL,
    read_at_ms     INTEGER,
    said_unreached INTEGER NOT NULL DEFAULT 0,
    withheld       INTEGER NOT NULL DEFAULT 0,
    revision       INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    archived_task_id INTEGER,
    subject_member_id INTEGER REFERENCES members(id)
);
-- What a harness calls the conversation a member is in, so that it comes back to it after
-- its terminal, or the host, is gone: a member that outlives its tasks (the Chief) has one
-- of its own, under task 0; a worker one for each task it holds. With the harness it was
-- started on: a name means nothing to another harness. began_at_ms: when it was written down
-- under that name. launched_model, launched_effort,
-- launched_at_ms: what its last terminal was started on, and when, to tell the person's own
-- /model in the terminal since then from the board's at a reopen.
CREATE TABLE conversations (
    member_id       INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    task_id         INTEGER NOT NULL DEFAULT 0,
    harness         TEXT NOT NULL,
    name            TEXT NOT NULL,
    began_at_ms     INTEGER,
    launched_model  TEXT,
    launched_effort TEXT,
    launched_at_ms  INTEGER,
    PRIMARY KEY (member_id, task_id)
);
-- A reminder sent to a member's terminal by its harness's own command (Codex's queue), whose fate
-- is not known: one for a member and task at a time, under task 0 for the member's own, as in
-- conversations. Written before the command starts; while it stands, nothing more is sent or typed
-- for that member and task. head: the message at the head of its inbox then: a record, not a key.
-- run_gen, thread: the run of the terminal it was sent from, and the conversation it named.
CREATE TABLE reminders (
    member_id  INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    task_id    INTEGER NOT NULL DEFAULT 0,
    head       INTEGER NOT NULL,
    run_gen    INTEGER NOT NULL,
    thread     TEXT NOT NULL,
    sent_at_ms INTEGER NOT NULL,
    PRIMARY KEY (member_id, task_id)
);
-- A Chief's earlier conversations, each ended by a Switch: on which harness, by
-- the harness's own name for it (none where the harness had not named it), what it ran on, when
-- it began and ended, and whether a turn of it was cut off. Read by cf4 history, from the
-- harness's own record. archived_task_id: as a message's, the task it was of, once deleted.
CREATE TABLE earlier_conversations (
    id          INTEGER PRIMARY KEY,
    member_id   INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    harness     TEXT NOT NULL,
    name        TEXT,
    model       TEXT,
    effort      TEXT,
    began_at_ms INTEGER,
    ended_at_ms INTEGER NOT NULL,
    cut         INTEGER NOT NULL DEFAULT 0,
    task_id     INTEGER REFERENCES tasks(id),
    archived_task_id INTEGER
);
-- A member's turn under way, as its terminal last reported it: when it began, and the message
-- it read in it. A host started again knows by it that its turn was cut off as the host ended.
-- Kept until a start of the member uses it up. cut_by: what ended the terminal in the middle of
-- that turn: 0 the host's own ending (or nothing yet), 1 a Switch, 2 the person (Stop, Close).
CREATE TABLE turns_under_way (
    member_id    INTEGER PRIMARY KEY REFERENCES members(id) ON DELETE CASCADE,
    began_at_ms  INTEGER NOT NULL,
    read_message INTEGER,
    cut_by       INTEGER NOT NULL DEFAULT 0
);
-- A Chief's Switch, asked for after its turn and not yet done: kept here so that a
-- host started again does it. model: what its launch passes; model_name: as its list names it.
-- skip_history: no hand-over is written to the new conversation (its earlier one is still kept).
CREATE TABLE switches (
    member_id    INTEGER PRIMARY KEY REFERENCES members(id) ON DELETE CASCADE,
    harness      TEXT NOT NULL,
    model        TEXT,
    effort       TEXT,
    model_name   TEXT,
    asked_at_ms  INTEGER NOT NULL,
    skip_history INTEGER NOT NULL DEFAULT 0 CHECK (skip_history IN (0, 1))
);
-- The processes of a member's terminal, as the system itself tells them apart, written down
-- while the terminal lives. A host that comes after one that was killed knows by these what
-- that terminal left running. boot names the run of the machine: unique ids and versions
-- begin again with each. terminal: the unique id of that terminal's own program. closed:
-- a host itself ended that terminal while it lived (see Closed). task_id: the task the terminal
-- was of, where known. Not a key: it outlives the task. left_alone_said: the member's line said
-- already that this process was left alone, and does not say it again while it runs.
CREATE TABLE member_processes (
    member_id INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    boot      TEXT NOT NULL,
    pid       INTEGER NOT NULL,
    unique_id INTEGER NOT NULL,
    version   INTEGER NOT NULL,
    closed    INTEGER NOT NULL DEFAULT 0,
    terminal  INTEGER NOT NULL DEFAULT 0,
    task_id   INTEGER,
    left_alone_said INTEGER NOT NULL DEFAULT 0 CHECK (left_alone_said IN (0, 1)),
    PRIMARY KEY (member_id, boot, unique_id, version)
);
CREATE INDEX messages_unread ON messages (to_member, read_at_ms);
-- What was said in a Chief's conversations, copied from each harness's own record at
-- each turn's end and at a Switch, so that it is kept when the record is not: the person's words,
-- the coordinator's, and the summaries its harness wrote. conversation: the harness's own name
-- for it. place: where the record had it when it was last read whole; none once the record was
-- found rewritten before it, or when only the record's end was read. who: person, agent,
-- summary. text: as the record says it (a build before BFR-09 kept what looked like a
-- credential's value as [masked]; healed where the record still says it). In the order it was
-- first copied (id).
CREATE TABLE said (
    id           INTEGER PRIMARY KEY,
    member_id    INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    harness      TEXT NOT NULL,
    conversation TEXT NOT NULL,
    place        INTEGER,
    who          TEXT NOT NULL,
    text         TEXT NOT NULL,
    at_ms        INTEGER,
    copied_at_ms INTEGER NOT NULL
);
CREATE INDEX said_of_conversation ON said (member_id, harness, conversation, id);
CREATE UNIQUE INDEX said_at_place ON said (member_id, harness, conversation, place) WHERE place IS NOT NULL;
-- Each conversation's last copy: when, and what of it could not be copied and why (none when
-- all of it was).
CREATE TABLE said_copies (
    member_id    INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    harness      TEXT NOT NULL,
    conversation TEXT NOT NULL,
    copied_at_ms INTEGER NOT NULL,
    missing      TEXT,
    PRIMARY KEY (member_id, harness, conversation)
);
CREATE INDEX tasks_of_project ON tasks (project_id, id);
CREATE INDEX tasks_by_assignee_state ON tasks (assignee, state);
CREATE INDEX tasks_by_given_by ON tasks (given_by);
CREATE INDEX tasks_by_first_given_to ON tasks (first_given_to);
CREATE INDEX tasks_by_continue_from ON tasks (continue_from_task_id);
CREATE INDEX messages_of_project_to ON messages (project_id, to_member, id);
CREATE INDEX messages_from_kind ON messages (from_member, kind, id);
CREATE INDEX messages_by_reply_to ON messages (reply_to);
CREATE INDEX messages_of_project ON messages (project_id, id);
CREATE INDEX messages_of_project_task ON messages (project_id, coalesce(task_id, archived_task_id), id);
CREATE INDEX messages_by_task ON messages (task_id);
CREATE INDEX messages_by_subject ON messages (subject_member_id);
CREATE INDEX earlier_conversations_of_member ON earlier_conversations (member_id, id);
CREATE INDEX earlier_conversations_by_task ON earlier_conversations (member_id, task_id, id);
CREATE INDEX earlier_conversations_by_task_id ON earlier_conversations (task_id);
CREATE TABLE task_dependencies (
    task_id       INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    needs_task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    PRIMARY KEY (task_id, needs_task_id)
);
CREATE INDEX task_dependencies_by_needs ON task_dependencies (needs_task_id);
-- A ledger open has its own generation, even when the process-local run counter restarts.
CREATE TABLE host_generation (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    host_open INTEGER NOT NULL CHECK (typeof(host_open) = 'integer')
);
INSERT INTO host_generation VALUES (1, 0);
-- A task id can outlive the task. Its original stop must still guard the retired key.
CREATE TABLE stop_protections (
    id           INTEGER PRIMARY KEY,
    member_id    INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    task_id      INTEGER,
    pane_id      TEXT NOT NULL,
    run_gen      INTEGER NOT NULL,
    host_open    INTEGER NOT NULL,
    stage_id     INTEGER,
    proven_at_ms INTEGER,
    UNIQUE (host_open, pane_id, run_gen)
);
CREATE INDEX stop_protections_by_key ON stop_protections (member_id, task_id, proven_at_ms);
-- A task's move from one member to another that the person requested, staged
-- before the run it leaves is stopped and made only once that stop is proven. after_turn: it
-- waits for that run's turn to end. asked_by: who asked, 0 for the person. blocked: frozen, its
-- stop not proven; nothing moves or starts until an explicit recovery with a matching proof.
CREATE TABLE pending_handoffs (
    stage_id      INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id       INTEGER NOT NULL UNIQUE REFERENCES tasks(id) ON DELETE CASCADE,
    from_member   INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    to_member     INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    why           TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    after_turn    INTEGER NOT NULL DEFAULT 0,
    asked_by      INTEGER,
    protection_id INTEGER REFERENCES stop_protections(id) ON DELETE CASCADE,
    blocked       INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX pending_handoffs_by_from_member ON pending_handoffs (from_member);
CREATE INDEX pending_handoffs_by_to_member ON pending_handoffs (to_member);
CREATE INDEX pending_handoffs_by_protection ON pending_handoffs (protection_id);
CREATE TABLE operation_receipts (
    caller_scope   TEXT NOT NULL,
    op_id          TEXT NOT NULL,
    request_digest TEXT NOT NULL,
    reply_json     TEXT,
    interrupted_json TEXT,
    created_at_ms  INTEGER NOT NULL,
    state          TEXT NOT NULL DEFAULT 'final',
    stage_id       INTEGER UNIQUE REFERENCES pending_handoffs(stage_id) ON DELETE CASCADE,
    CHECK ((state = 'pending' AND reply_json IS NULL AND interrupted_json IS NOT NULL AND stage_id IS NOT NULL)
        OR (state = 'final' AND reply_json IS NOT NULL AND interrupted_json IS NULL AND stage_id IS NULL)),
    PRIMARY KEY (caller_scope, op_id)
);
CREATE INDEX operation_receipts_created_at ON operation_receipts (created_at_ms);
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
-- Retain the origin of work moved after a refusal, even after the block is resolved.
-- moved_by identifies who moved it (0 for the person), resolved_at_ms records when.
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
-- A timed rest of a member, for what is no usage or credit refusal: a model that is unavailable,
-- or its harness's errors in a row. It holds the member out of new work until until_ms.
CREATE TABLE member_cooldowns (
    member_id INTEGER PRIMARY KEY REFERENCES members(id) ON DELETE CASCADE,
    until_ms  INTEGER NOT NULL,
    reason    TEXT NOT NULL
);
CREATE TABLE run_grants (
    token         TEXT PRIMARY KEY,
    member_id     INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    task_id       INTEGER REFERENCES tasks(id) ON DELETE CASCADE,
    run_gen       INTEGER NOT NULL,
    created_at_ms INTEGER NOT NULL,
    revoked_at_ms INTEGER
);
CREATE INDEX run_grants_by_member_task ON run_grants (member_id, task_id);
CREATE INDEX run_grants_by_task ON run_grants (task_id);
CREATE TABLE app_settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE task_checks (
    task_id   INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    target_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    PRIMARY KEY (task_id, target_id),
    CHECK (task_id <> target_id)
);
CREATE INDEX checks_by_target ON task_checks (target_id);
CREATE TABLE project_memory (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id        INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    seq               INTEGER NOT NULL CHECK (seq > 0),
    author_id         INTEGER REFERENCES members(id),
    author_name       TEXT NOT NULL,
    author_role       TEXT NOT NULL,
    created_at_ms     INTEGER NOT NULL,
    origin            TEXT NOT NULL CHECK (origin IN ('save', 'finish', 'check')),
    scope             TEXT NOT NULL CHECK (scope IN ('project', 'task')),
    source_task_id    INTEGER REFERENCES tasks(id) ON DELETE SET NULL,
    kind              TEXT NOT NULL CHECK (kind IN ('decision', 'finding', 'attempt', 'verification')),
    topic             TEXT NOT NULL CHECK (topic IN ('requirement', 'choice', 'change', 'risk', 'test', 'gap')),
    summary           TEXT CHECK (summary IS NULL OR length(CAST(summary AS BLOB)) BETWEEN 1 AND 1024),
    limitation        TEXT NOT NULL DEFAULT 'unknown' CHECK (limitation IN ('unknown', 'partial', 'sample', 'environment', 'none_stated')),
    basis             TEXT NOT NULL DEFAULT 'reported' CHECK (basis IN ('reported', 'observed')),
    task_outcome      TEXT CHECK (task_outcome IS NULL OR task_outcome IN ('success', 'partial', 'blocked')),
    attempt           TEXT CHECK ((kind = 'attempt' AND attempt IS NOT NULL AND attempt IN ('tried', 'failed', 'succeeded', 'cancelled')) OR (kind <> 'attempt' AND attempt IS NULL)),
    verdict           TEXT CHECK ((kind = 'verification' AND verdict IS NOT NULL AND verdict IN ('pass', 'fail', 'inconclusive', 'not_run')) OR (kind <> 'verification' AND verdict IS NULL)),
    supersedes_id     INTEGER UNIQUE REFERENCES project_memory(id) ON DELETE SET NULL,
    source_cancelled  INTEGER NOT NULL DEFAULT 0 CHECK (source_cancelled IN (0, 1)),
    withdrawn_at_ms   INTEGER,
    withdrawn_by_name TEXT,
    withdrawn_by_role TEXT,
    UNIQUE (project_id, seq),
    CHECK (scope = 'task' OR (source_task_id IS NULL AND origin = 'save')),
    CHECK ((withdrawn_at_ms IS NULL AND withdrawn_by_name IS NULL AND withdrawn_by_role IS NULL) OR (withdrawn_at_ms IS NOT NULL AND withdrawn_by_name IS NOT NULL AND withdrawn_by_role IS NOT NULL))
);
CREATE INDEX memory_by_project ON project_memory (project_id, created_at_ms DESC, id DESC);
CREATE INDEX memory_by_author ON project_memory (author_id);
CREATE INDEX memory_by_source ON project_memory (source_task_id);
CREATE TABLE project_specs (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id      INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    slug            TEXT NOT NULL,
    title           TEXT NOT NULL,
    status          TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'paused', 'completed', 'archived')),
    priority        TEXT NOT NULL DEFAULT 'medium' CHECK (priority IN ('high', 'medium', 'low')),
    objective       TEXT NOT NULL DEFAULT '',
    body_md         TEXT NOT NULL DEFAULT '',
    milestones_json TEXT NOT NULL DEFAULT '[]',
    created_at_ms   INTEGER NOT NULL,
    updated_at_ms   INTEGER NOT NULL,
    UNIQUE (project_id, slug)
);
CREATE INDEX project_specs_by_project ON project_specs (project_id, updated_at_ms DESC, id DESC);
CREATE TABLE spec_criteria (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    spec_id        INTEGER NOT NULL REFERENCES project_specs(id) ON DELETE CASCADE,
    seq            INTEGER NOT NULL CHECK (seq > 0),
    text           TEXT NOT NULL,
    accepted       INTEGER NOT NULL DEFAULT 0 CHECK (accepted IN (0, 1)),
    accepted_by    TEXT,
    accepted_at_ms INTEGER,
    needs_recheck  INTEGER NOT NULL DEFAULT 0 CHECK (needs_recheck IN (0, 1)),
    updated_at_ms  INTEGER NOT NULL,
    UNIQUE (spec_id, seq),
    CHECK ((accepted = 1 AND accepted_by IS NOT NULL AND accepted_at_ms IS NOT NULL) OR (accepted = 0 AND accepted_by IS NULL AND accepted_at_ms IS NULL))
);
CREATE TABLE spec_task_links (
    spec_id INTEGER NOT NULL REFERENCES project_specs(id) ON DELETE CASCADE,
    task_id INTEGER NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    PRIMARY KEY (spec_id, task_id)
);
CREATE INDEX spec_task_links_by_task ON spec_task_links (task_id);
CREATE TABLE spec_memory_links (
    spec_id   INTEGER NOT NULL REFERENCES project_specs(id) ON DELETE CASCADE,
    memory_id INTEGER NOT NULL REFERENCES project_memory(id) ON DELETE CASCADE,
    PRIMARY KEY (spec_id, memory_id)
);
CREATE INDEX spec_memory_links_by_memory ON spec_memory_links (memory_id);

-- A standing seat may claim an existing harness conversation, even while its project is archived.
CREATE TABLE external_sessions (
    member_id        INTEGER PRIMARY KEY REFERENCES members(id) ON DELETE CASCADE,
    harness          TEXT NOT NULL,
    session_id       TEXT NOT NULL,
    locator          TEXT,
    history_boundary TEXT,
    created_at       INTEGER NOT NULL,
    UNIQUE (harness, session_id)
);

-- Switch releases the claim, but its final transcript flush may still arrive afterwards.
CREATE TABLE retired_session_boundaries (
    member_id        INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    harness          TEXT NOT NULL,
    session_id       TEXT NOT NULL,
    locator          TEXT,
    history_boundary TEXT,
    created_at       INTEGER NOT NULL,
    PRIMARY KEY (member_id, harness, session_id)
);

-- The Counsel Consensus Group. Both marks are a Counsel's: the Consensus Coordinator, at most one
-- on a team, and the Counsels its questions go to, which the Coordinator is never one of. A
-- refusal in words is the ledger's (Ledger::member_set_consensus).
ALTER TABLE members ADD COLUMN is_consensus_coordinator INTEGER NOT NULL DEFAULT 0
    CHECK (is_consensus_coordinator = 0 OR (is_consensus_coordinator = 1 AND role = 'counsel'));
ALTER TABLE members ADD COLUMN in_consensus INTEGER NOT NULL DEFAULT 0
    CHECK (in_consensus = 0 OR (in_consensus = 1 AND role = 'counsel' AND is_consensus_coordinator = 0));
CREATE UNIQUE INDEX members_one_consensus_coordinator ON members (project_id)
    WHERE is_consensus_coordinator = 1 AND left_at_ms IS NULL;
-- One question asked of the group, numbered in its project. version: counts up with each
-- amendment. opened_at_ms: when the first positions went to the Coordinator; none while they are
-- sealed. followup_count: automatic follow-ups since the person last wrote to the Coordinator.
-- parent_round_id: the earlier round this one takes up again. last_delivered_entry_id: the newest
-- entry there was as the Coordinator was last given the replies; what is above it, it has yet to be.
CREATE TABLE consensus_rounds (
    id                      INTEGER PRIMARY KEY,
    project_id              INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    number                  INTEGER NOT NULL,
    title                   TEXT NOT NULL,
    question                TEXT NOT NULL,
    context                 TEXT NOT NULL DEFAULT '',
    version                 INTEGER NOT NULL DEFAULT 1,
    state                   TEXT NOT NULL CHECK (state IN ('active', 'noted', 'closed', 'superseded')),
    followup_count          INTEGER NOT NULL DEFAULT 0,
    opened_at_ms            INTEGER,
    synthesis               TEXT,
    parent_round_id         INTEGER REFERENCES consensus_rounds(id),
    last_delivered_entry_id INTEGER NOT NULL DEFAULT 0,
    created_at_ms           INTEGER NOT NULL,
    updated_at_ms           INTEGER NOT NULL,
    closed_at_ms            INTEGER,
    UNIQUE (project_id, number)
);
CREATE UNIQUE INDEX consensus_rounds_one_active ON consensus_rounds (project_id) WHERE state = 'active';
CREATE INDEX consensus_rounds_by_parent ON consensus_rounds (parent_round_id);
-- Who a round is for, as it started: a Counsel that joins the group later has no row in it, and so
-- may read none of it. seen_version: the last version of the question it was given. The rest is of
-- what it was last asked. asked_kind: what its reply is (none: it was asked nothing). asked_prompt:
-- the follow-up question or the claim (none: the round's own question). asked_message_id: the
-- message that asks it, which leaves any before it behind. prompt_read, nudged, skip_told: whether
-- it read it, was reminded of it, and the Coordinator was told that it was skipped.
CREATE TABLE consensus_participants (
    round_id         INTEGER NOT NULL REFERENCES consensus_rounds(id) ON DELETE CASCADE,
    member_id        INTEGER NOT NULL REFERENCES members(id),
    role             TEXT NOT NULL CHECK (role IN ('targeted', 'observer')),
    status           TEXT NOT NULL CHECK (status IN ('pending', 'waiting_for_owner', 'answered', 'skipped', 'observer')),
    seen_version     INTEGER NOT NULL DEFAULT 0,
    asked_kind       TEXT CHECK (asked_kind IN ('position', 'followup', 'verification')),
    asked_prompt     TEXT,
    asked_message_id INTEGER,
    prompt_read      INTEGER NOT NULL DEFAULT 0 CHECK (prompt_read IN (0, 1)),
    nudged           INTEGER NOT NULL DEFAULT 0 CHECK (nudged IN (0, 1)),
    skip_told        INTEGER NOT NULL DEFAULT 0 CHECK (skip_told IN (0, 1)),
    updated_at_ms    INTEGER NOT NULL,
    PRIMARY KEY (round_id, member_id)
);
CREATE INDEX consensus_participants_by_member ON consensus_participants (member_id);
-- What a participant wrote on a round, and the version of the question it answers.
CREATE TABLE consensus_entries (
    id            INTEGER PRIMARY KEY,
    round_id      INTEGER NOT NULL,
    version       INTEGER NOT NULL,
    member_id     INTEGER NOT NULL,
    kind          TEXT NOT NULL CHECK (kind IN ('position', 'clarification', 'followup', 'verification')),
    body          TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    FOREIGN KEY (round_id, member_id) REFERENCES consensus_participants(round_id, member_id) ON DELETE CASCADE
);
CREATE INDEX consensus_entries_by_round ON consensus_entries (round_id, member_id);

-- Project Routines. closed_at_ms: when the person closed the project; none while it is open, and
-- none where only the host was started again, as routines go on then.
ALTER TABLE projects ADD COLUMN closed_at_ms INTEGER;
UPDATE projects SET closed_at_ms = archived_at_ms WHERE archived_at_ms IS NOT NULL;
-- origin: who a round is of, the Coordinator's own or a routine's. One of each may be active at once.
ALTER TABLE consensus_rounds ADD COLUMN origin TEXT NOT NULL DEFAULT 'manual' CHECK (origin IN ('manual', 'routine'));
DROP INDEX consensus_rounds_one_active;
CREATE UNIQUE INDEX consensus_rounds_one_active_of_origin ON consensus_rounds (project_id, origin) WHERE state = 'active';
-- A prompt sent to one to three Counsels by itself. weekdays: a bit for each day it runs on, bit 0
-- Monday. times: a JSON list of "HH:MM" by the clock of timezone, an IANA name, sorted, each once.
-- paused_reason: why the board turned it off; none where the person did. next_run_at_ms: none while
-- it is off.
CREATE TABLE project_routines (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id     INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    name           TEXT NOT NULL,
    prompt         TEXT NOT NULL,
    coordinated    INTEGER NOT NULL DEFAULT 0 CHECK (coordinated IN (0, 1)),
    weekdays       INTEGER NOT NULL CHECK (weekdays BETWEEN 1 AND 127),
    times          TEXT NOT NULL,
    timezone       TEXT NOT NULL,
    timeout_min    INTEGER NOT NULL CHECK (timeout_min BETWEEN 5 AND 240),
    enabled        INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    paused_reason  TEXT,
    next_run_at_ms INTEGER,
    created_at_ms  INTEGER NOT NULL,
    updated_at_ms  INTEGER NOT NULL,
    CHECK (enabled = 0 OR paused_reason IS NULL)
);
CREATE INDEX project_routines_by_project ON project_routines (project_id);
CREATE INDEX project_routines_due ON project_routines (next_run_at_ms) WHERE enabled = 1;
CREATE TABLE project_routine_members (
    routine_id INTEGER NOT NULL REFERENCES project_routines(id) ON DELETE CASCADE,
    member_id  INTEGER NOT NULL REFERENCES members(id),
    PRIMARY KEY (routine_id, member_id)
);
CREATE INDEX project_routine_members_by_member ON project_routine_members (member_id);
-- What came of each time a routine was to run. slot_at_ms: the time it was set for, which one run
-- can have; none for one started by hand. coordinated: as the routine was when it ran. round_id: the
-- round that asked it; none where nobody was asked.
CREATE TABLE project_routine_runs (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    routine_id     INTEGER NOT NULL REFERENCES project_routines(id) ON DELETE CASCADE,
    slot_at_ms     INTEGER,
    state          TEXT NOT NULL CHECK (state IN ('running', 'done', 'partial', 'no_reply', 'missed', 'skipped', 'cancelled')),
    coordinated    INTEGER NOT NULL CHECK (coordinated IN (0, 1)),
    round_id       INTEGER UNIQUE REFERENCES consensus_rounds(id),
    deadline_at_ms INTEGER,
    note           TEXT,
    started_at_ms  INTEGER NOT NULL,
    ended_at_ms    INTEGER,
    UNIQUE (routine_id, slot_at_ms),
    CHECK ((state = 'running') = (ended_at_ms IS NULL))
);
CREATE INDEX project_routine_runs_open ON project_routine_runs (state) WHERE state = 'running';

-- On-demand routines: one with no weekday, no time and no timezone runs only as the person runs it by
-- hand, so it is never on and has no next run. SQLite changes a check only with its table, and dropping
-- the table deletes the members and runs of its routines with it (ON DELETE CASCADE): all three are set
-- aside and put back, with the last ids given out, which are never given again.
CREATE TEMP TABLE kept_routines AS SELECT * FROM project_routines;
CREATE TEMP TABLE kept_routine_members AS SELECT * FROM project_routine_members;
CREATE TEMP TABLE kept_routine_runs AS SELECT * FROM project_routine_runs;
CREATE TEMP TABLE kept_routine_ids AS
    SELECT name, seq FROM sqlite_sequence WHERE name IN ('project_routines', 'project_routine_runs') ORDER BY rowid;
DROP TABLE project_routines;
-- A prompt sent to one to three Counsels, by itself or on demand. weekdays: a bit for each day it runs
-- on, bit 0 Monday; 0 for one on demand. times: a JSON list of "HH:MM" by the clock of timezone, an
-- IANA name, sorted, each once. paused_reason: why the board turned it off; none where the person did.
-- next_run_at_ms: none while it is off.
CREATE TABLE project_routines (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id     INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    name           TEXT NOT NULL,
    prompt         TEXT NOT NULL,
    coordinated    INTEGER NOT NULL DEFAULT 0 CHECK (coordinated IN (0, 1)),
    weekdays       INTEGER NOT NULL CHECK (weekdays BETWEEN 0 AND 127),
    times          TEXT NOT NULL,
    timezone       TEXT NOT NULL,
    timeout_min    INTEGER NOT NULL CHECK (timeout_min BETWEEN 5 AND 240),
    enabled        INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    paused_reason  TEXT,
    next_run_at_ms INTEGER,
    created_at_ms  INTEGER NOT NULL,
    updated_at_ms  INTEGER NOT NULL,
    CHECK (weekdays > 0 OR (times = '[]' AND timezone = '' AND enabled = 0 AND paused_reason IS NULL AND next_run_at_ms IS NULL)),
    CHECK (enabled = 0 OR paused_reason IS NULL)
);
CREATE INDEX project_routines_by_project ON project_routines (project_id);
CREATE INDEX project_routines_due ON project_routines (next_run_at_ms) WHERE enabled = 1;
INSERT INTO project_routines SELECT * FROM kept_routines;
INSERT INTO project_routine_members SELECT * FROM kept_routine_members;
INSERT INTO project_routine_runs SELECT * FROM kept_routine_runs;
DELETE FROM sqlite_sequence WHERE name IN ('project_routines', 'project_routine_runs');
INSERT INTO sqlite_sequence (name, seq) SELECT name, seq FROM kept_routine_ids;
DROP TABLE kept_routine_ids;
DROP TABLE kept_routine_runs;
DROP TABLE kept_routine_members;
DROP TABLE kept_routines;

-- Threads of a project. A row of projects is one board of its own, a thread: its team, tasks, messages,
-- memory, specs and routines are its alone. A workspace is the project the person sees it under, and
-- goes with its last thread. Every project from before is the one thread of a workspace of its own.
-- projects is only added to, never made anew: dropping it would delete the rows of its threads with it.
CREATE TABLE workspaces (
    id   INTEGER PRIMARY KEY,
    name TEXT NOT NULL
);
-- workspace_id: every project has one; it is nullable only because SQLite adds no column that is NOT
-- NULL and names another table. forked_from_id: the thread this one was forked from, for the person to
-- see; none where it was not, or where that one was removed since. The one reference between threads.
ALTER TABLE projects ADD COLUMN workspace_id INTEGER REFERENCES workspaces(id);
ALTER TABLE projects ADD COLUMN forked_from_id INTEGER REFERENCES projects(id) ON DELETE SET NULL;
CREATE INDEX projects_by_workspace ON projects (workspace_id);
CREATE INDEX projects_by_fork ON projects (forked_from_id);
INSERT INTO workspaces (id, name) SELECT id, name FROM projects;
UPDATE projects SET workspace_id = id;

-- Rules of a thread's own. rules: the user's rules for its team, a JSON object as in
-- app_settings['global_rules'], which are the Default rules a new thread is given a copy of; none where
-- it has none. Every thread there is, closed and archived ones too, goes on with those it had until now.
ALTER TABLE projects ADD COLUMN rules TEXT;
UPDATE projects SET rules = (SELECT value FROM app_settings WHERE key = 'global_rules');
-- acked_role_rev, acked_rules_rev: the revisions of the role brief and of the rules the conversation is
-- known to have been given, each 16 hexadecimal digits; none where that is not known.
ALTER TABLE conversations ADD COLUMN acked_role_rev TEXT;
ALTER TABLE conversations ADD COLUMN acked_rules_rev TEXT;
