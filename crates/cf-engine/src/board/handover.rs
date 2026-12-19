use cf_ledger::{
    BackupHold, EarlierConversation, HandoffOutcome, HeldWhy, Member, Message, NewMessage, Party, Project,
    RefusalCoverage, SaidConversation, Sayer, StopProtection, StopRun, Task,
};
use cf_proto::board::{message_label, task_label, PERSON};
use cf_proto::{MemberRole, MessageKind, TaskState};

use super::{
    reads_diagnostics, refused, state_word, Attention, Board, BoardError, Caller, Cause, RefusalCause, SwitchCause,
    Switching, Trouble,
};
use crate::delivery::GaveUp;
use crate::text;

/// Maximum itemized open board items listed directly in a Switch handover (`SW-03`).
const OPEN_WORK_MAX: usize = 12;
/// Maximum characters for a question or task title in Switch handover summary lines.
const HANDOVER_ITEM_MAX: usize = 200;
/// Maximum characters for a quoted principal message or terminal excerpt in a Switch handover.
const HANDOVER_EXCERPT_MAX: usize = 300;
/// Maximum characters for a quoted follow-up acknowledgment.
const HANDOVER_ACK_MAX: usize = 80;

/// Single-line normalized excerpt bounded to `max_chars` characters.
fn compact_excerpt(raw: &str, max_chars: usize) -> String {
    let cleaned = text::said_clean(raw).unwrap_or_default();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let keep = max_chars.saturating_sub(1);
    let prefix: String = collapsed.chars().take(keep).collect();
    format!("{}…", prefix.trim_end())
}

/// Normalizes a phrase for short-acknowledgment detection: trims, collapses whitespace, lowercases,
/// and strips outer punctuation.
fn normalize_ack_phrase(raw: &str) -> String {
    let stripped_edge = |c: char| {
        c.is_whitespace() || matches!(c, '.' | '!' | '?' | ',' | ';' | ':' | '…' | '"' | '\'' | '(' | ')' | '-')
    };
    let trimmed = raw.trim_matches(stripped_edge);
    trimmed
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches(stripped_edge)
        .to_owned()
}

fn is_single_ack(phrase: &str) -> bool {
    matches!(
        phrase,
        "" | "ok"
            | "okay"
            | "k"
            | "kk"
            | "yes"
            | "yep"
            | "yeah"
            | "yup"
            | "y"
            | "sure"
            | "fine"
            | "alright"
            | "all right"
            | "right"
            | "got it"
            | "understood"
            | "noted"
            | "roger"
            | "ack"
            | "acknowledged"
            | "proceed"
            | "please proceed"
            | "continue"
            | "please continue"
            | "go"
            | "go ahead"
            | "please go ahead"
            | "go for it"
            | "carry on"
            | "keep going"
            | "move forward"
            | "let's go"
            | "lets go"
            | "do it"
            | "yes please"
            | "sounds good"
            | "looks good"
            | "lgtm"
            | "sgtm"
            | "good"
            | "great"
            | "nice"
            | "perfect"
            | "awesome"
            | "cool"
            | "works for me"
            | "thanks"
            | "thank you"
            | "thx"
            | "ty"
            | "appreciate it"
            | "approved"
            | "approve"
            | "agreed"
            | "agree"
            | "confirmed"
            | "confirm"
            | "ship it"
            | "done"
    )
}

/// Whether `text` is a short acknowledgment (like "OK", "proceed", "Yes, sounds good!") that should
/// never erase the preceding substantive user/principal request in a handover (`SW-03`).
pub(crate) fn is_short_ack(raw: &str) -> bool {
    let norm = normalize_ack_phrase(raw);
    if is_single_ack(&norm) {
        return true;
    }
    // Two-part acknowledgments such as "ok, proceed", "yes, sounds good", "thanks, go ahead!".
    let prefixes = [
        "ok",
        "okay",
        "yes",
        "yep",
        "yeah",
        "sure",
        "alright",
        "all right",
        "great",
        "good",
        "nice",
        "perfect",
        "sounds good",
        "looks good",
        "got it",
        "understood",
        "thanks",
        "thank you",
        "lgtm",
        "approved",
        "agreed",
    ];
    for prefix in prefixes {
        if let Some(rest) = norm.strip_prefix(prefix) {
            if rest.is_empty()
                || rest.starts_with(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | '!' | ';' | ':' | '-'))
            {
                let tail = normalize_ack_phrase(rest);
                if is_single_ack(&tail) {
                    return true;
                }
            }
        }
    }
    false
}

struct OwnedBoardWords {
    request: String,
    follow_up: Option<String>,
    answered: bool,
}

impl OwnedBoardWords {
    fn as_ref(&self) -> text::BoardWords<'_> {
        text::BoardWords { request: &self.request, follow_up: self.follow_up.as_deref(), answered: self.answered }
    }
}

struct OwnedRecentTerminal {
    request: Option<String>,
    follow_up: Option<String>,
    last_reply: Option<String>,
    unanswered: bool,
}

impl OwnedRecentTerminal {
    fn as_ref(&self) -> text::RecentTerminal<'_> {
        text::RecentTerminal {
            request: self.request.as_deref(),
            follow_up: self.follow_up.as_deref(),
            last_reply: self.last_reply.as_deref(),
            unanswered: self.unanswered,
        }
    }
}

/// Extracts a bounded recent-conversation snippet from `said_of` (only `Person` and `Agent` turns,
/// never raw `Tool` or `Reasoning` dumps, and never letting a short ack hide the prior request).
fn recent_terminal_from(said: &[SaidConversation]) -> Option<OwnedRecentTerminal> {
    let mut dialogue: Vec<(Sayer, &str)> = Vec::new();
    for conv in said {
        for line in &conv.lines {
            if !matches!(line.who, Sayer::Person | Sayer::Agent) {
                continue;
            }
            let trimmed = line.text.trim();
            if trimmed.is_empty() || text::is_pointer(trimmed) {
                continue;
            }
            dialogue.push((line.who, trimmed));
        }
    }
    if dialogue.is_empty() {
        return None;
    }
    let last_person_idx = dialogue.iter().rposition(|(who, _)| *who == Sayer::Person);
    let last_agent_idx = dialogue.iter().rposition(|(who, _)| *who == Sayer::Agent);
    let unanswered = last_person_idx.is_some_and(|p| last_agent_idx.is_none_or(|a| p > a));
    let (request, follow_up) = match last_person_idx {
        Some(p_idx) => {
            let latest = dialogue[p_idx].1;
            if is_short_ack(latest) {
                let prior = dialogue[..p_idx]
                    .iter()
                    .rev()
                    .find(|(who, text)| *who == Sayer::Person && !is_short_ack(text))
                    .map(|(_, text)| *text);
                match prior {
                    Some(req) => (
                        Some(compact_excerpt(req, HANDOVER_EXCERPT_MAX)),
                        Some(compact_excerpt(latest, HANDOVER_ACK_MAX)),
                    ),
                    None => (Some(compact_excerpt(latest, HANDOVER_EXCERPT_MAX)), None),
                }
            } else {
                (Some(compact_excerpt(latest, HANDOVER_EXCERPT_MAX)), None)
            }
        }
        None => (None, None),
    };
    let last_reply =
        last_agent_idx.map(|a_idx| compact_excerpt(dialogue[a_idx].1, HANDOVER_EXCERPT_MAX)).filter(|s| !s.is_empty());
    if request.is_none() && last_reply.is_none() {
        return None;
    }
    Some(OwnedRecentTerminal { request, follow_up, last_reply, unanswered })
}

enum Transfer {
    Ordinary { manual: bool, skip_notify: Option<Party> },
    Refusal,
}

/// How [`Board::moved_brief`] gives a task to the member it moved to.
#[derive(Debug, Clone, Copy)]
struct MovedBrief {
    /// Opened with where it comes from: a move for a usage or credit limit.
    said_moved: bool,
    /// Its member had begun it: the new one looks for changes it made.
    began: bool,
    /// Made from what the task's history held before this message, the board's record of a
    /// held move ([`HeldMoveRecord::record`]); none: from all of it.
    upto: Option<i64>,
    /// Given back to the very member it was moved from (from the line it waited in): told it is
    /// given back, and that it began the task itself, never as if another member had.
    back: bool,
}

/// The latest held move of a task (QM-05), as the task's history records it
/// ([`Board::held_move_of`]).
pub(super) struct HeldMoveRecord {
    /// The member it was moved from.
    pub(super) from: Member,
    /// The board's record of the move: a note on the task to `from`, about the task as `from` was
    /// given it.
    pub(super) record: i64,
    /// Each member the task was given to before the move, in the order first given.
    pub(super) holders: Vec<i64>,
    /// Each member the task was given to since, in order: the member the move's brief went to
    /// first. None while the move's brief waits in line.
    pub(super) given_since: Vec<i64>,
}

/// Whether `message` is the board's record of a held move (QM-05), in `history`, its task's
/// messages: a note of the board's on the task to a member, about a task message that member
/// was given ([`Board::move_held_task`]).
fn is_move_record(message: &Message, history: &[Message]) -> bool {
    message.kind == MessageKind::Note
        && message.from == Party::Board
        && matches!(message.to, Party::Member(_))
        && message.reply_to.is_some_and(|given| {
            history.iter().any(|told| {
                told.id == given && told.kind == MessageKind::Task && told.withheld.is_none() && told.to == message.to
            })
        })
}

/// A held task's reassignment as [`Board::held_move_current`] finds it, all checked.
struct HeldMove {
    task: Task,
    /// The member it is held on.
    from: Member,
    /// The member named.
    to: Member,
    /// The hold's own stop, which the stage joined.
    stop: StopProtection,
}

/// The host's reply to a held task's reassignment, made from the task as the store records the
/// outcome ([`Board::move_held_task`], [`Board::block_held_move`]): given when, and only when,
/// the stage reserved one.
type HeldReply<'a> = Option<&'a dyn Fn(&Task) -> Result<String, BoardError>>;

/// Formats the refusal heading and optional remaining reset window for provider-refusal notices.
fn refusal_cause_detail(fact: &cf_ledger::Refusal, now: u64) -> String {
    match fact.provider_reset_ms.filter(|&at| at > now) {
        Some(at) => {
            let minutes = at.saturating_sub(now).div_ceil(60_000);
            format!("{}; resets in about {} h {} min", fact.heading, minutes / 60, minutes % 60)
        }
        None => fact.heading.clone(),
    }
}

