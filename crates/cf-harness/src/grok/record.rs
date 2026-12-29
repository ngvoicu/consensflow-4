//! Grok's agent transcript contains user queries, assistant text and tool calls.
//! It has no model, tool results or reliable record of a turn's failure.

use std::collections::HashSet;

use crate::record::{iso_ms, lines, plain_name, tool_call, Entry, RecordAt, RecordPlace, Who};

pub(super) fn at(place: &RecordPlace<'_>, name: &str) -> Result<RecordAt, String> {
    plain_name("Grok Build", name)?;
    Ok(RecordAt::Under {
        dir: super::home(&place.env).join("agent-host/projects"),
        depth: 3,
        path_ends_with: format!("/agent-transcripts/{name}/{name}.jsonl"),
    })
}

pub(super) fn entries(text: &str) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut queries = HashSet::new();
    for line in lines(text) {
        let Some(blocks) = line["message"]["content"].as_array() else { continue };
        for block in blocks {
            let text = block["text"].as_str().unwrap_or_default();
            match (line["role"].as_str(), block["type"].as_str()) {
                (Some("user"), Some("text")) => {
                    let Some((before, query)) = text.split_once("<user_query>") else { continue };
                    let Some((query, _)) = query.rsplit_once("</user_query>") else { continue };
                    let stamp = before
                        .split_once("<timestamp>")
                        .and_then(|(_, rest)| rest.split_once("</timestamp>"))
                        .map(|(stamp, _)| stamp.trim());
                    let query = without_blocks(query, "<cf4-board>", "</cf4-board>");
                    let query = without_blocks(&query, "<available_subagent_types>", "</available_subagent_types>");
                    // Compaction writes earlier queries again with the original timestamp.
                    if !query.is_empty() && queries.insert((stamp.map(str::to_owned), query.clone())) {
                        entries.push(Entry { who: Who::Person, text: query, at_ms: stamp.and_then(timestamp) });
                    }
                }
                (Some("assistant"), Some("text")) if !text.trim().is_empty() => {
                    entries.push(Entry { who: Who::Agent, text: text.to_owned(), at_ms: None });
                }
                (Some("assistant"), Some("tool_use")) => {
                    let name = block["name"].as_str().unwrap_or("a tool");
                    entries.push(Entry { who: Who::Tool, text: tool_call(name, block.get("input")), at_ms: None });
                }
                _ => {}
            }
        }
    }
    entries
}

// Grok stores Stop hook answers as user queries. Keep any actual user words
// surrounding those blocks. An unfinished block is never attributed to the user.
fn without_blocks(mut query: &str, open: &str, close: &str) -> String {
    let query_trimmed = query.trim();
    if query_trimmed.starts_with(open) && query_trimmed.ends_with(close) {
        return String::new();
    }
    let mut text = String::new();
    while let Some((before, rest)) = query.split_once(open) {
        text.push_str(before);
        query = rest.split_once(close).map_or("", |(_, after)| after);
    }
    text.push_str(query);
    text.trim().to_owned()
}

