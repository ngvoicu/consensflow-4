//! Codex app-server subscription measurements. Only allowlisted response fields leave the
//! adapter. In particular, JSON-RPC errors may include credentials or personal information.

use serde_json::{json, Value};

use crate::models::{Ended, Step};
use crate::quota::{scope_hash, unix_ms, BillingMode, QuotaSourceReading, QuotaWindow};

/// The host runs this conversation under a single deadline, including initialization.
pub struct CodexQuotaRead {
    pub program: String,
    pub args: Vec<String>,
    pub bound_ms: u64,
    pub exchange: CodexQuotaExchange,
}

pub fn quota_read() -> CodexQuotaRead {
    CodexQuotaRead {
        program: "codex".to_owned(),
        args: vec!["app-server".to_owned()],
        bound_ms: 15_000,
        exchange: CodexQuotaExchange::default(),
    }
}

const ACCOUNT_ID: u64 = 2;
const LIMITS_ID: u64 = 3;

/// Keep raw replies private to the exchange. No diagnostics from stdout or stderr are returned.
#[derive(Default)]
pub struct CodexQuotaExchange {
    awaited: u64,
    account: Value,
    limits: Option<Value>,
}

impl CodexQuotaExchange {
    pub fn start(&mut self) -> Vec<String> {
        *self = Self { awaited: super::INITIALIZE_ID, ..Self::default() };
        vec![super::initialize_request()]
    }

    pub fn line(&mut self, line: &str) -> Result<Step, String> {
        let Ok(mut reply) = serde_json::from_str::<Value>(line) else { return Ok(Step::Read) };
        if self.limits.is_some() || reply["id"] != self.awaited || reply.get("method").is_some() {
            return Ok(Step::Read);
        }
        if !reply["error"].is_null() || !reply["result"].is_object() {
            return Err("codex app-server could not read quota".to_owned());
        }
        match self.awaited {
            super::INITIALIZE_ID => {
                self.awaited = ACCOUNT_ID;
                Ok(Step::Write(vec![
                    json!({"method":"initialized"}).to_string(),
                    json!({"id":ACCOUNT_ID,"method":"account/read","params":{}}).to_string(),
                ]))
            }
            ACCOUNT_ID => {
                self.account = reply["result"].take();
                // Only ChatGPT accounts have subscription windows. An unsupported limits call
                // must not obscure a confirmed API key or signed-out account.
                if self.account["account"]["type"] != "chatgpt" {
                    self.limits = Some(Value::Null);
                    return Ok(Step::Done);
                }
                self.awaited = LIMITS_ID;
                Ok(Step::Write(vec![json!({
                    "id":LIMITS_ID, "method":"account/rateLimits/read",
                    "params":{"excludeResetCreditDetails":true}
                })
                .to_string()]))
            }
            LIMITS_ID => {
                self.limits = Some(reply["result"].take());
                Ok(Step::Done)
            }
            _ => Ok(Step::Read),
        }
    }