impl Board {
    /// A Switch of a Chief or a lead, done in one change once its terminal is ended: the
    /// conversation it leaves is kept for its history (by the harness's name for it, where it
    /// had one), it runs on what it is switched to from its next start, on a new conversation,
    /// and the first thing that conversation is brought is the board's hand-over. A message
    /// still needing attention from a cut turn is brought again, after the hand-over. With
    /// `skip_history`, no hand-over is written, but earlier hand-overs are still replaced.
    pub fn member_switch(&self, member_id: i64, switching: &Switching<'_>) -> Result<Member, BoardError> {
        let now = self.now();
        self.ledger.atomic(|| {
            let member = self
                .ledger
                .member(member_id)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member {member_id}")))?;
            let refusal = self.ledger.refusal(member_id, None)?;
            let kept = self.ledger.conversation_of(member.id, None)?;
            let began_at_ms = self.ledger.conversation_began(member.id, None)?;
            self.ledger.earlier_conversation_add(
                member.id,
                &EarlierConversation {
                    harness: kept.as_ref().map_or_else(|| member.harness.clone(), |(harness, _)| harness.clone()),
                    name: kept.as_ref().map(|(_, name)| name.clone()),
                    model: switching.from_model.map(str::to_owned),
                    effort: switching.from_effort.map(str::to_owned),
                    began_at_ms,
                    ended_at_ms: now,
                    cut: switching.cut,
                    task_id: None,
                },
            )?;
            let to = switching.to;
            let rests_no_more;
            if let Some(backup_id) = switching.exchange_with {
                let backup =
                    self.ledger.member(backup_id)?.filter(|b| !b.left && b.backup_of == Some(member.id)).ok_or_else(
                        || BoardError::NotFound(format!("{} has no active backup {backup_id}", member.name)),
                    )?;
                // Exchange runs and launch arguments whole between the standing seat and its backup.
                self.ledger.member_change(member.id, to.harness, to.model, to.effort, to.model_name, to.args)?;
                self.ledger.member_change(
                    backup.id,
                    &member.harness,
                    member.model.as_deref(),
                    member.effort.as_deref(),
                    member.model_name.as_deref(),
                    &member.args,
                )?;
                self.ledger.member_cooldown_clear(member.id)?;
                rests_no_more = true;
                // A quota exchange has no rest. Only the transaction that
                // exchanges the rows can say where the refused runs went.
                self.ledger.refusal_end(member.id, None)?;
                match switching.cause {
                    SwitchCause::ToBackup { by: Party::Board } => {
                        let mut fact = refusal
                            .filter(|r| r.coverage == RefusalCoverage::Blocked)
                            .ok_or_else(|| BoardError::Refused("missing refusal".into()))?;
                        if fact.to_member_id != Some(backup.id)
                            || self.ledger.stop_unproven(member.id, None)?
                            || self.ledger.latest_stop(member.id, None)?.is_none_or(|p| p.proven_at_ms.is_none())
                        {
                            return refused("the Lead exchange is no longer current");
                        }
                        self.ledger.member_cooldown_clear(backup.id)?;
                        fact.coverage = RefusalCoverage::Swapped;
                        // A blocked stop can already have told the person alone.
                        // Preserve the coordinator's notice only if one was sent.
                        fact.told = fact.told
                            && self
                                .lead_hold_notes(&member, fact.at_ms)?
                                .iter()
                                .any(|note| matches!(note.to, Party::Member(_)));
                        self.ledger.refusal_record(&fact)?;
                    }
                    SwitchCause::Failed { cause, cooldown_until_ms } => {
                        self.ledger.member_cooldown_set(backup.id, *cooldown_until_ms, &cause.stored_reason())?;
                    }
                    SwitchCause::ToBackup { .. } | SwitchCause::Person => {
                        self.ledger.member_cooldown_clear(backup.id)?;
                        // A manual exchange while held is the same attempt at recovery
                        // as automatic failover. Record it only once the rows exchange.
                        if let Some(mut fact) = refusal.filter(
                            |f| matches!(f.coverage, RefusalCoverage::Held(why) if why != HeldWhy::AlreadySwapped),
                        ) {
                            fact.coverage = RefusalCoverage::Swapped;
                            fact.to_member_id = Some(backup.id);
                            self.ledger.refusal_record(&fact)?;
                        }
                    }
                }
            } else {
                let args: &[String] = if to.harness == member.harness { to.args } else { &[] };
                self.ledger.member_change(member.id, to.harness, to.model, to.effort, to.model_name, args)?;
                // A rest was for what it ran on: on another harness or model it rests no more.
                rests_no_more = to.harness != member.harness || to.model != member.model.as_deref();
                if rests_no_more {
                    self.ledger.refusal_end(member.id, None)?;
                    self.ledger.member_cooldown_clear(member.id)?;
                }
            }
            self.ledger.conversations_forget_for_member(member.id)?;
            self.ledger.switch_clear(member.id)?;
            // This Switch replaces even a hand-over read in the cut turn. Keep it in history,
            // but leave it out of the cut marker too so host recovery cannot bring it back
            // or attach a notice about it.
            let cut_read = switching
                .read_in_cut_turn
                .map(|id| self.ledger.message(id))
                .transpose()?
                .flatten()
                .filter(|read| read.kind != MessageKind::Handover);
            // A cut turn stays known until the member starts on its new conversation: a later
            // Switch made before then (the project paused) tells it again, in the hand-over that
            // replaces this one.
            if switching.cut {
                self.ledger.turn_cut(
                    member.id,
                    switching.cut_began_ms.unwrap_or(now),
                    cut_read.as_ref().map(|read| read.id),
                    switching.cut_by.code(),
                )?;
            } else {
                self.ledger.turn_ended(member.id)?;
            }
            // A hand-over an earlier Switch wrote and nobody read (switched twice while the
            // project was paused): this one is brought in its place; that one stays on the board.
            self.ledger.handovers_supersede(member.id)?;
            // What it read in the turn cut is brought again, unless it is a question that waits
            // no more: answered, or its task over or deleted (`T-378`).
            let brought_again = match cut_read {
                Some(read) if read.kind != MessageKind::Question || self.question_waits(&read)? => Some(read.id),
                _ => None,
            };
            if let Some(read) = brought_again {
                self.ledger.mark_unread(read)?;
            }
            if !switching.skip_history {
                self.send_handover(&member, switching, kept.as_ref(), brought_again, now)?;
            }
            // What waited in line while it rested goes now, after the hand-over.
            if rests_no_more {
                self.give_next_in_line(member.id)?;
            }
            self.ledger.member(member.id)?.ok_or_else(|| BoardError::NotFound(format!("no team member {member_id}")))
        })
    }

    /// Writes the hand-over of a Switch to the member's new conversation, once its earlier one
    /// is kept and the message it read in a cut turn, `brought_again`, is marked unread
    /// ([`Self::member_switch`]).
    fn send_handover(
        &self,
        member: &Member,
        switching: &Switching<'_>,
        outgoing_conv: Option<&(String, String)>,
        brought_again: Option<i64>,
        now: u64,
    ) -> Result<(), BoardError> {
        let brief = match brought_again {
            Some(read) => match self.ledger.message(read)? {
                Some(message) if message.withheld.is_some() => None,
                Some(message) if matches!(message.from, Party::Member(id) if self.ledger.member(id)?.is_some_and(|m| m.role.is_counsel())) => {
                    None
                }
                Some(message) => {
                    let first: String = message.body.lines().next().unwrap_or_default().chars().take(200).collect();
                    Some((
                        message_label(read),
                        self.party_name(message.from).map(|from| {
                            if from == PERSON {
                                "the user".to_owned()
                            } else {
                                format!("@{from}")
                            }
                        }),
                        first,
                    ))
                }
                None => None,
            },
            None => None,
        };
        let brief = match brief {
            Some((label, from, first)) => Some((label, from?, first)),
            None => None,
        };
        let began = switching.cut_began_ms.map(crate::history::utc);
        let cause_text = match switching.cause {
            SwitchCause::Person => None,
            SwitchCause::ToBackup { by } => Some(match by {
                Party::Person => "switched to its backup by the user".to_owned(),
                Party::Member(id) => format!("switched to its backup by @{}", self.party_name(Party::Member(*id))?),
                Party::Board => "automatically moved to its backup".to_owned(),
            }),
            SwitchCause::Failed { cause, .. } => {
                Some(text::handover_failed_cause(&cause.as_cause(), reads_diagnostics(Some(member.role))))
            }
        };
        let messages = self.ledger.messages_of(member.project_id)?;
        let said_all = self.ledger.said_of(member.id)?;
        // Base `has_history` strictly on ACTUAL recorded history (copied lines in `said_of` or
        // non-withheld board messages to/from this seat), never masked by `EarlierConversation`.
        let has_history = said_all.iter().any(|said| !said.lines.is_empty())
            || messages.iter().any(|message| {
                message.withheld.is_none()
                    && (message.from == Party::Member(member.id) || message.to == Party::Member(member.id))
            });
        // Detect when an outgoing session existed (had a named conversation, was live/used, or was
        // cut) yet zero transcript lines were captured in `said_of` for that outgoing session.
        let outgoing_has_said = match outgoing_conv {
            Some((harness, name)) => said_all
                .iter()
                .any(|said| said.harness == *harness && said.conversation == *name && !said.lines.is_empty()),
            None => false,
        };
        let outgoing_existed = outgoing_conv.is_some() || switching.had_outgoing_session || switching.cut;
        let outgoing_transcript_missing = outgoing_existed && !outgoing_has_said;
        let last_words = self.last_words_to(member, &messages)?;
        let recent_terminal = recent_terminal_from(&said_all);
        let body = text::handover_body(&text::Handover {
            role: member.role,
            name: &member.name,
            from: switching.from_words,
            to: switching.to_words,
            cause: cause_text.as_deref(),
            cut: switching.cut.then(|| text::CutTurn {
                began: began.as_deref(),
                by: switching.cut_by,
                brief: brief.as_ref().map(|(label, from, first)| (label.as_str(), from.as_str(), first.as_str())),
            }),
            last_words: last_words.as_ref().map(OwnedBoardWords::as_ref),
            recent_terminal: recent_terminal.as_ref().map(OwnedRecentTerminal::as_ref),
            active_specs: switching.active_specs,
            open: &self.open_work_of(member)?,
            has_history,
            outgoing_transcript_missing,
        });
        self.send(
            &NewMessage {
                project_id: member.project_id,
                to: Party::Member(member.id),
                from: Party::Board,
                task_id: None,
                kind: MessageKind::Handover,
                body: &body,
                reply_to: None,
                subject_member_id: Some(member.id),
            },
            now,
        )?;
        Ok(())
    }

    /// The last substantive thing a standing member's principal (the Chief for a lead; the user
    /// for the Chief or Counsel) wrote to it on the board, walking back past short acknowledgments
    /// ("OK", "proceed", etc.) so they never erase the request before them (`SW-03`).
    fn last_words_to(&self, member: &Member, messages: &[Message]) -> Result<Option<OwnedBoardWords>, BoardError> {
        let principal = if member.role == MemberRole::Lead {
            Party::Member(self.chief_of(member.project_id)?.id)
        } else {
            Party::Person
        };
        let from_principal: Vec<&Message> = messages
            .iter()
            .filter(|message| {
                message.withheld.is_none() && message.from == principal && message.to == Party::Member(member.id)
            })
            .collect();
        let Some(&last) = from_principal.last() else {
            return Ok(None);
        };
        let answered = messages.iter().any(|message| {
            message.withheld.is_none()
                && message.id > last.id
                && message.from == Party::Member(member.id)
                && message.to == principal
        });
        if is_short_ack(&last.body) {
            if let Some(&prior) =
                from_principal[..from_principal.len() - 1].iter().rev().find(|message| !is_short_ack(&message.body))
            {
                return Ok(Some(OwnedBoardWords {
                    request: compact_excerpt(&prior.body, HANDOVER_EXCERPT_MAX),
                    follow_up: Some(compact_excerpt(&last.body, HANDOVER_ACK_MAX)),
                    answered,
                }));
            }
        }
        Ok(Some(OwnedBoardWords {
            request: compact_excerpt(&last.body, HANDOVER_EXCERPT_MAX),
            follow_up: None,
            answered,
        }))
    }

    /// What is open on the board for a standing seat, prioritized, deduplicated, and bounded (`SW-03`):
    /// (1) unanswered questions to `member`,
    /// (2) `Done` tasks waiting on `member`'s decision,
    /// (3) open tasks assigned to `member`,
    /// (4) open tasks delegated by `member` (excluding self-assigned tasks already in #3),
    /// (5) unread inbox count.
    ///
    /// Counsel owns no tasks and never sees Chief/Lead work or sibling Counsels' messages (`BFR-08`).
    fn open_work_of(&self, member: &Member) -> Result<Vec<String>, BoardError> {
        let mut items = Vec::new();
        if !member.role.is_counsel() {
            // (1) Unanswered questions waiting on `member` (never withheld, never finished/deleted tasks).
            for question in self.ledger.unanswered_questions_to(member.id)? {
                if question.withheld.is_some() || !self.question_waits(&question)? {
                    continue;
                }
                if matches!(question.from, Party::Member(id) if self.ledger.member(id)?.is_some_and(|m| m.role.is_counsel()))
                {
                    continue;
                }
                let on = question.task_id.map(|task| format!(" on {}", task_label(task))).unwrap_or_default();
                let who = self.party_name(question.from)?;
                let first = compact_excerpt(&question.body, HANDOVER_ITEM_MAX);
                items
                    .push(format!("@{who} asks{on}: \"{first}\" (question {}, to answer)", message_label(question.id)));
            }
            let tasks = self.ledger.tasks(member.project_id)?;
            // (2) `Done` tasks waiting on `member`'s decision.
            for task in tasks.iter().filter(|task| task.given_by == Some(member.id) && task.state == TaskState::Done) {
                let label = task_label(task.id);
                let with = match task.assignee {
                    Some(id) if id == member.id => "your".to_owned(),
                    Some(id) => format!("@{}'s", self.party_name(Party::Member(id))?),
                    None => "nobody yet's".to_owned(),
                };
                let title = compact_excerpt(&task.title, HANDOVER_ITEM_MAX);
                items.push(format!("{label} \"{title}\": {with} result waits for your decision"));
            }
            // (3) Open tasks assigned to `member` (including self-assigned tasks, listed once here).
            for task in tasks.iter().filter(|task| {
                task.assignee == Some(member.id)
                    && !matches!(
                        task.state,
                        TaskState::Finished | TaskState::Checked | TaskState::Cancelled | TaskState::Done
                    )
            }) {
                let label = task_label(task.id);
                let title = compact_excerpt(&task.title, HANDOVER_ITEM_MAX);
                items.push(format!("{label} \"{title}\" is yours, {}", state_word(task.state)));
            }
            // (4) Open tasks delegated by `member` to someone else (deduplicates self-assigned tasks).
            for task in tasks.iter().filter(|task| {
                task.given_by == Some(member.id)
                    && task.assignee != Some(member.id)
                    && matches!(
                        task.state,
                        TaskState::Queued
                            | TaskState::Working
                            | TaskState::Waiting
                            | TaskState::Lined
                            | TaskState::Backlog
                            | TaskState::Reopened
                    )
            }) {
                let with = match task.assignee {
                    Some(id) => format!("@{}", self.party_name(Party::Member(id))?),
                    None => "nobody yet".to_owned(),
                };
                let label = task_label(task.id);
                let title = compact_excerpt(&task.title, HANDOVER_ITEM_MAX);
                items.push(format!("{label} \"{title}\" is with {with}, {}", state_word(task.state)));
            }
        }
        if items.len() > OPEN_WORK_MAX {
            let more = items.len() - OPEN_WORK_MAX;
            items.truncate(OPEN_WORK_MAX);
            items.push(format!(
                "... and {more} more open item{} on the board (check the board to see all)",
                if more == 1 { "" } else { "s" }
            ));
        }
        // (5) Unread inbox count (strictly non-withheld messages addressed to `member`).
        let waiting = self.unread_in(member)?.into_iter().filter(|m| m.withheld.is_none()).count();
        if waiting > 0 {
            items.push(format!(
                "{waiting} message{} wait{} for you in your board inbox, brought one at a time",
                if waiting == 1 { "" } else { "s" },
                if waiting == 1 { "s" } else { "" }
            ));
        }
        Ok(items)
    }

