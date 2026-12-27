//! The Counsel Consensus Group for an agent and for the person (`cf4 consensus`): the tools' schemas,
//! what each takes, and how a round is said.

use std::fmt::Write as _;

use cf_proto::{
    BoardCall, ConsensusCallKind, ConsensusEntryKind, ConsensusParticipantRole, ConsensusParticipantStatus,
    ConsensusParticipantView, ConsensusRoundState, ConsensusRoundSummary, ConsensusRoundView,
    CONSENSUS_SEARCH_DEFAULT_LIMIT, CONSENSUS_SEARCH_MAX_LIMIT,
};
use serde_json::{json, Value};

use crate::args::Command;
use crate::catalog::CatalogError;
use crate::command_line::{limit_of, no_more, one, parse_text_or_source, some_text, text_of, Line, Shape};
use crate::tool_args::ToolArgs;

/// Every `cf4 consensus` command, by the word after `consensus`.
pub(crate) const COMMANDS: &str = "ask, amend, note, close, list, show, reply, clarify, skip, summarize-now";

const KINDS: [(&str, ConsensusCallKind); 3] = [
    ("first", ConsensusCallKind::First),
    ("followup", ConsensusCallKind::Followup),
    ("verify", ConsensusCallKind::Verify),
];

/// The schema of the `consensus_*` tool `name`. It takes no field but those it lists
/// (`additionalProperties: false`). `Null` for any other name.
pub(crate) fn tool_schema(name: &str) -> Value {
    let text = |description: &str| json!({ "type": "string", "description": description });
    let round = |description: &str| json!({ "type": "integer", "minimum": 1, "description": description });
    let the_active = || round("The round's number; the active one when left out. Needed while two are active");
    let (description, properties, required) = match name {
        "consensus_ask" => (
            "Ask the Consensus Group. `first` starts a round: every participant (or those in `to`) replies on its own, \
             and all positions come to your inbox in one message once they are in; end your turn meanwhile. `followup` \
             (at most one of your own per user turn) and `verify` go on with the open round.",
            json!({
                "kind": {
                    "type": "string",
                    "enum": KINDS.map(|(word, _)| word),
                    "description": "What the participants are asked for (default first)"
                },
                "question": text("The question, in the user's own words. Leave it out only to start a noted topic as it was noted"),
                "title": text("Optional short title of a new round"),
                "context": text("Optional facts, constraints and decisions the user gave you, without your view"),
                "to": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional names of the participants who are to reply. Left out: the whole group, or with `followup` and `verify` all who were asked before and owe no reply"
                },
                "round": round("A noted topic to start with `first`, or the open round a follow-up or check is for"),
                "parent": round("With `first`: an earlier round this one takes up again. Its saved synthesis goes along to those who took part in it"),
                "replace": {
                    "type": "boolean",
                    "description": "With `first`: leave the active round for this one. Refused without it while one is active"
                }
            }),
            &[][..],
        ),
        "consensus_amend" => (
            "Add something new to the active question, or pass on the user's answer. Only participants who have not \
             replied are told.",
            json!({ "body": text("What changes"), "round": the_active() }),
            &["body"][..],
        ),
        "consensus_note" => (
            "Write a topic down for later. It starts nothing: start it with `consensus_ask` once the user asks for it.",
            json!({
                "title": text("A short title"),
                "question": text("The question, in the user's own words"),
                "context": text("Optional context to ask it with")
            }),
            &["title", "question"][..],
        ),
        "consensus_close" => (
            "End the active round and save its synthesis. A routine's round takes one, which goes to the user's Inbox.",
            json!({ "synthesis": text("The synthesis as the user was given it"), "round": the_active() }),
            &[][..],
        ),
        "consensus_list" => (
            "List rounds and noted topics, with their state: every one, or with any field the last first.",
            json!({
                "find": text("Words that are each found in what a round asks, what was written on it or its synthesis; or a round's number"),
                "before": round("Only rounds below this number: the last one listed, to go on from there"),
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": CONSENSUS_SEARCH_MAX_LIMIT,
                    "description": format!("How many at most (default {CONSENSUS_SEARCH_DEFAULT_LIMIT})")
                }
            }),
            &[][..],
        ),
        "consensus_show" => (
            "Read one Consensus or routine round: its question and context, who replied, and what is open of it. Sealed \
             positions are not shown.",
            json!({ "round": the_active() }),
            &[][..],
        ),
        "consensus_reply" => (
            "Reply to what the board asked you for a Consensus or routine round. If the round asks something you have not read \
             yet, nothing is recorded and what it asks now comes back: take it into account and reply again in the \
             same turn.",
            json!({ "body": text("Your whole reply"), "round": the_active() }),
            &["body"][..],
        ),
        "consensus_clarify" => (
            "Ask the user what you need to know before you can reply to a Consensus round, then end your turn. The \
             answer arrives in your inbox.",
            json!({ "body": text("Your question to the user"), "round": the_active() }),
            &["body"][..],
        ),
        _ => return Value::Null,
    };
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "properties": properties,
            "required": required
        }
    })
}