    pub fn finish(self, ended: &Ended, now_ms: u64) -> Result<CodexQuotaProbe, String> {
        if let Some(limits) = self.limits {
            return Ok(parse_codex_quota(&self.account, &limits, now_ms));
        }
        // A failed limits read cannot undo a verified account switch.
        if let Some(SubscriptionIdentity { scope_key, profile_label, .. }) =
            subscription_identity(&self.account["account"])
        {
            return Ok(CodexQuotaProbe::SubscriptionLimitsUnavailable { scope_key, profile_label });
        }
        if ended.by_itself {
            Err("codex app-server ended before answering".to_owned())
        } else {
            Err("codex app-server quota read timed out".to_owned())
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum CodexQuotaProbe {
    Subscription(Vec<QuotaSourceReading>),
    SubscriptionLimitsUnavailable { scope_key: String, profile_label: Option<String> },
    NonSubscription { billing_mode: BillingMode, detail: &'static str },
    Unauthenticated,
    Unknown,
}

/// Accept both app-server replies and the result objects inside them.
fn result(reply: &Value) -> Option<&Value> {
    if reply.get("error").is_some_and(|error| !error.is_null()) {
        return None;
    }
    Some(reply.get("result").unwrap_or(reply))
}

fn field<'a>(object: &'a Value, camel: &str, snake: &str) -> &'a Value {
    object.get(camel).unwrap_or(&object[snake])
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn plan_label(plan: &Value) -> Option<String> {
    let label = match text(plan)?.to_ascii_lowercase().as_str() {
        "free" => "Free",
        "go" => "Go",
        "plus" => "Plus",
        "pro" => "Pro",
        "team" => "Team",
        "business" => "Business",
        "enterprise" => "Enterprise",
        "edu" => "Edu",
        _ => return None,
    };
    Some(label.to_owned())
}

struct SubscriptionIdentity<'a> {
    scope_key: String,
    profile_label: Option<String>,
    private_fields: [&'a str; 3],
}

fn subscription_identity(account: &Value) -> Option<SubscriptionIdentity<'_>> {
    if account["type"] != "chatgpt" {
        return None;
    }
    let user = text(field(account, "userId", "user_id"));
    let email = text(&account["email"]);
    let workspace = text(field(account, "workspaceName", "workspace_name"));
    if user.is_none() && email.is_none() {
        return None;
    }
    let private_fields = [user.unwrap_or_default(), email.unwrap_or_default(), workspace.unwrap_or_default()];
    Some(SubscriptionIdentity {
        scope_key: format!("codex:sub:{}", scope_hash(&private_fields)),
        profile_label: plan_label(field(account, "planType", "plan_type")),
        private_fields,
    })
}

fn window(snapshot: &Value, id: &str, label: &str) -> Option<QuotaWindow> {
    let window = snapshot.get(id)?;
    let used = field(window, "usedPercent", "used_percent").as_f64().filter(|n| n.is_finite())?;
    let minutes = field(window, "windowDurationMins", "window_duration_mins").as_u64();
    Some(QuotaWindow {
        id: id.to_owned(),
        label: label.to_owned(),
        used_pct: used.clamp(0.0, 100.0),
        resets_at_ms: unix_ms(field(window, "resetsAt", "resets_at")),
        window_minutes: minutes.and_then(|m| u32::try_from(m).ok()).filter(|m| *m > 0),
    })
}

pub fn parse_codex_quota(account_resp: &Value, limits_resp: &Value, now_ms: u64) -> CodexQuotaProbe {
    let Some(reply) = result(account_resp) else { return CodexQuotaProbe::Unknown };
    let account = &reply["account"];
    match account["type"].as_str() {
        Some("chatgpt") => {}
        Some("apiKey") => {
            return CodexQuotaProbe::NonSubscription { billing_mode: BillingMode::ApiKey, detail: "API key billing" }
        }
        Some("amazonBedrock" | "gcp") => {
            return CodexQuotaProbe::NonSubscription {
                billing_mode: BillingMode::Unknown,
                detail: "Cloud provider billing",
            }
        }
        None if account.is_null() => return CodexQuotaProbe::Unauthenticated,
        _ => return CodexQuotaProbe::Unknown,
    }
    let Some(limits) = result(limits_resp) else { return CodexQuotaProbe::Unknown };
    let Some(identity) = subscription_identity(account) else {
        return CodexQuotaProbe::Unknown;
    };
    let ordinary_allowed = field(limits, "ordinaryUsageAllowed", "ordinary_usage_allowed").as_bool();
    let mut readings = Vec::new();
    let mut add = |key: &str, snapshot: &Value| {
        let id = text(field(snapshot, "limitId", "limit_id")).unwrap_or(key);
        if id.len() > 100 || !id.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c)) {
            return;
        }
        let windows: Vec<_> = [window(snapshot, "primary", "Primary"), window(snapshot, "secondary", "Secondary")]
            .into_iter()
            .flatten()
            .collect();
        if windows.is_empty() {
            return;
        }
        let private = |s: &str| {
            s.contains('@')
                || s.contains("sk-")
                || identity.private_fields.iter().any(|id| !id.is_empty() && s.contains(id))
        };
        let (scope_key, label) = if id == "codex" {
            (identity.scope_key.clone(), "Codex")
        } else {
            if private(id) {
                return;
            }
            let name = text(field(snapshot, "limitName", "limit_name"))
                .filter(|s| !private(s) && s.len() <= 100 && !s.chars().any(char::is_control))
                .unwrap_or(id);
            (format!("{}:{id}", identity.scope_key), name)
        };
        readings.push(QuotaSourceReading {
            scope_key,
            harness: "codex",
            provider: "codex",
            label: label.to_owned(),
            profile_label: identity
                .profile_label
                .clone()
                .or_else(|| plan_label(field(snapshot, "planType", "plan_type"))),
            billing_mode: BillingMode::Subscription,
            windows,
            observed_at_ms: now_ms,
            detail: None,
            recovery_allowed: if id == "codex" {
                ordinary_allowed == Some(true)
            } else {
                ordinary_allowed != Some(false)
            },
        });
    };
    if let Some(by_id) =
        field(limits, "rateLimitsByLimitId", "rate_limits_by_limit_id").as_object().filter(|map| !map.is_empty())
    {
        for (key, snapshot) in by_id {
            add(key, snapshot);
        }
    } else {
        add("codex", field(limits, "rateLimits", "rate_limits"));
    }
    if readings.is_empty() {
        return CodexQuotaProbe::SubscriptionLimitsUnavailable {
            scope_key: identity.scope_key,
            profile_label: identity.profile_label,
        };
    }
    readings.sort_by(|a, b| a.scope_key.cmp(&b.scope_key));
    readings.dedup_by(|a, b| a.scope_key == b.scope_key);
    CodexQuotaProbe::Subscription(readings)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account() -> Value {
        json!({"account":{"type":"chatgpt","email":"private@example.org","userId":"private-id",
            "workspaceName":"private-workspace","planType":"pro"},"requiresOpenaiAuth":true})
    }

