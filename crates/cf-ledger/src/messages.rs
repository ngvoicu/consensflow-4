//! Message rows and read-receipt queries in the board store (`ARCH-25`).

use rusqlite::params;

use crate::schema::{kind_text, message_row, ms, MESSAGE_COLS};
use crate::{Ledger, LedgerError, Message, NewMessage, Party};

impl Ledger {
    pub fn message_add(&self, new: &NewMessage<'_>, now_ms: u64) -> Result<Message, LedgerError> {
        let to_member = match new.to {
            Party::Member(id) => Some(id),
            Party::Person | Party::Board => None,
        };
        let (from_member, from_board) = match new.from {
            Party::Member(id) => (Some(id), 0_i64),
            Party::Board => (None, 1),
            Party::Person => (None, 0),
        };
        let conn = self.conn();
        conn.prepare_cached(
            "INSERT INTO messages
                 (project_id, to_member, from_member, from_board, task_id, kind, body, reply_to,
                  created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?
        .execute(params![
            new.project_id,
            to_member,
            from_member,
            from_board,
            new.task_id,
            kind_text(new.kind),
            new.body,
            new.reply_to,
            ms(now_ms)
        ])?;
        Ok(Message {
            id: conn.last_insert_rowid(),
            project_id: new.project_id,
            to: to_member.map_or(Party::Person, Party::Member),
            from: new.from,
            task_id: new.task_id,
            kind: new.kind,
            body: new.body.to_owned(),
            reply_to: new.reply_to,
            created_at_ms: now_ms,
            read_at_ms: None,
            said_unreached: false,
            withheld: None,
        })
    }

    pub fn message(&self, id: i64) -> Result<Option<Message>, LedgerError> {
        self.one(&format!("SELECT {MESSAGE_COLS} FROM messages WHERE id = ?1"), [id], message_row)
    }

    /// Writes down that somebody was told a message did not get to its member, or that it
    /// did after all.
    pub fn message_set_said_unreached(&self, id: i64, said: bool) -> Result<(), LedgerError> {
        self.exec("UPDATE messages SET said_unreached = ?2 WHERE id = ?1", params![id, i64::from(said)])
    }

    /// What a member has not read, oldest first.
    pub fn unread_for_member(&self, member_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!(
                "SELECT {MESSAGE_COLS} FROM messages
                 WHERE to_member = ?1 AND read_at_ms IS NULL AND withheld = 0 ORDER BY id"
            ),
            [member_id],
            message_row,
        )
    }

    /// Everything a member was told to do about a task, oldest first: the task itself, then
    /// each note that sent it back.
    pub fn instructions(&self, member_id: i64, task_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!(
                "SELECT {MESSAGE_COLS} FROM messages
                 WHERE to_member = ?1 AND task_id = ?2 AND kind = 'task' AND withheld = 0
                 ORDER BY id"
            ),
            params![member_id, task_id],
            message_row,
        )
    }

