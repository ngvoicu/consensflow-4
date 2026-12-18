//! Task, dependency DAG, and pending-handoff rows in the board store (`ARCH-25`).

use cf_proto::{TaskOutcome, TaskState, Tier};
use rusqlite::{params, OptionalExtension};

use crate::schema::{from_ms, ms, role_text, state_text, task_row, CLOSED_WITH_ITS_TASK, TASK_COLS, THE_PERSON};
use crate::{Ledger, LedgerError, Party, PendingHandoff, Reservation, Route, StopRun, Task};

#[derive(Debug, Clone, Copy)]
pub enum HandoffRun<'a> {
    AfterTurn,
    /// A manual move that waits for this run's turn to end (`QM-05`): bound to the run from
    /// the moment it is accepted. Its protection holds nothing back while the run is in its turn
    /// ([`Ledger::stop_unproven`]); any stop of that run begins it ([`Ledger::protect_stop`]).
    /// A request in its place for the same run keeps the same protection.
    AwaitTurn(&'a StopRun),
    Begin(&'a StopRun),
    Join(&'a StopRun),
}

#[derive(Debug, Clone, Copy)]
pub struct HandoffRequest<'a> {
    pub task_id: i64,
    pub from_member: i64,
    pub to_member: i64,
    pub why: &'a str,
    pub asked_by: Party,
    pub run: HandoffRun<'a>,
    pub reservation: Option<Reservation<'a>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffOutcome {
    Moved,
    MoveNotCommitted,
    Blocked,
}

const HANDOFF_COLS: &str =
    "task_id, from_member, to_member, why, created_at_ms, stage_id, after_turn, asked_by, blocked, protection_id";

fn handoff_row(row: &rusqlite::Row<'_>) -> crate::schema::Raw<PendingHandoff> {
    Ok(Ok(PendingHandoff {
        stage_id: row.get(5)?,
        after_turn: row.get(6)?,
        asked_by: Party::from_stored(row.get(7)?),
        blocked: row.get(8)?,
        protection_id: row.get(9)?,
        task_id: row.get(0)?,
        from_member: row.get(1)?,
        to_member: row.get(2)?,
        why: row.get(3)?,
        created_at_ms: from_ms(row.get(4)?),
    }))
}

impl Ledger {
    pub fn task_add(&self, project_id: i64, title: &str, brief: &str, now_ms: u64) -> Result<Task, LedgerError> {
        self.task_add_with_blind(project_id, title, brief, false, now_ms)
    }

    /// Creates a new backlog task with an explicit persisted `blind` classification (`0` or `1`).
    pub fn task_add_with_blind(
        &self,
        project_id: i64,
        title: &str,
        brief: &str,
        blind: bool,
        now_ms: u64,
    ) -> Result<Task, LedgerError> {
        let conn = self.conn();
        conn.prepare_cached(
            "INSERT INTO tasks (project_id, title, brief, state, created_at_ms, updated_at_ms, blind)
             VALUES (?1, ?2, ?3, 'backlog', ?4, ?4, ?5)",
        )?
        .execute(params![project_id, title, brief, ms(now_ms), i64::from(blind)])?;
        Ok(Task {
            id: conn.last_insert_rowid(),
            project_id,
            title: title.to_owned(),
            brief: brief.to_owned(),
            state: TaskState::Backlog,
            assignee: None,
            result: None,
            nudged: false,
            told: false,
            said: None,
            given_by: None,
            changed_at_ms: now_ms,
            check: None,
            first_given_to: None,
            route: None,
            parent_feature_id: None,
            lined_seq: None,
            continue_from_task_id: None,
            outcome: None,
            blind: Some(blind),
        })
    }

    /// Persists an explicit `blind` classification (`0` or `1`) on a task.
    pub fn task_set_blind(&self, id: i64, blind: bool) -> Result<(), LedgerError> {
        self.exec("UPDATE tasks SET blind = ?2 WHERE id = ?1", params![id, i64::from(blind)])
    }

    /// Clears `tasks.blind` to `NULL` to simulate an unclassified pre-upgrade layout-44 row in tests.
    #[doc(hidden)]
    pub fn task_clear_blind_for_test(&self, id: i64) -> Result<(), LedgerError> {
        self.exec("UPDATE tasks SET blind = NULL WHERE id = ?1", [id])
    }

    /// Writes down who gave a task: the member that wrote it, or `None` for the person.
    pub fn task_set_given_by(&self, id: i64, member: Option<i64>) -> Result<(), LedgerError> {
        self.exec("UPDATE tasks SET given_by = ?2 WHERE id = ?1", params![id, member.unwrap_or(THE_PERSON)])
    }

    /// Links a task to an earlier task whose archived worker session it continues (`--after`, `A2-04`).
    pub fn task_set_continue_from(&self, id: i64, prev_task_id: Option<i64>) -> Result<(), LedgerError> {
        self.exec("UPDATE tasks SET continue_from_task_id = ?2 WHERE id = ?1", params![id, prev_task_id])
    }

    /// Unfinished tasks in a project that continue from `prev_task_id`, oldest first (`A2-04`).
    pub fn tasks_continuing_from(&self, project_id: i64, prev_task_id: i64) -> Result<Vec<Task>, LedgerError> {
        self.many(
            &format!(
                "SELECT {TASK_COLS} FROM tasks
                 WHERE project_id = ?1 AND continue_from_task_id = ?2
                   AND state NOT IN ('finished', 'checked', 'cancelled')
                 ORDER BY id"
            ),
            params![project_id, prev_task_id],
            task_row,
        )
    }

    pub fn task(&self, id: i64) -> Result<Option<Task>, LedgerError> {
        self.one(&format!("SELECT {TASK_COLS} FROM tasks WHERE id = ?1"), [id], task_row)
    }

    pub fn tasks(&self, project_id: i64) -> Result<Vec<Task>, LedgerError> {
        self.many(&format!("SELECT {TASK_COLS} FROM tasks WHERE project_id = ?1 ORDER BY id"), [project_id], task_row)
    }

    /// The oldest task a member holds in hand, if it holds one: a worker's that is not
    /// accepted, a lead's feature that is not finished. A lead's features sent back to it are
    /// not in its hand ([`Ledger::reopened_of`]).
    pub fn open_task_of(&self, member_id: i64) -> Result<Option<Task>, LedgerError> {
        self.one(
            &format!(
                "SELECT {TASK_COLS} FROM tasks
                 WHERE assignee = ?1 AND state NOT IN ('backlog', 'lined', 'finished', 'checked', 'reopened', 'cancelled')
                 ORDER BY id LIMIT 1"
            ),
            [member_id],
            task_row,
        )
    }

    /// Every task a member holds in hand, oldest first: a member that takes tasks holds as
    /// many as it is given, each in a terminal of its own; a lead one feature at a time.
    pub fn open_tasks_of(&self, member_id: i64) -> Result<Vec<Task>, LedgerError> {
        self.many(
            &format!(
                "SELECT {TASK_COLS} FROM tasks
                 WHERE assignee = ?1 AND state NOT IN ('backlog', 'lined', 'finished', 'checked', 'reopened', 'cancelled')
                 ORDER BY id"
            ),
            [member_id],
            task_row,
        )
    }

    /// IDs of every task a member holds in hand, oldest first, without loading task briefs or
    /// results. Uses the exact same predicate and ordering as [`Ledger::open_tasks_of`].
    pub fn open_task_ids_of(&self, member_id: i64) -> Result<Vec<i64>, LedgerError> {
        self.many(
            "SELECT id FROM tasks
             WHERE assignee = ?1 AND state NOT IN ('backlog', 'lined', 'finished', 'checked', 'reopened', 'cancelled')
             ORDER BY id",
            [member_id],
            |row| row.get(0).map(Ok),
        )
    }

    /// Puts a task at the end of its worker's line: in line, after every task that went into
    /// a line before it.
    pub fn task_line_up(&self, id: i64, now_ms: u64) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE tasks SET state = 'lined', updated_at_ms = ?2,
                 lined_seq = (SELECT COALESCE(MAX(lined_seq), 0) + 1 FROM tasks)
             WHERE id = ?1",
            params![id, ms(now_ms)],
        )
    }

    /// Puts a task at the head of its FIFO line (before every currently queued task), used when
    /// a removed Lead's unfinished feature returns to the shared Lead line.
    pub fn task_line_up_head(&self, id: i64, now_ms: u64) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE tasks SET state = 'lined', updated_at_ms = ?2,
                 lined_seq = (SELECT COALESCE(MIN(lined_seq), 1) - 1 FROM tasks)
             WHERE id = ?1",
            params![id, ms(now_ms)],
        )
    }

    /// The first task in a member's own line, kept from a store of the time a member held one
    /// task at a time.
    pub fn next_in_line(&self, member_id: i64) -> Result<Option<Task>, LedgerError> {
        self.one(
            &format!(
                "SELECT {TASK_COLS} FROM tasks WHERE state = 'lined' AND assignee = ?1 ORDER BY lined_seq, id LIMIT 1"
            ),
            [member_id],
            task_row,
        )
    }

    /// All tasks waiting in a member's own line, in FIFO order (`lined_seq, id`).
    pub fn lined_for(&self, member_id: i64) -> Result<Vec<Task>, LedgerError> {
        self.many(
            &format!("SELECT {TASK_COLS} FROM tasks WHERE state = 'lined' AND assignee = ?1 ORDER BY lined_seq, id"),
            [member_id],
            task_row,
        )
    }

    /// The tasks of a project that wait for a slot (given by role and tier while it was empty,
    /// or its member stopped), nobody's yet, in the order they went in.
    pub fn waiting_for_a_slot(&self, project_id: i64) -> Result<Vec<Task>, LedgerError> {
        self.many(
            &format!(
                "SELECT {TASK_COLS} FROM tasks
                 WHERE project_id = ?1 AND state = 'lined' AND assignee IS NULL
                   AND route_role IS NOT NULL
                 ORDER BY lined_seq, id"
            ),
            [project_id],
            task_row,
        )
    }

    /// Writes down the role (and optional tier) a task is given by.
    pub fn task_set_route(&self, id: i64, route: Option<Route>) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE tasks SET route_role = ?2, route_tier = ?3, route_asked = ?4 WHERE id = ?1",
            params![
                id,
                route.map(|route| role_text(route.role)),
                route.and_then(|route| route.tier).map(Tier::word),
                route.and_then(|route| route.asked).map(Tier::word)
            ],
        )
    }

    /// How many tasks a member was given, ever: those it holds or held, and those first given to
    /// it.
    pub fn tasks_taken_by(&self, member_id: i64) -> Result<i64, LedgerError> {
        Ok(self
            .conn()
            .prepare_cached("SELECT COUNT(*) FROM tasks WHERE assignee = ?1 OR first_given_to = ?1")?
            .query_row([member_id], |row| row.get(0))?)
    }

    /// A lead's features that were sent back to it after they were finished, oldest first.
    pub fn reopened_of(&self, member_id: i64) -> Result<Vec<Task>, LedgerError> {
        self.many(
            &format!("SELECT {TASK_COLS} FROM tasks WHERE assignee = ?1 AND state = 'reopened' ORDER BY id"),
            [member_id],
            task_row,
        )
    }

    /// The tasks a member gave that are open: given out, and not accepted.
    pub fn open_tasks_given_by(&self, member_id: i64) -> Result<Vec<Task>, LedgerError> {
        self.many(
            &format!(
                "SELECT {TASK_COLS} FROM tasks
                 WHERE given_by = ?1 AND assignee IS NOT NULL AND assignee != ?1
                   AND state NOT IN ('backlog', 'finished', 'checked', 'cancelled') ORDER BY id"
            ),
            [member_id],
            task_row,
        )
    }

    /// Writes down what was verified of a lead's feature, and by whom; `None` takes it away.
    pub fn task_set_check(&self, id: i64, check: Option<(&str, Party)>, now_ms: u64) -> Result<(), LedgerError> {
        let (what, by) = match check {
            Some((what, Party::Member(member))) => (Some(what), member),
            Some((what, _)) => (Some(what), THE_PERSON),
            None => (None, THE_PERSON),
        };
        self.exec(
            "UPDATE tasks SET checked = ?2, checked_by = ?3, updated_at_ms = ?4 WHERE id = ?1",
            params![id, what, by, ms(now_ms)],
        )
    }

    pub fn task_set_state(&self, id: i64, state: TaskState, now_ms: u64) -> Result<(), LedgerError> {
        self.atomic(|| {
            self.exec(
                "UPDATE tasks SET state = ?2, updated_at_ms = ?3 WHERE id = ?1",
                params![id, state_text(state), ms(now_ms)],
            )?;
            if state == TaskState::Cancelled {
                // Stamp `source_cancelled = 1` atomically on cancellation so later task deletion
                // (`ON DELETE SET NULL`) never resurrects cancelled-task memory (`[OE-10]`).
                self.memory_mark_source_cancelled(id)?;
            }
            Ok(())
        })
    }

    /// Gives a task to a member; the first member it is given to is kept as that.
    pub fn task_set_assignee(&self, id: i64, member_id: Option<i64>, now_ms: u64) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE tasks SET assignee = ?2, updated_at_ms = ?3,
                 first_given_to = CASE WHEN first_given_to = 0 THEN COALESCE(?2, 0) ELSE first_given_to END
             WHERE id = ?1",
            params![id, member_id, ms(now_ms)],
        )
    }

    pub fn task_set_result(&self, id: i64, result: &str, now_ms: u64) -> Result<(), LedgerError> {
        self.exec("UPDATE tasks SET result = ?2, updated_at_ms = ?3 WHERE id = ?1", params![id, result, ms(now_ms)])
    }

    /// Writes down how a task's work came out; `None` takes it away.
    pub fn task_set_outcome(&self, task_id: i64, outcome: Option<TaskOutcome>, now: u64) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE tasks SET outcome = ?2, updated_at_ms = ?3 WHERE id = ?1",
            params![task_id, outcome.as_ref().map(TaskOutcome::word), ms(now)],
        )
    }

    /// Rewrites a task's brief: told more before its member reads it.
    pub fn task_set_brief(&self, id: i64, brief: &str) -> Result<(), LedgerError> {
        self.exec("UPDATE tasks SET brief = ?2 WHERE id = ?1", params![id, brief])
    }

    /// Writes down that whoever decides on a task was told its worker is not getting on,
    /// or that the worker got on since.
    pub fn task_set_told(&self, id: i64, told: bool) -> Result<(), LedgerError> {
        self.exec("UPDATE tasks SET told = ?2 WHERE id = ?1", params![id, i64::from(told)])
    }

    /// Keeps what a worker said as its turn ended with nothing reported; `None` forgets it.
    pub fn task_set_said(&self, id: i64, said: Option<&str>) -> Result<(), LedgerError> {
        self.exec("UPDATE tasks SET said = ?2 WHERE id = ?1", params![id, said])
    }

    pub fn task_set_nudged(&self, id: i64, nudged: bool) -> Result<(), LedgerError> {
        self.exec("UPDATE tasks SET nudged = ?2 WHERE id = ?1", params![id, i64::from(nudged)])
    }

    pub fn task_set_parent_feature(&self, task_id: i64, parent_feature_id: Option<i64>) -> Result<(), LedgerError> {
        self.exec("UPDATE tasks SET parent_feature_id = ?2 WHERE id = ?1", params![task_id, parent_feature_id])
    }

    /// A lead's feature's tasks: those written while it was the feature in hand (`parent_feature_id`,
    /// `ARCH-21`), whatever their state, oldest first.
    pub fn tasks_of_feature(&self, project_id: i64, feature_id: i64) -> Result<Vec<Task>, LedgerError> {
        self.many(
            &format!("SELECT {TASK_COLS} FROM tasks WHERE project_id = ?1 AND parent_feature_id = ?2 ORDER BY id"),
            params![project_id, feature_id],
            task_row,
        )
    }

    pub fn task_dependencies_add(&self, task_id: i64, needs: &[i64]) -> Result<(), LedgerError> {
        self.atomic(|| {
            let conn = self.conn();
            let mut stmt = conn
                .prepare_cached("INSERT OR IGNORE INTO task_dependencies (task_id, needs_task_id) VALUES (?1, ?2)")?;
            for &need in needs {
                stmt.execute(params![task_id, need])?;
            }
            Ok(())
        })
    }

    /// Replaces every prerequisite of `task_id` with `needs`, in one change; none clears them.
    pub fn task_dependencies_replace(&self, task_id: i64, needs: &[i64]) -> Result<(), LedgerError> {
        self.atomic(|| {
            self.exec("DELETE FROM task_dependencies WHERE task_id = ?1", [task_id])?;
            self.task_dependencies_add(task_id, needs)
        })
    }

    pub fn task_dependencies_of(&self, task_id: i64) -> Result<Vec<i64>, LedgerError> {
        self.many(
            "SELECT needs_task_id FROM task_dependencies WHERE task_id = ?1 ORDER BY needs_task_id",
            [task_id],
            |row| row.get(0).map(Ok),
        )
    }

    /// All `(task_id, needs_task_id)` edges for tasks belonging to `project_id`, ordered by
    /// `task_id, needs_task_id` — lets batch views avoid per-task dependency queries (`ARCH-24`).
    pub fn task_dependencies_in_project(&self, project_id: i64) -> Result<Vec<(i64, i64)>, LedgerError> {
        self.many(
            "SELECT d.task_id, d.needs_task_id
             FROM task_dependencies AS d
             JOIN tasks AS t ON t.id = d.task_id
             WHERE t.project_id = ?1
             ORDER BY d.task_id, d.needs_task_id",
            [project_id],
            |row| Ok(Ok((row.get(0)?, row.get(1)?))),
        )
    }

    pub fn task_dependents_of(&self, needs_task_id: i64) -> Result<Vec<i64>, LedgerError> {
        self.many(
            "SELECT task_id FROM task_dependencies WHERE needs_task_id = ?1 ORDER BY task_id",
            [needs_task_id],
            |row| row.get(0).map(Ok),
        )
    }

    /// The prerequisites of `task_id` that still hold it back: each not finished, and each that
    /// is and did not come out a success (the same rule as [`Task::satisfies_need`]).
    pub fn task_dependencies_unfinished(&self, task_id: i64) -> Result<Vec<i64>, LedgerError> {
        self.many(
            "SELECT d.needs_task_id
             FROM task_dependencies AS d
             JOIN tasks AS t ON t.id = d.needs_task_id
             WHERE d.task_id = ?1
               AND (t.state NOT IN ('finished', 'checked') OR COALESCE(t.outcome, 'success') != 'success')
             ORDER BY d.needs_task_id",
            [task_id],
            |row| row.get(0).map(Ok),
        )
    }

    /// Atomically replaces the non-blocking check references (`task_checks`) for `task_id` inside
    /// `project_id`. Enforces non-self and same-project membership for both endpoints via
    /// `INSERT ... SELECT` inside one transaction (an invalid target rolls back the whole update).
    pub fn task_checks_set(&self, project_id: i64, task_id: i64, targets: &[i64]) -> Result<(), LedgerError> {
        self.atomic(|| {
            let conn = self.conn();
            let owner_ok: bool = conn
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM tasks WHERE id = ?1 AND project_id = ?2)")?
                .query_row(params![task_id, project_id], |row| row.get(0))?;
            if !owner_ok {
                return Err(LedgerError::TaskCheckCrossProject);
            }
            conn.prepare_cached("DELETE FROM task_checks WHERE task_id = ?1")?.execute([task_id])?;
            let mut seen = Vec::with_capacity(targets.len());
            let mut stmt = conn.prepare_cached(
                "INSERT INTO task_checks (task_id, target_id)
                 SELECT t.id, target.id
                 FROM tasks AS t
                 JOIN tasks AS target ON target.project_id = t.project_id
                 WHERE t.id = ?1 AND t.project_id = ?2 AND target.id = ?3",
            )?;
            for &target_id in targets {
                if target_id == task_id {
                    return Err(LedgerError::TaskCheckSelfReference);
                }
                if seen.contains(&target_id) {
                    continue;
                }
                let inserted = stmt.execute(params![task_id, project_id, target_id])?;
                if inserted != 1 {
                    return Err(LedgerError::TaskCheckCrossProject);
                }
                seen.push(target_id);
            }
            Ok(())
        })
    }

    /// Non-blocking check target task IDs attached to `task_id`, ordered by `target_id`.
    pub fn task_checks_of(&self, task_id: i64) -> Result<Vec<i64>, LedgerError> {
        self.many(
            "SELECT c.target_id
             FROM task_checks AS c
             JOIN tasks AS t ON t.id = c.task_id
             JOIN tasks AS target ON target.id = c.target_id AND target.project_id = t.project_id
             WHERE c.task_id = ?1
             ORDER BY c.target_id",
            [task_id],
            |row| row.get(0).map(Ok),
        )
    }

    /// All `(task_id, target_id)` check-reference pairs within `project_id`, ordered by
    /// `task_id, target_id` (avoids N+1 queries on board views).
    pub fn task_checks_for_project(&self, project_id: i64) -> Result<Vec<(i64, i64)>, LedgerError> {
        self.many(
            "SELECT c.task_id, c.target_id
             FROM task_checks AS c
             JOIN tasks AS t ON t.id = c.task_id
             JOIN tasks AS target ON target.id = c.target_id
             WHERE t.project_id = ?1 AND target.project_id = ?1
             ORDER BY c.task_id, c.target_id",
            [project_id],
            |row| Ok(Ok((row.get(0)?, row.get(1)?))),
        )
    }

    /// A stage as hosts wrote it before stop protection (no `protection_id`, not guarded): an
    /// upgraded store's row, which only the person's Start retries. No host writes one any more;
    /// tests seed one with this.
    #[doc(hidden)]
    pub fn pending_handoff_seed_legacy(
        &self,
        task_id: i64,
        from_member: i64,
        to_member: i64,
        why: &str,
        now_ms: u64,
    ) -> Result<(), LedgerError> {
        self.exec(
            "INSERT INTO pending_handoffs (task_id, from_member, to_member, why, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (task_id) DO UPDATE SET
                 stage_id = excluded.stage_id,
                 from_member = excluded.from_member,
                 to_member = excluded.to_member,
                 why = excluded.why,
                 created_at_ms = excluded.created_at_ms WHERE NOT guarded",
            params![task_id, from_member, to_member, why, ms(now_ms)],
        )
    }

    pub fn pending_handoff_get(&self, task_id: i64) -> Result<Option<PendingHandoff>, LedgerError> {
        self.one(&format!("SELECT {HANDOFF_COLS} FROM pending_handoffs WHERE task_id = ?1"), [task_id], handoff_row)
    }

    /// Every manual move a pass still has to settle, oldest first (`QM-05`): each "After turn"
    /// request, and each stage a person or a member asked for whose stop is bound and neither
    /// moved nor blocked yet. Never the board's own, and never a held task's assignment: a stage
    /// whose member's own fact on its task is still `held` with no stage of its own (a manual move
    /// is never made of a held task), which only its own request finishes.
    pub fn manual_moves_unsettled(&self) -> Result<Vec<PendingHandoff>, LedgerError> {
        self.many(
            &format!(
                "SELECT {HANDOFF_COLS} FROM pending_handoffs h WHERE asked_by IS NOT NULL AND NOT blocked
                   AND (after_turn OR protection_id IS NOT NULL)
                   AND NOT EXISTS (SELECT 1 FROM refusals r WHERE r.task_id = h.task_id
                       AND r.member_id = h.from_member AND r.coverage = 'held' AND r.stage_id IS NULL)
                 ORDER BY stage_id"
            ),
            [],
            handoff_row,
        )
    }

    /// A manual "After turn" request whose bound run's end is proven (a host's orderly close
    /// ended it): it becomes that stop's stage, to be finished with that proof (`QM-05`).
    pub fn pending_after_turn_begin(&self, task: i64, stage: i64) -> Result<(), LedgerError> {
        if self.conn().execute(
            "UPDATE pending_handoffs SET after_turn = 0
             WHERE task_id = ?1 AND stage_id = ?2 AND after_turn AND NOT blocked AND EXISTS (
                SELECT 1 FROM stop_protections WHERE id = protection_id AND proven_at_ms IS NOT NULL)",
            params![task, stage],
        )? != 1
        {
            return Err(LedgerError::StaleHandoff);
        }
        Ok(())
    }

    /// A manual "After turn" request whose run cannot be proven ended any more (`QM-05`): its
    /// terminal was lost to no stop of the board's, it was bound in a host before this one, or
    /// it was never bound. It is frozen as a blocked stage: nothing moves or starts until the
    /// person's explicit recovery with a matching proof.
    pub fn pending_after_turn_block(&self, task: i64, stage: i64) -> Result<(), LedgerError> {
        if self.conn().execute(
            "UPDATE pending_handoffs SET after_turn = 0, blocked = 1
             WHERE task_id = ?1 AND stage_id = ?2 AND after_turn AND NOT blocked",
            params![task, stage],
        )? != 1
        {
            return Err(LedgerError::StaleHandoff);
        }
        Ok(())
    }

    /// Legacy callers can touch only legacy stages, never guarded or After turn requests.
    pub fn pending_handoff_clear(&self, task_id: i64) -> Result<(), LedgerError> {
        self.atomic(|| {
            if let Some(stage) = self.pending_handoff_get(task_id)? {
                self.exec(
                    "DELETE FROM pending_handoffs WHERE task_id = ?1 AND stage_id = ?2 AND NOT guarded",
                    params![task_id, stage.stage_id],
                )?;
            }
            Ok(())
        })
    }

    /// Compare and replace under one transaction. Duplicate op ids fail even when the target
    /// matches. A join borrows the original protection and leaves a held fact untouched.
    pub fn pending_handoff_stage(
        &self,
        request: HandoffRequest<'_>,
        expected_stage: Option<i64>,
        superseded_reply: Option<&str>,
        now_ms: u64,
    ) -> Result<i64, LedgerError> {
        self.atomic(|| {
            let task = request.task_id;
            let from = request.from_member;
            let old = self.pending_handoff_get(task)?;
            if old.as_ref().map(|h| h.stage_id) != expected_stage || old.as_ref().is_some_and(|h| h.from_member != from)
            {
                return Err(LedgerError::StaleHandoff);
            }
            if let Some(id) = expected_stage {
                self.finish_receipt(id, superseded_reply, now_ms)?;
            } else if superseded_reply.is_some() {
                return Err(LedgerError::StaleHandoff);
            }
            let after_turn = matches!(request.run, HandoffRun::AfterTurn | HandoffRun::AwaitTurn(_));
            let conn = self.conn();
            let id = conn.query_row(
                "INSERT INTO pending_handoffs
                    (task_id, from_member, to_member, why, created_at_ms, after_turn, asked_by, guarded)
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, 1
                 WHERE (SELECT host_open FROM host_generation) = ?9
                 ON CONFLICT (task_id) DO UPDATE SET stage_id = excluded.stage_id,
                    to_member = excluded.to_member, why = excluded.why, created_at_ms = excluded.created_at_ms,
                    after_turn = excluded.after_turn, asked_by = excluded.asked_by, guarded = 1, blocked = 0
                 WHERE pending_handoffs.stage_id = ?8 AND pending_handoffs.from_member = ?2
                 RETURNING stage_id",
                params![
                    task,
                    from,
                    request.to_member,
                    request.why,
                    ms(now_ms),
                    after_turn,
                    request.asked_by.stored(),
                    expected_stage,
                    self.host_open()
                ],
                |row| row.get::<_, i64>(0),
            )?;
            let protection = match request.run {
                HandoffRun::AfterTurn => None,
                HandoffRun::AwaitTurn(run) => {
                    if run.member_id != from || run.task_id != Some(task) {
                        return Err(LedgerError::StaleHandoff);
                    }
                    let bound = old.as_ref().and_then(|h| h.protection_id.filter(|_| h.after_turn && !h.blocked));
                    Some(match (bound, self.stop_protection(run)?) {
                        // The same run's request, taking the place of the one waiting for it.
                        (Some(old), Some(p)) if p.id == old && p.proven_at_ms.is_none() => old,
                        (None, None) => self.insert_stop(run, Some(id))?,
                        _ => return Err(LedgerError::StaleHandoff),
                    })
                }
                HandoffRun::Begin(run) | HandoffRun::Join(run) => {
                    if run.member_id != from || run.task_id != Some(task) {
                        return Err(LedgerError::StaleHandoff);
                    }
                    Some(if matches!(request.run, HandoffRun::Begin(_)) {
                        self.insert_stop(run, Some(id))?
                    } else {
                        self.latest_stop(from, Some(task))?
                            .filter(|p| p.run == *run)
                            .ok_or(LedgerError::StopUnconfirmed)?
                            .id
                    })
                }
            };
            if old.as_ref().and_then(|h| h.protection_id).is_some_and(|old| Some(old) != protection) {
                return Err(LedgerError::StaleHandoff);
            }
            if conn.execute(
                "UPDATE pending_handoffs SET protection_id = ?2 WHERE stage_id = ?1",
                params![id, protection],
            )? != 1
            {
                return Err(LedgerError::StaleHandoff);
            }
            if let Some(op) = request.reservation {
                if after_turn {
                    return Err(LedgerError::StaleHandoff);
                }
                self.reserve_receipt(id, op, now_ms)?;
            }
            conn.execute(
                "UPDATE refusals SET stage_id = ?1, to_member_id = ?2
                 WHERE task_id = ?3 AND member_id = ?4 AND stage_id = ?5 AND coverage IN ('moving', 'blocked')",
                params![id, request.to_member, task, from, expected_stage],
            )?;
            Ok(id)
        })
    }

    /// Call inside the same atomic() as the host's assignment and notes. Wait off the turn
    /// and outside the transaction. An unconfirmed result retains a frozen stage. A fresh
    /// request must replace it before any move, even if proof arrives later.
    pub fn pending_handoff_finish(
        &self,
        task: i64,
        stage: i64,
        outcome: HandoffOutcome,
        reply: Option<&str>,
        now_ms: u64,
    ) -> Result<(), LedgerError> {
        self.pending_handoff_finish_with(task, stage, outcome, now_ms, || Ok(reply.map(str::to_owned))).map(drop)
    }

    /// [`Self::pending_handoff_finish`], its reply made by `reply` from the outcome as this very
    /// change records it: the outcome is written with the stage's receipt still pending, `reply`
    /// reads it, and what it makes finishes that receipt, all in one change. `None` where the
    /// stage reserved no reply. An error, `reply`'s too, writes nothing.
    pub fn pending_handoff_finish_with<E: From<LedgerError>>(
        &self,
        task: i64,
        stage: i64,
        outcome: HandoffOutcome,
        now_ms: u64,
        reply: impl FnOnce() -> Result<Option<String>, E>,
    ) -> Result<Option<String>, E> {
        self.atomic(|| {
            self.write_outcome(task, stage, outcome)?;
            let said = reply()?;
            self.finish_receipt(stage, said.as_deref(), now_ms)?;
            if outcome != HandoffOutcome::Blocked {
                self.discard_stage(task, stage)?;
            }
            Ok(said)
        })
    }

    /// The outcome of `stage`, written: its stop's proof required unless it is blocked; the
    /// task's fact on it; and its row frozen where it is blocked.
    fn write_outcome(&self, task: i64, stage: i64, outcome: HandoffOutcome) -> Result<(), LedgerError> {
        let h = self
            .pending_handoff_get(task)?
            .filter(|h| h.stage_id == stage && !h.blocked && !h.after_turn)
            .ok_or(LedgerError::StaleHandoff)?;
        let conn = self.conn();
        if outcome != HandoffOutcome::Blocked {
            let proven = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM stop_protections WHERE id = ?1
                       AND task_id = ?2 AND member_id = ?3 AND proven_at_ms IS NOT NULL)",
                params![h.protection_id, task, h.from_member],
                |row| row.get::<_, bool>(0),
            )?;
            if !proven || self.stop_unproven(h.from_member, Some(task))? {
                return Err(LedgerError::StopUnconfirmed);
            }
        }
        let (coverage, why, by) = match outcome {
            HandoffOutcome::Moved => ("moved", None, h.asked_by.stored()),
            HandoffOutcome::MoveNotCommitted => ("held", Some("move_not_committed"), None),
            HandoffOutcome::Blocked => ("blocked", None, None),
        };
        conn.execute(
            "UPDATE refusals SET coverage = ?1, held_why = ?2, why_task_id = NULL, moved_by = ?3,
                    to_member_id = ?4, stage_id = CASE WHEN ?1 = 'held' THEN NULL ELSE ?5 END
                 WHERE member_id = ?6 AND task_id = ?7 AND (stage_id = ?5 OR (coverage = 'held' AND stage_id IS NULL))
                    AND EXISTS (SELECT 1 FROM pending_handoffs WHERE stage_id = ?5 AND task_id = ?7)",
            params![coverage, why, by, h.to_member, stage, h.from_member, task],
        )?;
        if outcome == HandoffOutcome::Blocked
            && conn.execute(
                "UPDATE pending_handoffs SET blocked = 1
                    WHERE task_id = ?1 AND stage_id = ?2 AND guarded AND NOT blocked",
                params![task, stage],
            )? != 1
        {
            return Err(LedgerError::StaleHandoff);
        }
        Ok(())
    }

    /// Explicit cancellation, acceptance or restart. The reservation, if pending, cascades.
    /// This does not resolve any stop. The caller ends the fact in the same transaction.
    ///
    /// An "After turn" request bound to a run of this host's that no stop has begun is withdrawn
    /// with its binding: its run goes on, and nothing of it is left to prove. A binding from a
    /// host before this one is kept: that run was never seen to end.
    pub fn pending_handoff_discard(&self, task: i64, stage: i64) -> Result<(), LedgerError> {
        self.atomic(|| self.discard_stage(task, stage))
    }

    fn discard_stage(&self, task: i64, stage: i64) -> Result<(), LedgerError> {
        let unbegun: Option<i64> = self
            .conn()
            .query_row(
                "SELECT protection_id FROM pending_handoffs
                 WHERE task_id = ?1 AND stage_id = ?2 AND after_turn AND NOT blocked",
                params![task, stage],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        if self.conn().execute(
            "DELETE FROM pending_handoffs WHERE task_id = ?1 AND stage_id = ?2
                AND (SELECT host_open FROM host_generation) = ?3",
            params![task, stage, self.host_open()],
        )? != 1
        {
            return Err(LedgerError::StaleHandoff);
        }
        if let Some(protection) = unbegun {
            self.conn().execute(
                "DELETE FROM stop_protections WHERE id = ?1 AND proven_at_ms IS NULL AND host_open = ?2",
                params![protection, self.host_open()],
            )?;
        }
        Ok(())
    }

    /// Removes one task row in an FK-safe order while preserving board message history and
    /// archived conversation transcripts: each is about no task on the board any more
    /// (`task_id` none) and keeps the one it was about for its history (`archived_task_id`).
    /// Cascades delete `task_dependencies`, `pending_handoffs`, and `run_grants`. Caller must
    /// enforce terminal state and dependency safety inside `atomic()`.
    /// Deletes a task. What waited unread on it is read as of `now_ms` first: a message the
    /// task no longer tags never comes back as one of nobody's task (`A11-07`). A Counsel's draft
    /// about it still waiting for the person's approval is not: it waits on, about no task, for
    /// the person to send or decline (`T-666`). Each question about it closes with it
    /// (`CLOSED_WITH_ITS_TASK`), answered or not: once its `task_id` is gone it would read as
    /// one about no task, still to answer, or to answer again (`T-378`).
    pub fn task_delete(&self, task_id: i64, now_ms: u64) -> Result<(), LedgerError> {
        let conn = self.conn();
        conn.prepare_cached(
            "UPDATE messages SET read_at_ms = ?2 WHERE task_id = ?1 AND read_at_ms IS NULL AND withheld != 3",
        )?
        .execute(params![task_id, ms(now_ms)])?;
        conn.prepare_cached(
            "UPDATE messages SET withheld = ?2 WHERE task_id = ?1 AND kind = 'question' AND withheld = 0",
        )?
        .execute(params![task_id, CLOSED_WITH_ITS_TASK])?;
        conn.prepare_cached("UPDATE tasks SET parent_feature_id = NULL WHERE parent_feature_id = ?1")?
            .execute([task_id])?;
        conn.prepare_cached("UPDATE tasks SET continue_from_task_id = NULL WHERE continue_from_task_id = ?1")?
            .execute([task_id])?;
        conn.prepare_cached("UPDATE messages SET archived_task_id = task_id, task_id = NULL WHERE task_id = ?1")?
            .execute([task_id])?;
        conn.prepare_cached(
            "UPDATE earlier_conversations SET archived_task_id = task_id, task_id = NULL WHERE task_id = ?1",
        )?
        .execute([task_id])?;
        if task_id > 0 {
            conn.prepare_cached("DELETE FROM conversations WHERE task_id = ?1")?.execute([task_id])?;
            conn.prepare_cached("DELETE FROM reminders WHERE task_id = ?1")?.execute([task_id])?;
        }
        // Preserve cancelled-source status before `ON DELETE SET NULL` detaches `source_task_id`
        // (`[OE-10]`, `m-5035`). Completed tasks leave `source_cancelled = 0` untouched.
        conn.prepare_cached(
            "UPDATE project_memory
             SET source_cancelled = 1
             WHERE source_task_id = ?1
               AND EXISTS (SELECT 1 FROM tasks WHERE id = ?1 AND state = 'cancelled')",
        )?
        .execute([task_id])?;
        conn.prepare_cached("DELETE FROM tasks WHERE id = ?1")?.execute([task_id])?;
        Ok(())
    }
}
