use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// State machine of the host's exclusive cross-project Desktop Lease (`[BCU-09]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum DesktopLeaseState {
    #[default]
    Idle,
    Held,
    Running,
    Stopping,
    CleanupFailed,
    StoppedLatched,
    ExternalBusy,
}

/// Public view of the active Desktop Lease holder (`[BCU-09]`). Internal grant tokens never
/// appear in public snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DesktopLeaseHolder {
    pub host_id: String,
    pub host_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_label: Option<String>,
    #[ts(type = "number")]
    pub project_id: i64,
    pub project_slug: String,
    pub member: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub action_mode: Option<String>,
    #[ts(type = "number")]
    pub acquired_at_ms: u64,
    #[ts(type = "number")]
    pub expires_at_ms: u64,
}

/// One queued admission waiter behind the current Desktop Lease holder (`[BCU-09]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DesktopLeaseWaiter {
    #[ts(type = "number")]
    pub project_id: i64,
    pub project_slug: String,
    pub member: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub task_id: Option<String>,
    #[ts(type = "number")]
    pub queued_at_ms: u64,
}

/// Authoritative host-scoped snapshot of desktop supervision, active lease ownership, stop latch,
/// and admission queue (`[BCU-09]`).
///
/// `enabled` reflects the saved per-host user choice (`app_settings['desktop_control_enabled']`,
/// default `false`), distinct from live supervision (`armed`). `recovery_needed` is a transient
/// wake hint set while an agent `DesktopRun` waits for a connected supervising UI to restore
/// supervision (`DesktopSuperviseArm { auto_restore: true }`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DesktopLeaseSnapshot {
    #[serde(default)]
    pub host_id: String,
    #[serde(default)]
    pub boot_id: String,
    #[serde(default)]
    #[ts(type = "number")]
    pub controller_epoch: u64,
    #[serde(default)]
    #[ts(type = "number")]
    pub state_revision: u64,
    #[serde(default)]
    pub state: DesktopLeaseState,
    #[serde(default)]
    pub armed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub recovery_needed: bool,
    #[serde(default)]
    pub stop_latched: bool,
    #[serde(default)]
    pub cleanup_pending: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_label: Option<String>,
    #[serde(default)]
    pub holder: Option<DesktopLeaseHolder>,
    #[serde(default)]
    pub queue: Vec<DesktopLeaseWaiter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub detail: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_lease_snapshot_and_states_round_trip() {
        for (state, wire) in [
            (DesktopLeaseState::Idle, "idle"),
            (DesktopLeaseState::Held, "held"),
            (DesktopLeaseState::Running, "running"),
            (DesktopLeaseState::Stopping, "stopping"),
            (DesktopLeaseState::CleanupFailed, "cleanupFailed"),
            (DesktopLeaseState::StoppedLatched, "stoppedLatched"),
            (DesktopLeaseState::ExternalBusy, "externalBusy"),
        ] {
            let val = serde_json::to_value(state).unwrap();
            assert_eq!(val, serde_json::json!(wire));
            assert_eq!(serde_json::from_value::<DesktopLeaseState>(val).unwrap(), state);
        }

        let snap = DesktopLeaseSnapshot {
            host_id: "host-a".into(),
            boot_id: "boot-1".into(),
            controller_epoch: 3,
            state_revision: 17,
            state: DesktopLeaseState::Running,
            armed: true,
            enabled: true,
            recovery_needed: false,
            stop_latched: false,
            cleanup_pending: false,
            session_label: Some("Aqua".into()),
            holder: Some(DesktopLeaseHolder {
                host_id: "host-a".into(),
                host_label: "Studio".into(),
                session_label: Some("Aqua".into()),
                project_id: 9,
                project_slug: "demo".into(),
                member: "w1".into(),
                task_id: Some("T-12".into()),
                action_mode: Some("semantic".into()),
                acquired_at_ms: 1000,
                expires_at_ms: 61_000,
            }),
            queue: vec![DesktopLeaseWaiter {
                project_id: 10,
                project_slug: "other".into(),
                member: "w2".into(),
                task_id: None,
                queued_at_ms: 1500,
            }],
            detail: Some("running inspectWindow".into()),
        };
        let encoded = serde_json::to_value(&snap).unwrap();
        assert_eq!(encoded["controllerEpoch"], 3);
        assert_eq!(encoded["stateRevision"], 17);
        assert_eq!(encoded["state"], "running");
        assert_eq!(encoded["enabled"], true);
        assert!(encoded.get("recoveryNeeded").is_none());
        assert_eq!(encoded["holder"]["projectSlug"], "demo");
        assert_eq!(serde_json::from_value::<DesktopLeaseSnapshot>(encoded).unwrap(), snap);

        // Backward-compatible defaults: omitted `enabled` and `recoveryNeeded` decode as `false`,
        // and `false` values are omitted on serialization.
        let default_snap = DesktopLeaseSnapshot::default();
        let default_json = serde_json::to_value(&default_snap).unwrap();
        assert!(default_json.get("enabled").is_none());
        assert!(default_json.get("recoveryNeeded").is_none());
        assert_eq!(serde_json::from_value::<DesktopLeaseSnapshot>(default_json).unwrap(), default_snap);

        let recovering = DesktopLeaseSnapshot {
            host_id: "host-a".into(),
            boot_id: "boot-1".into(),
            enabled: true,
            recovery_needed: true,
            ..DesktopLeaseSnapshot::default()
        };
        let recovering_json = serde_json::to_value(&recovering).unwrap();
        assert_eq!(recovering_json["enabled"], true);
        assert_eq!(recovering_json["recoveryNeeded"], true);
        assert_eq!(serde_json::from_value::<DesktopLeaseSnapshot>(recovering_json).unwrap(), recovering);
    }
}
