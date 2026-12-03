//! agy's record of a conversation: `transcript_full.jsonl` in the conversation's brain folder
//! (`~/.gemini/antigravity-cli/brain/<conversation>/.system_generated/logs/`), one JSON line a
//! step, as ConsensFlow 3 reads it (`cf-harness/src/agy/record.rs` there; agy 1.5.13):
//!
//! - `USER_INPUT`: the person's message, its words inside `<USER_REQUEST>…</USER_REQUEST>`,
//!   followed by metadata (the local time, a setting changed) that is no one's words;
//! - `PLANNER_RESPONSE`: the model's step, `content` its words (beside the calls it makes, in
//!   `tool_calls`, which are not told), `thinking` its thinking (not told);
//! - any other step: a tool's result, or one of agy's own errors (an Escape writes "The stream
//!   was interrupted"): no one's words.
//!
//! A step the transcript says again as it goes on (by its `step_index`) is the one step, as it
//! was said last. ConsensFlow 4 opens agy on no prompt of its own, so the record holds every
//! exchange from the first.

use std::collections::HashMap;

use crate::record::{iso_ms, lines, plain_name, text_of, Draft, Entry, RecordAt, RecordPlace, Who};

/// Where agy keeps the transcript of conversation `name`: under the profile folder on Windows,
/// else under the home.
pub(super) fn at(place: &RecordPlace<'_>, name: &str) -> Result<RecordAt, String> {
    plain_name("agy", name)?;
    Ok(RecordAt::File(
        place
            .profile
            .unwrap_or(place.home)
            .join(".gemini/antigravity-cli/brain")
            .join(name)
            .join(".system_generated/logs/transcript_full.jsonl"),
    ))
}

/// What a transcript says.
pub(super) fn entries(text: &str) -> Vec<Entry> {
    let mut drafts: Vec<Draft> = Vec::new();
    let mut steps: HashMap<u64, usize> = HashMap::new();
    for (index, step) in lines(text).enumerate() {
        let said = match text_of(Some(&step), "type") {
            Some("USER_INPUT") => (Who::Person, request(text_of(Some(&step), "content").unwrap_or_default())),
            Some("PLANNER_RESPONSE") => (Who::Agent, text_of(Some(&step), "content").unwrap_or_default().trim()),
            _ => continue,
        };
        let draft = Draft {
            who: Some(said.0),
            text: said.1.to_owned(),
            at_ms: text_of(Some(&step), "created_at").and_then(iso_ms),
        };
        let place = step.get("step_index").and_then(serde_json::Value::as_u64).unwrap_or(u64::MAX - index as u64);
        match steps.get(&place) {
            Some(&at) => drafts[at] = draft,
            None => {
                steps.insert(place, drafts.len());
                drafts.push(draft);
            }
        }
    }
    crate::record::said(drafts)
}

/// The words of a person's message: what is inside `<USER_REQUEST>`, else the whole of it.
fn request(content: &str) -> &str {
    let inner = content.split_once("<USER_REQUEST>").map_or(content, |(_, rest)| rest);
    inner.split_once("</USER_REQUEST>").map_or(inner, |(words, _)| words).trim()
}
