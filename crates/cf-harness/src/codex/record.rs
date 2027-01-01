//! Codex's record of a thread: its rollout, `rollout-<time>-<thread>.jsonl` in a folder of a
//! day under its `sessions` folder, read as ConsensFlow 3 reads it (`codex/paths.rs`,
//! `codex/record.rs`, `codex/record/inputs.rs`). A rollout Codex compressed
//! (`….jsonl.zst`) is not read here.
//!
//! - Each input of the person's is written twice: as the model's message (`response_item`, a
//!   `message` of the `user`) and as the item Codex completed (`event_msg`, a `UserMessage`),
//!   under ids that do not name each other. They are one entry: an input is the twin of the
//!   first input of the other telling in the same turn with the same words, so the same words
//!   said twice are two entries. The first telling is the entry, with its time.
//! - The agent's words are its messages, both tellings under one id: the latest words at the
//!   latest time, unless Codex marked them its final answer (`phase: final_answer`), which no
//!   later telling changes.
//! - The summary of a compaction is a `compacted` line's `message`.
//! - A tool call is what the agent asked: in Codex 0.177.4, where the models call tools from a
//!   script, the script (`exec`). An image made is an entry beside it, told once: by the item
//!   Codex completed (`image_gen.generation`), or by an older Codex's `image_generation_call`.
//!
//! Left out: what tools gave back, the other calls a script made; and the user's messages
//! that are no words of the person's for the model, as ConsensFlow 3 tells them: those Codex
//! writes of its own (the thread's environment, the project's `AGENTS.md`, a subagent's
//! notification), and its records of a shell command the person ran or of a turn they cut.
//!
//! What the thread last ran on is its newest turn's context or switch applied
//! ([`last_used`]).

use std::collections::HashMap;

use serde_json::Value;

use crate::record::{
    field, iso_ms, lines, plain_name, text_of, Draft, Entry, LastUsed, RecordAt, RecordPlace, Who, CODEX_DEPTH,
};

/// Where Codex keeps the rollout of the thread `name`: the file named
/// `rollout-<time>-<name>.jsonl` in a folder of a day (`YYYY/MM/DD`) under the `sessions`
/// folder of its home. Compressed, the same name ends in `.zst`.
///
/// Codex names a thread by a UUIDv7, whose time says the day: only the day folders around it are
/// looked in ([`crate::record::day_folders`]). A name that is no UUIDv7 is looked for in the
/// whole tree of days, three folders down.
pub(super) fn at(place: &RecordPlace<'_>, name: &str) -> Result<RecordAt, String> {
    plain_name("Codex", name)?;
    let sessions = sessions_dir(&place.env);
    let path_ends_with = format!("-{name}.jsonl");
    Ok(match crate::record::uuidv7_ms(name) {
        Some(ms) => RecordAt::UnderOneOf { dirs: crate::record::day_folders(&sessions, ms), depth: 0, path_ends_with },
        None => RecordAt::Under { dir: sessions, depth: CODEX_DEPTH, path_ends_with },
    })
}

/// Codex's `sessions` root folder (`$CODEX_HOME/sessions`, else `~/.codex/sessions`).
pub fn sessions_dir(env: &crate::HostEnv<'_>) -> std::path::PathBuf {
    env.path("CODEX_HOME").unwrap_or_else(|| env.home.join(".codex")).join("sessions")
}

/// Parses a rollout filename (`rollout-YYYY-MM-DDTHH-MM-SS-<thread>.jsonl`, ignoring `.zst`
/// backups/other files) and returns `<thread>` when valid.
pub fn rollout_thread_id(file_name: &str) -> Option<&str> {
    let rest = file_name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    const TS_SHAPE: &[u8] = b"dddd-dd-ddTdd-dd-dd-";
    if rest.len() <= TS_SHAPE.len() {
        return None;
    }
    let (ts, id) = rest.split_at(TS_SHAPE.len());
    let valid_ts = ts.bytes().zip(TS_SHAPE).all(|(found, &expected)| match expected {
        b'd' => found.is_ascii_digit(),
        literal => found == literal,
    });
    (valid_ts && plain_name("Codex", id).is_ok()).then_some(id)
}

/// Metadata extracted from line 1 (`type == "session_meta"`) of a Codex rollout JSONL file.
/// Returns `(thread_id, cwd, timestamp_ms)` for a root session: none for a sub-agent's rollout, nor for
/// a side conversation's (`/side`), which is a fork of the one it was asked beside.
pub fn session_meta(first_line: &str) -> Option<(String, String, Option<i64>)> {
    let parsed: Value = serde_json::from_str(first_line.trim()).ok()?;
    if parsed.get("type").and_then(Value::as_str) != Some("session_meta") {
        return None;
    }
    let payload = parsed.get("payload")?;
    // Ignore sub-agent threads (`payload.source.subagent` or `payload.parent_thread_id`).
    if payload.get("parent_thread_id").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) {
        return None;
    }
    if payload.get("thread_source").and_then(Value::as_str) == Some("tui_side_chat") {
        return None;
    }
    if let Some(source) = payload.get("source") {
        if source.as_str().is_some_and(|s| s.eq_ignore_ascii_case("subagent"))
            || source.get("subagent").is_some_and(|v| !v.is_null() && v != &Value::Bool(false))
        {
            return None;
        }
    }
    let id = payload.get("id").and_then(Value::as_str)?.trim();
    plain_name("Codex", id).ok()?;
    let cwd = payload.get("cwd").and_then(Value::as_str)?.trim();
    if cwd.is_empty() {
        return None;
    }
    let ts = parsed
        .get("timestamp")
        .or_else(|| payload.get("timestamp"))
        .and_then(Value::as_str)
        .and_then(crate::record::rfc3339_ms);
    Some((id.to_owned(), cwd.to_owned(), ts))
}

/// How the user's messages that Codex writes itself begin, and those that record what the
/// person did rather than say it (ConsensFlow 3's `WRITTEN_BY_CODEX` and `is_a_prompt`).
const NOT_THE_PERSONS_WORDS: [&str; 5] = [
    "<environment_context>",
    "# AGENTS.md instructions",
    "<subagent_notification>",
    "<user_shell_command>",
    "<turn_aborted>",
];

/// Which line told an input.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Telling {
    /// The model's own message: a `response_item`.
    Model,
    /// The item Codex completed: an `item_completed` `UserMessage`.
    Codex,
}

/// An input told once, in a turn, that the other telling has not repeated yet.
struct Told {
    telling: Telling,
    words: String,
    entry: usize,
}

/// A rollout, while it is read.
#[derive(Default)]
struct Rollout {
    drafts: Vec<Draft>,
    /// Where each entry is among the drafts, by the ids its lines gave it.
    ids: HashMap<String, usize>,
    /// The entries whose words Codex marked its final answer.
    final_answers: Vec<usize>,
    /// The turn the last `task_started` began.
    current_turn: Option<String>,
    /// The inputs of each turn told once so far.
    inputs: HashMap<String, Vec<Told>>,
}

