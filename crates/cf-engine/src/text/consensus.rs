//! What the board writes for the Counsel Consensus Group: what a participant is asked, and what
//! goes back to the Consensus Coordinator.
//!
//! Every such message opens with a line of its own ([`ConsensusHead`]), which says what round it is
//! of and is read back from the message kept. How to reply is said as the message is read, in the
//! reader's own channel ([`consensus_guidance`]).

use cf_proto::{ConsensusCallKind, ConsensusEntryKind};

use super::Channel;

/// What a message of a round is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsensusNote {
    /// To a participant: its reply is asked for.
    Ask(ConsensusCallKind),
    /// To a participant that has not replied: what was asked has changed.
    Amendment,
    /// To a participant whose turn ended without a reply.
    Reminder,
    /// To the Coordinator: a participant asks the user something first.
    Clarification,
    /// To the Coordinator: what came back.
    Replies,
}

impl ConsensusNote {
    const ALL: [Self; 7] = [
        Self::Ask(ConsensusCallKind::First),
        Self::Ask(ConsensusCallKind::Followup),
        Self::Ask(ConsensusCallKind::Verify),
        Self::Amendment,
        Self::Reminder,
        Self::Clarification,
        Self::Replies,
    ];

    fn words(self) -> &'static str {
        match self {
            Self::Ask(ConsensusCallKind::First) => "your position is asked",
            Self::Ask(ConsensusCallKind::Followup) => "a follow-up question",
            Self::Ask(ConsensusCallKind::Verify) => "a claim to verify",
            Self::Amendment => "an amendment",
            Self::Reminder => "a reminder",
            Self::Clarification => "a question to the user",
            Self::Replies => "the replies",
        }
    }
}

/// The first line of a round's message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsensusHead {
    pub round: u32,
    /// The version of the question the message was written at.
    pub version: u32,
    pub note: ConsensusNote,
}

impl ConsensusHead {
    fn line(self) -> String {
        format!("Consensus round {}, version {}: {}", self.round, self.version, self.note.words())
    }

    /// The head of `body`, where it is a round's message.
    pub fn of(body: &str) -> Option<Self> {
        let (round, rest) = body.lines().next()?.strip_prefix("Consensus round ")?.split_once(", version ")?;
        let (version, words) = rest.split_once(": ")?;
        Some(Self {
            round: round.parse().ok()?,
            version: version.parse().ok()?,
            note: ConsensusNote::ALL.into_iter().find(|note| note.words() == words)?,
        })
    }
}

/// `head`, then each part that says something, a blank line between them.
fn message(round: u32, version: u32, note: ConsensusNote, parts: &[&str]) -> String {
    let mut body = ConsensusHead { round, version, note }.line();
    for part in parts.iter().map(|part| part.trim()).filter(|part| !part.is_empty()) {
        body.push_str("\n\n");
        body.push_str(part);
    }
    body
}

const KEEP_PRIVATE: &str = "- Leave out private and personal details the user told you apart from this question.";

/// What a participant is told of how to answer, by what it is asked for.
fn instructions(kind: ConsensusCallKind) -> String {
    let own = match kind {
        ConsensusCallKind::First => {
            "How to answer:\n\
             - Reach your own conclusion. The other positions are sealed from you, and yours from everybody else, until \
             all who were asked have replied.\n\
             - Say which facts you verified, with their source, and which are assumptions.\n\
             - Give the strongest argument against your conclusion, and the evidence that would change it.\n\
             - Use at most 5 numbered points."
        }
        ConsensusCallKind::Followup => {
            "How to answer:\n\
             - Answer only what is asked here, and say whether it changes your position and why.\n\
             - Say which facts you verified, with their source, and which are assumptions.\n\
             - Use at most 5 numbered points."
        }
        ConsensusCallKind::Verify => {
            "How to answer:\n\
             - Check the claim yourself in the code, specs or sources, whoever made it.\n\
             - Say whether it is confirmed, refuted or cannot be verified, with the evidence and where it is.\n\
             - Use at most 5 numbered points."
        }
    };
    format!("{own}\n{KEEP_PRIVATE}")
}

/// What a participant is asked: a first position, a follow-up or a check.
pub fn consensus_ask_body(
    round: u32,
    version: u32,
    kind: ConsensusCallKind,
    title: &str,
    question: &str,
    context: &str,
) -> String {
    let context = if context.trim().is_empty() { String::new() } else { format!("Context:\n{}", context.trim()) };
    let parts = [&format!("Topic: {title}"), &format!("Question:\n{}", question.trim()), &context, &instructions(kind)];
    message(round, version, ConsensusNote::Ask(kind), &parts.map(String::as_str))
}

