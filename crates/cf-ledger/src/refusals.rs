//! Refused attempts and positive evidence for the original execution's stop.
//! A fact describes one attempt. Only an unproven execution protects its own key.

use rusqlite::{params, Row};

use crate::schema::{from_ms, ms, Raw};
use crate::{Ledger, LedgerError, Party};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalKind {
    Usage,
    Credit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupHold {
    Model,
    Errors,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldWhy {
    NoBackup,
    BackupLeft,
    BackupStopped,
    BackupBusy(i64),
    BackupHeld(BackupHold),
    AlreadyMoved,
    AlreadySwapped,
    MoveNotCommitted,
}

impl HeldWhy {
    fn code(self) -> &'static str {
        match self {
            Self::NoBackup => "no_backup",
            Self::BackupLeft => "backup_left",
            Self::BackupStopped => "backup_stopped",
            Self::BackupBusy(_) => "backup_busy",
            Self::BackupHeld(BackupHold::Model) => "backup_model",
            Self::BackupHeld(BackupHold::Errors) => "backup_errors",
            Self::BackupHeld(BackupHold::Other) => "backup_other",
            Self::AlreadyMoved => "already_moved",
            Self::AlreadySwapped => "already_swapped",
            Self::MoveNotCommitted => "move_not_committed",
        }
    }

    fn decode(code: &str, task: Option<i64>) -> Result<Self, LedgerError> {
        Ok(match code {
            "no_backup" => Self::NoBackup,
            "backup_left" => Self::BackupLeft,
            "backup_stopped" => Self::BackupStopped,
            "backup_busy" => Self::BackupBusy(task.ok_or_else(|| LedgerError::Unknown(code.into()))?),
            "backup_model" => Self::BackupHeld(BackupHold::Model),
            "backup_errors" => Self::BackupHeld(BackupHold::Errors),
            "backup_other" => Self::BackupHeld(BackupHold::Other),
            "already_moved" => Self::AlreadyMoved,
            "already_swapped" => Self::AlreadySwapped,
            "move_not_committed" => Self::MoveNotCommitted,
            _ => return Err(LedgerError::Unknown(code.into())),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalCoverage {
    Held(HeldWhy),
    Moving,
    Blocked,
    Moved(Party),
    Swapped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub member_id: i64,
    pub task_id: Option<i64>,
    pub kind: RefusalKind,
    pub heading: String,
    pub at_ms: u64,
    pub provider_reset_ms: Option<u64>,
    pub coverage: RefusalCoverage,
    /// May be absent even for a move if the destination member was deleted.
    pub to_member_id: Option<i64>,
    pub told: bool,
    pub stage_id: Option<i64>,
}

const FACT: &str = "SELECT member_id, task_id, kind, heading, at_ms, provider_reset_ms, coverage,
    held_why, why_task_id, to_member_id, moved_by, told, stage_id FROM refusals";

fn refusal_row(row: &Row<'_>) -> Raw<Refusal> {
    let kind = match row.get::<_, String>(2)?.as_str() {
        "usage" => RefusalKind::Usage,
        "credit" => RefusalKind::Credit,
        other => return Ok(Err(LedgerError::Unknown(other.into()))),
    };
    let coverage = match row.get::<_, String>(6)?.as_str() {
        "held" => match HeldWhy::decode(&row.get::<_, String>(7)?, row.get(8)?) {
            Ok(why) => RefusalCoverage::Held(why),
            Err(error) => return Ok(Err(error)),
        },
        "moving" => RefusalCoverage::Moving,
        "blocked" => RefusalCoverage::Blocked,
        "moved" => RefusalCoverage::Moved(Party::from_stored(row.get(10)?)),
        "swapped" => RefusalCoverage::Swapped,
        other => return Ok(Err(LedgerError::Unknown(other.into()))),
    };
    Ok(Ok(Refusal {
        member_id: row.get(0)?,
        task_id: row.get(1)?,
        kind,
        heading: row.get(3)?,
        at_ms: from_ms(row.get(4)?),
        provider_reset_ms: row.get::<_, Option<i64>>(5)?.map(from_ms),
        coverage,
        to_member_id: row.get(9)?,
        told: row.get(11)?,
        stage_id: row.get(12)?,
    }))
}

impl Ledger {
    /// Insert once. For a new attempt end the previous fact explicitly under atomic().
    /// A staged move must already own its matching stage in that transaction.
    pub fn refusal_record(&self, fact: &Refusal) -> Result<(), LedgerError> {
        let kind = match fact.kind {
            RefusalKind::Usage => "usage",
            RefusalKind::Credit => "credit",
        };
        let (coverage, why) = match fact.coverage {
            RefusalCoverage::Held(why) => ("held", Some(why)),
            RefusalCoverage::Moving => ("moving", None),
            RefusalCoverage::Blocked => ("blocked", None),
            RefusalCoverage::Swapped => ("swapped", None),
            RefusalCoverage::Moved(_) => return Err(LedgerError::StaleHandoff),
        };
        let why_task = match why {
            Some(HeldWhy::BackupBusy(id)) => Some(id),
            _ => None,
        };
        let changed = self.conn().execute(
            "INSERT INTO refusals (member_id, task_id, kind, heading, at_ms, provider_reset_ms,
                coverage, held_why, why_task_id, to_member_id, told, stage_id)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12
             WHERE (?12 IS NULL AND ?7 != 'moving' AND (?2 IS NULL OR ?7 = 'held'))
               OR (?7 = 'moving' AND EXISTS (SELECT 1 FROM pending_handoffs
                 WHERE stage_id = ?12 AND task_id = ?2 AND from_member = ?1 AND to_member = ?10
                   AND guarded AND NOT blocked AND NOT after_turn))",
            params![
                fact.member_id,
                fact.task_id,
                kind,
                fact.heading,
                ms(fact.at_ms),
                fact.provider_reset_ms.map(ms),
                coverage,
                why.map(HeldWhy::code),
                why_task,
                fact.to_member_id,
                fact.told,
                fact.stage_id
            ],
        )?;
        if changed != 1 {
            return Err(LedgerError::StaleHandoff);
        }
        Ok(())
    }

    pub fn refusal(&self, member: i64, task: Option<i64>) -> Result<Option<Refusal>, LedgerError> {
        self.one(&format!("{FACT} WHERE member_id = ?1 AND task_id IS ?2"), params![member, task], refusal_row)
    }

    pub fn member_refusals(&self, member: i64) -> Result<Vec<Refusal>, LedgerError> {
        self.many(&format!("{FACT} WHERE member_id = ?1 ORDER BY at_ms DESC, task_id"), [member], refusal_row)
    }

    /// Prefer the current assignee's own attempt over the origin of its assignment.
    pub fn task_refusal(&self, task: i64) -> Result<Option<Refusal>, LedgerError> {
        self.one(
            &format!(
                "{FACT}, (SELECT assignee FROM tasks WHERE id = ?1) AS t
                WHERE task_id = ?1 AND (member_id = t.assignee
                OR (coverage = 'moved' AND to_member_id = t.assignee))
                ORDER BY member_id = t.assignee DESC, at_ms DESC LIMIT 1"
            ),
            [task],
            refusal_row,
        )
    }

    pub fn task_held(&self, task: i64) -> Result<bool, LedgerError> {
        Ok(self
            .task_refusal(task)?
            .is_some_and(|fact| matches!(fact.coverage, RefusalCoverage::Held(_) | RefusalCoverage::Blocked)))
    }

    /// Call in the transaction writing the standing seat's one note.
    pub fn refusal_mark_told(&self, member: i64) -> Result<bool, LedgerError> {
        Ok(self
            .conn()
            .execute("UPDATE refusals SET told = 1 WHERE member_id = ?1 AND task_id IS NULL AND told = 0", [member])?
            == 1)
    }

    /// End one member's attempt, e.g. a successful restart. Resolve any stage first.
    pub fn refusal_end(&self, member: i64, task: Option<i64>) -> Result<(), LedgerError> {
        self.exec(
            "DELETE FROM refusals WHERE member_id = ?1 AND task_id IS ?2
             AND NOT EXISTS (SELECT 1 FROM pending_handoffs WHERE task_id = ?2 AND from_member = ?1)",
            params![member, task],
        )
    }

    /// Acceptance, cancellation or reassignment onward ends the origin too.
    pub fn task_refusals_end(&self, task: i64) -> Result<(), LedgerError> {
        self.exec(
            "DELETE FROM refusals WHERE task_id = ?1 AND NOT EXISTS (SELECT 1 FROM pending_handoffs WHERE task_id = ?1)",
            [task],
        )
    }
}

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
