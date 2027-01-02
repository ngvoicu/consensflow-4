//! What the members of a fork are given of the thread it was made from: the conversations its Chief and
//! Consensus Coordinator keep as they were then, and the hand-over that tells each where it is.

use cf_ledger::{
    ConsensusRound, EarlierConversation, Member, Message, NewMessage, Party, Project, SaidCopy, SaidLine, Sayer,
};
use cf_proto::{ConsensusRoundState, MemberRole, MessageKind};

use super::handover::{compact_excerpt, is_short_ack, HANDOVER_ACK_MAX, HANDOVER_EXCERPT_MAX};
use super::{Board, BoardError};
use crate::history::{by_stay, merged, utc, Stay};
use crate::text;

/// The most exchanges the hand-over of a member that keeps its history quotes.
const FORK_EXCHANGES_MAX: usize = 6;

/// A conversation of the source as the fork keeps it.
struct Kept {
    run: EarlierConversation,
    /// What of it could not be copied from its harness's record, and why.
    missing: Option<String>,
    lines: Vec<SaidLine>,
}

/// The lines copied of a conversation, and what of it could not be and why.
type Copied = (Vec<SaidLine>, Option<String>);

/// Why nothing is kept of a terminal's conversation that nothing was ever copied of.
const NEVER_NAMED: &str = "its harness had not named it: no record of it can be looked for";
const NEVER_COPIED: &str = "it was not copied from its record";

/// A request, with the last reply before the next one.
type Exchange<'a> = (&'a SaidLine, Option<&'a SaidLine>);

fn exchanges_of(kept: &[Kept]) -> Vec<Exchange<'_>> {
    let mut exchanges: Vec<Exchange<'_>> = Vec::new();
    for line in kept.iter().flat_map(|one| &one.lines).filter(|line| !is_synthesis(line)) {
        if line.who != Sayer::Agent {
            exchanges.push((line, None));
        } else if let Some((_, reply)) = exchanges.last_mut() {
            *reply = Some(line);
        }
    }
    exchanges
}