    /// What a member's new pane is told of the task the member holds there ([`Board::held_task`]:
    /// its terminal's task), beside what it reads now (`read_now`): a harness that was started
    /// again remembers nothing of it. The task as it was given, each note that sent it back and
    /// that is not among what it reads now, and, when the work is reported, what was reported.
    ///
    /// Nothing when the member holds no task, and nothing when the task itself is among what
    /// it reads now: reading it is being told it. A note that sends a task back is not the
    /// task.
    pub fn standing_task(
        &self,
        member: &Member,
        read_now: &[Message],
        channel: text::Channel,
    ) -> Result<Option<String>, BoardError> {
        let Some(task) = self.held_task(member)? else {
            return Ok(None);
        };
        let told = self.ledger.instructions(member.id, task.id)?;
        let reads_now = |m: &Message| read_now.iter().any(|read| read.id == m.id);
        let Some((given, sent_back)) = told.split_first() else {
            return Ok(None);
        };
        if reads_now(given) {
            return Ok(None);
        }
        if task.blind == Some(true) {
            return Ok(Some(text::standing_task(&task_label(task.id), &task.title, &task.brief, &[], None, channel)));
        }
        let earlier: Vec<&str> =
            sent_back.iter().filter(|note| !reads_now(note)).map(|note| note.body.as_str()).collect();
        let reported = (task.state == TaskState::Done).then(|| task.result.as_deref().unwrap_or(""));
        Ok(Some(text::standing_task(&task_label(task.id), &task.title, &task.brief, &earlier, reported, channel)))
    }

    /// Whoever decides on a worker's task ([`Board::owner_of`]) is told that the worker is
    /// not getting on with it, once: until the worker reports or asks, the task is sent back, or the Chief or the person writes to the worker. Says
    /// whether anything was written. Nothing is, for a member that holds no work under way.
    /// The task is the one of the terminal that is not getting on: `task`'s (none: the
    /// member's oldest).
    pub fn tell_of(&self, member_id: i64, task: Option<i64>, trouble: &Trouble<'_>) -> Result<bool, BoardError> {
        self.tell_of_with_hold(member_id, task, trouble, None)
    }

    /// As [`Self::tell_of`], with the host's current reason a member-wide Start must wait.
    pub fn tell_of_with_hold(
        &self,
        member_id: i64,
        task: Option<i64>,
        trouble: &Trouble<'_>,
        hold: Option<text::StartHold>,
    ) -> Result<bool, BoardError> {
        self.ledger.atomic(|| {
            let Some(member) = self.in_terminal(member_id, task)? else {
                return Ok(false);
            };
            if !member.role.takes_tasks() {
                return Ok(false);
            }
            match self.held_task(&member)? {
                Some(task) => self.tell_of_task(&member, &task, trouble, hold),
                None => Ok(false),
            }
        })
    }

    /// Whether the board may automatically move `seat` to its backup now, returning the backup's
    /// row (rule B3: present, active, not stopped, and not currently resting on cooldown).
    pub fn backup_to_use(&self, seat: &Member) -> Result<Option<Member>, BoardError> {
        if !seat.role.allows_backup() || seat.backup_of.is_some() || seat.left || seat.stopped {
            return Ok(None);
        }
        let Some(backup) = self.ledger.backup_of(seat.id)? else {
            return Ok(None);
        };
        if backup.left || backup.stopped {
            return Ok(None);
        }
        if self.ledger.member_cooldown_active(backup.id, self.now())?.is_some() {
            return Ok(None);
        }
        Ok(Some(backup))
    }

    /// Validates a manual `MemberToBackup` request without mutating ledger state. Does not
    /// reject a resting backup: rule B5 clears its rest on manual switch. The host is consulted
    /// only for the advice in an already refused switch to a stopped backup (`start_hold`).
    pub fn member_to_backup_with_hold(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        start_hold: impl FnOnce(i64) -> Option<text::StartHold>,
    ) -> Result<(Member, Member), BoardError> {
        let member = self
            .ledger
            .member_by_name(project.id, name)?
            .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
        if let Some(of_id) = member.backup_of {
            let of = self.party_name(Party::Member(of_id))?;
            return refused(format!("{name} is {of}'s backup: name {of}"));
        }
        if !member.role.allows_backup() {
            return refused(if member.role.outlives_tasks() {
                match caller {
                    Caller::Person => format!("{name} has one seat: switch what it runs on (cf4 team switch {name} …)"),
                    Caller::Member(_) => format!("{name} has one seat: only the user can switch what it runs on"),
                }
            } else {
                format!("{name} is an image designer and has no backup")
            });
        }
        match caller {
            Caller::Person => {}
            Caller::Member(c) if c.standing() && c.role == MemberRole::Chief && c.project_id == project.id => {}
            Caller::Member(c) if c.standing() && c.role == MemberRole::Lead && c.project_id == project.id => {
                let owns_active = member.role.takes_tasks()
                    && self
                        .ledger
                        .open_tasks_of(member.id)?
                        .iter()
                        .any(|task| self.owner_of(task).is_ok_and(|owner| owner == Party::Member(c.id)));
                if !owns_active {
                    return Err(BoardError::NotAllowed(format!(
                        "a lead can only switch a worker holding a task that lead owns (not @{name})"
                    )));
                }
            }
            Caller::Member(_) => {
                return Err(BoardError::NotAllowed(
                    "only the user, the Chief, or a lead owning the worker's task may switch to a backup".to_owned(),
                ));
            }
        }
        let Some(backup) = self.ledger.backup_of(member.id)? else {
            return refused(match caller {
                Caller::Person => format!("{name} has no backup: add one with cf4 team backup {name} …"),
                Caller::Member(_) => format!("{name} has no backup; only the user can add one"),
            });
        };
        if backup.stopped {
            if let Some(hold) = start_hold(backup.id) {
                let role = match caller {
                    Caller::Person => None,
                    Caller::Member(member) => Some(member.role),
                };
                let advice = hold.advice(&backup.name, reader(role, &None));
                return refused(format!("{} is stopped. {advice}", backup.name));
            }
            return refused(match caller {
                Caller::Person => {
                    format!("{} is stopped: start it first (cf4 team start {})", backup.name, backup.name)
                }
                Caller::Member(_) => format!("{} is stopped; only the user can start it", backup.name),
            });
        }
        if member.standing() && self.ledger.switch_of(member.id)?.is_some() {
            return refused(format!("{name} is switching already"));
        }
        Ok((member, backup))
    }

    /// Read-only check whether `task_id` on `member_id` may move to the member's backup, and to
    /// which (`ARCH-03` two-phase failover Phase A; the one rule [`Board::moved_to_backup_with`]
    /// applies too). Taking roles only: a Lead's feature uses in-place run exchange via
    /// [`Board::backup_to_use`], never the task mover.
    ///
    /// Automatic (`allow_named = false`): routed tasks of an unstopped primary, to a backup
    /// [`Board::backup_to_use`] passes. Manual (`allow_named = true`, `cf4 team use-backup`):
    /// named tasks too, off a stopped primary as well, to any unstopped backup, resting or not.
    pub fn failover_candidate(
        &self,
        member_id: i64,
        task_id: i64,
        allow_named: bool,
    ) -> Result<Option<Member>, BoardError> {
        let Some(task) = self.ledger.task(task_id)? else {
            return Ok(None);
        };
        let under_way = matches!(task.state, TaskState::Queued | TaskState::Working | TaskState::Waiting);
        if (!allow_named && task.route.is_none()) || task.assignee != Some(member_id) || !under_way {
            return Ok(None);
        }
        // A manual move goes on off a stopped primary: the person stopped it to move its work.
        let Some(member) = self.ledger.member(member_id)?.filter(|member| {
            member.role.takes_tasks() && member.backup_of.is_none() && !member.left && (allow_named || !member.stopped)
        }) else {
            return Ok(None);
        };
        let backup = if allow_named {
            // A resting backup is taken all the same: the move clears its rest (rule B5).
            self.ledger.backup_of(member.id)?.filter(|backup| !backup.left && !backup.stopped)
        } else {
            self.backup_to_use(&member)?
        };
        let Some(backup) = backup else {
            return Ok(None);
        };
        if task.blind == Some(true) && self.member_blocks_blind(&backup) {
            return Ok(None);
        }
        Ok(self.ledger.open_task_of(backup.id)?.is_none().then_some(backup))
    }

    /// Only the configured backup can take a refused task. Named and continued
    /// work qualify too. This grants none of a manual move's exceptions.
    pub fn refusal_backup(&self, member: &Member, task: i64) -> Result<Result<Member, HeldWhy>, BoardError> {
        if member.backup_of.is_some()
            || self.ledger.task_refusal(task)?.is_some_and(|r| matches!(r.coverage, RefusalCoverage::Moved(_)))
        {
            return Ok(Err(HeldWhy::AlreadyMoved));
        }
        let backup = match self.refusal_reserve(member)? {
            Ok(backup) => backup,
            Err(why) => return Ok(Err(why)),
        };
        if self.ledger.task(task)?.is_some_and(|t| t.blind == Some(true)) && self.member_blocks_blind(&backup) {
            return Ok(Err(HeldWhy::BackupHeld(BackupHold::Other)));
        }
        Ok(Ok(backup))
    }

    /// The configured backup alone, ignoring historical quota rows. A
    /// standing Lead and a managed task share exactly this check.
    pub fn refusal_reserve(&self, member: &Member) -> Result<Result<Member, HeldWhy>, BoardError> {
        let Some(backup) = self.ledger.backup_of(member.id)? else {
            let left = self
                .ledger
                .all_members_in_project(member.project_id)?
                .iter()
                .any(|b| b.left && b.backup_of == Some(member.id));
            return Ok(Err(if left { HeldWhy::BackupLeft } else { HeldWhy::NoBackup }));
        };
        if backup.stopped {
            return Ok(Err(HeldWhy::BackupStopped));
        }
        if let Some(other) = self.ledger.open_task_of(backup.id)? {
            return Ok(Err(HeldWhy::BackupBusy(other.id)));
        }
        if let Some(rest) = self.ledger.member_cooldown_active(backup.id, self.now())? {
            let hold = match rest.reason.as_str() {
                "model unavailable or moved" | "its model is unavailable or has been moved" => BackupHold::Model,
                "repeated harness errors" => BackupHold::Errors,
                _ => BackupHold::Other,
            };
            return Ok(Err(HeldWhy::BackupHeld(hold)));
        }
        Ok(Ok(backup))
    }

    /// The caller rechecks its host conditions in the same transaction. The
    /// ledger requires a proven stop of this stage before assignment or relay.
    pub fn move_refused_task(&self, task: i64, stage: i64) -> Result<Option<Member>, BoardError> {
        self.move_refused_task_with_said(task, stage, None)
    }

    /// As [`Self::move_refused_task`], carrying the provider's raw words `said` (when available)
    /// for the single `Party::Person` diagnostic note if the backup became ineligible mid-stop.
    pub fn move_refused_task_with_said(
        &self,
        task: i64,
        stage: i64,
        said: Option<&str>,
    ) -> Result<Option<Member>, BoardError> {
        self.ledger.atomic(|| {
            let Some(h) = self
                .ledger
                .pending_handoff_get(task)?
                .filter(|h| h.stage_id == stage && h.asked_by == Party::Board && !h.after_turn && !h.blocked)
            else {
                return Ok(None);
            };
            let Some(member) = self.ledger.member(h.from_member)?.filter(|m| !m.left && !m.stopped) else {
                return Ok(None);
            };
            if !self.work_under_way(member.id, Some(task))? {
                return Ok(None);
            }
            let Some(fact) = self.ledger.refusal(member.id, Some(task))?.filter(|r| {
                r.coverage == RefusalCoverage::Moving
                    && r.stage_id == Some(stage)
                    && r.to_member_id == Some(h.to_member)
            }) else {
                return Ok(None);
            };
            let now = self.now();
            let detail = refusal_cause_detail(&fact, now);
            let cause = Cause::ProviderRefusal {
                kind: RefusalCause::from_ledger(fact.kind),
                detail: &detail,
                said,
                backup_why: None,
            };
            let hold = |why: HeldWhy| -> Result<Option<Member>, BoardError> {
                // Consume this exact proven stage before replacing the moving
                // fact. The coordinator's note and told bit share this commit.
                self.ledger.pending_handoff_finish(
                    task,
                    stage,
                    cf_ledger::HandoffOutcome::MoveNotCommitted,
                    None,
                    now,
                )?;
                self.ledger.refusal_end(member.id, Some(task))?;
                self.ledger.refusal_record(&cf_ledger::Refusal {
                    coverage: RefusalCoverage::Held(why),
                    stage_id: None,
                    ..fact.clone()
                })?;
                self.tell_of(member.id, Some(task), &Trouble::Refused(cause))?;
                Ok(None)
            };
            let backup = match self.refusal_backup(&member, task)? {
                Ok(backup) if backup.id == h.to_member => backup,
                changed => return hold(changed.err().unwrap_or(HeldWhy::BackupLeft)),
            };
            // Only commit the stage as `Moved` once the transfer itself succeeds; if transfer
            // declines (`Ok(None)`), never mark the refusal `Moved` or discard the stage as moved.
            let Some(moved) = self.transfer_to_backup(member.id, task, backup, &cause, Transfer::Refusal)? else {
                return hold(HeldWhy::MoveNotCommitted);
            };
            self.ledger.pending_handoff_finish(task, stage, cf_ledger::HandoffOutcome::Moved, None, now)?;
            Ok(Some(moved))
        })
    }

