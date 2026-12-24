//! The Counsel Consensus Group's rounds: who may ask, reply and read, when a round opens, and whom
//! the board tells what of it.
//!
//! What a member may read of a round goes by its part in it, written down as the round started, and
//! never by whether it takes part in the group now. All that is told goes from the board itself: a
//! round's questions and replies are no messages between its members.
//!
//! A run of a routine is a round as well ([`ConsensusOrigin::Routine`]), beside the Coordinator's own.
//! What differs there, as nobody is at the terminals, is in `routines`.

use std::collections::HashMap;

use cf_ledger::{
    ConsensusEntry, ConsensusOrigin, ConsensusParticipant, ConsensusReader as Reader, ConsensusRound, NewConsensusRound,
};
use cf_proto::{
    ConsensusCallKind, ConsensusEntryKind, ConsensusEntryView, ConsensusParticipantLiveState, ConsensusParticipantRole,
    ConsensusParticipantStatus, ConsensusParticipantView, ConsensusRoundState, ConsensusRoundSummary,
    ConsensusRoundView,
};

use super::*;
use crate::text::{ConsensusHead, ConsensusNote, ConsensusReplyText, RoundOf};

/// What the Coordinator asks the group ([`cf_proto::BoardCall::ConsensusAsk`]).
#[derive(Debug, Clone, Default)]
pub struct ConsensusAsk {
    pub kind: ConsensusCallKind,
    pub round: Option<u32>,
    pub title: Option<String>,
    pub question: Option<String>,
    pub context: Option<String>,
    pub to: Vec<String>,
    pub parent: Option<u32>,
    pub replace: bool,
}

/// Follow-ups the Coordinator may ask by itself between two turns of the person's.
const FOLLOWUPS_A_TURN: u32 = 1;

/// Why the person's own skip leaves a participant out.
const LEFT_OUT: &str = "the user went on without it";

/// Characters of a question that stand for its title where none is given.
const TITLE_MOST: usize = 80;

/// What `caller` reads the rounds as. A member that never took part in one finds none as a
/// participant.
fn reader_of(caller: &Caller) -> Reader {
    match caller {
        Caller::Person => Reader::Person,
        Caller::Member(member) if member.is_consensus_coordinator => Reader::Coordinator,
        Caller::Member(member) => Reader::Participant(member.id),
    }
}

/// `read` for `caller`, who was in none of the rounds where `in_none`: one outside the group is then
/// told that it has no part in it.
fn read_by<T>(caller: &Caller, in_none: bool, read: T) -> Result<T, BoardError> {
    match caller {
        Caller::Member(member) if in_none && !member.is_consensus_coordinator && !member.in_consensus => {
            Err(BoardError::NotAllowed("you take no part in the Consensus Group".to_owned()))
        }
        _ => Ok(read),
    }
}

/// `text` where it says something.
fn given(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}

/// A participant whose reply the round waits for.
pub(super) fn awaited(part: &ConsensusParticipant) -> bool {
    matches!(part.status, ConsensusParticipantStatus::Pending | ConsensusParticipantStatus::WaitingForOwner)
}

/// `member`'s part in a round that asks nothing of it.
pub(super) fn observes(round: &ConsensusRound, member: &Member) -> ConsensusParticipant {
    ConsensusParticipant {
        round_id: round.id,
        member_id: member.id,
        role: ConsensusParticipantRole::Observer,
        status: ConsensusParticipantStatus::Observer,
        seen_version: 0,
        asked_kind: None,
        asked_prompt: None,
        asked_message_id: None,
        prompt_read: false,
        nudged: false,
        skip_told: false,
    }
}

/// Has the round wait for `part`'s reply, to something it has not read yet.
fn await_reply(part: &mut ConsensusParticipant) {
    part.role = ConsensusParticipantRole::Targeted;
    part.status = ConsensusParticipantStatus::Pending;
    part.prompt_read = false;
    part.nudged = false;
    part.skip_told = false;
}

/// What a reply to an ask of `kind` is.
fn reply_kind(kind: ConsensusCallKind) -> ConsensusEntryKind {
    match kind {
        ConsensusCallKind::First => ConsensusEntryKind::Position,
        ConsensusCallKind::Followup => ConsensusEntryKind::Followup,
        ConsensusCallKind::Verify => ConsensusEntryKind::Verification,
    }
}

/// The round a message is of, as its first line says it.
fn round_of(round: &ConsensusRound) -> RoundOf {
    RoundOf { routine: round.origin == ConsensusOrigin::Routine, number: round.number, version: round.version }
}

/// Why a call that names no round is refused while two it may mean are active.
fn both_active(one: &ConsensusRound, other: &ConsensusRound) -> String {
    let named = |round: &ConsensusRound| {
        let whose = if round.origin == ConsensusOrigin::Routine { ", a routine's" } else { "" };
        format!("round {} (\"{}\"{whose})", round.number, round.title)
    };
    format!("{} and {} are both active: say which one with --round <n>", named(one), named(other))
}

/// A title for `question` where none is given: its first line, cut.
fn title_of(question: &str) -> String {
    let line = question.lines().next().unwrap_or_default().trim();
    match line.char_indices().nth(TITLE_MOST) {
        Some((cut, _)) => format!("{}…", line[..cut].trim_end()),
        None => line.to_owned(),
    }
}

