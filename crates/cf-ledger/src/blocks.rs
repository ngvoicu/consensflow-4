//! A member's usage or credit block, the work it holds, its one retry opportunity
//! (`member_blocks`, `member_block_tasks`), and the provenance of refused work moved on
//! (`refusal_provenance`).
//!
//! A refusal of a member's own run, as its harness's record confirms it, blocks that member until
//! an attempt the person allowed is seen to succeed: no time, message, reconnect, new work or
//! transfer ends it. Every change of its retry moves its version on, so a caller acts only on what
//! it last read ([`RetryKey`]), and of claims on one key one wins. An attempt is bound to the host
//! generation that claimed it and to the work it was for: a host's own open lets go of every
//! earlier attempt, and work that leaves its member's hand takes its attempt with it. The store's
//! own triggers keep the work and the retry current in the very change that moves the work or the
//! member's runs. What may be retried when (a paused spec, an archived project, a stopped member,
//! a stop not proven) is the engine's and the host's, checked in the same [`Ledger::atomic`] as
//! the claim.

use rusqlite::{params, Row};

use crate::schema::{from_ms, ms, Raw};
use crate::{Ledger, LedgerError, Party};

/// What a provider refused a run for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalKind {
    Usage,
    Credit,
}

impl RefusalKind {
    fn code(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::Credit => "credit",
        }
    }

    fn decode(code: &str) -> Result<Self, LedgerError> {
        match code {
            "usage" => Ok(Self::Usage),
            "credit" => Ok(Self::Credit),
            other => Err(LedgerError::Unknown(format!("refusal kind {other:?}"))),
        }
    }
}

/// A refusal as the harness's record confirmed it: what for, its heading, when, and the reset its
/// provider stated (none where it stated none: never guessed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockEvidence<'a> {
    pub kind: RefusalKind,
    pub heading: &'a str,
    pub at_ms: u64,
    pub provider_reset_ms: Option<u64>,
}

/// Where a scheduled retry's time comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetrySource {
    /// One attempt authorized by the project setting.
    Automatic,
    /// The reset its provider stated, as recorded on the block.
    Provider,
    /// A time the person chose.
    Owner,
}

/// A block's one retry opportunity: when it is due, and where that time comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetrySchedule {
    pub at_ms: u64,
    pub source: RetrySource,
}

/// When a retry is to be scheduled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryWhen {
    /// At the reset the block's provider stated: refused where it stated none.
    ProviderReset,
    /// At a time the person chose.
    At(u64),
}

/// What claimed the member's single recovery attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryTrigger {
    Manual,
    Scheduled,
    /// An explicit access check for a task-taking member with no work to retry.
    VerifyAccess,
}

impl RetryTrigger {
    fn code(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Scheduled => "scheduled",
            Self::VerifyAccess => "verify_access",
        }
    }

    fn decode(code: &str) -> Result<Self, LedgerError> {
        match code {
            "manual" => Ok(Self::Manual),
            "scheduled" => Ok(Self::Scheduled),
            "verify_access" => Ok(Self::VerifyAccess),
            other => Err(LedgerError::Unknown(format!("retry trigger {other:?}"))),
        }
    }
}

/// A block's retry as a caller read it: every change of it is refused unless it is still this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryKey {
    pub member_id: i64,
    pub incident: i64,
    pub version: i64,
}

/// The one attempt on a block, bound to its version and host generation. A standing
/// seat's own run and a fresh access check have no task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryAttempt {
    pub member_id: i64,
    pub incident: i64,
    pub version: i64,
    pub task_id: Option<i64>,
    pub host_open: i64,
    pub claimed_at_ms: u64,
    pub trigger: RetryTrigger,
}

/// A task an incident holds: when its member's run on it was refused, and the member a move of it
/// was asked to and not made, where one was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockedTask {
    pub task_id: i64,
    pub interrupted_at_ms: u64,
    pub not_moved_to: Option<i64>,
}