    /// Commits a one-shot safe failover of an open task held solely because it lacked a backup
    /// (`NoBackup` or `BackupLeft`) after a new eligible backup is configured (`m-6074`).
    ///
    /// Reuses [`Self::refusal_backup`], [`Self::held_by_paused_spec`], [`Self::transfer_to_backup`]
    /// (`Transfer::Refusal`), and the ledger's stop-proof check
    /// ([`cf_ledger::Ledger::pending_handoff_finish`]). Declines cleanly (`Ok(None)`) without
    /// modifying the refusal or sending extra notices if the stage, task, paused-spec state,
    /// hold reason, or backup eligibility changed.
    pub fn move_held_to_new_backup(&self, task: i64, stage: i64) -> Result<Option<Member>, BoardError> {
        self.ledger.atomic(|| {
            let Some(h) = self
                .ledger
                .pending_handoff_get(task)?
                .filter(|h| h.stage_id == stage && h.asked_by == Party::Board && !h.after_turn && !h.blocked)
            else {
                return Ok(None);
            };
            let Some(member) = self.ledger.member(h.from_member)?.filter(|m| !m.left && !m.stopped) else {
                return Ok(None);
            };
            if !self.work_under_way(member.id, Some(task))? {
                return Ok(None);
            }
            let Some(task_row) = self.ledger.task(task)? else {
                return Ok(None);
            };
            if self.held_by_paused_spec(&task_row)? {
                return Ok(None);
            }
            let Some(fact) = self.ledger.refusal(member.id, Some(task))?.filter(|r| {
                matches!(r.coverage, RefusalCoverage::Held(HeldWhy::NoBackup | HeldWhy::BackupLeft))
                    && r.stage_id.is_none()
            }) else {
                return Ok(None);
            };
            let Ok(backup) = self.refusal_backup(&member, task)? else {
                return Ok(None);
            };
            if backup.id != h.to_member {
                return Ok(None);
            }
            let now = self.now();
            let detail = refusal_cause_detail(&fact, now);
            let cause = Cause::ProviderRefusal {
                kind: RefusalCause::from_ledger(fact.kind),
                detail: &detail,
                said: None,
                backup_why: None,
            };
            let Some(moved) = self.transfer_to_backup(member.id, task, backup, &cause, Transfer::Refusal)? else {
                return Ok(None);
            };
            self.ledger.pending_handoff_finish(task, stage, cf_ledger::HandoffOutcome::Moved, None, now)?;
            Ok(Some(moved))
        })
    }

    /// Durable notice when failover to a backup was held because the previous terminal's process
    /// tree could not be confirmed stopped (`ARCH-03`), preventing concurrent writers in the
    /// shared project folder.
    pub fn failover_blocked_notice(
        &self,
        member_id: i64,
        task_id: i64,
        backup_name: &str,
        cause: &Cause<'_>,
    ) -> Result<(), BoardError> {
        self.send_blocked_notice(member_id, task_id, |label, holder_name, r| {
            text::failover_blocked_body(label, holder_name, backup_name, cause, r)
        })
    }

    /// Durable notice when reassigning an exhausted unread dispatch (`BCC-01`) was held because
    /// the previous terminal's process tree could not be confirmed stopped, preventing concurrent
    /// writers in the shared project folder.
    pub fn reassignment_blocked_notice(
        &self,
        member_id: i64,
        task_id: i64,
        target_name: &str,
        cause: &Cause<'_>,
    ) -> Result<(), BoardError> {
        self.send_blocked_notice(member_id, task_id, |label, holder_name, r| {
            text::reassignment_blocked_body(label, holder_name, target_name, cause, r)
        })
    }