/// The board call of the `consensus_*` tool `tool`, its arguments read strictly. The caller has
/// already checked that the tool is offered to the member.
pub(crate) fn call_for(tool: &str, given: &Value) -> Result<BoardCall, CatalogError> {
    let schema = tool_schema(tool);
    let Some(takes) = schema["inputSchema"]["properties"].as_object() else {
        return Err(CatalogError::unknown_tool(tool));
    };
    let args = ToolArgs::of(tool, takes, given)?;
    let needed = |key: &str| args.need(key, |text| Ok(text.to_owned()));
    let round = || args.seq("round");
    Ok(match tool {
        "consensus_ask" => BoardCall::ConsensusAsk {
            kind: args.read("kind", kind_of)?.unwrap_or_default(),
            round: round()?,
            title: args.text("title")?,
            question: args.text("question")?,
            context: args.text("context")?,
            to: args
                .list("to", |name| {
                    name.as_str().map(str::to_owned).ok_or_else(|| "each item must be a name".to_owned())
                })?
                .unwrap_or_default(),
            parent: args.seq("parent")?,
            replace: args.flag("replace")?.unwrap_or(false),
        },
        "consensus_amend" => BoardCall::ConsensusAmend { round: round()?, body: needed("body")? },
        "consensus_note" => BoardCall::ConsensusNote {
            title: needed("title")?,
            question: needed("question")?,
            context: args.text("context")?,
        },
        "consensus_close" => BoardCall::ConsensusClose { round: round()?, synthesis: args.text("synthesis")? },
        "consensus_list" => list_call(args.text("find")?, args.seq("before")?, args.seq("limit")?),
        "consensus_show" => BoardCall::ConsensusShow { round: round()? },
        "consensus_reply" => BoardCall::ConsensusReply { round: round()?, body: needed("body")? },
        _ => BoardCall::ConsensusClarify { round: round()?, body: needed("body")? },
    })
}

/// The call that lists rounds: every one, or those a search finds where anything is asked of it.
pub(crate) fn list_call(query: Option<String>, before: Option<u32>, limit: Option<u32>) -> BoardCall {
    match (query, before, limit) {
        (None, None, None) => BoardCall::ConsensusList,
        (query, before, limit) => BoardCall::ConsensusSearch { query, before, limit },
    }
}

fn kind_of(word: &str) -> Result<ConsensusCallKind, String> {
    KINDS
        .into_iter()
        .find(|(known, _)| *known == word)
        .map(|(_, kind)| kind)
        .ok_or_else(|| "must be first, followup or verify".to_owned())
}

/// A round's number as the command line takes it: `3` or `#3`.
pub(crate) fn round_of(raw: &str) -> Result<u32, String> {
    let digits = raw.trim().trim_start_matches('#');
    digits
        .parse()
        .ok()
        .filter(|number| *number > 0)
        .ok_or_else(|| format!("a round is named by its number, not {raw:?}"))
}

/// What `cf4 consensus <command>` takes.
pub(crate) fn shape(verb: &[&str]) -> Shape {
    match verb {
        ["consensus", "ask"] => Shape {
            values: &["--title", "--context", "--to", "--round", "--parent", "--file"],
            switches: &["--followup", "--verify", "--replace"],
            text_from: Some(2),
            ..Shape::default()
        },
        ["consensus", "note"] => Shape { values: &["--question", "--context"], ..Shape::default() },
        ["consensus", "amend" | "close" | "reply" | "clarify"] => {
            Shape { values: &["--round", "--file"], text_from: Some(2), ..Shape::default() }
        }
        ["consensus", "list"] => Shape { values: &["--find", "--before", "--limit"], ..Shape::default() },
        ["consensus", "skip" | "summarize-now"] => Shape { values: &["--round"], ..Shape::default() },
        _ => Shape::default(),
    }
}

