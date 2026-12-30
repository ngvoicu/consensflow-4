//! What `cf4 session-role --stop` answers agy's `Stop` hook, which agy runs as a turn ends
//! (`ITR-04`): that the turn goes on, once, where the model service answered it with an HTTP 404.
//! agy does not try a 404 again by itself, as it does a 5xx, a 429 or a lost connection, so one that
//! passes ended the turn until the person wrote "continue".
//!
//! agy goes on from where it was: the failed call is made again with the same conversation, so
//! no prompt is sent again and no command the turn ran is run again (agy 1.5.31, against a
//! local gateway).
//!
//! Not while a sub-agent or a command of the turn's is still at work (`fullyIdle`): agy goes on by
//! itself as that ends, and where it ended during the call made again, and that call failed too,
//! agy 1.5.31 stayed `working` and never reported the error.
//!
//! A successful turn can also leave background work running. In agy 1.6.5 the prompt is then
//! open for the board's next message, even while the terminal still reports `working`.

use serde_json::Value;

use crate::record::{refused_for, text_of};
use crate::session_role::EVENT_MOST;

/// The whole answer: agy reads it strictly, and any other lets the turn end.
const CONTINUE: &str = r#"{"decision":"continue"}"#;

/// How agy names a 404 of the model service itself: the name its answer gives, with the HTTP
/// status it came with.
const NOT_FOUND: &str = "NOT_FOUND (code 404): ";

/// Only the terminal's own agent can ask to continue or open the terminal's prompt.
fn root_stop(event: &[u8]) -> Option<Value> {
    if event.len() as u64 > EVENT_MOST {
        return None;
    }
    let event: Value = serde_json::from_slice(event).ok()?;
    let text = |key| text_of(Some(&event), key).filter(|text| !text.is_empty());
    if text("hookEventName") != Some("Stop") || text("conversationId")? != text("rootConversationId")? {
        return None;
    }
    Some(event)
}

/// What the hook prints for `event`: that the turn goes on, where the terminal's own agent ended
/// it on the model service's 404, with nothing of it still at work, and no hook has kept this turn
/// going yet. Nothing for anything else, or for an event that does not say all of it: the turn ends
/// as it did.
pub fn stop_answer(event: &[u8]) -> Option<&'static str> {
    let event = root_stop(event)?;
    let goes_on = text_of(Some(&event), "terminationReason") == Some("ERROR")
        && event.get("continuationActive") == Some(&Value::Bool(false))
        && event.get("fullyIdle") == Some(&Value::Bool(true))
        && text_of(Some(&event), "error").is_some_and(is_model_service_404);
    goes_on.then_some(CONTINUE)
}

/// A failed turn might fail again, spending the board's delivery attempts.
pub fn leaves_work_running(event: &[u8]) -> bool {
    let Some(event) = root_stop(event) else { return false };
    event.get("fullyIdle") == Some(&Value::Bool(false))
        && text_of(Some(&event), "terminationReason").is_some_and(|why| !why.is_empty() && why != "ERROR")
}

