//! Claude Code's record of a conversation: its transcript, `<session>.jsonl` in a folder of
//! its `projects` folder, read as ConsensFlow 3 reads it (`claude/paths.rs`,
//! `claude/record/project.rs`, `replay.rs`, `items.rs`).
//!
//! - The person's words are a user's line: text, or the text blocks of a list, a line each.
//!   And a message pasted while the agent worked, which Claude Code took into the turn at a
//!   tool's result and wrote as an attachment of its own (`queued_command`, a human's
//!   `prompt`).
//! - The agent's words are an assistant's message: the text of each line written of it (its
//!   `message.id`), a line each, at the time of the last. A message that holds a tool's result
//!   itself (the advisor's) goes on in an entry of its own.
//! - The summary of a compaction is a user's line Claude Code marks so (`isCompactSummary`).
//!
//! Left out: thinking, tool calls and their results; a sidechain's lines; what Claude Code
//! writes of its own in the user's place, as ConsensFlow 3 marks it: a turn's companion, a
//! notification of a job, a line written to the transcript alone, its record of an interrupt,
//! and its records of a command typed at its prompt (a meta line, the command, what it
//! printed, a bare `/compact`), which are no words of the person's for the model; and in the
//! agent's place, a message of an API's error alone and its close of a turn it found cut.
//! A hook's context and an attachment of any other kind are left out too.
//!
//! What the conversation last ran on is its last assistant entry's model and effort
//! ([`last_used`]).

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::record::{
    civil_from_days, days_from_civil, days_in, field, iso_ms, lines, plain_name, text_of, Draft, Entry, LastUsed,
    RecordAt, RecordPlace, Who, CLAUDE_DEPTH,
};

/// Where Claude Code keeps the transcript of the session `name`: the file named `<name>.jsonl`
/// under the `projects` folder of its config folder.
pub(super) fn at(place: &RecordPlace<'_>, name: &str) -> Result<RecordAt, String> {
    plain_name("Claude Code", name)?;
    let config = place.env.path("CLAUDE_CONFIG_DIR").unwrap_or_else(|| place.env.home.join(".claude"));
    Ok(RecordAt::Under { dir: config.join("projects"), depth: CLAUDE_DEPTH, path_ends_with: format!("/{name}.jsonl") })
}

/// What Claude Code writes as the user's turn when the person cut its turn short.
const INTERRUPTS: [&str; 2] = ["[Request interrupted by user]", "[Request interrupted by user for tool use]"];

/// What Claude Code writes in its own message as it closes a turn it found cut.
const CUT_TURN_CLOSED: &str = "No response requested.";

/// An assistant's message, while its lines are read.
#[derive(Default)]
struct Message {
    /// The text of each line that said some, by the line's uuid, in the order each first did.
    fragments: Vec<(String, String)>,
    /// What the lines that said something said: an API's error alone, or the model's words.
    words: Words,
    /// Claude Code's close of a turn it found cut: its own, whatever follows.
    closes_a_cut_turn: bool,
}

/// Whose words a message holds, by the lines that said something of it: none yet, an API's
/// error alone (Claude Code's own), or the model's, whatever else it holds.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Words {
    #[default]
    None,
    Refusal,
    Model,
}

/// What a transcript says.
pub(super) fn entries(text: &str) -> Vec<Entry> {
    let mut drafts: Vec<Draft> = Vec::new();
    // The assistant's messages among the drafts: each by its id, and what its lines said.
    let mut messages: HashMap<String, usize> = HashMap::new();
    let mut written: HashMap<usize, Message> = HashMap::new();
    // The messages that hold a tool's result and have said nothing since.
    let mut after_a_tool: HashSet<String> = HashSet::new();
    for (place, line) in lines(text).enumerate() {
        if line.get("isSidechain") == Some(&Value::Bool(true)) {
            continue;
        }
        let at_ms = text_of(Some(&line), "timestamp").and_then(iso_ms);
        match text_of(Some(&line), "type") {
            Some("user") => {
                if let Some((who, text)) = user(&line) {
                    drafts.push(Draft { who, text, at_ms });
                }
            }
            Some("attachment") => {
                if let Some(text) = absorbed(&line) {
                    drafts.push(Draft { who: Some(Who::Person), text, at_ms });
                }
            }
            Some("assistant") => {
                let message = field(Some(&line), "message");
                let content = field(message, "content");
                // Its thinking comes before its words, and its tool calls after them.
                for block in blocks(content) {
                    if let Some(thought) = thought(block) {
                        drafts.push(Draft { who: Some(Who::Reasoning), text: thought, at_ms });
                    }
                }
                let calls: Vec<String> = blocks(content)
                    .iter()
                    .filter(|block| matches!(text_of(Some(block), "type"), Some("tool_use" | "server_tool_use")))
                    .map(|block| {
                        crate::record::tool_call(
                            text_of(Some(block), "name").unwrap_or("a tool"),
                            field(Some(block), "input"),
                        )
                    })
                    .collect();
                let text = claude_text(content);
                let id = text_of(message, "id")
                    .filter(|id| !id.is_empty())
                    .map_or_else(|| format!("line {place}"), str::to_owned);
                let record = text_of(Some(&line), "uuid").map_or_else(|| format!("line {place}"), str::to_owned);
                let holds_a_result = blocks(content)
                    .iter()
                    .any(|block| matches!(text_of(Some(block), "type"), Some("tool_result" | "advisor_tool_result")));
                // A line of thinking or of tool calls alone is no place of the message's words,
                // nor its time: its entry is made where its words are, after its thinking, at
                // its latest words' time, and the tool calls after them are told after them.
                if text.is_empty() && !holds_a_result {
                    drafts.extend(calls.into_iter().map(|text| Draft { who: Some(Who::Tool), text, at_ms }));
                    continue;
                }
                // A line that holds a tool's result and says nothing is no place of the
                // message's words: it leaves the message's entry as it was.
                let placed = !holds_a_result || !text.is_empty();
                let entry = match messages.get(&id) {
                    Some(&entry) if !placed => entry,
                    known => {
                        let went_on = after_a_tool.remove(&id);
                        let entry = match known {
                            Some(&entry) if !went_on => entry,
                            _ => {
                                drafts.push(Draft { who: Some(Who::Agent), text: String::new(), at_ms: None });
                                messages.insert(id.clone(), drafts.len() - 1);
                                drafts.len() - 1
                            }
                        };
                        drafts[entry].at_ms = at_ms;
                        entry
                    }
                };
                let refused = line.get("isApiErrorMessage") == Some(&Value::Bool(true));
                let message_said = written.entry(entry).or_default();
                if !refused && text_of(message, "model") == Some("<synthetic>") && text == CUT_TURN_CLOSED {
                    message_said.closes_a_cut_turn = true;
                }
                if !text.is_empty() {
                    match message_said.fragments.iter_mut().find(|(uuid, _)| *uuid == record) {
                        Some(fragment) => fragment.1 = text,
                        None => message_said.fragments.push((record, text)),
                    }
                    message_said.words = match (message_said.words, refused) {
                        (Words::None | Words::Refusal, true) => Words::Refusal,
                        _ => Words::Model,
                    };
                    let joined: Vec<&str> = message_said.fragments.iter().map(|(_, text)| text.as_str()).collect();
                    drafts[entry].text = joined.join("\n");
                }
                if holds_a_result {
                    after_a_tool.insert(id);
                }
                drafts.extend(calls.into_iter().map(|text| Draft { who: Some(Who::Tool), text, at_ms }));
            }
            _ => {}
        }
    }
    for (entry, message) in written {
        if message.closes_a_cut_turn || message.words == Words::Refusal {
            drafts[entry].who = None;
        }
    }
    crate::record::said(drafts)
}

/// A user's line: whose words it holds, where it holds any (`None` where they are Claude
/// Code's own), and its text.
fn user(line: &Value) -> Option<(Option<Who>, String)> {
    let content = field(field(Some(line), "message"), "content");
    let text = claude_text(content);
    if text.trim().is_empty() {
        return None;
    }
    let says = |name: &str| line.get(name) == Some(&Value::Bool(true));
    if says("isCompactSummary") {
        return Some((Some(Who::Summary), text));
    }
    let holds_results = blocks(content).iter().any(|block| text_of(Some(block), "type") == Some("tool_result"));
    let companion = says("turnCompanion") && !holds_results;
    let left_out = companion
        || says("queueTranscriptOnly")
        || is_notification(line)
        || is_interrupt(content, &text)
        || says("isMeta")
        || is_a_command(&text);
    Some(((!left_out).then_some(Who::Person), text))
}

/// The words of an attachment that brought a human's message into a turn under way
/// (`queued_command` of `"commandMode":"prompt"`, from a human): none for any other.
fn absorbed(line: &Value) -> Option<String> {
    let attachment = field(Some(line), "attachment");
    let human = text_of(attachment, "type") == Some("queued_command")
        && text_of(attachment, "commandMode") == Some("prompt")
        && text_of(field(attachment, "origin"), "kind") == Some("human");
    human.then(|| claude_text(field(attachment, "prompt")))
}

/// Whether a user's line is the turn Claude Code begins by itself for a notification of a
/// job: from the system, for a notification.
fn is_notification(line: &Value) -> bool {
    text_of(Some(line), "promptSource") == Some("system")
        && (text_of(Some(line), "turnOrigin") == Some("task_notification")
            || text_of(field(Some(line), "origin"), "kind") == Some("task-notification"))
}

/// Whether a user's content is Claude Code's own record of an interrupt: a list whose text
/// blocks say one of its markers and nothing else, alone or beside the result of the tool the
/// person stopped. What the person types is text, never such a list.
fn is_interrupt(content: Option<&Value>, text: &str) -> bool {
    content.is_some_and(Value::is_array) && INTERRUPTS.contains(&text)
}

/// Whether a user's text is Claude Code's record of a command typed at its prompt, or of what
/// one printed or warned: no words of the person's for the model (ConsensFlow 3's
/// `COMMAND_OR_OUTPUT`). The `!` shell mode writes `<bash-input>` and `<bash-stdout>`.
fn is_a_command(text: &str) -> bool {
    const OPENINGS: [&str; 4] = ["<command-name>", "<local-command-", "<bash-input>", "<bash-stdout>"];
    OPENINGS.iter().any(|opening| text.starts_with(opening))
        || text.strip_prefix("/compact").is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
}

/// A message's text: text, or the text blocks of a list, a line each.
/// A thinking block's words: none where Claude Code kept only its signature, or redacted it.
fn thought(block: &Value) -> Option<String> {
    match text_of(Some(block), "type")? {
        "thinking" => Some(text_of(Some(block), "thinking").unwrap_or_default().to_owned()),
        "redacted_thinking" => Some(String::new()),
        _ => None,
    }
}

fn claude_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter(|block| text_of(Some(block), "type") == Some("text"))
            .filter_map(|block| text_of(Some(block), "text"))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The blocks of a message's content: none for content that is no list.
