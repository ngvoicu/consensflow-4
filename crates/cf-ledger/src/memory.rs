//! Project-scoped CF4 Memory storage operations (`[OE-05]`, layout 45).
//!
//! All reads and writes are strictly scoped by `project_id`. Project-local monotonic handles
//! (`seq` starting at 1 per project -> `M-<seq>`) never expose global counts or cross-project IDs.

use cf_proto::{
    MemoryAttempt, MemoryBasis, MemoryKind, MemoryLimitation, MemoryOrigin, MemoryScope, MemoryTopic, MemoryVerdict,
    TaskOutcome,
};
use rusqlite::{params, ErrorCode, OptionalExtension as _, Row};

use crate::schema::{from_ms, ms, outcome_from, Raw};
use crate::{Ledger, LedgerError};

/// Input for inserting a new row into `project_memory` via [`Ledger::memory_add`].
#[derive(Debug, Clone)]
pub struct NewMemoryRecord<'a> {
    pub project_id: i64,
    pub author_id: Option<i64>,
    pub author_name: &'a str,
    pub author_role: &'a str,
    pub created_at_ms: u64,
    pub origin: MemoryOrigin,
    pub scope: MemoryScope,
    pub source_task_id: Option<i64>,
    pub kind: MemoryKind,
    pub topic: MemoryTopic,
    pub summary: Option<&'a str>,
    pub limitation: MemoryLimitation,
    pub basis: MemoryBasis,
    pub task_outcome: Option<TaskOutcome>,
    pub attempt: Option<MemoryAttempt>,
    pub verdict: Option<MemoryVerdict>,
    /// Internal `project_memory.id` of the same-project row this entry supersedes, if any.
    pub supersedes_id: Option<i64>,
}

/// One persisted row from `project_memory`, together with its same-project supersession handles
/// and current source-task cancellation state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRecord {
    pub id: i64,
    pub project_id: i64,
    pub seq: i64,
    pub author_id: Option<i64>,
    pub author_name: String,
    pub author_role: String,
    pub created_at_ms: u64,
    pub origin: MemoryOrigin,
    pub scope: MemoryScope,
    pub source_task_id: Option<i64>,
    pub kind: MemoryKind,
    pub topic: MemoryTopic,
    pub summary: Option<String>,
    pub limitation: MemoryLimitation,
    pub basis: MemoryBasis,
    pub task_outcome: Option<TaskOutcome>,
    pub attempt: Option<MemoryAttempt>,
    pub verdict: Option<MemoryVerdict>,
    pub supersedes_id: Option<i64>,
    /// Project-local `seq` of the record this one supersedes (strictly same-project).
    pub supersedes_seq: Option<i64>,
    /// Project-local `seq` of the newer record that superseded this one (strictly same-project).
    pub superseded_by_seq: Option<i64>,
    /// Author name of the newer record that superseded this one, if superseded.
    pub superseded_by_author: Option<String>,
    /// Author role word of the newer record that superseded this one, if superseded.
    pub superseded_by_role: Option<String>,
    /// Whether this record's source task was cancelled (persisted in `source_cancelled` across task
    /// deletion, or live `tasks.state = 'cancelled'`).
    pub source_task_cancelled: bool,
    /// Timestamp (ms since Unix epoch) when this record was explicitly withdrawn, if any.
    pub withdrawn_at_ms: Option<u64>,
    /// Actor name who withdrew this record, if any.
    pub withdrawn_by_name: Option<String>,
    /// Actor role word who withdrew this record, if any.
    pub withdrawn_by_role: Option<String>,
}