/// A member's current usage or credit block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberBlock {
    pub incident: i64,
    pub member_id: i64,
    pub project_id: i64,
    /// The latest refusal of the incident: what for, its heading, when, and the stated reset.
    pub kind: RefusalKind,
    pub heading: String,
    pub at_ms: u64,
    pub provider_reset_ms: Option<u64>,
    /// When the incident's first refusal was.
    pub blocked_at_ms: u64,
    /// The work its retry is for: the earliest it holds that is in hand and not reported done.
    /// None for a standing seat's own run, or where it holds no such work.
    pub task_id: Option<i64>,
    /// Every task it holds, still its member's and in hand, the earliest interrupted first.
    pub tasks: Vec<BlockedTask>,
    /// Its one notice was written.
    pub told: bool,
    pub version: i64,
    pub scheduled: Option<RetrySchedule>,
    pub attempt: Option<RetryAttempt>,
}

impl MemberBlock {
    /// Its retry as read now.
    pub fn key(&self) -> RetryKey {
        RetryKey { member_id: self.member_id, incident: self.incident, version: self.version }
    }
}

/// What became of a refused attempt's work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// Its task was moved to another member.
    Moved,
    /// Its seat's runs were exchanged with its backup's (before layout 47).
    Swapped,
}

/// A refused attempt whose work was moved on: kept for where the work came from, whatever became
/// of the refused member since. Never a block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusalProvenance {
    pub id: i64,
    /// The member whose attempt was refused.
    pub member_id: i64,
    /// The task moved; none for a seat's exchange.
    pub task_id: Option<i64>,
    pub kind: RefusalKind,
    pub heading: String,
    pub at_ms: u64,
    pub provider_reset_ms: Option<u64>,
    pub resolution: Resolution,
    /// Who it went to, while that member's row is there.
    pub to_member_id: Option<i64>,
    /// Who moved it. [`Party::Board`] also covers historical moves whose requester was removed.
    pub by: Party,
    /// When it was moved; none where no build wrote it down.
    pub resolved_at_ms: Option<u64>,
}

const BLOCK: &str = "SELECT b.incident, b.member_id, m.project_id, b.kind, b.heading, b.at_ms, b.provider_reset_ms,
    b.blocked_at_ms, b.target_task_id, b.told, b.version, b.retry_at_ms, b.retry_source, b.attempt_version,
    b.attempt_task_id, b.attempt_host_open, b.attempt_at_ms, b.attempt_trigger
    FROM member_blocks AS b JOIN members AS m ON m.id = b.member_id";

const BLOCKED_TASK: &str = "SELECT x.incident, x.task_id, x.interrupted_at_ms, x.not_moved_to
    FROM member_block_tasks AS x JOIN member_blocks AS b ON b.incident = x.incident
    JOIN members AS m ON m.id = b.member_id";

const PROVENANCE: &str = "SELECT p.id, p.member_id, p.task_id, p.kind, p.heading, p.at_ms, p.provider_reset_ms,
    p.resolution, p.to_member_id, p.moved_by, p.resolved_at_ms
    FROM refusal_provenance AS p JOIN members AS m ON m.id = p.member_id";

/// The attempt fields a failure, a success or a reopen clear.
const NO_ATTEMPT: &str = "attempt_version = NULL, attempt_task_id = NULL, attempt_host_open = NULL,
    attempt_at_ms = NULL, attempt_trigger = NULL";

/// The work a block's retry is for: of the work it holds, the earliest interrupted (then the lowest
/// task id) that is in hand and not reported done. As the store's own triggers compute it.
macro_rules! earliest_eligible {
    () => {
        "(SELECT x.task_id FROM member_block_tasks AS x JOIN tasks AS t ON t.id = x.task_id
          WHERE x.incident = member_blocks.incident AND t.state IN ('queued', 'working', 'waiting')
          ORDER BY x.interrupted_at_ms, x.task_id LIMIT 1)"
    };
}

/// A block's newer evidence (`?2` kind, `?3` heading, `?4` at, `?5` reset), taken where it is no
/// older than what it holds; its start is its earliest refusal's.
const NEWER_EVIDENCE: &str = "kind = CASE WHEN ?4 >= at_ms THEN ?2 ELSE kind END,
    heading = CASE WHEN ?4 >= at_ms THEN ?3 ELSE heading END,
    provider_reset_ms = CASE WHEN ?4 >= at_ms THEN ?5 ELSE provider_reset_ms END,
    at_ms = MAX(at_ms, ?4), blocked_at_ms = MIN(blocked_at_ms, ?4)";

