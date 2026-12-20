//! Official `agy usage --json` quota readings and confirmed reset times.
//!
//! What agy prints (`agy 1.5.26`, Go's `encoding/json`): `status`, and under `command.data` a
//! list of `groups`, each with its `buckets` — one per window of one family of models, named by
//! its `bucket_id` (`gemini-5h`, `gemini-weekly`; `3p-5h`, `3p-weekly` for Claude and GPT) — with
//! the share of it left (`remaining_fraction`, 0 to 1) and when it resets (`reset_time`, RFC
//! 3339; `1970-01-01T00:00:00Z` for a window not used). Each field is `omitempty`: a bucket used
//! up has no `remaining_fraction` at all, and one not disabled no `disabled`.

use serde_json::Value;

use crate::quota::{BillingMode, QuotaSourceReading, QuotaWindow};

/// Retry only after the last exhausted window of the member's known family resets.
pub(crate) fn quota_resets_at(stdout: &str, model: Option<&str>, now_ms: u64) -> Option<u64> {
    let prefix = family(model?)?;
    let payload: Value = serde_json::from_str(stdout).ok()?;
    let reset = buckets(&payload)?
        .filter(|bucket| bucket.id.starts_with(prefix) && bucket.left == 0.0)
        .filter_map(|bucket| bucket.reset)
        .filter(|reset| *reset > now_ms)
        .max();
    reset
}

/// A new or ambiguous model must never inherit another family's quota.
pub(crate) fn family(model: &str) -> Option<&'static str> {
    let lower = model.trim().to_ascii_lowercase();
    let gemini = lower.contains("gemini") || lower.contains("orchestrator");
    let third_party = |part: &str| matches!(part, "claude" | "opus" | "sonnet" | "haiku" | "fable" | "gpt" | "codex");
    let mut parts = lower.split(['-', ' ', '.']);
    if gemini {
        return (!parts.any(|part| third_party(part) || matches!(part, "o1" | "o3" | "o4"))).then_some("gemini-");
    }
    let known = third_party(parts.next()?) || ["o1-", "o3-", "o4-"].iter().any(|prefix| lower.starts_with(prefix));
    known.then_some("3p-")
}

pub fn family_scope_key(model: Option<&str>) -> Option<&'static str> {
    match family(model?)? {
        "gemini-" => Some("agy:gemini"),
        "3p-" => Some("agy:3p"),
        _ => None,
    }
}

struct Bucket<'a> {
    id: &'a str,
    left: f64,
    reset: Option<u64>,
}

fn buckets(payload: &Value) -> Option<impl Iterator<Item = Bucket<'_>>> {
    if payload["status"] != "SUCCESS" {
        return None;
    }
    let groups = payload.pointer("/command/data/groups")?.as_array()?;
    Some(groups.iter().filter_map(|group| group["buckets"].as_array()).flatten().filter_map(move |bucket| {
        if bucket["disabled"] == true {
            return None;
        }
        let id = text(bucket, &["bucket_id", "bucketId", "id"])?;
        // Go omits exactly zero. A malformed field is not evidence of exhaustion.
        let left = match bucket.get("remaining_fraction").or_else(|| bucket.get("remainingFraction")) {
            Some(value) => value.as_f64().filter(|n| (0.0..=1.0).contains(n))?,
            None => 0.0,
        };
        // Only the epoch means unused. The host needs elapsed resets to detect stale windows.
        let reset = text(bucket, &["reset_time", "resetTime"])
            .and_then(crate::record::rfc3339_ms)
            .and_then(|ms| u64::try_from(ms).ok())
            .filter(|ms| *ms > 0);
        Some(Bucket { id, left, reset })
    }))
}

