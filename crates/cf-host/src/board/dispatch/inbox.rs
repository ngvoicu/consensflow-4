//! What a terminal is brought: its Inbox, with its brief and what stands beside it, the news of its
//! team, and how much waits for it in the middle of a turn.

use cf_harness::session_role;

use super::super::brief::Owed;
use super::*;

/// An Inbox as it is read, published to its terminal only once it is committed.
pub(super) struct InboxRead {
    pub(super) key: PaneKey,
    pub(super) pane_id: String,
    /// What its session holds of its role brief with this read, where it brings any of it.
    pub(super) acked: Option<AckedRevisions>,
    pub(super) roster: Option<BTreeMap<String, String>>,
    pub(super) brought: Option<Brought>,
    pub(super) early_read: Option<EarlyRead>,
    /// The newest message counted in this reply's `more`.
    pub(super) waits: Option<i64>,
}

impl InboxRead {
    pub(super) fn committed(self, rt: &BoardRuntime, again: bool, verified: bool) {
        // The conversation the team it was told goes with (`BCC-05`), read before `slots()`.
        let written = self.roster.as_ref().and_then(|_| rt.written_conversation(self.key));
        let mut slots = rt.slots();
        let Some(slot) = slots.get_mut(&self.key) else { return };
        let Some(live) = slot.live.as_mut().filter(|live| live.pane_id == self.pane_id) else { return };
        // A replay can overlap the next delivery. Only a fresh read
        // acknowledges that attempt and resets its retry budget.
        if !again {
            if verified {
                live.verified_read();
                // A close after the last in-transaction check belongs to a
                // new incident. Don't swallow it while publishing the read.
                if let Some(link) =
                    live.link.as_ref().filter(|link| matches!(link.state, member_link::LinkState::Lost(_)))
                {
                    slot.link_incident = Some(LinkIncident::new(text::BoardLinkNotice::Lost, link.since_ms));
                } else {
                    slot.link_incident = None;
                }
            }
            slot.told_unread = false;
            live.telling.read();
            // What it is told now, or that there is nothing to tell: what its hook was offered
            // before and did not hand on is old.
            live.offered = None;
        } else {
            live.telling.read_again();
        }
        // A replay brings the same messages, but also gives the current count of what still waits.
        live.announced = self.waits;
        live.session_used = true;
        live.has_read = true;
        if let Some(acked) = self.acked {
            live.acked = acked;
        }
        if self.brought.as_ref().and_then(Brought::kept).is_some() {
            // The new receipt supersedes any message from before the prompt.
            live.read_before_prompt = None;
            live.submitted_after = None;
        }
        live.read_this_turn = self.brought;
        live.early_read = self.early_read;
        if let Some(roster) = self.roster {
            slot.team_told(roster, written);
        }
        drop(slots);
        if self.acked.is_some() {
            rt.acked_kept(self.key);
        }
    }
}

