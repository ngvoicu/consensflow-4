//! Muse Code's record of a session: its log, `session.jsonl` in the session's own folder, in a
//! folder of the day it began under `muse/sessions` in its data folder, read as ConsensFlow 3
//! reads it (`muse/paths.rs`, `muse/record.rs`).
//!
//! The first line may be the log's own bookkeeping (`retained_frame`); every other is an
//! envelope that says when it was written (`recorded_at`, in microseconds).
//!
//! - The person's words are a message Muse accepted (`runtime.user_intent.accepted`) that is a
//!   chat of the main surface: the words the model was given (`model_messages`), else what
//!   Muse's box showed (`refill_blocks`), whose long paste is a placeholder.
//! - The agent's words are a run's `assistant_message_committed`, by its `message_id`: the
//!   latest words at the latest time.
//! - The summary of a compaction is a run's `context_compaction_installed`, where what replaced
//!   the conversation is a summary's text (`summary_text`).
//!
//! Left out: a message Muse accepted of another kind or surface, the model's thinking, tool
//! calls and their results, and what Muse or a hook put in the conversation itself (a context
//! block, a hook's run, a delivery to the agent).

use std::collections::HashMap;

use serde_json::Value;

use crate::record::{field, lines, plain_name, text_of, Draft, Entry, RecordAt, RecordPlace, Who};

/// Where Muse Code keeps the log of the session `name`: `session.jsonl` in the folder named
/// for the session, in a folder of the day it began (`YYYY/MM/DD`) under `muse/sessions` in
/// its data folder. A child agent's log, further down (`subagent/<child>/`), is not it.
pub(super) fn at(place: &RecordPlace<'_>, name: &str) -> Result<RecordAt, String> {
    plain_name("Muse Code", name)?;
    let data = place
        .data_home
        .map_or_else(|| place.home.join(".local").join("share"), std::path::Path::to_path_buf);
    Ok(RecordAt::Under {
        dir: data.join("muse").join("sessions"),
        depth: 4,
        path_ends_with: format!("/{name}/session.jsonl"),
    })
}