    fn send_blocked_notice(
        &self,
        member_id: i64,
        task_id: i64,
        make_body: impl Fn(&str, &str, text::Reader<'_>) -> String,
    ) -> Result<(), BoardError> {
        self.ledger.atomic(|| {
            let Some(task) = self.ledger.task(task_id)? else {
                return Ok(());
            };
            let Some(member) = self.ledger.member(member_id)? else {
                return Ok(());
            };
            let label = task_label(task.id);
            let now = self.now();
            let owner = self.owner_of(&task)?;
            // Single diagnostic note to `Party::Person` (never duplicated when Person owns it).
            let person_body = make_body(&label, &member.name, text::Reader::Person);
            self.send(
                &NewMessage {
                    project_id: task.project_id,
                    to: Party::Person,
                    from: Party::Board,
                    task_id: Some(task.id),
                    kind: MessageKind::Note,
                    body: &person_body,
                    reply_to: None,
                    subject_member_id: Some(member.id),
                },
                now,
            )?;
            if owner != Party::Person {
                let (reader_role, chief) = self.reader_of(owner, task.project_id)?;
                let owner_body = make_body(&label, &member.name, reader(reader_role, &chief));
                self.send(
                    &NewMessage {
                        project_id: task.project_id,
                        to: owner,
                        from: Party::Board,
                        task_id: Some(task.id),
                        kind: MessageKind::Note,
                        body: &owner_body,
                        reply_to: None,
                        subject_member_id: Some(member.id),
                    },
                    now,
                )?;
            }
            Ok(())
        })
    }

    /// A task its member cannot run, as the host sees it (`cause`), moved to the member's backup.
    pub fn moved_to_backup(
        &self,
        member_id: i64,
        task_id: i64,
        cause: &Cause<'_>,
    ) -> Result<Option<Member>, BoardError> {
        self.moved_to_backup_with(member_id, task_id, cause, false, None)
    }

    /// Moves an active task of a taking member to its configured backup.
    ///
    /// When `allow_named` is `false` (automatic failover), only routed tasks (`--tier`/`--role`)
    /// move and the backup must pass [`Board::backup_to_use`] (active, not stopped, not resting).
    /// When `allow_named` is `true` (manual `MemberToBackup`), named (`--to`) tasks also move,
    /// a resting backup is permitted, and its cooldown is cleared (rule B5).
    ///
    /// The task's owner is told of the move unless it is `skip_notify`: a coordinator whose own
    /// `cf4 team use-backup` moved the task at once, and whose reply already said so.
    pub fn moved_to_backup_with(
        &self,
        member_id: i64,
        task_id: i64,
        cause: &Cause<'_>,
        allow_named: bool,
        skip_notify: Option<Party>,
    ) -> Result<Option<Member>, BoardError> {
        self.ledger.atomic(|| {
            let Some(backup) = self.failover_candidate(member_id, task_id, allow_named)? else {
                return Ok(None);
            };
            if allow_named {
                self.ledger.member_cooldown_clear(backup.id)?;
            }
            self.transfer_to_backup(
                member_id,
                task_id,
                backup,
                cause,
                Transfer::Ordinary { manual: allow_named, skip_notify },
            )
        })
    }

    fn transfer_to_backup(
        &self,
        member_id: i64,
        task_id: i64,
        backup: Member,
        cause: &Cause<'_>,
        transfer: Transfer,
    ) -> Result<Option<Member>, BoardError> {
        self.ledger.atomic(|| {
            let (Some(task), Some(member)) = (self.ledger.task(task_id)?, self.ledger.member(member_id)?) else {
                return Ok(None);
            };
            if task.blind == Some(true) && self.member_blocks_blind(&backup) {
                return Ok(None);
            }
            let now = self.now();
            // Nothing of it is the member's any more: what it had not read, and its conversation.
            let unread: Vec<Message> = self
                .ledger
                .unread_for_member(member.id)?
                .into_iter()
                .filter(|message| message.task_id == Some(task.id))
                .collect();
            self.ledger.mark_read(&unread.iter().map(|message| message.id).collect::<Vec<_>>(), now)?;
            self.ledger.reminder_clear(member.id, Some(task.id))?;
            self.ledger.conversation_archive_one(member.id, task.id, now, true)?;
            self.ledger.task_set_assignee(task.id, Some(backup.id), now)?;
            self.new_round(task.id)?;
            self.ledger.task_set_state(task.id, TaskState::Queued, now)?;
            let label = task_label(task.id);
            let body = self.moved_brief(
                &task,
                &member,
                MovedBrief {
                    said_moved: matches!(transfer, Transfer::Refusal),
                    began: task.state != TaskState::Queued,
                    upto: None,
                    back: false,
                },
            )?;
            self.send(
                &NewMessage {
                    project_id: task.project_id,
                    to: Party::Member(backup.id),
                    from: task.given_by.map_or(Party::Person, Party::Member),
                    task_id: Some(task.id),
                    kind: MessageKind::Task,
                    body: &body,
                    reply_to: None,
                    subject_member_id: None,
                },
                now,
            )?;
            let owner = self.owner_of(&task)?;
            let (manual, skip_notify) = match transfer {
                Transfer::Ordinary { manual, skip_notify } => (manual, skip_notify),
                Transfer::Refusal => (false, None),
            };
            if skip_notify == Some(owner) {
                return Ok(Some(backup));
            }
            let (reader_role, chief) = self.reader_of(owner, task.project_id)?;
            let notice = text::moved_to_backup_body(
                &label,
                &member.name,
                &backup.name,
                cause,
                manual,
                reader(reader_role, &chief),
            );
            self.send(
                &NewMessage {
                    project_id: task.project_id,
                    to: owner,
                    from: Party::Board,
                    task_id: Some(task.id),
                    kind: MessageKind::Note,
                    body: &notice,
                    reply_to: None,
                    subject_member_id: Some(member.id),
                },
                now,
            )?;
            Ok(Some(backup))
        })
    }

    /// The task as a member it moved to is given it, from `from`, the member it was moved from,
    /// made from the task's own history, every member that held it before (each member it was
    /// given to, `from` too):
    /// - the task itself;
    /// - each note that sent it back to one of them, and each note or answer written to one of
    ///   them on it (not the board's, not withheld; read or not), the latest last;
    /// - each question one of them asked on it, in the order asked, with its answer, read or not:
    ///   a decision taken for the task is the new member's too. One still waiting is the new
    ///   member's to be answered.
    ///
    /// Not the brief each of them was given (a move's re-brief is made from the same history):
    /// each decision once. One brief for the board's move to a backup
    /// ([`Board::moved_to_backup_with`], [`Board::move_refused_task`]) and for a held task's
    /// reassignment, given at once ([`Board::move_held_task`]) or later from the line
    /// ([`Board::given_body`]).
    fn moved_brief(&self, task: &Task, from: &Member, how: MovedBrief) -> Result<String, BoardError> {
        // Blind tasks emit ONLY their neutral brief — never prior worker messages, rework notes,
        // refusal/move context, or sibling/prior task history (`B2`).
        if task.blind == Some(true) {
            return Ok(text::task_body(&task_label(task.id), &task.title, &task.brief));
        }
        let history = self.task_history(task)?;
        let before = |message: &Message| how.upto.is_none_or(|upto| message.id < upto);
        // Each time a member held it, in order, with what it was told to do then: the task as
        // given to it (its first brief, or a move's re-brief), then each note that sent it back.
        // A holding begins with a task message to another member than the one before, or to the
        // same one after the board's record of a held move: told by the history's own shape,
        // never by what a message says.
        let mut given: Vec<(i64, Vec<&Message>)> = Vec::new();
        let mut moved_since = false;
        for message in history.iter().filter(|message| before(message)) {
            if is_move_record(message, &history) {
                moved_since = true;
                continue;
            }
            let Party::Member(to) = message.to else { continue };
            if message.kind != MessageKind::Task || message.withheld.is_some() {
                continue;
            }
            match given.last_mut() {
                Some((member, told)) if *member == to && !moved_since => told.push(message),
                _ => given.push((to, vec![message])),
            }
            moved_since = false;
        }
        if !given.iter().any(|(member, _)| *member == from.id) {
            given.push((from.id, Vec::new()));
        }
        let held_it = |party: Party| matches!(party, Party::Member(id) if given.iter().any(|(m, _)| *m == id));
        let asked: Vec<(&Message, Option<&Message>)> = history
            .iter()
            .filter(|message| {
                message.kind == MessageKind::Question
                    && held_it(message.from)
                    && message.withheld.is_none()
                    && before(message)
            })
            .map(|question| {
                let answer = history.iter().find(|message| {
                    message.kind == MessageKind::Answer
                        && message.reply_to == Some(question.id)
                        && message.withheld.is_none()
                });
                (question, answer)
            })
            .collect();
        let label = task_label(task.id);
        let mut body = text::task_body(&label, &task.title, &task.brief);
        if how.said_moved {
            let given =
                if how.back { "Given back to you".to_owned() } else { format!("Moved to you from @{}", from.name) };
            body.insert_str(0, &format!("{given} — same task, same coordinator.\n\n"));
        }
        // The new member is to do the task as it stands, not as it was first given. An answer to
        // a question listed below comes with its question there.
        let sent_back = given.iter().any(|(_, told)| told.len() > 1);
        let mut since: Vec<&Message> = given.iter().flat_map(|(_, told)| told.iter().skip(1).copied()).collect();
        since.extend(history.iter().filter(|message| {
            held_it(message.to)
                && message.from != Party::Board
                && message.withheld.is_none()
                && before(message)
                && match message.kind {
                    MessageKind::Note => true,
                    MessageKind::Answer => !asked.iter().any(|(question, _)| message.reply_to == Some(question.id)),
                    _ => false,
                }
        }));
        since.sort_by_key(|message| message.id);
        if !since.is_empty() {
            let first = given.first().map_or(from.id, |(member, _)| *member);
            body.push_str(&format!(
                "\n\nSince it was given to {}, it was told, the latest last:",
                self.writer_name(Party::Member(first))?
            ));
            for message in &since {
                let who = self.writer_name(message.from)?;
                body.push_str(&match message.kind {
                    MessageKind::Note => text::told_line(&who, "wrote", &message.body),
                    MessageKind::Answer => text::told_line(&who, "answered", &message.body),
                    _ => format!("\n- {}", message.body.trim()),
                });
            }
        }
        if how.began || sent_back {
            body.push_str(&if how.back {
                "\n\nYou began this task and could not go on: look in the project's folder for changes you made, keep what is right, and go on from there.".to_owned()
            } else {
                format!(
                    "\n\n@{} began this task and could not go on: look in the project's folder for changes it made, keep what is right, and go on from there.",
                    from.name
                )
            });
        }
        for (question, answer) in &asked {
            let asker = self.writer_name(question.from)?;
            match answer {
                Some(answer) => body.push_str(&format!(
                    "\n\n{asker} asked {}: \"{}\"; it was answered: {}",
                    message_label(question.id),
                    question.body.trim(),
                    self.answer_as_given(question, answer)?
                )),
                // Answered, the answer comes here: to whoever holds the task by the board's move
                // or by this one ([`Board::carried_to`]).
                None => body.push_str(&format!(
                    "\n\n{asker} asked {}, which waits for its answer: \"{}\". Its answer comes to you.",
                    message_label(question.id),
                    question.body.trim()
                )),
            }
        }
        Ok(body)
    }

    /// What an answer said: as written, when written to its asker; written to whoever held the
    /// task by a move since, the answerer's own words, out of the words that said whose
    /// question it was ([`text::moved_question_answer`]).
    fn answer_as_given(&self, question: &Message, answer: &Message) -> Result<String, BoardError> {
        let (Party::Member(asker), Some(task_id)) = (question.from, question.task_id) else {
            return Ok(answer.body.trim().to_owned());
        };
        if answer.to == question.from {
            return Ok(answer.body.trim().to_owned());
        }
        let Some(asker) = self.ledger.member(asker)? else {
            return Ok(answer.body.trim().to_owned());
        };
        let said = text::moved_question_answer(
            &message_label(question.id),
            &asker.name,
            &task_label(task_id),
            question.body.trim(),
            "",
        );
        Ok(answer.body.strip_prefix(&said).unwrap_or(&answer.body).trim().to_owned())
    }

    /// Every message about a task, to anyone, oldest first: its history.
    pub(super) fn task_history(&self, task: &Task) -> Result<Vec<Message>, BoardError> {
        Ok(self.ledger.task_messages(task.id)?)
    }

    /// The re-brief of a held task given on by whoever asked ([`Board::move_held_task`]), from
    /// `from`, the member it was held on, made from the task's history before `record`, the
    /// board's record of the move: opened with where it comes from, and told to look for changes
    /// `from` made (its attempt began and was refused). The same whether it is given at once or
    /// later from the line, as [`Board::given_body`] gives it. `task` as it is given: its
    /// assignee the member given it. Given back from the line to `from` itself, that member is
    /// told it is given back, and of its own changes as its own.
    pub(super) fn held_moved_brief(&self, task: &Task, from: &Member, record: i64) -> Result<String, BoardError> {
        let back = task.assignee == Some(from.id);
        self.moved_brief(task, from, MovedBrief { said_moved: true, began: true, upto: Some(record), back })
    }

    /// The latest held move of a task (QM-05), as its history records it: the board's record of
    /// the move, a note on the task to the member it was moved from about the task as that member
    /// was given it, with who was given the task before and since. None when no held move was
    /// recorded for it. Read from the task's own messages: no member is looked through.
    pub(super) fn held_move_of(&self, task: &Task) -> Result<Option<HeldMoveRecord>, BoardError> {
        let history = self.task_history(task)?;
        let given_to = |message: &Message| match message.to {
            Party::Member(to) if message.kind == MessageKind::Task && message.withheld.is_none() => Some(to),
            _ => None,
        };
        let record = history.iter().rev().find(|message| is_move_record(message, &history));
        let Some((record, Party::Member(from))) = record.map(|record| (record.id, record.to)) else {
            return Ok(None);
        };
        let Some(from) = self.ledger.member(from)? else {
            return Ok(None);
        };
        let mut holders = Vec::new();
        let mut given_since = Vec::new();
        for message in &history {
            let Some(to) = given_to(message) else { continue };
            if message.id > record {
                given_since.push(to);
            } else if !holders.contains(&to) {
                holders.push(to);
            }
        }
        Ok(Some(HeldMoveRecord { from, record, holders, given_since }))
    }

    /// Whom the answer to `question` reaches, its asker having lost its task by a held move
    /// (QM-05): the member that holds `task` by that move now, when the question was put on
    /// `task` by a member that held it before the move, and asked before it. Since the move, the
    /// task was given only to the member the move gave it to (or will, from the line), then by
    /// the board to that member's backup, in turn: never by anything else. While the task waits
    /// in line its holder is the member whose line it is in. Only a task in hand or in line;
    /// none for any other question.
    pub(super) fn carried_to(&self, question: &Message, task: &Task) -> Result<Option<Member>, BoardError> {
        let (Party::Member(asker), Some(assignee)) = (question.from, task.assignee) else {
            return Ok(None);
        };
        if question.kind != MessageKind::Question
            || question.withheld.is_some()
            || question.task_id != Some(task.id)
            || !(super::in_hand(task.state) || task.state == TaskState::Lined)
        {
            return Ok(None);
        }
        let Some(moved) = self.held_move_of(task)? else {
            return Ok(None);
        };
        if question.id > moved.record || !moved.holders.contains(&asker) {
            return Ok(None);
        }
        let mut holder = None;
        for &to in &moved.given_since {
            holder = match holder {
                None => Some(to),
                Some(held) if held == to => Some(held),
                Some(held) if self.ledger.member(to)?.is_some_and(|backup| backup.backup_of == Some(held)) => Some(to),
                Some(_) => return Ok(None),
            };
        }
        if holder.is_some_and(|holder| holder != assignee) {
            return Ok(None);
        }
        Ok(self.ledger.member(assignee)?.filter(|member| !member.left))
    }

    /// Whether `task` waits in line for the member a held move named (QM-05): that move's fact
    /// stands, naming the member it is assigned to. It is that member's, resting or not: never
    /// given to its backup by the line, as a continuation is not.
    pub(super) fn held_move_waits_for_its_member(&self, task: &Task) -> Result<bool, BoardError> {
        Ok(self.ledger.task_refusal(task.id)?.is_some_and(|fact| {
            matches!(fact.coverage, RefusalCoverage::Moved(by) if by != Party::Board)
                && fact.to_member_id.is_some()
                && fact.to_member_id == task.assignee
        }))
    }

    /// Commits the reassignment of a task held for a usage or credit limit to the member named
    /// (QM-05, QM-A32), once the hold's own stop is confirmed. In one change, kept whole or not
    /// at all; it begins, joins and awaits no stop, launches nothing and calls no host.
    ///
    /// `run` is the hold's own run (its `member_id` the member it is held on, its `task_id` the
    /// task), `to_member` the member named and `stage` the stage the request staged:
    ///
    /// 1. Under the board's turn the host checks the request with [`Board::may_assign_held`] and
    ///    stages it with [`cf_ledger::Ledger::pending_handoff_stage`]: `HandoffRun::Join(run)` of
    ///    the hold's own stop, `asked_by` the caller's party, its reply reserved when an `op_id`
    ///    came with it, replacing (`expected_stage`) a pending or blocked stage of the task,
    ///    whose reserved reply it finishes as superseded. The task's fact stays `held` (a
    ///    blocked one takes the new stage).
    /// 2. The hold's stop is proven (its proof recorded for `run`): in the staging transaction
    ///    or, once a joined wait ended, back under the turn, the host calls this. Unproven, it
    ///    calls [`Board::block_held_move`] instead.
    ///
    /// Before anything is written this checks again, as things are now: [`Board::may_assign_held`]
    /// for the caller, the project, the task's owner, the hold and the member named; that the
    /// task is still given to `run`'s member and the fact is that member's own on it; that the
    /// task's stage is `stage`, current (not blocked, not After turn), from that member, to
    /// `to_member`, asked by the caller; that `run` is the hold's latest stop and the stop the
    /// stage joined; and that its proof is recorded, with no stop of that terminal unproven.
    /// Any other request (stale, superseded, replaced for the same member, cancelled,
    /// unauthorized, not held, blocked under its frozen stage, unproven, another member or run)
    /// is refused, and nothing is written: no move, note, delivery or receipt.
    ///
    /// The move: what the held member had not read on the task is read, its conversation of it
    /// kept for its history, and any older fact on the task ends (an origin it was moved from
    /// before), so this move is the one the task shows. The task keeps its ID, `given_by`,
    /// feature and needs; its route is cleared and it goes to the end of the named member's
    /// line. The task's history keeps the move: the board's record of it, written to the held
    /// member (read: nothing is brought to it), about the task as that member was given it,
    /// saying who asked and whether it is given or waits in line. When the named member's slot
    /// is free, it does not rest, and nothing the task needs is unfinished, the task is given at
    /// once, with the move's re-brief; otherwise it waits in line, given to nobody now, and the
    /// line's own pass gives it later to that member, with the same re-brief (`given_body`), never
    /// to its backup while it rests. An open question of a member that held it is answered to
    /// whoever holds it by this move (`carried_to`). A member coordinator that owns
    /// the task is written the same line, unless it moved the task itself; the person is
    /// written nothing. The held member's slot, freed, is given its next task in line, once, in
    /// FIFO order, also when the member named shares it: never the task moved. Then
    /// [`cf_ledger::Ledger::pending_handoff_finish`] ends the stage `Moved`: the fact becomes
    /// `moved` to the member named, by the caller.
    ///
    /// `reply` is given when the stage reserved a reply, and only then: it makes the reply from
    /// the task exactly as this change records it (assignee, state, the fact `moved`, and what it
    /// waits behind, the work the freed slot was just given included), and that reply finishes
    /// the reservation in the same change. Returns the task as recorded, and that reply.
    pub fn move_held_task(
        &self,
        caller: &Caller,
        project: &Project,
        run: &StopRun,
        to_member: i64,
        stage: i64,
        reply: HeldReply<'_>,
    ) -> Result<(Task, Option<String>), BoardError> {
        self.ledger.atomic(|| {
            let HeldMove { task, from, to, stop } = self.held_move_current(caller, project, run, to_member, stage)?;
            let label = task_label(task.id);
            if task.blind == Some(true) {
                self.refuse_blind_resume_runner(Some(&label), &to)?;
            }
            if stop.proven_at_ms.is_none() || self.ledger.stop_unproven(from.id, Some(task.id))? {
                return refused(format!("{label} was not moved: @{}'s terminal did not confirm its stop", from.name));
            }
            let now = self.now();
            let owner = self.owner_of(&task)?;
            // Nothing of it is the held member's any more: what it had not read, and its conversation.
            let unread: Vec<i64> = self
                .ledger
                .unread_for_member(from.id)?
                .into_iter()
                .filter(|message| message.task_id == Some(task.id))
                .map(|message| message.id)
                .collect();
            self.ledger.mark_read(&unread, now)?;
            self.ledger.reminder_clear(from.id, Some(task.id))?;
            self.ledger.conversation_archive_one(from.id, task.id, now, true)?;
            // An origin it was moved from before, or any older fact on it, is over: this move
            // is the one it shows, and the only one left on it.
            for member in self.ledger.all_members_in_project(project.id)? {
                if member.id != from.id {
                    self.ledger.refusal_end(member.id, Some(task.id))?;
                }
            }
            if task.route.is_some() {
                self.ledger.task_set_route(task.id, None)?;
            }
            self.ledger.task_set_assignee(task.id, Some(to.id), now)?;
            self.new_round(task.id)?;
            self.ledger.task_line_up(task.id, now)?;
            // In line, it holds no slot: whether the named member's slot is free counts the others.
            let given = self.ledger.task_dependencies_unfinished(task.id)?.is_empty()
                && self.ledger.member_cooldown_active(to.id, now)?.is_none()
                && self.slot_is_free(&to)?;
            let there = if given {
                "It finishes there.".to_owned()
            } else {
                format!("It waits in @{}'s line, and finishes there.", to.name)
            };
            let line = format!(
                "{label} is moved from @{} to @{}, as {} asked: it was on hold on @{}. {there}",
                from.name,
                to.name,
                self.writer_name(caller.party())?,
                from.name,
            );
            // The task's history keeps the move, whoever is told of it: the board's record, to
            // the member it was held on, about the task as that member was given it. Read as it
            // is written: that member's terminal of it is ended, and nothing is brought to it.
            let record = self.send(
                &NewMessage {
                    project_id: task.project_id,
                    to: Party::Member(from.id),
                    from: Party::Board,
                    task_id: Some(task.id),
                    kind: MessageKind::Note,
                    body: &line,
                    reply_to: self.ledger.instructions(from.id, task.id)?.last().map(|told| told.id),
                    subject_member_id: Some(from.id),
                },
                now,
            )?;
            self.ledger.mark_read(&[record.id], now)?;
            if given {
                self.ledger.task_set_state(task.id, TaskState::Queued, now)?;
                let task = self.reread(task.id)?;
                self.send(
                    &NewMessage {
                        project_id: task.project_id,
                        to: Party::Member(to.id),
                        from: task.given_by.map_or(Party::Person, Party::Member),
                        task_id: Some(task.id),
                        kind: MessageKind::Task,
                        body: &self.held_moved_brief(&task, &from, record.id)?,
                        reply_to: None,
                        subject_member_id: None,
                    },
                    now,
                )?;
            }
            // A member coordinator is written the one line, unless it moved the task itself; the
            // person never is (QM-05).
            if matches!(owner, Party::Member(_)) && owner != caller.party() {
                self.send(
                    &NewMessage {
                        project_id: task.project_id,
                        to: owner,
                        from: Party::Board,
                        task_id: Some(task.id),
                        kind: MessageKind::Note,
                        body: &line,
                        reply_to: None,
                        subject_member_id: Some(from.id),
                    },
                    now,
                )?;
            }
            // Its slot is free: its next task in line tries it, in FIFO order, in this change, also
            // when it is the named member's own slot (the member it was held on is that member's
            // backup). No other slot, and no other tier. Never the task moved: given above, or in
            // line for the member named, whose move's fact is written only below, this pass
            // cannot tell it waits for that member alone, and must not give it to the held one.
            self.dispatch_next_for_slot_but(from.id, Some(task.id))?;
            let said = self.finish_held_stage(task.id, stage, HandoffOutcome::Moved, reply, now)?;
            Ok((self.reread(task.id)?, said))
        })
    }

    /// Records a held task's reassignment as blocked (QM-A33): the hold's stop did not confirm
    /// (its result unconfirmed, or its proof lost with no wait to join). The same request as
    /// [`Board::move_held_task`], checked again the same way, with the stop the stage joined
    /// unproven. In one change: the stage is kept, frozen, and the fact becomes `blocked` to the
    /// member named, with its stage; the task stays where it is. Nothing else is written: no
    /// note, no delivery. A later request moves it only under a new stage of its own, after
    /// the proof. `reply`, as for [`Board::move_held_task`], from the task as recorded.
    pub fn block_held_move(
        &self,
        caller: &Caller,
        project: &Project,
        run: &StopRun,
        to_member: i64,
        stage: i64,
        reply: HeldReply<'_>,
    ) -> Result<(Task, Option<String>), BoardError> {
        self.ledger.atomic(|| {
            let HeldMove { task, from, stop, .. } = self.held_move_current(caller, project, run, to_member, stage)?;
            if stop.proven_at_ms.is_some() {
                return refused(format!(
                    "{}'s move is not blocked: @{}'s terminal confirmed its stop",
                    task_label(task.id),
                    from.name
                ));
            }
            let said = self.finish_held_stage(task.id, stage, HandoffOutcome::Blocked, reply, self.now())?;
            Ok((self.reread(task.id)?, said))
        })
    }

    /// [`Board::move_held_task`]'s and [`Board::block_held_move`]'s checks, before anything is
    /// written: the request as it stands now.
    fn held_move_current(
        &self,
        caller: &Caller,
        project: &Project,
        run: &StopRun,
        to_member: i64,
        stage: i64,
    ) -> Result<HeldMove, BoardError> {
        let Some(task_id) = run.task_id else {
            return refused("a held task is moved from the run of its own terminal");
        };
        let stale =
            || refused(format!("{}'s move is no longer the one asked for: nothing was done", task_label(task_id)));
        let to = self
            .ledger
            .member(to_member)?
            .filter(|member| member.project_id == project.id && !member.left)
            .ok_or_else(|| BoardError::NotFound(format!("no team member {to_member} is on this board")))?;
        // The caller, the project, the task's owner, the hold, and the member named, as they are now.
        let (task, named, fact) = self.may_assign_held(caller, project, task_id, &to.name)?;
        if named.id != to.id || task.assignee != Some(run.member_id) || fact.member_id != run.member_id {
            return stale();
        }
        let Some(staged) = self.ledger.pending_handoff_get(task_id)? else {
            return stale();
        };
        if staged.stage_id != stage
            || staged.from_member != run.member_id
            || staged.to_member != to.id
            || staged.asked_by != caller.party()
            || staged.after_turn
            || staged.blocked
        {
            return stale();
        }
        // Held, with no stage of its own; or blocked, under this new stage.
        let own = match fact.coverage {
            RefusalCoverage::Held(_) => fact.stage_id.is_none(),
            RefusalCoverage::Blocked => fact.stage_id == Some(stage),
            _ => false,
        };
        if !own {
            return stale();
        }
        let Some(stop) = self
            .ledger
            .latest_stop(run.member_id, Some(task_id))?
            .filter(|stop| stop.run == *run && staged.protection_id == Some(stop.id))
        else {
            return stale();
        };
        let from = self
            .ledger
            .member(run.member_id)?
            .ok_or_else(|| BoardError::NotFound(format!("no team member {}", run.member_id)))?;
        Ok(HeldMove { task, from, to, stop })
    }

    /// Ends a held task's stage with `outcome`, finishing its reserved reply with what `reply`
    /// makes of the task as the outcome records it, in the same change. With no `reply`, the
    /// stage must have reserved none.
    fn finish_held_stage(
        &self,
        task: i64,
        stage: i64,
        outcome: HandoffOutcome,
        reply: HeldReply<'_>,
        now: u64,
    ) -> Result<Option<String>, BoardError> {
        self.ledger.pending_handoff_finish_with(task, stage, outcome, now, || {
            reply.map(|reply| reply(&self.reread(task)?)).transpose()
        })
    }

    /// Whether a member holds work under way in the terminal of `task`: a worker whose task
    /// there is given, being worked on or waiting for an answer. Such a member is told of by
    /// its task, once for each round.
    pub fn work_under_way(&self, member_id: i64, task: Option<i64>) -> Result<bool, BoardError> {
        let Some(member) = self.in_terminal(member_id, task)? else {
            return Ok(false);
        };
        Ok(member.role.takes_tasks()
            && self
                .held_task(&member)?
                .is_some_and(|task| matches!(task.state, TaskState::Queued | TaskState::Working | TaskState::Waiting)))
    }

    /// One notice per incident, deduplicated by the host. This never marks work
    /// as told or a message as unreached.
    pub fn tell_of_board_link(
        &self,
        member_id: i64,
        task: Option<i64>,
        kind: text::BoardLinkNotice,
        hold: Option<text::StartHold>,
    ) -> Result<bool, BoardError> {
        self.ledger.atomic(|| {
            let Some(member) = self.in_terminal(member_id, task)?.filter(|m| !m.left && !m.stopped) else {
                return Ok(false);
            };
            let to = match self.held_task(&member)?.filter(|held| Some(held.id) == task) {
                Some(held) => self.owner_of(&held)?,
                None => self.answers_to(&member, None)?,
            };
            self.send(
                &NewMessage {
                    project_id: member.project_id,
                    to,
                    from: Party::Board,
                    task_id: task,
                    kind: MessageKind::Note,
                    body: &text::board_link_body(
                        &member.name,
                        task.map(task_label).as_deref(),
                        kind,
                        to == Party::Person,
                        hold,
                    ),
                    reply_to: None,
                    subject_member_id: Some(member.id),
                },
                self.now(),
            )?;
            Ok(true)
        })
    }

    /// What was written to a member that holds no work under way (in the terminal of `task`)
    /// did not get to it, and the board has stopped trying: the person is told of the Chief,
    /// since whatever its workers report waits there; the Chief of a
    /// worker. One note each time it is called: whoever calls keeps it to once for
    /// each message that did not arrive. Nothing for a member with work under way there,
    /// which is told of by its task.
    pub fn tell_of_member(
        &self,
        member_id: i64,
        task: Option<i64>,
        why: &str,
        gave_up: GaveUp,
    ) -> Result<bool, BoardError> {
        self.tell_of_member_with_hold(member_id, task, why, gave_up, None)
    }

    /// As [`Self::tell_of_member`], with the same Start advice as [`Self::tell_of_with_hold`].
    pub fn tell_of_member_with_hold(
        &self,
        member_id: i64,
        task: Option<i64>,
        why: &str,
        gave_up: GaveUp,
        hold: Option<text::StartHold>,
    ) -> Result<bool, BoardError> {
        self.ledger.atomic(|| {
            let Some(member) = self.in_terminal(member_id, task)? else {
                return Ok(false);
            };
            if self.work_under_way(member.id, member.scope)? {
                return Ok(false);
            }
            let to = self.answers_to(&member, None)?;
            self.mark_what_did_not_arrive(&member)?;
            let (reader_role, chief) = self.reader_of(to, member.project_id)?;
            self.send(
                &NewMessage {
                    project_id: member.project_id,
                    to,
                    from: Party::Board,
                    task_id: None,
                    kind: MessageKind::Note,
                    body: &text::unread_body_with_hold(
                        &member.name,
                        member.role,
                        why,
                        gave_up,
                        reader(reader_role, &chief),
                        hold,
                    ),
                    reply_to: None,
                    subject_member_id: Some(member.id),
                },
                self.now(),
            )?;
            Ok(true)
        })
    }

    /// Who reads a notice sent `to`: the person, or a coordinator's role, with the project's
    /// Chief's name for a lead to report to (`T-125 F-09`).
    fn reader_of(&self, to: Party, project_id: i64) -> Result<(Option<MemberRole>, Option<String>), BoardError> {
        let role = match to {
            Party::Member(id) => self.ledger.member(id)?.map(|member| member.role),
            Party::Person | Party::Board => None,
        };
        let chief = match role {
            Some(MemberRole::Lead) => Some(self.chief_of(project_id)?.name),
            _ => None,
        };
        Ok((role, chief))
    }

    /// The message that did not get to a member's terminal is the one it is to be brought
    /// next there: it is marked, so that whoever is told now is told again when that message
    /// is read.
    fn mark_what_did_not_arrive(&self, member: &Member) -> Result<(), BoardError> {
        if let Some(head) = self.queue_of(member)?.first() {
            self.ledger.message_set_said_unreached(head.id, true)?;
        }
        Ok(())
    }

    pub(super) fn read_after_all(&self, member: &Member, task: Option<&Task>) -> Result<(), BoardError> {
        let to = self.answers_to(member, task)?;
        self.send(
            &NewMessage {
                project_id: member.project_id,
                to,
                from: Party::Board,
                task_id: task.map(|task| task.id),
                kind: MessageKind::Note,
                body: &text::read_after_all_body(
                    &member.name,
                    member.role,
                    task.map(|task| task_label(task.id)).as_deref(),
                ),
                reply_to: None,
                subject_member_id: Some(member.id),
            },
            self.now(),
        )?;
        Ok(())
    }

    fn tell_of_task(
        &self,
        member: &Member,
        task: &Task,
        trouble: &Trouble<'_>,
        hold: Option<text::StartHold>,
    ) -> Result<bool, BoardError> {
        // Work under way: a task reported done waits for whoever decides, not for its worker.
        let under_way = matches!(task.state, TaskState::Queued | TaskState::Working | TaskState::Waiting);
        if !under_way || task.told {
            return Ok(false);
        }
        // Whoever owns the work is who is told.
        let to = self.owner_of(task)?;
        self.ledger.task_set_told(task.id, true)?;
        if matches!(trouble, Trouble::NotReached { .. }) {
            self.mark_what_did_not_arrive(member)?;
        }
        if let Trouble::Refused(cause) = trouble {
            if let Some(fact) = self.ledger.refusal(member.id, Some(task.id))? {
                if let RefusalCoverage::Held(why) = fact.coverage {
                    if matches!(why, HeldWhy::MoveNotCommitted | HeldWhy::AlreadySwapped) {
                        return Ok(false);
                    }
                    let label = task_label(task.id);
                    let now = self.now();
                    let (reader_role, chief) = self.reader_of(to, member.project_id)?;
                    let owner_body =
                        text::task_held_body(&label, &member.name, why, None, cause, reader(reader_role, &chief));
                    self.send(
                        &NewMessage {
                            project_id: member.project_id,
                            to,
                            from: Party::Board,
                            task_id: Some(task.id),
                            kind: MessageKind::Note,
                            body: &owner_body,
                            reply_to: None,
                            subject_member_id: Some(member.id),
                        },
                        now,
                    )?;
                    // Single technical diagnostic note to `Party::Person` on unrecovered task hold
                    // when a team member owns the task (never duplicated when Person owns it).
                    if to != Party::Person {
                        let person_body =
                            text::task_held_body(&label, &member.name, why, None, cause, text::Reader::Person);
                        self.send(
                            &NewMessage {
                                project_id: member.project_id,
                                to: Party::Person,
                                from: Party::Board,
                                task_id: Some(task.id),
                                kind: MessageKind::Note,
                                body: &person_body,
                                reply_to: None,
                                subject_member_id: Some(member.id),
                            },
                            now,
                        )?;
                    }
                    return Ok(true);
                }
            }
        }
        let label = task_label(task.id);
        let unread = match (task.state, &task.result) {
            (TaskState::Queued, None) => text::Unread::Given,
            (TaskState::Queued, Some(_)) => text::Unread::SentBack,
            _ => text::Unread::Later,
        };
        let (reader_role, chief) = self.reader_of(to, member.project_id)?;
        let now = self.now();
        self.send(
            &NewMessage {
                project_id: member.project_id,
                to,
                from: Party::Board,
                task_id: Some(task.id),
                kind: MessageKind::Note,
                body: &text::trouble_body_with_hold(
                    &text::TroubleWith {
                        task: &label,
                        worker: &member.name,
                        role: member.role,
                        unread,
                        reader: reader(reader_role, &chief),
                        reported_before: task.result.is_some(),
                    },
                    trouble,
                    hold,
                ),
                reply_to: None,
                subject_member_id: Some(member.id),
            },
            now,
        )?;
        // Single technical diagnostic note to `Party::Person` on unrecovered worker failure
        // (harness error or non-rate refusal such as model unavailable) when a team member owns
        // the task. Never sent on rate limits or duplicated when Person owns the task.
        let unrecovered_diagnostic = matches!(
            trouble,
            Trouble::HarnessError(_)
                | Trouble::Refused(Cause::ProviderRefusal {
                    kind: RefusalCause::Usage | RefusalCause::Credit | RefusalCause::ModelUnavailable,
                    ..
                })
        );
        if to != Party::Person && unrecovered_diagnostic {
            let person_body = text::trouble_body_with_hold(
                &text::TroubleWith {
                    task: &label,
                    worker: &member.name,
                    role: member.role,
                    unread,
                    reader: text::Reader::Person,
                    reported_before: task.result.is_some(),
                },
                trouble,
                hold,
            );
            self.send(
                &NewMessage {
                    project_id: member.project_id,
                    to: Party::Person,
                    from: Party::Board,
                    task_id: Some(task.id),
                    kind: MessageKind::Note,
                    body: &person_body,
                    reply_to: None,
                    subject_member_id: Some(member.id),
                },
                now,
            )?;
        }
        Ok(true)
    }

    /// Something was written to a worker by the Chief or the person, or its task was sent
    /// back or answered: a new round. It may be reminded once more, and told of once more.
    pub(super) fn new_round(&self, task_id: i64) -> Result<(), BoardError> {
        self.ledger.task_set_nudged(task_id, false)?;
        // Nobody was told of this round yet. A message that was said not to have arrived
        // stays marked so until it is read: whoever was told hears of it then.
        self.ledger.task_set_told(task_id, false)?;
        self.ledger.task_set_said(task_id, None)?;
        Ok(())
    }

    /// A member's turn ended, in the terminal of `task` (the Chief's or a lead's one terminal,
    /// whatever `task` says; for a member that takes tasks, none is its oldest task's). A
    /// worker whose task there is being worked on, and who has nothing left to read there, is
    /// told once that the task is not finished; silent again after that, whoever decides on
    /// the task is told, once. Says whether anything was written.
    pub fn turn_ended(&self, member_id: i64, task: Option<i64>) -> Result<bool, BoardError> {
        self.turn_ended_saying(member_id, task, None)
    }

    /// As [`Board::turn_ended`], with what the agent said as this turn ended, where its
    /// harness hands that over: its last reply, whole. It is kept with the task, and goes
    /// to whoever decides on it, in the worker's own words, if the worker stays silent.
    pub fn turn_ended_saying(&self, member_id: i64, task: Option<i64>, said: Option<&str>) -> Result<bool, BoardError> {
        self.turn_ended_with(member_id, task, said, false)
    }

    /// As [`Board::turn_ended_saying`], for a harness that hands over the first line of
    /// what the agent said and no more (its own report of the turn's end carries one line).
    /// Both turns of a round end in the same terminal, so what holds for one holds for both.
    pub fn turn_ended_saying_its_first_line(
        &self,
        member_id: i64,
        task: Option<i64>,
        line: Option<&str>,
    ) -> Result<bool, BoardError> {
        self.turn_ended_with(member_id, task, line, true)
    }

    fn turn_ended_with(
        &self,
        member_id: i64,
        task: Option<i64>,
        said: Option<&str>,
        first_line: bool,
    ) -> Result<bool, BoardError> {
        let said = said.and_then(text::said_clean);
        // One change: kept whole, or not at all.
        self.ledger.atomic(|| self.turn_ended_as_one(member_id, task, said.as_deref(), first_line))
    }

    /// Whether the end of a turn in this terminal of a member's would have the board write
    /// something: a worker in the middle of the terminal's task, with nothing to read there and
    /// nothing reported, that was not yet reminded or not yet told of.
    pub fn turn_end_counts(&self, member_id: i64, task: Option<i64>) -> Result<bool, BoardError> {
        let Some(member) = self.in_terminal(member_id, task)? else {
            return Ok(false);
        };
        if member.role == MemberRole::Lead {
            return Ok(!self.to_ask_whether_finished(&member)?.is_empty());
        }
        if !member.role.takes_tasks() {
            return Ok(false);
        }
        let Some(task) = self.held_task(&member)? else {
            return Ok(false);
        };
        Ok(task.state == TaskState::Working && !(task.nudged && task.told) && self.unread_in(&member)?.is_empty())
    }

    /// A standing seat may have read the last instruction before it was
    /// interrupted. Wake it once, without replaying that instruction or
    /// adding a second reminder alongside any unread work.
    pub fn wake_retried_seat(&self, member: &Member) -> Result<bool, BoardError> {
        self.ledger.atomic(|| {
            if !member.standing()
                || !matches!(self.ledger.refusal(member.id, None)?.map(|f| f.coverage), Some(RefusalCoverage::Held(_)))
                || !self.unread_in(member)?.is_empty()
            {
                return Ok(false);
            }
            let task = self.held_task(member)?;
            let (task_id, body) = match task {
                Some(task) if task.state == TaskState::Working && !self.held_by_paused_spec(&task)? => {
                    (Some(task.id), text::started_again_body(&task_label(task.id)))
                }
                None if member.role == MemberRole::Chief => (
                    None,
                    "Your terminal restarted. Check the board and resume any interrupted work still open.".to_owned(),
                ),
                _ => return Ok(false),
            };
            self.send(
                &NewMessage {
                    project_id: member.project_id,
                    to: Party::Member(member.id),
                    from: Party::Board,
                    task_id,
                    kind: MessageKind::Nudge,
                    body: &body,
                    reply_to: None,
                    subject_member_id: Some(member.id),
                },
                self.now(),
            )?;
            Ok(true)
        })
    }

    /// The person is starting a worker's terminal: the one of `task` (none: its oldest). That
    /// begins a new round for that task; a terminal the host starts by itself does not come
    /// this way. While the task is under way and nothing waits to be read there, the worker is
    /// also written one line, about that task, so that the new terminal is told to read and,
    /// with that, is told the task as it stands. Without it the terminal would sit idle: a
    /// terminal is told only of what is unread. Says whether a line was written.
    pub fn started_again(&self, member_id: i64, task: Option<i64>) -> Result<bool, BoardError> {
        self.ledger.atomic(|| {
            let Some(member) = self.in_terminal(member_id, task)? else {
                return Ok(false);
            };
            if !member.role.takes_tasks() {
                return Ok(false);
            }
            let Some(task) = self.held_task(&member)? else {
                return Ok(false);
            };
            // The person started it: a new round for its task. Whatever was told of the
            // terminal that is no more is over, and a new terminal, which remembers
            // nothing, is reminded as any is.
            self.new_round(task.id)?;
            if task.state != TaskState::Working || !self.unread_in(&member)?.is_empty() {
                return Ok(false);
            }
            self.send(
                &NewMessage {
                    project_id: member.project_id,
                    to: Party::Member(member.id),
                    from: Party::Board,
                    task_id: Some(task.id),
                    kind: MessageKind::Nudge,
                    body: &text::started_again_body(&task_label(task.id)),
                    reply_to: None,
                    subject_member_id: Some(member.id),
                },
                self.now(),
            )?;
            Ok(true)
        })
    }

    /// The task of a worker's terminal (`task`; none: its oldest) when it is under way and
    /// nothing waits to be read there: a worker in that state with no terminal for it is
    /// waiting for the person to start it.
    pub fn under_way_with_nothing_to_read(
        &self,
        member: &Member,
        task: Option<i64>,
    ) -> Result<Option<Task>, BoardError> {
        if !member.role.takes_tasks() {
            return Ok(None);
        }
        let member = Member { scope: task, ..member.clone() };
        if !self.unread_in(&member)?.is_empty() {
            return Ok(None);
        }
        Ok(self.held_task(&member)?.filter(|task| task.state == TaskState::Working))
    }

    /// Sends a durable "coordinator needs attention" note that a standing seat cannot continue,
    /// and why ([`Attention::Blocked`]). Whether it was sent: see [`Board::alert_coordinator`].
    pub fn tell_coordinator_attention(&self, member_id: i64, cause: Cause<'_>) -> Result<bool, BoardError> {
        self.tell_coordinator_attention_with_person(member_id, cause, true)
    }

    /// Like [`Board::tell_coordinator_attention`], allowing the caller to suppress the companion
    /// `Party::Person` diagnostic note when `Party::Person` was already notified for the same
    /// incident (e.g. an earlier blocked-stop diagnostic note before late proof arrived).
    pub fn tell_coordinator_attention_with_person(
        &self,
        member_id: i64,
        cause: Cause<'_>,
        notify_person: bool,
    ) -> Result<bool, BoardError> {
        Ok(self.alert_coordinator_inner(member_id, Attention::Blocked(cause), notify_person)?.is_some())
    }

    /// Sends a durable "coordinator needs attention" note about a standing seat (`ARCH-21`): to
    /// the Chief for a Lead, and to the person for the Chief or Counsel. When a Lead has an
    /// unrecovered failure (anything except a temporary rate limit), also sends ONE technical
    /// diagnostic note to `Party::Person` (`m-4431`). Returns the primary note's id, or none
    /// where `member_id` is no standing member.
    pub fn alert_coordinator(&self, member_id: i64, attention: Attention<'_>) -> Result<Option<i64>, BoardError> {
        self.alert_coordinator_inner(member_id, attention, true)
    }

    fn alert_coordinator_inner(
        &self,
        member_id: i64,
        attention: Attention<'_>,
        notify_person: bool,
    ) -> Result<Option<i64>, BoardError> {
        self.ledger.atomic(|| {
            let Some(member) = self.ledger.member(member_id)? else {
                return Ok(None);
            };
            if !member.standing() {
                return Ok(None);
            }
            let to = if member.role == MemberRole::Lead {
                Party::Member(self.chief_of(member.project_id)?.id)
            } else {
                Party::Person
            };
            let hold = self.ledger.refusal(member.id, None)?.and_then(|f| match f.coverage {
                RefusalCoverage::Held(why) => Some(why),
                _ => None,
            });
            let has_backup = member.role == MemberRole::Lead
                && hold.is_none()
                && self.ledger.backup_of(member.id)?.is_some_and(|b| !b.left && !b.stopped);
            let owner_reader = if to == Party::Person { text::Reader::Person } else { text::Reader::Chief };
            let make_body = |r: text::Reader<'_>| match &attention {
                Attention::Blocked(cause) => {
                    let body = text::coordinator_attention_body(member.role, &member.name, cause, has_backup, r);
                    if hold == Some(HeldWhy::AlreadySwapped) {
                        let action = text::lead_blocked_action(&member.name, r == text::Reader::Person);
                        if r == text::Reader::Person {
                            format!("{body}\n{action}")
                        } else {
                            action
                        }
                    } else {
                        body
                    }
                }
                Attention::TurnFailed(cause) => {
                    text::coordinator_turn_failed_body(member.role, &member.name, cause, has_backup, r)
                }
            };
            let now = self.now();
            let sent = self.send(
                &NewMessage {
                    project_id: member.project_id,
                    to,
                    from: Party::Board,
                    task_id: None,
                    kind: MessageKind::Note,
                    body: &make_body(owner_reader),
                    reply_to: None,
                    subject_member_id: Some(member.id),
                },
                now,
            )?;
            let send_person_diagnostic = notify_person
                && to != Party::Person
                && !matches!(attention, Attention::Blocked(Cause::ProviderRefusal { kind: RefusalCause::Rate, .. }));
            if send_person_diagnostic {
                self.send(
                    &NewMessage {
                        project_id: member.project_id,
                        to: Party::Person,
                        from: Party::Board,
                        task_id: None,
                        kind: MessageKind::Note,
                        body: &make_body(text::Reader::Person),
                        reply_to: None,
                        subject_member_id: Some(member.id),
                    },
                    now,
                )?;
            }
            Ok(Some(sent.id))
        })
    }