/// Recognizes ONLY a whole, single-line, well-formed Codex `::browser-complete{title="..."}`
/// directive and returns its unescaped plain-text display title (`eval-bcu-04.md`).
///
/// Rejects empty or whitespace-only titles, multi-line / fenced / quoted / inline / embedded
/// occurrences, extra attributes, invalid escapes, and any malformed directive so ordinary text
/// keeps ordinary rendering. Callers must preserve the raw message text intact for search and copy.
pub fn parse_browser_complete_directive(text: &str) -> Option<String> {
    if text.contains(['\n', '\r']) {
        return None;
    }
    let trimmed = text.trim_matches(|c| c == ' ' || c == '\t');
    let inner = trimmed.strip_prefix("::browser-complete{")?.strip_suffix('}')?;
    let attr = inner.trim_matches(|c| c == ' ' || c == '\t');
    let rest = attr.strip_prefix("title=\"")?;

    let mut title = String::with_capacity(rest.len());
    let mut chars = rest.chars();
    let mut closed = false;
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                closed = true;
                break;
            }
            '\\' => match chars.next()? {
                '"' => title.push('"'),
                '\\' => title.push('\\'),
                't' => title.push('\t'),
                _ => return None,
            },
            c if c.is_control() => return None,
            c => title.push(c),
        }
    }
    if !closed || !chars.as_str().is_empty() {
        return None;
    }
    if title.trim().is_empty() {
        return None;
    }
    Some(title)
}

/// Returns a neutral plain-text display title for a Codex assistant commentary
/// `::browser-complete{title="..."}` directive ONLY when provenance and phase match strictly
/// (`harness_id == "codex"`, `who == Who::Agent`, `phase == Some("commentary")`) (`eval-bcu-04.md`).
pub fn browser_complete_display_title(harness_id: &str, who: Who, phase: Option<&str>, text: &str) -> Option<String> {
    if harness_id != "codex" || who != Who::Agent || phase != Some("commentary") {
        return None;
    }
    parse_browser_complete_directive(text)
}

/// What a rollout says.
pub(super) fn entries(text: &str) -> Vec<Entry> {
    let mut rollout = Rollout::default();
    for line in lines(text) {
        let at_ms = text_of(Some(&line), "timestamp").and_then(iso_ms);
        let payload = field(Some(&line), "payload");
        match text_of(Some(&line), "type") {
            Some("response_item") => rollout.response_item(payload, at_ms),
            Some("event_msg") => rollout.event(payload, at_ms),
            Some("compacted") => {
                let summary = text_of(payload, "message").unwrap_or_default().to_owned();
                rollout.drafts.push(Draft { who: Some(Who::Summary), text: summary, at_ms });
            }
            _ => {}
        }
    }
    crate::record::said(rollout.drafts)
}

impl Rollout {
    /// The turn a line is in: the one it names, else the one that began last. One it names that
    /// is no text is none, and none has no twin.
    fn turn(&self, named: Option<&Value>) -> Option<String> {
        match named {
            None | Some(Value::Null) => self.current_turn.clone(),
            Some(Value::String(turn)) if !turn.is_empty() => Some(turn.clone()),
            Some(_) => None,
        }
    }

