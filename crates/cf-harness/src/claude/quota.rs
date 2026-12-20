//! Claude Code's model limits and account-wide refusals (TEAM-34).

use serde_json::Value;

use crate::quota::{scope_hash, unix_ms, BillingMode, QuotaSourceReading, QuotaWindow};
use crate::record::{Refusal, Refused};
use crate::QuotaScope;

/// Retain only the subscription windows. A status line can also contain spend, session,
/// transcript and prompt information, none of which identifies a subscription window.
pub fn parse_status_line_quota(stdin_json: &[u8], now_ms: u64) -> Option<QuotaSourceReading> {
    let event: Value = serde_json::from_slice(stdin_json).ok()?;
    let limits = event.get("rate_limits")?;
    let windows: Vec<_> = [("five_hour", "5 hours", 300), ("seven_day", "7 days", 10080)]
        .into_iter()
        .filter_map(|(id, label, minutes)| {
            let window = limits.get(id)?;
            let used = window["used_percentage"].as_f64().filter(|n| n.is_finite())?;
            Some(QuotaWindow {
                id: id.to_owned(),
                label: label.to_owned(),
                used_pct: used.clamp(0.0, 100.0),
                resets_at_ms: unix_ms(&window["resets_at"]),
                window_minutes: Some(minutes),
            })
        })
        .collect();
    if windows.is_empty() {
        return None;
    }
    let id = |key: &str| event[key].as_str().unwrap_or_default().trim();
    let account = id("account_id");
    let org = id("organization_id");
    let profile = if account.is_empty() && org.is_empty() { "default".to_owned() } else { scope_hash(&[account, org]) };
    Some(QuotaSourceReading {
        scope_key: format!("claude:sub:{profile}"),
        harness: "claude",
        provider: "claude",
        label: "Claude Code".to_owned(),
        profile_label: None,
        billing_mode: BillingMode::Subscription,
        windows,
        observed_at_ms: now_ms,
        detail: None,
        recovery_allowed: true,
    })
}

/// Only StopFailure's last assistant message is an API error. Never read a normal turn's text.
pub fn parse_stop_failure_hook(stdin_json: &[u8], now_ms: u64) -> Option<Refusal> {
    let event: Value = serde_json::from_slice(stdin_json).ok()?;
    if event.get("hook_event_name").is_some_and(|name| name != "StopFailure") {
        return None;
    }
    let code = event["error_type"].as_str().or_else(|| event["error"].as_str());
    if matches!(
        code,
        Some("authentication_failed" | "oauth_org_not_allowed" | "cloud_credential_error" | "max_output_tokens")
    ) {
        return None;
    }
    let mut messages = vec!["error_message", "message", "reason", "error_details"];
    if event["hook_event_name"] == "StopFailure" {
        messages.push("last_assistant_message");
    }
    messages.push("error");
    let mut refusal = messages
        .into_iter()
        .filter_map(|field| event[field].as_str())
        .find_map(|words| super::record::api_refusal(None, None, words, Some(now_ms)))
        .or_else(|| super::record::api_refusal(None, code, "", Some(now_ms)))?;
    // Keep the scope used by quota::scope and any confirmed reset, never provider diagnostics.
    refusal.said = match refusal.refused {
        Refused::Credits => "Billing error".to_owned(),
        Refused::Rate => "Rate limit".to_owned(),
        Refused::ModelUnavailable => "Model unavailable".to_owned(),
        Refused::Usage => match limit(&refusal.said) {
            Some(QuotaScope::Model(model)) => format!("You've hit your {model} limit"),
            Some(QuotaScope::Account) => "You've hit your account limit".to_owned(),
            Some(QuotaScope::Member) => "You've hit your usage limit for this model".to_owned(),
            _ => "Usage limit reached".to_owned(),
        },
    };
    Some(refusal)
}

/// Accept the picker id or its alias, including versions, context and effort choices.
/// Do not infer a family from a substring, an arbitrary provider id or a mixed alias.
pub(super) fn family(model: &str) -> Option<&'static str> {
    let lower = model.trim().to_ascii_lowercase();
    let model = lower.strip_prefix("claude-").unwrap_or(&lower);
    let model = model.strip_suffix("[1m]").unwrap_or(model);
    let model = match model.rsplit_once(['-', ':']) {
        Some((base, "latest" | "low" | "medium" | "high" | "xhigh" | "max")) => base,
        _ => model,
    };
    let mut parts = model.strip_suffix("[1m]").unwrap_or(model).split(['-', '.']);
    let family = match parts.next()? {
        "fable" => "Fable",
        "opus" => "Opus",
        "sonnet" => "Sonnet",
        "haiku" => "Haiku",
        _ => return None,
    };
    for part in parts {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    Some(family)
}