    fn lead_hold_notes(&self, member: &Member, since: u64) -> Result<Vec<Message>, BoardError> {
        Ok(self
            .ledger
            .seat_notes_since(member.id, since)?
            .into_iter()
            .filter(|note| note.project_id == member.project_id && text::is_lead_hold_note(&note.body))
            .collect())
    }

    /// The first hold already sent both notes. Update them even if read or
    /// the host restarted. Only board notes addressed to the original audience
    /// are eligible. No provider text is copied into the Chief's note.
    pub fn update_lead_blocked(&self, id: i64, since: u64) -> Result<(), BoardError> {
        let Some(member) = self.ledger.member(id)? else { return Ok(()) };
        let chief = Party::Member(self.chief_of(member.project_id)?.id);
        let notes = self.lead_hold_notes(&member, since)?;
        for to in [chief, Party::Person] {
            let Some(note) = notes.iter().find(|note| note.to == to) else { continue };
            let action = text::lead_blocked_action(&member.name, to == Party::Person);
            let body = if to == Party::Person { format!("{}\n{action}", note.body) } else { action };
            self.ledger.message_set_body(note.id, &body)?;
        }
        Ok(())
    }

    /// Adds to the attention note `message_id` about `member_id` that it later completed a turn
    /// ([`text::coordinator_later_turn_line`]), in place: the same note, to the same reader, read
    /// or not as it was, all it said kept. Nobody is told anything new. Whether it was added: not
    /// where it was added already, or the member or the note is gone.
    pub fn note_coordinator_later_turn(&self, member_id: i64, message_id: i64) -> Result<bool, BoardError> {
        self.ledger.atomic(|| {
            let (Some(member), Some(note)) = (self.ledger.member(member_id)?, self.ledger.message(message_id)?) else {
                return Ok(false);
            };
            let line = text::coordinator_later_turn_line(member.role, &member.name);
            if note.body.ends_with(&line) {
                return Ok(false);
            }
            self.ledger.message_set_body(message_id, &format!("{}\n{line}", note.body))?;
            Ok(true)
        })
    }