    /// A `response_item`: a message of the user's or the assistant's, the agent's reasoning (the
    /// summary Codex wrote of it; no words where it wrote none), or a tool call of its.
    fn response_item(&mut self, payload: Option<&Value>, at_ms: Option<u64>) {
        let id = text_of(payload, "id");
        let call = |name: &str, asked: Option<&Value>| Some(crate::record::tool_call(name, asked));
        let tool = match text_of(payload, "type") {
            Some("message") => None,
            Some("reasoning") => {
                let summary: Vec<&str> = field(payload, "summary")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|part| text_of(Some(part), "text"))
                    .collect();
                self.add(id, Some(Who::Reasoning), summary.join("\n"), at_ms);
                return;
            }
            Some("function_call") => call(text_of(payload, "name").unwrap_or("a tool"), field(payload, "arguments")),
            Some("custom_tool_call") => call(text_of(payload, "name").unwrap_or("a tool"), field(payload, "input")),
            Some("local_shell_call") => {
                let command = field(field(payload, "action"), "command").cloned().unwrap_or(Value::Null);
                call("shell", Some(&serde_json::json!({ "command": command })))
            }
            Some("web_search_call") => {
                let query = field(field(payload, "action"), "query").cloned().unwrap_or(Value::Null);
                call("web_search", Some(&serde_json::json!({ "query": query })))
            }
            Some("image_generation_call") => Some(image_call(field(payload, "revised_prompt"))),
            _ => return,
        };
        if let Some(tool) = tool {
            self.add(id, Some(Who::Tool), tool, at_ms);
            return;
        }
        let text = content_text(field(payload, "content"));
        if text.trim().is_empty() {
            return;
        }
        let turn = self.turn(field(field(payload, "internal_chat_message_metadata_passthrough"), "turn_id"));
        let id = text_of(payload, "id");
        match text_of(payload, "role") {
            Some("user") => self.input(id, Telling::Model, turn, text, at_ms),
            Some("assistant") => {
                self.add(id, Some(Who::Agent), text, at_ms);
            }
            _ => {}
        }
    }

    /// An `event_msg`: a turn's start, or an item Codex completed.
    fn event(&mut self, payload: Option<&Value>, at_ms: Option<u64>) {
        let named = field(payload, "turn_id");
        match text_of(payload, "type") {
            Some("task_started") => {
                self.current_turn = named.and_then(Value::as_str).map(str::to_owned);
            }
            Some("item_completed") => {
                let item = field(payload, "item");
                let id = text_of(item, "id");
                if text_of(item, "kind") == Some("image_gen.generation") {
                    self.add(id, Some(Who::Tool), image_call(field(item, "revisedPrompt")), at_ms);
                    return;
                }
                let text = content_text(field(item, "content"));
                if text.trim().is_empty() {
                    return;
                }
                match text_of(item, "type") {
                    Some("UserMessage") => {
                        let turn = self.turn(named);
                        self.input(id, Telling::Codex, turn, text, at_ms);
                    }
                    Some("AgentMessage") => {
                        let entry = self.add(id, Some(Who::Agent), text.clone(), at_ms);
                        if text_of(item, "phase") == Some("final_answer") {
                            self.drafts[entry].text = text;
                            self.final_answers.push(entry);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// A user's input as `telling` told it: an entry, unless it is the twin of one the other
    /// telling made, which the twin's id then names too.
    fn input(&mut self, id: Option<&str>, telling: Telling, turn: Option<String>, text: String, at_ms: Option<u64>) {
        let told = turn.as_ref().and_then(|turn| self.inputs.get_mut(turn));
        if let Some(told) = told {
            if let Some(twin) = told.iter().position(|one| one.telling != telling && one.words == text) {
                let entry = told.remove(twin).entry;
                if let Some(id) = id {
                    self.ids.entry(id.to_owned()).or_insert(entry);
                }
                return;
            }
        }
        let theirs = !NOT_THE_PERSONS_WORDS.iter().any(|opening| text.trim_start().starts_with(opening));
        let entry = self.add(id, theirs.then_some(Who::Person), text.clone(), at_ms);
        if let Some(turn) = turn {
            self.inputs.entry(turn).or_default().push(Told { telling, words: text, entry });
        }
    }

    /// The entry `id` names, added, or brought up to date: the latest words, unless they are
    /// a final answer's, and the latest time. Its `who` is the one it was first given.
    fn add(&mut self, id: Option<&str>, who: Option<Who>, text: String, at_ms: Option<u64>) -> usize {
        if let Some(&entry) = id.and_then(|id| self.ids.get(id)) {
            if !text.is_empty() && !self.final_answers.contains(&entry) {
                self.drafts[entry].text = text;
            }
            self.drafts[entry].at_ms = at_ms;
            return entry;
        }
        self.drafts.push(Draft { who, text, at_ms });
        let entry = self.drafts.len() - 1;
        if let Some(id) = id {
            self.ids.insert(id.to_owned(), entry);
        }
        entry
    }
}

/// An image the agent had made: what was asked to be drawn, never the image itself (the line's
/// `result`, the picture in base64).
fn image_call(prompt: Option<&Value>) -> String {
    crate::record::tool_call("image_generation", Some(&serde_json::json!({ "prompt": prompt })))
}

/// A message's text: text, or the `text` of each part that has one, a line each.
fn content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| text_of(Some(part), "text"))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// What a rollout says its thread last ran on, as ConsensFlow 3 reads it
/// (`codex/last_used.rs`): the newest of its `turn_context` lines (`payload.model`,
/// `payload.effort`, written as each turn begins) and its `thread_settings_applied` events
/// (`thread_settings.model`, `.reasoning_effort`, written when a switch is applied, before any
/// turn of it). One that names no model is passed over. Codex is never said to have moved by
/// itself: no move of its own was ever recorded.
pub(super) fn last_used(text: &str) -> Option<LastUsed> {
    lines(text).filter_map(|line| settings_of(&line)).last()
}

/// The model and effort a turn's context or an applied switch names.
fn settings_of(line: &Value) -> Option<LastUsed> {
    let payload = field(Some(line), "payload");
    let (model, effort) = match text_of(Some(line), "type") {
        Some("turn_context") => (text_of(payload, "model"), text_of(payload, "effort")),
        Some("event_msg") if text_of(payload, "type") == Some("thread_settings_applied") => {
            let settings = field(payload, "thread_settings");
            (text_of(settings, "model"), text_of(settings, "reasoning_effort"))
        }
        _ => return None,
    };
    Some(LastUsed {
        model: model.filter(|model| !model.is_empty())?.to_owned(),
        effort: effort.map(str::to_owned),
        at_ms: text_of(Some(line), "timestamp").and_then(iso_ms),
        by_harness: false,
    })
}

/// The refusal the record's last turn ended in, as Codex writes it: an `error` event, or a
/// `task_complete` whose `error` names it, by its `codex_error_info` and its message; a quota's
/// reset from the fullest window of the latest `rate_limits`. None where a later turn began or
/// the agent answered after it, or the turn it ended in ended with no error of its own.
pub(super) fn refusal(text: &str) -> Option<crate::record::Refusal> {
    failure(text).refusal
}

/// The error the record's last turn ended in, whatever it was, as [`refusal`] reads it: an
/// `error` event's message, or a `task_complete`'s `error`.
pub(super) fn turn_error(text: &str) -> Option<crate::record::TurnError> {
    failure(text).error
}

/// The refusal and the error the record's last turn ended in, in one walk.
fn failure(text: &str) -> crate::record::TurnFailure {
    let mut last = crate::record::TurnFailure::default();
    let mut limits: Option<Value> = None;
    // Whether an `error` event was written in the turn under way: Codex then ends the turn with
    // a `task_complete` that carries no error, which does not clear it.
    let mut errored_this_turn = false;
    for line in lines(text) {
        let payload = field(Some(&line), "payload");
        let at_ms = || text_of(Some(&line), "timestamp").and_then(iso_ms);
        match (text_of(Some(&line), "type"), text_of(payload, "type")) {
            (Some("event_msg"), Some("token_count")) => {
                limits = field(payload, "rate_limits").filter(|now| now.is_object()).cloned();
            }
            (Some("response_item"), Some("message")) if text_of(payload, "role") == Some("user") => {
                limits = None;
                last = crate::record::TurnFailure::default();
                errored_this_turn = false;
            }
            (Some("event_msg"), Some("task_started" | "user_message")) => {
                limits = None;
                last = crate::record::TurnFailure::default();
                errored_this_turn = false;
            }
            (Some("event_msg"), Some("error")) => {
                // A refusal stands over a later error of the same turn's that is none.
                if let Some(refusal) = refused(payload, at_ms(), limits.as_ref()) {
                    last.refusal = Some(refusal);
                }
                last.erred(text_of(payload, "message").unwrap_or_default(), at_ms());
                errored_this_turn = true;
            }
            (Some("event_msg"), Some("task_complete")) => {
                if let Some(error) = field(payload, "error").filter(|e| !e.is_null()) {
                    last.refusal = refused(Some(error), at_ms(), limits.as_ref());
                    last.erred(text_of(Some(error), "message").unwrap_or_default(), at_ms());
                } else if !errored_this_turn {
                    last = crate::record::TurnFailure::default();
                }
                limits = None;
                errored_this_turn = false;
            }
            // The agent said something after it: the turn went on.
            (Some("event_msg"), Some("agent_message")) | (Some("response_item"), Some("message"))
                if text_of(payload, "role").is_none_or(|role| role == "assistant") =>
            {
                last = crate::record::TurnFailure::default();
                errored_this_turn = false;
            }
            _ => {}
        }
    }
    last
}

/// What an error of Codex's (an `error` event's payload, a `task_complete`'s `error`) is, from
/// its `codex_error_info` and its `message`, where it is a refusal.
fn refused(error: Option<&Value>, at_ms: Option<u64>, limits: Option<&Value>) -> Option<crate::record::Refusal> {
    let words = text_of(error, "message").unwrap_or_default();
    let refused = crate::record::refused_for(None, error_code(field(error, "codex_error_info")), words)?;
    Some(crate::record::Refusal {
        refused,
        said: crate::record::one_line(words),
        at_ms,
        resets_at_ms: if refused == crate::record::Refused::Usage { fullest_reset(limits) } else { None },
    })
}

/// A `codex_error_info`'s code: the text itself, or the one field's name of a code that carries
/// more (`{"http_connection_failed": {…}}`).
fn error_code(info: Option<&Value>) -> Option<&str> {
    match info? {
        Value::String(code) => Some(code),
        Value::Object(fields) if fields.len() == 1 => fields.keys().next().map(String::as_str),
        _ => None,
    }
}

/// A reset needs a full window from this turn. Never borrow the other
/// window's reset if the full one has none, or guess between two full ones.
fn fullest_reset(limits: Option<&Value>) -> Option<u64> {
    let mut full = ["primary", "secondary"].into_iter().filter(|name| {
        field(field(limits, name), "used_percent").and_then(Value::as_f64).is_some_and(|used| used >= 100.0)
    });
    let name = match text_of(limits, "rate_limit_reached_type") {
        Some(reached) => full.find(|name| *name == reached)?,
        None => {
            let only = full.next()?;
            full.next().is_none().then_some(only)?
        }
    };
    field(field(limits, name), "resets_at")?.as_u64()?.checked_mul(1000).filter(|ms| *ms > 0)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::{json, Value};

    use super::*;
    use crate::record::Who;

    const FIXTURE: &str = include_str!("../../tests/fixtures/records/codex.jsonl");
    const PROMPT: &str = "Ultrathink: think hard about the order first. Then do these three things with your tools, one tool call each, in this order: 1) read the file notes.txt; 2) run the shell command `ls no-such-folder` (it fails, which is expected); 3) edit notes.txt so that the word red reads blue. Then reply with exactly one line: DONE.";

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
    fn a_live_chiefs_rollout_says_the_prompt_once_and_the_answer_once() {
        // Each is written twice, as the model's message and as the item Codex completed. The
        // compaction wrote no summary, and is none.
        assert_eq!(
            said(&entries(FIXTURE)),
            [(Who::Person, PROMPT, Some(1_793_609_949_122)), (Who::Agent, "DONE", Some(1_793_609_956_213)),]
        );
    }

    #[test]
    fn a_rollout_cut_in_the_prompts_first_telling_keeps_its_second() {
        let first = FIXTURE.find("\"type\":\"response_item\"").unwrap();
        let cut = &FIXTURE[first + 20..];
        assert_eq!(
            said(&entries(cut)),
            [(Who::Person, PROMPT, Some(1_793_609_949_123)), (Who::Agent, "DONE", Some(1_793_609_956_213)),]
        );
    }

    fn told(turn: &str, id: &str, role: &str, words: &str, at: &str) -> Value {
        json!({"timestamp": at, "type": "response_item", "payload": {"type": "message", "id": id, "role": role, "content": [{"type": "input_text", "text": words}], "internal_chat_message_metadata_passthrough": {"turn_id": turn}}})
    }

    fn completed(turn: &str, item: Value, at: &str) -> Value {
        json!({"timestamp": at, "type": "event_msg", "payload": {"type": "item_completed", "turn_id": turn, "item": item}})
    }

    #[test]
    fn the_same_words_twice_in_a_turn_are_two_entries_and_a_twin_is_one() {
        let lines = [
            json!({"type": "event_msg", "payload": {"type": "task_started", "turn_id": "t1"}}),
            told("t1", "m1", "user", "continue", "2026-11-02T08:00:00.000Z"),
            told("t1", "m2", "user", "continue", "2026-11-02T08:00:01.000Z"),
            completed(
                "t1",
                json!({"type": "UserMessage", "id": "u1", "content": [{"type": "text", "text": "continue"}]}),
                "2026-11-02T08:00:02.000Z",
            ),
            completed(
                "t1",
                json!({"type": "UserMessage", "id": "u2", "content": [{"type": "text", "text": "continue"}]}),
                "2026-11-02T08:00:03.000Z",
            ),
            // In another turn, the same words are another input.
            completed(
                "t2",
                json!({"type": "UserMessage", "id": "u3", "content": [{"type": "text", "text": "continue"}]}),
                "2026-11-02T08:00:04.000Z",
            ),
            // A turn named by none of its lines is the one that began last.
            json!({"timestamp": "2026-11-02T08:00:05.000Z", "type": "response_item", "payload": {"type": "message", "id": "m3", "role": "user", "content": [{"type": "input_text", "text": "and now"}]}}),
            completed(
                "t1",
                json!({"type": "UserMessage", "id": "u4", "content": [{"type": "text", "text": "and now"}]}),
                "2026-11-02T08:00:06.000Z",
            ),
        ];
        assert_eq!(
            said(&entries(&text(&lines))),
            [
                (Who::Person, "continue", Some(1_793_606_400_000)),
                (Who::Person, "continue", Some(1_793_606_401_000)),
                (Who::Person, "continue", Some(1_793_606_404_000)),
                (Who::Person, "and now", Some(1_793_606_405_000)),
            ]
        );
    }

    #[test]
    fn an_answer_marked_final_keeps_its_words_and_takes_the_latest_time() {
        let lines = [
            completed(
                "t1",
                json!({"type": "AgentMessage", "id": "a1", "phase": "commentary", "content": [{"type": "Text", "text": "Reading the diff."}]}),
                "2026-11-02T08:00:00.000Z",
            ),
            completed(
                "t1",
                json!({"type": "AgentMessage", "id": "a2", "phase": "final_answer", "content": [{"type": "Text", "text": "Done."}]}),
                "2026-11-02T08:00:01.000Z",
            ),
            json!({"timestamp": "2026-11-02T08:00:02.000Z", "type": "response_item", "payload": {"type": "message", "id": "a2", "role": "assistant", "content": [{"type": "output_text", "text": "Done, said again."}]}}),
            // No time.
            json!({"type": "response_item", "payload": {"type": "message", "id": "a3", "role": "assistant", "content": [{"type": "output_text", "text": "Later."}]}}),
        ];
        assert_eq!(
            said(&entries(&text(&lines))),
            [
                (Who::Agent, "Reading the diff.", Some(1_793_606_400_000)),
                (Who::Agent, "Done.", Some(1_793_606_402_000)),
                (Who::Agent, "Later.", None),
            ]
        );
    }

    #[test]
    fn what_codex_writes_of_its_own_and_its_tools_output_are_left_out_and_its_calls_and_a_summary_are_kept() {
        let lines = [
            json!({"type": "event_msg", "payload": {"type": "task_started", "turn_id": "t1"}}),
            told(
                "t1",
                "m1",
                "user",
                "<environment_context>\n  <cwd>/work</cwd>\n</environment_context>",
                "2026-11-02T08:00:00.000Z",
            ),
            completed(
                "t1",
                json!({"type": "UserMessage", "id": "u1", "content": [{"type": "text", "text": "<environment_context>\n  <cwd>/work</cwd>\n</environment_context>"}]}),
                "2026-11-02T08:00:00.000Z",
            ),
            told("t1", "m2", "user", "# AGENTS.md instructions for /work", "2026-11-02T08:00:00.000Z"),
            told("t1", "m3", "user", "<subagent_notification>done</subagent_notification>", "2026-11-02T08:00:00.000Z"),
            told("t1", "m4", "user", "<user_shell_command>ls</user_shell_command>", "2026-11-02T08:00:00.000Z"),
            told("t1", "m5", "user", "<turn_aborted>The user interrupted.</turn_aborted>", "2026-11-02T08:00:00.000Z"),
            told("t1", "m6", "developer", "the role text", "2026-11-02T08:00:00.000Z"),
            json!({"type": "response_item", "payload": {"type": "reasoning", "id": "r1", "summary": [{"type": "summary_text", "text": "thinking"}]}}),
            json!({"type": "response_item", "payload": {"type": "function_call", "call_id": "c1", "name": "shell", "arguments": "{}"}}),
            json!({"type": "response_item", "payload": {"type": "function_call_output", "id": "o1", "call_id": "c1", "output": "out"}}),
            completed(
                "t1",
                json!({"type": "CommandExecution", "id": "x1", "aggregated_output": "out"}),
                "2026-11-02T08:00:00.000Z",
            ),
            completed(
                "t1",
                json!({"type": "Reasoning", "id": "r1", "summary_text": ["thinking"]}),
                "2026-11-02T08:00:00.000Z",
            ),
            json!({"timestamp": "2026-11-02T08:00:09.000Z", "type": "compacted", "payload": {"message": "What was done so far."}}),
        ];
        assert_eq!(said(&entries(&text(&lines))), [(Who::Summary, "What was done so far.", Some(1_793_606_409_000))]);
        assert_eq!(
            whose(&entries(&text(&lines))),
            [(Who::Reasoning, "thinking"), (Who::Tool, "shell"), (Who::Summary, "What was done so far.")]
        );
    }

    /// A turn's context, as Codex 0.165.0 writes it as the turn begins.
    fn turn(model: &str, effort: &str, at: &str) -> Value {
        json!({"timestamp": at, "type": "turn_context", "payload": {"model": model, "effort": effort, "cwd": "/w"}})
    }

    /// A switch, as Codex writes it once applied, before any turn of it.
    fn applied(model: &str, effort: &str, at: &str) -> Value {
        json!({"timestamp": at, "type": "event_msg", "payload": {"type": "thread_settings_applied", "thread_settings": {"model": model, "reasoning_effort": effort}}})
    }

    fn answered(words: &str) -> Value {
        json!({"type": "response_item", "payload": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": words}]}})
    }

    fn ran_on(model: &str, effort: Option<&str>, at_ms: Option<u64>) -> Option<LastUsed> {
        Some(LastUsed { model: model.to_owned(), effort: effort.map(str::to_owned), at_ms, by_harness: false })
    }

    #[test]
    fn a_recorded_rollout_last_ran_on_its_newest_settings_and_one_with_none_says_nothing() {
        // A turn's context and the settings applied with it, at the same instant, neither with
        // an effort: none was picked (T-1939's recording, Codex on a stand-in provider).
        let cut = include_str!("../../tests/fixtures/records/codex-cut.jsonl");
        assert_eq!(last_used(cut), ran_on("gpt-5.1", None, Some(1_795_302_863_328)));
        // The rollout read for its words has no turn's context left in it.
        assert_eq!(last_used(FIXTURE), None);
    }

    #[test]
    fn the_last_turns_context_says_the_model_and_the_effort() {
        let lines = [
            turn("gpt-6-luna", "high", "2026-11-02T08:00:00.000Z"),
            answered("Hi"),
            turn("gpt-6-luna", "low", "2026-11-02T08:00:01.000Z"),
            answered("Done"),
        ];
        assert_eq!(last_used(&text(&lines)), ran_on("gpt-6-luna", Some("low"), Some(1_793_606_401_000)));
    }

    #[test]
    fn a_switch_applied_before_any_turn_of_it_is_the_model_used_last() {
        let lines = [
            turn("gpt-6-luna", "low", "2026-11-02T08:00:00.000Z"),
            answered("Hi"),
            applied("gpt-6.1-sol", "medium", "2026-11-02T08:00:02.000Z"),
        ];
        assert_eq!(last_used(&text(&lines)), ran_on("gpt-6.1-sol", Some("medium"), Some(1_793_606_402_000)));
        // And the next turn's context, once it begins, says the same.
        let lines =
            [&lines[..], &[turn("gpt-6.1-sol", "medium", "2026-11-02T08:00:03.000Z"), answered("Done")]].concat();
        assert_eq!(last_used(&text(&lines)), ran_on("gpt-6.1-sol", Some("medium"), Some(1_793_606_403_000)));
    }

    #[test]
    fn settings_that_name_no_model_are_passed_over_for_the_ones_before() {
        let mut nameless = turn("", "high", "2026-11-02T08:00:01.000Z");
        let lines = [turn("gpt-6-luna", "low", "2026-11-02T08:00:00.000Z"), nameless.clone()];
        assert_eq!(last_used(&text(&lines)), ran_on("gpt-6-luna", Some("low"), Some(1_793_606_400_000)));
        nameless["payload"]["model"] = json!(null);
        let lines = [applied("gpt-6-luna", "low", "2026-11-02T08:00:00.000Z"), nameless];
        assert_eq!(last_used(&text(&lines)), ran_on("gpt-6-luna", Some("low"), Some(1_793_606_400_000)));
    }

    #[test]
    fn a_line_cut_at_the_rollouts_front_or_still_being_written_at_its_end_is_left_out() {
        let lines = text(&[
            turn("gpt-6-luna", "low", "2026-11-02T08:00:00.000Z"),
            turn("gpt-6.1-sol", "high", "2026-11-02T08:00:01.000Z"),
        ]);
        assert_eq!(last_used(&lines[..lines.len() - 5]), ran_on("gpt-6-luna", Some("low"), Some(1_793_606_400_000)));
        let second = lines.find('\n').unwrap() + 1;
        assert_eq!(last_used(&lines[second - 5..]), ran_on("gpt-6.1-sol", Some("high"), Some(1_793_606_401_000)));
        assert_eq!(last_used(&lines[5..lines.len() - 5]), None);
    }

    #[test]
    fn the_rollout_is_the_file_named_for_its_thread_under_sessions() {
        // A UUIDv7 thread begun at 2026-11-02T08:59:05Z: its day in UTC, the day before and after.
        let name = "01a19b7b-d0b3-7072-bcfc-176c99f2a577";
        let under = |sessions: PathBuf| RecordAt::UnderOneOf {
            dirs: ["02", "01", "03"].iter().map(|day| sessions.join("2026").join("11").join(day)).collect(),
            depth: 0,
            path_ends_with: format!("-{name}.jsonl"),
        };
        let home = Path::new("/made/up/home");
        let default_place =
            RecordPlace { env: crate::HostEnv::empty(home), cwd: Path::new("/made/up/project"), launch_dir: None };
        assert_eq!(at(&default_place, name), Ok(under(home.join(".codex").join("sessions"))));
        // A name that is no UUIDv7: the whole tree of days, three folders down.
        let v4 = "0d6f4f3e-1111-4222-8333-444455556666";
        assert_eq!(
            at(&default_place, v4),
            Ok(RecordAt::Under {
                dir: home.join(".codex").join("sessions"),
                depth: crate::record::CODEX_DEPTH,
                path_ends_with: format!("-{v4}.jsonl"),
            })
        );
        let codex = Path::new("/made/up/codex");
        let lookup = |k: &str| (k == "CODEX_HOME").then(|| codex.to_path_buf());
        let custom_place = RecordPlace {
            env: crate::HostEnv::new(home, &lookup),
            cwd: Path::new("/made/up/project"),
            launch_dir: None,
        };
        assert_eq!(at(&custom_place, name), Ok(under(codex.join("sessions"))));
        assert!(at(&default_place, "").is_err());
    }

    fn limits(primary: f64, primary_resets: u64, secondary: f64, secondary_resets: u64, at: &str) -> Value {
        json!({"timestamp": at, "type": "event_msg", "payload": {"type": "token_count", "info": null, "rate_limits": {
            "primary": {"used_percent": primary, "window_minutes": 300, "resets_at": primary_resets},
            "secondary": {"used_percent": secondary, "window_minutes": 10080, "resets_at": secondary_resets},
            "rate_limit_reached_type": "primary"}}})
    }

    fn ended(error: Option<(&str, &str)>, at: &str) -> Value {
        let error = error.map(|(info, words)| json!({"message": words, "codex_error_info": info}));
        json!({"timestamp": at, "type": "event_msg", "payload": {"type": "task_complete", "turn_id": "t1",
               "last_agent_message": null, "error": error}})
    }

    /// The format ConsensFlow 3's reader takes (`codex/record.rs`, `codex/quota.rs`); no
    /// refusal of Codex's has been recorded by ConsensFlow 4.
    #[test]
    fn a_turn_codex_ended_for_its_usage_limit_is_a_quota_with_the_reset_of_its_fullest_window() {
        use crate::record::Refused;
        let at = "2026-12-03T10:00:05.000Z";
        let full = limits(100.0, 1_793_640_000, 40.0, 1_794_000_000, at);
        let limit = ended(Some(("usage_limit_exceeded", "You've hit your usage limit.")), at);
        let read = refusal(&text(&[full.clone(), limit.clone()])).unwrap();
        assert_eq!(
            (read.refused, read.at_ms, read.resets_at_ms, read.said.as_str()),
            (Refused::Usage, iso_ms(at), Some(1_793_640_000_000), "You've hit your usage limit.")
        );
        // A later turn that ended well: none.
        assert_eq!(refusal(&text(&[full.clone(), limit, ended(None, "2026-12-03T11:00:00.000Z")])), None);
        // Its server at capacity is not one.
        let busy = ended(Some(("server_overloaded", "Selected model is at capacity.")), at);
        assert_eq!(refusal(&text(&[full, busy])), None);
    }

    fn error_event(info: Value, words: &str, at: &str) -> Value {
        json!({"timestamp": at, "type": "event_msg", "payload": {"type": "error", "message": words,
               "codex_error_info": info}})
    }

    fn started(at: &str) -> Value {
        json!({"timestamp": at, "type": "event_msg", "payload": {"type": "task_started", "turn_id": "t2"}})
    }

    /// Codex writes a refusal as an `error` event, and ends the turn with a `task_complete` of
    /// no error: the refusal stands until a later turn or the agent's answer.
    #[test]
    fn an_error_event_for_a_usage_limit_is_a_quota_with_its_reset_and_a_spend_limit_is_credits() {
        use crate::record::Refused;
        let at = "2026-12-03T10:00:05.000Z";
        let full = limits(100.0, 1_793_640_000, 40.0, 1_794_000_000, at);
        let limit = error_event(json!("usage_limit_exceeded"), "You've hit your usage limit.", at);
        let read = refusal(&text(&[full.clone(), limit.clone(), ended(None, at)])).unwrap();
        assert_eq!(
            (read.refused, read.at_ms, read.resets_at_ms, read.said.as_str()),
            (Refused::Usage, iso_ms(at), Some(1_793_640_000_000), "You've hit your usage limit.")
        );
        // Each spend limit of the account's, by its code: credits, with no reset.
        for code in
            ["api_key_spend_limit_exceeded", "project_spend_limit_exceeded", "organization_spend_limit_exceeded"]
        {
            let spent = error_event(json!(code), "Spend limit reached.", at);
            let read = refusal(&text(&[full.clone(), spent, ended(None, at)])).unwrap();
            assert_eq!((read.refused, read.resets_at_ms), (Refused::Credits, None), "{code}");
        }
        // A code that carries more is read by its name.
        let carried = error_event(json!({"usage_limit_exceeded": {"plan": "plus"}}), "Limit.", at);
        assert_eq!(refusal(&text(&[carried])).map(|r| r.refused), Some(Refused::Usage));
        // One session's own budget is no account's limit.
        let budget = error_event(json!("session_budget_exceeded"), "This session has exceeded its budget.", at);
        assert_eq!(refusal(&text(&[full.clone(), budget, ended(None, at)])), None);
        // A later turn, or the agent's answer, clears it.
        let later = "2026-12-03T11:00:00.000Z";
        assert_eq!(refusal(&text(&[limit.clone(), ended(None, at), started(later)])), None);
        assert_eq!(refusal(&text(&[limit.clone(), answered("Done.")])), None);
        let said = json!({"type": "event_msg", "payload": {"type": "agent_message", "message": "Done."}});
        assert_eq!(refusal(&text(&[limit.clone(), said])), None);
        // A later turn that ended refused again is that refusal.
        let again =
            [limit, ended(None, at), started(later), error_event(json!("usage_limit_exceeded"), "Again.", later)];
        assert_eq!(refusal(&text(&again)).map(|r| r.said), Some("Again.".to_owned()));
    }

    /// An `error` event that is no refusal is the error the turn ended in, though Codex ends
    /// the turn with a `task_complete` of no error, as it was said; a `task_complete`'s own
    /// error is one too; a refusal stays that refusal; a later turn or the agent's answer clears
    /// it.
    #[test]
    fn any_error_codex_ended_a_turn_on_is_that_turn_error_until_a_later_turn_or_answer() {
        use crate::Harness as _;
        let at = "2026-12-03T10:00:05.000Z";
        let later = "2026-12-03T11:00:00.000Z";
        let dropped = error_event(
            json!({"http_connection_failed": {"status": 502}}),
            "stream disconnected\n password: hunter2hunter2",
            at,
        );
        let turn = [started(at), dropped.clone(), ended(None, at)];
        let read = crate::Codex.record_turn_error(&text(&turn)).unwrap();
        assert_eq!((read.said.as_str(), read.at_ms), ("stream disconnected password: hunter2hunter2", iso_ms(at)));
        assert_eq!(crate::Codex.record_refusal(&text(&turn)), None);
        let busy = ended(Some(("server_overloaded", "Selected model is at capacity.")), at);
        assert_eq!(
            crate::Codex.record_turn_error(&text(&[busy])).map(|e| e.said),
            Some("Selected model is at capacity.".to_owned())
        );
        // A refusal, and an error after it in the same turn that is none: still that refusal.
        let limit = error_event(json!("usage_limit_exceeded"), "You've hit your usage limit.", at);
        let both = [started(at), limit, dropped.clone(), ended(None, at)];
        assert_eq!(crate::Codex.record_refusal(&text(&both)).map(|r| r.refused), Some(crate::record::Refused::Usage));
        assert_eq!(
            crate::Codex.record_turn_error(&text(&both)).map(|e| e.said),
            Some("stream disconnected password: hunter2hunter2".to_owned())
        );
        // Cleared by a later turn, the agent's answer, or a turn that ended well.
        assert_eq!(crate::Codex.record_turn_error(&text(&[dropped.clone(), ended(None, at), started(later)])), None);
        assert_eq!(crate::Codex.record_turn_error(&text(&[dropped.clone(), answered("Done.")])), None);
        assert_eq!(crate::Codex.record_turn_error(&text(&[started(at), ended(None, at)])), None);
    }

    /// Each entry's who, and its words.
    fn whose(entries: &[Entry]) -> Vec<(Who, &str)> {
        entries.iter().map(|entry| (entry.who, entry.text.as_str())).collect()
    }

    #[test]
    fn a_rollout_gives_the_agents_tool_calls_and_its_reasoning_summaries_in_their_place() {
        let read = entries(FIXTURE);
        let whos: Vec<Who> = read.iter().map(|entry| entry.who).collect();
        use Who::{Agent, Person, Reasoning, Tool};
        // (Its compaction wrote an empty summary: none is an entry.)
        assert_eq!(whos, [Person, Reasoning, Tool, Reasoning, Tool, Reasoning, Tool, Agent]);
        // Codex wrote no summary of its reasoning here: each is an entry with no words.
        assert!(read.iter().filter(|entry| entry.who == Reasoning).all(|entry| entry.text.is_empty()));
        // What a tool gave back is never read (the agent's own summary may tell of it).
        let mut not_summaries = read.iter().filter(|entry| entry.who != Who::Summary);
        assert!(not_summaries.all(|entry| !entry.text.contains("No such file or directory")), "{read:?}");
        assert_eq!(
            read[2].text,
            "exec const r = await tools.exec_command({cmd:\"sed -n '1,200p' notes.txt\",workdir:\"/work/app\",yield_time_ms:10000,max_output_tokens:2000}); text(r.output);"
        );
        assert!(read[6].text.starts_with("exec text(await tools.apply_patch("), "{}", read[6].text);
        // A summary it did write, and a call of each other kind.
        let item = |payload: Value| json!({"type": "response_item", "timestamp": "2026-12-03T10:00:00.000Z", "payload": payload});
        let lines = [
            item(json!({"type": "reasoning", "id": "rs_1", "summary": [
                {"type": "summary_text", "text": "**Plan**"}, {"type": "summary_text", "text": "Read, then edit."}]})),
            item(
                json!({"type": "function_call", "name": "shell", "arguments": "{\"command\":[\"ls\",\"-a\"]}", "call_id": "c1"}),
            ),
            item(
                json!({"type": "local_shell_call", "call_id": "c2", "action": {"type": "exec", "command": ["git", "status"]}}),
            ),
            item(json!({"type": "web_search_call", "action": {"type": "search", "query": "serde preserve_order"}})),
            item(json!({"type": "image_generation_call", "id": "ig_1", "status": "completed",
                "revised_prompt": "A red fox in the snow", "result": "iVBORw0KGgoAAAANSUhEUgAA"})),
        ];
        assert_eq!(
            whose(&entries(&text(&lines))),
            [
                (Reasoning, "**Plan**\nRead, then edit."),
                (Tool, "shell command: [\"ls\",\"-a\"]"),
                (Tool, "shell command: [\"git\",\"status\"]"),
                (Tool, "web_search query: serde preserve_order"),
                // What was asked of the picture, never the picture.
                (Tool, "image_generation prompt: A red fox in the snow"),
            ]
        );
    }

    /// An image made in Codex 0.177.4: the script, the completed item and what the script gave
    /// back, as in a real rollout, cut short. The script names the tool past what an entry keeps
    /// of a call, so the completed item is what says an image was made.
    #[test]
    fn an_image_codex_made_from_a_script_is_one_entry_beside_the_script() {
        let script = format!(
            "// @exec: {{\"yield_time_ms\": 120000}}\nconst prompt = \"{}\"\nconst result = await \
             tools.image_gen__imagegen({{prompt,transparent_background:true}})\ngeneratedImage(result)\n",
            "A friendly, smiling cartoon rocket on a deep blue night sky. ".repeat(6)
        );
        let asked = json!({"type": "response_item", "timestamp": "2026-12-15T12:23:55.667Z", "payload": {
            "type": "custom_tool_call", "id": "ctc_1", "status": "completed", "call_id": "call_1", "name": "exec",
            "input": script}});
        let made = |id: &str, status: &str, prompt: Value| {
            let item = json!({"type": "Extension", "kind": "image_gen.generation", "id": id, "status": status,
                "revisedPrompt": prompt, "result": "iVBORw0KGgoAAAANSUhEUgAA", "transparentBackground": true,
                "failure": null, "savedPath": "/h/.codex/generated_images/t-1/exec-1.png", "generationId": "g-1"});
            completed("turn-1", item, "2026-12-15T12:24:27.901Z")
        };
        let gave_back = json!({"type": "response_item", "timestamp": "2026-12-15T12:24:28.023Z", "payload": {
            "type": "custom_tool_call_output", "id": "ctco_1", "call_id": "call_1", "output": [
                {"type": "input_text", "text": "Script completed"},
                {"type": "input_image", "image_url": "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAA"}]}});
        let rocket = made("exec-1", "completed", json!("A rocket badge"));
        let read = entries(&text(&[asked.clone(), rocket.clone(), gave_back]));
        assert_eq!(read.len(), 2, "{read:?}");
        assert!(read[0].text.starts_with("exec // @exec:") && !read[0].text.contains("image_gen"), "{read:?}");
        assert_eq!((read[1].who, read[1].text.as_str()), (Who::Tool, "image_generation prompt: A rocket badge"));
        assert_eq!(read[1].at_ms, iso_ms("2026-12-15T12:24:27.901Z"));

        // Two images of one script are two entries. One with no prompt, not seen yet, is still one.
        let images = |lines: &[Value]| {
            let read = entries(&text(lines));
            read.into_iter().map(|entry| entry.text).filter(|said| !said.starts_with("exec")).collect::<Vec<_>>()
        };
        assert_eq!(
            images(&[asked, rocket, made("exec-2", "failed", Value::Null)]),
            ["image_generation prompt: A rocket badge", "image_generation"]
        );
        // An older Codex's own line for an image, and an item under the same id, are one entry.
        let older = json!({"type": "response_item", "timestamp": "2026-12-03T10:00:00.000Z", "payload": {
            "type": "image_generation_call", "id": "ig_1", "status": "completed", "revised_prompt": "A red fox",
            "result": "iVBORw0KGgoAAAANSUhEUgAA"}});
        let item = made("ig_1", "completed", json!("A red fox"));
        for lines in [vec![older.clone()], vec![older.clone(), item.clone()], vec![item, older]] {
            assert_eq!(images(&lines), ["image_generation prompt: A red fox"]);
        }
    }

    #[test]
    fn qm_codex_refusal() {
        use crate::Harness as _;
        let log = include_str!("../../tests/fixtures/records/quota/codex.jsonl");
        let read = crate::Codex.record_refusal(log).unwrap();
        assert_eq!(read.refused, crate::record::Refused::Usage);
        assert_eq!((read.at_ms, read.resets_at_ms), (Some(1_796_140_800_000), Some(1_796_144_400_000)));
        let prefix = log.lines().take(2).collect::<Vec<_>>().join("\n");
        assert_eq!(refusal(&prefix), None);
        let next = started("2026-12-01T16:00:00Z");
        let error = log.lines().last().unwrap();
        let user =
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":"Quota exhausted"}});
        assert_eq!(refusal(&format!("{log}\n{user}")), None);
        for boundary in [next, user, ended(None, "2026-12-01T16:00:00Z")] {
            assert_eq!(refusal(&format!("{prefix}\n{boundary}\n{error}")).unwrap().resets_at_ms, None);
        }
        let rate = error_event(json!("rate_limit_exceeded"), "429 Too Many Requests", "2026-12-01T16:00:00Z");
        let read = refusal(&format!("{prefix}\n{rate}")).unwrap();
        assert_eq!((read.refused, read.resets_at_ms), (crate::record::Refused::Rate, None));
        let snapshot = json!({"used_percent":100, "resets_at":1796144400});
        for windows in [
            json!({"primary":{"used_percent":100}, "secondary":{"used_percent":5,"resets_at":1}}),
            json!({"primary":snapshot,"secondary":{"used_percent":100,"resets_at":1796148000}}),
        ] {
            let count = json!({"type":"event_msg","payload":{"type":"token_count","rate_limits":windows}});
            assert_eq!(refusal(&format!("{count}\n{error}")).unwrap().resets_at_ms, None);
        }
        let tool =
            json!({"type":"response_item","payload":{"type":"function_call_output","output":"Usage limit reached"}});
        assert_eq!(refusal(&format!("{prefix}\n{tool}\n{}", answered("Quota exhausted"))), None);
    }

    #[test]
    fn browser_complete_directive_handles_all_15_eval_bcu_04_cases_and_preserves_raw_commentary() {
        // 1. Valid simple directive.
        assert_eq!(parse_browser_complete_directive(r#"::browser-complete{title="Example"}"#), Some("Example".into()));
        // 2. Valid escaped quotes and backslashes.
        assert_eq!(
            parse_browser_complete_directive(r#"::browser-complete{title="Docs: \"Auth\" \\ Flow"}"#),
            Some(r#"Docs: "Auth" \ Flow"#.into())
        );
        // 3. Valid with horizontal padding only.
        assert_eq!(
            parse_browser_complete_directive("  ::browser-complete{title=\"Trimmed\"} \t "),
            Some("Trimmed".into())
        );
        // 4. Valid with HTML/Markdown metacharacters returned verbatim as plain text.
        assert_eq!(
            parse_browser_complete_directive(r#"::browser-complete{title="<Dashboard> & [Login]"}"#),
            Some("<Dashboard> & [Login]".into())
        );
        // 5. Empty title rejected.
        assert_eq!(parse_browser_complete_directive(r#"::browser-complete{title=""}"#), None);
        // 6. Whitespace-only title rejected.
        assert_eq!(parse_browser_complete_directive(r#"::browser-complete{title="   "}"#), None);
        // 7. Markdown blockquote rejected.
        assert_eq!(parse_browser_complete_directive(r#"> ::browser-complete{title="Example"}"#), None);
        // 8. Inline code backticks rejected.
        assert_eq!(parse_browser_complete_directive(r#"`::browser-complete{title="Example"}`"#), None);
        // 9. Inline prefix/suffix rejected.
        assert_eq!(parse_browser_complete_directive(r#"Checked ::browser-complete{title="Example"}"#), None);
        assert_eq!(parse_browser_complete_directive(r#"::browser-complete{title="Example"} done"#), None);
        // 10. Fenced code block rejected.
        assert_eq!(parse_browser_complete_directive("```\n::browser-complete{title=\"Example\"}\n```"), None);
        // 11. Multi-line embedded rejected.
        assert_eq!(parse_browser_complete_directive("Summary\n::browser-complete{title=\"Example\"}"), None);
        // 12. Malformed directives rejected (unclosed quote, extra attr, empty braces, double, wrong name, bad escape).
        for bad in [
            r#"::browser-complete{title="Example}"#,
            r#"::browser-complete{}"#,
            r#"::browser-complete{title="Example" extra="1"}"#,
            r#"::browser-complete{title="A"}::browser-complete{title="B"}"#,
            r#"::browser-open{title="Example"}"#,
            r#"::browser-complete{title="bad\xescape"}"#,
        ] {
            assert_eq!(parse_browser_complete_directive(bad), None, "{bad}");
        }
        // 13. Provenance: commentary accepted, final_answer and unknown phase rejected.
        let valid = r#"::browser-complete{title="Example"}"#;
        assert_eq!(
            browser_complete_display_title("codex", Who::Agent, Some("commentary"), valid),
            Some("Example".into())
        );
        assert_eq!(browser_complete_display_title("codex", Who::Agent, Some("final_answer"), valid), None);
        assert_eq!(browser_complete_display_title("codex", Who::Agent, None, valid), None);
        // 14. Provenance: non-Agent Who (person prompt, tool call, reasoning, summary) rejected.
        for who in [Who::Person, Who::Tool, Who::Reasoning, Who::Summary] {
            assert_eq!(browser_complete_display_title("codex", who, Some("commentary"), valid), None, "{who:?}");
        }
        // 15. Provenance: non-Codex harness rejected.
        for harness in ["claude", "pi", "devin", "muse", "agy"] {
            assert_eq!(
                browser_complete_display_title(harness, Who::Agent, Some("commentary"), valid),
                None,
                "{harness}"
            );
        }

        // Rollout ingestion preserves raw commentary directive text intact without dropping,
        // stripping, duplicating, or misclassifying it.
        let lines = [
            completed(
                "t1",
                json!({"type": "AgentMessage", "id": "b1", "phase": "commentary", "content": [{"type": "Text", "text": valid}]}),
                "2026-12-16T08:00:00.000Z",
            ),
            json!({"timestamp": "2026-12-16T08:00:00.500Z", "type": "response_item", "payload": {"type": "message", "id": "b1", "role": "assistant", "content": [{"type": "output_text", "text": valid}]}}),
            completed(
                "t1",
                json!({"type": "AgentMessage", "id": "b2", "phase": "final_answer", "content": [{"type": "Text", "text": "Finished."}]}),
                "2026-12-16T08:00:01.000Z",
            ),
        ];
        assert_eq!(
            said(&entries(&text(&lines))),
            [(Who::Agent, valid, Some(1_797_408_000_500)), (Who::Agent, "Finished.", Some(1_797_408_001_000)),]
        );
    }
}
