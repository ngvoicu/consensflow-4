//! Pi's record of a session: its session file, `<time>_<session>.jsonl` in a folder of its
//! sessions folder, read as ConsensFlow 3 reads it (`pi/paths.rs`, `pi/record.rs`).
//!
//! The file is read in its order, as ConsensFlow 3 reads it when Pi's extension has said
//! nothing of the branch it is on: every branch of the session is in it.
//!
//! - The person's words are a `message` of the `user`: its text blocks, a line each.
//! - The agent's words are each step of the `assistant`'s, the same way, unless Pi left the
//!   step out of the model's context later (a `context_edit` of it with no replacement).
//! - The summary of a compaction is a `compaction` line's `summary`.
//!
//! Each takes its line's time, else its message's. Left out: thinking, tool calls and their
//! results, the system prompt, a shell command the person ran, a summary of another branch,
//! and what an extension put in the conversation itself (a `custom_message`).
//!
//! What the session last ran on is its last answer's model and thinking ([`last_used`]).

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::record::{
    field, iso_ms, lines, plain_name, text_of, Draft, Entry, LastUsed, RecordAt, RecordPlace, Who, PI_DEPTH,
};

/// Where Pi keeps the file of the session `name`: the file named `<time>_<name>.jsonl` in a
/// folder of its project under its sessions folder: `PI_CODING_AGENT_SESSION_DIR` where set,
/// else `sessions` in `PI_CODING_AGENT_DIR` where that is set, else `~/.pi/agent/sessions`.
pub(super) fn at(place: &RecordPlace<'_>, name: &str) -> Result<RecordAt, String> {
    plain_name("Pi", name)?;
    let sessions = place
        .env
        .path("PI_CODING_AGENT_SESSION_DIR")
        .or_else(|| place.env.path("PI_CODING_AGENT_DIR").map(|agent| agent.join("sessions")))
        .unwrap_or_else(|| place.env.home.join(".pi").join("agent").join("sessions"));
    Ok(RecordAt::Under { dir: sessions, depth: PI_DEPTH, path_ends_with: format!("_{name}.jsonl") })
}

/// A context edit omits its target if the replacement is null or absent.
fn omits_step(edit: &Value) -> bool {
    edit.get("replacement").is_none_or(Value::is_null)
}

/// What a session file says, following the active `parentId` branch from the last entry (`ARCH-16`)
/// so abandoned `/tree` branches are excluded from history and last-reply reads.
pub(super) fn entries(text: &str) -> Vec<Entry> {
    let mut drafts = Vec::new();
    // Each step of the agent's among the drafts, by its line's id.
    let mut steps: Vec<(String, usize)> = Vec::new();
    // The steps Pi left out of the model's context.
    let mut omitted: HashSet<String> = HashSet::new();
    for line in &on_active_branch(text) {
        let message = field(Some(line), "message").filter(|message| !message.is_null());
        let at_ms = written_ms(line, message);
        match text_of(Some(line), "type") {
            Some("message") => match text_of(message, "role") {
                Some("user") => {
                    drafts.push(Draft { who: Some(Who::Person), text: pi_text(field(message, "content")), at_ms })
                }
                Some("assistant") => {
                    let first = drafts.len();
                    agent_blocks(field(message, "content"), at_ms, &mut drafts);
                    if let Some(id) = text_of(Some(line), "id") {
                        steps.extend((first..drafts.len()).map(|entry| (id.to_owned(), entry)));
                    }
                }
                _ => {}
            },
            Some("compaction") => {
                let summary = text_of(Some(line), "summary").unwrap_or_default().to_owned();
                drafts.push(Draft { who: Some(Who::Summary), text: summary, at_ms });
            }
            Some("context_edit") if omits_step(line) => {
                if let Some(target) = text_of(Some(line), "targetId") {
                    omitted.insert(target.to_owned());
                }
            }
            _ => {}
        }
    }
    for (id, entry) in steps {
        if omitted.contains(&id) {
            drafts[entry].who = None;
        }
    }
    crate::record::said(drafts)
}

/// The lines of a session file on its active branch ([`active_tree_branch`]), in their order:
/// every line where the file keeps no branches; else the session's own line, a line with no id,
/// and the lines of the branch the last entry is on. A branch left with `/tree` is no part of
/// what the session says now: not its words, not its model, not its refusal.
fn on_active_branch(text: &str) -> Vec<Value> {
    let parsed: Vec<Value> = lines(text).collect();
    let Some(active) = active_tree_branch(&parsed) else {
        return parsed;
    };
    parsed
        .into_iter()
        .filter(|line| match text_of(Some(line), "id") {
            Some(id) => text_of(Some(line), "type") == Some("session") || active.contains(id),
            None => true,
        })
        .collect()
}

