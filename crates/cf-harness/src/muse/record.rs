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
//!
//! What the conversation last ran on is its newest turn's model, and whether Muse moved to it
//! by itself ([`last_used`]).

use std::collections::HashMap;

use serde_json::Value;

use crate::record::{field, lines, plain_name, text_of, Draft, Entry, LastUsed, RecordAt, RecordPlace, Who};

/// Root folder where Muse Code writes `YYYY/MM/DD/<session>/session.jsonl` logs.
pub fn sessions_dir(env: &crate::HostEnv<'_>) -> std::path::PathBuf {
    env.data_home().join("muse").join("sessions")
}

/// Its session's log, in the session's own folder.
pub const SESSION_LOG: &str = "session.jsonl";
/// The lock Muse Code holds on a session it runs, in the session's own folder: it names the
/// process (`pid=<n>`), where it can be read (on Windows, Muse locks it while it runs).
pub const SESSION_LOCK: &str = ".session.lock";

/// The process a session's lock names (`pid=<n>`).
pub fn lock_pid(text: &str) -> Option<u64> {
    text.lines().find_map(|line| line.trim().strip_prefix("pid=")).and_then(|raw| raw.trim().parse().ok())
}

/// The creation time of a UUIDv7 session folder's name ([`crate::record::uuidv7_ms`]).
pub use crate::record::uuidv7_ms;