    /// Sends the board's note about a member's terminal to the person: `body` from the member,
    /// its project, and its task's label where there is one. False where the member or its
    /// project is gone.
    fn tell_person_terminal_note(
        &self,
        member_id: i64,
        task_id: Option<i64>,
        body: impl FnOnce(&Member, &Project, Option<&str>) -> String,
    ) -> Result<bool, BoardError> {
        self.ledger.atomic(|| {
            let Some(member) = self.ledger.member(member_id)? else {
                return Ok(false);
            };
            let Some(project) = self.ledger.project(member.project_id)? else {
                return Ok(false);
            };
            let task = task_id.map(task_label);
            self.send(
                &NewMessage {
                    project_id: member.project_id,
                    to: Party::Person,
                    from: Party::Board,
                    task_id,
                    kind: MessageKind::Note,
                    body: &body(&member, &project, task.as_deref()),
                    reply_to: None,
                    subject_member_id: Some(member.id),
                },
                self.now(),
            )?;
            Ok(true)
        })
    }

    /// Only a blocked automatic exchange needs attention from the person; includes full typed
    /// refusal/harness diagnostics for `Party::Person` (`m-4431`). Returns whether a note was sent.
    pub fn tell_blocked_exchange(&self, id: i64, cause: Option<&Cause<'_>>) -> Result<bool, BoardError> {
        self.ledger.atomic(|| -> Result<bool, BoardError> {
            if self.ledger.refusal(id, None)?.is_some_and(|r| r.coverage == RefusalCoverage::Blocked)
                && self.ledger.refusal_mark_told(id)?
            {
                return self.tell_person_terminal_note(id, None, |m, _, _| text::blocked_exchange_body(&m.name, cause));
            }
            Ok(false)
        })
    }