/// Those of `among` that `names` names, or all of them where it names none.
fn named<'a>(among: &[&'a Member], names: &[String]) -> Result<Vec<&'a Member>, BoardError> {
    if names.is_empty() {
        return Ok(among.to_vec());
    }
    let mut found: Vec<&Member> = Vec::new();
    for name in names.iter().map(|name| name.trim().trim_start_matches('@')) {
        let Some(member) = among.iter().find(|member| member.name == name) else {
            let who: Vec<&str> = among.iter().map(|member| member.name.as_str()).collect();
            return refused(format!("@{name} cannot be asked in this round; it can go to {}", text::at_names(&who)));
        };
        if !found.iter().any(|one| one.id == member.id) {
            found.push(member);
        }
    }
    Ok(found)
}

// The Coordinator's calls

impl Board {
    fn coordinator_only(caller: &Caller, doing: &str) -> Result<(), BoardError> {
        match caller {
            Caller::Member(member) if member.is_consensus_coordinator => Ok(()),
            _ => Err(BoardError::NotAllowed(format!("only the Consensus Coordinator may {doing}"))),
        }
    }

    /// Asks the group: starts a round with a `first` ask, or goes on with the open one.
    pub fn consensus_ask(
        &self,
        caller: &Caller,
        project: &Project,
        ask: &ConsensusAsk,
    ) -> Result<ConsensusRoundView, BoardError> {
        Self::coordinator_only(caller, "ask the Consensus Group")?;
        self.ledger.atomic(|| {
            let round = match ask.kind {
                ConsensusCallKind::First => self.consensus_start(project, ask)?,
                ConsensusCallKind::Followup | ConsensusCallKind::Verify => self.consensus_ask_again(project, ask)?,
            };
            self.consensus_view(&round, Reader::Coordinator)
        })
    }

    /// Starts a new round, or a noted topic as one. Who takes part in the group now is written down
    /// with it: those asked, and the others as observers.
    fn consensus_start(&self, project: &Project, ask: &ConsensusAsk) -> Result<ConsensusRound, BoardError> {
        let now = self.now();
        let members = self.ledger.members(project.id)?;
        let group: Vec<&Member> = members.iter().filter(|member| member.in_consensus).collect();
        if group.is_empty() {
            return refused("no Counsel takes part in the Consensus Group: the user chooses who does");
        }
        let asked = named(&group, &ask.to)?;

        if let Some(mut active) = self.ledger.consensus_round_active_of(project.id, ConsensusOrigin::Manual)? {
            if !ask.replace {
                return refused(format!(
                    "round {}, \"{}\", is active. Amend it, close it, note this question for later, or ask it with \
                     replace",
                    active.number, active.title
                ));
            }
            active.state = ConsensusRoundState::Superseded;
            active.closed_at_ms = Some(now);
            self.ledger.consensus_round_update(&active, now)?;
        }

        let (title, question, context) =
            (given(ask.title.as_deref()), given(ask.question.as_deref()), given(ask.context.as_deref()));
        let mut round = match ask.round {
            Some(number) => self.consensus_noted(project, number)?,
            None => self.consensus_write_down(project, title, question, context)?,
        };
        if let Some(title) = title {
            round.title = title.to_owned();
        }
        if let Some(question) = question {
            round.question = question.to_owned();
        }
        if let Some(context) = context {
            round.context = context.to_owned();
        }
        if let Some(number) = ask.parent {
            let parent = self.consensus_numbered(project, number)?;
            if parent.id == round.id {
                return refused(format!("round {number} cannot take up itself"));
            }
            round.parent_round_id = Some(parent.id);
        }
        round.state = ConsensusRoundState::Active;
        self.ledger.consensus_round_update(&round, now)?;

        for member in group {
            let part = observes(&round, member);
            if asked.iter().any(|one| one.id == member.id) {
                let context = self.consensus_context(&round, Reader::Participant(member.id))?;
                self.consensus_ask_one(&round, member, part, ConsensusCallKind::First, &round.question, &context)?;
            } else {
                self.ledger.consensus_participant_set(&part, now)?;
            }
        }
        Ok(round)
    }

    /// Puts `question` to `member`, whose reply the round then waits for.
    pub(super) fn consensus_ask_one(
        &self,
        round: &ConsensusRound,
        member: &Member,
        mut part: ConsensusParticipant,
        kind: ConsensusCallKind,
        question: &str,
        context: &str,
    ) -> Result<(), BoardError> {
        let body = text::consensus_ask_body(round_of(round), kind, &round.title, question, context);
        let message = self.consensus_tell(member, MessageKind::Note, &body)?;
        await_reply(&mut part);
        part.asked_kind = Some(reply_kind(kind));
        part.asked_prompt = (kind != ConsensusCallKind::First).then(|| question.to_owned());
        part.asked_message_id = Some(message.id);
        Ok(self.ledger.consensus_participant_set(&part, self.now())?)
    }