/// Whether `error`, as agy 1.5.31 words the one a turn ended in, is the model service's HTTP 404
/// and nothing else. On the person's Google account it comes with the connection's words before the
/// service's (`transport error (NotFound, HTTP 404): …: NOT_FOUND (code 404): …`, in agy's log of
/// 2026-12-14), through a gateway with the service's alone. Not a 404 of another name
/// (`PERMISSION_DENIED (code 404)`), one that is a page or empty, one that names another status
/// too, nor one that says the model is not there: trying again finds none, and its team member's
/// backup takes over.
fn is_model_service_404(error: &str) -> bool {
    let Some(words) = error.strip_prefix("generating and executing: ") else {
        return false;
    };
    let named = match words.strip_prefix("transport error (NotFound, HTTP 404): ") {
        Some(rest) => rest.contains(NOT_FOUND),
        None => words.starts_with(NOT_FOUND),
    };
    let no_other = words.split("(code ").skip(1).all(|status| status.starts_with("404)"));
    named && no_other && refused_for(Some(404), None, words).is_none()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// The error through a gateway, as agy 1.5.31 handed it to the hook (2026-12-15).
    const GATEWAY: &str = "generating and executing: NOT_FOUND (code 404): Requested entity was not found.";
    /// The error on the person's Google account, as agy's log has it (2026-12-14): what its hook
    /// is handed there was not seen.
    const ACCOUNT: &str = "generating and executing: transport error (NotFound, HTTP 404): Requested entity was not \
                           found.: NOT_FOUND (code 404): Requested entity was not found.";

    /// agy's event as a turn of the terminal's own agent ends on `error`, the keys agy 1.5.31 gives.
    fn event(error: &str) -> Value {
        json!({
            "artifactDirectoryPath": "/home/.gemini/antigravity-cli/brain/c-1", "continuationActive": false,
            "conversationId": "c-1", "cwd": "/work", "error": error, "executionNum": 0, "fullyIdle": true,
            "hookEventName": "Stop", "lastUserInput": "go on", "modelName": "gemini-3-flash-preview",
            "rootConversationId": "c-1", "terminationReason": "ERROR",
            "transcriptPath": "/home/.gemini/antigravity-cli/brain/c-1/t.jsonl", "workspacePaths": ["/work"],
        })
    }

    fn answer(event: &Value) -> Option<&'static str> {
        stop_answer(event.to_string().as_bytes())
    }

    #[test]
    fn only_its_own_turn_that_ended_well_with_work_running_leaves_the_prompt_open() {
        let ended = |changed: &[(&str, Value)]| {
            let mut event = event("");
            event["fullyIdle"] = json!(false);
            event["terminationReason"] = json!("NO_TOOL_CALL");
            for (key, value) in changed {
                event[*key] = value.clone();
            }
            leaves_work_running(event.to_string().as_bytes())
        };
        assert!(ended(&[]));
        for changed in [
            ("fullyIdle", json!(true)),
            ("fullyIdle", json!("false")),
            ("fullyIdle", Value::Null),
            ("conversationId", json!("child")),
            ("rootConversationId", Value::Null),
            ("terminationReason", json!("ERROR")),
            ("terminationReason", json!("")),
            ("terminationReason", Value::Null),
            ("hookEventName", json!("PostInvocation")),
        ] {
            assert!(!ended(std::slice::from_ref(&changed)), "{changed:?}");
        }
        assert!(!leaves_work_running(b"not json"));
    }

    #[test]
    fn a_turn_the_model_services_404_ended_goes_on_once() {
        for error in [GATEWAY, ACCOUNT] {
            let mut event = event(error);
            assert_eq!(answer(&event), Some(r#"{"decision":"continue"}"#), "{error}");
            // It ended so again, after a hook had it go on: agy reports the error.
            event["continuationActive"] = json!(true);
            event["executionNum"] = json!(1);
            assert_eq!(answer(&event), None, "{error}");
        }
    }

    #[test]
    fn a_sub_agents_turn_another_end_and_an_event_that_does_not_say_all_of_it_end_as_they_did() {
        let changed = [
            ("conversationId", json!("child")),
            ("conversationId", json!("")),
            ("rootConversationId", json!("")),
            ("terminationReason", json!("USER_CANCELED")),
            ("terminationReason", json!("NO_TOOL_CALL")),
            ("terminationReason", json!("MAX_INVOCATIONS")),
            ("continuationActive", json!("false")),
            ("fullyIdle", json!(false)),
            ("fullyIdle", json!("true")),
            ("hookEventName", json!("PostInvocation")),
            ("error", json!({ "code": 404 })),
        ];
        for (key, value) in changed {
            let mut event = event(GATEWAY);
            event[key] = value;
            assert_eq!(answer(&event), None, "{event}");
        }
        for key in [
            "conversationId",
            "rootConversationId",
            "terminationReason",
            "continuationActive",
            "fullyIdle",
            "hookEventName",
            "error",
        ] {
            for absent in [true, false] {
                let mut event = event(GATEWAY);
                if absent {
                    event.as_object_mut().unwrap().remove(key);
                } else {
                    event[key] = Value::Null;
                }
                assert_eq!(answer(&event), None, "{event}");
            }
        }
        let mut both_empty = event(GATEWAY);
        both_empty["conversationId"] = json!("");
        both_empty["rootConversationId"] = json!("");
        assert_eq!(answer(&both_empty), None);
        let mut oversized = event(GATEWAY);
        oversized["lastUserInput"] = json!("x".repeat(EVENT_MOST as usize));
        assert_eq!(answer(&oversized), None);
        for event in ["", "not json", "[]", "null", "{}", "{\"error\":"] {
            assert_eq!(stop_answer(event.as_bytes()), None, "{event}");
        }
    }

    /// The first group as agy 1.5.31 worded each answer of a local gateway; the second as its
    /// transcripts and log word the account's.
    #[test]
    fn any_error_but_the_model_services_own_404_ends_the_turn() {
        for words in [
            "INVALID_ARGUMENT (code 400): Bad thing 404",
            "UNAUTHENTICATED (code 401): Request had invalid authentication credentials.",
            "PERMISSION_DENIED (code 403): The caller does not have permission",
            "RESOURCE_EXHAUSTED (code 429): Resource has been exhausted (e.g. check quota).",
            "INTERNAL (code 500): Internal error encountered.",
            "PERMISSION_DENIED (code 404): The caller does not have permission",
            "NOT_FOUND (code 403): Requested entity was not found.",
            "NOT_FOUND (code 404): models/gemini-3-flash-preview is not found for API version v1beta",
            "request failed (code 404): HTML response \"Error 404 (Not Found)!!1\"",
            "request failed (code 404): {\"error\": {\"message\": \"nope\", \"code\": \"not_found\"}}",
            "request failed with empty body (code 404)",
            //
            "transport error (Unavailable, HTTP 503): No capacity available: UNAVAILABLE (code 503): No capacity",
            "transport error (PermissionDenied, HTTP 403): No access: PERMISSION_DENIED (code 403): No access",
            "transport error (NotFound, HTTP 404): No access: PERMISSION_DENIED (code 404): No access",
            "transport error (NotFound, HTTP 404): Requested entity was not found.",
            "transport error (NotFound, HTTP 404): models/x: NOT_FOUND (code 404): models/x",
            "Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 28h25m2s.",
            "stream reading error: read tcp: connection reset by peer",
            //
            "NOT_FOUND (code 404): Quota exceeded for this project.",
            "NOT_FOUND (code 404): Your prepaid balance is insufficient.",
            "NOT_FOUND (code 404): Rate limit reached.",
            "NOT_FOUND (code 404): upstream: UNAUTHENTICATED (code 401): sign in",
            "context canceled",
            "404",
            "",
        ] {
            let error = format!("generating and executing: {words}");
            assert_eq!(answer(&event(&error)), None, "{error}");
            assert_eq!(answer(&event(words)), None, "{words}");
        }
        // Not where agy made the model's answer: a tool's own 404, quoted, is none of the service's.
        for error in [
            "NOT_FOUND (code 404): Requested entity was not found.",
            "running a tool: generating and executing: NOT_FOUND (code 404): Requested entity was not found.",
            "The site said 404 Not Found",
        ] {
            assert_eq!(answer(&event(error)), None, "{error}");
        }
    }
}