    /// Sends a single technical diagnostic note to `Party::Person` when a non-refusal automatic
    /// Lead exchange (harness error, unavailable model, sign-in) is blocked on an unconfirmed stop.
    pub fn tell_blocked_exchange_for_failure(&self, id: i64, cause: &Cause<'_>) -> Result<bool, BoardError> {
        self.tell_person_terminal_note(id, None, |m, _, _| text::blocked_exchange_body(&m.name, Some(cause)))
    }

    /// Sends a one-time notice to the person when a Claude Code pane reports via OSC 7501
    /// that it is blocked waiting for one-time folder trust (`TEAM-35`).
    pub fn tell_folder_trust_needed(&self, member_id: i64, task_id: Option<i64>) -> Result<bool, BoardError> {
        self.tell_person_terminal_note(member_id, task_id, |member, project, task| {
            text::folder_trust_body(member.role, &member.name, &project.dir, task)
        })
    }

    /// Tells the person that a prompt the host answered for a member's harness is still open
    /// after its answer: it is not answered again.
    pub fn tell_auto_answer_stuck(
        &self,
        member_id: i64,
        task_id: Option<i64>,
        summary: &str,
    ) -> Result<bool, BoardError> {
        self.tell_person_terminal_note(member_id, task_id, |member, _, task| {
            text::auto_answer_stuck_body(member.role, &member.name, summary, task)
        })
    }

    /// Tells the person that a member's harness waits on a prompt its adapter knows of but not in
    /// the shape it knows, which the host did not answer, and why.
    pub fn tell_auto_answer_unrecognized(
        &self,
        member_id: i64,
        task_id: Option<i64>,
        summary: &str,
        reason: &str,
    ) -> Result<bool, BoardError> {
        self.tell_person_terminal_note(member_id, task_id, |member, _, task| {
            text::auto_answer_unrecognized_body(member.role, &member.name, summary, reason, task)
        })
    }

    /// Tells the person that a member's harness waits on a prompt its adapter could answer, but
    /// held input or a draft in the terminal kept the host from typing past its wait limit.
    pub fn tell_auto_answer_deferred(
        &self,
        member_id: i64,
        task_id: Option<i64>,
        summary: &str,
    ) -> Result<bool, BoardError> {
        self.tell_person_terminal_note(member_id, task_id, |member, _, task| {
            text::auto_answer_deferred_body(member.role, &member.name, summary, task)
        })
    }

    /// Tells the person that a member's harness has waited a while in its own terminal (OSC 7501
    /// `blocked`): on a permission, a question, or input of a kind it did not say.
    pub fn tell_member_blocked(
        &self,
        member_id: i64,
        task_id: Option<i64>,
        kind: Option<cf_proto::BlockedKind>,
        detail: Option<&str>,
    ) -> Result<bool, BoardError> {
        self.tell_person_terminal_note(member_id, task_id, |member, _, task| {
            text::member_blocked_body(member.role, &member.name, kind, detail, task)
        })
    }

    /// Tells the person that a sub-agent inside a member's terminal has waited a while (OSC 7501
    /// child `blocked`): on a permission, a question, or input of a kind it did not say.
    pub fn tell_member_child_blocked(
        &self,
        member_id: i64,
        task_id: Option<i64>,
        child_id: &str,
        kind: Option<cf_proto::BlockedKind>,
        detail: Option<&str>,
    ) -> Result<bool, BoardError> {
        self.tell_person_terminal_note(member_id, task_id, |member, _, task| {
            text::member_child_blocked_body(member.role, &member.name, child_id, kind, detail, task)
        })
    }

    /// A lead's open features eligible for turn-end check (none unread, no delegated tasks still
    /// running, no unanswered question on them).
    fn lead_idle_features(&self, lead: &Member) -> Result<Vec<Task>, BoardError> {
        if !self.unread_in(lead)?.is_empty() || !self.ledger.open_tasks_given_by(lead.id)?.is_empty() {
            return Ok(Vec::new());
        }
        let in_hand = self.ledger.open_task_of(lead.id)?;
        if in_hand.as_ref().is_some_and(|task| task.state != TaskState::Working) {
            return Ok(Vec::new());
        }
        let mut open: Vec<Task> = in_hand.into_iter().collect();
        open.extend(self.ledger.reopened_of(lead.id)?);
        let pending = self.ledger.unanswered_questions_from(lead.id)?;
        if pending.iter().any(|question| question.task_id.is_some_and(|id| open.iter().any(|task| task.id == id))) {
            return Ok(Vec::new());
        }
        open.sort_by_key(|task| task.id);
        Ok(open)
    }

    fn to_ask_whether_finished(&self, lead: &Member) -> Result<Vec<Task>, BoardError> {
        Ok(self.lead_idle_features(lead)?.into_iter().filter(|task| !task.nudged || !task.told).collect())
    }

    /// A lead's turn ended with a feature open and nothing under it: on the first silence it is
    /// nudged once (`finished_yet_body`); if it stays silent again after that nudge, escalates
    /// once to the Chief (`ARCH-21`).
    fn lead_turn_ended(&self, lead: &Member) -> Result<bool, BoardError> {
        let open = self.lead_idle_features(lead)?;
        let not_nudged: Vec<&Task> = open.iter().filter(|t| !t.nudged).collect();
        if let Some(first) = not_nudged.first() {
            for task in &not_nudged {
                self.ledger.task_set_nudged(task.id, true)?;
            }
            let names: Vec<String> = not_nudged.iter().map(|task| task_label(task.id)).collect();
            self.send(
                &NewMessage {
                    project_id: lead.project_id,
                    to: Party::Member(lead.id),
                    from: Party::Board,
                    task_id: Some(first.id),
                    kind: MessageKind::Nudge,
                    body: &text::finished_yet_body(&names),
                    reply_to: None,
                    subject_member_id: Some(lead.id),
                },
                self.now(),
            )?;
            return Ok(true);
        }
        let to_escalate: Vec<&Task> = open.iter().filter(|t| t.nudged && !t.told).collect();
        let Some(first) = to_escalate.first() else {
            return Ok(false);
        };
        for task in &to_escalate {
            self.ledger.task_set_told(task.id, true)?;
        }
        let owner = self.owner_of(first)?;
        let names: Vec<String> = to_escalate.iter().map(|task| task_label(task.id)).collect();
        self.send(
            &NewMessage {
                project_id: lead.project_id,
                to: owner,
                from: Party::Board,
                task_id: Some(first.id),
                kind: MessageKind::Note,
                body: &text::lead_silent_escalation_body(&lead.name, &names),
                reply_to: None,
                subject_member_id: Some(lead.id),
            },
            self.now(),
        )?;
        Ok(true)
    }

    fn turn_ended_as_one(
        &self,
        member_id: i64,
        task: Option<i64>,
        said: Option<&str>,
        first_line: bool,
    ) -> Result<bool, BoardError> {
        let Some(member) = self.in_terminal(member_id, task)? else {
            return Ok(false);
        };
        if member.role == MemberRole::Lead {
            return self.lead_turn_ended(&member);
        }
        if !member.role.takes_tasks() {
            return Ok(false);
        }
        let Some(task) = self.held_task(&member)? else {
            return Ok(false);
        };
        if task.state != TaskState::Working {
            return Ok(false);
        }
        // What it said as its turn ended with nothing reported is what tells what happened:
        // the first such words of a round are kept until it is told of. Kept whatever still
        // waits for it: a worker that did the work and said so, with a line of the Chief's
        // waiting behind its task, is not silent yet, and what it says to that line next
        // is not what it said as it did the work.
        let said_then = match (&task.said, said) {
            (None, Some(said)) if !task.nudged => {
                self.ledger.task_set_said(task.id, Some(said))?;
                Some(said.to_owned())
            }
            (kept, _) => kept.clone(),
        };
        if !self.unread_in(&member)?.is_empty() {
            return Ok(false);
        }
        if task.nudged {
            // Reminded already, and silent again: whoever decides on the task is told,
            // with what the worker said when it did the work and what it said now.
            let trouble = Trouble::Silent { said_then: said_then.as_deref(), said_after: said, first_line };
            return self.tell_of_task(&member, &task, &trouble, None);
        }
        self.ledger.task_set_nudged(task.id, true)?;
        self.send(
            &NewMessage {
                project_id: member.project_id,
                to: Party::Member(member.id),
                from: Party::Board,
                task_id: Some(task.id),
                kind: MessageKind::Nudge,
                body: &text::nudge_body(&task_label(task.id)),
                reply_to: None,
                subject_member_id: Some(member.id),
            },
            self.now(),
        )?;
        Ok(true)
    }
}

/// The [`text::Reader`] of a notice whose recipient [`Board::reader_of`] found.
fn reader(role: Option<MemberRole>, chief: &Option<String>) -> text::Reader<'_> {
    match role {
        None => text::Reader::Person,
        Some(MemberRole::Lead) => text::Reader::Lead { chief: chief.as_deref() },
        Some(_) => text::Reader::Chief,
    }
}
