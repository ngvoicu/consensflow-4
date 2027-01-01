//! Telling an agent at work that messages wait (`m-8191`), so that it ends its turn at a safe step
//! and is brought them: by its harness's own hook between tool calls
//! ([`BoardCall::MidTurnCheck`], `cf4 session-role --mid-turn`), or, until that hook has asked in
//! its terminal, beside the reply to a call of its own ([`HostResponse::Board`]). A launch cannot
//! tell whether its hook will run: a harness has many places to switch hooks off in, the project's
//! own files among them.
//!
//! It is told how many wait and never what they say, once for each new message, whichever way
//! comes first. Nothing on the board changes by it: the messages stay unread, and the terminal is
//! brought them as its turn ends, as ever.
//!
//! The same hook has an agent whose session lost its role as it was compacted read it again
//! ([`super::brief`]): it says so after each tool call until it did.

use cf_proto::HostResponse;

use super::*;

/// Whether an agent reads the reply to `call` as the answer to what it did. Not its inbox, which
/// says itself what more waits, nor its role brief, nor what a hook, or its board server as it
/// starts, asks for it.
pub(crate) const fn agent_reads_reply(call: &BoardCall) -> bool {
    !matches!(
        call,
        BoardCall::Inbox
            | BoardCall::RoleBrief
            | BoardCall::Started
            | BoardCall::TeamNews { .. }
            | BoardCall::MidTurnCheck
            | BoardCall::PromptOpen
    )
}

impl BoardRuntime {
    /// While agy or Claude Code reports `working` for a background job, its hooks and the agent's own
    /// calls mark the turns in between. An inbox read closes the prompt before its receipt.
    pub(super) fn note_turn_by_hook(
        &self,
        caller: &Caller,
        pass: Option<&str>,
        session: Option<&str>,
        call: &BoardCall,
    ) {
        let Caller::Member(member) = caller else { return };
        let opened = match call {
            BoardCall::PromptOpen => true,
            // --mid-turn and the desktop guard send Started without a session.
            // A session can start or compact without the agent beginning another turn.
            BoardCall::Started if session.is_none() => false,
            BoardCall::MidTurnCheck
            | BoardCall::TeamNews { compacted: false, starts: false, ends: false, told: None }
            | BoardCall::Inbox => false,
            _ if agent_reads_reply(call) => false,
            _ => return,
        };
        let key = self.key_of_caller(member);
        // PromptOpen is a read-only call, so dispatch holds no turn lock. Fence
        // desktop access under that lock, as for a turn ended by a status report.
        let turn = opened.then(|| self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        let mut slots = self.slots();
        let Some(slot) = slots.get_mut(&key) else { return };
        let Some(live) = slot.live.as_mut().filter(|live| Some(live.grant.as_str()) == pass) else { return };
        if opened {
            if !live.telling.prompt_opened(self.uptime_ms().as_u64()) {
                return;
            }
            // Preserve the receipt for recovery before either delivery or a new turn
            // retires the replay. A notification can start a turn without a board line.
            live.read_before_prompt = live.read_in_reported_turn();
        } else {
            if !live.telling.turn_began() {
                return;
            }
            slot.desktop_turn_seq = slot.desktop_turn_seq.wrapping_add(1);
            if live.early_read.is_none() {
                live.read_this_turn = None;
            }
        }
        drop(slots);
        let rev = opened.then(|| self.desktop.fence_member(key.member, key.task, "turn ended"));
        drop(turn);
        if let Some(rev) = rev {
            let _ = rev.wait_sync(Some(&self.rt));
        }
        self.announce(member.id);
    }

    /// What [`BoardCall::MidTurnCheck`] gives the hook of `member`'s terminal, run with `pass`.
    pub(super) fn waits_mid_turn(&self, member: &Member, pass: Option<&str>) -> Result<BoardReply, BoardError> {
        let key = self.key_of_caller(member);
        let mut read_role = false;
        if let Some(live) = self
            .slots()
            .get_mut(&key)
            .and_then(|slot| slot.live.as_mut())
            .filter(|live| Some(live.grant.as_str()) == pass)
        {
            live.mid_turn_hook_seen = true;
            read_role = !member.standing() && live.acked.role.is_none();
        }
        Ok(BoardReply::MidTurn { count: self.newly_waiting(member, pass, |_| true)?, read_role })
    }

    /// `reply` as the host answers it, with what waits said beside it where the agent of `pass`'s
    /// terminal reads it (`agent_reads`, [`agent_reads_reply`]) and no hook there has asked for it.
    pub(crate) fn answered(&self, pass: Option<&str>, agent_reads: bool, reply: BoardReply) -> HostResponse {
        let waiting = match self.board.caller(pass) {
            Ok(Caller::Member(member)) if agent_reads => {
                self.newly_waiting(&member, pass, |live| !live.mid_turn_hook_seen).unwrap_or_else(|err| {
                    tracing::warn!(op = "waiting_beside_reply", error = %err, "board side-effect failed");
                    0
                })
            }
            _ => 0,
        };
        HostResponse::Board { reply: Box::new(reply), waiting }
    }

    /// How many messages wait for `member`, where the newest was not announced yet in its terminal:
    /// it is from then on. 0 for another run's `pass`, a terminal not `asked` of, or one about to
    /// read its inbox by the board's own line. Defer the notice while the person's unsent input
    /// would keep the board from delivering the message at the end of the turn.
    fn newly_waiting(
        &self,
        member: &Member,
        pass: Option<&str>,
        asked: impl Fn(&LivePane) -> bool,
    ) -> Result<u32, BoardError> {
        let key = self.key_of_caller(member);
        let may_be_told = |live: &LivePane| {
            Some(live.grant.as_str()) == pass
                && asked(live)
                && !live.telling.about_to_read()
                && !live.telling.unsent_input()
        };
        if !self.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some_and(may_be_told) {
            return Ok(0);
        }
        // The store is never read with `slots()` held.
        let (count, newest) = self.board.what_waits(member.id, key.task)?;
        let mut slots = self.slots();
        let live = slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| may_be_told(live));
        let Some(live) = live.filter(|live| newest > live.announced) else { return Ok(0) };
        live.announced = newest;
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }
}