fn block_row(row: &Row<'_>) -> Raw<MemberBlock> {
    let (incident, member_id): (i64, i64) = (row.get(0)?, row.get(1)?);
    let kind = match RefusalKind::decode(&row.get::<_, String>(3)?) {
        Ok(kind) => kind,
        Err(e) => return Ok(Err(e)),
    };
    let scheduled = match (row.get::<_, Option<i64>>(11)?, row.get::<_, Option<String>>(12)?.as_deref()) {
        (Some(at), Some("automatic")) => Some(RetrySchedule { at_ms: from_ms(at), source: RetrySource::Automatic }),
        (Some(at), Some("provider")) => Some(RetrySchedule { at_ms: from_ms(at), source: RetrySource::Provider }),
        (Some(at), Some("owner")) => Some(RetrySchedule { at_ms: from_ms(at), source: RetrySource::Owner }),
        (None, None) => None,
        (_, other) => return Ok(Err(LedgerError::Unknown(format!("retry source {other:?}")))),
    };
    let attempt = match (row.get::<_, Option<i64>>(13)?, row.get::<_, Option<String>>(17)?.as_deref()) {
        (None, None) => None,
        (Some(version), Some(trigger)) => Some(RetryAttempt {
            member_id,
            incident,
            version,
            task_id: row.get(14)?,
            host_open: row.get(15)?,
            claimed_at_ms: from_ms(row.get(16)?),
            trigger: match RetryTrigger::decode(trigger) {
                Ok(trigger) => trigger,
                Err(e) => return Ok(Err(e)),
            },
        }),
        (_, other) => return Ok(Err(LedgerError::Unknown(format!("retry trigger {other:?}")))),
    };
    Ok(Ok(MemberBlock {
        incident,
        member_id,
        project_id: row.get(2)?,
        kind,
        heading: row.get(4)?,
        at_ms: from_ms(row.get(5)?),
        provider_reset_ms: row.get::<_, Option<i64>>(6)?.map(from_ms),
        blocked_at_ms: from_ms(row.get(7)?),
        task_id: row.get(8)?,
        tasks: Vec::new(),
        told: row.get(9)?,
        version: row.get(10)?,
        scheduled,
        attempt,
    }))
}

fn blocked_task_row(row: &Row<'_>) -> Raw<(i64, BlockedTask)> {
    Ok(Ok((
        row.get(0)?,
        BlockedTask { task_id: row.get(1)?, interrupted_at_ms: from_ms(row.get(2)?), not_moved_to: row.get(3)? },
    )))
}

fn provenance_row(row: &Row<'_>) -> Raw<RefusalProvenance> {
    let kind = match RefusalKind::decode(&row.get::<_, String>(3)?) {
        Ok(kind) => kind,
        Err(e) => return Ok(Err(e)),
    };
    let resolution = match row.get::<_, String>(7)?.as_str() {
        "moved" => Resolution::Moved,
        "swapped" => Resolution::Swapped,
        other => return Ok(Err(LedgerError::Unknown(format!("refusal resolution {other:?}")))),
    };
    Ok(Ok(RefusalProvenance {
        id: row.get(0)?,
        member_id: row.get(1)?,
        task_id: row.get(2)?,
        kind,
        heading: row.get(4)?,
        at_ms: from_ms(row.get(5)?),
        provider_reset_ms: row.get::<_, Option<i64>>(6)?.map(from_ms),
        resolution,
        to_member_id: row.get(8)?,
        by: Party::from_stored(row.get(9)?),
        resolved_at_ms: row.get::<_, Option<i64>>(10)?.map(from_ms),
    }))
}

