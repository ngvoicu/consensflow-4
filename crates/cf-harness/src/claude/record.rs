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
    field, iso_ms, lines, plain_name, text_of, Draft, Entry, LastUsed, RecordAt, RecordPlace, Who, CLAUDE_DEPTH,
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
    let mut last = None;
    for line in lines(text) {
        let line = Some(&line);
        if text_of(line, "type") != Some("assistant") || field(line, "isSidechain") == Some(&Value::Bool(true)) {
            continue;
        }
        if field(line, "isApiErrorMessage") != Some(&Value::Bool(true)) {
            last = None;
            continue;
        }
        let words = claude_text(field(field(line, "message"), "content"));
        let status =
            field(line, "apiErrorStatus").and_then(Value::as_u64).and_then(|status| u16::try_from(status).ok());
        last = crate::record::refused_for(status, text_of(line, "error"), &words).map(|refused| {
            let (shown, resets_at_ms) = if refused == crate::record::Refused::Quota {
                match trailing_reset(&words) {
                    Some((prefix, ms)) => (prefix, Some(ms)),
                    None => (words.as_str(), None),
                }
            } else {
                (words.as_str(), None)
            };
            crate::record::Refusal {
                refused,
                said: crate::record::one_line(shown),
                at_ms: text_of(line, "timestamp").and_then(iso_ms),
                resets_at_ms,
            }
        });
    }
    last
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
    fn a_turn_claude_code_ended_on_an_api_refusal_for_quota_or_credit_is_that_refusal() {
        use crate::record::Refused;
        let limit = refused(429, "rate_limit", "API Error: 429 {\"type\":\"error\"}", "2026-12-03T10:00:05.000Z");
        let read = refusal(&text(&[typed("go on"), limit.clone()])).unwrap();
        assert_eq!(
            (read.refused, read.at_ms, read.resets_at_ms),
            (Refused::Quota, iso_ms("2026-12-03T10:00:05.000Z"), None)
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

    /// A subscription's usage limit, in the words Claude Code writes of it, ends in when it
    /// resets: seconds since the epoch, after a `|`.
    #[test]
    fn a_usage_limit_that_says_when_it_resets_is_read_with_its_reset() {
        use crate::record::Refused;
        let at = "2026-12-03T10:00:05.000Z";
        let limit = refused(429, "rate_limit", "Claude AI usage limit reached|1793640000", at);
        let read = refusal(&text(&[limit])).unwrap();
        assert_eq!((read.refused, read.resets_at_ms), (Refused::Quota, Some(1_793_640_000_000)));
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
            assert_eq!((read.refused, read.resets_at_ms), (Refused::Quota, None), "{words}");
        }
        // A line's end after it is no matter.
        assert_eq!(trailing_reset("limit|1793640000\n"), Some(("limit", 1_793_640_000_000)));
        // A credit refusal carries none, whatever its words end in.
        let credit = refused(400, "billing_error", "You're out of usage credits|1793640000", at);
        let read = refusal(&text(&[credit])).unwrap();
        assert_eq!((read.refused, read.resets_at_ms), (Refused::Credits, None));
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
}