    /// Asks participants of the open round a further question, or to check a claim. What was opened
    /// stays open. One that still owes a reply is not asked: the new question would take the place of
    /// the one it was asked, which nobody would answer.
    fn consensus_ask_again(&self, project: &Project, ask: &ConsensusAsk) -> Result<ConsensusRound, BoardError> {
        if ask.title.is_some() || ask.parent.is_some() || ask.replace {
            return refused("a follow-up or a check goes on with the open round: it takes no title, parent or replace");
        }
        let mut round = self.consensus_active(project, ask.round)?;
        if round.opened_at_ms.is_none() {
            return refused(format!("round {} is not open yet: first positions are still awaited", round.number));
        }
        let Some(question) = given(ask.question.as_deref()) else {
            return refused("say what to ask");
        };
        let of_a_routine = round.origin == ConsensusOrigin::Routine;
        if of_a_routine || ask.kind == ConsensusCallKind::Followup {
            if round.followup_count >= FOLLOWUPS_A_TURN {
                return refused(if of_a_routine {
                    "you already asked once more on this routine's round. Close it with your synthesis"
                } else {
                    "you already followed up on your own since the user last wrote to you. Bring the user what you \
                     have; after their next message you may follow up again. A check of a claim is always possible"
                });
            }
            round.followup_count += 1;
        }

        let mut parts: HashMap<i64, ConsensusParticipant> =
            self.ledger.consensus_participants(round.id)?.into_iter().map(|part| (part.member_id, part)).collect();
        let members = self.ledger.members(project.id)?;
        let may_be_asked: Vec<&Member> = members
            .iter()
            .filter(|member| (of_a_routine || member.in_consensus) && parts.contains_key(&member.id))
            .collect();
        let mut asked = named(&may_be_asked, &ask.to)?;
        let owes = |member: &&Member| awaited(&parts[&member.id]);
        if ask.to.is_empty() {
            asked.retain(|member| parts[&member.id].role == ConsensusParticipantRole::Targeted && !owes(member));
        }
        let owing: Vec<&str> = asked.iter().copied().filter(owes).map(|member| member.name.as_str()).collect();
        if !owing.is_empty() {
            return refused(format!(
                "still awaited in round {}: the reply of {}. Wait for it, or name others",
                round.number,
                text::at_names(&owing)
            ));
        }
        if asked.is_empty() {
            return refused(format!(
                "nobody in round {} can be asked now: whoever was asked still owes a reply, or left the group",
                round.number
            ));
        }

        let context = given(ask.context.as_deref()).unwrap_or_default();
        let before = round.clone();
        let names: Vec<&str> = asked.iter().map(|member| member.name.as_str()).collect();
        let label = match ask.kind {
            ConsensusCallKind::Verify => format!("Claim to verify, asked of {}", text::at_names(&names)),
            _ => format!("Follow-up question to {}", text::at_names(&names)),
        };
        round.context = text::consensus_context_with(&before.context, &label, &format!("{question}\n\n{context}"));
        self.ledger.consensus_round_update(&round, self.now())?;

        for member in asked {
            let Some(part) = parts.remove(&member.id) else { continue };
            // One not asked before, or one that replied before an amendment, was not told all of it.
            let context = if part.seen_version < round.version {
                let known = self.consensus_context(&before, Reader::Participant(member.id))?;
                let whole = format!("{}\n\n{known}", round.question);
                text::consensus_context_with(context, "The round as it is now", &whole)
            } else {
                context.to_owned()
            };
            self.consensus_ask_one(&round, member, part, ask.kind, question, &context)?;
        }
        if of_a_routine {
            self.routine_waits_on(&round)?;
        }
        Ok(round)
    }

    /// Adds to what the active round asked, as its next version, and tells only those whose reply
    /// is awaited. Who already replied is not woken: their reply keeps the version it was given at.
    pub fn consensus_amend(
        &self,
        caller: &Caller,
        project: &Project,
        number: Option<u32>,
        body: &str,
    ) -> Result<ConsensusRoundView, BoardError> {
        Self::coordinator_only(caller, "amend a consensus round")?;
        let Some(body) = given(Some(body)) else {
            return refused("an amendment says what changes");
        };
        self.ledger.atomic(|| {
            let now = self.now();
            let mut round = self.consensus_active(project, number)?;
            if round.origin == ConsensusOrigin::Routine {
                return refused(format!(
                    "round {} is a routine's: it asks what the user wrote down, and is not amended",
                    round.number
                ));
            }
            round.version += 1;
            let label = format!("Amendment (version {})", round.version);
            round.context = text::consensus_context_with(&round.context, &label, body);
            self.ledger.consensus_round_update(&round, now)?;
            for mut part in self.ledger.consensus_participants(round.id)?.into_iter().filter(awaited) {
                await_reply(&mut part);
                self.ledger.consensus_participant_set(&part, now)?;
                if let Some(member) = self.ledger.member(part.member_id)? {
                    let body = text::consensus_amendment_body(round_of(&round), body);
                    self.consensus_tell(&member, MessageKind::Note, &body)?;
                }
            }
            self.consensus_view(&round, Reader::Coordinator)
        })
    }

    /// Writes a topic down for later. The active round goes on as it was.
    pub fn consensus_note(
        &self,
        caller: &Caller,
        project: &Project,
        title: &str,
        question: &str,
        context: Option<&str>,
    ) -> Result<ConsensusRoundView, BoardError> {
        Self::coordinator_only(caller, "note a topic for the Consensus Group")?;
        self.ledger.atomic(|| {
            let round =
                self.consensus_write_down(project, given(Some(title)), given(Some(question)), given(context))?;
            self.consensus_view(&round, Reader::Coordinator)
        })
    }

    /// Ends the active round, and keeps the synthesis with it. A routine's round ends with one alone,
    /// once its replies were given: it is what the person is brought.
    pub fn consensus_close(
        &self,
        caller: &Caller,
        project: &Project,
        number: Option<u32>,
        synthesis: Option<&str>,
    ) -> Result<ConsensusRoundView, BoardError> {
        Self::coordinator_only(caller, "close a consensus round")?;
        self.ledger.atomic(|| {
            let mut round = self.consensus_active(project, number)?;
            round.synthesis = given(synthesis).map(str::to_owned);
            if round.origin == ConsensusOrigin::Manual {
                self.consensus_end(&mut round)?;
            } else if round.opened_at_ms.is_none() {
                return refused(format!(
                    "round {} is a routine's, and its replies are still awaited: they come to you once they are in",
                    round.number
                ));
            } else if round.synthesis.is_none() {
                return refused(format!(
                    "round {} is a routine's: close it with your synthesis, which goes to the user's Inbox",
                    round.number
                ));
            } else {
                self.routine_finish(&mut round)?;
            }
            self.consensus_view(&round, Reader::Coordinator)
        })
    }

