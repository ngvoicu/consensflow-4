//! A refused account can still report less than 100 percent used. Only the
//! reset time answers when to try it again.

use serde_json::Value;

pub(super) fn resets_at(stdout: &str, _model: Option<&str>, now_ms: u64) -> Option<u64> {
    let usage: Value = serde_json::from_str(stdout).ok()?;
    let reset = crate::record::rfc3339_ms(usage["resetsAt"].as_str()?)?;
    u64::try_from(reset).ok().filter(|&at| at > now_ms)
}

#[cfg(test)]
mod tests {
    use crate::{Grok, Harness};

    #[test]
    fn only_a_future_reset_matters() {
        let probe = Grok.quota_reset_probe().unwrap();
        assert_eq!(probe.args, ["--no-auto-update", "--no-leader", "usage", "--json"]);
        let usage =
            r#"{"status":"ok","usedPercent":56.3,"resetsAt":"2027-01-05T14:07:05Z","payAsYouGo":{"mode":"off"}}"#;
        let at = crate::record::iso_ms("2027-01-05T14:07:05Z").unwrap();
        assert_eq!((probe.parse)(usage, None, at - 1), Some(at));
        assert_eq!((probe.parse)(usage, None, at), None);
        assert_eq!((probe.parse)(usage, Some("model"), at + 1), None);
        let no_percent = r#"{"resetsAt":"2027-01-05T16:07:05+02:00"}"#;
        assert_eq!((probe.parse)(no_percent, Some("model"), 1), Some(at));
        for bad in ["", "broken", r#"{"usedPercent":100}"#, r#"{"resetsAt":"bad"}"#] {
            assert_eq!((probe.parse)(bad, None, 1), None);
        }
    }
}
