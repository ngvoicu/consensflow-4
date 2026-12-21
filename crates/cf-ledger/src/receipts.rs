//! Idempotency operation receipts and opaque revocable per-run grants (`ARCH-25`).

use rusqlite::params;

use crate::schema::{from_ms, ms};
use crate::{Ledger, LedgerError, OperationReceipt, Project, RunGrant};

/// Formats a project-incarnation-bound `operation_receipts.caller_scope` so receipts for a deleted
/// project can be purged cleanly and never replayed by a later project reusing the same slug.
pub fn project_incarnation_receipt_scope(project: &Project, caller_scope: &str) -> String {
    format!("p:{}:{}:{caller_scope}", project.id, project.created_at_ms)
}

/// Exclusive half-open `[low, high)` key range covering every incarnation-bound receipt of
/// `(project_id, created_at_ms)` on the leading column of `PRIMARY KEY (caller_scope, op_id)`.
pub(crate) fn project_incarnation_scope_range(project_id: i64, created_at_ms: u64) -> (String, String) {
    // ASCII ';' (0x3B) is immediately after ':' (0x3A).
    (format!("p:{project_id}:{created_at_ms}:"), format!("p:{project_id}:{created_at_ms};"))
}

/// A held assignment reserves its reply before leaving the turn. The host supplies
/// the blocked reply up front so an interrupted request can never become a success.
#[derive(Clone, Copy, Debug)]
pub struct Reservation<'a> {
    pub caller_scope: &'a str,
    pub op_id: &'a str,
    pub request_digest: &'a str,
    pub interrupted_json: &'a str,
}