/// The columns [`memory_row`] reads, in its order; a query may select more after them.
pub(crate) const MEMORY_COLUMNS: &str = "
    m.id,
    m.project_id,
    m.seq,
    m.author_id,
    m.author_name,
    m.author_role,
    m.created_at_ms,
    m.origin,
    m.scope,
    m.source_task_id,
    m.kind,
    m.topic,
    m.summary,
    m.limitation,
    m.basis,
    m.task_outcome,
    m.attempt,
    m.verdict,
    m.supersedes_id,
    prev.seq AS supersedes_seq,
    next.seq AS superseded_by_seq,
    next.author_name AS superseded_by_author,
    next.author_role AS superseded_by_role,
    CASE WHEN m.source_cancelled != 0 OR src.state = 'cancelled' THEN 1 ELSE 0 END AS source_task_cancelled,
    m.withdrawn_at_ms,
    m.withdrawn_by_name,
    m.withdrawn_by_role
";

/// `project_memory AS m` with its same-project author, predecessor (`prev`), successor (`next`)
/// and source task (`src`).
pub(crate) const MEMORY_FROM: &str = "
FROM project_memory AS m
LEFT JOIN members AS auth
    ON auth.id = m.author_id AND auth.project_id = m.project_id
LEFT JOIN project_memory AS prev
    ON prev.id = m.supersedes_id AND prev.project_id = m.project_id
LEFT JOIN project_memory AS next
    ON next.supersedes_id = m.id AND next.project_id = m.project_id
LEFT JOIN tasks AS src
    ON src.id = m.source_task_id AND src.project_id = m.project_id
";

pub(crate) const MEMORY_EDGE_GUARDS: &str = "
    (m.author_id IS NULL OR auth.id IS NOT NULL)
    AND (m.source_task_id IS NULL OR src.id IS NOT NULL)
    AND (m.supersedes_id IS NULL OR prev.id IS NOT NULL)
";

pub(crate) const MEMORY_CURRENT_GUARDS: &str = "
    m.source_cancelled = 0
    AND m.withdrawn_at_ms IS NULL
    AND (src.id IS NULL OR src.state != 'cancelled')
    AND next.id IS NULL
";

// Both Counsel and the Consensus Coordinator publish as 'counsel'. Use the immutable
// snapshot even after a role change or a project fork that detached the author ID.
const AUTOMATIC_CONTEXT_AUTHOR: &str = "m.author_role != 'counsel'";

pub(crate) fn memory_row(row: &Row<'_>) -> Raw<MemoryRecord> {
    let id: i64 = row.get(0)?;
    let project_id: i64 = row.get(1)?;
    let seq: i64 = row.get(2)?;
    let author_id: Option<i64> = row.get(3)?;
    let author_name: String = row.get(4)?;
    let author_role: String = row.get(5)?;
    let created_at_ms: i64 = row.get(6)?;
    let origin_raw: String = row.get(7)?;
    let scope_raw: String = row.get(8)?;
    let source_task_id: Option<i64> = row.get(9)?;
    let kind_raw: String = row.get(10)?;
    let topic_raw: String = row.get(11)?;
    let summary: Option<String> = row.get(12)?;
    let limitation_raw: String = row.get(13)?;
    let basis_raw: String = row.get(14)?;
    let task_outcome_raw: Option<String> = row.get(15)?;
    let attempt_raw: Option<String> = row.get(16)?;
    let verdict_raw: Option<String> = row.get(17)?;
    let supersedes_id: Option<i64> = row.get(18)?;
    let supersedes_seq: Option<i64> = row.get(19)?;
    let superseded_by_seq: Option<i64> = row.get(20)?;
    let superseded_by_author: Option<String> = row.get(21)?;
    let superseded_by_role: Option<String> = row.get(22)?;
    let source_task_cancelled: i64 = row.get(23)?;
    let withdrawn_at_ms: Option<i64> = row.get(24)?;
    let withdrawn_by_name: Option<String> = row.get(25)?;
    let withdrawn_by_role: Option<String> = row.get(26)?;

    Ok((|| {
        let origin = MemoryOrigin::from_word(&origin_raw)
            .ok_or_else(|| LedgerError::Unknown(format!("memory origin {origin_raw:?}")))?;
        let scope = MemoryScope::from_word(&scope_raw)
            .ok_or_else(|| LedgerError::Unknown(format!("memory scope {scope_raw:?}")))?;
        let kind = MemoryKind::from_word(&kind_raw)
            .ok_or_else(|| LedgerError::Unknown(format!("memory kind {kind_raw:?}")))?;
        let topic = MemoryTopic::from_word(&topic_raw)
            .ok_or_else(|| LedgerError::Unknown(format!("memory topic {topic_raw:?}")))?;
        let limitation = MemoryLimitation::from_word(&limitation_raw)
            .ok_or_else(|| LedgerError::Unknown(format!("memory limitation {limitation_raw:?}")))?;
        let basis = MemoryBasis::from_word(&basis_raw)
            .ok_or_else(|| LedgerError::Unknown(format!("memory basis {basis_raw:?}")))?;
        let task_outcome = outcome_from(task_outcome_raw)?;
        let attempt = attempt_raw
            .map(|w| MemoryAttempt::from_word(&w).ok_or_else(|| LedgerError::Unknown(format!("memory attempt {w:?}"))))
            .transpose()?;
        let verdict = verdict_raw
            .map(|w| MemoryVerdict::from_word(&w).ok_or_else(|| LedgerError::Unknown(format!("memory verdict {w:?}"))))
            .transpose()?;

        Ok(MemoryRecord {
            id,
            project_id,
            seq,
            author_id,
            author_name,
            author_role,
            created_at_ms: from_ms(created_at_ms),
            origin,
            scope,
            source_task_id,
            kind,
            topic,
            summary,
            limitation,
            basis,
            task_outcome,
            attempt,
            verdict,
            supersedes_id,
            supersedes_seq,
            superseded_by_seq,
            superseded_by_author,
            superseded_by_role,
            source_task_cancelled: source_task_cancelled != 0,
            withdrawn_at_ms: withdrawn_at_ms.map(from_ms),
            withdrawn_by_name,
            withdrawn_by_role,
        })
    })())
}