/// Match a provider limit heading, never a suggestion to switch models or a model mentioned
/// elsewhere in the message.
pub(super) fn limit(words: &str) -> Option<QuotaScope> {
    let lower = words.trim().to_ascii_lowercase();
    let heading = lower.strip_prefix("api error: 429 ").unwrap_or(&lower);
    let heading = heading.split(['·', '—', ',', '|', '\n']).next()?.trim_end().trim_end_matches('.');
    let hit = ["you've hit your ", "you’ve hit your ", "you have hit your ", "you've reached your "]
        .into_iter()
        .find_map(|prefix| heading.strip_prefix(prefix));
    let title = hit.or_else(|| heading.strip_suffix(" reached"))?;
    if let Some((window, target)) = title.split_once(" limit for ") {
        if matches!(window, "weekly" | "usage" | "session") {
            return Some(match target {
                "all models" => QuotaScope::Account,
                other => family(other).map_or(QuotaScope::Member, QuotaScope::Model),
            });
        }
    }
    let name = title.strip_suffix(" limit")?;
    let name = name.strip_suffix(" usage").unwrap_or(name);
    let name = name.strip_prefix("claude ").unwrap_or(name);
    match name {
        "weekly" | "session" | "account" | "all models" | "individual spend" => Some(QuotaScope::Account),
        _ => {
            let model = name.strip_prefix("weekly ").or_else(|| name.strip_suffix(" weekly")).unwrap_or(name);
            family(model).map(QuotaScope::Model)
        }
    }
}