/// The text of a `cf4 consensus` command: the words after its verb, `-` or `--file`.
fn consensus_text(line: &mut Line, what: &str, required: bool) -> Result<String, String> {
    let file = line.option("--file");
    let before = line.words.get(2..).unwrap_or(&[]);
    let (text, source) = parse_text_or_source(before, &line.after, file, what, required)?;
    line.text_source = source;
    Ok(text)
}

/// The round an option of a `cf4 consensus` command names.
fn round_option(line: &mut Line, option: &str) -> Result<Option<u32>, String> {
    line.option_as(option, round_of)
}

pub(crate) fn parse(line: &mut Line, verb: &[&str]) -> Result<Command, String> {
    Ok(match verb {
        ["consensus", "ask"] => {
            let kind = match (line.switch("--followup"), line.switch("--verify")) {
                (false, false) => ConsensusCallKind::First,
                (true, false) => ConsensusCallKind::Followup,
                (false, true) => ConsensusCallKind::Verify,
                (true, true) => return Err("choose one of --followup or --verify".to_owned()),
            };
            let question = consensus_text(line, "the question", false)?;
            Command::Call(BoardCall::ConsensusAsk {
                kind,
                round: round_option(line, "--round")?,
                title: line.option("--title"),
                question: some_text(question),
                context: line.option("--context"),
                to: line
                    .option("--to")
                    .map(|names| names.split(',').map(|name| name.trim().to_owned()).collect())
                    .unwrap_or_default(),
                parent: round_option(line, "--parent")?,
                replace: line.switch("--replace"),
            })
        }
        ["consensus", "amend"] => {
            let body = consensus_text(line, "the amendment", true)?;
            Command::Call(BoardCall::ConsensusAmend { round: round_option(line, "--round")?, body })
        }
        ["consensus", "note"] => {
            let title = text_of(line.all.get(2..).unwrap_or(&[]), "the title")?;
            let question = line.option("--question").ok_or("say what question to note: --question \"<question>\"")?;
            Command::Call(BoardCall::ConsensusNote { title, question, context: line.option("--context") })
        }
        ["consensus", "close"] => {
            let synthesis = consensus_text(line, "the synthesis", false)?;
            Command::Call(BoardCall::ConsensusClose {
                round: round_option(line, "--round")?,
                synthesis: some_text(synthesis),
            })
        }
        ["consensus", "list"] => {
            no_more(&line.all, 2, &line.written)?;
            Command::Call(list_call(line.option("--find"), round_option(line, "--before")?, limit_of(line)?))
        }
        ["consensus", "show"] => {
            no_more(&line.all, 3, &line.written)?;
            let round = line.all.get(2).map(|raw| round_of(raw)).transpose()?;
            Command::Call(BoardCall::ConsensusShow { round })
        }
        ["consensus", "reply"] => {
            let body = consensus_text(line, "the reply", true)?;
            Command::Call(BoardCall::ConsensusReply { round: round_option(line, "--round")?, body })
        }
        ["consensus", "clarify"] => {
            let body = consensus_text(line, "the question", true)?;
            Command::Call(BoardCall::ConsensusClarify { round: round_option(line, "--round")?, body })
        }
        ["consensus", "skip"] => {
            no_more(&line.all, 3, &line.written)?;
            let member = one(&line.all, 2, "who to go on without")?.trim_start_matches('@').to_owned();
            Command::Call(BoardCall::ConsensusSkip { round: round_option(line, "--round")?, member })
        }
        ["consensus", "summarize-now"] => {
            no_more(&line.all, 2, &line.written)?;
            Command::Call(BoardCall::ConsensusSummarizeNow { round: round_option(line, "--round")? })
        }
        _ => return Err(format!("cf4 consensus takes one of: {}", COMMANDS)),
    })
}

/// The participants `asked` takes, by name: "@c1, @c2".
fn names(round: &ConsensusRoundView, asked: impl Fn(&ConsensusParticipantView) -> bool) -> String {
    let names = round.participants.iter().filter(|part| asked(part)).map(|part| format!("@{}", part.member));
    names.collect::<Vec<_>>().join(", ")
}

fn awaited(part: &ConsensusParticipantView) -> bool {
    matches!(part.status, ConsensusParticipantStatus::Pending | ConsensusParticipantStatus::WaitingForOwner)
}