/// Walks `id -> parentId` backward from the last non-session entry with an `id` when the file
/// contains explicit `parentId` links (Pi's `/tree` session format). Returns `None` when no entry
/// carries `parentId` (e.g. minimal synthetic records), keeping all entries.
fn active_tree_branch(parsed: &[Value]) -> Option<HashSet<String>> {
    let mut parent_of: HashMap<&str, Option<&str>> = HashMap::new();
    let mut has_parent_links = false;
    let mut leaf: Option<&str> = None;
    for line in parsed {
        if text_of(Some(line), "type") == Some("session") {
            continue;
        }
        let Some(id) = text_of(Some(line), "id") else { continue };
        if line.get("parentId").is_some() {
            has_parent_links = true;
        }
        parent_of.insert(id, text_of(Some(line), "parentId"));
        leaf = Some(id);
    }
    if !has_parent_links {
        return None;
    }
    let mut active = HashSet::new();
    let mut cur = leaf;
    while let Some(id) = cur {
        if !active.insert(id.to_owned()) {
            break;
        }
        cur = parent_of.get(id).copied().flatten();
    }
    Some(active)
}

/// When a line was written: its own time first, else its message's.
fn written_ms(line: &Value, message: Option<&Value>) -> Option<u64> {
    [line.get("timestamp"), field(message, "timestamp")].into_iter().flatten().find(|at| !at.is_null()).and_then(millis)
}

/// A line's time in milliseconds since the epoch: a timestamp's text, or a number of them.
fn millis(at: &Value) -> Option<u64> {
    match at {
        Value::String(text) => iso_ms(text),
        Value::Number(number) => number.as_u64(),
        _ => None,
    }
}

/// The text blocks of a message's content, a line each; none for content that is no list.
/// An assistant message's blocks, in their order: its thinking (no words where Pi kept it signed
/// and empty), its words (the text blocks that come together, a line each) and its tool calls.
fn agent_blocks(content: Option<&Value>, at_ms: Option<u64>, drafts: &mut Vec<Draft>) {
    let mut words: Option<Draft> = None;
    for block in content.and_then(Value::as_array).into_iter().flatten() {
        let draft = match text_of(Some(block), "type") {
            Some("text") => {
                let text = text_of(Some(block), "text").unwrap_or_default();
                match words.as_mut() {
                    Some(words) => words.text = format!("{}\n{text}", words.text),
                    None => words = Some(Draft { who: Some(Who::Agent), text: text.to_owned(), at_ms }),
                }
                continue;
            }
            Some("thinking") => {
                let text = text_of(Some(block), "thinking").unwrap_or_default().to_owned();
                Draft { who: Some(Who::Reasoning), text, at_ms }
            }
            Some("toolCall") => {
                let name = text_of(Some(block), "name").unwrap_or("a tool");
                Draft {
                    who: Some(Who::Tool),
                    text: crate::record::tool_call(name, field(Some(block), "arguments")),
                    at_ms,
                }
            }
            _ => continue,
        };
        drafts.extend(words.take());
        drafts.push(draft);
    }
    drafts.extend(words);
}

