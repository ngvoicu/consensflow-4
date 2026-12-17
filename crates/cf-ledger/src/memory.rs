//! Project-scoped CF4 Memory storage operations (`[OE-05]`, layout 45).
//!
//! All reads and writes are strictly scoped by `project_id`. Project-local monotonic handles
//! (`seq` starting at 1 per project -> `M-<seq>`) never expose global counts or cross-project IDs.

use cf_proto::{
    MemoryAttempt, MemoryBasis, MemoryKind, MemoryLimitation, MemoryOrigin, MemoryScope, MemoryTopic, MemoryVerdict,
    TaskOutcome,
};
use rusqlite::{params, ErrorCode, Row};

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
    /// Whether `source_task_id` currently points to a `Cancelled` task in the same project.
    pub source_task_cancelled: bool,
}

const MEMORY_SELECT: &str = "
SELECT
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
    CASE WHEN src.state = 'cancelled' THEN 1 ELSE 0 END AS source_task_cancelled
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

const MEMORY_EDGE_GUARDS: &str = "
    (m.author_id IS NULL OR auth.id IS NOT NULL)
    AND (m.source_task_id IS NULL OR src.id IS NOT NULL)
    AND (m.supersedes_id IS NULL OR prev.id IS NOT NULL)
";

fn memory_row(row: &Row<'_>) -> Raw<MemoryRecord> {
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
    let source_task_cancelled: i64 = row.get(21)?;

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
            source_task_cancelled: source_task_cancelled != 0,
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
            if let Some(task_id) = new.source_task_id {
                let same_project: bool = conn
                    .prepare_cached("SELECT EXISTS(SELECT 1 FROM tasks WHERE id = ?1 AND project_id = ?2)")?
                    .query_row(params![task_id, new.project_id], |row| row.get(0))?;
                if !same_project {
                    return Err(LedgerError::MemoryCrossProject("source task"));
                }
            }
            if let Some(supersedes_id) = new.supersedes_id {
                let same_project: bool = conn
                    .prepare_cached("SELECT EXISTS(SELECT 1 FROM project_memory WHERE id = ?1 AND project_id = ?2)")?
                    .query_row(params![supersedes_id, new.project_id], |row| row.get(0))?;
                if !same_project {
                    return Err(LedgerError::MemoryCrossProject("supersedes target"));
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
                         task_outcome, attempt, verdict, supersedes_id
                     ) VALUES (
                         ?1, ?2, ?3, ?4, ?5, ?6,
                         ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                         ?15, ?16, ?17, ?18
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

    /// Resolves one memory record strictly by `(project_id, seq)`, suppressing any row with
    /// cross-project `author_id`, `source_task_id`, or `supersedes_id` edges while preserving
    /// genuinely detached `NULL` edges.
    pub fn memory_get_by_seq(&self, project_id: i64, seq: i64) -> Result<Option<MemoryRecord>, LedgerError> {
        self.one(
            &format!("{MEMORY_SELECT} WHERE m.project_id = ?1 AND m.seq = ?2 AND {MEMORY_EDGE_GUARDS}"),
            params![project_id, seq],
            memory_row,
        )
    }

    /// Lists all memory records belonging strictly to `project_id`, newest first
    /// (`created_at_ms DESC, id DESC`), suppressing any row with cross-project `author_id`,
    /// `source_task_id`, or `supersedes_id` edges while preserving genuinely detached `NULL` edges.
    pub fn memory_list_project(&self, project_id: i64) -> Result<Vec<MemoryRecord>, LedgerError> {
        self.many(
            &format!(
                "{MEMORY_SELECT} WHERE m.project_id = ?1 AND {MEMORY_EDGE_GUARDS} ORDER BY m.created_at_ms DESC, m.id DESC"
            ),
            [project_id],
            memory_row,
        )
    }
}
