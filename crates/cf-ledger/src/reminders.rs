//! The reminders sent to members' terminals whose fate is not known (`CID-05`): at most one for a
//! member and task.

use rusqlite::params;

use crate::schema::{from_ms, ms, NO_TASK};
use crate::{Ledger, LedgerError};

/// A reminder sent for a member and task, and not yet known to have been taken or never sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reminder {
    pub member_id: i64,
    /// The task whose terminal it was sent to; none for the member's own.
    pub task_id: Option<i64>,
    /// The message at the head of the inbox when it was sent: a record, never a key.
    pub head: i64,
    /// The run of the terminal it was sent from.
    pub run_gen: i64,
    /// The conversation it named.
    pub thread: String,
    pub sent_at_ms: u64,
}

/// What [`Ledger::reminder_set`] did.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReminderSet {
    /// None stood: this one is written down, and may be sent.
    Written,
    /// This one stands already, as it was. Nothing was written, and nothing may be sent.
    Standing(Reminder),
}

impl Ledger {
    /// Writes a reminder down before it is sent, unless one stands for its member and task: a
    /// standing one is never replaced.
    pub fn reminder_set(&self, reminder: &Reminder) -> Result<ReminderSet, LedgerError> {
        self.atomic(|| {
            if let Some(standing) = self.reminder_of(reminder.member_id, reminder.task_id)? {
                return Ok(ReminderSet::Standing(standing));
            }
            self.exec(
                "INSERT INTO reminders (member_id, task_id, head, run_gen, thread, sent_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    reminder.member_id,
                    reminder.task_id.unwrap_or(NO_TASK),
                    reminder.head,
                    reminder.run_gen,
                    reminder.thread,
                    ms(reminder.sent_at_ms)
                ],
            )?;
            Ok(ReminderSet::Written)
        })
    }

    /// The reminder that stands for a member's own terminal (`task` is `None`) or for the one it
    /// has for a task.
    pub fn reminder_of(&self, member_id: i64, task: Option<i64>) -> Result<Option<Reminder>, LedgerError> {
        self.one(
            "SELECT head, run_gen, thread, sent_at_ms FROM reminders WHERE member_id = ?1 AND task_id = ?2",
            params![member_id, task.unwrap_or(NO_TASK)],
            |row| {
                Ok(Ok(Reminder {
                    member_id,
                    task_id: task,
                    head: row.get(0)?,
                    run_gen: row.get(1)?,
                    thread: row.get(2)?,
                    sent_at_ms: from_ms(row.get(3)?),
                }))
            },
        )
    }

    /// Forgets the reminder that stands for a member and task: whether one did.
    pub fn reminder_clear(&self, member_id: i64, task: Option<i64>) -> Result<bool, LedgerError> {
        let removed = self
            .conn()
            .prepare_cached("DELETE FROM reminders WHERE member_id = ?1 AND task_id = ?2")?
            .execute(params![member_id, task.unwrap_or(NO_TASK)])?;
        Ok(removed > 0)
    }

    /// Forgets every reminder standing for `member_id`, own terminal and tasks alike.
    #[cfg(test)]
    pub(crate) fn reminder_clear_for_member(&self, member_id: i64) -> Result<(), LedgerError> {
        self.conn().prepare_cached("DELETE FROM reminders WHERE member_id = ?1")?.execute([member_id])?;
        Ok(())
    }

    /// Forgets every reminder standing for `task_id` (any member). No-op for `task_id <= 0`.
    pub fn reminder_clear_for_task(&self, task_id: i64) -> Result<(), LedgerError> {
        if task_id > 0 {
            self.conn().prepare_cached("DELETE FROM reminders WHERE task_id = ?1")?.execute([task_id])?;
        }
        Ok(())
    }
}
