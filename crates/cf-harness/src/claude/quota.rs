//! Claude Code's model limits and account-wide refusals (TEAM-34).

use crate::record::{Refusal, Refused};
use crate::QuotaScope;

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
/// elsewhere in the message. An unqualified 429 falls back to the configured model.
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
        Refused::Quota => {
            limit(&refusal.said).or_else(|| model.and_then(family).map(QuotaScope::Model)).unwrap_or(QuotaScope::Member)
        }
        Refused::ModelUnavailable => QuotaScope::Member,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Claude, Harness as _};

    #[test]
    fn model_buckets_accept_picks_versions_and_efforts_but_not_guesses() {
        for model in
            ["opus", "OPUS[1m]", "claude-opus-5-5", "claude-opus-4-6-20260101", "opus-5.5:high", "opus[1m]:max"]
        {
            assert_eq!(Claude.quota_bucket(Some(model)), Some("Opus"), "{model}");
        }
        for model in ["Fable", "claude-fable-5-1", "claude-fable-5-2-max", "fable-latest"] {
            assert_eq!(Claude.quota_bucket(Some(model)), Some("Fable"), "{model}");
        }
        for model in ["", "default", "opusplan", "fablet", "other/opus", "claude-opus-fable", "claude-fable-5-dev"] {
            assert_eq!(Claude.quota_bucket(Some(model)), None, "{model}");
        }
        assert_eq!(Claude.quota_bucket(None), None);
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
        assert_eq!(Claude.quota_scope(Some("fable"), &generic), QuotaScope::Model("Fable"));
        assert_eq!(Claude.quota_scope(None, &generic), QuotaScope::Member);
    }
}