/// One line for each round.
pub(crate) fn render_rounds(rounds: &[ConsensusRoundView]) -> String {
    if rounds.is_empty() {
        return "No Consensus rounds yet.\n".to_owned();
    }
    let line = |round: &ConsensusRoundView| {
        let asked = round.participants.iter().filter(|part| part.role == ConsensusParticipantRole::Targeted);
        let replied = asked.clone().filter(|part| part.status == ConsensusParticipantStatus::Answered);
        let counts = (replied.count(), asked.count());
        round_line(round.number, round.state, &round.title, counts, round.synthesis.is_some())
    };
    rounds.iter().map(line).collect()
}

/// What a search of the rounds found, a line for each, and where the next page begins.
pub(crate) fn render_found(rounds: &[ConsensusRoundSummary], total: u32, has_more: bool) -> String {
    let Some(last) = rounds.last() else {
        return match total {
            0 => "No Consensus round matches.\n".to_owned(),
            total => format!("None of the {total} Consensus rounds that match is below that number.\n"),
        };
    };
    let line = |round: &ConsensusRoundSummary| {
        let counts = (round.answered_count as usize, round.targeted_count as usize);
        round_line(round.number, round.state, &round.title, counts, round.has_synthesis)
    };
    let mut out: String = rounds.iter().map(line).collect();
    let _ = write!(out, "{} of {total} that match.", rounds.len());
    if has_more {
        let _ = write!(out, " More available before #{}.", last.number);
    }
    out.push('\n');
    out
}

/// A round in a line. `replied`: how many of how many that were asked.
fn round_line(
    number: u32,
    state: ConsensusRoundState,
    title: &str,
    (replied, asked): (usize, usize),
    has_synthesis: bool,
) -> String {
    let mut line = format!("#{number} [{}] {title}", state.word());
    if asked > 0 {
        let _ = write!(line, " · {replied} of {asked} replied");
    }
    if has_synthesis {
        line.push_str(" · synthesis saved");
    }
    line.push('\n');
    line
}

/// What `call` did to `round`; the round whole for one that only reads it. `amended`: nothing was
/// recorded, as the round asks something the caller had not read yet.
pub(crate) fn render_round_change(call: &BoardCall, round: &ConsensusRoundView, amended: bool) -> String {
    let number = round.number;
    match call {
        BoardCall::ConsensusReply { .. } | BoardCall::ConsensusClarify { .. } if amended => format!(
            "Nothing was recorded: round {number} asks something you had not read yet. This is what it asks now, at \
             version {}. Take it into account and send what you have to say to it in this turn.\n\n{}",
            round.version,
            question(round)
        ),
        BoardCall::ConsensusReply { .. } => match round.state {
            ConsensusRoundState::Active if round.opened_at_ms.is_none() => format!(
                "Your reply to round {number} is recorded. It stays sealed until all who were asked have replied.\n"
            ),
            ConsensusRoundState::Active => format!("Your reply to round {number} is recorded.\n"),
            // Before this reply, or by it: a routine's round ends with its last one.
            ended => format!(
                "Your reply is kept with round {number}, which is {} now, and goes to no other round. Nothing more is \
                 asked of you there.\n",
                ended.word()
            ),
        },
        BoardCall::ConsensusClarify { .. } => format!(
            "Your question of round {number} is with the Consensus Coordinator, who asks the user. End your turn: the \
             answer comes to your inbox.\n"
        ),
        BoardCall::ConsensusAsk { .. } => format!(
            "Round {number} is asked of {}. End your turn: what they reply comes to your inbox in one message.\n",
            names(round, awaited)
        ),
        BoardCall::ConsensusAmend { .. } => match names(round, awaited) {
            told if told.is_empty() => {
                format!("Round {number} is at version {}. Everybody had replied, so nobody was told.\n", round.version)
            }
            told => format!("Round {number} is at version {}. Told: {told}.\n", round.version),
        },
        BoardCall::ConsensusNote { .. } => {
            format!("Noted as round {number}: {}. Nothing was started.\n", round.title)
        }
        BoardCall::ConsensusClose { .. } => match round.synthesis {
            Some(_) => format!("Round {number} is closed, with its synthesis.\n"),
            None => format!("Round {number} is closed. No synthesis was saved.\n"),
        },
        BoardCall::ConsensusSkip { .. } | BoardCall::ConsensusSummarizeNow { .. }
            if round.state != ConsensusRoundState::Active =>
        {
            format!("Nobody is awaited any more: round {number} ended with what came in.\n")
        }
        BoardCall::ConsensusSkip { .. } if round.opened_at_ms.is_none() => {
            format!("Round {number} goes on. Still awaited: {}.\n", names(round, awaited))
        }
        BoardCall::ConsensusSkip { .. } | BoardCall::ConsensusSummarizeNow { .. } => match names(round, awaited) {
            left if left.is_empty() => format!("The Consensus Coordinator has what came in for round {number}.\n"),
            left => format!("Round {number} goes on. Still awaited: {left}.\n"),
        },
        _ => render_round(round),
    }
}

