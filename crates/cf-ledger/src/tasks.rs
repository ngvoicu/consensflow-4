//! Task, dependency DAG, and pending-handoff rows in the board store (`ARCH-25`).

use cf_proto::{TaskState, Tier};
use rusqlite::params;

use crate::schema::{from_ms, ms, role_text, state_text, task_row, CLOSED_WITH_ITS_TASK, TASK_COLS, THE_PERSON};
use crate::{Ledger, LedgerError, Party, PendingHandoff, Route, Task};

impl Ledger {
    pub fn task_add(&self, project_id: i64, title: &str, brief: &str, now_ms: u64) -> Result<Task, LedgerError> {
        let conn = self.conn();
        conn.prepare_cached(
            "INSERT INTO tasks (project_id, title, brief, state, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, 'backlog', ?4, ?4)",
        )?
        .execute(params![project_id, title, brief, ms(now_ms)])?;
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
        })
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
        self.exec(
            "UPDATE tasks SET state = ?2, updated_at_ms = ?3 WHERE id = ?1",
            params![id, state_text(state), ms(now_ms)],
        )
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

    pub fn task_dependencies_unfinished(&self, task_id: i64) -> Result<Vec<i64>, LedgerError> {
        self.many(
            "SELECT d.needs_task_id
             FROM task_dependencies AS d
             JOIN tasks AS t ON t.id = d.needs_task_id
             WHERE d.task_id = ?1 AND t.state NOT IN ('finished', 'checked')
             ORDER BY d.needs_task_id",
            [task_id],
            |row| row.get(0).map(Ok),
        )
    }

    pub fn pending_handoff_set(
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
                 from_member = excluded.from_member,
                 to_member = excluded.to_member,
                 why = excluded.why,
                 created_at_ms = excluded.created_at_ms",
            params![task_id, from_member, to_member, why, ms(now_ms)],
        )
    }

    pub fn pending_handoff_get(&self, task_id: i64) -> Result<Option<PendingHandoff>, LedgerError> {
        self.one(
            "SELECT task_id, from_member, to_member, why, created_at_ms FROM pending_handoffs WHERE task_id = ?1",
            [task_id],
            |row| {
                Ok(Ok(PendingHandoff {
                    task_id: row.get(0)?,
                    from_member: row.get(1)?,
                    to_member: row.get(2)?,
                    why: row.get(3)?,
                    created_at_ms: from_ms(row.get(4)?),
                }))
            },
        )
    }

    pub fn pending_handoff_clear(&self, task_id: i64) -> Result<(), LedgerError> {
        self.exec("DELETE FROM pending_handoffs WHERE task_id = ?1", [task_id])
    }

    /// Removes one task row in an FK-safe order while preserving board message history and
    /// archived conversation transcripts (`task_id` detached to `NULL`). Cascades delete
    /// `task_dependencies`, `pending_handoffs`, and `run_grants`. Caller must enforce terminal
    /// state and dependency safety inside `atomic()`.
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
        conn.prepare_cached("UPDATE messages SET task_id = NULL WHERE task_id = ?1")?.execute([task_id])?;
        conn.prepare_cached("UPDATE earlier_conversations SET task_id = NULL WHERE task_id = ?1")?
            .execute([task_id])?;
        if task_id > 0 {
            conn.prepare_cached("DELETE FROM conversations WHERE task_id = ?1")?.execute([task_id])?;
        }
        conn.prepare_cached("DELETE FROM tasks WHERE id = ?1")?.execute([task_id])?;
        Ok(())
    }
}