    pub(super) fn consensus_end(&self, round: &mut ConsensusRound) -> Result<(), BoardError> {
        let now = self.now();
        round.state = ConsensusRoundState::Closed;
        round.closed_at_ms = Some(now);
        Ok(self.ledger.consensus_round_update(round, now)?)
    }

    /// Writes a round down as a noted topic: what a new one starts from as well.
    fn consensus_write_down(
        &self,
        project: &Project,
        title: Option<&str>,
        question: Option<&str>,
        context: Option<&str>,
    ) -> Result<ConsensusRound, BoardError> {
        let Some(question) = question else {
            return refused("say what question the group is asked");
        };
        let title = title.map_or_else(|| title_of(question), str::to_owned);
        let noted = NewConsensusRound {
            project_id: project.id,
            title: &title,
            question,
            context: context.unwrap_or_default(),
            state: ConsensusRoundState::Noted,
            parent_round_id: None,
            origin: ConsensusOrigin::Manual,
        };
        Ok(self.ledger.consensus_round_add(&noted, self.now())?)
    }
}

// A participant's calls

impl Board {
    /// The round a participant's call names and its part in it; the active one it takes part in where
    /// none is named. One who has none is told the same whether there is such a round or not.
    fn consensus_part(
        &self,
        caller: &Caller,
        project: &Project,
        number: Option<u32>,
    ) -> Result<(ConsensusRound, ConsensusParticipant), BoardError> {
        let Caller::Member(member) = caller else {
            return Err(BoardError::NotAllowed("only a participant may reply in a consensus round".to_owned()));
        };
        let rounds = match number {
            _ if member.is_consensus_coordinator => Vec::new(),
            Some(number) => self.ledger.consensus_round_numbered(project.id, number)?.into_iter().collect(),
            None => self.ledger.consensus_rounds_active(project.id)?,
        };
        let mut takes_part = Vec::new();
        for round in rounds {
            if let Some(part) = self.ledger.consensus_participant(round.id, member.id)? {
                takes_part.push((round, part));
            }
        }
        if let [(one, _), (other, _), ..] = &takes_part[..] {
            return refused(both_active(one, other));
        }
        if let Some(found) = takes_part.pop() {
            return Ok(found);
        }
        Err(BoardError::NotAllowed(match number {
            Some(number) => format!("you take no part in a consensus round {number}"),
            None => "you take no part in an active consensus round; name the round you mean".to_owned(),
        }))
    }

    /// Records a participant's reply. Says as well whether the round asks something the participant
    /// has not read, an amendment or a further question: then nothing is recorded, and it is given
    /// what is asked now, to reply to in the same turn. A late reply to a round that ended is kept on that round,
    /// and goes nowhere else.
    pub fn consensus_reply(
        &self,
        caller: &Caller,
        project: &Project,
        number: Option<u32>,
        body: &str,
    ) -> Result<(ConsensusRoundView, bool), BoardError> {
        self.ledger.atomic(|| {
            let (mut round, mut part) = self.consensus_part(caller, project, number)?;
            let Some(body) = given(Some(body)) else {
                return refused("a reply says something");
            };
            let reader = Reader::Participant(part.member_id);
            let active = round.state == ConsensusRoundState::Active;
            let Some(kind) = part.asked_kind else {
                return refused(format!("round {} asks nothing of you: you only read it", round.number));
            };
            if active && round.opened_at_ms.is_some() && part.status == ConsensusParticipantStatus::Answered {
                return refused(format!("you already replied to round {}", round.number));
            }
            if active {
                if let Some(asked) = self.consensus_catch_up(&round, &mut part)? {
                    return Ok((asked, true));
                }
            }
            let version = part.seen_version.max(1);
            let now = self.now();
            self.ledger.consensus_entry_add(round.id, part.member_id, version, kind, body, now)?;
            part.status = ConsensusParticipantStatus::Answered;
            self.ledger.consensus_participant_set(&part, now)?;
            if active {
                if round.origin == ConsensusOrigin::Routine {
                    self.routine_replied(&round, part.member_id)?;
                }
                self.consensus_settle(&mut round)?;
            }
            Ok((self.consensus_view(&round, reader)?, false))
        })
    }

    /// Puts a participant's question to the person before the Coordinator at once. Nothing is
    /// opened, and the participant is not reminded until it is asked again. One that has not read
    /// what is asked now is given that first, as with [`Board::consensus_reply`].
    pub fn consensus_clarify(
        &self,
        caller: &Caller,
        project: &Project,
        number: Option<u32>,
        body: &str,
    ) -> Result<(ConsensusRoundView, bool), BoardError> {
        self.ledger.atomic(|| {
            let (round, mut part) = self.consensus_part(caller, project, number)?;
            if round.origin == ConsensusOrigin::Routine {
                return refused(format!(
                    "round {} is a routine's, and the user is not there to ask: go on with what you have, and say in \
                     your reply what you could not find out",
                    round.number
                ));
            }
            let Some(body) = given(Some(body)) else {
                return refused("say what to ask the user");
            };
            if round.state != ConsensusRoundState::Active || !awaited(&part) {
                return refused(format!("round {} awaits no reply of yours", round.number));
            }
            if let Some(asked) = self.consensus_catch_up(&round, &mut part)? {
                return Ok((asked, true));
            }
            let now = self.now();
            let (id, version) = (part.member_id, round.version);
            self.ledger.consensus_entry_add(round.id, id, version, ConsensusEntryKind::Clarification, body, now)?;
            part.status = ConsensusParticipantStatus::WaitingForOwner;
            self.ledger.consensus_participant_set(&part, now)?;
            if let (Some(coordinator), Some(member)) =
                (self.consensus_coordinator(round.project_id)?, self.ledger.member(id)?)
            {
                let body = text::consensus_clarification_body(round_of(&round), &member.name, body);
                self.consensus_tell(&coordinator, MessageKind::Note, &body)?;
            }
            Ok((self.consensus_view(&round, Reader::Participant(id))?, false))
        })
    }