    /// Every message written to the person in a project, read or not, oldest first.
    pub fn messages_for_person(&self, project_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!("SELECT {MESSAGE_COLS} FROM messages WHERE project_id = ?1 AND to_member IS NULL ORDER BY id"),
            [project_id],
            message_row,
        )
    }

    /// The questions a member put that nobody has answered yet, oldest first.
    pub fn unanswered_questions_from(&self, member_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!(
                "SELECT {MESSAGE_COLS} FROM messages AS q
                 WHERE q.from_member = ?1 AND q.kind = 'question'
                   AND NOT EXISTS (SELECT 1 FROM messages AS a WHERE a.reply_to = q.id AND a.kind = 'answer')
                 ORDER BY q.id"
            ),
            [member_id],
            message_row,
        )
    }

    /// The questions put to a member that nobody has answered yet (whether already read or not),
    /// oldest first (`LEAD-15`).
    pub fn unanswered_questions_to(&self, member_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!(
                "SELECT {MESSAGE_COLS} FROM messages AS q
                 WHERE q.to_member = ?1 AND q.kind = 'question' AND q.withheld = 0
                   AND NOT EXISTS (SELECT 1 FROM messages AS a WHERE a.reply_to = q.id AND a.kind = 'answer')
                 ORDER BY q.id"
            ),
            [member_id],
            message_row,
        )
    }

    /// Reassigns pending inbox messages / unanswered questions to `to_member` and marks them
    /// unread so the inheriting coordinator receives and can answer them (`LEAD-15`).
    pub fn messages_transfer_to(&self, ids: &[i64], to_member: i64) -> Result<(), LedgerError> {
        if ids.is_empty() {
            return Ok(());
        }
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "UPDATE messages SET to_member = ?2, read_at_ms = NULL, said_unreached = 0 WHERE id = ?1",
        )?;
        for &id in ids {
            stmt.execute(params![id, to_member])?;
        }
        Ok(())
    }

    /// Every message of a project, to anyone, oldest first.
    pub fn messages_of(&self, project_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!("SELECT {MESSAGE_COLS} FROM messages WHERE project_id = ?1 ORDER BY id"),
            [project_id],
            message_row,
        )
    }

    /// Every unread message addressed to the person in a project, oldest first.
    pub fn unread_for_person(&self, project_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!(
                "SELECT {MESSAGE_COLS} FROM messages
                 WHERE project_id = ?1 AND to_member IS NULL AND read_at_ms IS NULL ORDER BY id"
            ),
            [project_id],
            message_row,
        )
    }

    /// IDs of questions in a project that already have an answer (`ARCH-24`),
    /// avoiding a full project message scan on every person inbox read.
    pub fn answered_question_ids_for_person(&self, project_id: i64) -> Result<Vec<i64>, LedgerError> {
        self.many(
            "SELECT DISTINCT reply_to FROM messages
             WHERE project_id = ?1 AND kind = 'answer' AND reply_to IS NOT NULL",
            [project_id],
            |row| row.get(0).map(Ok),
        )
    }

    /// Every member that has something it has not read.
    pub fn members_with_unread(&self) -> Result<Vec<i64>, LedgerError> {
        self.many(
            "SELECT DISTINCT to_member FROM messages
             WHERE to_member IS NOT NULL AND read_at_ms IS NULL AND withheld = 0
             ORDER BY to_member",
            [],
            |row| row.get(0).map(Ok),
        )
    }

    /// The newest message a member has not read; `None` when it has read everything.
    pub fn newest_unread(&self, member_id: i64) -> Result<Option<i64>, LedgerError> {
        Ok(self
            .one(
                "SELECT max(id) FROM messages WHERE to_member = ?1 AND read_at_ms IS NULL AND withheld = 0",
                [member_id],
                |row| Ok(Ok(row.get::<_, Option<i64>>(0)?)),
            )?
            .flatten())
    }

    /// A member's hand-overs not yet read: replaced by the one a later Switch writes, kept, and
    /// never brought.
    pub fn handovers_supersede(&self, member_id: i64) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE messages SET withheld = 1 WHERE to_member = ?1 AND kind = 'handover' AND read_at_ms IS NULL AND withheld = 0",
            [member_id],
        )
    }

    /// A message read in a turn that was cut off, brought again to whoever comes after.
    pub fn mark_unread(&self, id: i64) -> Result<(), LedgerError> {
        self.exec("UPDATE messages SET read_at_ms = NULL WHERE id = ?1", [id])
    }

    pub fn mark_read(&self, ids: &[i64], now_ms: u64) -> Result<(), LedgerError> {
        if ids.is_empty() {
            return Ok(());
        }
        self.atomic(|| {
            let conn = self.conn();
            let mut stmt =
                conn.prepare_cached("UPDATE messages SET read_at_ms = ?2 WHERE id = ?1 AND read_at_ms IS NULL")?;
            let now = ms(now_ms);
            for id in ids {
                stmt.execute(params![id, now])?;
            }
            Ok(())
        })
    }

    /// Marks all unread messages belonging to `task_id` for `member_id` as read (used when
    /// cancelling a task so its terminal is never woken for cancelled work, `ARCH-21`).
    pub fn mark_task_messages_read(&self, member_id: i64, task_id: i64, now_ms: u64) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE messages SET read_at_ms = ?3 WHERE to_member = ?1 AND task_id = ?2 AND read_at_ms IS NULL",
            params![member_id, task_id, ms(now_ms)],
        )
    }
}