pub(super) fn scope(model: Option<&str>, refusal: &Refusal) -> QuotaScope {
    match refusal.refused {
        Refused::Credits => QuotaScope::Account,
        Refused::Usage => {
            limit(&refusal.said).or_else(|| model.and_then(family).map(QuotaScope::Model)).unwrap_or(QuotaScope::Member)
        }
        Refused::Rate | Refused::ModelUnavailable => QuotaScope::Member,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Claude, Harness as _};

    #[test]
    fn only_measured_subscription_windows_and_hashed_identity_leave_the_status_line() {
        let mut event = serde_json::json!({
            "account_id":"private-account", "organization_id":"private-org", "model":{"id":"private-model"},
            "prompt":"private-prompt", "cost":"private-cost", "transcript_path":"private-path",
            "rate_limits":{
                "five_hour":{"used_percentage":90.25, "resets_at":1796724000},
                "seven_day":{"used_percentage":103},
                "spend_limit":{"used_percentage":66}
            }
        });
        let parse = |event: &Value| parse_status_line_quota(event.to_string().as_bytes(), 55).unwrap();
        let reading = parse(&event);
        assert_eq!(reading.windows.len(), 2);
        assert_eq!(reading.windows[0].used_pct, 90.25);
        assert_eq!(reading.windows[0].resets_at_ms, Some(1796724000000));
        assert_eq!(reading.windows[1].used_pct, 100.0);
        assert_eq!(reading.windows[1].resets_at_ms, None);
        assert_eq!(reading.observed_at_ms, 55);
        assert!(!format!("{reading:?}").contains("private"));
        assert_eq!(parse(&event), reading);
        event["organization_id"] = "other".into();
        assert_ne!(parse(&event).scope_key, reading.scope_key);
    }

    #[test]
    fn missing_or_non_numeric_usage_is_unknown_and_either_window_can_stand_alone() {
        for input in [
            "",
            "{}",
            r#"{"rate_limits":{"spend_limit":{"used_percentage":20}}}"#,
            r#"{"rate_limits":{"five_hour":{"used_percentage":"NaN"},"seven_day":{"used_percentage":null}}}"#,
        ] {
            assert_eq!(parse_status_line_quota(input.as_bytes(), 0), None);
        }
        let reading = parse_status_line_quota(br#"{"rate_limits":{"seven_day":{"used_percentage":-2}}}"#, 0).unwrap();
        assert_eq!(reading.scope_key, "claude:sub:default");
        assert_eq!(reading.windows[0].id, "seven_day");
        assert_eq!(reading.windows[0].used_pct, 0.0);
    }

    #[test]
    fn only_specific_stop_failures_are_refusals() {
        let parse = |event: Value| parse_stop_failure_hook(event.to_string().as_bytes(), 1234);
        for (error, expected) in [
            ("billing_error", Some(Refused::Credits)),
            ("rate_limit", Some(Refused::Rate)),
            ("model_not_found", Some(Refused::ModelUnavailable)),
            ("authentication_failed", None),
            ("invalid_request", None),
            ("max_output_tokens", None),
            ("server_error", None),
        ] {
            let event = serde_json::json!({"hook_event_name":"StopFailure","error":error});
            assert_eq!(parse(event).map(|r| r.refused), expected, "{error}");
        }
        let message = "You've hit your weekly limit for Opus · private detail|1796724000";
        for field in ["error_message", "message", "reason", "error_details", "last_assistant_message"] {
            let mut event = serde_json::json!({"hook_event_name":"StopFailure","error_type":"rate_limit"});
            event[field] = message.into();
            let refusal = parse(event).unwrap();
            assert_eq!(refusal.refused, Refused::Usage);
            assert_eq!(refusal.at_ms, Some(1234));
            assert_eq!(refusal.resets_at_ms, Some(1796724000000));
            assert_eq!(scope(None, &refusal), QuotaScope::Model("Opus"));
            assert!(!refusal.said.contains("private"));
        }
        assert_eq!(parse(serde_json::json!({"hook_event_name":"Stop","last_assistant_message":message})), None);
        assert_eq!(parse_stop_failure_hook(b"invalid", 0), None);
    }

    #[test]
    fn model_buckets_accept_picks_versions_and_efforts_but_not_guesses() {
        for model in
            ["opus", "OPUS[1m]", "claude-opus-5-5", "claude-opus-4-6-20260101", "opus-5.5:high", "opus[1m]:max"]
        {
            assert_eq!(family(model), Some("Opus"), "{model}");
        }
        for model in ["Fable", "claude-fable-5-1", "claude-fable-5-2-max", "fable-latest"] {
            assert_eq!(family(model), Some("Fable"), "{model}");
        }
        for model in ["", "default", "opusplan", "fablet", "other/opus", "claude-opus-fable", "claude-fable-5-dev"] {
            assert_eq!(family(model), None, "{model}");
        }
    }

    #[test]
    fn a_weekly_limit_qualified_by_a_model_is_not_account_wide() {
        for (words, expected) in [
            ("You've hit your weekly limit for Fable", QuotaScope::Model("Fable")),
            ("You've hit your weekly Opus limit", QuotaScope::Model("Opus")),
            ("You've hit your usage limit for all models", QuotaScope::Account),
            ("You've hit your weekly limit for a custom alias", QuotaScope::Member),
            ("You've hit your individual spend limit, resets 4pm (UTC)", QuotaScope::Account),
        ] {
            let refusal = Claude.status_refusal(words, 0).unwrap();
            assert_eq!(Claude.quota_scope(Some("opus"), &refusal), expected, "{words}");
        }
    }

    #[test]
    fn a_named_api_limit_and_its_reset_survive_both_paths_without_reading_prompt_text() {
        let words = "You've hit your Fable limit · resets Dec 15 at 10am (UTC) · try Opus";
        let at = "2026-12-12T14:00:00Z";
        let line = |kind, marked| {
            serde_json::json!({
                "type":kind, "isApiErrorMessage":marked, "timestamp":at,
                "message":{"content":[{"type":"text","text":words}]}
            })
            .to_string()
        };
        assert_eq!(Claude.record_refusal(&line("user", false)), None);
        assert_eq!(Claude.record_refusal(&line("assistant", false)), None);
        let refusal = Claude.record_refusal(&line("assistant", true)).unwrap();
        assert_eq!(refusal.resets_at_ms, crate::record::iso_ms("2026-12-15T10:00:00Z"));
        assert_eq!(Claude.status_refusal(words, refusal.at_ms.unwrap()), Some(refusal.clone()));
        for model in [None, Some("opus"), Some("default")] {
            assert_eq!(Claude.quota_scope(model, &refusal), QuotaScope::Model("Fable"));
        }
        assert!(Claude.status_refusal("Please explain You've hit your Fable limit", 0).is_none());
        let generic = Claude.status_refusal("API Error: 429 try Opus instead", 0).unwrap();
        assert_eq!(Claude.quota_scope(Some("fable"), &generic), QuotaScope::Member);
        assert_eq!(Claude.quota_scope(None, &generic), QuotaScope::Member);
    }
}