fn blocks(content: Option<&Value>) -> &[Value] {
    content.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// What Claude Code writes where the person's own `/model` set a model: "Set model to `Sonnet
/// 5.5` for this session only", or with no "for this session only" where it became the default.
/// One the person cancelled says "Kept model as `Haiku 5.5`" (2.1.316, ConsensFlow 3's
/// `MODEL_SET`).
const MODEL_SET: &str = "<local-command-stdout>Set model to";

/// What a transcript says its conversation last ran on, as ConsensFlow 3 reads it
/// (`claude/last_used.rs`): its last assistant entry of the main conversation, `message.model`
/// (the id an alias resolved to) and the entry's own `effort`. Passed over: a sidechain's
/// entry, and one Claude Code wrote itself (a `<synthetic>` model, an API error). A `/model`
/// shows nowhere until the next assistant entry: what the command writes names no model's id.
///
/// The model Claude Code moved to by itself is its `fallback` block's, the one block of an
/// assistant entry, `{type, from: {model}, to: {model}}`: it is the harness's through the
/// entries that go on on it, until the person's own `/model` sets one or another model runs.
pub(super) fn last_used(text: &str) -> Option<LastUsed> {
    let mut last: Option<LastUsed> = None;
    // The person's `/model` set a model since the last entry.
    let mut set = false;
    for line in lines(text) {
        if sets_a_model(&line) {
            set = true;
            continue;
        }
        let Some(model) = model_of(&line) else {
            continue;
        };
        let fell_back = fallback_to(&line) == Some(model);
        let went_on = !set && last.as_ref().is_some_and(|last| last.by_harness && last.model == model);
        last = Some(LastUsed {
            model: model.to_owned(),
            effort: text_of(Some(&line), "effort").map(str::to_owned),
            at_ms: text_of(Some(&line), "timestamp").and_then(iso_ms),
            by_harness: fell_back || went_on,
        });
        set = false;
    }
    last
}

/// Whether a line is Claude Code's record that the person's `/model` set a model: a user's
/// line, or a command's own `system` line, whose words say so. ConsensFlow 3 took the words
/// anywhere in a line; a tool's result or the agent's answer that quotes them is none.
fn sets_a_model(line: &Value) -> bool {
    if line.get("isSidechain") == Some(&Value::Bool(true)) {
        return false;
    }
    let words = match text_of(Some(line), "type") {
        Some("user") => claude_text(field(field(Some(line), "message"), "content")),
        Some("system") => claude_text(line.get("content")),
        _ => return false,
    };
    words.contains(MODEL_SET)
}

/// The model an assistant entry of the main conversation ran on, where Claude Code ran it on
/// one: none for a sidechain's, a `<synthetic>` one, or an API error's.
fn model_of(line: &Value) -> Option<&str> {
    let says = |name: &str| line.get(name) == Some(&Value::Bool(true));
    if text_of(Some(line), "type") != Some("assistant") || says("isSidechain") || says("isApiErrorMessage") {
        return None;
    }
    text_of(field(Some(line), "message"), "model").filter(|model| !model.is_empty() && *model != "<synthetic>")
}

/// The model an entry's `fallback` block says Claude Code moved to.
fn fallback_to(line: &Value) -> Option<&str> {
    let content = field(field(Some(line), "message"), "content");
    let fallback = blocks(content).iter().find(|block| text_of(Some(block), "type") == Some("fallback"))?;
    text_of(field(Some(fallback), "to"), "model")
}

/// The refusal the record's last turn ended in, as Claude Code writes it: an assistant line marked `isApiErrorMessage`, with its `apiErrorStatus`, its `error` and its words. None where a
/// later step of the agent's answered.
pub(super) fn refusal(text: &str) -> Option<crate::record::Refusal> {
    failure(text).refusal
}

/// The error the record's last turn ended in, whatever it was, as [`refusal`] reads it: the
/// words of its last assistant line marked `isApiErrorMessage`.
pub(super) fn turn_error(text: &str) -> Option<crate::record::TurnError> {
    failure(text).error
}

/// The refusal and the error the record's last turn ended in, in one walk: the last API error
/// line of the main conversation's, where no later step of the agent's answered.
fn failure(text: &str) -> crate::record::TurnFailure {
    let mut last = crate::record::TurnFailure::default();
    for line in lines(text) {
        if line.get("isSidechain") == Some(&Value::Bool(true)) {
            continue;
        }
        if text_of(Some(&line), "type") == Some("user") && matches!(user(&line), Some((Some(Who::Person), _))) {
            last = crate::record::TurnFailure::default();
        }
        let line = Some(&line);
        if text_of(line, "type") != Some("assistant") {
            continue;
        }
        if field(line, "isApiErrorMessage") != Some(&Value::Bool(true)) {
            last = crate::record::TurnFailure::default();
            continue;
        }
        let words = claude_text(field(field(line, "message"), "content"));
        let status =
            field(line, "apiErrorStatus").and_then(Value::as_u64).and_then(|status| u16::try_from(status).ok());
        let at_ms = text_of(line, "timestamp").and_then(iso_ms);
        last.erred(&words, at_ms);
        last.refusal = api_refusal(status, text_of(line, "error"), &words, at_ms);
    }
    last
}

/// Only the marked API error or a harness error status can supply these words.
pub(super) fn api_refusal(
    status: Option<u16>,
    code: Option<&str>,
    words: &str,
    at_ms: Option<u64>,
) -> Option<crate::record::Refusal> {
    use crate::record::{one_line, refused_for, resets_in_ms, Refusal, Refused};

    let (shown, epoch) = trailing_reset(words).map_or((words, None), |(prefix, ms)| (prefix, Some(ms)));
    let refused = match refused_for(status, code, words) {
        None | Some(Refused::Rate) if super::quota::limit(shown).is_some() => Refused::Usage,
        other => other?,
    };
    let resets_at_ms = if refused == Refused::Usage {
        epoch.or_else(|| at_ms.and_then(|at| text_reset(words, at).or_else(|| resets_in_ms(words, at))))
    } else {
        None
    };
    // Keep the heading boundary for quota::scope when folding text blocks
    // onto one line. The body (e.g. a reset or another model) is not part of it.
    let said = match shown.trim().split_once('\n') {
        Some((heading, body)) if refused == Refused::Usage => one_line(&format!("{heading} · {body}")),
        _ => one_line(shown),
    };
    Some(Refusal { refused, said, at_ms, resets_at_ms })
}

/// When a subscription's usage limit resets, where Claude Code's words end in it: `…|<seconds
/// since the epoch>` ("Claude AI usage limit reached|1793640000"), returning the human-readable
/// text before `|` and the reset timestamp in milliseconds.
fn trailing_reset(words: &str) -> Option<(&str, u64)> {
    let (prefix, seconds) = words.trim_end().rsplit_once('|')?;
    if seconds.is_empty() || seconds.len() > 12 || !seconds.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let seconds: u64 = seconds.parse().ok().filter(|seconds| *seconds > 0)?;
    Some((prefix.trim_end(), seconds.checked_mul(1000)?))
}

/// A day's seconds.
const DAY_S: i64 = 86_400;
/// The longest zone name read from the system's zone files.
const ZONE_NAME_MOST: usize = 64;
/// How long after the time of day a limit said it resets a refusal that says the same time is
/// taken to be that reset running late (its minute cut, a clock behind), not the next day's:
/// when it resets is not known then, and the board's own default rest stands. The next day's
/// would rest every member on its quota bucket for a day.
const RESET_LATE_MS: i64 = 15 * 60 * 1000;
/// Where the system keeps its zone files (TZif, RFC 8536).
const ZONE_FILES: &str = "/usr/share/zoneinfo";
/// The most of a zone file that is read: the longest the system ships is a few KiB.
const ZONE_FILE_MOST: u64 = 256 * 1024;

/// When a limit resets, where Claude Code's words say so as a time of day in a zone, read from
/// `anchor_ms` (when its line was written): "You've hit your individual spend limit · resets
/// 4:20pm (Europe/Bucharest)", "resets Dec 10, 4pm (UTC)", "resets at 16:20 (UTC+02:00)".
/// With no date, the next such time after the anchor (none where the anchor is less than
/// [`RESET_LATE_MS`] past that time today); with a month and a day but no year, the anchor's
/// year, or the next one where that is more than a day before the anchor. None where
/// the words say no such time or name no zone the board can read: a fixed offset (`UTC`,
/// `GMT`, `Z`, `UTC+2`, `+02:00`, `-0500`) everywhere, a place's zone (`Europe/Bucharest`)
/// from the system's own zone files where it has them. A time is never guessed.
fn text_reset(words: &str, anchor_ms: u64) -> Option<u64> {
    let said = reset_said(words)?;
    let zone = if said.bracketed { Zone::named(said.zone)? } else { Zone::Fixed(fixed_offset(said.zone)?) };
    let anchor_s = i64::try_from(anchor_ms / 1000).ok()?;
    let local_day = anchor_s.checked_add(zone.offset_at(anchor_s)?)?.div_euclid(DAY_S);
    let of_day = said.hour * 3600 + said.minute * 60;
    // The moment the time of day is on a day of the calendar (days from the epoch), in ms.
    let on = |day: i64| -> Option<i64> {
        zone.utc_of_local(day.checked_mul(DAY_S)?.checked_add(of_day)?)?.checked_mul(1000)
    };
    let anchor = i64::try_from(anchor_ms).ok()?;
    let resets_ms = match said.date {
        None => match on(local_day)? {
            today if today > anchor => today,
            // Just past: that reset running late, not tomorrow's.
            today if anchor - today < RESET_LATE_MS => return None,
            // Past already: the same time on the next day of the zone's calendar.
            _ => on(local_day.checked_add(1)?)?,
        },
        Some((month, day, Some(year))) => {
            if day > days_in(year, month) {
                return None;
            }
            on(days_from_civil(year, month, day))?
        }
        Some((month, day, None)) => {
            let (year, _, _) = civil_from_days(local_day);
            let earliest = anchor.checked_sub(DAY_S * 1000)?;
            [year, year.checked_add(1)?]
                .into_iter()
                .filter(|year| day <= days_in(*year, month))
                .find_map(|year| on(days_from_civil(year, month, day)).filter(|at| *at >= earliest))?
        }
    };
    u64::try_from(resets_ms).ok()
}

/// A date as words say it: its month (from 1), its day, and its year where said.
type SaidDate = (i64, i64, Option<i64>);

/// What words say of a reset as a time of day: the date where one is said (its month, day,
/// and year where said), the hour and minute on a 24-hour clock, and the zone as written,
/// in brackets or not.
#[derive(Debug, PartialEq, Eq)]
struct ResetSaid<'a> {
    date: Option<SaidDate>,
    hour: i64,
    minute: i64,
    zone: &'a str,
    bracketed: bool,
}

/// The first `reset` or `resets` in `words`, as a word, that a time of day and a zone follow.
fn reset_said(words: &str) -> Option<ResetSaid<'_>> {
    // The same bytes, ASCII lowercased: a position in one is the same in the other.
    let lower = words.to_ascii_lowercase();
    let mut from = 0;
    while let Some(found) = lower.get(from..).and_then(|rest| rest.find("reset")) {
        let at = from + found;
        from = at + "reset".len();
        let a_word = lower[..at].chars().next_back().is_none_or(|before| !before.is_alphanumeric());
        if let Some(said) = a_word.then(|| reset_after(words, &lower, from)).flatten() {
            return Some(said);
        }
    }
    None
}

/// What follows a `reset` that ends at `at` in `lower` (`words` lowercased): `s`, a space, an
/// optional `at`, an optional date, a time of day, and its zone.
fn reset_after<'a>(words: &'a str, lower: &str, at: usize) -> Option<ResetSaid<'a>> {
    let rest = lower.get(at..)?;
    let rest = spaced(rest.strip_prefix('s').unwrap_or(rest))?;
    let rest = word(rest, "at").and_then(spaced).unwrap_or(rest);
    let (date, rest) = match date_of(rest) {
        Some((date, after)) => (Some(date), after),
        None => (None, rest),
    };
    let (hour, minute, rest) = time_of(rest)?;
    let rest = rest.trim_start();
    let (start, len, bracketed) = match rest.strip_prefix('(') {
        Some(inner) => {
            let inner = inner.trim_start();
            let close = inner.find(')')?;
            (lower.len() - inner.len(), inner[..close].trim_end().len(), true)
        }
        None => {
            let len =
                rest.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | ':'))).unwrap_or(rest.len());
            (lower.len() - rest.len(), len, false)
        }
    };
    let zone = words.get(start..start + len).filter(|zone| !zone.is_empty())?;
    Some(ResetSaid { date, hour, minute, zone, bracketed })
}

