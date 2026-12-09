//! When agy's spent quota resets, as `agy usage --json` says it (`A11-16`): read by the host,
//! off the turn and only after a quota refusal whose record said no reset
//! ([`crate::Harness::quota_reset_probe`]).
//!
//! What agy prints (`agy 1.5.26`, Go's `encoding/json`): `status`, and under `command.data` a
//! list of `groups`, each with its `buckets` — one per window of one family of models, named by
//! its `bucket_id` (`gemini-5h`, `gemini-weekly`; `3p-5h`, `3p-weekly` for Claude and GPT) — with
//! the share of it left (`remaining_fraction`, 0 to 1) and when it resets (`reset_time`, RFC
//! 3339; `1970-01-01T00:00:00Z` for a window not used). Each field is `omitempty`: a bucket used
//! up has no `remaining_fraction` at all, and one not disabled no `disabled`.

use std::collections::BTreeMap;

use serde_json::Value;

/// A bucket with no more than this left is used up.
const EXHAUSTED: f64 = 1e-6;
/// Where none is used up, the lowest is taken for the one that refused only below this.
const NEARLY: f64 = 0.05;

/// When the quota of the bucket family `model` runs on resets, in milliseconds since the epoch,
/// from what `agy usage --json` printed. Each window of a family must have room for a turn, so
/// of those used up, the one that resets last; where none is used up, the lowest, where it is
/// nearly so (of two as low, the one that resets first). With no model known, each family is
/// read on its own and the first back is taken: a member on agy's own default waits for no
/// family but the one that comes back first. None where agy said no success, or no bucket of the
/// family says a reset to come.
pub(crate) fn quota_resets_at(stdout: &str, model: Option<&str>, now_ms: u64) -> Option<u64> {
    let said: Value = serde_json::from_str(stdout.trim()).ok()?;
    if said.get("status").and_then(Value::as_str) != Some("SUCCESS") {
        return None;
    }
    let prefix = model.map(family);
    let groups = said.pointer("/command/data/groups").and_then(Value::as_array)?;
    // Each bucket of the family that is on, with what is left of it and a reset still to come.
    let buckets: Vec<Bucket<'_>> = groups
        .iter()
        .filter_map(|group| group.get("buckets").and_then(Value::as_array))
        .flatten()
        .filter(|bucket| bucket.get("disabled").and_then(Value::as_bool) != Some(true))
        .filter_map(|bucket| {
            let id = text(bucket, &["bucket_id", "bucketId", "id"]).unwrap_or_default();
            if prefix.is_some_and(|prefix| !id.starts_with(prefix)) {
                return None;
            }
            // Left out where it is used up (Go's `omitempty`): none is left.
            let left = number(bucket, &["remaining_fraction", "remainingFraction"]).unwrap_or(0.0);
            let reset = text(bucket, &["reset_time", "resetTime"]).and_then(crate::record::rfc3339_ms)?;
            let reset = u64::try_from(reset).ok().filter(|reset| *reset > now_ms)?;
            Some(Bucket { family: family_of(id), left, reset })
        })
        .collect();
    used_up(&buckets).or_else(|| {
        buckets
            .iter()
            .filter(|bucket| bucket.left < NEARLY)
            .min_by(|a, b| a.left.total_cmp(&b.left).then(a.reset.cmp(&b.reset)))
            .map(|bucket| bucket.reset)
    })
}

/// One window of a family's quota, as `agy usage --json` printed it.
struct Bucket<'a> {
    /// The family it counts in ([`family_of`]).
    family: &'a str,
    left: f64,
    reset: u64,
}

/// Of the families with a window used up, when the first is back: a family is back only when
/// the last of its windows used up resets. A model's family is the only one read for it.
fn used_up(buckets: &[Bucket<'_>]) -> Option<u64> {
    let mut back: BTreeMap<&str, u64> = BTreeMap::new();
    for bucket in buckets.iter().filter(|bucket| bucket.left <= EXHAUSTED) {
        let at = back.entry(bucket.family).or_insert(bucket.reset);
        *at = (*at).max(bucket.reset);
    }
    back.into_values().min()
}

/// The family a bucket counts in, from its id: `gemini` for `gemini-5h`, `3p` for `3p-weekly`.
/// The ids with no `-` in them are all counted in one family, apart from the named ones.
fn family_of(id: &str) -> &str {
    id.split_once('-').map_or("", |(family, _)| family)
}

/// The bucket family a model's quota is counted in: Gemini's own (and agy's orchestrator), or
/// the others' (Claude, GPT).
pub(crate) fn family(model: &str) -> &'static str {
    let model = model.to_ascii_lowercase();
    if model.contains("gemini") || model.contains("orchestrator") {
        "gemini-"
    } else {
        "3p-"
    }
}

