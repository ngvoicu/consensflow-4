//! Project-scoped Native Specs storage operations (`[NS-01]`, layout 46).
//!
//! All reads, writes, criteria updates, and Board/Memory link mutations are strictly scoped by
//! `project_id`, guaranteeing complete isolation between projects even when they share a folder.

use std::collections::{HashMap, HashSet};

use cf_proto::{NativeSpecPriority, NativeSpecStatus, SpecMilestoneView};
use rusqlite::{params, ErrorCode, OptionalExtension as _, Row};

use crate::memory::{memory_row, MEMORY_COLUMNS, MEMORY_CURRENT_GUARDS, MEMORY_EDGE_GUARDS, MEMORY_FROM};
use crate::schema::{from_ms, ms, Raw};
use crate::{Ledger, LedgerError, MemoryRecord};

/// Encodes spec milestones to compact JSON for `project_specs.milestones_json`.
pub fn encode_spec_milestones(milestones: &[SpecMilestoneView]) -> Result<String, LedgerError> {
    serde_json::to_string(milestones).map_err(|why| LedgerError::Unknown(format!("spec milestones encode: {why}")))
}

/// Decodes `project_specs.milestones_json` into typed [`SpecMilestoneView`] entries (returning an
/// empty list if the stored JSON is empty or malformed).
pub fn decode_spec_milestones(raw: &str) -> Vec<SpecMilestoneView> {
    serde_json::from_str(raw).unwrap_or_default()
}

/// Strictly allowlisted neutral Native Spec columns exposed to a linked `--blind` task
/// (`id`, `slug`, `title`, `objective`). Never reads `body_md`, `milestones_json`, `status`,
/// `priority`, or timestamps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeutralSpec {
    pub id: i64,
    pub slug: String,
    pub title: String,
    pub objective: String,
}

/// Strictly allowlisted neutral criterion columns (`seq`, `text`) exposed to a linked `--blind`
/// task. Never reads `accepted`, `accepted_by`, `accepted_at_ms`, `needs_recheck`, or timestamps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeutralCriterion {
    pub seq: u32,
    pub text: String,
}

/// One persisted row from `project_specs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSpec {
    pub id: i64,
    pub project_id: i64,
    pub slug: String,
    pub title: String,
    pub status: NativeSpecStatus,
    pub priority: NativeSpecPriority,
    pub objective: String,
    pub body_md: String,
    pub milestones_json: String,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

/// One persisted row from `spec_criteria`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecCriterion {
    pub id: i64,
    pub spec_id: i64,
    pub seq: u32,
    pub text: String,
    pub accepted: bool,
    pub accepted_by: Option<String>,
    pub accepted_at_ms: Option<u64>,
    pub needs_recheck: bool,
    pub updated_at_ms: u64,
}

/// One current CF4 Memory record a spec shows (see [`Ledger::spec_current_memory`]), with how it
/// came to the spec: linked by hand, from a linked task, or both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecMemoryEntry {
    pub record: MemoryRecord,
    /// Whether `spec_memory_links` links it to the spec.
    pub explicit_link: bool,
    /// The linked task that supplied this record.
    pub via_task_id: Option<i64>,
}

/// Input row for creating or updating acceptance criteria in [`Ledger::spec_create`] /
/// [`Ledger::spec_update`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecCriterionInputRow {
    pub seq: Option<u32>,
    pub text: String,
}

/// Input for creating a new project-scoped spec via [`Ledger::spec_create`].
#[derive(Debug, Clone)]
pub struct NewProjectSpec<'a> {
    pub project_id: i64,
    pub slug: &'a str,
    pub title: &'a str,
    pub status: NativeSpecStatus,
    pub priority: NativeSpecPriority,
    pub objective: &'a str,
    pub body_md: &'a str,
    pub milestones_json: &'a str,
    pub criteria: &'a [SpecCriterionInputRow],
    pub now_ms: u64,
}

/// Patch input for [`Ledger::spec_update`].
#[derive(Debug, Clone, Default)]
pub struct UpdateProjectSpec<'a> {
    pub title: Option<&'a str>,
    pub priority: Option<NativeSpecPriority>,
    pub objective: Option<&'a str>,
    pub body_md: Option<&'a str>,
    pub milestones_json: Option<&'a str>,
    pub criteria: Option<&'a [SpecCriterionInputRow]>,
    pub recheck_seqs: &'a [u32],
    pub now_ms: u64,
}

const SPEC_COLS: &str =
    "id, project_id, slug, title, status, priority, objective, body_md, milestones_json, created_at_ms, updated_at_ms";

const CRITERION_COLS: &str =
    "c.id, c.spec_id, c.seq, c.text, c.accepted, c.accepted_by, c.accepted_at_ms, c.needs_recheck, c.updated_at_ms";