/// `text` after the whitespace it starts with; none where it starts with none.
fn spaced(text: &str) -> Option<&str> {
    let rest = text.trim_start();
    (rest.len() < text.len()).then_some(rest)
}

/// `text` after `word` at its start, where a letter or a digit does not go on from it.
fn word<'t>(text: &'t str, word: &str) -> Option<&'t str> {
    let rest = text.strip_prefix(word)?;
    (!rest.starts_with(|c: char| c.is_alphanumeric())).then_some(rest)
}

/// The number of one to `most` digits at the start of `text`, and what follows it: none where
/// more digits follow.
fn leading_number(text: &str, most: usize) -> Option<(i64, &str)> {
    let count = text.bytes().take_while(u8::is_ascii_digit).count();
    if count == 0 || count > most {
        return None;
    }
    Some((text[..count].parse().ok()?, &text[count..]))
}

/// A date at the start of `text`, lowercased: a month by its English name or the first three
/// letters of it, a day, an optional year, each apart (`dec 10, `, `december 10 2026 at `),
/// and what follows it. The day is held to 1–31 here; to its month's days once its year is
/// known.
fn date_of(text: &str) -> Option<(SaidDate, &str)> {
    let letters = text.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(text.len());
    let month = month_named(&text[..letters])?;
    let rest = &text[letters..];
    let rest = spaced(rest.strip_prefix('.').unwrap_or(rest))?;
    let (day, rest) = leading_number(rest, 2).filter(|(day, _)| (1..=31).contains(day))?;
    let rest = ["st", "nd", "rd", "th"].iter().find_map(|suffix| rest.strip_prefix(suffix)).unwrap_or(rest);
    let mut rest = spaced(rest.strip_prefix(',').unwrap_or(rest))?;
    let mut year = None;
    if let Some((said, after)) = leading_number(rest, 4).filter(|(said, _)| *said >= 1000) {
        if let Some(after) = spaced(after.strip_prefix(',').unwrap_or(after)) {
            year = Some(said);
            rest = after;
        }
    }
    let rest = word(rest, "at").and_then(spaced).unwrap_or(rest);
    Some(((month, day, year), rest))
}

/// The month (from 1) an English name or its first three letters (or `sept`) name.
fn month_named(name: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    let at = MONTHS.iter().position(|month| name.len() >= 3 && (*month == name || month.get(..3) == Some(name)));
    let at = at.or_else(|| (name == "sept").then_some(8))?;
    i64::try_from(at + 1).ok()
}

/// A time of day at the start of `text`, lowercased, on a 24-hour clock, and what follows it:
/// `4pm`, `4:20pm`, `4:20 pm`, `12am`; or `16:20`, with its minutes.
fn time_of(text: &str) -> Option<(i64, i64, &str)> {
    let (hour, mut rest) = leading_number(text, 2)?;
    let mut minute = None;
    if let Some(after) = rest.strip_prefix(':') {
        let two = after.bytes().take_while(u8::is_ascii_digit).count() == 2;
        let (said, after) = leading_number(after, 2).filter(|(said, _)| two && *said <= 59)?;
        minute = Some(said);
        rest = after;
    }
    let meridiem = rest.trim_start();
    let pm = match (word(meridiem, "am"), word(meridiem, "pm")) {
        (Some(after), _) => Some((false, after)),
        (None, Some(after)) => Some((true, after)),
        (None, None) => None,
    };
    match pm {
        Some((pm, after)) => {
            if !(1..=12).contains(&hour) {
                return None;
            }
            Some((hour % 12 + if pm { 12 } else { 0 }, minute.unwrap_or(0), after))
        }
        None => Some((hour, minute?, rest)).filter(|(hour, ..)| *hour <= 23),
    }
}

/// A fixed offset from UTC, in seconds east, as written: `UTC`, `GMT`, `Z`, and either of the
/// first two or none followed by a sign and hours, with minutes or not (`UTC+2`,
/// `GMT-05:30`, `+02:00`, `-0500`). At most 14 hours.
fn fixed_offset(name: &str) -> Option<i64> {
    let upper = name.trim().to_ascii_uppercase();
    if upper == "Z" {
        return Some(0);
    }
    let named = upper.strip_prefix("UTC").or_else(|| upper.strip_prefix("GMT"));
    let rest = named.unwrap_or(&upper);
    if rest.is_empty() {
        return named.map(|_| 0);
    }
    let (sign, rest) = match rest.as_bytes().first() {
        Some(b'+') => (1, &rest[1..]),
        Some(b'-') => (-1, &rest[1..]),
        _ => return None,
    };
    let (hours, minutes) = match rest.split_once(':') {
        Some((hours, minutes)) if (1..=2).contains(&hours.len()) && minutes.len() == 2 => (hours, minutes),
        None if (1..=2).contains(&rest.len()) => (rest, "00"),
        None if rest.len() == 4 => rest.split_at(2),
        _ => return None,
    };
    if !hours.bytes().chain(minutes.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (hours, minutes): (i64, i64) = (hours.parse().ok()?, minutes.parse().ok()?);
    (hours <= 14 && minutes <= 59).then_some(sign * (hours * 3600 + minutes * 60))
}

/// A zone a time of day is said in: a fixed offset, or a place's rules as the system's zone
/// file holds them.
enum Zone {
    Fixed(i64),
    Rules(Tzif),
}

impl Zone {
    /// The zone a name in brackets names: a fixed offset, else a place's zone file.
    fn named(name: &str) -> Option<Self> {
        match fixed_offset(name) {
            Some(offset) => Some(Self::Fixed(offset)),
            None => zone_file(name).map(Self::Rules),
        }
    }

    /// Its offset from UTC, in seconds east, at `utc` (seconds since the epoch).
    fn offset_at(&self, utc: i64) -> Option<i64> {
        match self {
            Self::Fixed(offset) => Some(*offset),
            Self::Rules(rules) => rules.offset_at(utc),
        }
    }

    /// The moment (seconds since the epoch) a time on the zone's clock (`local`: seconds since
    /// the epoch as if it were UTC) is. A time the clock says twice (as summer time ends) is the
    /// first; one it skips (as summer time begins) is read on the offset before the skip, which
    /// lands after it.
    fn utc_of_local(&self, local: i64) -> Option<i64> {
        let before = self.offset_at(local.checked_sub(DAY_S)?)?;
        let after = self.offset_at(local.checked_add(DAY_S)?)?;
        let mut first: Option<i64> = None;
        for offset in [before, after] {
            let utc = local.checked_sub(offset)?;
            if self.offset_at(utc)? == offset {
                first = Some(first.map_or(utc, |was| was.min(utc)));
            }
        }
        first.or_else(|| local.checked_sub(before))
    }
}

/// The zone file the system keeps for `name` (`Europe/Bucharest`), read: none where the name is
/// not one of a zone's (a segment empty, or of other than letters, digits, `_`, `-` and `+`,
/// or longer than [`ZONE_NAME_MOST`]), or the system keeps no such file, or it does not read
/// as one. Only where the system keeps them there (not Windows).
fn zone_file(name: &str) -> Option<Tzif> {
    use std::io::Read as _;
    let plain = name.len() <= ZONE_NAME_MOST
        && name.split('/').all(|part| {
            !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+'))
        });
    if !cfg!(unix) || !plain {
        return None;
    }
    let mut bytes = Vec::new();
    let file = std::fs::File::open(std::path::Path::new(ZONE_FILES).join(name)).ok()?;
    file.take(ZONE_FILE_MOST).read_to_end(&mut bytes).ok()?;
    Tzif::parse(&bytes)
}

/// A zone file's rules (TZif, RFC 8536): its transitions, each local time type's offset, and
/// what holds after its last transition.
#[derive(Debug)]
struct Tzif {
    /// Each transition (seconds since the epoch), in order, and the type that begins at it.
    transitions: Vec<(i64, usize)>,
    /// Each local time type's offset from UTC, in seconds east.
    offsets: Vec<i64>,
    after: AfterLast,
}

/// What holds after a zone file's last transition.
#[derive(Debug)]
enum AfterLast {
    /// A version 1 file's: its last transition's type.
    LastType,
    /// A later version's: the rule its footer says (`EET-2EEST,M3.5.0/3,M10.5.0/4`).
    Rule(PosixTz),
    /// A later version's with an empty footer: not known.
    Unknown,
}

impl Tzif {
    /// The rules a zone file's bytes hold: a version 1 file's 32-bit data, a later one's
    /// 64-bit data and its footer. None for anything malformed, and for a file that counts leap
    /// seconds (its times are not UTC's).
    fn parse(bytes: &[u8]) -> Option<Self> {
        let (version, counts) = tzif_header(bytes, 0)?;
        let v1_len = tzif_block_len(counts, 4)?;
        if version == 0 {
            return Self::block(bytes.get(44..)?, counts, 4, AfterLast::LastType);
        }
        if version < b'2' {
            return None;
        }
        let second = v1_len.checked_add(44)?;
        let (_, counts) = tzif_header(bytes, second)?;
        let data = bytes.get(second.checked_add(44)?..)?;
        let data_len = tzif_block_len(counts, 8)?;
        let footer = data.get(data_len..)?.strip_prefix(b"\n")?;
        let end = footer.iter().position(|b| *b == b'\n')?;
        let footer = std::str::from_utf8(&footer[..end]).ok()?;
        let after = if footer.is_empty() { AfterLast::Unknown } else { AfterLast::Rule(PosixTz::parse(footer)?) };
        Self::block(data, counts, 8, after)
    }

    /// The data block of `counts` at the start of `data`, its times `size` bytes each.
    fn block(data: &[u8], counts: [usize; 6], size: usize, after: AfterLast) -> Option<Self> {
        let [isutcnt, isstdcnt, leapcnt, timecnt, typecnt, _charcnt] = counts;
        let flags_fit = |count: usize| count == 0 || count == typecnt;
        if typecnt == 0 || leapcnt != 0 || !flags_fit(isutcnt) || !flags_fit(isstdcnt) {
            return None;
        }
        let times = data.get(..timecnt.checked_mul(size)?)?;
        let kinds = data.get(times.len()..times.len().checked_add(timecnt)?)?;
        let types_at = times.len() + kinds.len();
        let types = data.get(types_at..types_at.checked_add(typecnt.checked_mul(6)?)?)?;
        let mut transitions = Vec::with_capacity(timecnt);
        for (time, kind) in times.chunks_exact(size).zip(kinds) {
            let at = match size {
                4 => i64::from(i32::from_be_bytes(time.try_into().ok()?)),
                _ => i64::from_be_bytes(time.try_into().ok()?),
            };
            let kind = usize::from(*kind);
            if kind >= typecnt || transitions.last().is_some_and(|(was, _)| *was >= at) {
                return None;
            }
            transitions.push((at, kind));
        }
        let mut offsets = Vec::with_capacity(typecnt);
        for &[a, b, c, d, _, _] in types.as_chunks::<6>().0 {
            let offset = i64::from(i32::from_be_bytes([a, b, c, d]));
            if offset.abs() > DAY_S + DAY_S / 12 {
                return None;
            }
            offsets.push(offset);
        }
        Some(Self { transitions, offsets, after })
    }

    /// Its offset from UTC at `utc`: before the first transition, the first type's (RFC 8536
    /// §3.2); after the last, what holds then.
    fn offset_at(&self, utc: i64) -> Option<i64> {
        let past = self.transitions.partition_point(|(at, _)| *at <= utc);
        let last_type = || self.transitions.last().and_then(|(_, kind)| self.offsets.get(*kind).copied());
        match (past, &self.after) {
            (0, AfterLast::Rule(rule)) if self.transitions.is_empty() => rule.offset_at(utc),
            (0, _) => self.offsets.first().copied(),
            (past, AfterLast::Rule(rule)) if past == self.transitions.len() => rule.offset_at(utc),
            (past, AfterLast::Unknown) if past == self.transitions.len() => None,
            (past, AfterLast::LastType) if past == self.transitions.len() => last_type(),
            (past, _) => self.offsets.get(self.transitions.get(past - 1)?.1).copied(),
        }
    }
}

/// A zone file's header at `at`: its version (`0`, or `b'2'` and on) and its six counts
/// (`isutcnt`, `isstdcnt`, `leapcnt`, `timecnt`, `typecnt`, `charcnt`).
fn tzif_header(bytes: &[u8], at: usize) -> Option<(u8, [usize; 6])> {
    let header = bytes.get(at..at.checked_add(44)?)?;
    if header.get(..4)? != b"TZif" {
        return None;
    }
    let mut counts = [0; 6];
    for (count, field) in counts.iter_mut().zip(header.get(20..44)?.as_chunks::<4>().0) {
        *count = usize::try_from(u32::from_be_bytes(*field)).ok()?;
    }
    Some((header[4], counts))
}

/// How long a zone file's data block of `counts` is, its times `size` bytes each.
fn tzif_block_len(counts: [usize; 6], size: usize) -> Option<usize> {
    let [isutcnt, isstdcnt, leapcnt, timecnt, typecnt, charcnt] = counts;
    timecnt
        .checked_mul(size + 1)?
        .checked_add(typecnt.checked_mul(6)?)?
        .checked_add(charcnt)?
        .checked_add(leapcnt.checked_mul(size + 4)?)?
        .checked_add(isstdcnt)?
        .checked_add(isutcnt)
}

/// A POSIX TZ rule, as a zone file's footer says it: its standard offset, and its summer
/// time's offset and when that begins and ends, where it has one. Offsets in seconds east.
#[derive(Debug, PartialEq, Eq)]
struct PosixTz {
    std: i64,
    dst: Option<(i64, PosixWhen, PosixWhen)>,
}

/// When summer time begins or ends: a day of the year, and the time on it on the clock in
/// force before (seconds; negative, or past a day, in version 3).
#[derive(Debug, PartialEq, Eq)]
struct PosixWhen {
    day: PosixDay,
    secs: i64,
}

#[derive(Debug, PartialEq, Eq)]
enum PosixDay {
    /// `Jn`: the day 1–365, February 29 never counted.
    NoLeap(i64),
    /// `n`: the day 0–365, February 29 counted.
    Leap(i64),
    /// `Mm.w.d`: the `d`th weekday (0 Sunday) of week `w` (5 the last) of month `m`.
    Week { month: i64, week: i64, weekday: i64 },
}

impl PosixTz {
    /// `EET-2EEST,M3.5.0/3,M10.5.0/4`, `<+03>-3`, `UTC0`, `IST-1GMT0,M10.5.0,M3.5.0/1`.
    fn parse(text: &str) -> Option<Self> {
        let rest = posix_name(text)?;
        let (west, rest) = posix_secs(rest, 24)?;
        let std = -west;
        if rest.is_empty() {
            return Some(Self { std, dst: None });
        }
        let rest = posix_name(rest)?;
        let (dst, rest) = match posix_secs(rest, 24) {
            Some((west, rest)) => (-west, rest),
            None => (std + 3600, rest),
        };
        let (start, rest) = posix_when(rest.strip_prefix(',')?)?;
        let (end, rest) = posix_when(rest.strip_prefix(',')?)?;
        rest.is_empty().then_some(Self { std, dst: Some((dst, start, end)) })
    }

    /// Its offset from UTC at `utc`.
    fn offset_at(&self, utc: i64) -> Option<i64> {
        let Some((dst, start, end)) = &self.dst else {
            return Some(self.std);
        };
        let (year, _, _) = civil_from_days(utc.checked_add(self.std)?.div_euclid(DAY_S));
        // Each said on the clock in force before it: summer time begins on standard time,
        // and ends on summer time.
        let begins = start.day.epoch_day(year).checked_mul(DAY_S)?.checked_add(start.secs)?.checked_sub(self.std)?;
        let ends = end.day.epoch_day(year).checked_mul(DAY_S)?.checked_add(end.secs)?.checked_sub(*dst)?;
        let summer = if begins < ends { begins <= utc && utc < ends } else { !(ends <= utc && utc < begins) };
        Some(if summer { *dst } else { self.std })
    }
}

impl PosixDay {
    /// The day (from the epoch) it is in `year`.
    fn epoch_day(&self, year: i64) -> i64 {
        let leap = days_in(year, 2) == 29;
        match *self {
            Self::NoLeap(day) => days_from_civil(year, 1, 1) + day - 1 + i64::from(leap && day >= 60),
            Self::Leap(day) => days_from_civil(year, 1, 1) + day,
            Self::Week { month, week, weekday } => {
                // The epoch's first day was a Thursday.
                let first = (days_from_civil(year, month, 1) + 4).rem_euclid(7);
                let mut day = 1 + (weekday - first).rem_euclid(7) + 7 * (week - 1);
                while day > days_in(year, month) {
                    day -= 7;
                }
                days_from_civil(year, month, day)
            }
        }
    }
}

/// A POSIX TZ zone abbreviation at the start of `text` (`EET`, `<+03>`), passed over.
fn posix_name(text: &str) -> Option<&str> {
    let (name, rest) = match text.strip_prefix('<') {
        Some(quoted) => {
            let close = quoted.find('>')?;
            let name = &quoted[..close];
            if !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-')) {
                return None;
            }
            (name, &quoted[close + 1..])
        }
        None => {
            let len = text.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(text.len());
            text.split_at(len)
        }
    };
    (name.len() >= 3).then_some(rest)
}