/// The last `most` of `exchanges` as a hand-over quotes them. Where the first of these only acknowledges what
/// was said before it, the request it followed is quoted with it.
fn last_quoted(exchanges: &[Exchange<'_>], most: usize) -> Vec<text::ForkExchange> {
    let (before, last) = exchanges.split_at(exchanges.len().saturating_sub(most));
    let followed = last
        .first()
        .filter(|(first, _)| is_short_ack(&first.text))
        .and_then(|_| before.iter().rev().map(|(request, _)| *request).find(|request| !is_short_ack(&request.text)));
    last.iter()
        .enumerate()
        .map(|(at, &(asked, reply))| {
            let followed = followed.filter(|_| at == 0);
            let request = followed.unwrap_or(asked);
            text::ForkExchange {
                at: request.at_ms.map(utc),
                of_chief: request.who == Sayer::Chief,
                request: compact_excerpt(&request.text, HANDOVER_EXCERPT_MAX),
                follow_up: followed.map(|_| compact_excerpt(&asked.text, HANDOVER_ACK_MAX)),
                reply: reply.map(|reply| compact_excerpt(&reply.text, HANDOVER_EXCERPT_MAX)),
            }
        })
        .collect()
}

/// Whether a line copied from a terminal is one a fork may keep: what its member was told and what it
/// answered. Not its tools and reasoning, nor a summary, which may restate what came before an import.
fn is_dialogue(line: &SaidLine) -> bool {
    let said = line.text.trim();
    matches!(line.who, Sayer::Person | Sayer::Chief | Sayer::Agent) && !said.is_empty() && !text::is_pointer(said)
}

const ROUND: &str = "Consensus round ";
const SYNTHESIS: &str = "\nSynthesis: ";

/// How a Consensus Coordinator keeps a round it closed.
fn synthesis_told(round: &ConsensusRound, synthesis: &str) -> String {
    format!("{ROUND}{}, \"{}\"\nQuestion: {}{SYNTHESIS}{synthesis}", round.number, round.title, round.question)
}

/// Whether a line is a closed round ([`synthesis_told`]), here or in the thread a fork was itself forked from: it
/// answers none of what was asked before it.
fn is_synthesis(line: &SaidLine) -> bool {
    line.who == Sayer::Agent
        && line.text.strip_prefix(ROUND).is_some_and(|rest| {
            rest.starts_with(|first: char| first.is_ascii_digit())
                && rest.contains("\"\nQuestion: ")
                && rest.contains(SYNTHESIS)
        })
}

/// What was said on the board at `at_ms`, as a line of a conversation.
fn on_board(who: Sayer, text: String, at_ms: u64) -> (u64, SaidLine) {
    (at_ms, SaidLine { id: 0, who, text, at_ms: Some(at_ms) })
}

impl Board {
    /// Tells each standing member `copied` into a fork of `source` where it is and what was said and open
    /// there, as past record ([`text::fork_handover_body`]), and has the Chief and the Consensus
    /// Coordinator keep what they said there as conversations of their history.
    /// `active_specs` is for the Chief. Counsels with nothing on record there are told nothing, but the
    /// Coordinator is told where something of its own could not be copied.
    pub(super) fn send_fork_handovers(
        &self,
        source: &Project,
        copied: &[(Member, Member)],
        active_specs: Option<&str>,
        now: u64,
    ) -> Result<(), BoardError> {
        let messages = self.ledger.messages_of(source.id)?;
        for (member, copy) in copied.iter().filter(|(_, copy)| copy.standing()) {
            let is_chief = copy.role == MemberRole::Chief;
            let keeps_history = is_chief || copy.is_consensus_coordinator;
            let kept = self.dialogue_of(source, member, &messages, now)?;
            if keeps_history {
                self.keep(source, copy, &kept, now)?;
            }
            let exchanges = exchanges_of(&kept);
            let has_to_read = keeps_history && !kept.is_empty();
            if !is_chief && !has_to_read && exchanges.is_empty() {
                continue;
            }
            let body = text::fork_handover_body(&text::ForkHandover {
                role: copy.role,
                name: &copy.name,
                is_consensus_coordinator: copy.is_consensus_coordinator,
                source: &source.said(),
                at: &utc(now),
                exchanges: &last_quoted(&exchanges, if keeps_history { FORK_EXCHANGES_MAX } else { 1 }),
                exchanges_in_all: exchanges.len(),
                has_history: keeps_history && kept.iter().any(|one| !one.lines.is_empty()),
                has_gaps: kept.iter().any(|one| one.missing.is_some()),
                active_specs: active_specs.filter(|_| is_chief),
                // No questions: what waits there is answered there, and may not have been read.
                open: &if is_chief { self.open_tasks_of(source.id)? } else { Vec::new() },
            });
            self.send(
                &NewMessage {
                    project_id: copy.project_id,
                    to: Party::Member(copy.id),
                    from: Party::Board,
                    task_id: None,
                    kind: MessageKind::Handover,
                    body: &body,
                    reply_to: None,
                    // A Switch's alone names whom it is about: the next one puts it away unread. This one stays.
                    subject_member_id: None,
                },
                now,
            )?;
        }
        Ok(())
    }

    /// What `member` of `source` was told and answered, by conversation, oldest first; none that holds
    /// nothing, unless something of it could not be copied. What is kept of it is not filtered again as it is
    /// read, so it is here that no other member's words, and nothing `member` was not brought, go in.
    fn dialogue_of(
        &self,
        source: &Project,
        member: &Member,
        messages: &[Message],
        now: u64,
    ) -> Result<Vec<Kept>, BoardError> {
        let mut runs = self.ledger.history_earlier_conversations(member.id)?;
        runs.retain(|run| run.task_id.is_none());
        runs.reverse();
        runs.push(self.conversation_ending(member, now)?);
        let copied = self.copied_by_run(member, &runs)?;
        let mut board = self.said_on_board(source, member, messages)?;
        let last = runs.len() - 1;
        let mut kept = Vec::new();
        for (at, (run, copied)) in runs.into_iter().zip(copied).enumerate() {
            let (lines, mut missing) = match copied {
                Some(copied) => copied,
                // It may have been told things on the board alone, in no terminal yet.
                None if at == last || run.origin_thread.is_some() => (Vec::new(), None),
                None if run.name.is_none() => (Vec::new(), Some(NEVER_NAMED.to_owned())),
                None => (Vec::new(), Some(NEVER_COPIED.to_owned())),
            };
            let no_record = lines.is_empty();
            let terminal = lines.into_iter().filter(is_dialogue).map(|line| (line.at_ms, line)).collect();
            // One the source keeps of its own source's has all of its words already.
            let written = match &run.origin_thread {
                Some(_) => 0,
                None if at == last => board.len(),
                None => board.partition_point(|(written, _)| *written < run.ended_at_ms),
            };
            if no_record && written > 0 {
                missing = missing.map(|why| format!("nothing was copied of its terminal, as {why}"));
            }
            let lines = merged(terminal, board.drain(..written).collect());
            if !lines.is_empty() || missing.is_some() {
                kept.push(Kept { run, missing, lines });
            }
        }
        Ok(kept)
    }

    /// What was copied of each of a member's `runs` from its harness's record, and what of it could not be and
    /// why; none for one nothing was ever copied of. A conversation that was left and taken up again is more
    /// than one of them, each with what was said in it then.
    fn copied_by_run(&self, member: &Member, runs: &[EarlierConversation]) -> Result<Vec<Option<Copied>>, BoardError> {
        let mut copied = vec![None; runs.len()];
        for one in self.ledger.said_of(member.id)? {
            let (at, stays): (Vec<usize>, Vec<Stay>) = runs
                .iter()
                .enumerate()
                .filter(|(_, run)| run.harness == one.harness && run.name.as_ref() == Some(&one.conversation))
                .map(|(at, run)| (at, Stay { began_at_ms: run.began_at_ms, ended_at_ms: Some(run.ended_at_ms) }))
                .unzip();
            let Some(&last) = at.last() else { continue };
            for (at, lines) in at.into_iter().zip(by_stay(one.lines, &stays)) {
                let missing = one.missing.clone().filter(|_| at == last || lines.is_empty());
                copied[at] = Some((lines, missing));
            }
        }
        Ok(copied)
    }

    /// The conversation `member` is in, as one that ends `now`. Where it is in none, one without a name on
    /// what it runs on, for what it was told on the board.
    fn conversation_ending(&self, member: &Member, now: u64) -> Result<EarlierConversation, BoardError> {
        let active = self.ledger.conversation_active(member.id, None)?;
        let harness = active.as_ref().map_or(&member.harness, |active| &active.harness).clone();
        let (model, effort) = match active.as_ref().and_then(|active| active.launched.clone()) {
            Some(launched) => (launched.model, launched.effort),
            None if harness == member.harness => {
                (member.model_name.clone().or_else(|| member.model.clone()), member.effort.clone())
            }
            None => (None, None),
        };
        Ok(EarlierConversation {
            harness,
            began_at_ms: active.as_ref().and_then(|active| active.began_at_ms),
            name: active.map(|active| active.name),
            model,
            effort,
            ended_at_ms: now,
            cut: false,
            task_id: None,
            origin_thread: None,
        })
    }

    /// What `member` of `source` read from the user on the board and wrote to them, by time. The
    /// Consensus Coordinator's has the same of the Chief, and the syntheses of its closed rounds: no
    /// participant's reply, and no round that is open or a routine's.
    fn said_on_board(
        &self,
        source: &Project,
        member: &Member,
        messages: &[Message],
    ) -> Result<Vec<(u64, SaidLine)>, BoardError> {
        let mut chiefs = Vec::new();
        let mut rounds = Vec::new();
        if member.is_consensus_coordinator {
            chiefs = self.ledger.all_members_in_project(source.id)?;
            chiefs.retain(|other| other.role == MemberRole::Chief);
            rounds = self.ledger.consensus_rounds(source.id)?;
        }
        let asks_it = |party: Party| match party {
            Party::Person => Some(Sayer::Person),
            Party::Member(id) if chiefs.iter().any(|chief| chief.id == id) => Some(Sayer::Chief),
            _ => None,
        };
        let own = Party::Member(member.id);
        let mut said = Vec::new();
        for message in messages.iter().filter(|message| message.withheld.is_none()) {
            let who = if message.from == own {
                asks_it(message.to).map(|_| Sayer::Agent)
            } else if message.to == own && message.read_at_ms.is_some() {
                asks_it(message.from)
            } else {
                None
            };
            said.extend(who.map(|who| on_board(who, message.body.clone(), message.created_at_ms)));
        }
        for round in rounds.iter().filter(|round| round.state == ConsensusRoundState::Closed) {
            if let (Some(synthesis), Some(closed_at)) = (&round.synthesis, round.closed_at_ms) {
                said.push(on_board(Sayer::Agent, synthesis_told(round, synthesis), closed_at));
            }
        }
        said.sort_by_key(|(at, _)| *at);
        Ok(said)
    }

    /// Writes `kept` into the history of `copy`, each conversation under a name no harness gives, and with the
    /// thread it was held in.
    fn keep(&self, source: &Project, copy: &Member, kept: &[Kept], now: u64) -> Result<(), BoardError> {
        for (at, Kept { run, missing, lines }) in kept.iter().enumerate() {
            let name = format!("fork:{}:{}", copy.project_id, at + 1);
            let origin = run.origin_thread.as_ref().unwrap_or(&source.name);
            let frozen =
                EarlierConversation { name: Some(name.clone()), origin_thread: Some(origin.clone()), ..run.clone() };
            self.ledger.earlier_conversation_add(copy.id, &frozen)?;
            let said = SaidCopy {
                member_id: copy.id,
                harness: &run.harness,
                conversation: &name,
                lines: Some(lines),
                from_start: true,
                missing: missing.as_deref(),
            };
            self.ledger.said_copy(&said, now)?;
        }
        Ok(())
    }
}