    fn limits() -> Value {
        json!({
            "rateLimits":{"limitId":"codex","primary":{"usedPercent":1}},
            "rateLimitsByLimitId":{
                "codex":{
                    "limitId":"codex","limitName":null,
                    "primary":{"usedPercent":80,"windowDurationMins":300,"resetsAt":1796724000},
                    "secondary":{"usedPercent":89.5,"windowDurationMins":10080,"resetsAt":1796824000},
                    "credits":{"balance":"private-balance"}
                },
                "codex-spark":{"limitId":"codex-spark","limitName":"Spark",
                    "primary":{"usedPercent":104,"windowDurationMins":300},"secondary":null}
            }
        })
    }

    fn readings(account: &Value, limits: &Value) -> Vec<QuotaSourceReading> {
        let CodexQuotaProbe::Subscription(readings) = parse_codex_quota(account, limits, 123) else {
            panic!("expected measured subscription")
        };
        readings
    }

    fn sent(lines: Vec<String>) -> Vec<Value> {
        lines.iter().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    #[test]
    fn exchange_asks_only_for_account_and_limits_in_order() {
        let mut read = quota_read();
        assert_eq!(read.program, "codex");
        assert_eq!(read.args, ["app-server"]);
        assert_eq!(read.bound_ms, 15_000);
        let exchange = &mut read.exchange;
        assert_eq!(
            sent(exchange.start()),
            [json!({"id":1,"method":"initialize","params":{
                "clientInfo":{"name":"consensflow","version":env!("CARGO_PKG_VERSION")},
                "capabilities":{"experimentalApi":true}
            }})]
        );
        for line in ["not JSON", r#"{"method":"notice"}"#, r#"{"id":2,"result":{}}"#, r#"{"id":1,"method":"request"}"#]
        {
            assert_eq!(exchange.line(line), Ok(Step::Read));
        }
        let Step::Write(lines) = exchange.line(r#"{"id":1,"result":{}}"#).unwrap() else { panic!() };
        assert_eq!(sent(lines), [json!({"method":"initialized"}), json!({"id":2,"method":"account/read","params":{}})]);
        let Step::Write(lines) = exchange.line(&json!({"id":2,"result":account()}).to_string()).unwrap() else {
            panic!()
        };
        assert_eq!(
            sent(lines),
            [json!({"id":3,"method":"account/rateLimits/read","params":{"excludeResetCreditDetails":true}})]
        );
        assert_eq!(exchange.line(&json!({"id":3,"result":limits()}).to_string()), Ok(Step::Done));
        assert_eq!(exchange.line(r#"{"id":3,"result":{}}"#), Ok(Step::Read));
        assert_eq!(read.exchange.finish(&Ended::default(), 123), Ok(parse_codex_quota(&account(), &limits(), 123)));
    }

    #[test]
    fn exchange_stops_at_non_subscription_accounts() {
        for account in [json!({"account":{"type":"apiKey"}}), json!({"account":null})] {
            let mut exchange = CodexQuotaExchange::default();
            exchange.start();
            exchange.line(r#"{"id":1,"result":{}}"#).unwrap();
            assert_eq!(exchange.line(&json!({"id":2,"result":account}).to_string()), Ok(Step::Done));
            assert_eq!(exchange.finish(&Ended::default(), 0), Ok(parse_codex_quota(&account, &Value::Null, 0)));
        }
    }

    #[test]
    fn limits_rpc_error_timeout_and_eof_keep_the_verified_account_without_diagnostics() {
        let switched = json!({"account":{"type":"chatgpt","email":"private-b@example.org",
            "userId":"private-b-id","workspaceName":"private-b-workspace","planType":"team"}});
        let measured = readings(&switched, &limits());
        assert_ne!(measured[0].scope_key, readings(&account(), &limits())[0].scope_key);
        let expected = CodexQuotaProbe::SubscriptionLimitsUnavailable {
            scope_key: measured[0].scope_key.clone(),
            profile_label: Some("Team".to_owned()),
        };
        for (rpc_error, by_itself) in [(true, true), (false, false), (false, true)] {
            let mut exchange = CodexQuotaExchange::default();
            exchange.start();
            exchange.line(r#"{"id":1,"result":{}}"#).unwrap();
            let step = exchange.line(&json!({"id":2,"result":switched}).to_string()).unwrap();
            assert!(matches!(step, Step::Write(_)));
            if rpc_error {
                let error = exchange.line(r#"{"id":3,"error":{"message":"private RPC failure"}}"#).unwrap_err();
                assert_eq!(error, "codex app-server could not read quota");
            }
            let ended = Ended { by_itself, stderr: "private diagnostic".to_owned(), ..Ended::default() };
            let probe = exchange.finish(&ended, 123).unwrap();
            assert!(!format!("{probe:?}").contains("private"));
            assert_eq!(probe, expected);
        }
    }

    #[test]
    fn failed_or_unverified_account_reads_cannot_supply_a_subscription_identity() {
        let mut exchange = CodexQuotaExchange::default();
        exchange.start();
        exchange.line(r#"{"id":1,"result":{}}"#).unwrap();
        let error = exchange.line(r#"{"id":2,"error":{"message":"private secret"}}"#).unwrap_err();
        assert_eq!(error, "codex app-server could not read quota");
        let ended = Ended { by_itself: true, stderr: "private secret".to_owned(), ..Ended::default() };
        assert_eq!(exchange.finish(&ended, 0).unwrap_err(), "codex app-server ended before answering");
        // Even an incomplete exchange carrying an identifier needs an explicit ChatGPT account.
        let incomplete = CodexQuotaExchange {
            account: json!({"account":{"type":"apiKey","email":"private@example.org"}}),
            ..Default::default()
        };
        assert!(incomplete.finish(&ended, 0).is_err());
        let mut exchange = CodexQuotaExchange::default();
        exchange.start();
        exchange.line(r#"{"id":1,"result":{}}"#).unwrap();
        exchange.line(r#"{"id":2,"result":{"account":{"type":"chatgpt","workspaceName":"private"}}}"#).unwrap();
        let timeout = exchange.finish(&Ended::default(), 0).unwrap_err();
        assert!(timeout.contains("timed out"));
    }

    #[test]
    fn subscription_buckets_share_a_private_account_prefix_and_keep_their_own_windows() {
        let mut acc = account();
        let data = limits();
        let samples = readings(&acc, &data);
        assert_eq!(samples.len(), 2);
        let default = &samples[0];
        assert_eq!(default.observed_at_ms, 123);
        assert_eq!(default.profile_label.as_deref(), Some("Pro"));
        assert_eq!(default.billing_mode, BillingMode::Subscription);
        assert_eq!(default.windows[0].used_pct, 80.0);
        assert_eq!(default.windows[0].resets_at_ms, Some(1796724000000));
        assert_eq!(default.windows[1].used_pct, 89.5);
        assert_eq!(default.windows[1].window_minutes, Some(10080));
        assert_eq!(default.scope_key.strip_prefix("codex:sub:").unwrap().len(), 16);
        assert_eq!(samples[1].scope_key, format!("{}:codex-spark", default.scope_key));
        assert_eq!(samples[1].label, "Spark");
        assert_eq!(samples[1].windows[0].used_pct, 100.0);
        assert!(!format!("{samples:?}").contains("private"));
        assert_eq!(readings(&acc, &data), samples);
        acc["account"]["workspaceName"] = "other".into();
        acc["account"]["planType"] = "team".into();
        let team = readings(&acc, &data);
        assert_eq!(team[0].profile_label.as_deref(), Some("Team"));
        assert_ne!(team[0].scope_key, default.scope_key);
    }

    #[test]
    fn fallback_accepts_snake_case_and_email_only_accounts() {
        let acc = json!({"account":{"type":"chatgpt","email":"private@example.org"}});
        let data = json!({"rate_limits_by_limit_id":{}, "rate_limits":{
            "limit_id":"extra","limit_name":"Other","plan_type":"business",
            "primary":{"used_percent":-1, "window_duration_mins":15,"resets_at":1796724000},
            "secondary":{"used_percent":null}
        }});
        let samples = readings(&acc, &data);
        let sample = &samples[0];
        assert!(sample.scope_key.ends_with(":extra"));
        assert_eq!(sample.profile_label.as_deref(), Some("Business"));
        assert_eq!(sample.label, "Other");
        assert_eq!(sample.windows.len(), 1);
        assert_eq!(sample.windows[0].used_pct, 0.0);
        assert_eq!(sample.windows[0].window_minutes, Some(15));
        assert_eq!(sample.windows[0].resets_at_ms, Some(1796724000000));
    }

    #[test]
    fn no_subscription_or_no_evidence_never_fabricates_a_percentage() {
        for mode in ["apiKey", "amazonBedrock", "gcp"] {
            let acc = json!({"account":{"type":mode}});
            let CodexQuotaProbe::NonSubscription { billing_mode, .. } = parse_codex_quota(&acc, &limits(), 0) else {
                panic!()
            };
            assert_eq!(billing_mode, if mode == "apiKey" { BillingMode::ApiKey } else { BillingMode::Unknown });
        }
        for acc in [json!({"account":null}), json!({})] {
            assert_eq!(parse_codex_quota(&acc, &limits(), 0), CodexQuotaProbe::Unauthenticated);
        }
        let error = json!({"error":{"message":"private secret"}});
        for acc in [error.clone(), json!({"account":{"type":"future"}}), json!({"account":{"type":"chatgpt"}})] {
            assert_eq!(parse_codex_quota(&acc, &limits(), 0), CodexQuotaProbe::Unknown);
        }
        assert_eq!(parse_codex_quota(&account(), &error, 0), CodexQuotaProbe::Unknown);
        for data in [json!({}), json!({"rateLimits":{"primary":{"usedPercent":"?"}}})] {
            assert!(matches!(
                parse_codex_quota(&account(), &data, 0),
                CodexQuotaProbe::SubscriptionLimitsUnavailable { ref scope_key, ref profile_label }
                    if scope_key.starts_with("codex:sub:") && profile_label.as_deref() == Some("Pro")
            ));
        }
    }
}
