//! What is said on the board: messages, questions and their answers, a Counsel's drafts, and the
//! project's log of them all.

use super::*;

impl BoardRuntime {
    /// `Say`, `Ask`, `Answer`, `QuestionDismiss`, `ForYou`, `LogPage`, the calls on a draft and
    /// `CounselCopy`.
    pub(super) fn message_call(
        &self,
        on: &OnProject<'_>,
        call: BoardCall,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        let message = |m| -> Result<BoardReply, BoardError> {
            Ok(BoardReply::Message { message: board.message_view(&m)?, queued_while_working: false })
        };
        match call {
            BoardCall::Say { to, body, task_id } => {
                let tid = task_id.as_deref().map(Self::task_id).transpose()?;
                match board.say_or_tell(caller, project, &to, &body, tid)? {
                    cf_engine::Said::Message(m) => {
                        let queued_while_working = self.recipient_is_working(&m);
                        Ok(BoardReply::Message { message: board.message_view(&m)?, queued_while_working })
                    }
                    cf_engine::Said::Brief(t) => self.task_reply(&t),
                }
            }
            BoardCall::Ask { question, task_id } => {
                let id = task_id.as_deref().map(Self::task_id).transpose()?;
                message(board.ask(caller, id, &question)?)
            }
            BoardCall::Answer { message_id, body } => {
                let id = Self::message_id(&message_id)?;
                let answer = board.answer(caller, project, id, &body)?;
                // A fresh answer to the question of a member whose task is held wakes it as a
                // note does, read as committed (`QM-06`).
                Ok(BoardReply::Message { message: board.message_view(&answer)?, queued_while_working: false })
            }
            BoardCall::QuestionDismiss { message_id } => {
                let id = Self::message_id(&message_id)?;
                message(board.question_dismiss(caller, project, id)?)
            }
            BoardCall::ForYou => {
                let raw = board.for_you(caller, project)?;
                let messages = board.message_views(project.id, &raw)?;
                Ok(BoardReply::ForYou { messages })
            }
            BoardCall::LogPage { .. } => self.log_page(on, call),
            BoardCall::MessageApprove { message_id, body, reviewed } => {
                let id = Self::message_id(&message_id)?;
                let approved = board.message_approve(caller, project, id, body.as_deref(), reviewed)?;
                changes.approved_for = self.recipient_key(&approved);
                message(approved)
            }
            // Still waiting for the person: nothing is brought, so nobody is woken (`T-606`).
            BoardCall::MessageRevise { message_id, body } => {
                let id = Self::message_id(&message_id)?;
                message(board.message_revise(caller, project, id, &body)?)
            }
            BoardCall::MessageDecline { message_id, reason } => {
                let id = Self::message_id(&message_id)?;
                let declined = board.message_decline(caller, project, id, reason.as_deref())?;
                self.wake.notify_one();
                message(declined)
            }
            BoardCall::CounselCopy { to, body, source } => {
                let sent = board.counsel_copy(caller, project, &to, &body, source.as_deref())?;
                let queued_while_working = self.recipient_is_working(&sent);
                Ok(BoardReply::Message { message: board.message_view(&sent)?, queued_while_working })
            }
            _ => Err(misrouted("message")),
        }
    }

    /// A page of the project's log, or the one message of it that is named.
    fn log_page(&self, on: &OnProject<'_>, call: BoardCall) -> Result<BoardReply, BoardError> {
        let BoardCall::LogPage { task_id, before_id, limit, find, compact, message_id } = call else {
            return Err(misrouted("log page"));
        };
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        if let Some(raw) = message_id {
            if task_id.is_some() || before_id.is_some() || limit.is_some() || find.is_some() || compact {
                return Err(refused("message_id cannot be combined with task_id, before_id, limit, find or compact"));
            }
            if !Board::can_read_project_log(caller, project) {
                return Err(BoardError::NotAllowed(
                    "only the user or Counsel may read every message of the project".to_owned(),
                ));
            }
            let id = Self::message_id(&raw)?;
            let msg = board.authorize_message_by_id(caller, project, None, id, "the project")?;
            return Ok(BoardReply::LogPage { messages: vec![board.message_view(&msg)?], has_more: false });
        }
        if !Board::can_read_project_log(caller, project) {
            return Err(BoardError::NotAllowed(
                "only the user or Counsel may read every message of the project".to_owned(),
            ));
        }
        let task_id = task_id.as_deref().map(Self::task_id).transpose()?;
        let before_id = before_id.as_deref().map(Self::message_id).transpose()?;
        let (raw, has_more) = board.log_page(caller, project, task_id, before_id, limit, find.as_deref())?;
        let mut messages = board.message_views(project.id, &raw)?;
        if compact {
            for view in &mut messages {
                let (preview, truncated) = cf_engine::compact_preview(&view.body, cf_engine::COMPACT_PREVIEW_CHARS);
                view.body = preview;
                view.truncated = truncated;
            }
        }
        Ok(BoardReply::LogPage { messages, has_more })
    }

    /// The id a message's label names (`m-<n>`).
    pub(super) fn message_id(text: &str) -> Result<i64, BoardError> {
        parse_label('m', text).ok_or_else(|| BoardError::NotFound(format!("{text:?} does not name a message (m-<n>)")))
    }

    /// Resolve the recipient before taking `slots()`. A note about a task still reaches the
    /// Chief in its standing terminal.
    fn recipient_key(&self, msg: &cf_ledger::Message) -> Option<PaneKey> {
        if msg.withheld.is_some() {
            return None;
        }
        let Party::Member(member_id) = msg.to else {
            return None;
        };
        let member = self.board.ledger().member(member_id).ok().flatten()?;
        Some(if member.standing() { PaneKey::own(member_id) } else { PaneKey { member: member_id, task: msg.task_id } })
    }

    /// Whether `msg`'s recipient terminal is currently mid-turn (`Hold::Working`), so the newly
    /// queued message will wait until the current turn ends or before finish (`ITCS-02`).
    fn recipient_is_working(&self, msg: &cf_ledger::Message) -> bool {
        let Some(key) = self.recipient_key(msg) else { return false };
        let now_ms = self.uptime_ms().as_u64();
        self.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some_and(|live| {
            live.telling.held(now_ms, Some(msg.id)) == Some(cf_engine::Hold::Working)
                || (live.telling.at_work() && live.telling.state() == Some(ProgramState::Working))
        })
    }
}