impl Ledger {
    /// A confirmed usage or credit refusal of `member_id`'s run on `task_id` (none for a standing
    /// seat's own): its block begins a new incident, or the current one takes it, whatever order
    /// refusals are written in: its latest evidence, its earliest start. The task becomes the
    /// incident's while it is the member's and in hand, as of its earliest refusal. When that
    /// changes the work the retry is for, its schedule is withdrawn and keys read before are stale.
    /// Nothing is scheduled. Whether it began an incident. A member that is not on the team, or a
    /// host whose store another host has since opened, blocks nobody: [`LedgerError::StaleBlock`].
    pub fn member_block_record(
        &self,
        member_id: i64,
        task_id: Option<i64>,
        evidence: &BlockEvidence<'_>,
    ) -> Result<(MemberBlock, bool), LedgerError> {
        self.atomic(|| {
            self.fenced()?;
            let began = self.member_block(member_id)?.is_none();
            let changed = self.conn().execute(
                &format!(
                    "INSERT INTO member_blocks (member_id, kind, heading, blocked_at_ms, at_ms, provider_reset_ms)
                     SELECT ?1, ?2, ?3, ?4, ?4, ?5 WHERE EXISTS (SELECT 1 FROM members WHERE id = ?1 AND left_at_ms IS NULL)
                     ON CONFLICT (member_id) DO UPDATE SET {NEWER_EVIDENCE}"
                ),
                params![
                    member_id,
                    evidence.kind.code(),
                    evidence.heading,
                    ms(evidence.at_ms),
                    evidence.provider_reset_ms.map(ms)
                ],
            )?;
            if changed != 1 {
                return Err(LedgerError::StaleBlock);
            }
            if let Some(task_id) = task_id {
                self.exec(
                    "INSERT INTO member_block_tasks (incident, task_id, interrupted_at_ms)
                     SELECT b.incident, t.id, ?3 FROM member_blocks AS b JOIN tasks AS t ON t.assignee = b.member_id
                     WHERE b.member_id = ?1 AND t.id = ?2 AND t.state IN ('queued', 'working', 'waiting', 'done')
                     ON CONFLICT (incident, task_id) DO UPDATE
                        SET interrupted_at_ms = MIN(interrupted_at_ms, excluded.interrupted_at_ms)",
                    params![member_id, task_id, ms(evidence.at_ms)],
                )?;
                self.exec(
                    concat!(
                        "UPDATE member_blocks SET retry_at_ms = NULL, retry_source = NULL, version = version + ?2,
                             target_task_id = ",
                        earliest_eligible!(),
                        " WHERE member_id = ?1 AND target_task_id IS NOT ",
                        earliest_eligible!()
                    ),
                    params![member_id, i64::from(!began)],
                )?;
            }
            let block = self.member_block(member_id)?.ok_or(LedgerError::StaleBlock)?;
            Ok((block, began))
        })
    }

    /// Record a refused run under the project's recovery policy. Only the first
    /// observation of an incident can schedule a reset. Replays, cancelled
    /// deadlines and failed attempts cannot create another automatic retry.
    /// Returns whether the project handles recovery automatically.
    pub fn member_refused(
        &self,
        member: &crate::Member,
        task: Option<i64>,
        evidence: &BlockEvidence<'_>,
        now: u64,
    ) -> Result<bool, LedgerError> {
        self.atomic(|| {
            let (block, began) = self.member_block_record(member.id, task, evidence)?;
            let automatic = self.project(member.project_id)?.is_some_and(|p| p.auto_quota_recovery);
            if automatic && began && block.kind == RefusalKind::Usage && (member.standing() || block.task_id.is_some())
            {
                if let Some(at) =
                    evidence.provider_reset_ms.filter(|&at| at > now.max(block.at_ms) && i64::try_from(at).is_ok())
                {
                    self.schedule_retry(block.key(), at, "automatic")?;
                }
            }
            Ok(automatic)
        })
    }

    /// The member's current block, if it is blocked.
    pub fn member_block(&self, member_id: i64) -> Result<Option<MemberBlock>, LedgerError> {
        self.read_snapshot(|| {
            let Some(mut block) = self.one(&format!("{BLOCK} WHERE b.member_id = ?1"), [member_id], block_row)? else {
                return Ok(None);
            };
            block.tasks = self
                .many(
                    &format!("{BLOCKED_TASK} WHERE x.incident = ?1 ORDER BY x.interrupted_at_ms, x.task_id"),
                    [block.incident],
                    blocked_task_row,
                )?
                .into_iter()
                .map(|(_, task)| task)
                .collect();
            Ok(Some(block))
        })
    }