fn text<'a>(value: &'a Value, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|name| value.get(*name).and_then(Value::as_str))
}

fn number(value: &Value, names: &[&str]) -> Option<f64> {
    names.iter().find_map(|name| value.get(*name).and_then(Value::as_f64))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// 2026-12-08T10:00:00Z.
    const NOW: u64 = 1_796_724_000_000;

    fn ms(at: &str) -> u64 {
        u64::try_from(crate::record::rfc3339_ms(at).unwrap()).unwrap()
    }

    fn usage(groups: serde_json::Value) -> String {
        json!({"status": "SUCCESS", "command": {"data": {"groups": groups}}}).to_string()
    }

    /// As agy printed it on 2026-12-08: Gemini's five hours used up, its week partly; Claude and
    /// GPT's buckets never used (full, their reset the epoch).
    fn captured() -> String {
        usage(json!([
            {"name": "Gemini Models", "buckets": [
                {"bucket_id": "gemini-weekly", "remaining_fraction": 0.62, "reset_time": "2026-12-12T00:00:00Z"},
                {"bucket_id": "gemini-5h", "reset_time": "2026-12-08T12:30:00Z"}
            ]},
            {"name": "Claude and GPT models", "buckets": [
                {"bucket_id": "3p-weekly", "remaining_fraction": 1, "reset_time": "1970-01-01T00:00:00Z"},
                {"bucket_id": "3p-5h", "remaining_fraction": 1, "reset_time": "1970-01-01T00:00:00Z"}
            ]}
        ]))
    }

    #[test]
    fn the_captured_payload_gives_the_used_up_gemini_windows_reset_and_none_for_claude() {
        let stdout = captured();
        assert_eq!(quota_resets_at(&stdout, Some("gemini-3-pro-high"), NOW), Some(ms("2026-12-08T12:30:00Z")));
        assert_eq!(quota_resets_at(&stdout, Some("orchestrator-1"), NOW), Some(ms("2026-12-08T12:30:00Z")));
        // Claude's and GPT's buckets are full, and their reset the epoch: none.
        assert_eq!(quota_resets_at(&stdout, Some("claude-opus-5-5-xhigh"), NOW), None);
        assert_eq!(quota_resets_at(&stdout, Some("gpt-6"), NOW), None);
        // No model known: every bucket.
        assert_eq!(quota_resets_at(&stdout, None, NOW), Some(ms("2026-12-08T12:30:00Z")));
    }

    #[test]
    fn with_no_model_known_the_family_back_first_is_taken() {
        // Gemini's five hours and its week used up, and Claude and GPT's five hours: the others'
        // family is back in half an hour, though Gemini's waits for its week.
        let stdout = usage(json!([
            {"name": "Gemini Models", "buckets": [
                {"bucket_id": "gemini-5h", "reset_time": "2026-12-08T11:00:00Z"},
                {"bucket_id": "gemini-weekly", "reset_time": "2026-12-12T10:00:00Z"}
            ]},
            {"name": "Claude and GPT models", "buckets": [
                {"bucket_id": "3p-5h", "reset_time": "2026-12-08T10:30:00Z"},
                {"bucket_id": "3p-weekly", "remaining_fraction": 0.7, "reset_time": "2026-12-14T00:00:00Z"}
            ]}
        ]));
        assert_eq!(quota_resets_at(&stdout, None, NOW), Some(ms("2026-12-08T10:30:00Z")));
        // A model's own family is still read alone, to the last of its windows used up.
        assert_eq!(quota_resets_at(&stdout, Some("gemini-3"), NOW), Some(ms("2026-12-12T10:00:00Z")));
        assert_eq!(quota_resets_at(&stdout, Some("claude-sonnet-5-5"), NOW), Some(ms("2026-12-08T10:30:00Z")));
    }

    #[test]
    fn with_no_model_known_and_one_family_used_up_both_its_windows_must_reset() {
        let stdout = usage(json!([
            {"name": "Gemini Models", "buckets": [
                {"bucket_id": "gemini-5h", "reset_time": "2026-12-08T11:00:00Z"},
                {"bucket_id": "gemini-weekly", "reset_time": "2026-12-12T10:00:00Z"}
            ]},
            {"name": "Claude and GPT models", "buckets": [
                {"bucket_id": "3p-5h", "remaining_fraction": 1, "reset_time": "2026-12-08T10:30:00Z"},
                {"bucket_id": "3p-weekly", "remaining_fraction": 1, "reset_time": "2026-12-14T00:00:00Z"}
            ]}
        ]));
        assert_eq!(quota_resets_at(&stdout, None, NOW), Some(ms("2026-12-12T10:00:00Z")));
    }

    #[test]
    fn of_two_as_nearly_used_up_the_one_that_resets_first_is_taken() {
        let stdout = usage(json!([{"buckets": [
            {"bucket_id": "gemini-weekly", "remaining_fraction": 0.02, "reset_time": "2026-12-12T00:00:00Z"},
            {"bucket_id": "gemini-5h", "remaining_fraction": 0.02, "reset_time": "2026-12-08T11:00:00Z"}
        ]}]));
        assert_eq!(quota_resets_at(&stdout, Some("gemini-3"), NOW), Some(ms("2026-12-08T11:00:00Z")));
        assert_eq!(quota_resets_at(&stdout, None, NOW), Some(ms("2026-12-08T11:00:00Z")));
    }

    #[test]
    fn a_bucket_with_no_remaining_fraction_is_used_up() {
        // Go's `omitempty` leaves out a share of 0.
        let stdout = usage(json!([{"buckets": [
            {"bucket_id": "3p-5h", "reset_time": "2026-12-08T11:00:00Z"},
            {"bucket_id": "3p-weekly", "remaining_fraction": 0.4, "reset_time": "2026-12-14T00:00:00Z"}
        ]}]));
        assert_eq!(quota_resets_at(&stdout, Some("claude-sonnet-5-5"), NOW), Some(ms("2026-12-08T11:00:00Z")));
    }

    #[test]
    fn with_both_windows_used_up_the_later_reset_is_taken() {
        let stdout = usage(json!([{"buckets": [
            {"bucket_id": "gemini-5h", "remaining_fraction": 0.0, "reset_time": "2026-12-08T11:00:00Z"},
            {"bucket_id": "gemini-weekly", "reset_time": "2026-12-12T00:00:00Z"}
        ]}]));
        assert_eq!(quota_resets_at(&stdout, Some("gemini-3"), NOW), Some(ms("2026-12-12T00:00:00Z")));
    }

    #[test]
    fn a_disabled_bucket_is_passed_over() {
        let stdout = usage(json!([{"buckets": [
            {"bucket_id": "gemini-weekly", "disabled": true, "reset_time": "2026-12-20T00:00:00Z"},
            {"bucket_id": "gemini-5h", "reset_time": "2026-12-08T11:00:00Z"}
        ]}]));
        assert_eq!(quota_resets_at(&stdout, Some("gemini-3"), NOW), Some(ms("2026-12-08T11:00:00Z")));
        let only = usage(
            json!([{"buckets": [{"bucket_id": "gemini-5h", "disabled": true, "reset_time": "2026-12-08T11:00:00Z"}]}]),
        );
        assert_eq!(quota_resets_at(&only, Some("gemini-3"), NOW), None);
    }

    #[test]
    fn no_success_or_no_payload_says_nothing() {
        let failed = json!({"status": "ERROR", "command": {"data": {"groups": [{"buckets": [
            {"bucket_id": "gemini-5h", "reset_time": "2026-12-08T11:00:00Z"}]}]}}})
        .to_string();
        assert_eq!(quota_resets_at(&failed, None, NOW), None);
        assert_eq!(quota_resets_at("", None, NOW), None);
        assert_eq!(quota_resets_at("Please sign in", None, NOW), None);
        assert_eq!(quota_resets_at(&json!({"status": "SUCCESS"}).to_string(), None, NOW), None);
    }

    #[test]
    fn a_reset_past_or_unreadable_is_passed_over_and_a_nearly_used_bucket_stands_in() {
        let stdout = usage(json!([{"buckets": [
            {"bucket_id": "gemini-5h", "reset_time": "2026-12-08T09:00:00Z"},
            {"bucket_id": "gemini-weekly", "reset_time": "next week"},
            {"bucket_id": "gemini-daily", "remaining_fraction": 0.02, "reset_time": "2026-12-09T00:00:00Z"},
            {"bucket_id": "gemini-hour", "remaining_fraction": 0.03, "reset_time": "2026-12-08T10:30:00Z"}
        ]}]));
        // None used up with a reset to come: the lowest, nearly used up.
        assert_eq!(quota_resets_at(&stdout, Some("gemini-3"), NOW), Some(ms("2026-12-09T00:00:00Z")));
        // Plenty left in each: none.
        let roomy = usage(json!([{"buckets": [
            {"bucket_id": "gemini-5h", "remaining_fraction": 0.3, "reset_time": "2026-12-08T11:00:00Z"}]}]));
        assert_eq!(quota_resets_at(&roomy, Some("gemini-3"), NOW), None);
    }
}