/// A POSIX TZ signed time at the start of `text` (`-2`, `5`, `+03:30`, `-1:00:00`, `/25`), in
/// seconds, its hours at most `most_hours`, and what follows it.
fn posix_secs(text: &str, most_hours: i64) -> Option<(i64, &str)> {
    let (sign, rest) = match text.as_bytes().first() {
        Some(b'-') => (-1, &text[1..]),
        Some(b'+') => (1, &text[1..]),
        _ => (1, text),
    };
    let (hours, mut rest) = leading_number(rest, 3).filter(|(hours, _)| *hours <= most_hours)?;
    let mut secs = hours * 3600;
    for unit in [60, 1] {
        let Some(after) = rest.strip_prefix(':') else {
            break;
        };
        let (said, after) = leading_number(after, 2).filter(|(said, _)| *said <= 59)?;
        secs += said * unit;
        rest = after;
    }
    Some((sign * secs, rest))
}

/// A POSIX TZ rule's day and optional time (`M3.5.0/3`, `J60`, `0/-1`) at the start of `text`.
fn posix_when(text: &str) -> Option<(PosixWhen, &str)> {
    let (day, rest) = if let Some(rest) = text.strip_prefix('M') {
        let (month, rest) = leading_number(rest, 2).filter(|(month, _)| (1..=12).contains(month))?;
        let (week, rest) = leading_number(rest.strip_prefix('.')?, 1).filter(|(week, _)| (1..=5).contains(week))?;
        let (weekday, rest) = leading_number(rest.strip_prefix('.')?, 1).filter(|(day, _)| *day <= 6)?;
        (PosixDay::Week { month, week, weekday }, rest)
    } else if let Some(rest) = text.strip_prefix('J') {
        let (day, rest) = leading_number(rest, 3).filter(|(day, _)| (1..=365).contains(day))?;
        (PosixDay::NoLeap(day), rest)
    } else {
        let (day, rest) = leading_number(text, 3).filter(|(day, _)| *day <= 365)?;
        (PosixDay::Leap(day), rest)
    };
    let (secs, rest) = match rest.strip_prefix('/') {
        Some(time) => posix_secs(time, 167)?,
        None => (2 * 3600, rest),
    };
    Some((PosixWhen { day, secs }, rest))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::{json, Value};

    use super::*;
    use crate::record::Who;

    const FIXTURE: &str = include_str!("../../tests/fixtures/records/claude.jsonl");
    const PROMPT: &str = "Think it through first. Then do these three things with your tools, one tool call each, in this order: 1) read the file notes.txt; 2) run the shell command `ls no-such-folder` (it fails, which is expected); 3) edit notes.txt so that the word red reads blue. Then reply with exactly one line: DONE.";

    /// The words entries: the person's, the agent's, and the summaries (each reader's
    /// tool calls and reasoning are their own tests').
    fn said(entries: &[Entry]) -> Vec<(Who, &str, Option<u64>)> {
        entries
            .iter()
            .filter(|entry| matches!(entry.who, Who::Person | Who::Agent | Who::Summary))
            .map(|entry| (entry.who, entry.text.as_str(), entry.at_ms))
            .collect()
    }

    fn text(lines: &[Value]) -> String {
        lines.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn a_live_chiefs_transcript_says_the_prompt_the_answer_and_the_summary() {
        let read = entries(FIXTURE);
        let words = said(&read);
        assert_eq!(
            words[..2],
            [(Who::Person, PROMPT, Some(1_793_606_754_992)), (Who::Agent, "DONE.", Some(1_793_606_767_567)),]
        );
        // The compaction's summary, in the user's place: the harness's own words.
        assert_eq!(words.len(), 3);
        assert_eq!((words[2].0, words[2].2), (Who::Summary, Some(1_793_606_778_739)));
        assert!(words[2].1.starts_with("This session is being continued from a previous conversation"));
        // Its calls' results, the command typed (`/compact`), the words Claude Code writes
        // before it, its echo and its output are none of them.
        for left_out in ["/compact", "<local-command", "<command-name>", "The light is red", "Exit code 1"] {
            assert!(!read.iter().any(|entry| entry.text.starts_with(left_out)), "{left_out}");
        }
    }

    #[test]
    fn a_transcript_cut_in_a_line_is_read_from_the_next_line() {
        let prompt_line = FIXTURE.find(PROMPT).unwrap();
        let cut = &FIXTURE[prompt_line + 10..];
        assert_eq!(said(&entries(cut))[..1], [(Who::Agent, "DONE.", Some(1_793_606_767_567))]);
        assert_eq!(said(&entries(cut)).len(), 2);
        let answer_line = FIXTURE.find("\"text\":\"DONE.\"").unwrap();
        let cut = &FIXTURE[answer_line..];
        assert_eq!(entries(cut).iter().map(|entry| entry.who).collect::<Vec<_>>(), [Who::Summary]);
    }

    #[test]
    fn the_persons_words_are_what_they_typed_and_what_claude_code_took_into_a_turn() {
        let lines = [
            json!({"type": "user", "isSidechain": false, "timestamp": "2026-11-02T08:00:00.000Z", "message": {"role": "user", "content": [{"type": "text", "text": "first"}, {"type": "text", "text": "second"}]}}),
            // Pasted while the agent worked: Claude Code took it in at a tool's result.
            json!({"type": "attachment", "isSidechain": false, "timestamp": "2026-11-02T08:00:01.000Z", "attachment": {"type": "queued_command", "commandMode": "prompt", "origin": {"kind": "human"}, "prompt": [{"type": "text", "text": "and this"}]}}),
            // A line with no time.
            json!({"type": "user", "message": {"role": "user", "content": "no time"}}),
            // Words that only quote a command are the person's.
            json!({"type": "user", "message": {"role": "user", "content": "Please run /compact later"}}),
        ];
        assert_eq!(
            said(&entries(&text(&lines))),
            [
                (Who::Person, "first\nsecond", Some(1_793_606_400_000)),
                (Who::Person, "and this", Some(1_793_606_401_000)),
                (Who::Person, "no time", None),
                (Who::Person, "Please run /compact later", None),
            ]
        );
    }

    #[test]
    fn what_claude_code_writes_of_its_own_and_what_a_sidechain_says_are_left_out() {
        let user = |extra: Value, content: Value| {
            let mut line =
                json!({"type": "user", "isSidechain": false, "message": {"role": "user", "content": content}});
            for (key, value) in extra.as_object().unwrap() {
                line[key] = value.clone();
            }
            line
        };
        let lines = [
            user(json!({"isMeta": true}), json!("<local-command-caveat>Run by the user.</local-command-caveat>")),
            user(
                json!({"isMeta": true, "rowSource": "local"}),
                json!("A report Claude Code keeps for the model's next turn."),
            ),
            user(json!({}), json!("<command-name>/model</command-name><command-args>haiku</command-args>")),
            user(json!({}), json!("<local-command-stdout>Set model to Haiku</local-command-stdout>")),
            user(json!({}), json!("<bash-input>ls</bash-input>")),
            user(json!({}), json!("<bash-stdout>a</bash-stdout>")),
            user(json!({}), json!("/compact keep the plan")),
            user(json!({}), json!("/compact")),
            // Claude Code's own record of an interrupt, which no one typed.
            user(json!({}), json!([{"type": "text", "text": "[Request interrupted by user]"}])),
            user(json!({}), json!([{"type": "text", "text": "[Request interrupted by user for tool use]"}])),
            user(
                json!({}),
                json!([{"type": "tool_result", "tool_use_id": "t2", "content": "stopped", "is_error": true}, {"type": "text", "text": "[Request interrupted by user for tool use]"}]),
            ),
            user(json!({"turnCompanion": true}), json!("[Image: source: /tmp/a.png]")),
            user(json!({"queueTranscriptOnly": true}), json!("jobs left running")),
            user(
                json!({"promptSource": "system", "turnOrigin": "task_notification"}),
                json!("<task-notification>done</task-notification>"),
            ),
            user(
                json!({"promptSource": "system", "origin": {"kind": "task-notification"}}),
                json!("<task-notification>ended</task-notification>"),
            ),
            user(json!({}), json!([{"type": "tool_result", "tool_use_id": "t1", "content": "output"}])),
            user(json!({"isSidechain": true}), json!("a subagent's prompt")),
            json!({"type": "assistant", "isSidechain": true, "uuid": "s1", "message": {"id": "m-side", "content": [{"type": "text", "text": "a subagent's answer"}]}}),
            json!({"type": "assistant", "isSidechain": false, "uuid": "a1", "message": {"id": "m1", "content": [{"type": "thinking", "thinking": "hmm"}, {"type": "tool_use", "id": "t1", "name": "Read", "input": {}}]}}),
            json!({"type": "assistant", "isSidechain": false, "uuid": "a2", "isApiErrorMessage": true, "message": {"id": "m2", "model": "<synthetic>", "content": [{"type": "text", "text": "API Error: 529 overloaded"}]}}),
            json!({"type": "assistant", "isSidechain": false, "uuid": "a3", "message": {"id": "m3", "model": "<synthetic>", "content": [{"type": "text", "text": "No response requested."}]}}),
            json!({"type": "attachment", "isSidechain": false, "attachment": {"type": "hook_additional_context", "hookEvent": "UserPromptSubmit", "content": ["the board's context"]}}),
            json!({"type": "attachment", "isSidechain": false, "attachment": {"type": "queued_command", "commandMode": "task-notification", "prompt": "a job ended"}}),
            json!({"type": "attachment", "isSidechain": false, "attachment": {"type": "queued_command", "commandMode": "prompt", "origin": {"kind": "peer"}, "prompt": "another agent's"}}),
            json!({"type": "system", "subtype": "compact_boundary", "content": "Conversation compacted"}),
            json!({"type": "last-prompt", "lastPrompt": "typed"}),
        ];
        // Of all of them, only the agent's own thinking and tool call are read.
        assert_eq!(told(&entries(&text(&lines))), [(Who::Reasoning, "hmm"), (Who::Tool, "Read")]);
    }

    #[test]
    fn a_message_written_in_several_lines_is_one_entry_until_it_holds_a_tools_result() {
        let assistant = |uuid: &str, at: &str, content: Value| json!({"type": "assistant", "isSidechain": false, "uuid": uuid, "timestamp": at, "message": {"id": "m1", "content": content}});
        let lines = [
            assistant("a1", "2026-11-02T08:00:00.000Z", json!([{"type": "thinking", "thinking": "first"}])),
            assistant("a2", "2026-11-02T08:00:01.000Z", json!([{"type": "text", "text": "Reading."}])),
            assistant("a3", "2026-11-02T08:00:02.000Z", json!([{"type": "text", "text": "Then asking."}])),
            assistant(
                "a4",
                "2026-11-02T08:00:03.000Z",
                json!([{"type": "server_tool_use", "id": "s1", "name": "advisor", "input": {}}]),
            ),
            // The advisor's result, in the message itself: what the message says next is after it.
            assistant(
                "a5",
                "2026-11-02T08:00:04.000Z",
                json!([{"type": "advisor_tool_result", "tool_use_id": "s1", "content": {}}]),
            ),
            assistant("a6", "2026-11-02T08:00:05.000Z", json!([{"type": "text", "text": "Advised."}])),
        ];
        assert_eq!(
            said(&entries(&text(&lines))),
            [
                // At its latest words' time: a tool call after them is told after them.
                (Who::Agent, "Reading.\nThen asking.", Some(1_793_606_402_000)),
                (Who::Agent, "Advised.", Some(1_793_606_405_000)),
            ]
        );
        // A message of an error and of the model's words is the model's.
        let lines = [
            json!({"type": "assistant", "uuid": "e1", "isApiErrorMessage": true, "message": {"id": "m9", "content": [{"type": "text", "text": "API Error"}]}}),
            json!({"type": "assistant", "uuid": "e2", "message": {"id": "m9", "content": [{"type": "text", "text": "Done after all."}]}}),
        ];
        assert_eq!(said(&entries(&text(&lines))), [(Who::Agent, "API Error\nDone after all.", None)]);
    }

    /// An assistant's entry of the main conversation on `model`, at `effort`, shaped as
    /// Claude Code 2.1.312 writes one (ConsensFlow 3's `last_used` tests).
    fn on(model: &str, effort: Option<&str>) -> Value {
        json!({"type": "assistant", "isSidechain": false, "effort": effort, "requestedModel": model, "message": {"model": model, "role": "assistant", "content": [{"type": "text", "text": "Done"}]}})
    }

    /// Claude Code's own move: one `fallback` block, from a model to the one the entry names.
    fn fell_back(from: &str, to: &str) -> Value {
        json!({"type": "assistant", "isSidechain": false, "message": {"model": to, "content": [{"type": "fallback", "from": {"model": from}, "to": {"model": to}}]}})
    }

    fn typed(words: &str) -> Value {
        json!({"type": "user", "isSidechain": false, "message": {"role": "user", "content": words}})
    }

    /// A command's echo or output as Claude Code 2.1.316 writes those of a `/model` cancelled.
    fn local_command(content: &str) -> Value {
        json!({"type": "system", "subtype": "local_command", "isSidechain": false, "content": content})
    }

    fn ran_on(model: &str, effort: Option<&str>, by_harness: bool) -> Option<LastUsed> {
        Some(LastUsed { model: model.to_owned(), effort: effort.map(str::to_owned), at_ms: None, by_harness })
    }

    #[test]
    fn a_live_chiefs_transcript_last_ran_on_its_last_assistant_entrys_model_and_effort() {
        let read = last_used(FIXTURE);
        assert_eq!(
            read,
            Some(LastUsed {
                model: "claude-sonnet-5-5".to_owned(),
                effort: Some("medium".to_owned()),
                at_ms: Some(1_793_606_767_567),
                by_harness: false,
            })
        );
        // Cut in that entry, the record's front is lost with it: no entry is left to say.
        let last = FIXTURE.find("\"text\":\"DONE.\"").unwrap();
        assert_eq!(last_used(&FIXTURE[last..]), None);
        assert_eq!(last_used(&text(&[typed("Hi")])), None);
    }

    #[test]
    fn the_last_assistant_entry_says_the_model_and_the_effort_a_flagless_resume_would_lose() {
        let lines =
            [typed("Hi"), on("claude-haiku-5-5", Some("low")), typed("More"), on("claude-haiku-5-5", Some("low"))];
        assert_eq!(last_used(&text(&lines)), ran_on("claude-haiku-5-5", Some("low"), false));
    }

    #[test]
    fn a_switch_shows_only_at_the_next_assistant_entry() {
        // `/model`, and nothing answered yet: what the command wrote names no model.
        let switched = [
            typed("Hi"),
            on("claude-opus-5-5", Some("high")),
            typed("<command-name>/model</command-name>"),
            typed("<local-command-stdout>Set model to Sonnet 5.5</local-command-stdout>"),
        ];
        assert_eq!(last_used(&text(&switched)), ran_on("claude-opus-5-5", Some("high"), false));
        let answered = [&switched[..], &[typed("Go on"), on("claude-sonnet-5-5", Some("medium"))]].concat();
        assert_eq!(last_used(&text(&answered)), ran_on("claude-sonnet-5-5", Some("medium"), false));
    }

    #[test]
    fn a_sidechain_a_synthetic_entry_and_an_api_error_are_passed_over_for_the_entry_before() {
        let mut sidechain = on("claude-haiku-5-5", Some("low"));
        sidechain["isSidechain"] = json!(true);
        // What Claude Code writes itself to close a turn that was cut: no model ran it.
        let synthetic = on("<synthetic>", None);
        let mut refused = on("claude-gone-9-9", None);
        refused["isApiErrorMessage"] = json!(true);
        let blank = on("", Some("low"));
        let lines = [typed("Hi"), on("claude-opus-5-5", Some("high")), sidechain, synthetic, refused, blank];
        assert_eq!(last_used(&text(&lines)), ran_on("claude-opus-5-5", Some("high"), false));
    }

    #[test]
    fn a_fallback_claude_code_made_by_itself_is_the_harnesss_and_one_the_person_made_after_is_theirs() {
        let lines = [
            typed("Hi"),
            on("claude-opus-5-5", Some("high")),
            fell_back("claude-opus-5-5", "claude-sonnet-5-5"),
            on("claude-sonnet-5-5", Some("high")),
            on("claude-sonnet-5-5", Some("high")),
        ];
        assert_eq!(last_used(&text(&lines)), ran_on("claude-sonnet-5-5", Some("high"), true));
        // The fallback's own entry is the harness's too.
        assert_eq!(last_used(&text(&lines[..3])), ran_on("claude-sonnet-5-5", None, true));
        // The person's `/model` back to Sonnet after it, with an Opus turn between: theirs.
        let chosen = [
            &lines[..],
            &[
                on("claude-opus-5-5", Some("high")),
                typed("<command-name>/model</command-name>"),
                on("claude-sonnet-5-5", Some("low")),
            ],
        ]
        .concat();
        assert_eq!(last_used(&text(&chosen)), ran_on("claude-sonnet-5-5", Some("low"), false));
    }

    #[test]
    fn a_model_that_drifted_with_no_word_of_claude_codes_is_taken_as_the_record_says() {
        // An alias repointed under a running session: told, never held.
        let lines = [typed("Hi"), on("claude-opus-5", Some("high")), on("claude-opus-5-5", Some("high"))];
        assert_eq!(last_used(&text(&lines)), ran_on("claude-opus-5-5", Some("high"), false));
    }

    #[test]
    fn the_persons_own_set_model_ends_a_move_claude_code_made_before_it() {
        // As 2.1.316 writes a `/model` confirmed: a user's line, before the next turn.
        let lines = [
            typed("Hi"),
            on("claude-opus-5-5", None),
            fell_back("claude-opus-5-5", "claude-sonnet-5-5"),
            typed("<command-name>/model</command-name>"),
            typed("<local-command-stdout>Set model to `Sonnet 5.5` for this session only</local-command-stdout>"),
            typed("More"),
            on("claude-sonnet-5-5", Some("low")),
        ];
        assert_eq!(last_used(&text(&lines)), ran_on("claude-sonnet-5-5", Some("low"), false));
        // Written as a command's own `system` line, it is the same.
        let mut system = lines.to_vec();
        system[4] = local_command("<local-command-stdout>Set model to `Sonnet 5.5`</local-command-stdout>");
        assert_eq!(last_used(&text(&system)), ran_on("claude-sonnet-5-5", Some("low"), false));
        // A set before a turn is that turn's: a move after it is Claude Code's again.
        let lines = [
            typed("<local-command-stdout>Set model to `Opus 5.5`</local-command-stdout>"),
            on("claude-opus-5-5", None),
            fell_back("claude-opus-5-5", "claude-sonnet-5-5"),
            on("claude-sonnet-5-5", Some("low")),
        ];
        assert_eq!(last_used(&text(&lines)), ran_on("claude-sonnet-5-5", Some("low"), true));
    }

    #[test]
    fn a_cancelled_model_command_is_no_choice_and_the_move_before_it_stays_the_harnesss() {
        let lines = [
            typed("Hi"),
            on("claude-opus-5-5", None),
            fell_back("claude-opus-5-5", "claude-sonnet-5-5"),
            local_command("<command-name>/model</command-name>\n            <command-message>model</command-message>\n            <command-args></command-args>"),
            local_command("<local-command-stdout>Kept model as `Sonnet 5.5`</local-command-stdout>"),
            typed("More"),
            on("claude-sonnet-5-5", Some("low")),
        ];
        assert_eq!(last_used(&text(&lines)), ran_on("claude-sonnet-5-5", Some("low"), true));
    }

    #[test]
    fn words_that_quote_a_set_model_in_a_tools_result_or_the_agents_answer_are_no_choice() {
        // ConsensFlow 3 took the words anywhere in a line; an agent that reads a transcript
        // quotes them. Only the line Claude Code writes for the command is the person's.
        let quoted = "<local-command-stdout>Set model to `Sonnet 5.5`</local-command-stdout>";
        let result = json!({"type": "user", "isSidechain": false, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": quoted}]}});
        let mut answer = on("claude-sonnet-5-5", Some("low"));
        answer["message"]["content"] = json!([{"type": "text", "text": quoted}]);
        // Nor is a subagent's line, in a conversation of its own.
        let mut sidechain = typed(quoted);
        sidechain["isSidechain"] = json!(true);
        let lines = [
            typed("Hi"),
            on("claude-opus-5-5", None),
            fell_back("claude-opus-5-5", "claude-sonnet-5-5"),
            result,
            answer,
            sidechain,
            on("claude-sonnet-5-5", Some("low")),
        ];
        assert_eq!(last_used(&text(&lines)), ran_on("claude-sonnet-5-5", Some("low"), true));
    }

    /// ConsensFlow 3 stopped where the model was the one the last launch asked for, and called
    /// it the person's. Not told the launch, the reader says the move: the host, which knows
    /// what it asked for, compares.
    #[test]
    fn a_launch_that_asks_for_the_model_claude_code_moved_to_still_reads_its_move() {
        let lines = [
            on("claude-opus-5-5", Some("high")),
            fell_back("claude-opus-5-5", "claude-sonnet-5-5"),
            // A reopen with `--model claude-sonnet-5-5`.
            typed("Go on"),
            on("claude-sonnet-5-5", Some("low")),
        ];
        assert_eq!(last_used(&text(&lines)), ran_on("claude-sonnet-5-5", Some("low"), true));
    }

    #[test]
    fn an_entry_says_when_it_was_written() {
        let mut later = on("claude-opus-5-5", Some("high"));
        later["timestamp"] = json!("2026-11-02T08:00:01.000Z");
        let read = last_used(&text(&[on("claude-opus-5-5", Some("high")), later])).unwrap();
        assert_eq!(read.at_ms, Some(1_793_606_401_000));
    }

    #[test]
    fn the_transcript_is_the_file_named_for_its_session_under_projects() {
        let name = "0d6f4f3e-1111-4222-8333-444455556666";
        let under = |dir: PathBuf| RecordAt::Under {
            dir,
            depth: crate::record::CLAUDE_DEPTH,
            path_ends_with: format!("/{name}.jsonl"),
        };
        let home = Path::new("/made/up/home");
        let default_place =
            RecordPlace { env: crate::HostEnv::empty(home), cwd: Path::new("/made/up/project"), launch_dir: None };
        assert_eq!(at(&default_place, name), Ok(under(home.join(".claude").join("projects"))));
        let config = Path::new("/made/up/config");
        let lookup = |k: &str| (k == "CLAUDE_CONFIG_DIR").then(|| config.to_path_buf());
        let custom_place = RecordPlace {
            env: crate::HostEnv::new(home, &lookup),
            cwd: Path::new("/made/up/project"),
            launch_dir: None,
        };
        assert_eq!(at(&custom_place, name), Ok(under(config.join("projects"))));
        assert!(at(&default_place, "../x").is_err());
    }

    fn refused(status: u16, error: &str, words: &str, at: &str) -> Value {
        json!({"type": "assistant", "isApiErrorMessage": true, "apiErrorStatus": status, "error": error,
               "timestamp": at, "message": {"role": "assistant", "model": "<synthetic>",
               "content": [{"type": "text", "text": words}]}})
    }

    fn answered(words: &str, at: &str) -> Value {
        json!({"type": "assistant", "timestamp": at, "message": {"role": "assistant", "model": "claude-sonnet-5-5",
               "content": [{"type": "text", "text": words}]}})
    }

    /// The format ConsensFlow 3's reader takes (`claude/record/project.rs`); no refusal of
    /// Claude Code's has been recorded by ConsensFlow 4.
    #[test]
    fn a_turn_claude_code_ended_on_an_api_refusal_for_rate_or_credit_is_that_refusal() {
        use crate::record::Refused;
        let limit = refused(429, "rate_limit", "API Error: 429 {\"type\":\"error\"}", "2026-12-03T10:00:05.000Z");
        let read = refusal(&text(&[typed("go on"), limit.clone()])).unwrap();
        assert_eq!(
            (read.refused, read.at_ms, read.resets_at_ms),
            (Refused::Rate, iso_ms("2026-12-03T10:00:05.000Z"), None)
        );
        assert!(read.said.starts_with("API Error: 429"), "{}", read.said);
        let credit = refused(
            400,
            "invalid_request",
            "Your credit balance is too low to access the Anthropic API.",
            "2026-12-03T10:00:06.000Z",
        );
        assert_eq!(refusal(&text(&[typed("go on"), credit])).map(|r| r.refused), Some(Refused::Credits));
        // Answered after it: the turn did not end refused.
        assert_eq!(refusal(&text(&[limit, answered("Done.", "2026-12-03T10:01:00.000Z")])), None);
        // A refusal for a moment is not one.
        let busy = refused(529, "server_error", "API Error: 529 Overloaded", "2026-12-03T10:00:07.000Z");
        assert_eq!(refusal(&text(&[busy])), None);
    }

    /// An API error that is no refusal is the error the turn ended in, as it was said; a
    /// refusal is one too, and is still read as that refusal; the agent's answer after either
    /// clears it.
    #[test]
    fn a_turn_claude_code_ended_on_any_api_error_is_that_turn_error_until_the_agent_answers() {
        use crate::Harness as _;
        let at = "2026-12-03T10:00:07.000Z";
        let busy = refused(500, "api_error", "API Error: 500\n api_key = sk-live-51HfFzKQ2vX9wT8pL3mN", at);
        let read = crate::Claude.record_turn_error(&text(&[typed("go on"), busy.clone()])).unwrap();
        assert_eq!(
            (read.said.as_str(), read.at_ms),
            ("API Error: 500 api_key = sk-live-51HfFzKQ2vX9wT8pL3mN", iso_ms(at))
        );
        assert_eq!(crate::Claude.record_refusal(&text(std::slice::from_ref(&busy))), None);
        assert_eq!(crate::Claude.record_turn_error(&text(&[busy, answered("Done.", at)])), None);
        let limit = refused(429, "rate_limit", "API Error: 429 rate limited", at);
        assert_eq!(
            crate::Claude.record_refusal(&text(std::slice::from_ref(&limit))).map(|r| r.refused),
            Some(crate::record::Refused::Rate)
        );
        assert_eq!(
            crate::Claude.record_turn_error(&text(&[limit])).map(|e| e.said),
            Some("API Error: 429 rate limited".to_owned())
        );
        assert_eq!(crate::Claude.record_turn_error(&text(&[typed("go on"), answered("Done.", at)])), None);
    }

    /// A subscription's usage limit, in the words Claude Code writes of it, ends in when it
    /// resets: seconds since the epoch, after a `|`.
    #[test]
    fn a_usage_limit_that_says_when_it_resets_is_read_with_its_reset() {
        use crate::record::Refused;
        let at = "2026-12-03T10:00:05.000Z";
        let limit = refused(429, "rate_limit", "Claude AI usage limit reached|1793640000", at);
        let read = refusal(&text(&[limit])).unwrap();
        assert_eq!((read.refused, read.resets_at_ms), (Refused::Usage, Some(1_793_640_000_000)));
        assert_eq!(read.said, "Claude AI usage limit reached");
        // No time, a time of no sense, or a time not at the end: no reset.
        for words in [
            "Claude AI usage limit reached",
            "Claude AI usage limit reached|",
            "Claude AI usage limit reached|0",
            "Claude AI usage limit reached|-5",
            "Claude AI usage limit reached|17936400x",
            "Claude AI usage limit reached|99999999999999999999",
            "Claude AI usage limit reached|1793640000 later",
        ] {
            let read = refusal(&text(&[refused(429, "rate_limit", words, at)])).unwrap();
            assert_eq!((read.refused, read.resets_at_ms), (Refused::Usage, None), "{words}");
        }
        // A line's end after it is no matter.
        assert_eq!(trailing_reset("limit|1793640000\n"), Some(("limit", 1_793_640_000_000)));
        // A credit refusal carries none, whatever its words end in.
        let credit = refused(400, "billing_error", "You're out of usage credits|1793640000", at);
        let read = refusal(&text(&[credit])).unwrap();
        assert_eq!((read.refused, read.resets_at_ms), (Refused::Credits, None));
    }

    /// The moment a UTC time says, in ms.
    fn utc(at: &str) -> u64 {
        iso_ms(at).unwrap()
    }

    /// Claude Code's five-hour spend limit says when it resets as a time of day in a zone: read
    /// from when its line was written, today's if still ahead, else the next day's.
    #[test]
    fn a_spend_limit_that_says_its_reset_as_a_time_of_day_is_read_from_when_it_was_written() {
        use crate::record::Refused;
        let words = "You've hit your individual spend limit, resets 4:20pm (UTC)";
        for (at, resets) in [
            ("2026-12-09T15:46:00.000Z", Some("2026-12-09T16:20:00Z")),
            ("2026-12-09T17:00:00.000Z", Some("2026-12-10T16:20:00Z")),
            ("2026-12-09T16:35:00.000Z", Some("2026-12-10T16:20:00Z")),
            // At the very moment, or a little after: that reset is running late, and when it
            // comes is not known (the board's default rest stands), not a day's rest.
            ("2026-12-09T16:20:00.000Z", None),
            ("2026-12-09T16:20:05.000Z", None),
            ("2026-12-09T16:34:59.999Z", None),
        ] {
            // Its words alone say what it is: no status, no code of a limit's.
            let read = refusal(&text(&[refused(400, "invalid_request", words, at)])).unwrap();
            assert_eq!((read.refused, read.resets_at_ms), (Refused::Usage, resets.map(utc)), "{at}");
            assert_eq!(read.said, words);
        }
        // A trailing reset in seconds goes first, whatever the words before it say.
        let both = refused(429, "rate_limit", "Usage limit · resets 4pm (UTC)|1793640000", "2026-12-09T15:46:00.000Z");
        assert_eq!(refusal(&text(&[both])).unwrap().resets_at_ms, Some(1_793_640_000_000));
        // A line with no time of its own has nothing to read the time of day from.
        let mut untimed = refused(400, "invalid_request", words, "2026-12-09T15:46:00.000Z");
        untimed.as_object_mut().unwrap().remove("timestamp");
        let read = refusal(&text(&[untimed])).unwrap();
        assert_eq!((read.refused, read.at_ms, read.resets_at_ms), (Refused::Usage, None, None));
        // A credit refusal carries none.
        let credit = refused(
            400,
            "billing_error",
            "Your credit balance is too low, resets 4pm (UTC)",
            "2026-12-09T15:46:00.000Z",
        );
        assert_eq!(refusal(&text(&[credit])).unwrap().resets_at_ms, None);
    }

    #[test]
    fn a_reset_said_as_a_time_of_day_is_read_on_a_twelve_or_twenty_four_hour_clock_with_or_without_a_date() {
        let anchor = utc("2026-12-09T15:46:00Z");
        for (words, resets) in [
            ("resets 4pm (UTC)", "2026-12-09T16:00:00Z"),
            ("resets 12am (UTC)", "2026-12-10T00:00:00Z"),
            ("resets 12:20am (UTC)", "2026-12-10T00:20:00Z"),
            ("resets 12pm (UTC)", "2026-12-10T12:00:00Z"),
            ("resets 4:20 PM UTC", "2026-12-09T16:20:00Z"),
            ("Resets at 16:20 (UTC)", "2026-12-09T16:20:00Z"),
            ("limit reached — resets 4:20pm (GMT).", "2026-12-09T16:20:00Z"),
            ("limit · resets 16:20Z", "2026-12-09T16:20:00Z"),
            ("resets Dec 10, 4:20pm (UTC)", "2026-12-10T16:20:00Z"),
            ("resets Dec 10 at 4:20pm (UTC)", "2026-12-10T16:20:00Z"),
            ("resets December 10th, 2026, 4:20pm (UTC)", "2026-12-10T16:20:00Z"),
            ("resets dec. 10 2027 at 4:20pm (UTC)", "2027-12-10T16:20:00Z"),
            // A fixed offset, in brackets or after the time.
            ("resets 4:20pm (UTC+02:00)", "2026-12-10T14:20:00Z"),
            ("resets 6:20pm (UTC+02:00)", "2026-12-09T16:20:00Z"),
            ("resets 6:20pm GMT+2", "2026-12-09T16:20:00Z"),
            ("resets 11am (-0500)", "2026-12-09T16:00:00Z"),
            ("resets 9:50pm (+05:30)", "2026-12-09T16:20:00Z"),
            // The next day on the zone's calendar: its date is not UTC's.
            ("resets 1am (UTC+02:00)", "2026-12-09T23:00:00Z"),
            ("resets 12:30am (UTC-05:00)", "2026-12-10T05:30:00Z"),
        ] {
            assert_eq!(text_reset(words, anchor), Some(utc(resets)), "{words}");
        }
        // A month and a day with no year: the anchor's year, or the next where that is past.
        let eve = utc("2026-12-31T20:00:00Z");
        assert_eq!(text_reset("resets Dec 31, 11pm (UTC)", eve), Some(utc("2026-12-31T23:00:00Z")));
        assert_eq!(text_reset("resets Jan 2, 4pm (UTC)", eve), Some(utc("2027-01-02T16:00:00Z")));
        assert_eq!(text_reset("resets January 1 at 2am (UTC)", eve), Some(utc("2027-01-01T02:00:00Z")));
        // A leap day not in the anchor's year is the next year's that has it.
        assert_eq!(
            text_reset("resets Feb 29, 4pm (UTC)", utc("2027-12-01T00:00:00Z")),
            Some(utc("2028-02-29T16:00:00Z"))
        );
    }

    #[test]
    fn a_reset_with_no_sense_or_no_zone_the_board_can_read_is_none() {
        let anchor = utc("2026-12-09T15:46:00Z");
        for words in [
            "resets 13pm (UTC)",
            "resets 0am (UTC)",
            "resets 25:00 (UTC)",
            "resets 16:60 (UTC)",
            "resets 4:5pm (UTC)",
            "resets 4 (UTC)",
            "resets 16 (UTC)",
            "resets Feb 30, 4pm (UTC)",
            "resets Feb 29, 2027, 4pm (UTC)",
            "resets Smarch 3, 4pm (UTC)",
            "resets 4:20pm",
            "resets 4:20pm today",
            "resets 4:20pm ()",
            "resets 4:20pm (UTC+15)",
            "resets 4:20pm (UTC+2:3)",
            "resets 4:20pm (../etc/passwd)",
            "resets 4:20pm (/etc/passwd)",
            "resets 4:20pm (Europe/../../etc/passwd)",
            "resets 4:20pm (Europe//Bucharest)",
            "resets 4:20pm (Europe/Bucharest/)",
            "resets 4:20pm (Nowhere/Atlantis)",
            "presets 4pm (UTC)",
            "resetsat 4pm (UTC)",
            "resets in 2 hours",
            "Claude AI usage limit reached",
        ] {
            assert_eq!(text_reset(words, anchor), None, "{words}");
        }
        let long = format!("resets 4:20pm ({})", "A".repeat(ZONE_NAME_MOST + 1));
        assert_eq!(text_reset(&long, anchor), None);
    }

    /// The same words in a place's zone, as the system's zone file says it: winter and
    /// summer time, a day the clock moves on, and the times it skips and says twice.
    #[test]
    fn a_reset_in_a_places_zone_is_read_by_the_systems_zone_file_in_winter_and_in_summer() {
        if !Path::new(ZONE_FILES).join("Europe/Bucharest").is_file() {
            return;
        }
        let words = "You've hit your individual spend limit — resets 4:20pm (Europe/Bucharest)";
        for (at, resets) in [
            // EET, UTC+2.
            ("2026-12-09T12:00:00Z", "2026-12-09T14:20:00Z"),
            ("2026-12-09T15:00:00Z", "2026-12-10T14:20:00Z"),
            // EEST, UTC+3.
            ("2026-07-09T12:00:00Z", "2026-07-09T13:20:00Z"),
            // Read on the 28th of March on EET, it resets on the 29th, on EEST.
            ("2026-03-28T20:00:00Z", "2026-03-29T13:20:00Z"),
            // Read on the 24th of October on EEST, it resets on the 25th, on EET.
            ("2026-10-24T20:00:00Z", "2026-10-25T14:20:00Z"),
        ] {
            assert_eq!(text_reset(words, utc(at)), Some(utc(resets)), "{at}");
        }
        // 03:30 on the 29th of March is skipped: read on the offset before, it is 04:30 EEST.
        let skipped = text_reset("resets 3:30am (Europe/Bucharest)", utc("2026-03-28T20:00:00Z"));
        assert_eq!(skipped, Some(utc("2026-03-29T01:30:00Z")));
        // 03:30 on the 25th of October is said twice: the first, on EEST.
        let twice = text_reset("resets 3:30am (Europe/Bucharest)", utc("2026-10-24T20:00:00Z"));
        assert_eq!(twice, Some(utc("2026-10-25T00:30:00Z")));
    }

    /// A zone file: `transitions` (time, type) over `offsets`, version 1, or a later one with
    /// its footer.
    fn tzif_bytes(version: u8, transitions: &[(i64, u8)], offsets: &[i32], footer: &str) -> Vec<u8> {
        tzif_leaping(version, transitions, offsets, footer, 0)
    }

    /// The same, with `leaps` leap second records.
    fn tzif_leaping(version: u8, transitions: &[(i64, u8)], offsets: &[i32], footer: &str, leaps: u32) -> Vec<u8> {
        let header = || {
            let mut bytes = b"TZif".to_vec();
            bytes.push(version);
            bytes.extend([0; 15]);
            let timecnt = u32::try_from(transitions.len()).unwrap();
            let typecnt = u32::try_from(offsets.len()).unwrap();
            for count in [0, 0, leaps, timecnt, typecnt, 1] {
                bytes.extend(u32::to_be_bytes(count));
            }
            bytes
        };
        let block = |size: usize| {
            let mut bytes = Vec::new();
            for (at, _) in transitions {
                match size {
                    4 => bytes.extend(i32::try_from(*at).unwrap().to_be_bytes()),
                    _ => bytes.extend(at.to_be_bytes()),
                }
            }
            bytes.extend(transitions.iter().map(|(_, kind)| *kind));
            for offset in offsets {
                bytes.extend(offset.to_be_bytes());
                bytes.extend([0, 0]);
            }
            bytes.push(0);
            for _ in 0..leaps {
                bytes.extend(vec![0; size + 4]);
            }
            bytes
        };
        let mut bytes = header();
        bytes.extend(block(4));
        if version != 0 {
            bytes.extend(header());
            bytes.extend(block(8));
            bytes.extend(format!("\n{footer}\n").bytes());
        }
        bytes
    }

    #[test]
    fn a_zone_file_is_read_by_its_transitions_then_its_footer_and_a_malformed_one_is_none() {
        let summer = utc("2026-07-01T00:00:00Z") / 1000;
        let winter = utc("2026-12-01T00:00:00Z") / 1000;
        let (summer, winter) = (i64::try_from(summer).unwrap(), i64::try_from(winter).unwrap());
        // Version 1: the first type before the first transition, the last type after the last.
        let v1 = Tzif::parse(&tzif_bytes(0, &[(0, 1)], &[0, 3600], "")).unwrap();
        assert_eq!((v1.offset_at(-10), v1.offset_at(0), v1.offset_at(winter)), (Some(0), Some(3600), Some(3600)));
        // Version 2: its footer's rule after its last transition, a type's offset before.
        let eet = "EET-2EEST,M3.5.0/3,M10.5.0/4";
        let v2 = Tzif::parse(&tzif_bytes(b'2', &[(-100, 1), (0, 0)], &[7200, 3600], eet)).unwrap();
        assert_eq!(v2.offset_at(-50), Some(3600));
        assert_eq!((v2.offset_at(winter), v2.offset_at(summer)), (Some(7200), Some(10_800)));
        // A footer that is empty says nothing of what holds after the last transition.
        let unknown = Tzif::parse(&tzif_bytes(b'3', &[(0, 0)], &[7200], "")).unwrap();
        assert_eq!((unknown.offset_at(-1), unknown.offset_at(winter)), (Some(7200), None));
        // No transitions: the footer's rule.
        let utc_file = Tzif::parse(&tzif_bytes(b'2', &[], &[0], "UTC0")).unwrap();
        assert_eq!(utc_file.offset_at(winter), Some(0));
        // Malformed: cut short, its magic or version wrong, a type past its types, transitions
        // out of order, leap seconds counted, a footer that does not read.
        let good = tzif_bytes(b'2', &[(0, 0)], &[7200], eet);
        assert!(Tzif::parse(&good).is_some());
        for cut in [0, 10, 44, good.len() / 2, good.len() - 1] {
            assert!(Tzif::parse(&good[..cut]).is_none(), "cut at {cut}");
        }
        let mut magic = good.clone();
        magic[0] = b'X';
        assert!(Tzif::parse(&magic).is_none());
        assert!(Tzif::parse(&tzif_bytes(b'1', &[(0, 0)], &[7200], eet)).is_none());
        assert!(Tzif::parse(&tzif_bytes(b'2', &[(0, 1)], &[7200], eet)).is_none());
        assert!(Tzif::parse(&tzif_bytes(b'2', &[(10, 0), (5, 0)], &[7200], eet)).is_none());
        assert!(Tzif::parse(&tzif_bytes(b'2', &[(0, 0)], &[7200], "EET-2EEST")).is_none());
        assert!(Tzif::parse(&tzif_leaping(b'2', &[(0, 0)], &[7200], eet, 0)).is_some());
        assert!(Tzif::parse(&tzif_leaping(b'2', &[(0, 0)], &[7200], eet, 1)).is_none());
        assert!(Tzif::parse(&tzif_leaping(0, &[(0, 0)], &[7200], "", 1)).is_none());
    }

    #[test]
    fn a_footers_rule_says_summer_time_north_and_south_of_the_equator_and_a_malformed_one_is_none() {
        let at = |text: &str| i64::try_from(utc(text) / 1000).unwrap();
        let rule = |text: &str| PosixTz::parse(text).unwrap();
        let eet = rule("EET-2EEST,M3.5.0/3,M10.5.0/4");
        for (when, offset) in [
            ("2026-03-29T00:59:59Z", 7200),
            ("2026-03-29T01:00:00Z", 10_800),
            ("2026-10-25T00:59:59Z", 10_800),
            ("2026-10-25T01:00:00Z", 7200),
        ] {
            assert_eq!(eet.offset_at(at(when)), Some(offset), "{when}");
        }
        // The default time (02:00) and summer offset (an hour on).
        let est = rule("EST5EDT,M3.2.0,M11.1.0");
        for (when, offset) in [
            ("2026-03-08T06:59:59Z", -18_000),
            ("2026-03-08T07:00:00Z", -14_400),
            ("2026-11-01T05:59:59Z", -14_400),
            ("2026-11-01T06:00:00Z", -18_000),
        ] {
            assert_eq!(est.offset_at(at(when)), Some(offset), "{when}");
        }
        // South: summer over the new year.
        let sydney = rule("AEST-10AEDT,M10.1.0,M4.1.0/3");
        assert_eq!(sydney.offset_at(at("2026-01-15T00:00:00Z")), Some(39_600));
        assert_eq!(sydney.offset_at(at("2026-07-15T00:00:00Z")), Some(36_000));
        // A "summer" offset behind the standard one (Dublin's winter time).
        let dublin = rule("IST-1GMT0,M10.5.0,M3.5.0/1");
        assert_eq!(dublin.offset_at(at("2026-01-15T00:00:00Z")), Some(0));
        assert_eq!(dublin.offset_at(at("2026-07-15T00:00:00Z")), Some(3600));
        // Bracketed names, and no summer time.
        assert_eq!(rule("<+03>-3").offset_at(at("2026-07-15T00:00:00Z")), Some(10_800));
        assert_eq!(rule("<-0330>3:30").std, -12_600);
        // Days by number: J60 is the 1st of March, leap year or not; 59 is the 29th of February
        // in a leap year.
        assert_eq!(PosixDay::NoLeap(60).epoch_day(2028), days_from_civil(2028, 3, 1));
        assert_eq!(PosixDay::NoLeap(60).epoch_day(2027), days_from_civil(2027, 3, 1));
        assert_eq!(PosixDay::Leap(59).epoch_day(2028), days_from_civil(2028, 2, 29));
        for text in
            ["", "EET", "E-2", "EET-25", "EET-2EEST", "EET-2EEST,M13.1.0,M10.5.0", "EET-2EEST,M3.5.0,J0", "<+03-3"]
        {
            assert_eq!(PosixTz::parse(text), None, "{text}");
        }
    }

    /// A time the clock skips is read on the offset before the skip; one it says twice is the
    /// first: with a zone of a footer's rule alone, on every system.
    #[test]
    fn a_time_the_clock_skips_moves_on_and_one_it_says_twice_is_the_first() {
        let zone = Zone::Rules(Tzif::parse(&tzif_bytes(b'2', &[], &[7200], "EET-2EEST,M3.5.0/3,M10.5.0/4")).unwrap());
        let local = |text: &str| i64::try_from(utc(text) / 1000).unwrap();
        let ms = |secs: Option<i64>| secs.map(|secs| u64::try_from(secs * 1000).unwrap());
        assert_eq!(ms(zone.utc_of_local(local("2026-03-29T03:30:00Z"))), Some(utc("2026-03-29T01:30:00Z")));
        assert_eq!(ms(zone.utc_of_local(local("2026-10-25T03:30:00Z"))), Some(utc("2026-10-25T00:30:00Z")));
        assert_eq!(ms(zone.utc_of_local(local("2026-12-09T16:20:00Z"))), Some(utc("2026-12-09T14:20:00Z")));
        assert_eq!(ms(zone.utc_of_local(local("2026-07-09T16:20:00Z"))), Some(utc("2026-07-09T13:20:00Z")));
    }

    /// Each entry's who, and its words.
    fn told(entries: &[Entry]) -> Vec<(Who, &str)> {
        entries.iter().map(|entry| (entry.who, entry.text.as_str())).collect()
    }

    #[test]
    fn a_transcript_gives_the_agents_tool_calls_and_its_thinking_in_their_place() {
        let read = entries(FIXTURE);
        assert_eq!(
            told(&read)[..5],
            [
                (Who::Person, PROMPT),
                (Who::Tool, "Read file_path: /work/app/notes.txt"),
                (
                    Who::Tool,
                    "Bash command: ls no-such-folder; description: List a nonexistent folder (expected to fail)"
                ),
                (
                    Who::Tool,
                    "Edit file_path: /work/app/notes.txt; new_string: blue; old_string: red; replace_all: false"
                ),
                (Who::Agent, "DONE."),
            ]
        );
        // What a tool gave back is never read (the agent's own summary may tell of it).
        let mut not_summaries = read.iter().filter(|entry| entry.who != Who::Summary);
        assert!(not_summaries.all(|entry| !entry.text.contains("No such file or directory")), "{read:?}");
        // Its thinking: in the words Claude Code wrote, each block of a message a line of its
        // own; none where it kept a signature alone, or the block redacted.
        let line = |id: &str, uuid: &str, block: Value| {
            json!({"type": "assistant", "uuid": uuid, "timestamp": "2026-12-03T10:00:00.000Z",
                "message": {"id": id, "role": "assistant", "content": [block]}})
        };
        let lines = [
            line("m1", "u1", json!({"type": "thinking", "thinking": "Read the notes first.", "signature": "s"})),
            line("m1", "u2", json!({"type": "text", "text": "Reading."})),
            line("m1", "u3", json!({"type": "tool_use", "id": "t1", "name": "Read", "input": {"file_path": "n"}})),
            line("m2", "u4", json!({"type": "thinking", "thinking": "", "signature": "s"})),
            line("m2", "u5", json!({"type": "redacted_thinking", "data": "x"})),
            line("m2", "u6", json!({"type": "text", "text": "Done."})),
        ];
        assert_eq!(
            told(&entries(&text(&lines))),
            [
                (Who::Reasoning, "Read the notes first."),
                (Who::Agent, "Reading."),
                (Who::Tool, "Read file_path: n"),
                (Who::Reasoning, ""),
                (Who::Reasoning, ""),
                (Who::Agent, "Done."),
            ]
        );
    }

    #[test]
    fn qm_claude_refusal() {
        use crate::{Claude, Harness as _, QuotaScope};
        let log = include_str!("../../tests/fixtures/records/quota/claude.jsonl");
        let read = Claude.record_refusal(log).unwrap();
        assert_eq!(read.refused, crate::record::Refused::Usage);
        assert_eq!((read.at_ms, read.resets_at_ms), (Some(1_796_140_800_000), Some(1_796_142_000_000)));
        assert_eq!(Claude.quota_scope(Some("opus"), &read), QuotaScope::Model("Fable"));
        // This form is a Claude heading only, with none of the generic usage phrases.
        let heading = log.replace("You've hit your Fable limit", "Fable limit reached");
        let named = Claude.record_refusal(&heading).unwrap();
        assert_eq!((named.refused, named.resets_at_ms), (read.refused, read.resets_at_ms));
        assert_eq!(Claude.quota_scope(Some("opus"), &named), QuotaScope::Model("Fable"));
        let rate = Claude.status_refusal("API Error: 429 Too Many Requests", 0).unwrap();
        assert_eq!(Claude.quota_scope(Some("opus"), &rate), QuotaScope::Member);
        assert_eq!((rate.refused, rate.resets_at_ms), (crate::record::Refused::Rate, None));
        let bare = log.replace(&read.said, "API Error: 429 Too Many Requests · resets 4:20pm (UTC)");
        let rate = Claude.record_refusal(&bare).unwrap();
        assert_eq!((rate.refused, rate.resets_at_ms), (crate::record::Refused::Rate, None));
        assert_eq!(Claude.quota_scope(Some("fable"), &rate), QuotaScope::Member);
        assert_eq!(Claude.record_refusal(&format!("{log}\n{}", typed("Usage limit reached"))), None);
        let tool =
            json!({"type":"user","message":{"content":[{"type":"tool_result","content":"429 Usage limit reached"}]}});
        assert_eq!(Claude.record_refusal(&tool.to_string()), None);
    }

    #[test]
    fn qm_claude_multiline_heading_keeps_its_model() {
        use crate::{record::Refused, Claude, Harness as _, QuotaScope};
        let log = include_str!("../../tests/fixtures/records/quota/claude.jsonl");
        let mut line: Value = serde_json::from_str(log).unwrap();
        let heading = "Fable limit reached";
        let reset = "resets 4:20pm (UTC)";
        line["message"]["content"] = json!([{"type":"text","text":heading},{"type":"text","text":reset}]);
        let at = 1_796_140_800_000;
        let record = Claude.record_refusal(&line.to_string()).unwrap();
        let status = Claude.status_refusal(&format!("{heading}\n{reset}"), at).unwrap();
        assert_eq!(record, status);
        assert_eq!((record.refused, record.resets_at_ms), (Refused::Usage, Some(1_796_142_000_000)));
        assert_eq!(Claude.quota_scope(Some("opus"), &record), QuotaScope::Model("Fable"));
        assert!(!record.said.contains('\n'));
        let long = Claude.status_refusal(&format!("{heading}\n{reset}\n{}", "x".repeat(500)), at).unwrap();
        assert_eq!(Claude.quota_scope(Some("opus"), &long), QuotaScope::Model("Fable"));
        assert!(long.said.chars().count() <= crate::record::SAID_MOST + 1);
        assert!(!long.said.contains('\n'));
        let bare = Claude.status_refusal(&format!("API Error: 429\n{heading}\n{reset}"), at).unwrap();
        assert_eq!((bare.refused, bare.resets_at_ms), (Refused::Rate, None));
        assert_eq!(Claude.quota_scope(Some("opus"), &bare), QuotaScope::Member);
        line["error"] = json!("billing_error");
        let credit = Claude.record_refusal(&line.to_string()).unwrap();
        assert_eq!((credit.refused, credit.resets_at_ms), (Refused::Credits, None));
        assert_eq!(Claude.quota_scope(Some("opus"), &credit), QuotaScope::Account);
    }
}
