//! Message rows and read-receipt queries in the board store (`ARCH-25`).

use rusqlite::{params, OptionalExtension};

use crate::schema::{kind_text, message_row, ms, CLOSED_WITH_ITS_TASK, HISTORY_MESSAGE_COLS, MESSAGE_COLS};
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
                  created_at_ms, subject_member_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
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
            ms(now_ms),
            new.subject_member_id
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
            revision: 0,
            subject_member_id: new.subject_member_id,
        })
    }

    pub fn message(&self, id: i64) -> Result<Option<Message>, LedgerError> {
        self.one(&format!("SELECT {MESSAGE_COLS} FROM messages WHERE id = ?1"), [id], message_row)
    }

    /// One message as its history reads it: about its task even once the task is deleted
    /// (`archived_task_id`). For showing it, never for delivering, reading or answering it.
    pub fn history_message(&self, id: i64) -> Result<Option<Message>, LedgerError> {
        self.one(&format!("SELECT {HISTORY_MESSAGE_COLS} FROM messages WHERE id = ?1"), [id], message_row)
    }

    /// Writes down that somebody was told a message did not get to its member, or that it
    /// did after all.
    pub fn message_set_said_unreached(&self, id: i64, said: bool) -> Result<(), LedgerError> {
        self.exec("UPDATE messages SET said_unreached = ?2 WHERE id = ?1", params![id, i64::from(said)])
    }

    /// The team's notes about `message`'s task that its member read at the very time it read
    /// `message`, and that came before it, oldest first: a read marks all it brings at one time.
    pub fn notes_read_with(&self, message: &Message) -> Result<Vec<Message>, LedgerError> {
        let (Party::Member(reader), Some(task), Some(read_at)) = (message.to, message.task_id, message.read_at_ms)
        else {
            return Ok(Vec::new());
        };
        self.many(
            &format!(
                "SELECT {MESSAGE_COLS} FROM messages
                 WHERE to_member = ?1 AND read_at_ms = ?2 AND task_id = ?3 AND id < ?4 AND kind = ?5
                   AND from_member IS NOT NULL AND withheld = 0
                 ORDER BY id"
            ),
            params![reader, ms(read_at), task, message.id, kind_text(cf_proto::MessageKind::Note)],
            message_row,
        )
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

    /// The questions put about `task_id` that nobody has answered yet, oldest first.
    pub fn unanswered_questions_on_task(&self, task_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!(
                "SELECT {MESSAGE_COLS} FROM messages AS q
                 WHERE q.task_id = ?1 AND q.kind = 'question'
                   AND NOT EXISTS (SELECT 1 FROM messages AS a WHERE a.reply_to = q.id AND a.kind = 'answer')
                 ORDER BY q.id"
            ),
            [task_id],
            message_row,
        )
    }

    /// The questions put to a member that nobody has answered yet (whether already read or not),
    /// oldest first; none closed with its deleted task (`T-378`).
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

    /// Whether a question was closed with its task, deleted since: it is answered no more
    /// (`T-378`, [`Ledger::task_delete`]).
    pub fn question_closed(&self, id: i64) -> Result<bool, LedgerError> {
        Ok(self
            .one("SELECT withheld = ?2 FROM messages WHERE id = ?1", params![id, CLOSED_WITH_ITS_TASK], |row| {
                Ok(Ok(row.get::<_, bool>(0)?))
            })?
            .unwrap_or(false))
    }

    /// Whether anybody answered a question.
    pub fn question_answered(&self, id: i64) -> Result<bool, LedgerError> {
        Ok(self
            .one("SELECT EXISTS (SELECT 1 FROM messages WHERE reply_to = ?1 AND kind = 'answer')", [id], |row| {
                Ok(Ok(row.get::<_, bool>(0)?))
            })?
            .unwrap_or(false))
    }

    /// Everything any member was told to do about a task, oldest first: for each member, the
    /// task as given to it, then each note that sent it back (see [`Ledger::instructions`]).
    pub fn task_instructions(&self, task_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!(
                "SELECT {MESSAGE_COLS} FROM messages
                 WHERE task_id = ?1 AND kind = 'task' AND to_member IS NOT NULL AND withheld = 0
                 ORDER BY id"
            ),
            [task_id],
            message_row,
        )
    }

    /// Every message of a project, to anyone, oldest first.
    pub fn messages_of(&self, project_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!("SELECT {MESSAGE_COLS} FROM messages WHERE project_id = ?1 ORDER BY id"),
            [project_id],
            message_row,
        )
    }

    /// Every message about a task on the board, to anyone, oldest first.
    pub fn task_messages(&self, task_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!("SELECT {MESSAGE_COLS} FROM messages WHERE task_id = ?1 ORDER BY id"),
            [task_id],
            message_row,
        )
    }

    /// Every message of a project, to anyone, oldest first, as its history reads them (see
    /// [`Ledger::history_message`]).
    pub fn history_of(&self, project_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!("SELECT {HISTORY_MESSAGE_COLS} FROM messages WHERE project_id = ?1 ORDER BY id"),
            [project_id],
            message_row,
        )
    }

    /// One page of a project's messages as its history reads them (see
    /// [`Ledger::history_message`]), newest first: optionally only those about `task_id`,
    /// deleted since or not, and only those older than `before_id` (exclusive). The caller
    /// reverses the visible page to oldest-first.
    pub fn history_page(
        &self,
        project_id: i64,
        task_id: Option<i64>,
        before_id: Option<i64>,
        limit: usize,
    ) -> Result<Vec<Message>, LedgerError> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        // A query of its own for each, so that each is read by its index: a page by task by
        // `messages_of_project_task`, written as that index has it.
        match (task_id, before_id) {
            (None, None) => self.many(
                &format!("SELECT {HISTORY_MESSAGE_COLS} FROM messages WHERE project_id = ?1 ORDER BY id DESC LIMIT ?2"),
                params![project_id, limit],
                message_row,
            ),
            (Some(task_id), None) => self.many(
                &format!(
                    "SELECT {HISTORY_MESSAGE_COLS} FROM messages \
                     WHERE project_id = ?1 AND coalesce(task_id, archived_task_id) = ?2 ORDER BY id DESC LIMIT ?3"
                ),
                params![project_id, task_id, limit],
                message_row,
            ),
            (None, Some(before_id)) => self.many(
                &format!(
                    "SELECT {HISTORY_MESSAGE_COLS} FROM messages WHERE project_id = ?1 AND id < ?2 \
                     ORDER BY id DESC LIMIT ?3"
                ),
                params![project_id, before_id, limit],
                message_row,
            ),
            (Some(task_id), Some(before_id)) => self.many(
                &format!(
                    "SELECT {HISTORY_MESSAGE_COLS} FROM messages \
                     WHERE project_id = ?1 AND coalesce(task_id, archived_task_id) = ?2 AND id < ?3 \
                     ORDER BY id DESC LIMIT ?4"
                ),
                params![project_id, task_id, before_id, limit],
                message_row,
            ),
        }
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

    /// Count of unread messages addressed to the person in a project, without loading bodies.
    /// Uses the exact same predicate as [`Ledger::unread_for_person`].
    pub fn unread_for_person_count(&self, project_id: i64) -> Result<usize, LedgerError> {
        let count: i64 = self
            .conn()
            .prepare_cached(
                "SELECT COUNT(*) FROM messages
                 WHERE project_id = ?1 AND to_member IS NULL AND read_at_ms IS NULL",
            )?
            .query_row([project_id], |row| row.get(0))?;
        Ok(usize::try_from(count).unwrap_or(0))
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

    /// A member's hand-overs of a Switch not yet read: replaced by the one a later Switch writes, kept,
    /// and never brought. A Switch's names its member. A fork's names none, and still holds after one.
    pub fn handovers_supersede(&self, member_id: i64) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE messages SET withheld = 1
             WHERE to_member = ?1 AND kind = 'handover' AND subject_member_id IS NOT NULL
                 AND read_at_ms IS NULL AND withheld = 0",
            [member_id],
        )
    }

    /// A message read in a turn that was cut off, brought again to whoever comes after.
    pub fn mark_unread(&self, id: i64) -> Result<(), LedgerError> {
        self.exec("UPDATE messages SET read_at_ms = NULL WHERE id = ?1", [id])
    }

    /// Sets `withheld` (0 = delivered, 1 = replaced, 2 = declined, 3 = pending approval) on one
    /// message. A question closed with its deleted task (4) is [`Ledger::task_delete`]'s alone.
    pub fn message_set_withheld(&self, id: i64, withheld: Option<cf_proto::Withheld>) -> Result<(), LedgerError> {
        let code: i64 = match withheld {
            None => 0,
            Some(cf_proto::Withheld::Replaced) => 1,
            Some(cf_proto::Withheld::Declined) => 2,
            Some(cf_proto::Withheld::Pending) => 3,
        };
        self.exec("UPDATE messages SET withheld = ?2 WHERE id = ?1", params![id, code])
    }

    /// Board-authored notes about this standing seat during its current interruption.
    /// Include read notes so an update preserves the receipt.
    pub fn seat_notes_since(&self, member: i64, since: u64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!(
                "SELECT {MESSAGE_COLS} FROM messages
                WHERE subject_member_id = ?1 AND created_at_ms >= ?2 AND from_board = 1
                  AND kind = ?3 AND task_id IS NULL ORDER BY id DESC"
            ),
            params![member, ms(since), kind_text(cf_proto::MessageKind::Note)],
            message_row,
        )
    }

    /// Rewrites a message's body: a task's, told more before its member reads it.
    pub fn message_set_body(&self, id: i64, body: &str) -> Result<(), LedgerError> {
        self.exec("UPDATE messages SET body = ?2 WHERE id = ?1", params![id, body])
    }

    /// Updates a pending message's body and releases it for delivery (`withheld = 0`), only as
    /// of `revision`, the one the person reviewed (`T-606`). Whether it was released. Released
    /// unread: nobody read a draft that waited, though a store may have marked one read with
    /// the task it was about, before such a draft was left to wait (`T-666`).
    pub fn message_approve(&self, id: i64, body: Option<&str>, revision: u32) -> Result<bool, LedgerError> {
        let changed = self
            .conn()
            .prepare_cached(
                "UPDATE messages SET body = coalesce(?2, body), withheld = 0, read_at_ms = NULL
             WHERE id = ?1 AND withheld = 3 AND revision = ?3",
            )?
            .execute(params![id, body, revision])?;
        Ok(changed == 1)
    }

    /// Writes a Counsel's draft still waiting for the person's approval again, in place: the same
    /// message, its revision one more (`T-606`). Only a draft of `project_id` from `from_member`
    /// to `to_member` that still waits. Its new revision, or `None` when nothing was written.
    pub fn message_revise(
        &self,
        id: i64,
        project_id: i64,
        from_member: i64,
        to_member: i64,
        body: &str,
    ) -> Result<Option<u32>, LedgerError> {
        let revised = self
            .conn()
            .prepare_cached(
                "UPDATE messages SET body = ?5, revision = revision + 1
                 WHERE id = ?1 AND project_id = ?2 AND from_member = ?3 AND to_member = ?4 AND withheld = 3
                 RETURNING revision",
            )?
            .query_row(params![id, project_id, from_member, to_member, body], |row| row.get::<_, i64>(0))
            .optional()?;
        Ok(revised.map(|revision| u32::try_from(revision).unwrap_or(u32::MAX)))
    }

    /// Declines all still-pending draft messages authored by `member_id` (used when removing Counsel).
    pub fn pending_messages_decline_from(&self, member_id: i64) -> Result<(), LedgerError> {
        self.exec("UPDATE messages SET withheld = 2 WHERE from_member = ?1 AND withheld = 3", [member_id])
    }

    /// Every draft message awaiting the person's approval in `project_id`, oldest first.
    pub fn pending_approvals(&self, project_id: i64) -> Result<Vec<Message>, LedgerError> {
        self.many(
            &format!(
                "SELECT {MESSAGE_COLS} FROM messages
                 WHERE project_id = ?1 AND withheld = 3 ORDER BY id"
            ),
            [project_id],
            message_row,
        )
    }

    /// Count of draft messages awaiting the person's approval in `project_id`, without loading
    /// bodies. Uses the exact same predicate as [`Ledger::pending_approvals`].
    pub fn pending_approvals_count(&self, project_id: i64) -> Result<usize, LedgerError> {
        let count: i64 = self
            .conn()
            .prepare_cached(
                "SELECT COUNT(*) FROM messages
                 WHERE project_id = ?1 AND withheld = 3",
            )?
            .query_row([project_id], |row| row.get(0))?;
        Ok(usize::try_from(count).unwrap_or(0))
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

    /// Marks every unread question about a task to any team member read, as of `now_ms`: the
    /// task is finished, and its asker is done with it (`T-378`). What waits for the
    /// person is left as it is: it is shown to the person once ([`Ledger::unread_for_person`]).
    pub fn mark_task_questions_read_by_members(&self, task_id: i64, now_ms: u64) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE messages SET read_at_ms = ?2
             WHERE task_id = ?1 AND kind = 'question' AND to_member IS NOT NULL AND read_at_ms IS NULL",
            params![task_id, ms(now_ms)],
        )
    }

    /// Marks every unread message about a task to any team member read, as of `now_ms`: a
    /// cancelled task's notes, questions and results are over for whoever they wait for. What
    /// waits for the person is left as it is, and so is a Counsel's draft still waiting for the
    /// person's approval: it is the person's to send or decline (`T-666`).
    pub fn mark_task_messages_read_by_members(&self, task_id: i64, now_ms: u64) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE messages SET read_at_ms = ?2
             WHERE task_id = ?1 AND to_member IS NOT NULL AND read_at_ms IS NULL AND withheld != 3",
            params![task_id, ms(now_ms)],
        )
    }
}
