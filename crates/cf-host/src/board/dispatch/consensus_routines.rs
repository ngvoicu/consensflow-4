//! The rounds of a project's Consensus Group, who takes part in it, and the project's routines.

use super::*;

impl BoardRuntime {
    /// Every `Consensus*` call, and `MemberConsensusSet`.
    pub(super) fn consensus_call(&self, on: &OnProject<'_>, call: BoardCall) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        match call {
            BoardCall::ConsensusAsk { kind, round, title, question, context, to, parent, replace } => {
                let ask = cf_engine::ConsensusAsk { kind, round, title, question, context, to, parent, replace };
                self.consensus_round(caller, project, board.consensus_ask(caller, project, &ask)?, false)
            }
            BoardCall::ConsensusAmend { round, body } => {
                self.consensus_round(caller, project, board.consensus_amend(caller, project, round, &body)?, false)
            }
            BoardCall::ConsensusNote { title, question, context } => {
                let noted = board.consensus_note(caller, project, &title, &question, context.as_deref())?;
                self.consensus_round(caller, project, noted, false)
            }
            BoardCall::ConsensusClose { round, synthesis } => {
                let closed = board.consensus_close(caller, project, round, synthesis.as_deref())?;
                self.consensus_round(caller, project, closed, false)
            }
            BoardCall::ConsensusReply { round, body } => {
                let (round, amended) = board.consensus_reply(caller, project, round, &body)?;
                self.consensus_round(caller, project, round, amended)
            }
            BoardCall::ConsensusClarify { round, body } => {
                let (round, amended) = board.consensus_clarify(caller, project, round, &body)?;
                self.consensus_round(caller, project, round, amended)
            }
            BoardCall::ConsensusSkip { round, member } => {
                self.consensus_round(caller, project, board.consensus_skip(caller, project, round, &member)?, false)
            }
            BoardCall::ConsensusSummarizeNow { round } => {
                self.consensus_round(caller, project, board.consensus_summarize_now(caller, project, round)?, false)
            }
            BoardCall::ConsensusShow { round } => {
                self.consensus_round(caller, project, board.consensus_show(caller, project, round)?, false)
            }
            BoardCall::ConsensusSearch { query, before, limit } => {
                let (rounds, total_matches, has_more) =
                    board.consensus_search(caller, project, query.as_deref(), before, limit)?;
                Ok(BoardReply::ConsensusSearch { rounds, total_matches, has_more })
            }
            BoardCall::ConsensusList => {
                Ok(BoardReply::ConsensusRounds { rounds: self.consensus_rounds(caller, project)? })
            }
            BoardCall::MemberConsensusSet { name, in_consensus } => {
                let member = board.member_consensus_set(caller, project, &name, in_consensus)?;
                // Its running terminal gets the group's tools, or loses them, as it is next at rest.
                self.change_when_at_rest(&member);
                Ok(BoardReply::Member { member: self.member_view(&member, Viewer::Person)? })
            }
            _ => Err(misrouted("consensus")),
        }
    }

    /// Every `Routine*` call.
    pub(super) fn routine_call(&self, on: &OnProject<'_>, call: BoardCall) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        match call {
            BoardCall::RoutineList => Ok(BoardReply::Routines { routines: board.routine_list(caller, project)? }),
            BoardCall::RoutineRuns { id, before, limit } => {
                let (runs, has_more) = board.routine_runs(caller, project, id, before, limit)?;
                Ok(BoardReply::RoutineRuns { runs, has_more })
            }
            BoardCall::RoutinePreview { schedule } => {
                Ok(BoardReply::RoutinePreview { next_at_ms: board.routine_preview(caller, &schedule)? })
            }
            BoardCall::RoutineSave { id, routine } => {
                Ok(BoardReply::Routine { routine: board.routine_save(caller, project, id, &routine)? })
            }
            BoardCall::RoutineDraft { routine } => {
                Ok(BoardReply::Routine { routine: board.routine_draft(caller, project, &routine)? })
            }
            BoardCall::RoutineSetEnabled { id, enabled } => {
                Ok(BoardReply::Routine { routine: board.routine_set_enabled(caller, project, id, enabled)? })
            }
            BoardCall::RoutineRemove { id } => {
                board.routine_remove(caller, project, id)?;
                Ok(BoardReply::RoutineRemoved { id })
            }
            BoardCall::RoutineRunNow { id } => {
                Ok(BoardReply::Routine { routine: board.routine_run_now(caller, project, id)? })
            }
            _ => Err(misrouted("routine")),
        }
    }
}
