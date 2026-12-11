//! agy's record of a conversation: `transcript_full.jsonl` in the conversation's brain folder
//! (`~/.gemini/antigravity-cli/brain/<conversation>/.system_generated/logs/`), one JSON line a
//! step (`ARCH-16`):
//!
//! - `USER_INPUT`: the person's message, its words inside `<USER_REQUEST>…</USER_REQUEST>`,
//!   followed by metadata that is no one's words;
//! - `PLANNER_RESPONSE`: the model's step — `thinking` (`Who::Reasoning`), `content` (`Who::Agent`),
//!   `tool_calls` (`Who::Tool`), and `model` (`LastUsed`);
//! - `ERROR_MESSAGE`: the error a turn ended in (`TurnError`), and a provider's quota, credit or
//!   model refusal among them (`Refusal`), a spent quota's reset where it says it ("Individual
//!   quota reached. … Resets in 28h25m2s."); an ordinary interruption (e.g. Escape) is no refusal.
//!
//! A step the transcript says again as it goes on (by its `step_index`) is replaced by its latest
//! snapshot.

use std::collections::HashMap;

use serde_json::Value;

use crate::record::{
    iso_ms, lines, plain_name, text_of, tool_call, Draft, Entry, LastUsed, RecordAt, RecordPlace, Refusal, TurnError,
    TurnFailure, Who,
};

/// Where agy keeps the transcript of conversation `name`: in its data folder, the one
/// `ANTIGRAVITY_APP_DATA_DIR` names where set, else `.gemini/antigravity-cli` under the profile
/// folder on Windows, and under the home elsewhere.
pub(super) fn at(place: &RecordPlace<'_>, name: &str) -> Result<RecordAt, String> {
    plain_name("agy", name)?;
    let data = place
        .env
        .path("ANTIGRAVITY_APP_DATA_DIR")
        .unwrap_or_else(|| place.env.profile_or_home().join(".gemini").join("antigravity-cli"));
    Ok(RecordAt::File(data.join("brain").join(name).join(".system_generated/logs/transcript_full.jsonl")))
}

/// What a transcript says: person messages, agent reasoning, agent replies, and tool calls
/// (replacing earlier snapshots of the same `step_index`).
pub(super) fn entries(text: &str) -> Vec<Entry> {
    let mut ordered: Vec<Vec<Draft>> = Vec::new();
    let mut steps: HashMap<u64, usize> = HashMap::new();
    let mut max_step: Option<u64> = None;
    for (index, step) in lines(text).enumerate() {
        let step_index = step.get("step_index").and_then(Value::as_u64);
        if let Some(step_index) = step_index {
            if step_index == 0 && max_step.is_some_and(|max| max > 0) {
                steps.clear();
                max_step = None;
            }
            max_step = Some(max_step.map_or(step_index, |max| max.max(step_index)));
        }
        let at_ms = text_of(Some(&step), "created_at").and_then(iso_ms);
        let step_drafts = match text_of(Some(&step), "type") {
            Some("USER_INPUT") => {
                vec![Draft {
                    who: Some(Who::Person),
                    text: request(text_of(Some(&step), "content").unwrap_or_default()).to_owned(),
                    at_ms,
                }]
            }
            Some("PLANNER_RESPONSE") => {
                let mut out = Vec::new();
                if let Some(thinking) = text_of(Some(&step), "thinking").map(str::trim).filter(|s| !s.is_empty()) {
                    out.push(Draft { who: Some(Who::Reasoning), text: thinking.to_owned(), at_ms });
                }
                if let Some(content) = text_of(Some(&step), "content").map(str::trim).filter(|s| !s.is_empty()) {
                    out.push(Draft { who: Some(Who::Agent), text: content.to_owned(), at_ms });
                }
                for call in step.get("tool_calls").and_then(Value::as_array).into_iter().flatten() {
                    if let Some(name) = text_of(Some(call), "name") {
                        let args = call.get("args").or_else(|| call.get("arguments"));
                        out.push(Draft { who: Some(Who::Tool), text: tool_call(name, args), at_ms });
                    }
                }
                out
            }
            _ => continue,
        };
        let place = step_index.unwrap_or(u64::MAX - index as u64);
        match steps.get(&place) {
            Some(&at) => ordered[at] = step_drafts,
            None => {
                steps.insert(place, ordered.len());
                ordered.push(step_drafts);
            }
        }
    }
    crate::record::said(ordered.into_iter().flatten().collect())
}

/// The model `agy` last ran on in this transcript (`PLANNER_RESPONSE.model`).
pub(super) fn last_used(text: &str) -> Option<LastUsed> {
    let mut latest = None;
    for step in lines(text) {
        if text_of(Some(&step), "type") != Some("PLANNER_RESPONSE") {
            continue;
        }
        let Some(model) = text_of(Some(&step), "model").map(str::trim).filter(|m| !m.is_empty()) else {
            continue;
        };
        let at_ms = text_of(Some(&step), "created_at").and_then(iso_ms);
        latest = Some(LastUsed { model: model.to_owned(), effort: None, at_ms, by_harness: false });
    }
    latest
}

/// Extracts a quota or credit refusal from `ERROR_MESSAGE` steps in `agy`'s transcript (`ARCH-16`).
/// Cleared by any later `USER_INPUT` or successful `PLANNER_RESPONSE` with content or tool calls.
pub(super) fn refusal(text: &str) -> Option<Refusal> {
    failure(text).refusal
}

/// The error the transcript's last turn ended in, whatever it was, as [`refusal`] reads it:
/// the words of its last `ERROR_MESSAGE` step, cleared the same way.
pub(super) fn turn_error(text: &str) -> Option<TurnError> {
    failure(text).error
}

/// The refusal and the error the transcript's last turn ended in, in one walk. A refusal
/// stands over a later error of the same turn's that is none.
fn failure(text: &str) -> TurnFailure {
    let mut last = TurnFailure::default();
    for step in lines(text) {
        match text_of(Some(&step), "type") {
            Some("USER_INPUT") => last = TurnFailure::default(),
            Some("PLANNER_RESPONSE") => {
                let has_content = text_of(Some(&step), "content").is_some_and(|c| !c.trim().is_empty());
                let has_tools = step.get("tool_calls").and_then(Value::as_array).is_some_and(|t| !t.is_empty());
                if has_content || has_tools {
                    last = TurnFailure::default();
                }
            }
            Some("ERROR_MESSAGE") => {
                let words = text_of(Some(&step), "error")
                    .or_else(|| text_of(Some(&step), "content"))
                    .map(str::trim)
                    .filter(|w| !w.is_empty());
                if let Some(words) = words {
                    let at_ms = text_of(Some(&step), "created_at").and_then(iso_ms);
                    last.erred(words, at_ms);
                    let status = step
                        .get("status_code")
                        .or_else(|| step.get("status"))
                        .and_then(Value::as_u64)
                        .and_then(|s| u16::try_from(s).ok());
                    let code = text_of(Some(&step), "code");
                    // A spent quota's reset, where its words say it ("Resets in 28h25m2s"), is
                    // counted from when its step was written: no `agy usage` is asked of it.
                    if let Some(refusal) = Refusal::of(status, code, words, at_ms) {
                        last.refusal = Some(refusal);
                    }
                }
            }
            _ => {}
        }
    }
    last
}

/// The words of a person's message: what is inside `<USER_REQUEST>`, else the whole of it.
fn request(content: &str) -> &str {
    let inner = content.split_once("<USER_REQUEST>").map_or(content, |(_, rest)| rest);
    inner.split_once("</USER_REQUEST>").map_or(inner, |(words, _)| words).trim()
}