    /// The round as it is now with what it asks of the participant, where that has not read it yet.
    /// It has then.
    fn consensus_catch_up(
        &self,
        round: &ConsensusRound,
        part: &mut ConsensusParticipant,
    ) -> Result<Option<ConsensusRoundView>, BoardError> {
        if part.prompt_read && part.seen_version >= round.version {
            return Ok(None);
        }
        self.consensus_seen(part, round.version)?;
        let mut asked = self.consensus_view(round, Reader::Participant(part.member_id))?;
        if let Some(prompt) = &part.asked_prompt {
            asked.context = text::consensus_context_with(&asked.context, "What the round first asked", &asked.question);
            asked.question = prompt.clone();
        }
        Ok(Some(asked))
    }

    fn consensus_seen(&self, part: &mut ConsensusParticipant, version: u32) -> Result<(), BoardError> {
        part.seen_version = part.seen_version.max(version);
        part.prompt_read = true;
        Ok(self.ledger.consensus_participant_set(part, self.now())?)
    }
}

// The person's calls

impl Board {
    /// Goes on without one participant. What is in stays sealed while another's reply is awaited.
    pub fn consensus_skip(
        &self,
        caller: &Caller,
        project: &Project,
        number: Option<u32>,
        name: &str,
    ) -> Result<ConsensusRoundView, BoardError> {
        Self::person_only(caller, "skip a participant of a consensus round")?;
        self.ledger.atomic(|| {
            let mut round = self.consensus_active(project, number)?;
            let member = self
                .ledger
                .member_by_name(project.id, name)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
            if !self.consensus_stop_waiting(&mut round, LEFT_OUT, |part| part.member_id == member.id)? {
                return refused(format!("round {} awaits no reply of {name}'s", round.number));
            }
            self.consensus_view(&round, Reader::Person)
        })
    }

    /// Opens the round with what is in, and waits for nobody else.
    pub fn consensus_summarize_now(
        &self,
        caller: &Caller,
        project: &Project,
        number: Option<u32>,
    ) -> Result<ConsensusRoundView, BoardError> {
        Self::person_only(caller, "end the wait of a consensus round")?;
        self.ledger.atomic(|| {
            let mut round = self.consensus_active(project, number)?;
            if !self.consensus_stop_waiting(&mut round, LEFT_OUT, |_| true)? {
                return refused(format!("round {} awaits no reply", round.number));
            }
            self.consensus_view(&round, Reader::Person)
        })
    }

    /// Skips each participant `skips` takes whose reply is awaited. Says whether there was one. `why`
    /// is kept with the run of a routine, to be told with its reports.
    pub(super) fn consensus_stop_waiting(
        &self,
        round: &mut ConsensusRound,
        why: &str,
        skips: impl Fn(&ConsensusParticipant) -> bool,
    ) -> Result<bool, BoardError> {
        let mut skipped = false;
        for mut part in self.ledger.consensus_participants(round.id)? {
            if awaited(&part) && skips(&part) {
                part.status = ConsensusParticipantStatus::Skipped;
                self.ledger.consensus_participant_set(&part, self.now())?;
                if round.origin == ConsensusOrigin::Routine {
                    self.routine_no_reply(round, part.member_id, why)?;
                }
                skipped = true;
            }
        }
        if skipped {
            self.consensus_settle(round)?;
        }
        Ok(skipped)
    }

    /// The person wrote to `member`: where it is the Coordinator, it may follow up by itself once
    /// more on its own round; a routine's round goes on without the person. What it is told in its own
    /// terminal counts as well, which the host sees.
    pub fn consensus_person_wrote(&self, member: i64) -> Result<(), BoardError> {
        self.ledger.atomic(|| {
            let Some(member) = self.ledger.member(member)?.filter(|member| member.is_consensus_coordinator) else {
                return Ok(());
            };
            let own = self.ledger.consensus_round_active_of(member.project_id, ConsensusOrigin::Manual)?;
            if let Some(mut round) = own {
                if round.followup_count > 0 {
                    round.followup_count = 0;
                    self.ledger.consensus_round_update(&round, self.now())?;
                }
            }
            Ok(())
        })
    }
}

// What follows by itself

impl Board {
    /// Once no reply is awaited, opens the round and gives the Coordinator what came in.
    fn consensus_settle(&self, round: &mut ConsensusRound) -> Result<(), BoardError> {
        let parts = self.ledger.consensus_participants(round.id)?;
        if parts.iter().any(awaited) {
            return Ok(());
        }
        if round.origin == ConsensusOrigin::Routine {
            return self.routine_settle(round, parts);
        }
        match self.consensus_coordinator(round.project_id)? {
            Some(coordinator) => self.consensus_give_replies(round, parts, &coordinator),
            None => Ok(()),
        }
    }