    /// Every current block of a project's members, by member.
    pub fn member_blocks_in_project(&self, project_id: i64) -> Result<Vec<MemberBlock>, LedgerError> {
        self.read_snapshot(|| {
            let blocks =
                self.many(&format!("{BLOCK} WHERE m.project_id = ?1 ORDER BY b.member_id"), [project_id], block_row)?;
            let tasks = self.many(
                &format!("{BLOCKED_TASK} WHERE m.project_id = ?1 ORDER BY x.incident, x.interrupted_at_ms, x.task_id"),
                [project_id],
                blocked_task_row,
            )?;
            Ok(with_tasks(blocks, tasks))
        })
    }

    /// Every block with a retry scheduled, of every project, the earliest due first: what a host
    /// that opens the store wakes for, once each.
    pub fn member_retries_scheduled(&self) -> Result<Vec<MemberBlock>, LedgerError> {
        self.read_snapshot(|| {
            let blocks = self.many(
                &format!("{BLOCK} WHERE b.retry_at_ms IS NOT NULL ORDER BY b.retry_at_ms, b.incident"),
                [],
                block_row,
            )?;
            let tasks = self.many(
                &format!(
                    "{BLOCKED_TASK} WHERE b.retry_at_ms IS NOT NULL ORDER BY x.incident, x.interrupted_at_ms, x.task_id"
                ),
                [],
                blocked_task_row,
            )?;
            Ok(with_tasks(blocks, tasks))
        })
    }

    /// Writes down that the incident's one notice was written: whether it was not yet. Call it in
    /// the change that writes the notice.
    pub fn member_block_mark_told(&self, member_id: i64, incident: i64) -> Result<bool, LedgerError> {
        self.atomic(|| {
            self.fenced()?;
            Ok(self.conn().execute(
                "UPDATE member_blocks SET told = 1 WHERE member_id = ?1 AND incident = ?2 AND told = 0",
                params![member_id, incident],
            )? == 1)
        })
    }

    /// Disabling automatic recovery withdraws only unclaimed automatic attempts.
    /// Owner schedules, including ones set explicitly for a provider reset, stand.
    pub fn project_auto_quota_recovery(&self, project: i64, enabled: bool) -> Result<(), LedgerError> {
        self.atomic(|| {
            self.fenced()?;
            self.exec("UPDATE projects SET auto_quota_recovery = ?2 WHERE id = ?1", params![project, enabled])?;
            if !enabled {
                self.exec(
                    "UPDATE member_blocks SET retry_at_ms = NULL, retry_source = NULL, version = version + 1
                     WHERE retry_source = 'automatic' AND member_id IN (SELECT id FROM members WHERE project_id = ?1)",
                    [project],
                )?;
            }
            Ok(())
        })
    }

    /// Schedules the block's one retry, or replaces the one scheduled: at its provider's stated
    /// reset ([`LedgerError::ResetUnknown`] where it stated none) or at a time the person chose,
    /// for the work it is for. Refused while an attempt is under way, whenever the block is no
    /// longer as `key` read it, and for a member that takes tasks and holds no work to try again on
    /// ([`LedgerError::NoRetryTarget`]): a deadline is never carried onto work held later. Its new
    /// version.
    pub fn member_retry_schedule(&self, key: RetryKey, when: RetryWhen) -> Result<i64, LedgerError> {
        self.atomic(|| {
            let block = self.retry_current(key)?;
            if block.attempt.is_some() {
                return Err(LedgerError::StaleBlock);
            }
            self.check_retry_target(&block, RetryTrigger::Scheduled)?;
            let (at_ms, source) = match when {
                RetryWhen::ProviderReset => (block.provider_reset_ms.ok_or(LedgerError::ResetUnknown)?, "provider"),
                RetryWhen::At(at_ms) => (at_ms, "owner"),
            };
            self.schedule_retry(key, at_ms, source)
        })
    }

    fn schedule_retry(&self, key: RetryKey, at_ms: u64, source: &str) -> Result<i64, LedgerError> {
        self.retry_version(
            "UPDATE member_blocks SET retry_at_ms = ?3, retry_source = ?4, version = version + 1
             WHERE incident = ?1 AND version = ?2 RETURNING version",
            params![key.incident, key.version, ms(at_ms), source],
        )
    }