impl Ledger {
    pub(crate) fn reserve_receipt(&self, stage: i64, op: Reservation<'_>, now_ms: u64) -> Result<(), LedgerError> {
        if let Some(old) = self.operation_receipt_get(op.caller_scope, op.op_id)? {
            return Err(if old.request_digest == op.request_digest {
                LedgerError::ReceiptExists
            } else {
                LedgerError::ReceiptMismatch
            });
        }
        self.exec(
            "INSERT INTO operation_receipts
             (caller_scope, op_id, request_digest, interrupted_json, created_at_ms, state, stage_id)
             VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6)",
            params![op.caller_scope, op.op_id, op.request_digest, op.interrupted_json, ms(now_ms), stage],
        )
    }

    /// The unique stage owns at most one reservation. Require exactly the corresponding
    /// reply, even for supersession. An error rolls back the surrounding stage transaction.
    pub(crate) fn finish_receipt(&self, stage: i64, reply: Option<&str>, now_ms: u64) -> Result<(), LedgerError> {
        let conn = self.conn();
        let matched = match reply {
            Some(json) => {
                conn.execute(
                    "UPDATE operation_receipts SET state = 'final', reply_json = ?2, created_at_ms = ?3,
                    interrupted_json = NULL, stage_id = NULL WHERE stage_id = ?1 AND state = 'pending'",
                    params![stage, json, ms(now_ms)],
                )? == 1
            }
            None => !conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM operation_receipts WHERE stage_id = ?1)",
                [stage],
                |row| row.get::<_, bool>(0),
            )?,
        };
        if !matched {
            return Err(LedgerError::StaleHandoff);
        }
        Ok(())
    }

    pub fn operation_receipt_get(
        &self,
        caller_scope: &str,
        op_id: &str,
    ) -> Result<Option<OperationReceipt>, LedgerError> {
        self.one(
            "SELECT caller_scope, op_id, request_digest, reply_json, created_at_ms, stage_id
             FROM operation_receipts WHERE caller_scope = ?1 AND op_id = ?2",
            params![caller_scope, op_id],
            |row| {
                Ok(Ok(OperationReceipt {
                    caller_scope: row.get(0)?,
                    op_id: row.get(1)?,
                    request_digest: row.get(2)?,
                    reply_json: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    pending_stage: row.get(5)?,
                    created_at_ms: from_ms(row.get(4)?),
                }))
            },
        )
    }

    pub fn operation_receipt_put(
        &self,
        caller_scope: &str,
        op_id: &str,
        request_digest: &str,
        reply_json: &str,
        now_ms: u64,
    ) -> Result<(), LedgerError> {
        let conn = self.conn();
        let inserted = conn.execute(
            "INSERT INTO operation_receipts (caller_scope, op_id, request_digest, reply_json, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(caller_scope, op_id) DO NOTHING",
            params![caller_scope, op_id, request_digest, reply_json, ms(now_ms)],
        )?;
        if inserted == 0 {
            let existing = self.operation_receipt_get(caller_scope, op_id)?.ok_or(LedgerError::ReceiptExists)?;
            if existing.request_digest != request_digest {
                return Err(LedgerError::ReceiptMismatch);
            }
            if existing.pending_stage.is_some() {
                return Err(LedgerError::ReceiptExists);
            }
        }
        Ok(())
    }

    /// A hire commits before the terminal is started. Refresh its existing receipt
    /// with the observed launch status without creating or replacing another operation.
    pub fn operation_receipt_update_reply(
        &self,
        scope: &str,
        id: &str,
        digest: &str,
        reply: &str,
    ) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE operation_receipts SET reply_json = ?4
             WHERE caller_scope = ?1 AND op_id = ?2 AND request_digest = ?3 AND state = 'final'",
            params![scope, id, digest, reply],
        )
    }

    /// The latest standing run, including a revoked grant, to fence a slow session probe.
    pub fn latest_standing_run(&self, member: i64) -> Result<Option<i64>, LedgerError> {
        self.one(
            "SELECT run_gen FROM run_grants WHERE member_id=?1 AND task_id IS NULL ORDER BY rowid DESC LIMIT 1",
            [member],
            |row| Ok(Ok(row.get(0)?)),
        )
    }

    /// Deletes every final receipt written before `before_ms`, returning how many were deleted:
    /// the TTL prune for `operation_receipts` (its `created_at_ms` index is layout 35's).
    pub fn operation_receipts_prune(&self, before_ms: u64) -> Result<usize, LedgerError> {
        let conn = self.conn();
        let deleted = conn
            .prepare_cached("DELETE FROM operation_receipts WHERE state = 'final' AND created_at_ms < ?1")?
            .execute(params![ms(before_ms)])?;
        Ok(deleted)
    }

    pub fn run_grant_issue(
        &self,
        token: &str,
        member_id: i64,
        task_id: Option<i64>,
        run_gen: i64,
        now_ms: u64,
    ) -> Result<(), LedgerError> {
        self.exec(
            "INSERT INTO run_grants (token, member_id, task_id, run_gen, created_at_ms, revoked_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL)",
            params![token, member_id, task_id, run_gen, ms(now_ms)],
        )
    }

    pub fn run_grant_lookup(&self, token: &str) -> Result<Option<RunGrant>, LedgerError> {
        self.one(
            "SELECT token, member_id, task_id, run_gen, created_at_ms, revoked_at_ms
             FROM run_grants WHERE token = ?1",
            [token],
            |row| {
                let revoked: Option<i64> = row.get(5)?;
                Ok(Ok(RunGrant {
                    token: row.get(0)?,
                    member_id: row.get(1)?,
                    task_id: row.get(2)?,
                    run_gen: row.get(3)?,
                    created_at_ms: from_ms(row.get(4)?),
                    revoked_at_ms: revoked.map(from_ms),
                }))
            },
        )
    }

    pub fn run_grant_revoke_for(&self, member_id: i64, task_id: Option<i64>, now_ms: u64) -> Result<(), LedgerError> {
        match task_id {
            Some(tid) => self.exec(
                "UPDATE run_grants SET revoked_at_ms = ?3
                 WHERE member_id = ?1 AND task_id = ?2 AND revoked_at_ms IS NULL",
                params![member_id, tid, ms(now_ms)],
            ),
            None => self.exec(
                "UPDATE run_grants SET revoked_at_ms = ?2
                 WHERE member_id = ?1 AND task_id IS NULL AND revoked_at_ms IS NULL",
                params![member_id, ms(now_ms)],
            ),
        }
    }

    pub fn run_grant_revoke_token(&self, token: &str, now_ms: u64) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE run_grants SET revoked_at_ms = ?2 WHERE token = ?1 AND revoked_at_ms IS NULL",
            params![token, ms(now_ms)],
        )
    }

    /// Revokes every grant still live, of every member: a host that opens the store runs none
    /// of the terminals they were issued to (`A11-08`).
    pub fn run_grant_revoke_all(&self, now_ms: u64) -> Result<(), LedgerError> {
        self.exec("UPDATE run_grants SET revoked_at_ms = ?1 WHERE revoked_at_ms IS NULL", params![ms(now_ms)])
    }

    pub fn run_grant_revoke_all_for_member(&self, member_id: i64, now_ms: u64) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE run_grants SET revoked_at_ms = ?2 WHERE member_id = ?1 AND revoked_at_ms IS NULL",
            params![member_id, ms(now_ms)],
        )
    }
}
