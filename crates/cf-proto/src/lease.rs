use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Public view of the active Desktop Lease holder. The private renewal/release token (`lease_id`)
/// is returned only to the acquiring client in `HostResponse::DesktopLeaseGranted`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DesktopLeaseHolder {
    pub task_id: String,
    pub participant: String,
    #[ts(type = "number")]
    pub acquired_at_ms: u64,
    #[ts(type = "number")]
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DesktopLeaseWaiter {
    pub task_id: String,
    pub participant: String,
    #[ts(type = "number")]
    pub queued_at_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DesktopLeaseSnapshot {
    pub holder: Option<DesktopLeaseHolder>,
    pub queue: Vec<DesktopLeaseWaiter>,
}