pub fn parse_usage_snapshot(stdout: &str, now_ms: u64) -> Option<Vec<QuotaSourceReading>> {
    let payload: Value = serde_json::from_str(stdout).ok()?;
    let mut gemini = Vec::new();
    let mut third_party = Vec::new();
    for bucket in buckets(&payload)? {
        let Some((family, window)) = bucket.id.split_once('-') else { continue };
        let windows = match family {
            "gemini" => &mut gemini,
            "3p" => &mut third_party,
            _ => continue,
        };
        let (label, window_minutes) = match window {
            "5h" => ("5 hours", Some(300)),
            "weekly" => ("7 days", Some(10080)),
            "" => continue,
            other => (other, None),
        };
        windows.push(QuotaWindow {
            id: bucket.id.to_owned(),
            label: label.to_owned(),
            // Round away binary subtraction noise (0.8 left must give exactly 20% used)
            // while retaining ten decimal places of the measured percentage.
            used_pct: ((1.0 - bucket.left) * 1e12).round() / 1e10,
            resets_at_ms: bucket.reset,
            window_minutes,
        });
    }
    let sources = [
        ("agy:gemini", "gemini", "Antigravity · Gemini", gemini),
        ("agy:3p", "agy-3p", "Antigravity · Claude/GPT", third_party),
    ];
    let readings: Vec<_> = sources
        .into_iter()
        .filter(|(_, _, _, windows)| !windows.is_empty())
        .map(|(key, provider, label, windows)| QuotaSourceReading {
            scope_key: key.to_owned(),
            harness: "agy",
            provider,
            label: label.to_owned(),
            profile_label: None,
            billing_mode: BillingMode::Unknown,
            windows,
            observed_at_ms: now_ms,
            detail: None,
            recovery_allowed: true,
        })
        .collect();
    (!readings.is_empty()).then_some(readings)
}

