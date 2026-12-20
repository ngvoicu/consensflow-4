//! Per-host quota views. Use opaque scope keys and display labels only. Never include
//! credentials, raw account identifiers or harness diagnostics in these frames.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum QuotaSupportKind {
    ActivePoll,
    PassiveLive,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum QuotaReadingStatus {
    Measured,
    Unknown,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum QuotaFreshness {
    Fresh,
    Stale,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct QuotaWindowView {
    pub id: String,
    pub label: String,
    /// Percentage consumed, from 0 to 100 inclusive.
    pub used_pct: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub resets_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub window_minutes: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct QuotaThresholdRule {
    /// Stable, non-secret identifier for one verified usage scope.
    pub scope_key: String,
    #[serde(default)]
    pub enabled: bool,
    /// Pause new assignments at this percentage consumed (1 to 99 inclusive).
    pub threshold_pct: u8,
}

pub fn validate_quota_threshold(scope_key: &str, threshold_pct: u8) -> Result<(), &'static str> {
    if scope_key.is_empty() || scope_key.len() > 160 || scope_key.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("quota scope must be 1 to 160 bytes without whitespace or control characters");
    }
    if !(1..=99).contains(&threshold_pct) {
        return Err("quota threshold must be between 1 and 99 percent used");
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct QuotaSourceView {
    pub scope_key: String,
    pub harness: String,
    pub provider: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub profile_label: Option<String>,
    pub billing_mode: String,
    pub support: QuotaSupportKind,
    pub status: QuotaReadingStatus,
    pub freshness: QuotaFreshness,
    /// Highest consumption across active windows. Absent for unknown or unsupported readings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub used_pct: Option<f64>,
    pub windows: Vec<QuotaWindowView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub next_reset_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub observed_at_ms: Option<u64>,
    pub threshold: QuotaThresholdRule,
    pub at_threshold: bool,
    /// Safe explanation for a stale, unknown or unsupported reading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub detail: Option<String>,
    pub can_refresh: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct QuotaCapabilityView {
    pub harness: String,
    pub display_name: String,
    pub support: QuotaSupportKind,
    pub source: String,
    pub account_modes: String,
    pub windows: String,
    pub freshness_rule: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct QuotaStatusView {
    pub sources: Vec<QuotaSourceView>,
    pub capabilities: Vec<QuotaCapabilityView>,
    #[ts(type = "number")]
    pub updated_at_ms: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thresholds_default_off_and_validate_scope_bytes_and_percent() {
        let rule: QuotaThresholdRule = serde_json::from_str(r#"{"scopeKey":"codex:work","thresholdPct":90}"#).unwrap();
        assert!(!rule.enabled);
        for pct in [1, 80, 90, 99] {
            assert!(validate_quota_threshold(&"é".repeat(80), pct).is_ok());
        }
        for pct in [0, 100, 255] {
            assert!(validate_quota_threshold(&rule.scope_key, pct).is_err());
        }
        for key in ["", "a b", "a\u{a0}b", "a\0b", "a\nb", &"é".repeat(81)] {
            assert!(validate_quota_threshold(key, 80).is_err());
        }
    }
}
