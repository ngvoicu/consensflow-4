//! Measurements exposed by the harness itself. The host decides when to refresh or expire
//! samples. Scope keys are local to the same host and verified harness profile.

use sha2::{Digest as _, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaSupport {
    ActivePoll,
    PassiveLive,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillingMode {
    Subscription,
    ApiKey,
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuotaWindow {
    pub id: String,
    pub label: String,
    pub used_pct: f64,
    pub resets_at_ms: Option<u64>,
    pub window_minutes: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuotaSourceReading {
    pub scope_key: String,
    pub harness: &'static str,
    pub provider: &'static str,
    pub label: String,
    pub profile_label: Option<String>,
    pub billing_mode: BillingMode,
    pub windows: Vec<QuotaWindow>,
    pub observed_at_ms: u64,
    pub detail: Option<String>,
    pub recovery_allowed: bool,
}

/// Length-prefix each component to keep account and workspace boundaries unambiguous.
pub(crate) fn scope_hash(parts: &[&str]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    format!("{:x}", hash.finalize())[..16].to_owned()
}

pub(crate) fn unix_ms(seconds: &serde_json::Value) -> Option<u64> {
    seconds.as_u64()?.checked_mul(1000).filter(|ms| *ms > 0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuotaCapabilitySpec {
    pub harness: &'static str,
    pub support: QuotaSupport,
    pub source: &'static str,
    pub account_modes: &'static str,
    pub windows: &'static str,
    pub freshness: &'static str,
}

const fn unsupported(harness: &'static str) -> QuotaCapabilitySpec {
    QuotaCapabilitySpec {
        harness,
        support: QuotaSupport::Unsupported,
        source: "No verified quota reader",
        account_modes: "Unknown for all modes",
        windows: "None",
        freshness: "Always unknown",
    }
}

pub const CAPABILITY_MATRIX: &[QuotaCapabilitySpec] = &[
    QuotaCapabilitySpec {
        harness: "codex",
        support: QuotaSupport::ActivePoll,
        source: "codex app-server account/read + account/rateLimits/read",
        account_modes: "ChatGPT only. API key, Bedrock, GCP and signed out have no measured budget.",
        windows: "Primary and secondary per limit ID, durations reported by Codex",
        freshness: "Successful account and limits poll. Refresh after reset or expiry. Failed polls are unknown.",
    },
    QuotaCapabilitySpec {
        harness: "agy",
        support: QuotaSupport::ActivePoll,
        source: "agy usage --json",
        account_modes: "Successful quota groups only. Billing unspecified. API key errors and signed out are unknown.",
        windows: "Enabled Gemini and Claude/GPT buckets, including 5 hours and weekly",
        freshness: "Successful usage poll. Refresh after reset or expiry. Failed polls are unknown.",
    },
    QuotaCapabilitySpec {
        harness: "claude",
        support: QuotaSupport::PassiveLive,
        source: "Claude Code statusLine rate_limits and explicit on-demand Check usage (rate_limit_event)",
        account_modes: "Subscription windows only. API keys and gateway spend limits are unknown.",
        windows: "5 hours and 7 days, independently optional",
        freshness:
            "Live after Claude turns or on demand. Never polled automatically. Stale after 15 minutes until reset.",
    },
    unsupported("pi"),
    unsupported("devin"),
    unsupported("muse"),
    unsupported("grok"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exactly_one_capability_per_harness_and_only_verified_readers() {
        let harnesses = crate::all();
        assert_eq!(CAPABILITY_MATRIX.len(), harnesses.len());
        for harness in harnesses {
            let id = harness.id();
            let spec = CAPABILITY_MATRIX.iter().find(|spec| spec.harness == id).unwrap();
            let expected = match id {
                "codex" | "agy" => QuotaSupport::ActivePoll,
                "claude" => QuotaSupport::PassiveLive,
                "pi" | "devin" | "muse" | "grok" => QuotaSupport::Unsupported,
                _ => panic!("missing quota policy for {id}"),
            };
            assert_eq!(spec.support, expected);
            assert!([spec.source, spec.account_modes, spec.windows, spec.freshness].iter().all(|s| !s.is_empty()));
        }
    }
}