// Grok 2.0.25 writes "Tuesday, Dec 29, 2026, 4:09 PM (UTC+2)".
fn timestamp(text: &str) -> Option<u64> {
    if let Some(at) = iso_ms(text) {
        return Some(at);
    }
    let (_, date) = text.split_once(", ")?;
    let fields = date.split_whitespace().collect::<Vec<_>>();
    let [month, day, year, time, period, zone] = fields.as_slice() else { return None };
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
        .iter()
        .position(|name| name == month)?
        + 1;
    let day = day.strip_suffix(',')?.parse::<u8>().ok()?;
    let year = year.strip_suffix(',')?;
    let (hour, minute) = time.split_once(':')?;
    let hour = match (hour.parse::<u8>().ok()?, *period) {
        (h @ 1..=12, "AM") => h % 12,
        (h @ 1..=12, "PM") => h % 12 + 12,
        _ => return None,
    };
    let zone = zone.strip_prefix("(UTC")?.strip_suffix(')')?;
    let offset = if zone.is_empty() {
        "Z".to_owned()
    } else {
        let sign = zone.chars().next().filter(|c| matches!(c, '+' | '-'))?;
        let hours = &zone[1..];
        let (hours, minutes) = hours.split_once(':').unwrap_or((hours, "00"));
        format!("{sign}{:02}:{minutes}", hours.parse::<u8>().ok()?)
    };
    iso_ms(&format!("{year}-{month:02}-{day:02}T{hour:02}:{minute}{offset}"))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::{Grok, Harness, HostEnv};

    #[test]
    fn grok_home_and_the_exact_transcript_name_identify_a_record() {
        let lookup = |key: &str| (key == "GROK_HOME").then(|| "/custom".into());
        let place = RecordPlace {
            env: HostEnv::new(Path::new("/user"), &lookup),
            cwd: Path::new("/elsewhere"),
            launch_dir: None,
        };
        assert_eq!(
            Grok.record_at(&place, "abc").unwrap(),
            RecordAt::Under {
                dir: "/custom/agent-host/projects".into(),
                depth: 3,
                path_ends_with: "/agent-transcripts/abc/abc.jsonl".to_owned()
            }
        );
        for name in ["", "..", "a/b", r"a\b"] {
            assert!(Grok.record_at(&place, name).is_err());
        }
    }

    #[test]
    fn compacted_queries_and_board_injections_are_not_a_persons_next_turn() {
        let log = r#"cut off
{"role":"user","message":{"content":[{"type":"text","text":"<available_subagent_types>agents</available_subagent_types>"}]}}
{"role":"user","message":{"content":[{"type":"text","text":"<timestamp>Tuesday, Dec 29, 2026, 4:09 PM (UTC+2)</timestamp>\n<user_query>\ncheck\n</user_query>"}]}}
{"role":"assistant","message":{"content":[{"type":"text","text":"Checking."},{"type":"tool_use","id":"call_2","name":"Shell","input":{"command":"echo hi"}}]}}
{"role":"user","message":{"content":[{"type":"text","text":"<user_query>\n<cf4-board>\nupdated rules\n</cf4-board>\n</user_query>"}]}}
{"role":"assistant","message":{"content":[{"type":"text","text":"Done."}]}}
{"role":"user","message":{"content":[{"type":"text","text":"<timestamp>Tuesday, Dec 29, 2026, 4:09 PM (UTC+2)</timestamp>\n<user_query>\ncheck\n</user_query>"}]}}
{"role":"user","message":{"content":[{"type":"text","text":"<timestamp>Tuesday, Dec 29, 2026, 4:10 PM (UTC+2)</timestamp><user_query>check</user_query>"}]}}
{"role":"user","message":{"content":[{"type":"text","text":"<user_query>one <cf4-board>hidden</cf4-board>two<available_subagent_types>agents</available_subagent_types></user_query>"}]}}
{"role":"assistant","message":"#;
        let entries = Grok.record_entries(log);
        let rows: Vec<_> = entries.iter().map(|e| (e.who, e.text.as_str(), e.at_ms)).collect();
        assert_eq!(
            rows,
            [
                (Who::Person, "check", iso_ms("2026-12-29T14:09:00Z")),
                (Who::Agent, "Checking.", None),
                (Who::Tool, "Shell command: echo hi", None),
                (Who::Agent, "Done.", None),
                (Who::Person, "check", iso_ms("2026-12-29T14:10:00Z")),
                (Who::Person, "one two", None),
            ]
        );
        assert_eq!(Grok.record_last_used(log), None);
        assert_eq!(Grok.record_refusal(log), None);
        assert_eq!(Grok.record_turn_error(log), None);
    }

    #[test]
    fn grok_times_use_the_offset_written_in_the_record() {
        assert_eq!(timestamp("Thursday, Jan 1, 1970, 12:00 AM (UTC)"), Some(0));
        assert_eq!(timestamp("Thursday, Jan 1, 1970, 12:00 PM (UTC-3:30)"), iso_ms("1970-01-01T15:30:00Z"));
        assert_eq!(timestamp("1970-01-01T00:00:01Z"), Some(1000));
        assert_eq!(timestamp("Wednesday, Feb 30, 2026, 4:09 PM (UTC+2)"), None);
    }
}