fn pi_text(content: Option<&Value>) -> String {
    content
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|block| text_of(Some(block), "type") == Some("text"))
        .filter_map(|block| text_of(Some(block), "text"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What a session file says its session last ran on, as ConsensFlow 3 reads it
/// (`pi/last_used.rs`): its last assistant message that did not end in an error, `provider`
/// and `model` (`--model` takes them as `provider/model`; an OpenRouter model's id holds a `/`
/// of its own) and `thinkingLevel`. Not its `model_change` and `thinking_level_change` lines:
/// a launch's flags write neither, so after a `--thinking low` launch they say the settings'
/// level; and a switch in Pi's window resets the thinking, which its next answer says. After a
/// launch on a model that is gone, Pi's own resume fell back to the settings' default, never to
/// the last model that answered: an answer that ended in an error is passed over. Pi is never
/// said to have moved by itself: no move of its own was ever recorded.
pub(super) fn last_used(text: &str) -> Option<LastUsed> {
    on_active_branch(text).iter().rev().find_map(answered_on)
}

/// The model and thinking an answer that did not fail ran on.
fn answered_on(line: &Value) -> Option<LastUsed> {
    let message = field(Some(line), "message");
    if text_of(Some(line), "type") != Some("message")
        || text_of(message, "role") != Some("assistant")
        || text_of(message, "stopReason") == Some("error")
    {
        return None;
    }
    let provider = text_of(message, "provider").filter(|provider| !provider.is_empty())?;
    let model = text_of(message, "model").filter(|model| !model.is_empty())?;
    Some(LastUsed {
        model: format!("{provider}/{model}"),
        effort: text_of(message, "thinkingLevel").map(str::to_owned),
        at_ms: written_ms(line, message),
        by_harness: false,
    })
}

/// The refusal the record's last turn ended in, as Pi writes it: an assistant message whose
/// `stopReason` is `error`, with its `errorMessage`, on the active branch. None where a later
/// step of the agent's answered.
pub(super) fn refusal(text: &str) -> Option<crate::record::Refusal> {
    attempt(text).failure.refusal
}

/// The error the record's last turn ended in, whatever it was, as [`refusal`] reads it: the
/// `errorMessage` of its last assistant message, where its `stopReason` is `error`.
pub(super) fn turn_error(text: &str) -> Option<crate::record::TurnError> {
    attempt(text).failure.error
}

#[derive(Default)]
struct Attempt {
    failure: crate::record::TurnFailure,
    superseded: bool,
    at_ms: Option<u64>,
    last_error: Option<String>,
}

/// A discarded error or a later answer overrides the error status. Older records
/// leave the status usable unless it repeats the discarded or stale error itself.
pub(super) fn supersedes_error(text: &str, said: Option<&str>, since_ms: Option<u64>) -> bool {
    let last = attempt(text);
    let stale = last.at_ms.zip(since_ms).is_some_and(|(at, since)| at < since);
    if last.superseded && !stale {
        return true;
    }
    (stale || last.failure.error.is_none())
        && last.last_error.is_some_and(|old| said.is_some_and(|words| crate::record::one_line(words) == old))
}

/// Only an edit targeting the active error omits it. It says nothing about
/// whether the next attempt succeeds, fails, or even starts.
fn attempt(text: &str) -> Attempt {
    let mut last = Attempt::default();
    let mut error_id = None;
    let branch = on_active_branch(text);
    for line in &branch {
        let kind = text_of(Some(line), "type");
        if kind == Some("context_edit")
            && error_id.is_some()
            && text_of(Some(line), "targetId") == error_id
            && omits_step(line)
        {
            last.failure = Default::default();
            last.superseded = true;
            error_id = None;
        }
        let message = line.get("message");
        if kind != Some("message") {
            continue;
        }
        let role = text_of(message, "role");
        if !matches!(role, Some("assistant" | "user")) {
            continue;
        }
        error_id = None;
        last.failure = Default::default();
        last.at_ms = written_ms(line, message);
        let stop = text_of(message, "stopReason");
        last.superseded = role == Some("assistant") && matches!(stop, Some("stop" | "length" | "aborted"));
        if role == Some("assistant") && stop == Some("error") {
            error_id = text_of(Some(line), "id");
            let words = text_of(message, "errorMessage").unwrap_or_default();
            let at_ms = last.at_ms;
            last.last_error = Some(crate::record::one_line(words));
            last.failure.erred(words, at_ms);
            last.failure.refusal = crate::record::refused_for(None, None, words).map(|refused| {
                crate::record::Refusal { refused, said: crate::record::one_line(words), at_ms, resets_at_ms: None }
            });
        }
    }
    last
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::{json, Value};

    use super::*;
    use crate::record::Who;

    const FIXTURE: &str = include_str!("../../tests/fixtures/records/pi.jsonl");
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
    fn a_live_chiefs_session_says_the_prompt_and_each_steps_words() {
        // The system prompt, the thinking, the calls and their results are none of them.
        assert_eq!(
            said(&entries(FIXTURE)),
            [
                (Who::Person, PROMPT, Some(1_793_608_482_808)),
                (
                    Who::Agent,
                    "I'll start by reading notes.txt, then run the remaining steps in order.",
                    Some(1_793_608_486_417)
                ),
                (Who::Agent, "First step done \u{2014} file read. Now the second step.", Some(1_793_608_490_296)),
                (
                    Who::Agent,
                    "Second step done \u{2014} command failed as expected. Now the final edit.",
                    Some(1_793_608_492_633)
                ),
                (Who::Agent, "DONE", Some(1_793_608_495_195)),
            ]
        );
    }

    #[test]
    fn a_session_cut_in_the_prompts_line_is_read_from_the_next_line() {
        let cut = &FIXTURE[FIXTURE.find(PROMPT).unwrap() + 3..];
        let read = entries(cut);
        let words = said(&read);
        assert_eq!(words.len(), 4);
        assert!(words.iter().all(|(who, _, _)| *who == Who::Agent));
    }

    #[test]
    fn a_line_with_no_time_of_its_own_takes_its_messages_and_one_with_neither_has_none() {
        let lines = [
            json!({"type": "message", "id": "u1", "message": {"role": "user", "content": [{"type": "text", "text": "by the message"}], "timestamp": 1_793_608_482_711_u64}}),
            json!({"type": "message", "id": "u2", "timestamp": null, "message": {"role": "user", "content": [{"type": "text", "text": "by neither"}]}}),
            // The line's own time comes first, and one that is not a time is none.
            json!({"type": "message", "id": "u3", "timestamp": "soon", "message": {"role": "user", "content": [{"type": "text", "text": "not a time"}], "timestamp": 1}}),
        ];
        assert_eq!(
            said(&entries(&text(&lines))),
            [
                (Who::Person, "by the message", Some(1_793_608_482_711)),
                (Who::Person, "by neither", None),
                (Who::Person, "not a time", None),
            ]
        );
    }

    #[test]
    fn a_compactions_summary_is_kept_and_what_pi_or_an_extension_wrote_is_left_out() {
        let lines = [
            json!({"type": "session", "id": "s", "timestamp": "2026-11-02T08:00:00.000Z"}),
            json!({"type": "custom_message", "id": "c1", "content": "an extension's own"}),
            json!({"type": "message", "id": "x1", "message": {"role": "system", "content": [{"type": "text", "text": "the system prompt"}]}}),
            json!({"type": "message", "id": "x2", "message": {"role": "bashExecution", "command": "ls", "output": "a"}}),
            json!({"type": "message", "id": "x3", "message": {"role": "toolResult", "content": [{"type": "text", "text": "output"}]}}),
            json!({"type": "message", "id": "x4", "message": {"role": "assistant", "stopReason": "error", "content": []}}),
            json!({"type": "branch_summary", "id": "b1", "summary": "another branch"}),
            json!({"type": "compaction", "id": "k1", "timestamp": "2026-11-02T08:00:09.000Z", "summary": "What was done so far.", "tokensBefore": 9000}),
        ];
        assert_eq!(said(&entries(&text(&lines))), [(Who::Summary, "What was done so far.", Some(1_793_606_409_000))]);
    }

    #[test]
    fn a_step_pi_left_out_of_the_models_context_is_left_out() {
        let step = |id: &str, words: &str| json!({"type": "message", "id": id, "message": {"role": "assistant", "stopReason": "error", "content": [{"type": "text", "text": words}]}});
        let lines = [
            step("a1", "a retry's words"),
            // Omitted, with no replacement.
            json!({"type": "context_edit", "id": "e1", "targetId": "a1"}),
            step("a2", "kept"),
            // Replaced: not omitted.
            json!({"type": "context_edit", "id": "e2", "targetId": "a2", "replacement": {"text": "x"}}),
        ];
        assert_eq!(said(&entries(&text(&lines))), [(Who::Agent, "kept", None)]);
    }

    #[test]
    fn abandoned_tree_branches_are_excluded_from_active_history() {
        let user = |id: &str, parent: Option<&str>, words: &str| json!({"type": "message", "id": id, "parentId": parent, "message": {"role": "user", "content": [{"type": "text", "text": words}]}});
        let asst = |id: &str, parent: &str, words: &str| json!({"type": "message", "id": id, "parentId": parent, "message": {"role": "assistant", "content": [{"type": "text", "text": words}]}});
        let lines = [
            json!({"type": "session", "id": "s1"}),
            user("u1", None, "root prompt"),
            asst("a1-dead", "u1", "abandoned reply"),
            user("u2-dead", Some("a1-dead"), "abandoned follow-up"),
            asst("a2-dead", "u2-dead", "abandoned second reply"),
            // Switched back to u1 via /tree and continued:
            asst("a1-live", "u1", "active reply"),
            user("u2-live", Some("a1-live"), "active follow-up"),
            asst("a2-live", "u2-live", "active second reply"),
        ];
        assert_eq!(
            said(&entries(&text(&lines))),
            [
                (Who::Person, "root prompt", None),
                (Who::Agent, "active reply", None),
                (Who::Person, "active follow-up", None),
                (Who::Agent, "active second reply", None),
            ]
        );
    }

    /// An answer of the assistant's, as Pi 1.4.0 writes one.
    fn answer(provider: &str, model: &str, thinking: &str, stop: &str) -> Value {
        json!({"type": "message", "id": "a", "message": {"role": "assistant", "provider": provider, "model": model, "thinkingLevel": thinking, "stopReason": stop, "content": [{"type": "text", "text": "Done"}]}})
    }

    fn asked(words: &str) -> Value {
        json!({"type": "message", "message": {"role": "user", "content": [{"type": "text", "text": words}]}})
    }

    fn model_change(provider: &str, model: &str) -> Value {
        json!({"type": "model_change", "provider": provider, "modelId": model})
    }

    fn thinking_change(level: &str) -> Value {
        json!({"type": "thinking_level_change", "thinkingLevel": level})
    }

    fn ran_on(model: &str, thinking: &str) -> Option<LastUsed> {
        Some(LastUsed { model: model.to_owned(), effort: Some(thinking.to_owned()), at_ms: None, by_harness: false })
    }

    #[test]
    fn a_live_chiefs_session_last_ran_on_its_last_answers_provider_model_and_thinking() {
        assert_eq!(
            last_used(FIXTURE),
            Some(LastUsed {
                model: "openrouter/meta/muse-spark-1.3".to_owned(),
                effort: Some("medium".to_owned()),
                at_ms: Some(1_793_608_495_195),
                by_harness: false,
            })
        );
        // A session whose every answer ended in an error (T-1939's recording, refused) says
        // nothing, though its model's change names a model.
        let refused = include_str!("../../tests/fixtures/records/pi-refused.jsonl");
        assert!(refused.contains("\"stopReason\":\"error\""));
        assert!(refused.contains("ECONNREFUSED"));
        assert_eq!(refusal(refused), None);
        assert_eq!(last_used(refused), None);
    }

    #[test]
    fn the_thinking_is_the_last_answers_never_the_settings_a_launchs_flags_left_unwritten() {
        // A `--thinking low` launch: Pi wrote the settings' level, then answered at low.
        let lines = [
            model_change("openai", "gpt-6-luna"),
            thinking_change("high"),
            asked("Hi"),
            answer("openai", "gpt-6-luna", "low", "stop"),
        ];
        assert_eq!(last_used(&text(&lines)), ran_on("openai/gpt-6-luna", "low"));
    }

    #[test]
    fn a_switch_in_the_window_shows_at_its_next_answer_which_says_the_model_and_the_thinking() {
        let switched = [
            asked("Hi"),
            answer("openai", "gpt-6-luna", "low", "stop"),
            model_change("openrouter", "anthropic/claude-fable-5"),
            thinking_change("medium"),
        ];
        assert_eq!(last_used(&text(&switched)), ran_on("openai/gpt-6-luna", "low"));
        // An OpenRouter model's id holds a `/` of its own.
        let answered =
            [&switched[..], &[asked("Go on"), answer("openrouter", "anthropic/claude-fable-5", "medium", "toolUse")]]
                .concat();
        assert_eq!(last_used(&text(&answered)), ran_on("openrouter/anthropic/claude-fable-5", "medium"));
    }

    #[test]
    fn an_answer_that_ended_in_an_error_or_names_no_model_is_passed_over_for_the_one_before() {
        let mut nameless = answer("openai", "", "low", "stop");
        let lines = [
            asked("Hi"),
            answer("openai", "gpt-6-luna", "low", "stop"),
            asked("Again"),
            answer("openai", "gpt-gone-9", "low", "error"),
            nameless.clone(),
        ];
        assert_eq!(last_used(&text(&lines)), ran_on("openai/gpt-6-luna", "low"));
        nameless["message"]["model"] = json!("gpt-6.1-sol");
        nameless["message"]["provider"] = json!(null);
        let lines = [answer("openai", "gpt-6-luna", "low", "stop"), nameless];
        assert_eq!(last_used(&text(&lines)), ran_on("openai/gpt-6-luna", "low"));
    }

    #[test]
    fn an_answer_with_no_thinking_level_has_no_effort_and_takes_its_lines_time_else_its_messages() {
        let mut answered = answer("openai", "gpt-6-luna", "low", "stop");
        answered["message"].as_object_mut().unwrap().remove("thinkingLevel");
        answered["message"]["timestamp"] = json!(1_793_608_482_711_u64);
        let read = last_used(&text(&[answered.clone()])).unwrap();
        assert_eq!((read.effort, read.at_ms), (None, Some(1_793_608_482_711)));
        answered["timestamp"] = json!("2026-11-02T08:00:00.000Z");
        assert_eq!(last_used(&text(&[answered])).unwrap().at_ms, Some(1_793_606_400_000));
    }

    #[test]
    fn a_line_cut_at_the_sessions_front_or_still_being_written_at_its_end_is_left_out() {
        let last = FIXTURE.rfind("{\"type\":\"message\"").unwrap();
        // Cut in the line before the last answer's: the last answer is read.
        assert_eq!(last_used(&FIXTURE[last - 3..]).unwrap().at_ms, Some(1_793_608_495_195));
        // Cut in the last answer's own line: none is left.
        assert_eq!(last_used(&FIXTURE[last + 3..]), None);
        // The last answer still being written: the one before is read.
        assert_eq!(last_used(&FIXTURE[..FIXTURE.len() - 3]).unwrap().at_ms, Some(1_793_608_492_633));
    }

    #[test]
    fn the_session_file_is_named_for_its_session_under_the_sessions_folder() {
        let name = "0d6f4f3e-1111-4222-8333-444455556666";
        let under = |dir: PathBuf| RecordAt::Under {
            dir,
            depth: crate::record::PI_DEPTH,
            path_ends_with: format!("_{name}.jsonl"),
        };
        let home = Path::new("/made/up/home");
        let default_place =
            RecordPlace { env: crate::HostEnv::empty(home), cwd: Path::new("/made/up/project"), launch_dir: None };
        let default = home.join(".pi").join("agent").join("sessions");
        assert_eq!(at(&default_place, name), Ok(under(default)));
        let sessions = Path::new("/made/up/sessions");
        let lookup = |k: &str| (k == "PI_CODING_AGENT_SESSION_DIR").then(|| sessions.to_path_buf());
        let custom_place = RecordPlace {
            env: crate::HostEnv::new(home, &lookup),
            cwd: Path::new("/made/up/project"),
            launch_dir: None,
        };
        assert_eq!(at(&custom_place, name), Ok(under(sessions.to_path_buf())));
        assert!(at(&default_place, "a/b").is_err());
        // Pi's own folder, where it is moved: its `sessions`. The sessions folder named for
        // itself still comes first.
        let agent = Path::new("/made/up/agent");
        let lookup = |k: &str| (k == "PI_CODING_AGENT_DIR").then(|| agent.to_path_buf());
        let moved = RecordPlace {
            env: crate::HostEnv::new(home, &lookup),
            cwd: Path::new("/made/up/project"),
            launch_dir: None,
        };
        assert_eq!(at(&moved, name), Ok(under(agent.join("sessions"))));
        let lookup = |k: &str| match k {
            "PI_CODING_AGENT_DIR" => Some(agent.to_path_buf()),
            "PI_CODING_AGENT_SESSION_DIR" => Some(sessions.to_path_buf()),
            _ => None,
        };
        let both = RecordPlace {
            env: crate::HostEnv::new(home, &lookup),
            cwd: Path::new("/made/up/project"),
            launch_dir: None,
        };
        assert_eq!(at(&both, name), Ok(under(sessions.to_path_buf())));
    }

    /// A branch left with `/tree` is no part of what the session says now: a refusal it ended in
    /// and the model it ran on are not the active branch's (`A11-18`).
    #[test]
    fn an_abandoned_branchs_refusal_and_model_do_not_poison_the_active_branch() {
        use crate::record::Refused;
        let user = |id: &str, parent: Option<&str>, words: &str| {
            json!({"type": "message", "id": id, "parentId": parent, "message": {"role": "user",
                   "content": [{"type": "text", "text": words}]}})
        };
        let answered = |id: &str, parent: &str, model: &str| {
            json!({"type": "message", "id": id, "parentId": parent, "timestamp": "2026-12-03T10:00:00.000Z",
                   "message": {"role": "assistant", "provider": "openai", "model": model, "thinkingLevel": "low",
                   "stopReason": "stop", "content": [{"type": "text", "text": "Done."}]}})
        };
        let refused = |id: &str, parent: &str| {
            json!({"type": "message", "id": id, "parentId": parent, "timestamp": "2026-12-03T10:05:00.000Z",
                   "message": {"role": "assistant", "provider": "anthropic", "model": "claude-x", "content": [],
                   "stopReason": "error", "errorMessage": "429 Rate limit reached for requests"}})
        };
        let session = json!({"type": "session", "id": "s1", "version": 3});
        // u1 → a1 (gpt-5), then u2 → a2 (claude-x, refused) on a branch later left: the person
        // went back to a1 and asked again (u3), not answered yet.
        let lines = [
            session.clone(),
            user("u1", None, "go"),
            answered("a1", "u1", "gpt-5"),
            user("u2", Some("a1"), "more"),
            refused("a2", "u2"),
            user("u3", Some("a1"), "something else"),
        ];
        let all = text(&lines);
        assert_eq!(refusal(&all), None);
        assert_eq!(last_used(&all).map(|used| used.model), Some("openai/gpt-5".to_owned()));
        // On the refused branch still, it is that branch's refusal.
        let on_it = text(&lines[..5]);
        assert_eq!(refusal(&on_it).map(|r| r.refused), Some(Refused::Rate));
        // A branch left that ran on another model: the active one's model is said.
        let lines = [
            session,
            user("u1", None, "go"),
            answered("a1", "u1", "gpt-5"),
            user("u2", Some("a1"), "more"),
            answered("a2", "u2", "gpt-6-left"),
            user("u3", Some("a1"), "again"),
            answered("a3", "u3", "gpt-5-mini"),
            user("u4", Some("a1"), "once more"),
        ];
        assert_eq!(last_used(&text(&lines)).map(|used| used.model), Some("openai/gpt-5".to_owned()));
    }

    fn errored(words: &str, at: &str) -> Value {
        json!({"type": "message", "id": "e1", "timestamp": at, "message": {"role": "assistant", "content": [],
               "stopReason": "error", "errorMessage": words}})
    }

    /// The format ConsensFlow 3's reader takes (`pi/record.rs`); no refusal of Pi's for quota
    /// has been recorded by ConsensFlow 4.
    #[test]
    fn a_turn_pi_ended_on_a_providers_refusal_for_rate_or_credit_is_that_refusal() {
        use crate::record::Refused;
        let at = "2026-12-03T10:00:05.000Z";
        let limit = errored("429 {\"error\":{\"message\":\"Rate limit reached for requests\"}}", at);
        let read = refusal(&text(&[asked("go on"), limit.clone()])).unwrap();
        assert_eq!((read.refused, read.at_ms), (Refused::Rate, iso_ms(at)));
        let credit = errored("402 This request requires more credits, or fewer max_tokens.", at);
        assert_eq!(refusal(&text(&[credit])).map(|r| r.refused), Some(Refused::Credits));
        // Answered after it: none.
        assert_eq!(refusal(&text(&[limit, answer("openai", "gpt-5", "low", "stop")])), None);
        // Overloaded, and an ending the person made: none.
        assert_eq!(refusal(&text(&[errored("503 overloaded_error: Overloaded", at)])), None);
        assert_eq!(refusal(&text(&[answer("openai", "gpt-5", "low", "aborted")])), None);
    }

    /// An error Pi's turn ended in that is no refusal is that turn's error, as it was said; a
    /// refusal is one too, and still read as that refusal; an answer after either clears it.
    #[test]
    fn a_turn_pi_ended_on_any_error_is_that_turn_error_until_a_later_answer() {
        use crate::Harness as _;
        let at = "2026-12-03T10:00:05.000Z";
        let busy = errored("503 overloaded_error: Overloaded; token: abcd_1234_efgh_5678", at);
        let read = crate::Pi.record_turn_error(&text(&[asked("go on"), busy.clone()])).unwrap();
        assert_eq!(
            (read.said.as_str(), read.at_ms),
            ("503 overloaded_error: Overloaded; token: abcd_1234_efgh_5678", iso_ms(at))
        );
        assert_eq!(crate::Pi.record_refusal(&text(std::slice::from_ref(&busy))), None);
        assert_eq!(crate::Pi.record_turn_error(&text(&[busy, answer("openai", "gpt-5", "low", "stop")])), None);
        let limit = errored("429 Rate limit reached for requests", at);
        assert_eq!(
            crate::Pi.record_refusal(&text(std::slice::from_ref(&limit))).map(|r| r.refused),
            Some(crate::record::Refused::Rate)
        );
        assert_eq!(
            crate::Pi.record_turn_error(&text(&[limit])).map(|e| e.said),
            Some("429 Rate limit reached for requests".to_owned())
        );
        // An error with no words says nothing.
        assert_eq!(crate::Pi.record_turn_error(&text(&[errored("", at)])), None);
    }

    /// Each entry's who, and its words.
    fn told(entries: &[Entry]) -> Vec<(Who, &str)> {
        entries.iter().map(|entry| (entry.who, entry.text.as_str())).collect()
    }

    #[test]
    fn a_session_gives_the_agents_tool_calls_and_its_thinking_in_their_place() {
        let read = entries(FIXTURE);
        use Who::{Agent, Person, Reasoning, Tool};
        let whos: Vec<Who> = read.iter().map(|entry| entry.who).collect();
        assert_eq!(
            whos,
            [Person, Reasoning, Agent, Tool, Reasoning, Agent, Tool, Reasoning, Agent, Tool, Reasoning, Agent]
        );
        // Pi kept each thinking signed and empty here.
        assert!(read.iter().filter(|entry| entry.who == Reasoning).all(|entry| entry.text.is_empty()));
        // What a tool gave back is never read (the agent's own summary may tell of it).
        let mut not_summaries = read.iter().filter(|entry| entry.who != Who::Summary);
        assert!(not_summaries.all(|entry| !entry.text.contains("No such file or directory")), "{read:?}");
        let tools: Vec<&str> = read.iter().filter(|entry| entry.who == Tool).map(|entry| entry.text.as_str()).collect();
        assert_eq!(tools[..2], ["read limit: 50; offset: 1; path: notes.txt", "bash command: ls no-such-folder"]);
        assert!(tools[2].starts_with("edit edits: [{\"newText\":\"The light is blue.\""), "{}", tools[2]);
        // Thinking it wrote words of, in its place among the message's blocks.
        let message = json!({"type": "message", "id": "a1", "timestamp": "2026-12-03T10:00:00.000Z", "message": {
            "role": "assistant", "content": [
                {"type": "thinking", "thinking": "The script must loop."},
                {"type": "text", "text": "Looping."},
                {"type": "toolCall", "id": "t1", "name": "bash", "arguments": {"command": "make"}},
                {"type": "text", "text": "Made."}]}});
        assert_eq!(
            told(&entries(&text(&[message]))),
            [(Reasoning, "The script must loop."), (Agent, "Looping."), (Tool, "bash command: make"), (Agent, "Made.")]
        );
    }

    const QUOTA: &str = include_str!("../../tests/fixtures/records/quota/pi.jsonl");

    #[test]
    fn qm_pi_omitted_attempt_is_not_a_final_error() {
        use crate::{record::Refused, Harness as _, Pi};
        let prefix = QUOTA.lines().take(3).collect::<Vec<_>>().join("\n");
        let first = Pi.record_refusal(&prefix).unwrap();
        assert_eq!((first.refused, first.at_ms, first.resets_at_ms), (Refused::Rate, Some(1_796_140_800_000), None));
        let final_error = Pi.record_refusal(QUOTA).unwrap();
        assert_eq!(
            (final_error.refused, final_error.at_ms, final_error.resets_at_ms),
            (Refused::Usage, Some(1_796_140_802_008), None)
        );
        assert_eq!(final_error.said, "429 You've reached your monthly Google AI Ultra allowance in third-party apps");
        assert_eq!(Pi.status_refusal(&final_error.said, 1_796_140_802_008), Some(final_error));
        let pending = QUOTA.lines().take(4).collect::<Vec<_>>().join("\n");
        let absent = pending.replace(r#","replacement":null"#, "");
        assert_ne!(absent, pending);
        for pending in [&pending, &absent] {
            for words in ["429 Usage limit reached", "402 Out of credits", "429 Rate limit reached for requests"] {
                let retry = pending.replace("429 Rate limit reached for requests", words);
                assert_eq!(
                    (refusal(&retry), turn_error(&retry), Pi.supersedes_error(&retry, Some(words), None)),
                    (None, None, true)
                );
            }
            let later = format!("{pending}\n{}", QUOTA.lines().last().unwrap());
            assert_eq!(Pi.record_refusal(&later), Pi.record_refusal(QUOTA));
        }
        let unrelated = pending.replace(r#""targetId":"aaa00002""#, r#""targetId":"aaa00001""#);
        assert_eq!(refusal(&unrelated), Some(first.clone()));
        // The edit is on an abandoned branch. The current branch still contains the error.
        let sibling = json!({"type":"model_change","id":"aaa00005","parentId":"aaa00002","modelId":"fake-model"});
        let branched = format!("{absent}\n{sibling}");
        assert_eq!(refusal(&branched), Some(first.clone()));
        assert!(!Pi.supersedes_error(&branched, Some(&first.said), None));
        assert_eq!(refusal(&pending.replace(r#""replacement":null"#, r#""replacement":{}"#)), Some(first));
        let mut answer: Value = serde_json::from_str(QUOTA.lines().last().unwrap()).unwrap();
        assert_eq!(answer["parentId"], "aaa00003");
        answer["message"]["stopReason"] = json!("stop");
        answer["message"].as_object_mut().unwrap().remove("errorMessage");
        answer["message"]["content"] = json!([{"type":"text","text":"429 Usage limit reached"}]);
        for pending in [&pending, &absent] {
            let answered = format!("{pending}\n{answer}");
            assert_eq!(Pi.record_refusal(&answered), None);
            assert_eq!(Pi.record_turn_error(&answered), None);
            assert!(Pi.supersedes_error(&answered, Some("429 Usage limit reached"), None));
        }
        for role in ["user", "toolResult"] {
            answer["message"]["role"] = json!(role);
            assert_eq!(Pi.record_refusal(&answer.to_string()), None);
        }
    }
}