    /// Cancels the block's scheduled retry. Its new version.
    pub fn member_retry_cancel(&self, key: RetryKey) -> Result<i64, LedgerError> {
        self.atomic(|| {
            if self.retry_current(key)?.scheduled.is_none() {
                return Err(LedgerError::StaleBlock);
            }
            self.retry_version(
                "UPDATE member_blocks SET retry_at_ms = NULL, retry_source = NULL, version = version + 1
                 WHERE incident = ?1 AND version = ?2 RETURNING version",
                params![key.incident, key.version],
            )
        })
    }

    /// Claims the block's one recovery attempt on this host generation. A manual retry or
    /// due wake consumes the schedule. Only an explicit [`RetryTrigger::VerifyAccess`] can
    /// claim a task-taking member with no retry target, and it can never claim a task.
    pub fn member_retry_claim(
        &self,
        key: RetryKey,
        trigger: RetryTrigger,
        now_ms: u64,
    ) -> Result<RetryAttempt, LedgerError> {
        self.atomic(|| {
            let block = self.retry_current(key)?;
            let due = block.scheduled.is_some_and(|schedule| schedule.at_ms <= now_ms);
            if block.attempt.is_some() || (trigger == RetryTrigger::Scheduled && !due) {
                return Err(LedgerError::StaleBlock);
            }
            self.check_retry_target(&block, trigger)?;
            let version = self.retry_version(
                "UPDATE member_blocks SET version = version + 1, retry_at_ms = NULL, retry_source = NULL,
                     attempt_version = version + 1, attempt_task_id = target_task_id, attempt_host_open = ?3,
                     attempt_at_ms = ?4, attempt_trigger = ?5
                 WHERE incident = ?1 AND version = ?2 RETURNING version",
                params![key.incident, key.version, self.host_open(), ms(now_ms), trigger.code()],
            )?;
            Ok(RetryAttempt {
                member_id: key.member_id,
                incident: key.incident,
                version,
                task_id: block.task_id,
                host_open: self.host_open(),
                claimed_at_ms: now_ms,
                trigger,
            })
        })
    }

    /// The attempt failed: the member stays blocked, with the refusal it met where there was one,
    /// and nothing is scheduled. Another attempt is the person's to ask for. Its new version.
    pub fn member_retry_failed(
        &self,
        attempt: &RetryAttempt,
        evidence: Option<&BlockEvidence<'_>>,
    ) -> Result<i64, LedgerError> {
        self.atomic(|| {
            let version =
                self.finish_attempt(attempt, &format!("UPDATE member_blocks SET {NO_ATTEMPT}, version = version + 1"))?;
            if let Some(evidence) = evidence {
                self.exec(
                    &format!("UPDATE member_blocks SET {NEWER_EVIDENCE} WHERE incident = ?1"),
                    params![
                        attempt.incident,
                        evidence.kind.code(),
                        evidence.heading,
                        ms(evidence.at_ms),
                        evidence.provider_reset_ms.map(ms)
                    ],
                )?;
            }
            Ok(version)
        })
    }

    /// The attempt succeeded: its member's block ends, the one way it ends while the member is on
    /// the team. Only that very attempt of this host's generation, still current.
    pub fn member_block_recovered(&self, attempt: &RetryAttempt) -> Result<(), LedgerError> {
        self.atomic(|| self.finish_attempt(attempt, "DELETE FROM member_blocks").map(|_| ()))
    }

    /// Both outcomes must match the original claim, even when the next retry target changed.
    fn finish_attempt(&self, attempt: &RetryAttempt, change: &str) -> Result<i64, LedgerError> {
        self.fenced()?;
        if attempt.host_open != self.host_open() {
            return Err(LedgerError::StaleBlock);
        }
        self.retry_version(
            &format!(
                "{change} WHERE member_id = ?1 AND incident = ?2 AND attempt_version = ?3
                   AND attempt_host_open = ?4 AND attempt_trigger = ?5 AND attempt_task_id IS ?6
                 RETURNING version"
            ),
            params![
                attempt.member_id,
                attempt.incident,
                attempt.version,
                attempt.host_open,
                attempt.trigger.code(),
                attempt.task_id
            ],
        )
    }