    /// Gives the Coordinator, in one message, everything that came on a round since it was last given
    /// any. The round is open from then on.
    pub(super) fn consensus_give_replies(
        &self,
        round: &mut ConsensusRound,
        parts: Vec<ConsensusParticipant>,
        coordinator: &Member,
    ) -> Result<(), BoardError> {
        let now = self.now();
        let opens = round.opened_at_ms.is_none();
        let mut replies: Vec<ConsensusEntry> = Vec::new();
        for entry in self.ledger.consensus_entries(round.id)? {
            if entry.id <= round.last_delivered_entry_id {
                continue;
            }
            round.last_delivered_entry_id = entry.id;
            if entry.kind == ConsensusEntryKind::Clarification {
                continue;
            }
            // One that replied again before the round opened thought better: its last word counts.
            if opens {
                replies.retain(|reply| reply.member_id != entry.member_id);
            }
            replies.push(entry);
        }
        replies.sort_by_key(|reply| reply.member_id);
        round.opened_at_ms.get_or_insert(now);
        self.ledger.consensus_round_update(round, now)?;

        let names = self.consensus_names(round.project_id)?;
        let name = |id: i64| names.get(&id).map_or("", String::as_str);
        let mut skipped: Vec<&str> = Vec::new();
        for mut part in parts {
            if part.status == ConsensusParticipantStatus::Skipped && !part.skip_told {
                skipped.push(name(part.member_id));
                part.skip_told = true;
                self.ledger.consensus_participant_set(&part, now)?;
            }
        }
        let replies: Vec<ConsensusReplyText<'_>> = replies
            .iter()
            .map(|reply| ConsensusReplyText {
                member: name(reply.member_id),
                kind: reply.kind,
                version: reply.version,
                body: &reply.body,
            })
            .collect();
        let body = text::consensus_replies_body(round_of(round), &round.title, &replies, &skipped);
        self.consensus_tell(coordinator, MessageKind::Note, &body).map(drop)
    }

    /// A Counsel's turn ended: where it read what a round asked and nothing waits for it to read,
    /// it is reminded of the reply it owes, once. Not while it waits for the person. Where it owes two
    /// rounds a reply, each has a turn of its own.
    pub(super) fn consensus_remind(&self, member: &Member) -> Result<bool, BoardError> {
        for round in self.ledger.consensus_rounds_active(member.project_id)? {
            let owes = self
                .ledger
                .consensus_participant(round.id, member.id)?
                .filter(|part| part.status == ConsensusParticipantStatus::Pending && part.prompt_read && !part.nudged);
            let Some(mut part) = owes else { continue };
            if !self.unread_in(member)?.is_empty() {
                return Ok(false);
            }
            part.nudged = true;
            self.ledger.consensus_participant_set(&part, self.now())?;
            self.consensus_tell(member, MessageKind::Nudge, &text::consensus_reminder_body(round_of(&round)))?;
            return Ok(true);
        }
        Ok(false)
    }

    /// `member` read `message`: where it is what a round asks of it, it has seen that version.
    pub(super) fn consensus_prompt_read(&self, member: &Member, message: &Message) -> Result<(), BoardError> {
        let Some(head) = ConsensusHead::of(&message.body).filter(|_| message.from == Party::Board) else {
            return Ok(());
        };
        if !matches!(head.note, ConsensusNote::Ask(_) | ConsensusNote::Amendment) {
            return Ok(());
        }
        let Some(round) = self.ledger.consensus_round_numbered(message.project_id, head.round.number)? else {
            return Ok(());
        };
        match self.ledger.consensus_participant(round.id, member.id)? {
            Some(mut part) => self.consensus_seen(&mut part, head.round.version),
            None => Ok(()),
        }
    }

    /// Whether what the board wrote of a round is still to be read: not once the round ended, nor
    /// by a participant whose reply is not awaited any more, or that was asked something else since.
    pub(super) fn consensus_note_waits(&self, message: &Message, head: ConsensusHead) -> Result<bool, BoardError> {
        let round = self.ledger.consensus_round_numbered(message.project_id, head.round.number)?;
        let Some(round) = round.filter(|round| round.state == ConsensusRoundState::Active) else {
            return Ok(false);
        };
        match (head.note, message.to) {
            (ConsensusNote::Clarification | ConsensusNote::Replies, _) => Ok(true),
            (_, Party::Member(member)) => {
                let part = self.ledger.consensus_participant(round.id, member)?.filter(awaited);
                Ok(part.and_then(|part| part.asked_message_id).is_some_and(|asked| message.id >= asked))
            }
            _ => Ok(false),
        }
    }

    /// A Counsel leaves the group, or the team: the Coordinator's active round does not wait for its
    /// reply, and ends where it is the Coordinator that leaves. A routine asks Counsels outside the
    /// group as well, and looks after its own round ([`Board::routines_tick`]).
    pub(super) fn consensus_member_leaves(&self, member: &Member) -> Result<(), BoardError> {
        let own = self.ledger.consensus_round_active_of(member.project_id, ConsensusOrigin::Manual)?;
        let Some(mut round) = own else {
            return Ok(());
        };
        if member.is_consensus_coordinator {
            return self.consensus_end(&mut round);
        }
        self.consensus_stop_waiting(&mut round, "it left", |part| part.member_id == member.id).map(drop)
    }

    /// Writes a member a message of the board's about a round.
    fn consensus_tell(&self, to: &Member, kind: MessageKind, body: &str) -> Result<Message, BoardError> {
        let note = NewMessage {
            project_id: to.project_id,
            to: Party::Member(to.id),
            from: Party::Board,
            task_id: None,
            kind,
            body,
            reply_to: None,
            subject_member_id: Some(to.id),
        };
        self.send(&note, self.now())
    }