impl Ledger {
    /// Atomically inserts one project-scoped memory record, strictly enforcing same-project FK
    /// integrity for `author_id`, `source_task_id`, and `supersedes_id`, rejecting concurrent
    /// double-supersession, and allocating project-local monotonic `seq` starting at 1.
    pub fn memory_add(&self, new: &NewMemoryRecord<'_>) -> Result<MemoryRecord, LedgerError> {
        self.atomic(|| {
            let conn = self.conn();
            let project_exists: bool = conn
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM projects WHERE id = ?1)")?
                .query_row([new.project_id], |row| row.get(0))?;
            if !project_exists {
                return Err(LedgerError::MemoryCrossProject("project"));
            }
            if let Some(author_id) = new.author_id {
                let same_project: bool = conn
                    .prepare_cached("SELECT EXISTS(SELECT 1 FROM members WHERE id = ?1 AND project_id = ?2)")?
                    .query_row(params![author_id, new.project_id], |row| row.get(0))?;
                if !same_project {
                    return Err(LedgerError::MemoryCrossProject("author"));
                }
            }
            let mut source_cancelled = 0_i64;
            if let Some(task_id) = new.source_task_id {
                let state: Option<String> = conn
                    .prepare_cached("SELECT state FROM tasks WHERE id = ?1 AND project_id = ?2")?
                    .query_row(params![task_id, new.project_id], |row| row.get(0))
                    .optional()?;
                let Some(state) = state else {
                    return Err(LedgerError::MemoryCrossProject("source task"));
                };
                if state == "cancelled" {
                    source_cancelled = 1;
                }
            }
            if let Some(supersedes_id) = new.supersedes_id {
                let target_withdrawn: Option<bool> = conn
                    .prepare_cached(
                        "SELECT withdrawn_at_ms IS NOT NULL FROM project_memory WHERE id = ?1 AND project_id = ?2",
                    )?
                    .query_row(params![supersedes_id, new.project_id], |row| row.get(0))
                    .optional()?;
                let Some(is_withdrawn) = target_withdrawn else {
                    return Err(LedgerError::MemoryCrossProject("supersedes target"));
                };
                if is_withdrawn {
                    return Err(LedgerError::MemoryAlreadyWithdrawn);
                }
                let already_superseded: bool = conn
                    .prepare_cached("SELECT EXISTS(SELECT 1 FROM project_memory WHERE supersedes_id = ?1)")?
                    .query_row([supersedes_id], |row| row.get(0))?;
                if already_superseded {
                    return Err(LedgerError::MemoryAlreadySuperseded);
                }
            }
            let seq: i64 = conn
                .prepare_cached("SELECT COALESCE(MAX(seq), 0) + 1 FROM project_memory WHERE project_id = ?1")?
                .query_row([new.project_id], |row| row.get(0))?;
            let insert_res = conn
                .prepare_cached(
                    "INSERT INTO project_memory (
                         project_id, seq, author_id, author_name, author_role, created_at_ms,
                         origin, scope, source_task_id, kind, topic, summary, limitation, basis,
                         task_outcome, attempt, verdict, supersedes_id, source_cancelled
                     ) VALUES (
                         ?1, ?2, ?3, ?4, ?5, ?6,
                         ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                         ?15, ?16, ?17, ?18, ?19
                     )",
                )?
                .execute(params![
                    new.project_id,
                    seq,
                    new.author_id,
                    new.author_name,
                    new.author_role,
                    ms(new.created_at_ms),
                    new.origin.word(),
                    new.scope.word(),
                    new.source_task_id,
                    new.kind.word(),
                    new.topic.word(),
                    new.summary,
                    new.limitation.word(),
                    new.basis.word(),
                    new.task_outcome.as_ref().map(TaskOutcome::word),
                    new.attempt.map(MemoryAttempt::word),
                    new.verdict.map(MemoryVerdict::word),
                    new.supersedes_id,
                    source_cancelled,
                ]);
            if let Err(err) = insert_res {
                if let rusqlite::Error::SqliteFailure(sqlite_err, ref msg) = err {
                    if sqlite_err.code == ErrorCode::ConstraintViolation
                        && msg.as_deref().is_some_and(|m| m.contains("supersedes_id"))
                    {
                        return Err(LedgerError::MemoryAlreadySuperseded);
                    }
                }
                return Err(LedgerError::Sqlite(err));
            }
            drop(conn);
            self.memory_get_by_seq(new.project_id, seq)?
                .ok_or_else(|| LedgerError::Unknown(format!("memory record M-{seq} vanished immediately after insert")))
        })
    }

    /// Copies the whole memory of one project into another that has none, replaced and withdrawn entries
    /// too, each under its own `M-<seq>`. The copy names no member or task of the source: authors stay as
    /// text, and an entry of a cancelled task stays marked so.
    pub fn memory_clone_project(&self, old_project_id: i64, new_project_id: i64) -> Result<(), LedgerError> {
        self.atomic(|| {
            self.exec(
                "INSERT INTO project_memory (
                     project_id, seq, author_name, author_role, created_at_ms, origin, scope, kind, topic,
                     summary, limitation, basis, task_outcome, attempt, verdict, source_cancelled,
                     withdrawn_at_ms, withdrawn_by_name, withdrawn_by_role
                 )
                 SELECT ?2, m.seq, m.author_name, m.author_role, m.created_at_ms, m.origin, m.scope, m.kind, m.topic,
                     m.summary, m.limitation, m.basis, m.task_outcome, m.attempt, m.verdict,
                     m.source_cancelled OR ifnull(src.state = 'cancelled', 0),
                     m.withdrawn_at_ms, m.withdrawn_by_name, m.withdrawn_by_role
                 FROM project_memory AS m LEFT JOIN tasks AS src ON src.id = m.source_task_id
                 WHERE m.project_id = ?1 ORDER BY m.id",
                [old_project_id, new_project_id],
            )?;
            self.exec(
                "UPDATE project_memory AS copy SET supersedes_id = copy_prev.id
                 FROM project_memory AS m
                 JOIN project_memory AS prev ON prev.id = m.supersedes_id
                 JOIN project_memory AS copy_prev ON copy_prev.project_id = ?2 AND copy_prev.seq = prev.seq
                 WHERE m.project_id = ?1 AND copy.project_id = ?2 AND copy.seq = m.seq",
                [old_project_id, new_project_id],
            )
        })
    }

    /// Atomically withdraws one same-project memory record (`[OE-11]`), stamping
    /// `(withdrawn_at_ms, withdrawn_by_name, withdrawn_by_role)` while preserving the immutable
    /// original author and summary. Rejects cross-project targets, already-superseded targets, and
    /// already-withdrawn targets cleanly.
    pub fn memory_withdraw(
        &self,
        project_id: i64,
        memory_id: i64,
        withdrawn_at_ms: u64,
        withdrawn_by_name: &str,
        withdrawn_by_role: &str,
    ) -> Result<MemoryRecord, LedgerError> {
        self.atomic(|| {
            let conn = self.conn();
            let row: Option<(i64, bool)> = conn
                .prepare_cached(
                    "SELECT seq, withdrawn_at_ms IS NOT NULL FROM project_memory WHERE id = ?1 AND project_id = ?2",
                )?
                .query_row(params![memory_id, project_id], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()?;
            let Some((seq, already_withdrawn)) = row else {
                return Err(LedgerError::MemoryCrossProject("withdraw target"));
            };
            let already_superseded: bool = conn
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM project_memory WHERE supersedes_id = ?1)")?
                .query_row([memory_id], |row| row.get(0))?;
            if already_superseded {
                return Err(LedgerError::MemoryAlreadySuperseded);
            }
            if already_withdrawn {
                return Err(LedgerError::MemoryAlreadyWithdrawn);
            }
            let updated = conn
                .prepare_cached(
                    "UPDATE project_memory
                     SET withdrawn_at_ms = ?3, withdrawn_by_name = ?4, withdrawn_by_role = ?5
                     WHERE id = ?1 AND project_id = ?2 AND withdrawn_at_ms IS NULL
                       AND NOT EXISTS (SELECT 1 FROM project_memory WHERE supersedes_id = ?1)",
                )?
                .execute(params![memory_id, project_id, ms(withdrawn_at_ms), withdrawn_by_name, withdrawn_by_role])?;
            if updated == 0 {
                let superseded_now: bool = conn
                    .prepare_cached("SELECT EXISTS(SELECT 1 FROM project_memory WHERE supersedes_id = ?1)")?
                    .query_row([memory_id], |row| row.get(0))?;
                return Err(if superseded_now {
                    LedgerError::MemoryAlreadySuperseded
                } else {
                    LedgerError::MemoryAlreadyWithdrawn
                });
            }
            drop(conn);
            self.memory_get_by_seq(project_id, seq)?.ok_or_else(|| {
                LedgerError::Unknown(format!("memory record M-{seq} vanished immediately after withdraw"))
            })
        })
    }

    /// Stamps `source_cancelled = 1` on every `project_memory` row citing `task_id` so deleting a
    /// cancelled task (`ON DELETE SET NULL`) can never resurrect its memory entries into default
    /// search (`[OE-10]`).
    pub(crate) fn memory_mark_source_cancelled(&self, task_id: i64) -> Result<(), LedgerError> {
        self.exec("UPDATE project_memory SET source_cancelled = 1 WHERE source_task_id = ?1", [task_id])
    }

    /// Resolves one memory record strictly by `(project_id, seq)`, suppressing any row with
    /// cross-project `author_id`, `source_task_id`, or `supersedes_id` edges while preserving
    /// genuinely detached `NULL` edges.
    pub fn memory_get_by_seq(&self, project_id: i64, seq: i64) -> Result<Option<MemoryRecord>, LedgerError> {
        self.one(
            &format!(
                "SELECT {MEMORY_COLUMNS} {MEMORY_FROM} WHERE m.project_id = ?1 AND m.seq = ?2 AND {MEMORY_EDGE_GUARDS}"
            ),
            params![project_id, seq],
            memory_row,
        )
    }

    /// Only the current handles for this task, in publication order, for the owner's result notice.
    pub fn task_memory_seqs(&self, project_id: i64, task_id: i64) -> Result<Vec<i64>, LedgerError> {
        self.many(
            &format!(
                "SELECT m.seq {MEMORY_FROM}
                 WHERE m.project_id = ?1 AND m.source_task_id = ?2
                   AND {MEMORY_EDGE_GUARDS} AND {MEMORY_CURRENT_GUARDS}
                 ORDER BY m.seq ASC"
            ),
            params![project_id, task_id],
            |row| row.get(0).map(Ok),
        )
    }

    /// Automatic fallback for tasks without specs, project scope first and newest first in each group.
    pub fn memory_current_for_project(&self, project_id: i64, limit: usize) -> Result<Vec<MemoryRecord>, LedgerError> {
        self.many(
            &format!(
                "SELECT {MEMORY_COLUMNS} {MEMORY_FROM}
                 WHERE m.project_id = ?1 AND {MEMORY_EDGE_GUARDS} AND {MEMORY_CURRENT_GUARDS}
                   AND {AUTOMATIC_CONTEXT_AUTHOR}
                 ORDER BY CASE WHEN m.scope = 'project' THEN 0 ELSE 1 END, m.seq DESC LIMIT ?2"
            ),
            params![project_id, i64::try_from(limit).unwrap_or(i64::MAX)],
            memory_row,
        )
    }

    /// Current memory for direct prerequisites, then project conventions with no spec link.
    /// For a task without specs the caller already has the project fallback, so only fetch needs.
    pub fn task_context_memory(
        &self,
        project_id: i64,
        task_id: i64,
        include_conventions: bool,
    ) -> Result<Vec<MemoryRecord>, LedgerError> {
        self.many(
            &format!(
                "SELECT {MEMORY_COLUMNS} {MEMORY_FROM}
                 JOIN tasks AS t ON t.id = ?2 AND t.project_id = m.project_id
                 LEFT JOIN task_dependencies AS d ON d.task_id = t.id AND d.needs_task_id = m.source_task_id
                 WHERE m.project_id = ?1 AND {MEMORY_EDGE_GUARDS} AND {MEMORY_CURRENT_GUARDS}
                   AND (d.needs_task_id IS NOT NULL OR (?3 AND m.scope = 'project' AND {AUTOMATIC_CONTEXT_AUTHOR} AND NOT EXISTS (
                       SELECT 1 FROM spec_memory_links AS l WHERE l.memory_id = m.id
                   )))
                 ORDER BY d.needs_task_id IS NOT NULL DESC, m.seq DESC"
            ),
            params![project_id, task_id, include_conventions],
            memory_row,
        )
    }

    /// Total for the omission notice when the task delivery limit is exceeded.
    pub fn memory_current_count(&self, project_id: i64) -> Result<usize, LedgerError> {
        let count: i64 = self
            .conn()
            .prepare_cached(&format!(
                "SELECT COUNT(*) {MEMORY_FROM}
                 WHERE m.project_id = ?1 AND {MEMORY_EDGE_GUARDS} AND {MEMORY_CURRENT_GUARDS}
                   AND {AUTOMATIC_CONTEXT_AUTHOR}"
            ))?
            .query_row([project_id], |row| row.get(0))?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// Lists all memory records belonging strictly to `project_id`, newest first
    /// (`created_at_ms DESC, id DESC`), suppressing any row with cross-project `author_id`,
    /// `source_task_id`, or `supersedes_id` edges while preserving genuinely detached `NULL` edges.
    pub fn memory_list_project(&self, project_id: i64) -> Result<Vec<MemoryRecord>, LedgerError> {
        self.many(
            &format!(
                "SELECT {MEMORY_COLUMNS} {MEMORY_FROM} WHERE m.project_id = ?1 AND {MEMORY_EDGE_GUARDS} ORDER BY m.created_at_ms DESC, m.id DESC"
            ),
            [project_id],
            memory_row,
        )
    }
}