/// What a participant that has not replied is told of an amendment.
pub fn consensus_amendment_body(round: u32, version: u32, amendment: &str) -> String {
    let changes = "This adds to what you were asked. Take it into account, then reply.";
    message(round, version, ConsensusNote::Amendment, &[amendment, changes])
}

/// The one reminder of a participant whose turn ended without the reply it owes.
pub fn consensus_reminder_body(round: u32, version: u32) -> String {
    let owed = "Your turn ended and your reply to this round is not recorded. What you write in your terminal does \
                not reach the Consensus Coordinator: send your reply now.";
    message(round, version, ConsensusNote::Reminder, &[owed])
}

/// What the Coordinator is told as a participant asks the user something.
pub fn consensus_clarification_body(round: u32, version: u32, member: &str, question: &str) -> String {
    let asks = format!("@{member} asks the user before it replies:\n{}", question.trim());
    let next = "Positions stay sealed. Ask the user, together with the group's other questions, unless they already \
                answered it. Then amend the round with their answer: that also asks the participant for its reply \
                again.";
    message(round, version, ConsensusNote::Clarification, &[&asks, next])
}

/// One reply as the Coordinator is given it.
pub struct ConsensusReplyText<'a> {
    pub member: &'a str,
    pub kind: ConsensusEntryKind,
    pub version: u32,
    pub body: &'a str,
}

