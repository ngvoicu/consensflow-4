//! Positive evidence that a terminal's run stopped, keyed by the member and the task it ran.
//! Only an unproven run protects its own key: nothing else starts on that key until its stop is
//! proven. A task id can outlive the task: its run's protection still guards the retired key.

use rusqlite::params;

use crate::schema::{from_ms, ms};
use crate::{Ledger, LedgerError};

/// The host captures this identity from the handle it actually pinned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopRun {
    pub member_id: i64,
    pub task_id: Option<i64>,
    pub pane_id: String,
    pub run_gen: i64,
    pub host_open: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopProtection {
    pub id: i64,
    pub run: StopRun,
    /// The stage that began this stop, independent of any subsequent joins.
    pub stage_id: Option<i64>,
    pub proven_at_ms: Option<u64>,
}

impl Ledger {
    pub fn host_open(&self) -> i64 {
        self.host_open
    }

    /// For an ordinary hold, rate retry or seat. Staged stops use pending_handoff_stage.
    ///
    /// A run that a manual "After turn" request is bound to keeps that one protection: whatever
    /// stops it begins that request's stop (`QM-05`), and its proof is that request's.
    pub fn protect_stop(&self, run: &StopRun) -> Result<i64, LedgerError> {
        self.atomic(|| {
            if let Some(p) = self.stop_protection(run)?.filter(|p| p.proven_at_ms.is_none()) {
                let begun = self.conn().execute(
                    "UPDATE pending_handoffs SET after_turn = 0
                     WHERE protection_id = ?1 AND after_turn AND NOT blocked",
                    params![p.id],
                )?;
                if begun == 1 {
                    return Ok(p.id);
                }
            }
            self.insert_stop(run, None)
        })
    }

    pub(crate) fn insert_stop(&self, run: &StopRun, stage: Option<i64>) -> Result<i64, LedgerError> {
        if run.host_open != self.host_open {
            return Err(LedgerError::StaleHandoff);
        }
        let conn = self.conn();
        let written = conn.execute(
            "INSERT INTO stop_protections (member_id, task_id, pane_id, run_gen, host_open, stage_id)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6 WHERE ?5 = (SELECT host_open FROM host_generation)",
            params![run.member_id, run.task_id, run.pane_id, run.run_gen, run.host_open, stage],
        )?;
        if written != 1 {
            return Err(LedgerError::StaleHandoff);
        }
        Ok(conn.last_insert_rowid())
    }

    pub fn stop_protection(&self, run: &StopRun) -> Result<Option<StopProtection>, LedgerError> {
        self.one(
            "SELECT id, stage_id, proven_at_ms FROM stop_protections
             WHERE member_id = ?1 AND task_id IS ?2 AND pane_id = ?3 AND run_gen = ?4 AND host_open = ?5",
            params![run.member_id, run.task_id, run.pane_id, run.run_gen, run.host_open],
            |row| {
                Ok(Ok(StopProtection {
                    id: row.get(0)?,
                    run: run.clone(),
                    stage_id: row.get(1)?,
                    proven_at_ms: row.get::<_, Option<i64>>(2)?.map(from_ms),
                }))
            },
        )
    }

    /// Reconstruct the durable binding for a held task or seat after reopening.
    /// This is stored identity only, never evidence that a wait completed.
    pub fn latest_stop(&self, member: i64, task: Option<i64>) -> Result<Option<StopProtection>, LedgerError> {
        self.one(
            "SELECT id, stage_id, proven_at_ms, pane_id, run_gen, host_open FROM stop_protections
             WHERE member_id = ?1 AND task_id IS ?2 ORDER BY id DESC LIMIT 1",
            params![member, task],
            |row| {
                Ok(Ok(StopProtection {
                    id: row.get(0)?,
                    stage_id: row.get(1)?,
                    proven_at_ms: row.get::<_, Option<i64>>(2)?.map(from_ms),
                    run: StopRun {
                        member_id: member,
                        task_id: task,
                        pane_id: row.get(3)?,
                        run_gen: row.get(4)?,
                        host_open: row.get(5)?,
                    },
                }))
            },
        )
    }

    /// All runs for this exact key, including retired tasks. Never a member-wide quota gate.
    /// Not the binding of a manual "After turn" request whose stop has not begun: that run is in
    /// its turn, and is held back by nothing ([`HandoffRun::AwaitTurn`](crate::HandoffRun)).
    pub fn stop_unproven(&self, member: i64, task: Option<i64>) -> Result<bool, LedgerError> {
        Ok(self.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM stop_protections s
              WHERE member_id = ?1 AND task_id IS ?2 AND proven_at_ms IS NULL
                AND NOT EXISTS (SELECT 1 FROM pending_handoffs h
                                 WHERE h.protection_id = s.id AND h.after_turn AND NOT h.blocked))",
            params![member, task],
            |row| row.get(0),
        )?)
    }

    /// Call only on a positive full-tree wait. Recording proof never commits a stage.
    pub fn record_stop_proof(&self, run: &StopRun, now_ms: u64) -> Result<bool, LedgerError> {
        if run.host_open != self.host_open {
            return Ok(false);
        }
        Ok(self.conn().execute(
            "UPDATE stop_protections SET proven_at_ms = ?6
             WHERE member_id = ?1 AND task_id IS ?2 AND pane_id = ?3 AND run_gen = ?4 AND host_open = ?5
               AND proven_at_ms IS NULL AND host_open = (SELECT host_open FROM host_generation)",
            params![run.member_id, run.task_id, run.pane_id, run.run_gen, run.host_open, ms(now_ms)],
        )? == 1)
    }
}
