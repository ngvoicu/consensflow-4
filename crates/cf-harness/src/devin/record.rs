//! Devin's conversation export (`--export <launch>.devin-conversation.json`) and wire log
//! (`devin-wire.jsonl`) readers (`ARCH-13`, `ARCH-16`).

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::record::{
    iso_ms, one_line, refused_for, tool_call, Entry, RecordAt, RecordPlace, Refusal, TurnError, TurnFailure, Who,
};

/// What follows the launch folder's name in its export's.
pub(super) const EXPORT_AFTER: &str = ".devin-conversation.json";

/// Devin's wire log, in the launch folder: it is read only while the terminal runs.
pub(super) const WIRE_LOG: &str = "devin-wire.jsonl";

/// The variable Devin writes its wire log to the file of (ConsensFlow 3's way of learning the
/// session; still so on 3000.16.11).
pub(super) const WIRE_LOG_IN_ENV: &str = "CHISEL_PURE_ACP_WIRE_LOG";

/// Where Devin is told to export the conversation of the terminal whose launch folder is
/// `launch_dir`: beside the folder, which is made fresh at each start, so that what was said
/// is there to read until the next turn writes it again.
pub(super) fn export_beside(launch_dir: &Path) -> Option<PathBuf> {
    let name = launch_dir.file_name()?.to_string_lossy();
    Some(launch_dir.parent()?.join(format!("{name}{EXPORT_AFTER}")))
}

/// Where Devin keeps its conversation export for the terminal.
pub(super) fn at(place: &RecordPlace<'_>) -> Result<RecordAt, String> {
    place.launch_dir.and_then(export_beside).map(RecordAt::File).ok_or_else(|| {
        "Devin's record is the export it writes beside its terminal's launch folder, and no launch folder was named"
            .to_owned()
    })
}

/// The last session `text`, the end of Devin's wire log, names: `"sessionId": "<name>"`, a name
/// Devin gives (letters, digits, `-` and `_`).
pub(super) fn last_session(text: &str) -> Option<String> {
    const KEY: &str = "\"sessionId\"";
    let mut before = text.len();
    while let Some(at) = text[..before].rfind(KEY) {
        before = at;
        let rest = text[at + KEY.len()..].trim_start();
        let Some(rest) = rest.strip_prefix(':').map(str::trim_start).and_then(|rest| rest.strip_prefix('"')) else {
            continue;
        };
        let Some(end) = rest.find('"') else { continue };
        let name = &rest[..end];
        let plain = name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
        if !name.is_empty() && name.len() <= 200 && plain {
            return Some(name.to_owned());
        }
    }
    None
}

/// Devin's export, read whole: what it calls the conversation, and its steps.
pub(super) fn exported(text: &str) -> Result<(String, Vec<Value>), String> {
    let not_whole =
        |why: &str| format!("Devin's export could not be read whole ({why}): it is written again at each turn's end");
    let mut read: Value = serde_json::from_str(text).map_err(|error| not_whole(&error.to_string()))?;
    let name = read.get("session_id").and_then(Value::as_str).filter(|name| !name.is_empty()).map(str::to_owned);
    match (name, read.get_mut("steps").map(Value::take)) {
        (Some(name), Some(Value::Array(steps))) => Ok((name, steps)),
        _ => Err(not_whole("it names no session, or has no steps")),
    }
}

/// What a step of Devin's export says, in its order: the person's words; or the agent's
/// reasoning, its words, then each tool it called (its name and what was asked of it, never
/// what the tool gave back). Devin's own text (`system` steps) is left out.
fn step_entries(step: &Value, entries: &mut Vec<Entry>) {
    let at_ms = step.get("timestamp").and_then(Value::as_str).and_then(iso_ms);
    let text = |name: &str| step.get(name).and_then(Value::as_str).filter(|text| !text.trim().is_empty());
    let mut add = |who, text: &str| entries.push(Entry { who, text: text.to_owned(), at_ms });
    match step.get("source").and_then(Value::as_str) {
        Some("user") => {
            if let Some(said) = text("message") {
                add(Who::Person, said);
            }
        }
        Some("agent") => {
            if let Some(reasoning) = text("reasoning_content") {
                add(Who::Reasoning, reasoning);
            }
            if let Some(said) = text("message") {
                add(Who::Agent, said);
            }
            for call in step.get("tool_calls").and_then(Value::as_array).into_iter().flatten() {
                if let Some(name) = call.get("function_name").and_then(Value::as_str) {
                    add(Who::Tool, &tool_call(name, call.get("arguments")));
                }
            }
        }
        _ => {}
    }
}