fn spec_row(row: &Row<'_>) -> Raw<ProjectSpec> {
    let id: i64 = row.get(0)?;
    let project_id: i64 = row.get(1)?;
    let slug: String = row.get(2)?;
    let title: String = row.get(3)?;
    let status_raw: String = row.get(4)?;
    let priority_raw: String = row.get(5)?;
    let objective: String = row.get(6)?;
    let body_md: String = row.get(7)?;
    let milestones_json: String = row.get(8)?;
    let created_at_ms: i64 = row.get(9)?;
    let updated_at_ms: i64 = row.get(10)?;
    Ok((|| {
        let status = NativeSpecStatus::from_word(&status_raw)
            .ok_or_else(|| LedgerError::Unknown(format!("spec status {status_raw:?}")))?;
        let priority = NativeSpecPriority::from_word(&priority_raw)
            .ok_or_else(|| LedgerError::Unknown(format!("spec priority {priority_raw:?}")))?;
        Ok(ProjectSpec {
            id,
            project_id,
            slug,
            title,
            status,
            priority,
            objective,
            body_md,
            milestones_json,
            created_at_ms: from_ms(created_at_ms),
            updated_at_ms: from_ms(updated_at_ms),
        })
    })())
}

fn criterion_row(row: &Row<'_>) -> Raw<SpecCriterion> {
    let id: i64 = row.get(0)?;
    let spec_id: i64 = row.get(1)?;
    let seq_raw: i64 = row.get(2)?;
    let text: String = row.get(3)?;
    let accepted_raw: i64 = row.get(4)?;
    let accepted_by: Option<String> = row.get(5)?;
    let accepted_at_ms: Option<i64> = row.get(6)?;
    let needs_recheck_raw: i64 = row.get(7)?;
    let updated_at_ms: i64 = row.get(8)?;
    Ok((|| {
        let seq = u32::try_from(seq_raw)
            .ok()
            .filter(|&n| n > 0)
            .ok_or_else(|| LedgerError::Unknown(format!("spec criterion seq {seq_raw}")))?;
        Ok(SpecCriterion {
            id,
            spec_id,
            seq,
            text,
            accepted: accepted_raw != 0,
            accepted_by,
            accepted_at_ms: accepted_at_ms.map(from_ms),
            needs_recheck: needs_recheck_raw != 0,
            updated_at_ms: from_ms(updated_at_ms),
        })
    })())
}

