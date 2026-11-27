use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DesktopLeaseHolder {
    pub lease_id: String,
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
