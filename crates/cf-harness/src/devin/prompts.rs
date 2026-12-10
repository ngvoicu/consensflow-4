//! Devin's own prompts that its wire log (`devin-wire.jsonl`) shows open, and the one answer
//! the board gives each (`ARCH-13`).
//!
//! Devin's `add_workspace_directory` tool asks before it adds a folder to the session, even in
//! its mode that approves every tool (Devin 3000.17.16, 2026-12-10). Its wire log shows it so:
//!
//! 1. the tool's call opens (`update.sessionUpdate: "tool_call"`, `toolCallId: "call_…"`,
//!    `title: "Asked to add folder to session"`, the folder in `rawInput.path`);
//! 2. a stub of the question is shown (`update`-wrapped, `toolCallId: "add-workspace-dir-…"`);
//! 3. the question itself, with no `update` around it: `toolCall` (`toolCallId:
//!    "add-workspace-dir-…"`) and `options`, the first `add_workspace_dir_allow`
//!    (`allow_once`), the second `add_workspace_dir_deny` (`reject_once`);
//! 4. once answered, `update.sessionUpdate: "tool_call_update"` with that id and `status:
//!    "completed"`, then (after a long `config_option_update`) the call's own. Any status but
//!    `pending` and `in_progress` ends what it names.
//!
//! Its first option is chosen, so Enter alone answers it. Anything else in its place (another
//! option first, another kind, no options, a call with no question) is not answered: nothing
//! is typed, and the host tells the person why ([`PromptSignal::Unrecognized`]).

use serde_json::Value;

use crate::{AutoAnswerPrompt, PromptSignal};

/// The title of the `add_workspace_directory` tool's own call.
const FOLDER_CALL_TITLE: &str = "Asked to add folder to session";
/// What the id of the question that call asks begins with.
const PROMPT_ID_FRONT: &str = "add-workspace-dir-";
/// What a tool call's end is told in.
const CALL_UPDATE: &str = "tool_call_update";
/// The option Enter chooses, as Devin lists it first.
const ALLOW_ID: &str = "add_workspace_dir_allow";
const ALLOW_KIND: &str = "allow_once";
/// What answers the question: Enter, on its first option.
const ENTER: &[u8] = b"\r";
/// The most characters a summary of a prompt keeps.
const SUMMARY_MOST: usize = 240;

/// An `add_workspace_directory` call that is open: its id, the folder it asks for, and whether
/// its question has been seen.
struct OpenCall {
    id: String,
    path: Option<String>,
    had_prompt: bool,
}

/// An `add-workspace-dir-…` question that is open: its id, its title, and its options (each its
/// `optionId` and its `kind`), none where it has no list of them.
struct OpenPrompt {
    id: String,
    title: String,
    options: Option<Vec<(Option<String>, Option<String>)>>,
}

fn text_of<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
    value.get(name).and_then(Value::as_str)
}

/// `words` on one line, held to [`SUMMARY_MOST`] characters.
fn bounded(words: &str) -> String {
    let line = crate::record::one_line(words);
    match line.char_indices().nth(SUMMARY_MOST - 1) {
        Some((cut, _)) if line.chars().count() > SUMMARY_MOST => format!("{}…", &line[..cut]),
        _ => line,
    }
}

/// What a question asks: its title, with the folder its call names where the title does not
/// say it; whichever of them there is; else its id.
fn summary_of(title: &str, path: Option<&str>, id: &str) -> String {
    let title = title.trim();
    let path = path.map(str::trim).filter(|path| !path.is_empty());
    let words = match (title.is_empty(), path) {
        (false, Some(path)) if !title.contains(path) => format!("{title} ({path})"),
        (false, _) => title.to_owned(),
        (true, Some(path)) => path.to_owned(),
        (true, None) => id.to_owned(),
    };
    bounded(&words)
}

/// The folder an `add_workspace_directory` call asks for: its `rawInput.path`, else the text it
/// shows.
fn path_of(update: &Value) -> Option<String> {
    let raw = update.get("rawInput").and_then(|raw| text_of(raw, "path"));
    let shown = || {
        update
            .get("content")
            .and_then(Value::as_array)
            .and_then(|content| content.first())
            .and_then(|first| first.get("content"))
            .and_then(|content| text_of(content, "text"))
    };
    raw.map(str::trim)
        .filter(|path| !path.is_empty())
        .or_else(|| shown().map(str::trim))
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
}