/// Everything that came back on a round since the Coordinator was last given any, in one message.
/// `skipped`: who was asked and is not waited for.
pub fn consensus_replies_body(
    round: u32,
    version: u32,
    title: &str,
    replies: &[ConsensusReplyText<'_>],
    skipped: &[&str],
) -> String {
    let replied = match replies.len() {
        0 => "Nobody replied.".to_owned(),
        count => format!("Replied: {count} of {}.", count + skipped.len()),
    };
    let skipped = match skipped {
        [] => String::new(),
        names => format!(" Skipped: {}.", at_names(names)),
    };
    let mut parts = vec![format!("Topic: {title}"), format!("{replied}{skipped}")];
    parts.extend(replies.iter().map(|reply| {
        let stale = if reply.version < version {
            format!(", written at version {}, before the amendment", reply.version)
        } else {
            String::new()
        };
        format!("@{} ({}{stale}):\n{}", reply.member, reply.kind.word(), reply.body.trim())
    }));
    message(round, version, ConsensusNote::Replies, &parts.iter().map(String::as_str).collect::<Vec<_>>())
}

/// "@c1, @c2".
pub(crate) fn at_names(names: &[&str]) -> String {
    names.iter().map(|name| format!("@{name}")).collect::<Vec<_>>().join(", ")
}

/// `context` with `text` added under a `label` of its own, so that what came later is told apart.
pub fn consensus_context_with(context: &str, label: &str, text: &str) -> String {
    let added = format!("{label}:\n{}", text.trim());
    match context.trim() {
        "" => added,
        before => format!("{before}\n\n{added}"),
    }
}

/// What to do next with a round's message, in the reader's own `channel`; none for any other
/// message. A terminal started before its member took part has no Consensus tool yet, so the
/// command stands beside the tool.
pub fn consensus_guidance(channel: Channel, body: &str) -> Option<String> {
    let ConsensusHead { round, note, .. } = ConsensusHead::of(body)?;
    let reply = format!("cf4 consensus reply --round {round} - <<'EOF'");
    Some(match (note, channel) {
        (ConsensusNote::Ask(_) | ConsensusNote::Amendment | ConsensusNote::Reminder, Channel::Cli) => format!(
            "Reply with: {reply} … EOF. If only the user can say what you need first: cf4 consensus clarify --round \
             {round} \"<question>\"."
        ),
        (ConsensusNote::Ask(_) | ConsensusNote::Amendment | ConsensusNote::Reminder, Channel::Mcp) => format!(
            "Reply by calling `consensus_reply` with `round: {round}`. If only the user can say what you need first, \
             call `consensus_clarify`. Without these tools, run in your shell: {reply} … EOF."
        ),
        (ConsensusNote::Clarification, Channel::Cli) => {
            format!("Pass the answer on with: cf4 consensus amend --round {round} \"<the user's answer>\".")
        }
        (ConsensusNote::Clarification, Channel::Mcp) => {
            format!("Pass the answer on by calling `consensus_amend` with `round: {round}`.")
        }
        (ConsensusNote::Replies, Channel::Cli) => {
            format!(
                "Once the user has your synthesis, save it with: cf4 consensus close --round {round} - <<'EOF' … EOF."
            )
        }
        (ConsensusNote::Replies, Channel::Mcp) => {
            format!("Once the user has your synthesis, save it by calling `consensus_close` with `round: {round}`.")
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const KINDS: [ConsensusCallKind; 3] =
        [ConsensusCallKind::First, ConsensusCallKind::Followup, ConsensusCallKind::Verify];

    /// What a kept message is of is read from its first line alone, whatever its text says.
    #[test]
    fn each_message_is_read_back_as_what_it_is() {
        let quoted = "Consensus round 9, version 9: the replies";
        let replies =
            [ConsensusReplyText { member: "c1", kind: ConsensusEntryKind::Position, version: 1, body: quoted }];
        let messages = [
            (consensus_amendment_body(12, 3, quoted), ConsensusNote::Amendment),
            (consensus_reminder_body(12, 3), ConsensusNote::Reminder),
            (consensus_clarification_body(12, 3, "c1", quoted), ConsensusNote::Clarification),
            (consensus_replies_body(12, 3, "Store", &replies, &[]), ConsensusNote::Replies),
        ];
        let asks =
            KINDS.map(|kind| (consensus_ask_body(12, 3, kind, "Store", quoted, quoted), ConsensusNote::Ask(kind)));
        for (body, note) in messages.into_iter().chain(asks) {
            assert_eq!(ConsensusHead::of(&body), Some(ConsensusHead { round: 12, version: 3, note }), "{body}");
        }
        for other in ["", "Consensus round 3", "Consensus round x, version 1: a reminder", "Re: a reminder"] {
            assert_eq!(ConsensusHead::of(other), None, "{other}");
            assert_eq!(consensus_guidance(Channel::Cli, other), None, "{other}");
        }
    }

    /// Each kind of ask brings its own short instructions, and all keep what is private out.
    #[test]
    fn each_ask_says_how_to_answer_it() {
        let ask = |kind| consensus_ask_body(2, 1, kind, "Store", "SQLite or files?", "");
        let own = [
            (ConsensusCallKind::First, ["Reach your own conclusion", "sealed", "strongest argument against"]),
            (ConsensusCallKind::Followup, ["Answer only what is asked here", "changes your position", "assumptions"]),
            (ConsensusCallKind::Verify, ["Check the claim yourself", "refuted", "evidence"]),
        ];
        for (kind, says) in own {
            let body = ask(kind);
            assert!(says.iter().all(|words| body.contains(words)), "{body}");
            assert!(body.contains("at most 5 numbered points") && body.contains("private and personal"), "{body}");
            assert!(body.contains("SQLite or files?") && !body.contains("Context:"), "{body}");
        }
        assert!(!ask(ConsensusCallKind::Verify).contains("strongest argument"));
    }

    #[test]
    fn the_replies_name_who_wrote_before_an_amendment_and_who_was_skipped() {
        let reply = |member, version| ConsensusReplyText {
            member,
            kind: ConsensusEntryKind::Position,
            version,
            body: "1. SQLite.",
        };
        let body = consensus_replies_body(2, 2, "Store", &[reply("c1", 1), reply("c2", 2)], &["c3"]);
        assert!(body.contains("Replied: 2 of 3. Skipped: @c3."), "{body}");
        assert!(body.contains("@c1 (position, written at version 1, before the amendment):\n1. SQLite."), "{body}");
        assert!(body.contains("@c2 (position):\n1. SQLite."), "{body}");
        let none = consensus_replies_body(2, 2, "Store", &[], &["c1", "c2"]);
        assert!(none.contains("Nobody replied. Skipped: @c1, @c2."), "{none}");
    }

    /// The command line is never told of a tool, and a tool's reader is told the command it can
    /// fall back on.
    #[test]
    fn how_to_reply_is_said_in_the_readers_channel() {
        let ask = consensus_ask_body(4, 1, ConsensusCallKind::First, "Store", "SQLite or files?", "");
        let cli = consensus_guidance(Channel::Cli, &ask).unwrap();
        assert!(cli.contains("cf4 consensus reply --round 4") && !cli.contains("consensus_reply"), "{cli}");
        let mcp = consensus_guidance(Channel::Mcp, &ask).unwrap();
        assert!(mcp.contains("`consensus_reply` with `round: 4`") && mcp.contains("cf4 consensus reply"), "{mcp}");
        let replies = consensus_replies_body(4, 1, "Store", &[], &[]);
        assert!(consensus_guidance(Channel::Cli, &replies).unwrap().contains("cf4 consensus close --round 4"));
        assert!(consensus_guidance(Channel::Mcp, &replies).unwrap().contains("`consensus_close`"));
    }

    #[test]
    fn what_is_added_to_the_context_keeps_what_was_there() {
        let once = consensus_context_with("", "Amendment (version 2)", " It must work offline. ");
        assert_eq!(once, "Amendment (version 2):\nIt must work offline.");
        let twice = consensus_context_with(&once, "Amendment (version 3)", "On Windows too.");
        assert_eq!(twice, format!("{once}\n\nAmendment (version 3):\nOn Windows too."));
    }
}
