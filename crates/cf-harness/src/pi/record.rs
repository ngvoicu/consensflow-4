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

use std::collections::HashSet;

use serde_json::Value;

use crate::record::{field, iso_ms, lines, plain_name, text_of, Draft, Entry, RecordAt, RecordPlace, Who, DEPTH};

/// Where Pi keeps the file of the session `name`: the file named `<time>_<name>.jsonl` under
/// its sessions folder.
pub(super) fn at(place: &RecordPlace<'_>, name: &str) -> Result<RecordAt, String> {
    plain_name("Pi", name)?;
    let sessions = place.pi_sessions.map_or_else(
        || place.home.join(".pi").join("agent").join("sessions"),
        std::path::Path::to_path_buf,
    );
    Ok(RecordAt::Under {
        dir: sessions,
        depth: DEPTH,
        path_ends_with: format!("_{name}.jsonl"),
    })
}

/// What a session file says.
pub(super) fn entries(text: &str) -> Vec<Entry> {
    let mut drafts = Vec::new();
    // Each step of the agent's among the drafts, by its line's id.
    let mut steps: Vec<(String, usize)> = Vec::new();
    // The steps Pi left out of the model's context.
    let mut omitted: HashSet<String> = HashSet::new();
    for line in lines(text) {
        let message = field(Some(&line), "message").filter(|message| !message.is_null());
        // The line's own time first, else its message's.
        let at_ms = [line.get("timestamp"), field(message, "timestamp")]
            .into_iter()
            .flatten()
            .find(|at| !at.is_null())
            .and_then(millis);
        match text_of(Some(&line), "type") {
            Some("message") => match text_of(message, "role") {
                Some("user") => drafts.push(Draft { who: Some(Who::Person), text: pi_text(field(message, "content")), at_ms }),
                Some("assistant") => {
                    drafts.push(Draft { who: Some(Who::Agent), text: pi_text(field(message, "content")), at_ms });
                    if let Some(id) = text_of(Some(&line), "id") {
                        steps.push((id.to_owned(), drafts.len() - 1));
                    }
                }
                _ => {}
            },
            Some("compaction") => {
                let summary = text_of(Some(&line), "summary").unwrap_or_default().to_owned();
                drafts.push(Draft { who: Some(Who::Summary), text: summary, at_ms });
            }
            Some("context_edit") if matches!(line.get("replacement"), None | Some(Value::Null)) => {
                if let Some(target) = text_of(Some(&line), "targetId") {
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

/// A line's time in milliseconds since the epoch: a timestamp's text, or a number of them.
fn millis(at: &Value) -> Option<u64> {
    match at {
        Value::String(text) => iso_ms(text),
        Value::Number(number) => number.as_u64(),
        _ => None,
    }
}

/// The text blocks of a message's content, a line each; none for content that is no list.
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

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::{json, Value};

    use super::*;
    use crate::record::Who;

    const FIXTURE: &str = include_str!("../../tests/fixtures/records/pi.jsonl");
    const PROMPT: &str = "Ultrathink: think hard about the order first. Then do these three things with your tools, one tool call each, in this order: 1) read the file notes.txt; 2) run the shell command `ls no-such-folder` (it fails, which is expected); 3) edit notes.txt so that the word red reads blue. Then reply with exactly one line: DONE.";

    fn said(entries: &[Entry]) -> Vec<(Who, &str, Option<u64>)> {
        entries.iter().map(|entry| (entry.who, entry.text.as_str(), entry.at_ms)).collect()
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
                (Who::Agent, "I'll start by reading notes.txt, then run the remaining steps in order.", Some(1_793_608_486_417)),
                (Who::Agent, "First step done \u{2014} file read. Now the second step.", Some(1_793_608_490_296)),
                (Who::Agent, "Second step done \u{2014} command failed as expected. Now the final edit.", Some(1_793_608_492_633)),
                (Who::Agent, "DONE", Some(1_793_608_495_195)),
            ]
        );
    }

    #[test]
    fn a_session_cut_in_the_prompts_line_is_read_from_the_next_line() {
        let cut = &FIXTURE[FIXTURE.find(PROMPT).unwrap() + 3..];
        let read = entries(cut);
        assert_eq!(read.len(), 4);
        assert!(read.iter().all(|entry| entry.who == Who::Agent));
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
        assert_eq!(
            said(&entries(&text(&lines))),
            [(Who::Summary, "What was done so far.", Some(1_793_606_409_000))]
        );
    }

    #[test]
    fn a_step_pi_left_out_of_the_models_context_is_left_out() {
        let step = |id: &str, words: &str| {
            json!({"type": "message", "id": id, "message": {"role": "assistant", "stopReason": "error", "content": [{"type": "text", "text": words}]}})
        };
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

    fn place<'a>(home: &'a Path, sessions: Option<&'a Path>) -> RecordPlace<'a> {
        RecordPlace {
            home,
            claude_config: None,
            codex_home: None,
            pi_sessions: sessions,
            data_home: None,
            cwd: Path::new("/made/up/project"),
        }
    }

    #[test]
    fn the_session_file_is_named_for_its_session_under_the_sessions_folder() {
        let name = "0d6f4f3e-1111-4222-8333-444455556666";
        let under = |dir: PathBuf| RecordAt::Under {
            dir,
            depth: crate::record::DEPTH,
            path_ends_with: format!("_{name}.jsonl"),
        };
        let home = Path::new("/made/up/home");
        let default = home.join(".pi").join("agent").join("sessions");
        assert_eq!(at(&place(home, None), name), Ok(under(default)));
        let sessions = Path::new("/made/up/sessions");
        assert_eq!(at(&place(home, Some(sessions)), name), Ok(under(sessions.to_path_buf())));
        assert!(at(&place(home, None), "a/b").is_err());
    }
}