impl BoardRuntime {
    /// `Inbox`, `TeamNews` and `MidTurnCheck`.
    pub(super) fn inbox_call(
        &self,
        on: &OnProject<'_>,
        call: BoardCall,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, pass, .. } = on;
        match call {
            BoardCall::Inbox => self.inbox(on, changes),
            BoardCall::TeamNews { told, compacted, starts, ends } => {
                self.hook_news(on, told.as_deref(), compacted, starts, ends)
            }
            // Between the tool calls of a turn: how many messages wait, and no more (`m-8191`).
            BoardCall::MidTurnCheck => match caller {
                Caller::Member(member) => self.waits_mid_turn(member, pass),
                Caller::Person => Err(BoardError::NotAllowed(
                    "what waits in a turn is for a team member's own terminal to ask".to_owned(),
                )),
            },
            _ => Err(misrouted("inbox")),
        }
    }

    /// Brings a member what waits for it.
    ///
    /// A member is brought one message a turn (the team's notes about one task,
    /// with that task's result after them, together: `T-415`).
    /// One that has read in this turn and asks again is brought nothing more for
    /// now, and told how many wait: an agent that reads until nothing is left
    /// would have the lot in one turn.
    /// Each terminal of a member's reads in its own turn: for a member that takes
    /// tasks, the terminal of the task it calls from.
    fn inbox(&self, on: &OnProject<'_>, changes: &mut Changes) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        let earlier = changes.inbox.as_mut().and_then(|read| read.brought.take());
        // Asked again in the same turn, it is given what it was brought again, all of
        // it: the answer to its first read may never have arrived, and the messages
        // are marked read by now. Nothing new is brought with them.
        let brought_already: &[i64] = earlier.as_ref().map_or(&[], |brought| brought.messages.as_slice());
        let again = !brought_already.is_empty();
        let read = if again {
            let mut read = Vec::with_capacity(brought_already.len());
            for id in brought_already {
                read.extend(board.ledger().message(*id)?);
            }
            read
        } else {
            board.inbox(caller, project)?
        };
        let more = match caller {
            Caller::Member(member) => {
                let (count, newest) = board.what_waits(member.id, member.scope)?;
                if let Some(receipt) = changes.inbox.as_mut() {
                    receipt.waits = newest;
                }
                u32::try_from(count).unwrap_or(u32::MAX)
            }
            Caller::Person => 0,
        };
        let messages = board.message_views(project.id, &read)?;
        let (brief, standing) = match (caller, changes.inbox.as_mut()) {
            (Caller::Member(member), Some(receipt)) => self.brought_beside(project, member, receipt, &read, again)?,
            _ => (None, None),
        };
        // What an earlier read of this turn carried beside its message is given
        // again with it, beside what this one carries; and this read is kept, for a
        // read after it.
        let (earlier_brief, earlier_standing) =
            earlier.map(|brought| (brought.brief, brought.standing)).unwrap_or_default();
        let brief = brief.or(earlier_brief);
        let standing = match (earlier_standing, standing) {
            (Some(before), Some(now)) => Some(format!("{before}\n\n{now}")),
            (before, now) => before.or(now),
        };
        if let Some(receipt) = changes.inbox.as_mut() {
            if !read.is_empty() || brief.is_some() || standing.is_some() {
                receipt.brought = Some(Brought {
                    messages: read.iter().map(|m| m.id).collect(),
                    brief: brief.clone(),
                    standing: standing.clone(),
                });
            }
        }
        Ok(BoardReply::Inbox { messages, brief, standing, more, again })
    }

    /// The role brief and what else is told beside `read`, where there is any.
    ///
    /// Prepares the reply without claiming a first read, changing the
    /// telling or advancing the roster until the receipt commits.
    fn brought_beside(
        &self,
        project: &Project,
        member: &Member,
        receipt: &mut InboxRead,
        read: &[cf_ledger::Message],
        again: bool,
    ) -> Result<(Option<String>, Option<String>), BoardError> {
        let board = &self.board;
        let key = receipt.key;
        let desired = self.brief_of(member, key);
        let (supports_mcp, owed, first, began, grace_ms) = {
            let slots = self.slots();
            let live = slots
                .get(&key)
                .and_then(|s| s.live.as_ref())
                .filter(|live| live.pane_id == receipt.pane_id)
                .ok_or_else(|| refused("the terminal that asked for its inbox is gone"))?;
            let first = (!live.has_read).then(|| (live.ended_at_start.clone(), live.cut_turn_at_start.clone()));
            let began = live.telling.in_turn().then(|| live.turn_began_ms.unwrap_or_else(|| self.wall_now()));
            (live.supports_mcp, desired.owed(live), first, began, live.telling.turn_start_grace_ms())
        };
        let brief = owed.map(|(Owed::Whole(text) | Owed::Rules(text))| text);
        receipt.acked = brief.is_some().then(|| desired.revisions());
        // What a Chief or a Counsel has not been told of its team in the
        // conversation it is in, told beside what it reads; once read, it has seen
        // it (`BFR-08`, `BCC-05`). Asked again in the same turn, it is given what it
        // was given.
        let team = if again { None } else { self.team_news(project, member, key) };
        let team = team.map(|news| {
            receipt.roster = Some(news.roster);
            news.text
        });
        let channel = channel_of(supports_mcp);
        let mut parts = Vec::new();
        if let Some((ended, cut_turn)) = first {
            parts.extend(board.standing_task(member, read, channel)?);
            if !ended.is_empty() {
                parts.push(text::ended_at_start_body(&ended.join(", ")));
            }
            parts.extend(cut_turn);
        }
        parts.extend(team);
        // A task is delivered alone, including in an already running session.
        // Replays get the exact context saved on the first receipt below.
        if !again {
            let task = read.iter().filter(|m| m.kind == cf_proto::MessageKind::Task).find_map(|m| m.task_id);
            if let Some(id) = task {
                parts.extend(board.task_spec_context(project, id, channel)?);
            }
        }
        let standing = (!parts.is_empty()).then(|| parts.join("\n\n"));
        // A read can outrun Working on the independent status channel.
        // Upsert even then, keeping only the result of a batch of notes.
        if let Some(last) = read.last().filter(|_| !again) {
            let at = began.unwrap_or_else(|| {
                let early = receipt.early_read.get_or_insert_with(|| EarlyRead {
                    message_id: last.id,
                    began: self.wall_now(),
                    deliver_at: self.uptime_ms().saturating_add_ms(grace_ms),
                    next_line: false,
                });
                // UnreadBeforeFinish lets this turn take another message.
                // A line already typed now predates that new receipt.
                early.message_id = last.id;
                early.next_line = false;
                early.began
            });
            if !self.update_turn(key, |ledger| {
                ledger.turn_cut(key.member, at.as_u64(), Some(last.id), text::CutBy::Host.code())
            })? {
                // Keep the plain terminal's existing rearm for a line
                // already sent before the sibling took the marker. On a
                // verified line only a fresh committed read acknowledges.
                if let Some(live) = self
                    .slots()
                    .get_mut(&key)
                    .and_then(|s| s.live.as_mut())
                    .filter(|live| live.pane_id == receipt.pane_id && live.link.is_none())
                {
                    live.telling.read();
                }
                return Err(refused("another task of this member has a read in progress"));
            }
        }
        // A fresh inbox read resolves any standing command-door reminder in the same
        // atomic transaction as `mark_read` and the bound-line validation (`CID-08`).
        if !again {
            board.ledger().reminder_clear(key.member, key.task)?;
        }
        Ok((brief, standing))
    }

    /// What a hook of a member's terminal asks for the session it is in: what that is not known to
    /// hold of its role brief ([`brief::Brief::owed`]), then, for a standing member, of the team it may
    /// see, given and kept as offered; once the hook says it handed that on, told (`BCC-05`). A change
    /// of either wakes nobody: an idle seat is told with its next turn, whatever changed meanwhile, at
    /// once. The session it names was heard before it, with the call
    /// ([`BoardRuntime::hear_session`]): a `/clear` or `/new` first (`on_session_switched`).
    ///
    /// A session that `starts` is given its role brief itself. In a turn, where a brief would take the
    /// place of what the person asked, it is told where to read it, at each turn until it has. The
    /// rules alone are given as they are, either way. A session just `compacted` is told anew as one
    /// begun anew is ([`TerminalSlot::compacted`]). As a turn `ends`, the agent goes on in it with what
    /// it is given: only its role and rules, as the team, news to every session begun anew, would have
    /// each answer its first plain question twice.
    fn hook_news(
        &self,
        on: &OnProject<'_>,
        told: Option<&str>,
        compacted: bool,
        starts: bool,
        ends: bool,
    ) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, pass, project, .. } = on;
        let Caller::Member(member) = caller else {
            return Err(BoardError::NotAllowed("team news is for a team member's own terminal".to_owned()));
        };
        let nothing = BoardReply::TeamNews { news: None, revision: None };
        let key = self.key_of_caller(member);
        if let Some(revision) = told {
            self.handed_on(key, pass, revision);
            return Ok(nothing);
        }
        // Its own terminal's, by the grant it runs with: an ended one's hook, still running, neither
        // asks for nor says it handed on its successor's news.
        let own = |slot: &TerminalSlot| slot.live.as_ref().is_some_and(|live| Some(live.grant.as_str()) == pass);
        if let Some(slot) = self.slots().get_mut(&key).filter(|slot| own(slot)) {
            if compacted {
                slot.compacted();
            }
            // Where only this hook brings the role into a session, one that starts holds none of it.
            if let Some(live) = slot.live.as_mut().filter(|_| starts) {
                let harness = self.harnesses.get(live.started_on.0.as_str());
                if harness.is_some_and(|harness| harness.tells_role_by_hook()) {
                    live.acked = AckedRevisions::default();
                }
            }
        }
        if compacted {
            self.acked_kept(key);
        }
        let brief = self.brief_of(member, key);
        let team = if ends || (starts && !compacted) { None } else { self.team_news(project, member, key) };
        let mut slots = self.slots();
        let Some(live) = slots.get_mut(&key).filter(|slot| own(slot)).and_then(|slot| slot.live.as_mut()) else {
            return Ok(nothing);
        };
        let channel = channel_of(live.supports_mcp);
        let harness = self.harnesses.get(live.started_on.0.as_str());
        let most = harness.map_or(session_role::ANSWER_MOST, |harness| harness.hook_answer_most());
        let fits = |text: &str| session_role::fits_a_hook(text, ends, most);
        let (lacks, acked) = match brief.owed(live) {
            None => (None, None),
            Some(Owed::Whole(_)) if !starts => (Some(text::read_role_brief_first(channel).to_owned()), None),
            Some(Owed::Whole(text) | Owed::Rules(text)) if fits(&text) => (Some(text), Some(brief.revisions())),
            Some(_) => (Some(text::role_brief_too_long_for_a_hook(channel).to_owned()), None),
        };
        // Where the two are too long together, the team is told with the next turn.
        let together = |news: &TeamNews| lacks.iter().chain([&news.text]).cloned().collect::<Vec<_>>().join("\n\n");
        let team = team.map(|news| (together(&news), news.roster)).filter(|(said, _)| fits(said));
        let (said, roster) = team.map_or((lacks, None), |(said, roster)| (Some(said), Some(roster)));
        // What it is offered now, alone: what was offered before and not handed on is old, even
        // with nothing to tell now (the team back to what it was told).
        let revision = said.as_ref().map(|said| format!("{:016x}", fnv1a_64(said.as_bytes())));
        live.offered = revision.clone().map(|revision| HookOffer { revision, roster, acked });
        Ok(BoardReply::TeamNews { news: said, revision })
    }

    /// The hook of `key`'s terminal, run with `pass`, handed on what it was given as `revision`: its
    /// session holds it from now. Only what it was offered last, and nothing came between since.
    fn handed_on(&self, key: PaneKey, pass: Option<&str>, revision: &str) {
        let written = self.written_conversation(key);
        let moved = {
            let mut slots = self.slots();
            let Some(slot) = slots.get_mut(&key) else { return };
            let Some(live) = slot.live.as_mut().filter(|live| Some(live.grant.as_str()) == pass) else { return };
            let Some(offer) = live.offered.take_if(|offer| offer.revision == revision) else { return };
            if let Some(acked) = offer.acked {
                live.acked = acked;
            }
            if let Some(roster) = offer.roster {
                slot.team_told(roster, written);
            }
            offer.acked.is_some()
        };
        if moved {
            self.acked_kept(key);
        }
    }
}