fn question(round: &ConsensusRoundView) -> String {
    let mut out = format!("Question:\n{}\n", round.question);
    if !round.context.is_empty() {
        let _ = write!(out, "\nContext:\n{}\n", round.context);
    }
    out
}

fn status_words(part: &ConsensusParticipantView) -> &'static str {
    match part.status {
        ConsensusParticipantStatus::Pending => "awaited",
        ConsensusParticipantStatus::WaitingForOwner => "waits for the user's answer",
        ConsensusParticipantStatus::Answered => "replied",
        ConsensusParticipantStatus::Skipped => "skipped",
        ConsensusParticipantStatus::Observer => "not asked",
    }
}

/// A round whole, as its reader may read it.
pub(crate) fn render_round(round: &ConsensusRoundView) -> String {
    let mut out = format!(
        "Consensus round {} [{}] {} · version {}\n",
        round.number,
        round.state.word(),
        round.title,
        round.version
    );
    if let Some(parent) = round.parent {
        let _ = writeln!(out, "Takes up round {parent} again.");
    }
    let _ = write!(out, "\n{}", question(round));
    if !round.participants.is_empty() {
        let who = round.participants.iter().map(|part| format!("@{}: {}", part.member, status_words(part)));
        let _ = write!(out, "\n{}\n", who.collect::<Vec<_>>().join("\n"));
        if round.opened_at_ms.is_none() && round.state == ConsensusRoundState::Active {
            out.push_str("First positions are sealed until all who were asked have replied.\n");
        }
    }
    for entry in &round.entries {
        let stale = entry.version < round.version && entry.kind != ConsensusEntryKind::Clarification;
        let stale = if stale { format!(", written at version {}", entry.version) } else { String::new() };
        let _ = write!(out, "\n@{} ({}{stale}):\n{}\n", entry.member, entry.kind.word(), entry.body);
    }
    if let Some(synthesis) = &round.synthesis {
        let _ = write!(out, "\nSynthesis:\n{synthesis}\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use cf_proto::{ConsensusEntryView, ConsensusParticipantLiveState};

    use super::*;

    fn part(member: &str, status: ConsensusParticipantStatus) -> ConsensusParticipantView {
        ConsensusParticipantView {
            member: member.to_owned(),
            role: ConsensusParticipantRole::Targeted,
            status,
            live_state: ConsensusParticipantLiveState::Idle,
            block_reason: None,
            seen_version: 1,
            answered_version: None,
        }
    }

    fn round() -> ConsensusRoundView {
        ConsensusRoundView {
            number: 2,
            title: "Which store".to_owned(),
            question: "SQLite or files?".to_owned(),
            context: "It must work offline.".to_owned(),
            version: 2,
            state: ConsensusRoundState::Active,
            followup_count: 0,
            opened_at_ms: None,
            synthesis: None,
            parent: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            closed_at_ms: None,
            participants: vec![
                part("c1", ConsensusParticipantStatus::Answered),
                part("c2", ConsensusParticipantStatus::Pending),
            ],
            entries: Vec::new(),
        }
    }

    #[test]
    fn a_reply_is_told_whether_it_was_recorded_and_where_it_went() {
        let reply = BoardCall::ConsensusReply { round: None, body: "SQLite".to_owned() };
        let said = |round: &ConsensusRoundView, amended| render_round_change(&reply, round, amended);
        let mut round = round();
        assert!(said(&round, false).contains("is recorded. It stays sealed"));
        let again = said(&round, true);
        for words in ["Nothing was recorded", "version 2", "SQLite or files?", "It must work offline."] {
            assert!(again.contains(words), "{again}");
        }
        round.opened_at_ms = Some(3);
        assert_eq!(said(&round, false), "Your reply to round 2 is recorded.\n");
        for state in [ConsensusRoundState::Closed, ConsensusRoundState::Superseded] {
            round.state = state;
            let late = said(&round, false);
            assert!(late.contains(state.word()) && late.contains("goes to no other round"), "{late}");
        }
    }

    #[test]
    fn going_on_without_somebody_says_whether_the_round_goes_on() {
        let mut round = round();
        let skip = BoardCall::ConsensusSkip { round: None, member: "c2".to_owned() };
        for call in [&skip, &BoardCall::ConsensusSummarizeNow { round: None }] {
            assert_eq!(render_round_change(call, &round, false), "Round 2 goes on. Still awaited: @c2.\n");
        }
        // A routine's round ends with the last reply it waited for.
        round.state = ConsensusRoundState::Closed;
        let ended = "Nobody is awaited any more: round 2 ended with what came in.\n";
        for call in [&skip, &BoardCall::ConsensusSummarizeNow { round: None }] {
            assert_eq!(render_round_change(call, &round, false), ended);
        }
    }

    #[test]
    fn a_round_is_shown_whole_and_listed_in_a_line() {
        let mut round = round();
        assert_eq!(render_rounds(&[round.clone()]), "#2 [active] Which store · 1 of 2 replied\n");
        assert!(render_round(&round).contains("First positions are sealed"));
        round.state = ConsensusRoundState::Closed;
        round.opened_at_ms = Some(3);
        round.parent = Some(1);
        round.synthesis = Some("SQLite.".to_owned());
        round.entries = vec![ConsensusEntryView {
            member: "c1".to_owned(),
            kind: ConsensusEntryKind::Position,
            version: 1,
            body: "1. SQLite.".to_owned(),
            created_at_ms: 2,
        }];
        assert_eq!(
            render_round_change(&BoardCall::ConsensusShow { round: None }, &round, false),
            "Consensus round 2 [closed] Which store · version 2\nTakes up round 1 again.\n\nQuestion:\nSQLite or \
             files?\n\nContext:\nIt must work offline.\n\n@c1: replied\n@c2: awaited\n\n@c1 (position, written at \
             version 1):\n1. SQLite.\n\nSynthesis:\nSQLite.\n"
        );
        assert!(render_rounds(&[round]).ends_with("synthesis saved\n"));
    }

    #[test]
    fn what_a_search_found_is_a_line_for_each_and_where_the_next_page_begins() {
        let round = |number, targeted_count, has_synthesis| ConsensusRoundSummary {
            number,
            title: format!("Topic {number}"),
            state: if targeted_count == 0 { ConsensusRoundState::Noted } else { ConsensusRoundState::Closed },
            version: 1,
            targeted_count,
            answered_count: targeted_count / 2,
            has_synthesis,
            created_at_ms: 1,
            updated_at_ms: 1,
        };
        let found = [round(9, 0, false), round(4, 3, true)];
        let lines = "#9 [noted] Topic 9\n#4 [closed] Topic 4 · 1 of 3 replied · synthesis saved\n";
        assert_eq!(render_found(&found, 2, false), format!("{lines}2 of 2 that match.\n"));
        assert_eq!(render_found(&found, 14, true), format!("{lines}2 of 14 that match. More available before #4.\n"));
        assert_eq!(render_found(&[], 0, false), "No Consensus round matches.\n");
        assert_eq!(render_found(&[], 14, false), "None of the 14 Consensus rounds that match is below that number.\n");
    }

    #[test]
    fn a_tools_fields_are_read_strictly() {
        let refused = |tool: &str, args: Value| call_for(tool, &args).unwrap_err().code;
        assert_eq!(refused("consensus_reply", json!({})), CatalogError::MISSING_ARGUMENT);
        for args in [
            json!({ "body": "x", "round": 0 }),
            json!({ "body": "x", "round": "1" }),
            json!({ "body": "x", "member": "c2" }),
        ] {
            assert_eq!(refused("consensus_reply", args.clone()), CatalogError::INVALID_ARGUMENT, "{args}");
        }
        for args in [json!({ "find": 3 }), json!({ "before": 0 }), json!({ "limit": 0 }), json!({ "query": "x" })] {
            assert_eq!(refused("consensus_list", args.clone()), CatalogError::INVALID_ARGUMENT, "{args}");
        }
        for args in [json!({ "kind": "second" }), json!({ "to": "c1" }), json!({ "to": [1] })] {
            assert_eq!(refused("consensus_ask", args.clone()), CatalogError::INVALID_ARGUMENT, "{args}");
        }
        assert_eq!(refused("consensus_skip", json!({})), CatalogError::UNKNOWN_TOOL);
    }

    #[test]
    fn a_round_is_named_by_its_number() {
        assert_eq!((round_of("3"), round_of("#3")), (Ok(3), Ok(3)));
        assert!(["0", "", "three", "-1"].iter().all(|raw| round_of(raw).is_err()));
    }
}