pub(super) fn entries(text: &str) -> Vec<Entry> {
    let mut entries = Vec::new();
    if let Ok((_, steps)) = exported(text) {
        for step in &steps {
            step_entries(step, &mut entries);
        }
    }
    entries
}

/// Extracts a quota or credit refusal from the last turn of Devin's ATIF export (`ARCH-16`).
/// Returns `None` if a later agent step completed normally without error.
pub(super) fn refusal(text: &str) -> Option<Refusal> {
    failure(text).refusal
}

/// The error the last turn of Devin's export ended in, whatever it was, as [`refusal`] reads
/// it: a step's `error`, an `error` step's words, or a `system` step's that carries a status.
/// Devin's own text in its other `system` steps is no error.
pub(super) fn turn_error(text: &str) -> Option<TurnError> {
    failure(text).error
}

/// The refusal and the error the last turn of Devin's export ended in, in one walk.
fn failure(text: &str) -> TurnFailure {
    let mut last = TurnFailure::default();
    let Ok((_, steps)) = exported(text) else {
        return last;
    };
    for step in &steps {
        let source = step.get("source").and_then(Value::as_str);
        if source == Some("user") {
            last = TurnFailure::default();
            continue;
        }
        let at_ms = step.get("timestamp").and_then(Value::as_str).and_then(iso_ms);
        let error = step.get("error").filter(|error| !error.is_null());
        let error_str =
            error.and_then(|e| e.as_str().or_else(|| e.get("message").and_then(Value::as_str))).or_else(|| {
                (source == Some("system") || source == Some("error"))
                    .then(|| step.get("message").and_then(Value::as_str))
                    .flatten()
            });
        if let Some(words) = error_str.filter(|w| !w.trim().is_empty()) {
            let status = step
                .get("status_code")
                .or_else(|| error.and_then(|e| e.get("status")))
                .and_then(Value::as_u64)
                .and_then(|s| u16::try_from(s).ok());
            let code = error.and_then(|e| e.get("code")).and_then(Value::as_str);
            let refused = refused_for(status, code, words);
            // Devin's own text in a `system` step (its prompt, its reminders) is no error.
            if error.is_some() || source == Some("error") || status.is_some() || refused.is_some() {
                last.erred(words, at_ms);
            }
            if let Some(refused) = refused {
                last.refusal = Some(Refusal { refused, said: one_line(words), at_ms, resets_at_ms: None });
                continue;
            }
        }
        if source == Some("agent") && step.get("message").and_then(Value::as_str).is_some_and(|m| !m.trim().is_empty())
        {
            last = TurnFailure::default();
        }
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::Refused;
    use serde_json::json;

    #[test]
    fn refusal_reads_quota_and_credits_from_atif_export_and_clears_after_agent_reply() {
        let quota_export = json!({
            "session_id": "s-1",
            "steps": [
                {"source": "user", "message": "hello", "timestamp": "2026-12-03T10:00:00Z"},
                {"source": "system", "status_code": 429, "message": "Rate limit exceeded; try again later", "timestamp": "2026-12-03T10:00:05Z"}
            ]
        })
        .to_string();
        let r = refusal(&quota_export).expect("quota refusal detected");
        assert_eq!(r.refused, Refused::Quota);
        assert!(r.said.contains("Rate limit"));
        assert!(r.at_ms.is_some());

        let credits_export = json!({
            "session_id": "s-1",
            "steps": [
                {"source": "user", "message": "hello", "timestamp": "2026-12-03T10:00:00Z"},
                {"source": "agent", "error": {"status": 402, "code": "billing_error", "message": "Insufficient credits"}, "timestamp": "2026-12-03T10:00:06Z"}
            ]
        })
        .to_string();
        let r = refusal(&credits_export).expect("credits refusal detected");
        assert_eq!(r.refused, Refused::Credits);

        // A later successful agent reply clears the earlier refusal.
        let recovered = json!({
            "session_id": "s-1",
            "steps": [
                {"source": "user", "message": "hello", "timestamp": "2026-12-03T10:00:00Z"},
                {"source": "system", "status_code": 429, "message": "Rate limit exceeded", "timestamp": "2026-12-03T10:00:05Z"},
                {"source": "agent", "message": "All done.", "timestamp": "2026-12-03T10:00:10Z"}
            ]
        })
        .to_string();
        assert_eq!(refusal(&recovered), None);
        let parsed = entries(&recovered);
        assert_eq!(parsed.last().map(|e| (e.who, e.text.as_str())), Some((Who::Agent, "All done.")));
    }

    /// A step's error that is no refusal is the error the turn ended in, as it was said; a
    /// refusal is one too, and still that refusal; Devin's own text in a `system` step is none;
    /// an agent's reply or a new message of the person's clears it.
    #[test]
    fn any_error_of_a_step_is_the_turn_error_and_devins_own_system_text_is_none() {
        use crate::Harness as _;
        let export = |steps: Value| json!({"session_id": "s-1", "steps": steps}).to_string();
        let user = json!({"source": "user", "message": "hello", "timestamp": "2026-12-03T10:00:00Z"});
        let own = json!({"source": "system", "message": "(Devin's own reminder)", "timestamp": "2026-12-03T10:00:01Z"});
        let empty = json!({"source": "agent", "error": {"message": "Empty response from model\n token: abcd_1234_efgh_5678"}, "timestamp": "2026-12-03T10:00:06Z"});
        let read = crate::Devin.record_turn_error(&export(json!([user, own, empty]))).unwrap();
        assert_eq!(read.said, "Empty response from model token: abcd_1234_efgh_5678");
        assert_eq!(read.at_ms, iso_ms("2026-12-03T10:00:06Z"));
        assert_eq!(crate::Devin.record_refusal(&export(json!([user, own, empty]))), None);
        // Devin's own text alone, after the person's message: no error.
        assert_eq!(crate::Devin.record_turn_error(&export(json!([user, own]))), None);
        // A `system` step with a status, and an `error` step: each an error.
        let status = json!({"source": "system", "status_code": 500, "message": "Internal server error", "timestamp": "2026-12-03T10:00:05Z"});
        assert_eq!(
            crate::Devin.record_turn_error(&export(json!([user, status]))).map(|e| e.said),
            Some("Internal server error".to_owned())
        );
        let errored = json!({"source": "error", "message": "Connection reset", "timestamp": "2026-12-03T10:00:05Z"});
        assert!(crate::Devin.record_turn_error(&export(json!([user, errored]))).is_some());
        // A refusal is still that refusal, and the turn's error.
        let quota = json!({"source": "system", "status_code": 429, "message": "Rate limit exceeded", "timestamp": "2026-12-03T10:00:05Z"});
        assert_eq!(crate::Devin.record_refusal(&export(json!([user, quota]))).map(|r| r.refused), Some(Refused::Quota));
        assert!(crate::Devin.record_turn_error(&export(json!([user, quota]))).is_some());
        // Cleared by the agent's reply, and by the person's next message.
        let replied = json!({"source": "agent", "message": "All done.", "timestamp": "2026-12-03T10:00:10Z"});
        assert_eq!(crate::Devin.record_turn_error(&export(json!([user, empty, replied]))), None);
        assert_eq!(crate::Devin.record_turn_error(&export(json!([empty, user]))), None);
    }
}