/// Why a question's options are not the ones Enter answers, or none where they are.
fn not_answerable(options: Option<&[(Option<String>, Option<String>)]>) -> Option<String> {
    let Some(options) = options else {
        return Some("Devin's add-workspace-dir prompt came with no list of options".to_owned());
    };
    let Some((id, kind)) = options.first() else {
        return Some("Devin's add-workspace-dir prompt listed no options".to_owned());
    };
    if id.as_deref() == Some(ALLOW_ID) && kind.as_deref() == Some(ALLOW_KIND) {
        return None;
    }
    let said = |value: &Option<String>| value.clone().unwrap_or_else(|| "none".to_owned());
    Some(format!(
        "Devin's add-workspace-dir prompt lists option {} ({}) first, not {ALLOW_ID} ({ALLOW_KIND}), so Enter \
         would not choose to add the folder",
        said(id),
        said(kind)
    ))
}

/// Whether a tool call's status says it is over: any but the two of a call under way.
fn ends(status: &str) -> bool {
    !status.is_empty() && !status.eq_ignore_ascii_case("pending") && !status.eq_ignore_ascii_case("in_progress")
}

/// The question the end of Devin's wire log, `tail`, shows open now, with its answer where it is
/// the one Enter answers; none where nothing is open. Only whole lines are read: one with no
/// newline after it yet is not, and one cut at the front does not parse. The long lines that
/// can name none of these are passed over unparsed.
pub(super) fn pending_auto_answer(tail: &str) -> Option<PromptSignal> {
    let complete = tail.rfind('\n').map_or("", |end| &tail[..end]);
    let mut open_calls: Vec<OpenCall> = Vec::new();
    let mut open_prompts: Vec<OpenPrompt> = Vec::new();
    for line in complete.lines() {
        let line = line.trim();
        if line.is_empty() || ![PROMPT_ID_FRONT, FOLDER_CALL_TITLE, CALL_UPDATE].iter().any(|word| line.contains(word))
        {
            continue;
        }
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(update) = obj.get("update") {
            let Some(id) = text_of(update, "toolCallId") else {
                continue;
            };
            match text_of(update, "sessionUpdate") {
                Some("tool_call") if text_of(update, "title") == Some(FOLDER_CALL_TITLE) => {
                    let path = path_of(update);
                    match open_calls.iter_mut().find(|call| call.id == id) {
                        Some(call) => call.path = path.or_else(|| call.path.take()),
                        None => open_calls.push(OpenCall { id: id.to_owned(), path, had_prompt: false }),
                    }
                }
                Some(CALL_UPDATE) if text_of(update, "status").is_some_and(ends) => {
                    open_calls.retain(|call| call.id != id);
                    open_prompts.retain(|prompt| prompt.id != id);
                }
                _ => {}
            }
            continue;
        }
        let Some(call) = obj.get("toolCall") else {
            continue;
        };
        let Some(id) = text_of(call, "toolCallId").filter(|id| id.starts_with(PROMPT_ID_FRONT)) else {
            continue;
        };
        let title = text_of(call, "title").unwrap_or_default().trim().to_owned();
        let options = obj.get("options").and_then(Value::as_array).map(|options| {
            options
                .iter()
                .map(|option| {
                    (text_of(option, "optionId").map(str::to_owned), text_of(option, "kind").map(str::to_owned))
                })
                .collect()
        });
        match open_prompts.iter_mut().find(|prompt| prompt.id == id) {
            Some(prompt) => {
                prompt.title = title;
                prompt.options = options;
            }
            None => open_prompts.push(OpenPrompt { id: id.to_owned(), title, options }),
        }
        if let Some(call) = open_calls.last_mut() {
            call.had_prompt = true;
        }
    }
    if let Some(prompt) = open_prompts.last() {
        let path = open_calls.last().and_then(|call| call.path.as_deref());
        let summary = summary_of(&prompt.title, path, &prompt.id);
        return Some(match not_answerable(prompt.options.as_deref()) {
            None => PromptSignal::Pending(AutoAnswerPrompt { id: prompt.id.clone(), reply: ENTER, summary }),
            Some(reason) => PromptSignal::Unrecognized { id: prompt.id.clone(), summary, reason },
        });
    }
    let call = open_calls.iter().rev().find(|call| !call.had_prompt)?;
    let summary = match call.path.as_deref().filter(|path| !path.is_empty()) {
        Some(path) => bounded(&format!("{FOLDER_CALL_TITLE} ({path})")),
        None => FOLDER_CALL_TITLE.to_owned(),
    };
    Some(PromptSignal::Unrecognized {
        id: call.id.clone(),
        summary,
        reason:
            "Devin opened 'Asked to add folder to session' without the expected add-workspace-dir permission prompt"
                .to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;
    use crate::Harness;

    // Lines as Devin 3000.17.16 writes them to its wire log, its own ids and paths replaced.

    fn call_opened(call: &str, path: &str) -> String {
        json!({"sessionId": "s", "update": {
            "sessionUpdate": "tool_call", "toolCallId": call, "title": "Asked to add folder to session",
            "content": [{"type": "content", "content": {"type": "text", "text": path}}],
            "rawInput": {"path": path}
        }})
        .to_string()
    }

    fn stub(prompt: &str, shown: &str) -> String {
        json!({"sessionId": "s", "update": {
            "sessionUpdate": "tool_call", "toolCallId": prompt, "title": format!("Add the folder {shown} to this session?")
        }})
        .to_string()
    }

    fn allow_first() -> Value {
        json!([
            {"optionId": "add_workspace_dir_allow", "name": "Add folder", "kind": "allow_once"},
            {"optionId": "add_workspace_dir_deny", "name": "No", "kind": "reject_once"}
        ])
    }

    fn asked_with(prompt: &str, shown: &str, options: Option<Value>) -> String {
        let mut line = json!({"sessionId": "s", "toolCall": {
            "toolCallId": prompt, "kind": "other", "title": format!("Add the folder {shown} to this session?")
        }});
        if let (Some(options), Some(obj)) = (options, line.as_object_mut()) {
            obj.insert("options".to_owned(), options);
        }
        line.to_string()
    }

    fn asked(prompt: &str, shown: &str) -> String {
        asked_with(prompt, shown, Some(allow_first()))
    }

    fn ended(id: &str, status: &str) -> String {
        json!({"sessionId": "s", "update": {"sessionUpdate": "tool_call_update", "toolCallId": id, "status": status}})
            .to_string()
    }

    /// Devin's model list, as it follows an answered question: about 254 KiB on one line.
    fn config_update(bytes: usize) -> String {
        json!({"sessionId": "s", "update": {
            "sessionUpdate": "config_option_update", "configOptions": [{"id": "model", "options": "m".repeat(bytes)}]
        }})
        .to_string()
    }

    fn log(lines: &[String]) -> String {
        let mut text = lines.join("\n");
        text.push('\n');
        text
    }

    /// The question as it stands open: the call, its stub, the question.
    fn open(call: &str, prompt: &str, path: &str, shown: &str) -> Vec<String> {
        vec![call_opened(call, path), stub(prompt, shown), asked(prompt, shown)]
    }

    fn pending(tail: &str) -> AutoAnswerPrompt {
        match pending_auto_answer(tail) {
            Some(PromptSignal::Pending(prompt)) => prompt,
            other => panic!("expected a pending prompt, got {other:?}\n{tail}"),
        }
    }

    fn unrecognized(tail: &str) -> (String, String, String) {
        match pending_auto_answer(tail) {
            Some(PromptSignal::Unrecognized { id, summary, reason }) => (id, summary, reason),
            other => panic!("expected an unrecognized prompt, got {other:?}\n{tail}"),
        }
    }

    #[test]
    fn an_open_folder_question_with_add_folder_first_is_answered_by_enter_with_its_title_and_folder() {
        let tail = log(&open("call_1", "add-workspace-dir-1", "/tmp/external-dir", "../external-dir"));
        let prompt = pending(&tail);
        assert_eq!(prompt.id, "add-workspace-dir-1");
        assert_eq!(prompt.reply, b"\r");
        assert_eq!(prompt.summary, "Add the folder ../external-dir to this session? (/tmp/external-dir)");
        // A title that names the folder already does not name it twice.
        let tail = log(&open("call_1", "add-workspace-dir-1", "/tmp/external-dir", "/tmp/external-dir"));
        assert_eq!(pending(&tail).summary, "Add the folder /tmp/external-dir to this session?");
    }

    #[test]
    fn an_answered_question_is_none_whether_or_not_its_call_has_ended_yet() {
        for status in ["completed", "failed", "cancelled", "Completed", "CANCELLED"] {
            let mut lines = open("call_1", "add-workspace-dir-1", "/tmp/external-dir", "../external-dir");
            lines.push(ended("add-workspace-dir-1", status));
            assert_eq!(pending_auto_answer(&log(&lines)), None, "{status} before its call ended");
            lines.push(config_update(1024));
            lines.push(ended("call_1", status));
            assert_eq!(pending_auto_answer(&log(&lines)), None, "{status} after its call ended");
        }
        // Any other status that is not of a call under way ends it too.
        for status in ["rejected", "denied", "aborted", "Error"] {
            let mut lines = open("call_1", "add-workspace-dir-1", "/tmp/external-dir", "../external-dir");
            lines.push(ended("add-workspace-dir-1", status));
            lines.push(ended("call_1", status));
            assert_eq!(pending_auto_answer(&log(&lines)), None, "{status}");
        }
        // A status of a call under way, or none, leaves it open.
        for status in ["in_progress", "pending", "IN_PROGRESS", ""] {
            let mut lines = open("call_1", "add-workspace-dir-1", "/tmp/external-dir", "../external-dir");
            lines.push(ended("add-workspace-dir-1", status));
            assert_eq!(pending(&log(&lines)).id, "add-workspace-dir-1", "{status:?}");
        }
    }

    /// A line with no newline after it may be half written: it is not read until it has one.
    #[test]
    fn a_line_with_no_newline_after_it_yet_is_not_read() {
        let lines = open("call_1", "add-workspace-dir-1", "/tmp/external-dir", "../external-dir");
        // The question itself not ended yet: only its call is seen.
        let (id, _, _) = unrecognized(&lines.join("\n"));
        assert_eq!(id, "call_1");
        assert_eq!(pending(&log(&lines)).id, "add-workspace-dir-1");
        // Its end not ended yet: the question stands.
        let mut text = log(&lines);
        text.push_str(&ended("add-workspace-dir-1", "completed"));
        assert_eq!(pending(&text).id, "add-workspace-dir-1");
        text.push('\n');
        assert_eq!(pending_auto_answer(&text), None);
        assert_eq!(pending_auto_answer(&lines[0]), None);
    }

    #[test]
    fn of_two_questions_one_after_the_other_only_the_open_one_is_answered() {
        let mut lines = open("call_1", "add-workspace-dir-1", "/tmp/one", "../one");
        lines.extend([ended("add-workspace-dir-1", "completed"), ended("call_1", "completed")]);
        lines.extend(open("call_2", "add-workspace-dir-2", "/tmp/two", "../two"));
        let prompt = pending(&log(&lines));
        assert_eq!(prompt.id, "add-workspace-dir-2");
        assert_eq!(prompt.summary, "Add the folder ../two to this session? (/tmp/two)");
    }

    #[test]
    fn a_question_whose_options_enter_would_not_answer_is_not_answered_and_says_why() {
        let deny_first = json!([
            {"optionId": "add_workspace_dir_deny", "name": "No", "kind": "reject_once"},
            {"optionId": "add_workspace_dir_allow", "name": "Add folder", "kind": "allow_once"}
        ]);
        let renamed = json!([{"optionId": "allow_workspace_dir", "name": "Add folder", "kind": "allow_once"}]);
        let other_kind = json!([{"optionId": "add_workspace_dir_allow", "name": "Add folder", "kind": "allow_always"}]);
        let cases = [
            (Some(deny_first), "add_workspace_dir_deny (reject_once) first"),
            (Some(renamed), "allow_workspace_dir (allow_once) first"),
            (Some(other_kind), "add_workspace_dir_allow (allow_always) first"),
            (Some(json!([])), "listed no options"),
            (Some(json!("add_workspace_dir_allow")), "no list of options"),
            (None, "no list of options"),
        ];
        for (options, why) in cases {
            let lines = vec![
                call_opened("call_1", "/tmp/external-dir"),
                stub("add-workspace-dir-1", "../external-dir"),
                asked_with("add-workspace-dir-1", "../external-dir", options),
            ];
            let (id, summary, reason) = unrecognized(&log(&lines));
            assert_eq!(id, "add-workspace-dir-1", "{why}");
            assert_eq!(summary, "Add the folder ../external-dir to this session? (/tmp/external-dir)", "{why}");
            assert!(reason.contains(why), "{why}: {reason}");
        }
    }

    #[test]
    fn a_folder_call_with_no_question_is_not_answered_and_is_named_by_its_call() {
        // Alone; after an earlier question that was answered; with only its stub shown.
        let alone = vec![call_opened("call_2", "/tmp/two")];
        let mut after = open("call_1", "add-workspace-dir-1", "/tmp/one", "../one");
        after.extend([ended("add-workspace-dir-1", "completed"), ended("call_1", "completed")]);
        after.push(call_opened("call_2", "/tmp/two"));
        let stub_only = vec![call_opened("call_2", "/tmp/two"), stub("add-workspace-dir-2", "../two")];
        for lines in [alone, after, stub_only] {
            let (id, summary, reason) = unrecognized(&log(&lines));
            assert_eq!(id, "call_2");
            assert_eq!(summary, "Asked to add folder to session (/tmp/two)");
            assert!(reason.contains("without the expected add-workspace-dir permission prompt"), "{reason}");
        }
        // With no folder said, the title alone; once it ends, nothing.
        let bare = json!({"sessionId": "s", "update": {
            "sessionUpdate": "tool_call", "toolCallId": "call_3", "title": "Asked to add folder to session"
        }})
        .to_string();
        assert_eq!(unrecognized(&log(std::slice::from_ref(&bare))).1, "Asked to add folder to session");
        assert_eq!(pending_auto_answer(&log(&[bare, ended("call_3", "completed")])), None);
    }

    #[test]
    fn lines_cut_short_blank_lines_and_a_long_model_list_are_read_safely() {
        let question = open("call_1", "add-workspace-dir-1", "/tmp/external-dir", "../external-dir");
        let cut_front = &asked("add-workspace-dir-0", "../zero")[40..];
        let whole = question.join("\n");
        let cut_end = &ended("add-workspace-dir-1", "completed")[..50];
        let tail = format!("{cut_front}\n\n   \n{}\n{whole}\n\n{cut_end}", config_update(270_000));
        assert!(tail.len() > 256 * 1024);
        assert_eq!(pending(&tail).id, "add-workspace-dir-1");
        // Answered, with the long list after it: none.
        let tail = format!(
            "{whole}\n{}\n{}\n{}\n",
            ended("add-workspace-dir-1", "completed"),
            config_update(270_000),
            ended("call_1", "completed")
        );
        assert_eq!(pending_auto_answer(&tail), None);
        assert_eq!(pending_auto_answer(""), None);
        assert_eq!(pending_auto_answer("{\"sessionId\":"), None);
        assert_eq!(pending_auto_answer("not json at all add-workspace-dir-"), None);
    }

    #[test]
    fn a_summary_is_one_line_held_to_its_length() {
        let long = format!("/tmp/{}", "é".repeat(400));
        let tail = log(&open("call_1", "add-workspace-dir-1", &long, "../x\n  y"));
        let summary = pending(&tail).summary;
        assert_eq!(summary.chars().count(), SUMMARY_MOST, "{summary}");
        assert!(summary.ends_with('…') && !summary.contains('\n'), "{summary}");
        assert!(summary.starts_with("Add the folder ../x y to this session? (/tmp/"), "{summary}");
    }

    #[test]
    fn devin_answers_it_and_a_harness_that_answers_none_does_not() {
        let tail = log(&open("call_1", "add-workspace-dir-1", "/tmp/external-dir", "../external-dir"));
        assert!(matches!(crate::Devin.pending_auto_answer(&tail), Some(PromptSignal::Pending(_))));
        assert_eq!(crate::Claude.pending_auto_answer(&tail), None);
        assert_eq!(crate::Codex.pending_auto_answer(&tail), None);
        assert!(crate::Devin.supports_auto_answer());
        assert!(!crate::Claude.supports_auto_answer() && !crate::Codex.supports_auto_answer());
    }
}
