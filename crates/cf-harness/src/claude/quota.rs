//! Claude Code's model limits and account-wide refusals (TEAM-34).

use std::collections::HashMap;
use std::path::Path;

use serde_json::Value;

use crate::quota::{scope_hash, unix_ms, BillingMode, QuotaSourceReading, QuotaWindow};
use crate::record::{Refusal, Refused};
use crate::QuotaScope;

const WINDOWS: [(&str, &str, u32); 2] = [("five_hour", "5 hours", 300), ("seven_day", "7 days", 10080)];

pub const CLAUDE_QUOTA_PROBE_SETTINGS: &str = r#"{"disableAllHooks":true,"autoMemoryEnabled":false}"#;

/// A path avoids passing JSON quotes through the Windows command shim.
pub fn claude_quota_probe_args(settings_path: &Path) -> Vec<String> {
    [
        "-p",
        "--tools",
        "",
        "--strict-mcp-config",
        "--no-chrome",
        "--no-session-persistence",
        "--disable-slash-commands",
        "--settings",
        &settings_path.to_string_lossy(),
        "--output-format",
        "stream-json",
        "--verbose",
        "--model",
        "haiku",
        "Reply only: ok",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

#[derive(Debug, PartialEq)]
pub struct ClaudeExhaustion {
    pub resets_at_ms: Option<u64>,
    pub at_ms: u64,
}

#[derive(Debug, PartialEq)]
pub enum ClaudeQuotaProbe {
    Subscription {
        reading: Box<QuotaSourceReading>,
        window_times: HashMap<String, u64>,
        confirmed_exhaustions: Vec<ClaudeExhaustion>,
    },
    ConfirmedExhausted {
        resets_at_ms: Option<u64>,
        at_ms: u64,
    },
    Unauthenticated,
    NonSubscription {
        billing_mode: BillingMode,
        detail: &'static str,
    },
    NoUsageReported,
    Failed,
}

fn stream_reset(value: &Value) -> Option<u64> {
    unix_ms(&value["resetsAt"]).or_else(|| unix_ms(&value["resets_at"]))
}

fn utilization(value: &Value) -> Option<f64> {
    match value["utilization"].as_f64().filter(|n| n.is_finite()) {
        Some(used) => Some((used * 100.0).clamp(0.0, 100.0)),
        None if value["status"] == "rejected" && value["utilization"].is_null() => Some(100.0),
        None => None,
    }
}

/// Read only official account windows. Model limits, diagnostics and generated text
/// must never become usage measurements or identify the user's account.
pub fn parse_stream_json_quota(lines: &[(String, u64)], scope_key: &str) -> ClaudeQuotaProbe {
    let mut latest = [None, None];
    let mut result = None;
    let mut api_key = false;
    let mut gateway = false;
    let mut assistant_auth_failed = false;
    let mut non_account_rejected = false;
    for (line, at_ms) in lines {
        let Ok(event) = serde_json::from_str::<Value>(line) else { continue };
        gateway |= event["served_by_anthropic"] == false;
        match event["type"].as_str() {
            Some("system") if event["subtype"] == "init" => {
                api_key |= matches!(
                    event["apiKeySource"].as_str(),
                    Some(
                        "user"
                            | "project"
                            | "org"
                            | "temporary"
                            | "ANTHROPIC_API_KEY"
                            | "apiKeyHelper"
                            | "/login managed key"
                    )
                );
            }
            Some("assistant") if event["error"] == "authentication_failed" => {
                assistant_auth_failed = true;
            }
            Some("result") => result = Some((event, *at_ms)),
            Some("rate_limit_event") => {
                let info = &event["rate_limit_info"];
                let kind = info["rateLimitType"].as_str().or_else(|| info["rate_limit_type"].as_str());
                let non_account = |id: &str| !WINDOWS.iter().any(|(key, ..)| id == *key);
                non_account_rejected |= (kind.is_some_and(non_account) && info["status"] == "rejected")
                    || info["unifiedWindows"].as_object().is_some_and(|windows| {
                        windows.iter().any(|(id, w)| non_account(id) && w["status"] == "rejected")
                    });
                for ((id, label, minutes), slot) in WINDOWS.into_iter().zip(&mut latest) {
                    let unified = &info["unifiedWindows"][id];
                    let flat = (kind == Some(id)).then_some(info);
                    let Some(used_pct) = utilization(unified).or_else(|| flat.and_then(utilization)) else { continue };
                    let resets_at_ms = stream_reset(unified).or_else(|| flat.and_then(stream_reset));
                    let rejected = unified["status"] == "rejected" || flat.is_some_and(|v| v["status"] == "rejected");
                    let window = QuotaWindow {
                        id: id.into(),
                        label: label.into(),
                        used_pct,
                        resets_at_ms,
                        window_minutes: Some(minutes),
                    };
                    *slot = Some((window, rejected, *at_ms));
                }
            }
            _ => {}
        }
    }

    // Terminal authentication and billing evidence overrides any earlier windows.
    let error = result.as_ref().filter(|(event, _)| event["is_error"] == true);
    if assistant_auth_failed
        || error.is_some_and(|(event, _)| {
            matches!(
                event["api_error"].as_str(),
                Some("authentication_failed" | "oauth_org_not_allowed" | "cloud_credential_error")
            ) || event["api_error_type"] == "authentication_error"
                || event["api_error_status"] == 401
        })
    {
        return ClaudeQuotaProbe::Unauthenticated;
    }
    if api_key {
        return ClaudeQuotaProbe::NonSubscription { billing_mode: BillingMode::ApiKey, detail: "API key billing" };
    }
    if gateway {
        return ClaudeQuotaProbe::NonSubscription { billing_mode: BillingMode::Unknown, detail: "Third-party billing" };
    }

    let mut confirmed_exhaustions = Vec::new();
    let mut windows = Vec::new();
    let mut window_times = HashMap::new();
    for (window, rejected, at_ms) in latest.into_iter().flatten() {
        if rejected {
            confirmed_exhaustions.push(ClaudeExhaustion { resets_at_ms: window.resets_at_ms, at_ms });
        }
        window_times.insert(window.id.clone(), at_ms);
        windows.push(window);
    }
    if let Some(at_ms) = window_times.values().max() {
        let mut reading = subscription(scope_key.to_owned(), windows, *at_ms);
        reading.recovery_allowed =
            error.is_none() && confirmed_exhaustions.is_empty() && reading.windows.iter().all(|w| w.used_pct < 100.0);
        return ClaudeQuotaProbe::Subscription { reading: Box::new(reading), window_times, confirmed_exhaustions };
    }
    if let Some((event, at_ms)) = error {
        // Structured model/overage limits outrank a generic weekly-limit heading.
        if non_account_rejected {
            return ClaudeQuotaProbe::Failed;
        }
        let words = event["result"].as_str().unwrap_or_default();
        if let Some(refusal) = super::record::api_refusal(None, event["api_error"].as_str(), words, Some(*at_ms)) {
            if refusal.refused == Refused::Usage && scope(None, &refusal) == QuotaScope::Account {
                return ClaudeQuotaProbe::ConfirmedExhausted { resets_at_ms: refusal.resets_at_ms, at_ms: *at_ms };
            }
        }
    } else if result.is_some() {
        return ClaudeQuotaProbe::NoUsageReported;
    }
    ClaudeQuotaProbe::Failed
}

/// Retain only the subscription windows. A status line can also contain spend, session,
/// transcript and prompt information, none of which identifies a subscription window.
pub fn parse_status_line_quota(stdin_json: &[u8], now_ms: u64) -> Option<QuotaSourceReading> {
    let event: Value = serde_json::from_slice(stdin_json).ok()?;
    let limits = event.get("rate_limits")?;
    let windows: Vec<_> = WINDOWS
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
    Some(subscription(format!("claude:sub:{profile}"), windows, now_ms))
}

fn subscription(scope_key: String, windows: Vec<QuotaWindow>, now_ms: u64) -> QuotaSourceReading {
    QuotaSourceReading {
        scope_key,
        harness: "claude",
        provider: "claude",
        label: "Claude Code".to_owned(),
        profile_label: None,
        billing_mode: BillingMode::Subscription,
        windows,
        observed_at_ms: now_ms,
        detail: None,
        recovery_allowed: true,
    }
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

    fn stream(input: &str) -> ClaudeQuotaProbe {
        let lines: Vec<_> = input.lines().map(|line| (line.to_owned(), 55)).collect();
        let probe = parse_stream_json_quota(&lines, "claude:sub:default");
        assert!(!format!("{probe:?}").contains("private"));
        probe
    }

    #[test]
    fn stream_rejected_account_window_is_confirmed_and_redacted() {
        // Claude Code 2.1.353 frame shape, with identifying fields replaced.
        let probe = stream(
            r#"
            {"type":"system","subtype":"init","session_id":"private","apiKeySource":"none"}
            {"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"five_hour","resetsAt":1796724000,"unifiedWindows":{"five_hour":{"status":"rejected","resetsAt":1796724000},"seven_day":{"status":"allowed","utilization":0.44},"seven_day_opus":{"status":"rejected"}},"usageScopes":["private"]},"uuid":"private","session_id":"private"}
            {"type":"result","is_error":true,"result":"private","organization_id":"private","account_id":"private"}
        "#,
        );
        let ClaudeQuotaProbe::Subscription { reading, confirmed_exhaustions, .. } = probe else { panic!() };
        assert_eq!(confirmed_exhaustions, vec![ClaudeExhaustion { resets_at_ms: Some(1796724000000), at_ms: 55 }]);
        assert_eq!(reading.scope_key, "claude:sub:default");
        assert_eq!(reading.observed_at_ms, 55);
        assert_eq!(reading.windows.len(), 2);
        assert_eq!(reading.windows[0].used_pct, 100.0);
        assert_eq!(reading.windows[1].used_pct, 44.0);
        assert!(!reading.recovery_allowed);
    }

    #[test]
    fn stream_prefers_unified_windows_then_merges_newer_flat_samples() {
        let allowed = r#"{"type":"rate_limit_event","rate_limit_info":{"rateLimitType":"five_hour","utilization":1,"unifiedWindows":{"five_hour":{"status":"allowed","utilization":0.125,"resetsAt":123},"seven_day":{"status":"allowed_warning","utilization":0.94,"resets_at":456},"overage":{"status":"rejected"}}}}"#;
        let ClaudeQuotaProbe::Subscription { reading, confirmed_exhaustions, .. } = stream(allowed) else { panic!() };
        assert!(confirmed_exhaustions.is_empty());
        assert!(reading.recovery_allowed);
        assert_eq!(reading.windows.len(), 2);
        assert_eq!(reading.windows[0].used_pct, 12.5);
        assert_eq!(reading.windows[0].resets_at_ms, Some(123000));
        assert_eq!(reading.windows[1].used_pct, 94.0);
        assert_eq!(reading.windows[1].resets_at_ms, Some(456000));

        let flat = r#"{"type":"rate_limit_event","rate_limit_info":{"rate_limit_type":"seven_day","utilization":1.2,"resets_at":789}}"#;
        let ClaudeQuotaProbe::Subscription { reading, confirmed_exhaustions, .. } =
            stream(&format!("{allowed}\n{flat}"))
        else {
            panic!()
        };
        assert_eq!(reading.windows[0].used_pct, 12.5);
        assert_eq!(reading.windows[1].used_pct, 100.0);
        assert_eq!(reading.windows[1].resets_at_ms, Some(789000));
        assert!(confirmed_exhaustions.is_empty());
        assert!(!reading.recovery_allowed);
        let error = r#"{"type":"result","is_error":true,"result":"private"}"#;
        assert!(
            matches!(stream(&format!("{allowed}\n{error}")), ClaudeQuotaProbe::Subscription {reading, ..} if !reading.recovery_allowed)
        );
        let rejected = r#"{"type":"rate_limit_event","rate_limit_info":{"rateLimitType":"five_hour","status":"rejected","unifiedWindows":{"five_hour":{"utilization":0.99}}}}"#;
        assert!(
            matches!(stream(rejected), ClaudeQuotaProbe::Subscription {reading, ref confirmed_exhaustions, ..} if !reading.recovery_allowed && matches!(confirmed_exhaustions.as_slice(), [ClaudeExhaustion { resets_at_ms: None, .. }]))
        );
    }

    #[test]
    fn auth_and_billing_override_rejected_subscription_frames() {
        let rejected =
            r#"{"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"five_hour":{"status":"rejected"}}}}"#;
        for key in ["user", "project", "org", "temporary", "ANTHROPIC_API_KEY", "apiKeyHelper", "/login managed key"] {
            let init = serde_json::json!({"type":"system","subtype":"init","apiKeySource":key});
            assert!(matches!(
                stream(&format!("{init}\n{rejected}")),
                ClaudeQuotaProbe::NonSubscription { billing_mode: BillingMode::ApiKey, .. }
            ));
            let ok = r#"{"type":"result","is_error":false,"result":"ok"}"#;
            assert!(matches!(
                stream(&format!("{init}\n{ok}")),
                ClaudeQuotaProbe::NonSubscription { billing_mode: BillingMode::ApiKey, .. }
            ));
        }
        let gateway =
            r#"{"type":"result","is_error":true,"served_by_anthropic":false,"result":"You've hit your weekly limit"}"#;
        assert!(matches!(
            stream(&format!("{rejected}\n{gateway}")),
            ClaudeQuotaProbe::NonSubscription { billing_mode: BillingMode::Unknown, .. }
        ));
        for field in [
            r#""api_error":"authentication_failed""#,
            r#""api_error":"oauth_org_not_allowed""#,
            r#""api_error":"cloud_credential_error""#,
            r#""api_error_type":"authentication_error""#,
            r#""api_error_status":401"#,
        ] {
            let result = format!(r#"{{"type":"result","is_error":true,{field}}}"#);
            assert_eq!(stream(&format!("{rejected}\n{result}")), ClaudeQuotaProbe::Unauthenticated);
        }
        let assistant_auth = r#"{"type":"assistant","error":"authentication_failed"}
{"type":"result","is_error":true,"api_error_status":401}"#;
        assert_eq!(stream(&format!("{rejected}\n{assistant_auth}")), ClaudeQuotaProbe::Unauthenticated);
        assert_eq!(stream(assistant_auth), ClaudeQuotaProbe::Unauthenticated);
    }

    #[test]
    fn structured_non_account_rejection_beats_generic_account_limit_text() {
        let error = r#"{"type":"result","is_error":true,"result":"You've hit your weekly limit"}"#;
        for info in [
            serde_json::json!({"rateLimitType":"seven_day_opus","status":"rejected"}),
            serde_json::json!({"rate_limit_type":"overage","status":"rejected"}),
            serde_json::json!({"unifiedWindows":{"seven_day_sonnet":{"status":"rejected"}}}),
        ] {
            let frame = serde_json::json!({"type":"rate_limit_event","rate_limit_info":info});
            assert_eq!(stream(&format!("{frame}\n{error}")), ClaudeQuotaProbe::Failed);
        }
    }

    #[test]
    fn stream_keeps_arrival_times_for_each_window_and_its_rejection() {
        let lines = [
            (
                r#"{"type":"rate_limit_event","rate_limit_info":{"rateLimitType":"seven_day","status":"rejected","resetsAt":900}}"#
                    .into(),
                12,
            ),
            (
                r#"{"type":"rate_limit_event","rate_limit_info":{"rateLimitType":"five_hour","status":"rejected","resetsAt":300}}"#
                    .into(),
                17,
            ),
            (r#"{"type":"result","is_error":true,"result":"You've hit your weekly limit"}"#.into(), 24),
        ];
        let ClaudeQuotaProbe::Subscription { reading, window_times, confirmed_exhaustions } =
            parse_stream_json_quota(&lines, "claude:sub:default")
        else {
            panic!()
        };
        assert_eq!(reading.observed_at_ms, 17);
        assert_eq!((window_times["seven_day"], window_times["five_hour"]), (12, 17));
        assert_eq!(
            confirmed_exhaustions,
            vec![
                ClaudeExhaustion { resets_at_ms: Some(300_000), at_ms: 17 },
                ClaudeExhaustion { resets_at_ms: Some(900_000), at_ms: 12 },
            ]
        );
        assert_eq!(
            parse_stream_json_quota(&lines[2..], "claude:sub:default"),
            ClaudeQuotaProbe::ConfirmedExhausted { resets_at_ms: None, at_ms: 24 }
        );
    }

    #[test]
    fn stream_outcomes_without_measured_usage() {
        let no_usage = r#"
            {"type":"rate_limit_event","rate_limit_info":{"rateLimitType":"seven_day_opus","status":"rejected","unifiedWindows":{"seven_day":{"status":"allowed"},"seven_day_sonnet":{"utilization":1},"usageScopes":{"utilization":1}}}}
            {"type":"result","is_error":false,"result":"You've hit your account limit · private"}
        "#;
        assert_eq!(stream(no_usage), ClaudeQuotaProbe::NoUsageReported);
        assert!(matches!(
            stream(r#"{"type":"system","subtype":"init","apiKeySource":"user","uuid":"private"}"#),
            ClaudeQuotaProbe::NonSubscription { billing_mode: BillingMode::ApiKey, .. }
        ));
        assert!(matches!(
            stream(r#"{"type":"system","subtype":"init","served_by_anthropic":false}"#),
            ClaudeQuotaProbe::NonSubscription { billing_mode: BillingMode::Unknown, .. }
        ));
        assert_eq!(
            stream(r#"{"type":"result","is_error":true,"result":"You've hit your weekly limit · private|1796724000"}"#),
            ClaudeQuotaProbe::ConfirmedExhausted { resets_at_ms: Some(1796724000000), at_ms: 55 }
        );
        assert_eq!(
            stream(r#"{"type":"result","is_error":true,"result":"You've hit your weekly limit for Opus · private"}"#),
            ClaudeQuotaProbe::Failed
        );
        for code in ["authentication_failed", "oauth_org_not_allowed", "cloud_credential_error"] {
            assert_eq!(
                stream(
                    &serde_json::json!({"type":"result","is_error":true,"api_error":code,"result":"private"})
                        .to_string()
                ),
                ClaudeQuotaProbe::Unauthenticated
            );
        }
        assert_eq!(
            stream(r#"{"type":"result","is_error":true,"api_error_type":"authentication_error"}"#),
            ClaudeQuotaProbe::Unauthenticated
        );
        assert_eq!(stream("private"), ClaudeQuotaProbe::Failed);
    }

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
