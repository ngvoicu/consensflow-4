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

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::record::{field, iso_ms, lines, plain_name, text_of, Draft, Entry, RecordAt, RecordPlace, Who, DEPTH};

/// Where Claude Code keeps the transcript of the session `name`: the file named `<name>.jsonl`
/// under the `projects` folder of its config folder.
pub(super) fn at(place: &RecordPlace<'_>, name: &str) -> Result<RecordAt, String> {
    plain_name("Claude Code", name)?;
    let config = place
        .claude_config
        .map_or_else(|| place.home.join(".claude"), std::path::Path::to_path_buf);
    Ok(RecordAt::Under {
        dir: config.join("projects"),
        depth: DEPTH,
        path_ends_with: format!("/{name}.jsonl"),
    })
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
                let text = claude_text(content);
                let id = text_of(message, "id")
                    .filter(|id| !id.is_empty())
                    .map_or_else(|| format!("line {place}"), str::to_owned);
                let record = text_of(Some(&line), "uuid").map_or_else(|| format!("line {place}"), str::to_owned);
                let holds_a_result = blocks(content)
                    .iter()
                    .any(|block| matches!(text_of(Some(block), "type"), Some("tool_result" | "advisor_tool_result")));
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
    let holds_results = blocks(content)
        .iter()
        .any(|block| text_of(Some(block), "type") == Some("tool_result"));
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
        || text
            .strip_prefix("/compact")
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
}