    pub(super) fn consensus_coordinator(&self, project_id: i64) -> Result<Option<Member>, BoardError> {
        Ok(self.ledger.members(project_id)?.into_iter().find(|member| member.is_consensus_coordinator))
    }

    /// The names of a project's members by id, those who left included.
    pub(super) fn consensus_names(&self, project_id: i64) -> Result<HashMap<i64, String>, BoardError> {
        let members = self.ledger.all_members_in_project(project_id)?;
        Ok(members.into_iter().map(|member| (member.id, member.name)).collect())
    }
}

// Rounds by number, and what each reader is shown

impl Board {
    fn consensus_numbered(&self, project: &Project, number: u32) -> Result<ConsensusRound, BoardError> {
        self.ledger
            .consensus_round_numbered(project.id, number)?
            .ok_or_else(|| BoardError::NotFound(format!("there is no consensus round {number}")))
    }

    /// The active round `number` names, or the only one where it names none.
    fn consensus_active(&self, project: &Project, number: Option<u32>) -> Result<ConsensusRound, BoardError> {
        if let Some(number) = number {
            let round = self.consensus_numbered(project, number)?;
            return match round.state {
                ConsensusRoundState::Active => Ok(round),
                state => refused(format!("round {number} is not active: it is {}", state.word())),
            };
        }
        let mut active = self.ledger.consensus_rounds_active(project.id)?;
        if let [one, other, ..] = &active[..] {
            return refused(both_active(one, other));
        }
        active.pop().map_or_else(|| refused("no consensus round is active"), Ok)
    }

    fn consensus_noted(&self, project: &Project, number: u32) -> Result<ConsensusRound, BoardError> {
        let round = self.consensus_numbered(project, number)?;
        if round.state != ConsensusRoundState::Noted {
            return refused(format!(
                "round {number} is {}: only a noted topic is started. To take it up again, ask with it as the parent",
                round.state.word()
            ));
        }
        Ok(round)
    }

    /// Every round the caller may read but those of routines, by number: the person's and the
    /// Coordinator's are all of them, a participant's those it was in.
    pub fn consensus_list(&self, caller: &Caller, project: &Project) -> Result<Vec<ConsensusRoundView>, BoardError> {
        let reader = reader_of(caller);
        let names = self.consensus_names(project.id)?;
        let mut shown = Vec::new();
        for round in self.ledger.consensus_rounds(project.id)? {
            if self.consensus_reads(reader, round.id)? {
                shown.push(self.consensus_view_named(&round, reader, &names)?);
            }
        }
        read_by(caller, shown.is_empty(), shown)
    }

    /// The last `limit` rounds by number, the active one always among them, with how many there are in
    /// all. For the person and the Coordinator, who read every round.
    pub fn consensus_recent(
        &self,
        caller: &Caller,
        project: &Project,
        limit: usize,
    ) -> Result<(Vec<ConsensusRoundView>, u32), BoardError> {
        let reader = reader_of(caller);
        if matches!(reader, Reader::Participant(_)) {
            return Err(BoardError::NotAllowed("only the user and the Coordinator read every round".to_owned()));
        }
        let names = self.consensus_names(project.id)?;
        let mut rounds = self.ledger.consensus_rounds_recent(project.id, limit)?;
        rounds.sort_by_key(|round| round.number);
        let shown = rounds.iter().map(|round| self.consensus_view_named(round, reader, &names));
        Ok((shown.collect::<Result<_, _>>()?, self.ledger.consensus_rounds_count(project.id)?))
    }

    /// The rounds `query` finds among those the caller may read, how many match in all, and whether
    /// more match below these ([`cf_proto::BoardCall::ConsensusSearch`]).
    pub fn consensus_search(
        &self,
        caller: &Caller,
        project: &Project,
        query: Option<&str>,
        before: Option<u32>,
        limit: Option<u32>,
    ) -> Result<(Vec<ConsensusRoundSummary>, u32, bool), BoardError> {
        let search = |query, before, limit| {
            self.ledger.consensus_rounds_search(project.id, reader_of(caller), query, before, limit)
        };
        let found = search(query, before, limit)?;
        let in_none = found.1 == 0 && search(None, None, Some(1))?.1 == 0;
        read_by(caller, in_none, found)
    }

    /// One round as the caller may read it; the active one where none is named. A participant has
    /// then seen the round's present version.
    pub fn consensus_show(
        &self,
        caller: &Caller,
        project: &Project,
        number: Option<u32>,
    ) -> Result<ConsensusRoundView, BoardError> {
        self.ledger.atomic(|| {
            let (round, reader) = match caller {
                Caller::Member(member) if !member.is_consensus_coordinator => {
                    let (round, mut part) = self.consensus_part(caller, project, number)?;
                    if round.state == ConsensusRoundState::Active && awaited(&part) {
                        self.consensus_seen(&mut part, round.version)?;
                    }
                    (round, Reader::Participant(part.member_id))
                }
                _ => {
                    let round = match number {
                        Some(number) => self.consensus_numbered(project, number)?,
                        None => self.consensus_active(project, None)?,
                    };
                    (round, reader_of(caller))
                }
            };
            self.consensus_view(&round, reader)
        })
    }

    /// Whether `reader` may read a round at all.
    fn consensus_reads(&self, reader: Reader, round_id: i64) -> Result<bool, BoardError> {
        Ok(match reader {
            Reader::Person | Reader::Coordinator => true,
            Reader::Participant(member) => self.ledger.consensus_participant(round_id, member)?.is_some(),
        })
    }