/// What a session's log says.
pub(super) fn entries(text: &str) -> Vec<Entry> {
    let mut drafts: Vec<Draft> = Vec::new();
    let mut ids: HashMap<String, usize> = HashMap::new();
    // The entry `id` names, added, or brought up to date: the latest words at the latest time.
    let mut add = |id: Option<&str>, who: Who, text: String, at_ms: Option<u64>| {
        if let Some(&entry) = id.and_then(|id| ids.get(id)) {
            let draft: &mut Draft = &mut drafts[entry];
            draft.text = text;
            draft.at_ms = at_ms;
            return;
        }
        drafts.push(Draft { who: Some(who), text, at_ms });
        if let Some(id) = id {
            ids.insert(id.to_owned(), drafts.len() - 1);
        }
    };
    for line in lines(text) {
        if line.get("retained_frame").is_some() {
            continue;
        }
        let at_ms = recorded_ms(&line);
        let payload = field(Some(&line), "payload");
        match text_of(Some(&line), "payload_type") {
            Some("runtime.user_intent.accepted") => {
                let chat = text_of(field(payload, "semantic_kind"), "kind") == Some("chat")
                    && text_of(payload, "surface") == Some("main");
                if !chat {
                    continue;
                }
                let given = messages_text(field(payload, "model_messages"));
                let text = if given.trim().is_empty() {
                    blocks_text(field(payload, "refill_blocks"))
                } else {
                    given
                };
                if !text.trim().is_empty() {
                    add(text_of(payload, "intent_id"), Who::Person, text, at_ms);
                }
            }
            Some("runtime.session") if text_of(payload, "kind") == Some("run") => {
                let event = field(payload, "event");
                match text_of(event, "kind") {
                    Some("assistant_message_committed") => {
                        let text = text_of(event, "text").unwrap_or_default().to_owned();
                        if !text.trim().is_empty() {
                            add(text_of(event, "message_id"), Who::Agent, text, at_ms);
                        }
                    }
                    Some("context_compaction_installed") => {
                        let replacement = field(event, "replacement");
                        if text_of(replacement, "kind") == Some("summary_text") {
                            let summary = text_of(replacement, "text").unwrap_or_default().to_owned();
                            if !summary.trim().is_empty() {
                                add(text_of(Some(&line), "id"), Who::Summary, summary, at_ms);
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    crate::record::said(drafts)
}

/// When an envelope was written, in milliseconds since the epoch: its `recorded_at`'s
/// microseconds, where they are a time a date holds.
fn recorded_ms(line: &Value) -> Option<u64> {
    const LAST_MS: u64 = 8_640_000_000_000_000;
    line.get("recorded_at")
        .and_then(Value::as_u64)
        .map(|micros| micros / 1000)
        .filter(|ms| *ms <= LAST_MS)
}

/// The words of a list of blocks: each text block's text, on a line of its own.
fn blocks_text(blocks: Option<&Value>) -> String {
    blocks
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|block| text_of(Some(block), "kind") == Some("text"))
        .filter_map(|block| text_of(Some(block), "text"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The words of a list of messages: each one's blocks' words, on a line of its own.
fn messages_text(messages: Option<&Value>) -> String {
    messages
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|message| blocks_text(message.get("content")))
        .filter(|words| !words.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::{json, Value};

    use super::*;
    use crate::record::Who;

    const FIXTURE: &str = include_str!("../../tests/fixtures/records/muse.jsonl");
    const PROMPT: &str = "Ultrathink: think hard about the order first. Then do these three things with your tools, one tool call each, in this order: 1) read the file notes.txt; 2) run the shell command `ls no-such-folder` (it fails, which is expected); 3) edit notes.txt so that the word red reads blue. Then reply with exactly one line: DONE.";

    fn said(entries: &[Entry]) -> Vec<(Who, &str, Option<u64>)> {
        entries.iter().map(|entry| (entry.who, entry.text.as_str(), entry.at_ms)).collect()
    }

    fn text(lines: &[Value]) -> String {
        lines.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn a_live_chiefs_log_says_the_prompt_the_agents_words_and_the_summary() {
        // The thinking, the calls and their results are none of them.
        assert_eq!(
            said(&entries(FIXTURE)),
            [
                (Who::Person, PROMPT, Some(1_793_614_240_857)),
                (Who::Agent, "I'll start by reading notes.txt, then run the failing command, then apply the edit.", Some(1_793_614_247_853)),
                (Who::Agent, "Read complete. Now running the expected-to-fail command.", Some(1_793_614_251_536)),
                (Who::Agent, "Command failed as expected. Now applying the edit.", Some(1_793_614_254_703)),
                (Who::Agent, "DONE", Some(1_793_614_257_838)),
                (Who::Summary, "(the summary Muse wrote, left out)", Some(1_793_614_265_044)),
            ]
        );
    }

    #[test]
    fn a_log_cut_in_the_prompts_line_is_read_from_the_next_line() {
        let cut = &FIXTURE[FIXTURE.find("runtime.user_intent.accepted").unwrap()..];
        let read = entries(cut);
        assert_eq!(read.len(), 5);
        assert_eq!(read[0].who, Who::Agent);
    }

    fn run(event: Value) -> Value {
        json!({"id": "r", "recorded_at": 1_793_614_240_857_603_u64, "payload_type": "runtime.session", "payload": {"kind": "run", "run_id": "run1", "event": event}})
    }

    fn intent(id: &str, kind: &str, surface: &str, shown: &str, given: Option<&str>) -> Value {
        let mut payload = json!({"intent_id": id, "surface": surface, "semantic_kind": {"kind": kind}, "refill_blocks": [{"kind": "text", "text": shown}]});
        if let Some(given) = given {
            payload["model_messages"] = json!([{"content": [{"kind": "text", "text": given}]}]);
        }
        json!({"payload_type": "runtime.user_intent.accepted", "payload": payload})
    }

    #[test]
    fn the_persons_words_are_what_the_model_was_given_else_what_the_box_showed() {
        let lines = [
            json!({"retained_frame": {"kind": "frame"}}),
            intent("i1", "chat", "main", "[Pasted Content 2184 chars]", Some("the whole brief")),
            intent("i2", "chat", "main", "typed", None),
            // A command, and a message of another surface, are Muse's own.
            intent("i3", "command", "main", "/compact", None),
            intent("i4", "chat", "side", "a side chat", None),
        ];
        assert_eq!(
            said(&entries(&text(&lines))),
            [(Who::Person, "the whole brief", None), (Who::Person, "typed", None)]
        );
    }

    #[test]
    fn what_muse_or_a_hook_put_in_and_the_tools_are_left_out() {
        let lines = [
            run(json!({"kind": "started", "prompt": "go"})),
            run(json!({"kind": "reasoning_committed", "message_id": "t1", "text": "thinking"})),
            run(json!({"kind": "context_block_updated", "text": "a context block"})),
            run(json!({"kind": "hook_run_terminal", "stdout": "a hook's words"})),
            run(json!({"kind": "inbox_item_queued", "source": {"source": "background_task_terminal"}, "body": "a command ended"})),
            run(json!({"kind": "inbox_item_queued", "source": {"source": "user_steer"}, "body": "pasted mid-turn"})),
            run(json!({"kind": "assistant_tool_calls_committed", "tool_calls": [{"call_id": "c1", "name": "bash", "args": "{}"}]})),
            run(json!({"kind": "tool_result_batch_committed", "results": [{"tool_call_id": "c1", "text": "output"}]})),
            run(json!({"kind": "context_compaction_installed", "replacement": {"kind": "preserved_suffix", "text": "no summary"}})),
            run(json!({"kind": "terminal", "terminal": "completed"})),
        ];
        assert_eq!(said(&entries(&text(&lines))), []);
    }

    #[test]
    fn a_message_said_again_takes_its_latest_words_and_time() {
        let message = |text: &str, at: Option<u64>| {
            let mut line = run(json!({"kind": "assistant_message_committed", "message_id": "m1", "text": text}));
            match at {
                Some(at) => line["recorded_at"] = json!(at),
                None => {
                    line.as_object_mut().unwrap().remove("recorded_at");
                }
            }
            line
        };
        let lines = [message("draft", Some(1_000_999)), message("final", Some(2_000_999))];
        assert_eq!(said(&entries(&text(&lines))), [(Who::Agent, "final", Some(2_000))]);
        let lines = [message("no time", None)];
        assert_eq!(said(&entries(&text(&lines))), [(Who::Agent, "no time", None)]);
    }

    fn place<'a>(home: &'a Path, data: Option<&'a Path>) -> RecordPlace<'a> {
        RecordPlace {
            home,
            claude_config: None,
            codex_home: None,
            pi_sessions: None,
            data_home: data,
            cwd: Path::new("/made/up/project"),
        }
    }

    #[test]
    fn the_log_is_in_the_sessions_own_folder_in_a_folder_of_its_day() {
        let name = "01a19bbd-425c-7251-a574-dbe6e17f25a4";
        let under = |dir: PathBuf| RecordAt::Under {
            dir,
            depth: 4,
            path_ends_with: format!("/{name}/session.jsonl"),
        };
        let home = Path::new("/made/up/home");
        let default = home.join(".local").join("share").join("muse").join("sessions");
        assert_eq!(at(&place(home, None), name), Ok(under(default)));
        let data = Path::new("/made/up/data");
        assert_eq!(at(&place(home, Some(data)), name), Ok(under(data.join("muse").join("sessions"))));
        assert!(at(&place(home, None), "..").is_err());
    }
}