fn text<'a>(value: &'a Value, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|name| value.get(*name).and_then(Value::as_str))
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
        assert_eq!(quota_resets_at(&stdout, None, NOW), None);
    }

    #[test]
    fn reset_requires_a_known_family_and_uses_its_last_exhausted_window() {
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
        assert_eq!(quota_resets_at(&stdout, None, NOW), None);
        assert_eq!(quota_resets_at(&stdout, Some("mystery-model-v1"), NOW), None);
        // A model's own family is still read alone, to the last of its windows used up.
        assert_eq!(quota_resets_at(&stdout, Some("gemini-3"), NOW), Some(ms("2026-12-12T10:00:00Z")));
        assert_eq!(quota_resets_at(&stdout, Some("claude-sonnet-5-5"), NOW), Some(ms("2026-12-08T10:30:00Z")));
    }

    #[test]
    fn scope_matching_requires_positive_family_evidence() {
        for model in ["claude-opus-5", "Opus", "sonnet", "haiku", "fable", "gpt-6", "o1-x", "o3-x", "o4-x", "codex"] {
            assert_eq!(family_scope_key(Some(model)), Some("agy:3p"));
        }
        for model in ["", "mystery-model-v1", "fablet", "gpt-gemini", "gemini-claude"] {
            assert_eq!(family_scope_key(Some(model)), None);
        }
        assert_eq!(family_scope_key(None), None);
        assert_eq!(family_scope_key(Some("Orchestrator-1")), Some("agy:gemini"));
    }

    #[test]
    fn only_exact_zero_confirms_exhaustion_and_decimal_boundaries_are_stable() {
        let reset = ms("2026-12-08T11:00:00Z");
        for (left, used) in [
            (0.0, 100.0),
            (0.0000001, 99.99999),
            (0.000001, 99.9999),
            (0.02, 98.0),
            (0.7999999, 20.00001),
            (0.8, 20.0),
            (0.8000001, 19.99999),
        ] {
            let stdout = usage(json!([{"buckets": [
                {"bucket_id": "gemini-5h", "remaining_fraction": left, "reset_time": "2026-12-08T11:00:00Z"}
            ]}]));
            assert_eq!(quota_resets_at(&stdout, Some("gemini-3"), NOW), (left == 0.0).then_some(reset));
            assert_eq!(parse_usage_snapshot(&stdout, NOW).unwrap()[0].windows[0].used_pct, used);
        }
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
        for bad in
            [&failed[..], "", "Please sign in", r#"{"status":"SUCCESS"}"#, r#"{"status":"ERROR","message":"API key"}"#]
        {
            assert_eq!(quota_resets_at(bad, Some("gemini-3"), NOW), None);
            assert_eq!(parse_usage_snapshot(bad, NOW), None);
        }
    }

    #[test]
    fn expired_absent_and_invalid_resets_cannot_schedule_a_retry() {
        let stdout = usage(json!([{"buckets": [
            {"bucket_id": "gemini-5h", "reset_time": "2026-12-08T09:00:00Z"},
            {"bucket_id": "gemini-weekly", "reset_time": "next week"},
            {"bucket_id": "gemini-daily"},
            {"bucket_id": "gemini-hour", "remaining_fraction": null, "reset_time": "2026-12-08T10:30:00Z"}
        ]}]));
        assert_eq!(quota_resets_at(&stdout, Some("gemini-3"), NOW), None);
        let readings = parse_usage_snapshot(&stdout, NOW).unwrap();
        assert_eq!(readings[0].windows.len(), 3);
        assert_eq!(readings[0].windows[0].resets_at_ms, Some(ms("2026-12-08T09:00:00Z")));
        assert!(readings[0].windows[1..].iter().all(|window| window.resets_at_ms.is_none()));
    }

    #[test]
    fn snapshots_distinguish_elapsed_resets_from_the_unused_epoch_sentinel() {
        let stdout = usage(json!([{"buckets": [
            {"bucket_id": "gemini-5h", "reset_time": "1970-01-01T00:00:09Z"},
            {"bucket_id": "gemini-weekly", "remaining_fraction": 1, "reset_time": "1970-01-01T00:00:00Z"}
        ]}]));
        let readings = parse_usage_snapshot(&stdout, 10_000).unwrap();
        assert_eq!(readings[0].windows[0].resets_at_ms, Some(9_000));
        assert_eq!(readings[0].windows[1].resets_at_ms, None);
        assert_eq!(quota_resets_at(&stdout, Some("gemini-3"), 10_000), None);
        assert_eq!(quota_resets_at(&stdout, Some("gemini-3"), 9_000), None);
        assert_eq!(quota_resets_at(&stdout, Some("gemini-3"), 8_999), Some(9_000));
    }

    #[test]
    fn usage_is_separate_per_family_and_omitted_fraction_means_spent() {
        let readings = parse_usage_snapshot(&captured(), NOW).unwrap();
        assert_eq!(readings.len(), 2);
        let gemini = &readings[0];
        assert_eq!((gemini.scope_key.as_str(), gemini.provider), ("agy:gemini", "gemini"));
        assert_eq!(gemini.observed_at_ms, NOW);
        assert_eq!(gemini.windows[0].used_pct, 38.0);
        assert_eq!(gemini.windows[1].used_pct, 100.0);
        assert_eq!(gemini.windows[1].resets_at_ms, Some(ms("2026-12-08T12:30:00Z")));
        let others = &readings[1];
        assert_eq!((others.scope_key.as_str(), others.provider), ("agy:3p", "agy-3p"));
        assert!(others.windows.iter().all(|window| window.resets_at_ms.is_none() && window.used_pct == 0.0));
    }

    #[test]
    fn ignores_disabled_and_unknown_families_and_rejects_invalid_fractions() {
        let stdout = usage(json!([{"buckets": [
            {"bucket_id": "gemini-5h", "disabled": true},
            {"bucket_id": "other-5h"},
            {"bucket_id": "3p-5h", "remaining_fraction": 1.1},
            {"bucket_id": "3p-weekly", "remaining_fraction": -1, "reset_time": "2026-12-08T11:00:00Z"},
            {"bucket_id": "3p-hour", "remaining_fraction": "NaN"},
            {"bucket_id": "3p-daily", "remaining_fraction": "Infinity"}
        ]}]));
        assert_eq!(parse_usage_snapshot(&stdout, NOW), None);
        assert_eq!(quota_resets_at(&stdout, Some("claude-opus"), NOW), None);
    }
}