/// A message's text: text, or the text blocks of a list, a line each.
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

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::{json, Value};

    use super::*;
    use crate::record::Who;

    const FIXTURE: &str = include_str!("../../tests/fixtures/records/claude.jsonl");
    const PROMPT: &str = "Think it through first. Then do these three things with your tools, one tool call each, in this order: 1) read the file notes.txt; 2) run the shell command `ls no-such-folder` (it fails, which is expected); 3) edit notes.txt so that the word red reads blue. Then reply with exactly one line: DONE.";

    fn said(entries: &[Entry]) -> Vec<(Who, &str, Option<u64>)> {
        entries.iter().map(|entry| (entry.who, entry.text.as_str(), entry.at_ms)).collect()
    }

    fn text(lines: &[Value]) -> String {
        lines.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn a_live_chiefs_transcript_says_the_prompt_the_answer_and_the_summary() {
        let read = entries(FIXTURE);
        assert_eq!(
            said(&read[..2]),
            [
                (Who::Person, PROMPT, Some(1_793_606_754_992)),
                (Who::Agent, "DONE.", Some(1_793_606_767_567)),
            ]
        );
        // The compaction's summary, in the user's place: the harness's own words.
        assert_eq!(read.len(), 3);
        assert_eq!((read[2].who, read[2].at_ms), (Who::Summary, Some(1_793_606_778_739)));
        assert!(read[2].text.starts_with("This session is being continued from a previous conversation"));
        // Its thinking, its three calls and their results, the command typed (`/compact`), the
        // words Claude Code writes before it, its echo and its output are none of them.
        for left_out in ["/compact", "<local-command", "<command-name>", "The light is red", "Exit code 1"] {
            assert!(!read.iter().any(|entry| entry.text.starts_with(left_out)), "{left_out}");
        }
    }

    #[test]
    fn a_transcript_cut_in_a_line_is_read_from_the_next_line() {
        let prompt_line = FIXTURE.find(PROMPT).unwrap();
        let cut = &FIXTURE[prompt_line + 10..];
        assert_eq!(said(&entries(cut))[..1], [(Who::Agent, "DONE.", Some(1_793_606_767_567))]);
        assert_eq!(entries(cut).len(), 2);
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
            let mut line = json!({"type": "user", "isSidechain": false, "message": {"role": "user", "content": content}});
            for (key, value) in extra.as_object().unwrap() {
                line[key] = value.clone();
            }
            line
        };
        let lines = [
            user(json!({"isMeta": true}), json!("<local-command-caveat>Run by the user.</local-command-caveat>")),
            user(json!({"isMeta": true, "rowSource": "local"}), json!("A report Claude Code keeps for the model's next turn.")),
            user(json!({}), json!("<command-name>/model</command-name><command-args>haiku</command-args>")),
            user(json!({}), json!("<local-command-stdout>Set model to Haiku</local-command-stdout>")),
            user(json!({}), json!("<bash-input>ls</bash-input>")),
            user(json!({}), json!("<bash-stdout>a</bash-stdout>")),
            user(json!({}), json!("/compact keep the plan")),
            user(json!({}), json!("/compact")),
            // Claude Code's own record of an interrupt, which no one typed.
            user(json!({}), json!([{"type": "text", "text": "[Request interrupted by user]"}])),
            user(json!({}), json!([{"type": "text", "text": "[Request interrupted by user for tool use]"}])),
            user(json!({}), json!([{"type": "tool_result", "tool_use_id": "t2", "content": "stopped", "is_error": true}, {"type": "text", "text": "[Request interrupted by user for tool use]"}])),
            user(json!({"turnCompanion": true}), json!("[Image: source: /tmp/a.png]")),
            user(json!({"queueTranscriptOnly": true}), json!("jobs left running")),
            user(json!({"promptSource": "system", "turnOrigin": "task_notification"}), json!("<task-notification>done</task-notification>")),
            user(json!({"promptSource": "system", "origin": {"kind": "task-notification"}}), json!("<task-notification>ended</task-notification>")),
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
        assert_eq!(said(&entries(&text(&lines))), []);
    }

    #[test]
    fn a_message_written_in_several_lines_is_one_entry_until_it_holds_a_tools_result() {
        let assistant = |uuid: &str, at: &str, content: Value| {
            json!({"type": "assistant", "isSidechain": false, "uuid": uuid, "timestamp": at, "message": {"id": "m1", "content": content}})
        };
        let lines = [
            assistant("a1", "2026-11-02T08:00:00.000Z", json!([{"type": "thinking", "thinking": "first"}])),
            assistant("a2", "2026-11-02T08:00:01.000Z", json!([{"type": "text", "text": "Reading."}])),
            assistant("a3", "2026-11-02T08:00:02.000Z", json!([{"type": "text", "text": "Then asking."}])),
            assistant("a4", "2026-11-02T08:00:03.000Z", json!([{"type": "server_tool_use", "id": "s1", "name": "advisor", "input": {}}])),
            // The advisor's result, in the message itself: what the message says next is after it.
            assistant("a5", "2026-11-02T08:00:04.000Z", json!([{"type": "advisor_tool_result", "tool_use_id": "s1", "content": {}}])),
            assistant("a6", "2026-11-02T08:00:05.000Z", json!([{"type": "text", "text": "Advised."}])),
        ];
        assert_eq!(
            said(&entries(&text(&lines))),
            [
                (Who::Agent, "Reading.\nThen asking.", Some(1_793_606_403_000)),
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

    fn place<'a>(home: &'a Path, config: Option<&'a Path>) -> RecordPlace<'a> {
        RecordPlace {
            home,
            claude_config: config,
            codex_home: None,
            pi_sessions: None,
            data_home: None,
            cwd: Path::new("/made/up/project"),
        }
    }

    #[test]
    fn the_transcript_is_the_file_named_for_its_session_under_projects() {
        let name = "0d6f4f3e-1111-4222-8333-444455556666";
        let under = |dir: PathBuf| RecordAt::Under {
            dir,
            depth: crate::record::DEPTH,
            path_ends_with: format!("/{name}.jsonl"),
        };
        let home = Path::new("/made/up/home");
        assert_eq!(at(&place(home, None), name), Ok(under(home.join(".claude").join("projects"))));
        let config = Path::new("/made/up/config");
        assert_eq!(at(&place(home, Some(config)), name), Ok(under(config.join("projects"))));
        assert!(at(&place(home, None), "../x").is_err());
    }
}