    /// The earlier round `round` takes up again, where `reader` may read that one too: a Counsel that
    /// joined the group since is told neither what it concluded nor that there was one.
    fn consensus_parent(&self, round: &ConsensusRound, reader: Reader) -> Result<Option<ConsensusRound>, BoardError> {
        let Some(id) = round.parent_round_id else {
            return Ok(None);
        };
        Ok(if self.consensus_reads(reader, id)? { self.ledger.consensus_round(id)? } else { None })
    }

    /// The context `reader` has `round`'s question with: that of the round, and what the earlier round
    /// it takes up concluded. The latter is never written into the round, which others read as well.
    ///
    /// Counsels a routine asks apart from each other stay so from one run to the next: each is given its
    /// own last report alone, as is one whose earlier round brought no synthesis.
    pub(super) fn consensus_context(&self, round: &ConsensusRound, reader: Reader) -> Result<String, BoardError> {
        let Some(parent) = self.consensus_parent(round, reader)? else {
            return Ok(round.context.clone());
        };
        let apart = self.routine_asks_apart(round)?;
        let told = match (&parent.synthesis, reader) {
            (Some(synthesis), _) if !apart => Some(("Synthesis saved with", synthesis.clone())),
            (_, Reader::Participant(member)) if round.origin == ConsensusOrigin::Routine => {
                self.consensus_report(parent.id, member)?.map(|report| ("Your last report, of", report))
            }
            _ => None,
        };
        Ok(match told {
            Some((what, said)) => {
                let label = format!("{what} round {}, \"{}\"", parent.number, parent.title);
                text::consensus_context_with(&round.context, &label, &said)
            }
            None => round.context.clone(),
        })
    }

    /// What `member` reported on a round: the last position it wrote. Only where it wrote none, its last
    /// answer to a further question, which may be no more than a yes.
    fn consensus_report(&self, round_id: i64, member: i64) -> Result<Option<String>, BoardError> {
        let entries = self.ledger.consensus_entries(round_id)?.into_iter();
        let report = entries
            .filter(|entry| entry.member_id == member && entry.kind != ConsensusEntryKind::Clarification)
            .max_by_key(|entry| (entry.kind == ConsensusEntryKind::Position, entry.id));
        Ok(report.map(|entry| entry.body))
    }

    /// `round` as `reader` may read it. Until it opens, a position is its writer's and the person's
    /// alone, and a participant is told of no other. What a terminal says now is the host's to add
    /// for the person ([`ConsensusParticipantView::live_state`]).
    fn consensus_view(&self, round: &ConsensusRound, reader: Reader) -> Result<ConsensusRoundView, BoardError> {
        self.consensus_view_named(round, reader, &self.consensus_names(round.project_id)?)
    }

    /// As [`Self::consensus_view`], with the names of the project's members read already.
    fn consensus_view_named(
        &self,
        round: &ConsensusRound,
        reader: Reader,
        names: &HashMap<i64, String>,
    ) -> Result<ConsensusRoundView, BoardError> {
        let name = |id: i64| names.get(&id).cloned().unwrap_or_default();
        let open = round.opened_at_ms.is_some();
        let own = |member: i64| match reader {
            Reader::Participant(own) => open || own == member,
            Reader::Person | Reader::Coordinator => true,
        };
        let entries = self.ledger.consensus_entries(round.id)?;
        let participants = self
            .ledger
            .consensus_participants(round.id)?
            .into_iter()
            .filter(|part| own(part.member_id))
            .map(|part| ConsensusParticipantView {
                member: name(part.member_id),
                role: part.role,
                status: part.status,
                live_state: at_rest(part.status),
                block_reason: None,
                seen_version: part.seen_version,
                answered_version: entries
                    .iter()
                    .rev()
                    .find(|entry| entry.member_id == part.member_id && entry.kind != ConsensusEntryKind::Clarification)
                    .map(|entry| entry.version),
            })
            .collect();
        let sealed = |entry: &ConsensusEntry| {
            !open && reader == Reader::Coordinator && entry.kind != ConsensusEntryKind::Clarification
        };
        Ok(ConsensusRoundView {
            number: round.number,
            title: round.title.clone(),
            question: round.question.clone(),
            context: self.consensus_context(round, reader)?,
            version: round.version,
            state: round.state,
            followup_count: round.followup_count,
            opened_at_ms: round.opened_at_ms,
            synthesis: round.synthesis.clone(),
            parent: self.consensus_parent(round, reader)?.map(|parent| parent.number),
            created_at_ms: round.created_at_ms,
            updated_at_ms: round.updated_at_ms,
            closed_at_ms: round.closed_at_ms,
            participants,
            entries: entries
                .iter()
                .filter(|entry| own(entry.member_id) && !sealed(entry))
                .map(|entry| ConsensusEntryView {
                    member: name(entry.member_id),
                    kind: entry.kind,
                    version: entry.version,
                    body: entry.body.clone(),
                    created_at_ms: entry.created_at_ms,
                })
                .collect(),
        })
    }
}

/// What a participant is shown as where nothing is known of its terminal.
fn at_rest(status: ConsensusParticipantStatus) -> ConsensusParticipantLiveState {
    match status {
        ConsensusParticipantStatus::Pending => ConsensusParticipantLiveState::Idle,
        ConsensusParticipantStatus::WaitingForOwner => ConsensusParticipantLiveState::WaitingForOwner,
        ConsensusParticipantStatus::Answered => ConsensusParticipantLiveState::Answered,
        ConsensusParticipantStatus::Skipped => ConsensusParticipantLiveState::Skipped,
        ConsensusParticipantStatus::Observer => ConsensusParticipantLiveState::Observer,
    }
}