    /// Every provenance of a task's refused work moved on, the earliest first.
    pub fn refusal_provenance_of_task(&self, task_id: i64) -> Result<Vec<RefusalProvenance>, LedgerError> {
        self.many(&format!("{PROVENANCE} WHERE p.task_id = ?1 ORDER BY p.id"), [task_id], provenance_row)
    }

    /// Every provenance of a project's members' refused work, the earliest first.
    pub fn refusal_provenance_in_project(&self, project_id: i64) -> Result<Vec<RefusalProvenance>, LedgerError> {
        self.many(&format!("{PROVENANCE} WHERE m.project_id = ?1 ORDER BY p.id"), [project_id], provenance_row)
    }

    /// In a stage's change: its task moved from `from_member` to `to_member` at `asked_by`'s word.
    /// Where `from_member` is blocked, where the work came from is kept with the incident's latest
    /// evidence. The task leaves the incident with its new assignee (the store's own trigger).
    pub(crate) fn work_moved_on(
        &self,
        task_id: i64,
        from_member: i64,
        to_member: i64,
        asked_by: Party,
        now_ms: u64,
    ) -> Result<(), LedgerError> {
        self.exec(
            "INSERT INTO refusal_provenance (member_id, task_id, kind, heading, at_ms, provider_reset_ms, resolution,
                to_member_id, moved_by, resolved_at_ms)
             SELECT member_id, ?2, kind, heading, at_ms, provider_reset_ms, 'moved', ?3, ?4, ?5
             FROM member_blocks WHERE member_id = ?1",
            params![from_member, task_id, to_member, asked_by.stored(), ms(now_ms)],
        )
    }

    /// In a stage's change: its task's move to `to_member` was not made. Where the task is still its
    /// blocked member's, the incident keeps who it was not moved to.
    pub(crate) fn work_not_moved(&self, task_id: i64, from_member: i64, to_member: i64) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE member_block_tasks SET not_moved_to = ?3
             WHERE task_id = ?2 AND incident = (SELECT incident FROM member_blocks WHERE member_id = ?1)",
            params![from_member, task_id, to_member],
        )
    }

    /// Nothing of a block is written by a host whose store another host has since opened. Call it
    /// within the change it guards: a host's open is a change of its own, so it cannot come between.
    fn fenced(&self) -> Result<(), LedgerError> {
        let generation: i64 = self.conn().query_row("SELECT host_open FROM host_generation", [], |row| row.get(0))?;
        if generation == self.host_open() {
            Ok(())
        } else {
            Err(LedgerError::StaleBlock)
        }
    }

    /// The block as `key` read it, while this host's generation is the store's.
    fn retry_current(&self, key: RetryKey) -> Result<MemberBlock, LedgerError> {
        self.fenced()?;
        self.member_block(key.member_id)?
            .filter(|block| block.incident == key.incident && block.version == key.version)
            .ok_or(LedgerError::StaleBlock)
    }

    fn check_retry_target(&self, block: &MemberBlock, trigger: RetryTrigger) -> Result<(), LedgerError> {
        let member = self.member(block.member_id)?.filter(|member| !member.left).ok_or(LedgerError::StaleBlock)?;
        let unbound = block.task_id.is_none() && member.role.takes_tasks();
        match trigger {
            RetryTrigger::VerifyAccess if !unbound || block.scheduled.is_some() => Err(LedgerError::StaleBlock),
            RetryTrigger::Manual | RetryTrigger::Scheduled if unbound => Err(LedgerError::NoRetryTarget),
            _ => Ok(()),
        }
    }

    /// One change of a block's retry: its new version, or the caller's view is stale.
    fn retry_version(&self, sql: &str, args: impl rusqlite::Params) -> Result<i64, LedgerError> {
        self.one(sql, args, |row| row.get(0).map(Ok))?.ok_or(LedgerError::StaleBlock)
    }
}

/// Each block with the tasks it holds, from rows ordered by incident.
fn with_tasks(mut blocks: Vec<MemberBlock>, tasks: Vec<(i64, BlockedTask)>) -> Vec<MemberBlock> {
    for block in &mut blocks {
        block.tasks = tasks.iter().filter(|(incident, _)| *incident == block.incident).map(|(_, task)| *task).collect();
    }
    blocks
}