/// Reads the owning Muse process PID from the head of a `session.jsonl` log (`route_facts`).
pub fn route_facts_pid(head: &str) -> Option<u64> {
    for line in head.lines() {
        if !line.contains("\"route_facts\"") {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let payload = field(Some(&record), "payload");
        if text_of(payload, "kind") == Some("route_facts") {
            if let Some(pid) = field(payload, "record").and_then(|r| r.get("pid")).and_then(Value::as_u64) {
                return Some(pid);
            }
        }
    }
    None
}

/// Structured lifecycle status inferred from one line of Muse Code's durable `session.jsonl`.
///
/// Upstream Windows builds of Muse Code (`1.4.25` and earlier) omit the Unix startup terminal
/// color/OSC 7501 probe and therefore emit no OSC 7501 sequences over ConPTY. When a Windows
/// Muse pane has emitted no native OSC 7501 status yet, `cf-host` tails its `session.jsonl`
/// through this pure parser (yielding permanently the moment native OSC 7501 arrives).
///
/// Covers root-session lifecycle, tool approval waits (`runtime.session` `kind = "approval"`
/// `requested` / `decision_applied` and `approval_wait.effect.terminal`), and interactive
/// questions (`user_input_prompt_requested` / `user_input_prompt_settled`), verified against
/// Muse Code `1.5.0` durable `session.jsonl` records. Nested `subagent/<id>/session.jsonl` logs
/// are not tailed by the root log fallback.
pub fn log_status(line: &str) -> Option<crate::RecordStatus> {
    use cf_proto::{BlockedKind, ProgramState};

    let trimmed = line.trim();
    if trimmed.is_empty() || !trimmed.starts_with('{') {
        return None;
    }
    let record: Value = serde_json::from_str(trimmed).ok()?;
    let payload = field(Some(&record), "payload");
    match text_of(Some(&record), "payload_type")? {
        "session.startup_phases.observed" => {
            let phases = field(payload, "record")?.get("phases")?.as_array()?;
            let input_ready = phases.iter().any(|phase| text_of(Some(phase), "phase") == Some("input_ready"));
            input_ready.then(|| crate::RecordStatus::of(ProgramState::Idle, None))
        }
        "runtime.user_intent.accepted" => {
            let main_chat = text_of(field(payload, "semantic_kind"), "kind") == Some("chat")
                && text_of(payload, "surface") == Some("main");
            main_chat.then(|| crate::RecordStatus::of(ProgramState::Working, None))
        }
        "runtime.session" if text_of(payload, "kind") == Some("run") => {
            let event = field(payload, "event");
            match text_of(event, "kind")? {
                "started" | "user_input_prompt_settled" => Some(crate::RecordStatus::of(ProgramState::Working, None)),
                "user_input_prompt_requested" => {
                    Some(crate::RecordStatus::blocked(BlockedKind::Question, question_detail(event)))
                }
                "model_failure_terminal_intent" => {
                    let msg = text_of(event, "reason").map(crate::record::one_line).filter(|text| !text.is_empty());
                    Some(crate::RecordStatus::of(ProgramState::Error, msg))
                }
                "terminal" => match text_of(event, "terminal")? {
                    "failed" => {
                        let msg = text_of(event, "reason").map(crate::record::one_line).filter(|text| !text.is_empty());
                        Some(crate::RecordStatus::of(ProgramState::Error, msg))
                    }
                    other if !other.is_empty() => Some(crate::RecordStatus::of(ProgramState::Done, None)),
                    _ => None,
                },
                _ => None,
            }
        }
        "runtime.session" if text_of(payload, "kind") == Some("approval") => {
            let event = field(payload, "event");
            match text_of(event, "kind")? {
                "requested" => {
                    let human_pending =
                        text_of(event, "presentation_phase").is_none_or(|phase| phase == "human_pending");
                    human_pending.then(|| crate::RecordStatus::blocked(BlockedKind::Permission, approval_detail(event)))
                }
                "decision_applied" => Some(crate::RecordStatus::of(ProgramState::Working, None)),
                _ => None,
            }
        }
        "approval_wait.effect.terminal"
            if text_of(payload, "kind") == Some("approval_wait_effect")
                && text_of(field(payload, "record"), "kind") == Some("terminal") =>
        {
            Some(crate::RecordStatus::of(ProgramState::Working, None))
        }
        _ => None,
    }
}

/// One-line summary of a Muse `runtime.session` approval request (`tool_name` and optional command).
fn approval_detail(event: Option<&Value>) -> Option<String> {
    let tool = text_of(event, "tool_name").map(crate::record::one_line).filter(|text| !text.is_empty());
    let command = text_of(field(event, "approval_subject"), "raw_command")
        .map(crate::record::one_line)
        .filter(|text| !text.is_empty());
    match (tool, command) {
        (Some(tool), Some(cmd)) => Some(format!("{tool}: {cmd}")),
        (Some(tool), None) => Some(tool),
        (None, Some(cmd)) => Some(cmd),
        (None, None) => None,
    }
}

/// One-line summary of the first question in a Muse `user_input_prompt_requested` event.
fn question_detail(event: Option<&Value>) -> Option<String> {
    let first = event?.get("questions")?.as_array()?.first()?;
    text_of(Some(first), "question")
        .or_else(|| text_of(Some(first), "header"))
        .map(crate::record::one_line)
        .filter(|text| !text.is_empty())
}

/// Where Muse Code keeps the log of the session `name`: `session.jsonl` in the folder named
/// for the session, in a folder of the day it began (`YYYY/MM/DD`) under `muse/sessions` in
/// its data folder. A child agent's log, further down (`subagent/<child>/`), is not it.
///
/// Muse names a session by a UUIDv7, whose time says the day: only the day folders around it
/// are looked in ([`crate::record::day_folders`]). A name that is no UUIDv7 is looked for in
/// the whole tree of days.
pub(super) fn at(place: &RecordPlace<'_>, name: &str) -> Result<RecordAt, String> {
    plain_name("Muse Code", name)?;
    let sessions = sessions_dir(&place.env);
    let path_ends_with = format!("/{name}/session.jsonl");
    Ok(match uuidv7_ms(name) {
        Some(ms) => RecordAt::UnderOneOf { dirs: crate::record::day_folders(&sessions, ms), depth: 1, path_ends_with },
        None => RecordAt::Under { dir: sessions, depth: 4, path_ends_with },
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
                let text = if given.trim().is_empty() { blocks_text(field(payload, "refill_blocks")) } else { given };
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
                    // Its reasoning: no words where Muse Code kept it encrypted.
                    Some("reasoning_committed") => {
                        let text = text_of(event, "text").unwrap_or_default().to_owned();
                        add(text_of(event, "message_id"), Who::Reasoning, text, at_ms);
                    }
                    Some("assistant_tool_calls_committed") => {
                        let calls = field(event, "tool_calls").and_then(Value::as_array).into_iter().flatten();
                        for (n, call) in calls.enumerate() {
                            let name = text_of(Some(call), "name").unwrap_or("a tool");
                            let id = text_of(event, "message_id").map(|id| format!("{id}#{n}"));
                            let text = crate::record::tool_call(name, field(Some(call), "args"));
                            add(id.as_deref(), Who::Tool, text, at_ms);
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
    line.get("recorded_at").and_then(Value::as_u64).map(|micros| micros / 1000).filter(|ms| *ms <= LAST_MS)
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

/// What a line of a session's log says of the model.
enum Said {
    /// The model a turn runs on (`run.model.configured`), where its line names one.
    Turn { model: Option<String>, at_ms: Option<u64> },
    /// A switch Muse applied (`runtime.model_reconfigure.completed`): whether it completed, the
    /// model it put the session on, and whether it put a resumed session back on its launch's
    /// model (`previous.source` is `replay`).
    Moved { completed: bool, to: Option<String>, replay: bool },
    /// A command typed at Muse's prompt (`command.invoked`): whether it is a `/model`.
    Command { asks_for_a_model: bool },
}

/// What a session's log says its conversation last ran on, as ConsensFlow 3 reads it
/// (`muse/last_used.rs`): the model of the newest `run.model.configured`, which Muse writes for
/// each turn it runs, and whether Muse moved to it by itself. A move is a completed
/// `runtime.model_reconfigure.completed` to that model since the turn before; it is Muse's own
/// unless the person typed a `/model` just before it (`command.invoked`, never seen live), or
/// Muse put a resumed session back on its launch's model. A `/model` writes its switch at once,
/// and the next turn's line names the model: until that turn, the one before it. The log keeps
/// no effort for a turn, and the session index's `model_id`, the session's first model whatever
/// came after, is not read.
pub(super) fn last_used(text: &str) -> Option<LastUsed> {
    let said: Vec<Said> = lines(text).filter_map(|line| said_of(&line)).collect();
    let mut used: Option<LastUsed> = None;
    // The move to the model used is found, and the walk back looks for who asked for it.
    let mut moved = false;
    for line in said.iter().rev() {
        match (&mut used, line) {
            (None, Said::Turn { model: Some(model), at_ms }) => {
                used = Some(LastUsed { model: model.clone(), effort: None, at_ms: *at_ms, by_harness: false });
            }
            (None, _) => {}
            (Some(used), Said::Moved { completed, to, replay }) if !moved => {
                if !completed || to.as_deref() != Some(used.model.as_str()) {
                    continue;
                }
                if *replay {
                    break;
                }
                // Muse's own, unless the person's `/model` came just before it.
                used.by_harness = true;
                moved = true;
            }
            (Some(_), Said::Command { .. }) if !moved => {}
            (Some(used), Said::Command { asks_for_a_model }) => {
                if *asks_for_a_model {
                    used.by_harness = false;
                }
                break;
            }
            // An earlier turn, or an earlier move: nothing before it says how this one came.
            (Some(_), Said::Turn { .. } | Said::Moved { .. }) => break,
        }
    }
    used
}

/// What a line says of the model, where it says anything.
fn said_of(line: &Value) -> Option<Said> {
    let record = field(field(Some(line), "payload"), "record");
    let said = match text_of(Some(line), "payload_type")? {
        "run.model.configured" => Said::Turn { model: model_id(record).map(str::to_owned), at_ms: recorded_ms(line) },
        "runtime.model_reconfigure.completed" => Said::Moved {
            completed: text_of(record, "apply_outcome") == Some("completed"),
            to: model_id(field(record, "effective")).map(str::to_owned),
            replay: text_of(field(record, "previous"), "source") == Some("replay"),
        },
        "command.invoked" => Said::Command {
            asks_for_a_model: text_of(record, "command").is_some_and(|command| {
                let command = command.trim_start();
                command == "/model" || command.starts_with("/model ")
            }),
        },
        _ => return None,
    };
    Some(said)
}

/// The model a record names, where it names one.
fn model_id(record: Option<&Value>) -> Option<&str> {
    text_of(record, "model_id").filter(|model| !model.is_empty())
}

/// The refusal the record's last turn ended in, as Muse Code writes it: a run's
/// `model_failure_terminal_intent` (or, with none, its `failed` terminal), its `reason` the
/// provider's words. None where a later step of the agent's answered, or a later run ended
/// well.
pub(super) fn refusal(text: &str) -> Option<crate::record::Refusal> {
    failure(text).refusal
}

/// The error the record's last turn ended in, whatever it was, as [`refusal`] reads it: the
/// `reason` of its run's `model_failure_terminal_intent`, or of its `failed` terminal.
pub(super) fn turn_error(text: &str) -> Option<crate::record::TurnError> {
    failure(text).error
}

/// The refusal and the error the record's last turn ended in, in one walk. A run that fails
/// writes its intent, then its `failed` terminal with the same reason: the terminal is read
/// only where the run wrote no intent of it.
fn failure(text: &str) -> crate::record::TurnFailure {
    let mut last = crate::record::TurnFailure::default();
    // The run under way wrote a failure of its own.
    let mut failed_this_run = false;
    for line in lines(text) {
        let payload = field(Some(&line), "payload");
        if text_of(Some(&line), "payload_type") != Some("runtime.session") || text_of(payload, "kind") != Some("run") {
            continue;
        }
        let event = field(payload, "event");
        let failed = |last: &mut crate::record::TurnFailure| {
            let words = text_of(event, "reason").unwrap_or_default();
            last.erred(words, recorded_ms(&line));
            last.refusal = crate::record::refused_for(None, None, words).map(|refused| crate::record::Refusal {
                refused,
                said: crate::record::one_line(words),
                at_ms: recorded_ms(&line),
                resets_at_ms: if refused == crate::record::Refused::Usage { resets_at_ms(words) } else { None },
            });
        };
        match (text_of(event, "kind"), text_of(event, "terminal")) {
            (Some("started"), _) => {
                last = crate::record::TurnFailure::default();
                failed_this_run = false;
            }
            (Some("assistant_message_committed"), _) => {
                last = crate::record::TurnFailure::default();
                failed_this_run = false;
            }
            (Some("model_failure_terminal_intent"), _) => {
                failed(&mut last);
                failed_this_run = true;
            }
            (Some("terminal"), Some("failed")) => {
                if !failed_this_run {
                    failed(&mut last);
                }
                failed_this_run = true;
            }
            // Ended well, or the person cancelled it.
            (Some("terminal"), Some(ended)) if !ended.is_empty() => {
                last = crate::record::TurnFailure::default();
                failed_this_run = false;
            }
            _ => {}
        }
    }
    last
}

/// When a limit's words say it resets, as Muse Code writes it ("Your usage window resets at
/// 2026-12-09T17:27:57Z."): the first RFC 3339 time that is the word after a whole word `reset`
/// or `resets` (or after an `at` that follows one), stripped of the sentence's closing marks.
/// None where no such word is followed by one, or the time is before the epoch.
fn resets_at_ms(words: &str) -> Option<u64> {
    let said: Vec<&str> = words.split_whitespace().collect();
    said.iter().enumerate().find_map(|(at, word)| {
        if !(word.eq_ignore_ascii_case("reset") || word.eq_ignore_ascii_case("resets")) {
            return None;
        }
        let mut next = *said.get(at + 1)?;
        if next.eq_ignore_ascii_case("at") {
            next = said.get(at + 2)?;
        }
        let time = next.trim_end_matches(['.', ',', ';', ')', ']']);
        crate::record::rfc3339_ms(time).and_then(|ms| u64::try_from(ms).ok())
    })
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::{json, Value};

    use super::*;
    use crate::record::Who;

    const FIXTURE: &str = include_str!("../../tests/fixtures/records/muse.jsonl");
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
    fn a_live_chiefs_log_says_the_prompt_the_agents_words_and_the_summary() {
        // The thinking, the calls and their results are none of them.
        assert_eq!(
            said(&entries(FIXTURE)),
            [
                (Who::Person, PROMPT, Some(1_793_614_240_857)),
                (
                    Who::Agent,
                    "I'll start by reading notes.txt, then run the failing command, then apply the edit.",
                    Some(1_793_614_247_853)
                ),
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
        let words = said(&read);
        assert_eq!(words.len(), 5);
        assert_eq!(words[0].0, Who::Agent);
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
    fn what_muse_or_a_hook_put_in_and_the_tools_output_are_left_out() {
        let lines = [
            run(json!({"kind": "started", "prompt": "go"})),
            run(json!({"kind": "reasoning_committed", "message_id": "t1", "text": "thinking"})),
            run(json!({"kind": "context_block_updated", "text": "a context block"})),
            run(json!({"kind": "hook_run_terminal", "stdout": "a hook's words"})),
            run(
                json!({"kind": "inbox_item_queued", "source": {"source": "background_task_terminal"}, "body": "a command ended"}),
            ),
            run(json!({"kind": "inbox_item_queued", "source": {"source": "user_steer"}, "body": "pasted mid-turn"})),
            run(
                json!({"kind": "assistant_tool_calls_committed", "tool_calls": [{"call_id": "c1", "name": "bash", "args": "{}"}]}),
            ),
            run(json!({"kind": "tool_result_batch_committed", "results": [{"tool_call_id": "c1", "text": "output"}]})),
            run(
                json!({"kind": "context_compaction_installed", "replacement": {"kind": "preserved_suffix", "text": "no summary"}}),
            ),
            run(json!({"kind": "terminal", "terminal": "completed"})),
        ];
        // Of all of them, only the agent's own reasoning and tool call are read.
        assert_eq!(told(&entries(&text(&lines))), [(Who::Reasoning, "thinking"), (Who::Tool, "bash")]);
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

    fn envelope(payload_type: &str, payload: Value) -> Value {
        json!({"schema_version": 1, "record_type": "event", "payload_type": payload_type, "payload": payload})
    }

    /// The model a turn runs on, as Muse 1.4.14 writes it for each turn.
    fn configured(model: &str) -> Value {
        envelope(
            "run.model.configured",
            json!({"kind": "run_model", "record": {"model_id": model, "source": "startup"}}),
        )
    }

    fn reconfigured(from: &str, to: &str, previous_source: &str) -> Value {
        envelope(
            "runtime.model_reconfigure.completed",
            json!({"record": {
                "apply_outcome": "completed",
                "previous": {"model_id": from, "source": previous_source},
                "effective": {"model_id": to, "source": "model_reconfigure"},
            }}),
        )
    }

    fn command(typed: &str) -> Value {
        envelope("command.invoked", json!({"record": {"command": typed}}))
    }

    fn ran_on(model: &str, by_harness: bool) -> Option<LastUsed> {
        Some(LastUsed { model: model.to_owned(), effort: None, at_ms: None, by_harness })
    }

    #[test]
    fn the_newest_turns_model_is_the_one_last_run_on_when_its_line_was_written() {
        let mut newest = configured("muse-wonder-1.0");
        newest["recorded_at"] = json!(2_000_999_u64);
        let lines = [configured("muse-spark-1.3"), newest];
        let read = last_used(&text(&lines));
        assert_eq!(
            read,
            Some(LastUsed { model: "muse-wonder-1.0".to_owned(), effort: None, at_ms: Some(2_000), by_harness: false })
        );
        // The log read for its words names no turn's model.
        assert_eq!(last_used(FIXTURE), None);
    }

    #[test]
    fn recorded_logs_say_the_model_their_last_turn_ran_on() {
        // T-705: a turn refused for billing, then Muse moved to the contributor model by itself,
        // and no turn followed: the turn's model.
        let billing = include_str!("../../tests/fixtures/records/muse-billing-spark.jsonl");
        assert_eq!(
            last_used(billing),
            Some(LastUsed {
                model: "muse-spark-1.3".to_owned(),
                effort: None,
                at_ms: Some(1_793_033_177_428),
                by_harness: false
            })
        );
        // T-705's control: a resume whose launch named the contributor model. Muse put the
        // session on it from the model the stored session held (`replay`): the launch's own.
        let restored = include_str!("../../tests/fixtures/records/muse-launch-model-restored.jsonl");
        assert_eq!(
            last_used(restored),
            Some(LastUsed {
                model: "muse-spark-1.3-contributor".to_owned(),
                effort: None,
                at_ms: Some(1_793_035_375_754),
                by_harness: false
            })
        );
    }

    #[test]
    fn a_move_muse_made_by_itself_is_the_harnesss_and_never_the_persons() {
        // As after T-705's refused turn, with a turn since.
        let lines = [
            configured("muse-spark-1.3"),
            reconfigured("muse-spark-1.3", "muse-spark-1.3-contributor", "startup"),
            configured("muse-spark-1.3-contributor"),
        ];
        assert_eq!(last_used(&text(&lines)), ran_on("muse-spark-1.3-contributor", true));
        // A command that asks for no model, before the move, leaves it Muse's.
        let lines = [configured("muse-spark-1.3"), command("/compact"), lines[1].clone(), lines[2].clone()];
        assert_eq!(last_used(&text(&lines)), ran_on("muse-spark-1.3-contributor", true));
    }

    #[test]
    fn a_move_the_person_typed_model_for_is_theirs() {
        let lines = [
            configured("muse-spark-1.3"),
            command("/model"),
            reconfigured("muse-spark-1.3", "muse-wonder-1.0", "startup"),
            configured("muse-wonder-1.0"),
        ];
        assert_eq!(last_used(&text(&lines)), ran_on("muse-wonder-1.0", false));
        let mut named = lines.clone();
        named[1] = command("  /model muse-wonder-1.0");
        assert_eq!(last_used(&text(&named)), ran_on("muse-wonder-1.0", false));
        // `/models` is another command.
        named[1] = command("/models");
        assert_eq!(last_used(&text(&named)), ran_on("muse-wonder-1.0", true));
        // The command just before the move says who asked: a `/model` before another is not it.
        let lines = [
            configured("muse-spark-1.3"),
            command("/model"),
            command("/compact"),
            reconfigured("muse-spark-1.3", "muse-wonder-1.0", "startup"),
            configured("muse-wonder-1.0"),
        ];
        assert_eq!(last_used(&text(&lines)), ran_on("muse-wonder-1.0", true));
    }

    #[test]
    fn a_resumed_session_put_back_on_its_launchs_model_is_no_move() {
        let lines =
            [reconfigured("muse-spark-1.3-contributor", "muse-spark-1.3", "replay"), configured("muse-spark-1.3")];
        assert_eq!(last_used(&text(&lines)), ran_on("muse-spark-1.3", false));
    }

    #[test]
    fn a_switch_with_no_turn_since_shows_at_the_next_turn() {
        let lines = [
            configured("muse-spark-1.3"),
            command("/model"),
            reconfigured("muse-spark-1.3", "muse-wonder-1.0", "startup"),
        ];
        assert_eq!(last_used(&text(&lines)), ran_on("muse-spark-1.3", false));
    }

    #[test]
    fn only_the_newest_move_to_the_turns_model_since_the_turn_before_says_how_it_came() {
        let mut unfinished = reconfigured("muse-spark-1.3", "muse-wonder-1.0", "startup");
        unfinished["payload"]["record"]["apply_outcome"] = json!("rejected");
        // A move not completed, or to another model, is no move to the turn's model.
        let lines = [configured("muse-spark-1.3"), unfinished.clone(), configured("muse-wonder-1.0")];
        assert_eq!(last_used(&text(&lines)), ran_on("muse-wonder-1.0", false));
        let lines = [
            configured("muse-spark-1.3"),
            reconfigured("muse-spark-1.3", "muse-spark-1.2", "startup"),
            configured("muse-wonder-1.0"),
        ];
        assert_eq!(last_used(&text(&lines)), ran_on("muse-wonder-1.0", false));
        // A move to another model, and one not completed, are passed over for the move before.
        let lines = [
            configured("muse-spark-1.3"),
            reconfigured("muse-spark-1.3", "muse-wonder-1.0", "startup"),
            reconfigured("muse-wonder-1.0", "muse-spark-1.2", "model_reconfigure"),
            unfinished,
            configured("muse-wonder-1.0"),
        ];
        assert_eq!(last_used(&text(&lines)), ran_on("muse-wonder-1.0", true));
        // A turn before the move ends the walk: a move before that turn is that turn's.
        let lines = [
            reconfigured("muse-spark-1.3", "muse-wonder-1.0", "startup"),
            configured("muse-wonder-1.0"),
            configured("muse-wonder-1.0"),
        ];
        assert_eq!(last_used(&text(&lines)), ran_on("muse-wonder-1.0", false));
        // A turn's line that names no model is none to read, and still a turn before.
        let mut nameless = configured("");
        nameless["payload"]["record"]["model_id"] = json!(null);
        let lines = [
            reconfigured("muse-spark-1.3", "muse-wonder-1.0", "startup"),
            nameless.clone(),
            configured("muse-wonder-1.0"),
            nameless,
        ];
        assert_eq!(last_used(&text(&lines)), ran_on("muse-wonder-1.0", false));
    }

    /// ConsensFlow 3 stopped where the model was the one the last launch asked for. Not told the
    /// launch, the reader says Muse's own move: the host, which knows what it asked for, compares.
    #[test]
    fn a_launch_that_asks_for_the_model_muse_moved_to_still_reads_its_move() {
        let lines = [
            configured("muse-spark-1.3"),
            reconfigured("muse-spark-1.3", "muse-spark-1.3-contributor", "startup"),
            // A launch with `--model muse-spark-1.3-contributor`, on the model it was on.
            configured("muse-spark-1.3-contributor"),
        ];
        assert_eq!(last_used(&text(&lines)), ran_on("muse-spark-1.3-contributor", true));
    }

    #[test]
    fn a_log_cut_at_its_front_is_read_from_the_next_line() {
        let billing = include_str!("../../tests/fixtures/records/muse-billing-spark.jsonl");
        let turn = billing.find("\"payload_type\":\"run.model.configured\"").unwrap();
        assert_eq!(last_used(&billing[turn..]), None);
        let line = billing[..turn].rfind('\n').unwrap();
        assert_eq!(last_used(&billing[line - 3..]).unwrap().model, "muse-spark-1.3");
    }

    #[test]
    fn the_log_is_in_the_sessions_own_folder_in_a_folder_of_its_day() {
        // A UUIDv7 begun at 2026-11-02T10:10:34Z: its day in UTC, the day before and the day after.
        let name = "01a19bbd-425c-7251-a574-dbe6e17f25a4";
        let days = |sessions: PathBuf| RecordAt::UnderOneOf {
            dirs: ["02", "01", "03"].iter().map(|day| sessions.join("2026").join("11").join(day)).collect(),
            depth: 1,
            path_ends_with: format!("/{name}/session.jsonl"),
        };
        let home = Path::new("/made/up/home");
        let default_place =
            RecordPlace { env: crate::HostEnv::empty(home), cwd: Path::new("/made/up/project"), launch_dir: None };
        let default = home.join(".local").join("share").join("muse").join("sessions");
        assert_eq!(at(&default_place, name), Ok(days(default.clone())));
        // A name that is no UUIDv7: the whole tree of days, its session's folder four down.
        let v4 = "0d6f4f3e-1111-4222-8333-444455556666";
        assert_eq!(
            at(&default_place, v4),
            Ok(RecordAt::Under { dir: default, depth: 4, path_ends_with: format!("/{v4}/session.jsonl") })
        );
        let under = days;
        let data = Path::new("/made/up/data");
        let lookup = |k: &str| (k == "XDG_DATA_HOME").then(|| data.to_path_buf());
        let custom_place = RecordPlace {
            env: crate::HostEnv::new(home, &lookup),
            cwd: Path::new("/made/up/project"),
            launch_dir: None,
        };
        assert_eq!(at(&custom_place, name), Ok(under(data.join("muse").join("sessions"))));
        assert!(at(&default_place, "..").is_err());
    }

    /// A real record (`muse-billing-spark.jsonl`): Muse Code on a model whose provider refused
    /// the account's billing with a 402.
    #[test]
    fn a_run_muse_code_ended_on_its_providers_billing_refusal_is_credits() {
        use crate::record::Refused;
        let recorded = include_str!("../../tests/fixtures/records/muse-billing-spark.jsonl");
        let read = refusal(recorded).unwrap();
        assert_eq!(read.refused, Refused::Credits);
        assert!(read.said.contains("402") && read.said.contains("billing_error"), "{}", read.said);
        assert!(read.at_ms.is_some());
        // An answer of the agent's after it: none.
        let later = run(json!({"kind": "assistant_message_committed", "message_id": "m9", "text": "Done."}));
        assert_eq!(refusal(&format!("{recorded}\n{later}")), None);
        // The same failure is the turn's error, told once (its intent and its `failed` terminal).
        assert!(turn_error(recorded).is_some_and(|e| e.said.contains("402") && e.at_ms == read.at_ms));
        assert_eq!(turn_error(&format!("{recorded}\n{later}")), None);
    }

    /// A run's failure that is no refusal is the error the turn ended in, as it was said: its
    /// intent, or with none its `failed` terminal (`log_status` reads both as an error); a
    /// refusal is still that refusal; an answer or a run that ended well clears it.
    #[test]
    fn a_run_muse_code_ended_on_any_failure_is_that_turn_error_until_an_answer_or_a_good_end() {
        use crate::Harness as _;
        let lines =
            |events: &[Value]| events.iter().map(|event| run(event.clone()).to_string()).collect::<Vec<_>>().join("\n");
        let started = json!({"kind": "started", "prompt": "go on"});
        let intent = json!({"kind": "model_failure_terminal_intent", "reason": "API error 500: internal\nerror"});
        let failed = |reason: Value| json!({"kind": "terminal", "terminal": "failed", "reason": reason});
        let turn = lines(&[started.clone(), intent.clone(), failed(json!("API error 500: internal\nerror"))]);
        let read = crate::Muse.record_turn_error(&turn).unwrap();
        assert_eq!(read.said, "API error 500: internal error");
        assert!(read.at_ms.is_some());
        assert_eq!(crate::Muse.record_refusal(&turn), None);
        // A `failed` terminal with no intent before it, as it was said.
        let only_failed = lines(&[started.clone(), failed(json!("tool crashed; password: hunter2hunter2"))]);
        assert_eq!(
            crate::Muse.record_turn_error(&only_failed).map(|e| e.said),
            Some("tool crashed; password: hunter2hunter2".to_owned())
        );
        // A `failed` terminal that says nothing after a quota's intent: that refusal still.
        let quota = json!({"kind": "model_failure_terminal_intent", "reason": "API error 429: Subscription quota exhausted. (rate_limit_error)"});
        let refused = lines(&[started.clone(), quota, failed(Value::Null)]);
        assert_eq!(crate::Muse.record_refusal(&refused).map(|r| r.refused), Some(crate::record::Refused::Usage));
        assert!(crate::Muse.record_turn_error(&refused).is_some_and(|e| e.said.starts_with("API error 429")));
        // An answer, or a later run that ended well: cleared.
        let answered = json!({"kind": "assistant_message_committed", "message_id": "m9", "text": "Done."});
        assert_eq!(crate::Muse.record_turn_error(&lines(&[intent.clone(), answered])), None);
        let good = json!({"kind": "terminal", "terminal": "completed", "reason": null});
        assert_eq!(crate::Muse.record_turn_error(&lines(&[intent, started, good])), None);
    }

    /// A Muse Code run that ended on its subscription's quota says when the window resets
    /// (`w3`'s `m-231`, live); a credit refusal resets with nothing, whatever time it names.
    #[test]
    fn a_quota_refusal_says_when_its_window_resets_and_a_credit_one_does_not() {
        use crate::record::Refused;
        let refused = |reason: &str| {
            let line = run(json!({"kind": "model_failure_terminal_intent", "reason": reason}));
            let read = refusal(&line.to_string()).unwrap();
            (read.refused, read.resets_at_ms)
        };
        // 2026-12-09T17:27:57Z.
        let resets = Some(1_796_837_277_000);
        let live = "API error 429 [request_id=[masked]]: Subscription quota exhausted. Your usage window resets at 2026-12-09T17:27:57Z. (rate_limit_error)";
        assert_eq!(refused(live), (Refused::Usage, resets));
        // The same time with an offset, and without `at`.
        assert_eq!(
            refused("API error 429: Usage limit reached; resets 2026-12-09T19:27:57+02:00, try later"),
            (Refused::Usage, resets)
        );
        // A later `reset` is read when an earlier one names no time.
        assert_eq!(
            refused("API error 429: Usage limit, reset soon. It resets at 2026-12-09T17:27:57Z."),
            (Refused::Usage, resets)
        );
        for words in [
            "API error 429: Subscription quota exhausted. (rate_limit_error)",
            "API error 429: Usage limit reached. Your usage window resets at 17:27 tomorrow.",
            "API error 429: Usage limit reached. Your usage window resets at 2026-12-09.",
            "API error 429: Usage limit reached. It presets at 2026-12-09T17:27:57Z.",
            "API error 429: Usage limit reached. Your usage window resets at 1969-12-31T23:59:59Z.",
        ] {
            assert_eq!(refused(words), (Refused::Usage, None), "{words}");
        }
        let credits =
            "API error 402: Your credit balance is too low; it resets at 2026-12-09T17:27:57Z. (billing_error)";
        assert_eq!(refused(credits), (Refused::Credits, None));
    }

    /// Each entry's who, and its words.
    fn told(entries: &[Entry]) -> Vec<(Who, &str)> {
        entries.iter().map(|entry| (entry.who, entry.text.as_str())).collect()
    }

    #[test]
    fn a_run_gives_the_agents_tool_calls_and_its_reasoning_in_their_place() {
        let read = entries(FIXTURE);
        use Who::{Agent, Person, Reasoning, Summary, Tool};
        let whos: Vec<Who> = read.iter().map(|entry| entry.who).collect();
        assert_eq!(
            whos,
            [Person, Reasoning, Agent, Tool, Reasoning, Agent, Tool, Reasoning, Agent, Tool, Reasoning, Agent, Summary]
        );
        // Muse Code kept each reasoning encrypted here.
        assert!(read.iter().filter(|entry| entry.who == Reasoning).all(|entry| entry.text.is_empty()));
        // What a tool gave back is never read (the agent's own summary may tell of it).
        let mut not_summaries = read.iter().filter(|entry| entry.who != Who::Summary);
        assert!(not_summaries.all(|entry| !entry.text.contains("No such file or directory")), "{read:?}");
        let tools: Vec<&str> = read.iter().filter(|entry| entry.who == Tool).map(|entry| entry.text.as_str()).collect();
        assert_eq!(tools[0], "read_file path: notes.txt");
        assert!(tools[1].starts_with("bash command: ls no-such-folder"), "{}", tools[1]);
        assert!(tools[2].starts_with("edit_file "), "{}", tools[2]);
        // Reasoning it wrote words of.
        let event = |event: Value| {
            json!({"payload_type": "runtime.session", "recorded_at": "2026-12-03T10:00:00.000Z",
            "payload": {"kind": "run", "event": event}})
        };
        let lines = [
            event(json!({"kind": "reasoning_committed", "message_id": "r1", "text": "Read it first."})),
            event(json!({"kind": "assistant_tool_calls_committed", "message_id": "t1", "tool_calls": [
                {"name": "read_file", "args": "{\"path\":\"a\"}"}, {"name": "read_file", "args": "{\"path\":\"b\"}"}]})),
        ];
        assert_eq!(
            told(&entries(&text(&lines))),
            [(Reasoning, "Read it first."), (Tool, "read_file path: a"), (Tool, "read_file path: b")]
        );
    }

    #[test]
    fn uuidv7_ms_and_route_facts_pid_parse_valid_inputs_and_reject_noise() {
        let ms: u64 = 1_796_630_123_456;
        let id = format!("{:08x}-{:04x}-7abc-8000-0123456789ab", ms >> 16, ms & 0xffff);
        assert_eq!(uuidv7_ms(&id), Some(ms));
        // UUIDv4 (version nibble 4), wrong length, and non-hex are rejected.
        assert_eq!(uuidv7_ms("0d6f4f3e-1111-4222-8333-444455556666"), None);
        assert_eq!(uuidv7_ms("not-a-uuid"), None);
        assert_eq!(uuidv7_ms("01a24d33-0bce-71b0-9c86-93fad0adbb2z"), None);

        let head = concat!(
            "{\"retained_frame\":true}\n",
            "not json\n",
            "{\"payload\":{\"kind\":\"session_started\"}}\n",
            "{\"payload\":{\"kind\":\"route_facts\",\"record\":{\"pid\":12345}}}\n",
        );
        assert_eq!(route_facts_pid(head), Some(12345));
        assert_eq!(route_facts_pid("{\"payload\":{\"kind\":\"session_started\"}}\n"), None);
    }

    #[test]
    fn log_status_maps_muse_session_lifecycle_events() {
        use cf_proto::{BlockedKind, ProgramState};

        use crate::RecordStatus;

        let startup = json!({
            "payload_type": "session.startup_phases.observed",
            "payload": {
                "kind": "startup_phases",
                "record": {
                    "phases": [
                        {"phase": "session_open", "start_ms": 10, "duration_ms": 5},
                        {"phase": "input_ready", "start_ms": 0, "duration_ms": 1205}
                    ]
                }
            }
        });
        assert_eq!(log_status(&startup.to_string()), Some(RecordStatus::of(ProgramState::Idle, None)));

        let startup_without_input = json!({
            "payload_type": "session.startup_phases.observed",
            "payload": {"kind": "startup_phases", "record": {"phases": [{"phase": "session_open"}]}}
        });
        assert_eq!(log_status(&startup_without_input.to_string()), None);

        let main_chat = json!({
            "payload_type": "runtime.user_intent.accepted",
            "payload": {"surface": "main", "semantic_kind": {"kind": "chat"}}
        });
        assert_eq!(log_status(&main_chat.to_string()), Some(RecordStatus::of(ProgramState::Working, None)));

        let side_intent = json!({
            "payload_type": "runtime.user_intent.accepted",
            "payload": {"surface": "overlay", "semantic_kind": {"kind": "chat"}}
        });
        assert_eq!(log_status(&side_intent.to_string()), None);

        let run = |event: Value| {
            json!({"payload_type": "runtime.session", "payload": {"kind": "run", "event": event}}).to_string()
        };
        assert_eq!(log_status(&run(json!({"kind": "started"}))), Some(RecordStatus::of(ProgramState::Working, None)));
        assert_eq!(
            log_status(&run(json!({"kind": "terminal", "terminal": "completed", "reason": null}))),
            Some(RecordStatus::of(ProgramState::Done, None))
        );
        assert_eq!(
            log_status(&run(
                json!({"kind": "terminal", "terminal": "cancelled", "reason": "cancelled during model step"})
            )),
            Some(RecordStatus::of(ProgramState::Done, None))
        );
        assert_eq!(
            log_status(&run(json!({"kind": "terminal", "terminal": "failed", "reason": "API error 429:\nquota"}))),
            Some(RecordStatus::of(ProgramState::Error, Some("API error 429: quota".to_owned())))
        );
        assert_eq!(
            log_status(&run(json!({"kind": "model_failure_terminal_intent", "reason": "rate limit"}))),
            Some(RecordStatus::of(ProgramState::Error, Some("rate limit".to_owned())))
        );
        assert_eq!(log_status(&run(json!({"kind": "model_completed"}))), None);

        // Muse 1.5.0 durable approval & user-input wait records (T-1808).
        let approval = |event: Value| {
            json!({"payload_type": "runtime.session", "payload": {"kind": "approval", "event": event}}).to_string()
        };
        assert_eq!(
            log_status(&approval(json!({
                "kind": "requested",
                "presentation_phase": "human_pending",
                "tool_name": "bash",
                "approval_subject": {"kind": "shell_command", "raw_command": "touch perm_schema.txt"}
            }))),
            Some(RecordStatus::blocked(BlockedKind::Permission, Some("bash: touch perm_schema.txt".to_owned())))
        );
        // Non-human approval evaluation (e.g. approval judge) must not report Blocked.
        assert_eq!(
            log_status(&approval(json!({
                "kind": "requested",
                "presentation_phase": "judge_pending",
                "tool_name": "bash"
            }))),
            None
        );
        assert_eq!(
            log_status(&approval(json!({"kind": "decision_applied", "decision": "abort"}))),
            Some(RecordStatus::of(ProgramState::Working, None))
        );
        let wait_terminal = json!({
            "payload_type": "approval_wait.effect.terminal",
            "payload": {"kind": "approval_wait_effect", "record": {"kind": "terminal", "outcome": {"kind": "aborted"}}}
        });
        assert_eq!(log_status(&wait_terminal.to_string()), Some(RecordStatus::of(ProgramState::Working, None)));
        // `approval_wait.effect.started` follows `requested` 5ms later and must not overwrite detail.
        let wait_started = json!({
            "payload_type": "approval_wait.effect.started",
            "payload": {"kind": "approval_wait_effect", "record": {"kind": "started", "tool_name": "bash"}}
        });
        assert_eq!(log_status(&wait_started.to_string()), None);

        assert_eq!(
            log_status(&run(json!({
                "kind": "user_input_prompt_requested",
                "questions": [{"header": "Pick", "question": "Pick A or B"}]
            }))),
            Some(RecordStatus::blocked(BlockedKind::Question, Some("Pick A or B".to_owned())))
        );
        assert_eq!(
            log_status(&run(json!({"kind": "user_input_prompt_settled", "outcome": "interrupted"}))),
            Some(RecordStatus::of(ProgramState::Working, None))
        );

        assert_eq!(log_status("not json"), None);
        assert_eq!(log_status(""), None);
    }

    #[test]
    fn qm_muse_refusal() {
        use crate::Harness as _;
        let log = include_str!("../../tests/fixtures/records/quota/muse.jsonl");
        let read = crate::Muse.record_refusal(log).unwrap();
        assert_eq!(read.refused, crate::record::Refused::Usage);
        assert_eq!((read.at_ms, read.resets_at_ms), (Some(1_796_140_800_000), Some(1_796_148_000_000)));
        let rate = refusal(&log.replace("Subscription quota exhausted.", "Too many requests.")).unwrap();
        assert_eq!((rate.refused, rate.resets_at_ms), (crate::record::Refused::Rate, None));
        let credit = refusal(&log.replace("429", "402").replace("rate_limit_error", "billing_error")).unwrap();
        assert_eq!((credit.refused, credit.resets_at_ms), (crate::record::Refused::Credits, None));
        let started = run(json!({"kind":"started"}));
        assert_eq!(refusal(&format!("{log}\n{started}")), None);
        let answered = run(json!({"kind":"assistant_message_committed", "text":"Quota exhausted"}));
        assert_eq!(refusal(&format!("{log}\n{answered}")), None);
    }
}