impl Ledger {
    /// Atomically creates a project-scoped Native Spec together with its initial acceptance
    /// criteria. Enforces `UNIQUE (project_id, slug)` via [`LedgerError::SpecSlugExists`].
    pub fn spec_create(&self, new: &NewProjectSpec<'_>) -> Result<ProjectSpec, LedgerError> {
        self.atomic(|| {
            let conn = self.conn();
            let project_exists: bool = conn
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM projects WHERE id = ?1)")?
                .query_row([new.project_id], |row| row.get(0))?;
            if !project_exists {
                return Err(LedgerError::SpecCrossProject("project"));
            }
            let slug_exists: bool = conn
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM project_specs WHERE project_id = ?1 AND slug = ?2)")?
                .query_row(params![new.project_id, new.slug], |row| row.get(0))?;
            if slug_exists {
                return Err(LedgerError::SpecSlugExists);
            }
            let now = ms(new.now_ms);
            let insert_res = conn
                .prepare_cached(
                    "INSERT INTO project_specs (
                         project_id, slug, title, status, priority, objective, body_md,
                         milestones_json, created_at_ms, updated_at_ms
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                )?
                .execute(params![
                    new.project_id,
                    new.slug,
                    new.title,
                    new.status.word(),
                    new.priority.word(),
                    new.objective,
                    new.body_md,
                    new.milestones_json,
                    now,
                    now,
                ]);
            if let Err(err) = insert_res {
                if let rusqlite::Error::SqliteFailure(sqlite_err, _) = err {
                    if sqlite_err.code == ErrorCode::ConstraintViolation {
                        return Err(LedgerError::SpecSlugExists);
                    }
                }
                return Err(LedgerError::Sqlite(err));
            }
            let spec_id = conn.last_insert_rowid();
            drop(conn);
            self.insert_neutral_criteria(spec_id, new.criteria, now)?;
            self.spec_get(new.project_id, spec_id)?
                .ok_or_else(|| LedgerError::Unknown(format!("spec {spec_id} vanished immediately after insert")))
        })
    }

    /// Inserts `rows` as `spec_id`'s criteria, none accepted and none to recheck: an explicit
    /// `seq` is kept, and each row without one takes the next number after the highest explicit.
    fn insert_neutral_criteria(
        &self,
        spec_id: i64,
        rows: &[SpecCriterionInputRow],
        now: i64,
    ) -> Result<(), LedgerError> {
        let mut used_seqs: HashSet<u32> = HashSet::new();
        let mut max_explicit = 0u32;
        for row in rows {
            if let Some(seq) = row.seq {
                if seq == 0 {
                    return Err(LedgerError::Unknown("spec criterion seq must be > 0".to_owned()));
                }
                if !used_seqs.insert(seq) {
                    return Err(LedgerError::Unknown(format!("duplicate spec criterion seq {seq}")));
                }
                max_explicit = max_explicit.max(seq);
            }
        }
        let mut next_seq = max_explicit.saturating_add(1);
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "INSERT INTO spec_criteria (
                 spec_id, seq, text, accepted, accepted_by, accepted_at_ms, needs_recheck, updated_at_ms
             ) VALUES (?1, ?2, ?3, 0, NULL, NULL, 0, ?4)",
        )?;
        for row in rows {
            let seq = row.seq.unwrap_or_else(|| {
                let seq = next_seq;
                next_seq = next_seq.saturating_add(1);
                seq
            });
            stmt.execute(params![spec_id, i64::from(seq), row.text, now])?;
        }
        Ok(())
    }

    /// Reads one Native Spec strictly scoped to `(project_id, id)`.
    pub fn spec_get(&self, project_id: i64, id: i64) -> Result<Option<ProjectSpec>, LedgerError> {
        self.one(
            &format!("SELECT {SPEC_COLS} FROM project_specs WHERE project_id = ?1 AND id = ?2"),
            params![project_id, id],
            spec_row,
        )
    }

    /// Reads ONLY strictly allowlisted neutral columns (`id`, `slug`, `title`, `objective`) of a
    /// Native Spec that is BOTH in `project_id` AND linked to same-project `task_id` via
    /// `spec_task_links`. Unlinked specs and non-allowlisted columns (`body_md`, `milestones_json`,
    /// `status`, `priority`, timestamps) are never read or decoded.
    pub fn spec_get_linked_neutral(
        &self,
        project_id: i64,
        task_id: i64,
        slug: &str,
    ) -> Result<Option<NeutralSpec>, LedgerError> {
        self.one(
            "SELECT s.id, s.slug, s.title, s.objective
             FROM project_specs AS s
             JOIN spec_task_links AS l ON l.spec_id = s.id AND l.task_id = ?2
             JOIN tasks AS t ON t.id = l.task_id AND t.project_id = s.project_id
             WHERE s.project_id = ?1 AND s.slug = ?3",
            params![project_id, task_id, slug],
            |row| {
                Ok(Ok(NeutralSpec { id: row.get(0)?, slug: row.get(1)?, title: row.get(2)?, objective: row.get(3)? }))
            },
        )
    }

    /// Reads one Native Spec strictly scoped to `(project_id, slug)`.
    pub fn spec_get_by_slug(&self, project_id: i64, slug: &str) -> Result<Option<ProjectSpec>, LedgerError> {
        self.one(
            &format!("SELECT {SPEC_COLS} FROM project_specs WHERE project_id = ?1 AND slug = ?2"),
            params![project_id, slug],
            spec_row,
        )
    }

    /// Lists Native Specs belonging strictly to `project_id`, most recently updated first,
    /// optionally filtered by `status`.
    pub fn specs_list(
        &self,
        project_id: i64,
        status_filter: Option<NativeSpecStatus>,
    ) -> Result<Vec<ProjectSpec>, LedgerError> {
        match status_filter {
            Some(status) => self.many(
                &format!(
                    "SELECT {SPEC_COLS} FROM project_specs WHERE project_id = ?1 AND status = ?2 \
                     ORDER BY updated_at_ms DESC, id DESC"
                ),
                params![project_id, status.word()],
                spec_row,
            ),
            None => self.many(
                &format!(
                    "SELECT {SPEC_COLS} FROM project_specs WHERE project_id = ?1 ORDER BY updated_at_ms DESC, id DESC"
                ),
                [project_id],
                spec_row,
            ),
        }
    }

    /// Atomically updates metadata, Markdown body, milestones, and/or criteria of `(project_id,
    /// spec_id)`. When `criteria` is provided, upserts/syncs rows while marking ONLY changed
    /// criteria and explicitly listed `recheck_seqs` with `needs_recheck = 1`, preserving all
    /// unchanged acceptances intact.
    pub fn spec_update(
        &self,
        project_id: i64,
        spec_id: i64,
        update: &UpdateProjectSpec<'_>,
    ) -> Result<Option<ProjectSpec>, LedgerError> {
        self.atomic(|| {
            let Some(existing) = self.spec_get(project_id, spec_id)? else {
                return Ok(None);
            };
            let title = update.title.unwrap_or(&existing.title);
            let priority = update.priority.unwrap_or(existing.priority);
            let objective = update.objective.unwrap_or(&existing.objective);
            let body_md = update.body_md.unwrap_or(&existing.body_md);
            let milestones_json = update.milestones_json.unwrap_or(&existing.milestones_json);
            let now = ms(update.now_ms);

            let conn = self.conn();
            conn.prepare_cached(
                "UPDATE project_specs
                 SET title = ?3, priority = ?4, objective = ?5, body_md = ?6,
                     milestones_json = ?7, updated_at_ms = ?8
                 WHERE project_id = ?1 AND id = ?2",
            )?
            .execute(params![
                project_id,
                spec_id,
                title,
                priority.word(),
                objective,
                body_md,
                milestones_json,
                now
            ])?;

            if let Some(input_rows) = update.criteria {
                drop(conn);
                let prev_rows = self.spec_criteria_list(project_id, spec_id)?;
                let mut existing_by_seq: HashMap<u32, SpecCriterion> =
                    prev_rows.into_iter().map(|c| (c.seq, c)).collect();

                let mut max_seq = existing_by_seq.keys().copied().max().unwrap_or(0);
                let mut seen_explicit: HashSet<u32> = HashSet::new();
                for row in input_rows {
                    if let Some(seq) = row.seq {
                        if seq == 0 {
                            return Err(LedgerError::Unknown("spec criterion seq must be > 0".to_owned()));
                        }
                        if !seen_explicit.insert(seq) {
                            return Err(LedgerError::Unknown(format!("duplicate spec criterion seq {seq}")));
                        }
                        max_seq = max_seq.max(seq);
                    }
                }
                let mut next_seq = max_seq.saturating_add(1);
                let mut kept_seqs: HashSet<u32> = HashSet::new();

                let conn = self.conn();
                for row in input_rows {
                    match row.seq {
                        Some(seq) => {
                            kept_seqs.insert(seq);
                            if let Some(prev) = existing_by_seq.remove(&seq) {
                                if prev.text != row.text {
                                    conn.prepare_cached(
                                        "UPDATE spec_criteria
                                         SET text = ?1, needs_recheck = 1, updated_at_ms = ?2
                                         WHERE spec_id = ?3 AND seq = ?4",
                                    )?
                                    .execute(params![
                                        row.text,
                                        now,
                                        spec_id,
                                        i64::from(seq)
                                    ])?;
                                }
                            } else {
                                conn.prepare_cached(
                                    "INSERT INTO spec_criteria (
                                         spec_id, seq, text, accepted, accepted_by, accepted_at_ms,
                                         needs_recheck, updated_at_ms
                                     ) VALUES (?1, ?2, ?3, 0, NULL, NULL, 0, ?4)",
                                )?
                                .execute(params![
                                    spec_id,
                                    i64::from(seq),
                                    row.text,
                                    now
                                ])?;
                            }
                        }
                        None => {
                            let seq = next_seq;
                            next_seq = next_seq.saturating_add(1);
                            kept_seqs.insert(seq);
                            conn.prepare_cached(
                                "INSERT INTO spec_criteria (
                                     spec_id, seq, text, accepted, accepted_by, accepted_at_ms,
                                     needs_recheck, updated_at_ms
                                 ) VALUES (?1, ?2, ?3, 0, NULL, NULL, 0, ?4)",
                            )?
                            .execute(params![spec_id, i64::from(seq), row.text, now])?;
                        }
                    }
                }
                for removed_seq in existing_by_seq.keys() {
                    if !kept_seqs.contains(removed_seq) {
                        conn.prepare_cached("DELETE FROM spec_criteria WHERE spec_id = ?1 AND seq = ?2")?
                            .execute(params![spec_id, i64::from(*removed_seq)])?;
                    }
                }
            } else {
                drop(conn);
            }

            if !update.recheck_seqs.is_empty() {
                let conn = self.conn();
                let mut stmt = conn.prepare_cached(
                    "UPDATE spec_criteria SET needs_recheck = 1, updated_at_ms = ?1
                     WHERE spec_id = ?2 AND seq = ?3",
                )?;
                for &seq in update.recheck_seqs {
                    if seq > 0 {
                        stmt.execute(params![now, spec_id, i64::from(seq)])?;
                    }
                }
            }

            self.spec_get(project_id, spec_id)
        })
    }

    /// Updates a Native Spec's lifecycle status (`active`, `paused`, `completed`, `archived`).
    pub fn spec_set_status(
        &self,
        project_id: i64,
        spec_id: i64,
        status: NativeSpecStatus,
        now_ms: u64,
    ) -> Result<Option<ProjectSpec>, LedgerError> {
        self.atomic(|| {
            let updated = self
                .conn()
                .prepare_cached(
                    "UPDATE project_specs SET status = ?3, updated_at_ms = ?4 WHERE project_id = ?1 AND id = ?2",
                )?
                .execute(params![project_id, spec_id, status.word(), ms(now_ms)])?;
            if updated == 0 {
                return Ok(None);
            }
            self.spec_get(project_id, spec_id)
        })
    }

    /// Deletes one Native Spec belonging to `project_id` (cascading its criteria and link rows).
    #[cfg(test)]
    pub(crate) fn spec_delete(&self, project_id: i64, spec_id: i64) -> Result<bool, LedgerError> {
        let deleted = self
            .conn()
            .prepare_cached("DELETE FROM project_specs WHERE project_id = ?1 AND id = ?2")?
            .execute(params![project_id, spec_id])?;
        Ok(deleted > 0)
    }

    /// Lists ONLY strictly allowlisted neutral criterion columns (`seq`, `text`) of
    /// `(project_id, spec_id)` in `seq ASC` order. Never reads `accepted`, `accepted_by`,
    /// `accepted_at_ms`, `needs_recheck`, or `updated_at_ms`.
    pub fn spec_criteria_neutral_list(
        &self,
        project_id: i64,
        spec_id: i64,
    ) -> Result<Vec<NeutralCriterion>, LedgerError> {
        self.many(
            "SELECT c.seq, c.text
             FROM spec_criteria AS c
             JOIN project_specs AS s ON s.id = c.spec_id
             WHERE s.project_id = ?1 AND s.id = ?2
             ORDER BY c.seq ASC",
            params![project_id, spec_id],
            |row| {
                let raw_seq: i64 = row.get(0)?;
                let seq = u32::try_from(raw_seq)
                    .map_err(|_| LedgerError::Unknown(format!("invalid spec_criteria.seq: {raw_seq}")));
                let text: String = row.get(1)?;
                Ok(seq.map(|seq| NeutralCriterion { seq, text }))
            },
        )
    }

    /// Lists all acceptance criteria of `(project_id, spec_id)` in `seq ASC` order, enforced by a
    /// project-pinned JOIN.
    pub fn spec_criteria_list(&self, project_id: i64, spec_id: i64) -> Result<Vec<SpecCriterion>, LedgerError> {
        self.many(
            &format!(
                "SELECT {CRITERION_COLS}
                 FROM spec_criteria AS c
                 JOIN project_specs AS s ON s.id = c.spec_id
                 WHERE s.project_id = ?1 AND s.id = ?2
                 ORDER BY c.seq ASC"
            ),
            params![project_id, spec_id],
            criterion_row,
        )
    }

    /// Explicitly accepts or unaccepts criterion `seq` of `(project_id, spec_id)`, clearing
    /// `needs_recheck` and updating the parent spec's `updated_at_ms`.
    pub fn spec_criterion_set_accepted(
        &self,
        project_id: i64,
        spec_id: i64,
        seq: u32,
        accepted: bool,
        accepted_by: Option<&str>,
        now_ms: u64,
    ) -> Result<Option<SpecCriterion>, LedgerError> {
        if seq == 0 {
            return Ok(None);
        }
        self.atomic(|| {
            let conn = self.conn();
            let spec_ok: bool = conn
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM project_specs WHERE id = ?1 AND project_id = ?2)")?
                .query_row(params![spec_id, project_id], |row| row.get(0))?;
            if !spec_ok {
                return Ok(None);
            }
            let now = ms(now_ms);
            let updated = if accepted {
                let by = accepted_by.map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| {
                    LedgerError::Unknown("accepted_by is required when accepting a spec criterion".to_owned())
                })?;
                conn.prepare_cached(
                    "UPDATE spec_criteria
                     SET accepted = 1, accepted_by = ?1, accepted_at_ms = ?2, needs_recheck = 0, updated_at_ms = ?2
                     WHERE spec_id = ?3 AND seq = ?4",
                )?
                .execute(params![by, now, spec_id, i64::from(seq)])?
            } else {
                conn.prepare_cached(
                    "UPDATE spec_criteria
                     SET accepted = 0, accepted_by = NULL, accepted_at_ms = NULL, needs_recheck = 0, updated_at_ms = ?1
                     WHERE spec_id = ?2 AND seq = ?3",
                )?
                .execute(params![now, spec_id, i64::from(seq)])?
            };
            if updated == 0 {
                return Ok(None);
            }
            conn.prepare_cached("UPDATE project_specs SET updated_at_ms = ?3 WHERE project_id = ?1 AND id = ?2")?
                .execute(params![project_id, spec_id, now])?;
            drop(conn);
            self.one(
                &format!(
                    "SELECT {CRITERION_COLS}
                     FROM spec_criteria AS c
                     JOIN project_specs AS s ON s.id = c.spec_id
                     WHERE s.project_id = ?1 AND s.id = ?2 AND c.seq = ?3"
                ),
                params![project_id, spec_id, i64::from(seq)],
                criterion_row,
            )
        })
    }

    /// Flags specific criteria `seqs` of `(project_id, spec_id)` with `needs_recheck = 1` without
    /// altering their existing acceptance state or other criteria.
    #[cfg(test)]
    pub(crate) fn spec_criterion_mark_recheck(
        &self,
        project_id: i64,
        spec_id: i64,
        seqs: &[u32],
        now_ms: u64,
    ) -> Result<usize, LedgerError> {
        if seqs.is_empty() {
            return Ok(0);
        }
        self.atomic(|| {
            let conn = self.conn();
            let spec_ok: bool = conn
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM project_specs WHERE id = ?1 AND project_id = ?2)")?
                .query_row(params![spec_id, project_id], |row| row.get(0))?;
            if !spec_ok {
                return Ok(0);
            }
            let now = ms(now_ms);
            let mut count = 0usize;
            {
                let mut stmt = conn.prepare_cached(
                    "UPDATE spec_criteria SET needs_recheck = 1, updated_at_ms = ?1
                     WHERE spec_id = ?2 AND seq = ?3",
                )?;
                for &seq in seqs {
                    if seq > 0 {
                        count += stmt.execute(params![now, spec_id, i64::from(seq)])?;
                    }
                }
            }
            if count > 0 {
                conn.prepare_cached("UPDATE project_specs SET updated_at_ms = ?3 WHERE project_id = ?1 AND id = ?2")?
                    .execute(params![project_id, spec_id, now])?;
            }
            Ok(count)
        })
    }

    /// Transactionally links `(spec_id, task_id)` strictly within `project_id`. Rejects missing or
    /// cross-project endpoints with [`LedgerError::SpecCrossProject`].
    pub fn spec_link_task(&self, project_id: i64, spec_id: i64, task_id: i64) -> Result<bool, LedgerError> {
        self.atomic(|| {
            let conn = self.conn();
            let spec_ok: bool = conn
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM project_specs WHERE id = ?1 AND project_id = ?2)")?
                .query_row(params![spec_id, project_id], |row| row.get(0))?;
            if !spec_ok {
                return Err(LedgerError::SpecCrossProject("spec"));
            }
            let task_ok: bool = conn
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM tasks WHERE id = ?1 AND project_id = ?2)")?
                .query_row(params![task_id, project_id], |row| row.get(0))?;
            if !task_ok {
                return Err(LedgerError::SpecCrossProject("task"));
            }
            let inserted = conn
                .prepare_cached(
                    "INSERT OR IGNORE INTO spec_task_links (spec_id, task_id)
                     SELECT s.id, t.id
                     FROM project_specs AS s
                     JOIN tasks AS t ON t.project_id = s.project_id
                     WHERE s.id = ?1 AND t.id = ?2 AND s.project_id = ?3",
                )?
                .execute(params![spec_id, task_id, project_id])?;
            Ok(inserted > 0)
        })
    }

    /// Removes the link between `(spec_id, task_id)` scoped to `project_id`.
    pub fn spec_unlink_task(&self, project_id: i64, spec_id: i64, task_id: i64) -> Result<bool, LedgerError> {
        let deleted = self
            .conn()
            .prepare_cached(
                "DELETE FROM spec_task_links
                 WHERE spec_id = ?1 AND task_id = ?2
                   AND EXISTS(SELECT 1 FROM project_specs WHERE id = ?1 AND project_id = ?3)
                   AND EXISTS(SELECT 1 FROM tasks WHERE id = ?2 AND project_id = ?3)",
            )?
            .execute(params![spec_id, task_id, project_id])?;
        Ok(deleted > 0)
    }

    /// Returns task IDs linked to `spec_id` strictly within `project_id`, ascending.
    pub fn spec_task_ids(&self, project_id: i64, spec_id: i64) -> Result<Vec<i64>, LedgerError> {
        self.many(
            "SELECT l.task_id
             FROM spec_task_links AS l
             JOIN project_specs AS s ON s.id = l.spec_id
             JOIN tasks AS t ON t.id = l.task_id
             WHERE s.id = ?1 AND s.project_id = ?2 AND t.project_id = ?2
             ORDER BY l.task_id ASC",
            params![spec_id, project_id],
            |row| Ok(Ok(row.get(0)?)),
        )
    }

    /// Returns spec IDs linked to `task_id` strictly within `project_id`, ascending.
    pub fn task_spec_ids(&self, project_id: i64, task_id: i64) -> Result<Vec<i64>, LedgerError> {
        self.many(
            "SELECT l.spec_id
             FROM spec_task_links AS l
             JOIN project_specs AS s ON s.id = l.spec_id
             JOIN tasks AS t ON t.id = l.task_id
             WHERE t.id = ?1 AND t.project_id = ?2 AND s.project_id = ?2
             ORDER BY l.spec_id ASC",
            params![task_id, project_id],
            |row| Ok(Ok(row.get(0)?)),
        )
    }

    /// Transactionally links `(spec_id, memory_seq)` strictly within `project_id`. Rejects missing
    /// or cross-project endpoints with [`LedgerError::SpecCrossProject`].
    pub fn spec_link_memory(&self, project_id: i64, spec_id: i64, memory_seq: i64) -> Result<bool, LedgerError> {
        self.atomic(|| {
            let conn = self.conn();
            let spec_ok: bool = conn
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM project_specs WHERE id = ?1 AND project_id = ?2)")?
                .query_row(params![spec_id, project_id], |row| row.get(0))?;
            if !spec_ok {
                return Err(LedgerError::SpecCrossProject("spec"));
            }
            let memory_id: Option<i64> = conn
                .prepare_cached("SELECT id FROM project_memory WHERE project_id = ?1 AND seq = ?2")?
                .query_row(params![project_id, memory_seq], |row| row.get(0))
                .optional()?;
            let Some(memory_id) = memory_id else {
                return Err(LedgerError::SpecCrossProject("memory"));
            };
            let inserted = conn
                .prepare_cached(
                    "INSERT OR IGNORE INTO spec_memory_links (spec_id, memory_id)
                     SELECT s.id, m.id
                     FROM project_specs AS s
                     JOIN project_memory AS m ON m.project_id = s.project_id
                     WHERE s.id = ?1 AND m.id = ?2 AND s.project_id = ?3",
                )?
                .execute(params![spec_id, memory_id, project_id])?;
            Ok(inserted > 0)
        })
    }

    /// Removes the link between `(spec_id, memory_seq)` scoped to `project_id`.
    pub fn spec_unlink_memory(&self, project_id: i64, spec_id: i64, memory_seq: i64) -> Result<bool, LedgerError> {
        let deleted = self
            .conn()
            .prepare_cached(
                "DELETE FROM spec_memory_links
                 WHERE spec_id = ?1
                   AND EXISTS(SELECT 1 FROM project_specs WHERE id = ?1 AND project_id = ?3)
                   AND memory_id IN (SELECT id FROM project_memory WHERE project_id = ?3 AND seq = ?2)",
            )?
            .execute(params![spec_id, memory_seq, project_id])?;
        Ok(deleted > 0)
    }

    /// Returns project-local memory `seq` handles linked to `spec_id` strictly within `project_id`,
    /// ascending.
    #[cfg(test)]
    pub(crate) fn spec_memory_seqs(&self, project_id: i64, spec_id: i64) -> Result<Vec<i64>, LedgerError> {
        self.many(
            "SELECT m.seq
             FROM spec_memory_links AS l
             JOIN project_specs AS s ON s.id = l.spec_id
             JOIN project_memory AS m ON m.id = l.memory_id
             WHERE s.id = ?1 AND s.project_id = ?2 AND m.project_id = ?2
             ORDER BY m.seq ASC",
            params![spec_id, project_id],
            |row| Ok(Ok(row.get(0)?)),
        )
    }

    /// Explicit links stay with the original memory row when it is superseded or withdrawn.
    pub fn memory_spec_slugs(&self, project_id: i64, memory_id: i64) -> Result<Vec<String>, LedgerError> {
        self.many(
            "SELECT s.slug
             FROM spec_memory_links AS l
             JOIN project_specs AS s ON s.id = l.spec_id
             JOIN project_memory AS m ON m.id = l.memory_id
             WHERE m.id = ?1 AND m.project_id = ?2 AND s.project_id = ?2
             ORDER BY s.slug",
            params![memory_id, project_id],
            |row| Ok(Ok(row.get(0)?)),
        )
    }

    /// The current CF4 Memory a spec shows, each record once, by `seq` ascending, strictly within
    /// `project_id`: every record linked to it by hand, and every record whose
    /// source task is linked to it — derived as it is read, so linking or unlinking a task shows at
    /// once. Superseded and withdrawn records are left out, as are those of a cancelled task, deleted
    /// since or not (`[OE-10]`, `[OE-11]`).
    pub fn spec_current_memory(&self, project_id: i64, spec_id: i64) -> Result<Vec<SpecMemoryEntry>, LedgerError> {
        self.many(
            &format!(
                "SELECT * FROM (
                     SELECT {MEMORY_COLUMNS},
                         EXISTS (
                             SELECT 1 FROM spec_memory_links AS l WHERE l.spec_id = s.id AND l.memory_id = m.id
                         ) AS explicit_link,
                         CASE WHEN EXISTS (
                             SELECT 1 FROM spec_task_links AS l WHERE l.spec_id = s.id AND l.task_id = src.id
                         ) THEN src.id END AS via_task_id
                     {MEMORY_FROM}
                     JOIN project_specs AS s ON s.project_id = m.project_id
                     WHERE s.id = ?1
                       AND s.project_id = ?2
                       AND {MEMORY_EDGE_GUARDS}
                       AND {MEMORY_CURRENT_GUARDS}
                 )
                 WHERE explicit_link OR via_task_id IS NOT NULL
                 ORDER BY seq ASC"
            ),
            params![spec_id, project_id],
            |row| {
                let explicit_link: bool = row.get("explicit_link")?;
                let via_task_id: Option<i64> = row.get("via_task_id")?;
                Ok(memory_row(row)?.map(|record| SpecMemoryEntry { record, explicit_link, via_task_id }))
            },
        )
    }

    /// Copies the specs of one project, with their criteria, into another that has none and holds the copy
    /// of its memory ([`Ledger::memory_clone_project`]). The tasks stay behind, and links to them with it:
    /// what a spec shows of its tasks' memory is linked to its copy by hand.
    pub fn specs_clone_project(&self, old_project_id: i64, new_project_id: i64) -> Result<(), LedgerError> {
        self.atomic(|| {
            self.exec(
                "INSERT INTO project_specs (
                     project_id, slug, title, status, priority, objective, body_md, milestones_json,
                     created_at_ms, updated_at_ms
                 )
                 SELECT ?2, slug, title, status, priority, objective, body_md, milestones_json,
                     created_at_ms, updated_at_ms
                 FROM project_specs WHERE project_id = ?1 ORDER BY id",
                [old_project_id, new_project_id],
            )?;
            self.exec(
                "INSERT INTO spec_criteria (
                     spec_id, seq, text, accepted, accepted_by, accepted_at_ms, needs_recheck, updated_at_ms
                 )
                 SELECT copy.id, c.seq, c.text, c.accepted, c.accepted_by, c.accepted_at_ms, c.needs_recheck,
                     c.updated_at_ms
                 FROM project_specs AS s
                 JOIN project_specs AS copy ON copy.project_id = ?2 AND copy.slug = s.slug
                 JOIN spec_criteria AS c ON c.spec_id = s.id
                 WHERE s.project_id = ?1 ORDER BY c.id",
                [old_project_id, new_project_id],
            )?;
            self.exec(
                "INSERT INTO spec_memory_links (spec_id, memory_id)
                 SELECT copy.id, copy_m.id
                 FROM project_specs AS s
                 JOIN project_specs AS copy ON copy.project_id = ?2 AND copy.slug = s.slug
                 JOIN spec_memory_links AS l ON l.spec_id = s.id
                 JOIN project_memory AS m ON m.id = l.memory_id
                 JOIN project_memory AS copy_m ON copy_m.project_id = ?2 AND copy_m.seq = m.seq
                 WHERE s.project_id = ?1
                 UNION
                 SELECT copy.id, copy_m.id
                 FROM project_specs AS s
                 JOIN project_specs AS copy ON copy.project_id = ?2 AND copy.slug = s.slug
                 JOIN spec_task_links AS l ON l.spec_id = s.id
                 JOIN project_memory AS m ON m.source_task_id = l.task_id AND m.project_id = ?1
                 JOIN project_memory AS copy_m ON copy_m.project_id = ?2 AND copy_m.seq = m.seq
                 WHERE s.project_id = ?1 AND copy_m.source_cancelled = 0",
                [old_project_id, new_project_id],
            )
        })
    }

    /// Returns the sorted slugs of any `paused` specs linked to `task_id` within `project_id`.
    /// Enforces locked trade-off #1 (`m-4662`): "Pause wins if any linked spec is paused."
    pub fn project_task_blocked_by_paused_spec(
        &self,
        project_id: i64,
        task_id: i64,
    ) -> Result<Vec<String>, LedgerError> {
        self.many(
            "SELECT s.slug
             FROM spec_task_links AS l
             JOIN project_specs AS s ON s.id = l.spec_id
             JOIN tasks AS t ON t.id = l.task_id
             WHERE t.id = ?1 AND t.project_id = ?2 AND s.project_id = ?2 AND s.status = 'paused'
             ORDER BY s.slug ASC",
            params![task_id, project_id],
            |row| Ok(Ok(row.get(0)?)),
        )
    }

    /// Batch query returning every task ID in `project_id` linked to one or more `paused` specs,
    /// mapped to its sorted list of paused spec slugs (for routing and board views).
    pub fn project_paused_spec_tasks(&self, project_id: i64) -> Result<HashMap<i64, Vec<String>>, LedgerError> {
        let rows: Vec<(i64, String)> = self.many(
            "SELECT l.task_id, s.slug
             FROM spec_task_links AS l
             JOIN project_specs AS s ON s.id = l.spec_id
             JOIN tasks AS t ON t.id = l.task_id
             WHERE s.project_id = ?1 AND t.project_id = ?1 AND s.status = 'paused'
             ORDER BY l.task_id ASC, s.slug ASC",
            [project_id],
            |row| Ok(Ok((row.get(0)?, row.get(1)?))),
        )?;
        let mut map: HashMap<i64, Vec<String>> = HashMap::new();
        for (task_id, slug) in rows {
            map.entry(task_id).or_default().push(slug);
        }
        Ok(map)
    }
}
