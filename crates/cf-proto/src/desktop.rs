//! Vendor-neutral Computer Use (`[BCU-09]`) wire contracts for the host `Desktop` interface,
//! agent `BoardCall::DesktopRun` operations, bounded replies, and host desktop readiness probes.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// How [`DesktopOp::SetText`] applies text to a target input control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum DesktopTextMode {
    #[default]
    Replace,
    Insert,
}

impl DesktopTextMode {
    pub const ALL: [Self; 2] = [Self::Replace, Self::Insert];

    pub const fn word(self) -> &'static str {
        match self {
            Self::Replace => "replace",
            Self::Insert => "insert",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "replace" => Some(Self::Replace),
            "insert" => Some(Self::Insert),
            _ => None,
        }
    }
}

/// Direction accepted by [`DesktopOp::Scroll`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum DesktopScrollDirection {
    Up,
    Down,
    Left,
    Right,
}

impl DesktopScrollDirection {
    pub const ALL: [Self; 4] = [Self::Up, Self::Down, Self::Left, Self::Right];

    pub const fn word(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::Right => "right",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            _ => None,
        }
    }
}

/// Typed semantic desktop operation accepted by the single CF4 Desktop control interface (`BCU-09`).
/// Never exposes arbitrary vendor schemas, browser navigation/CDP, raw screen coordinates,
/// clipboard reads, or arbitrary process launches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "op", rename_all = "camelCase")]
#[ts(export)]
pub enum DesktopOp {
    ListApps,
    ListWindows {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        app: Option<String>,
    },
    InspectWindow {
        window_handle: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        max_depth: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        max_nodes: Option<u16>,
    },
    InvokeControl {
        element_handle: String,
    },
    SetText {
        element_handle: String,
        text: String,
        #[serde(default)]
        mode: DesktopTextMode,
    },
    Scroll {
        element_handle: String,
        direction: DesktopScrollDirection,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        amount: Option<u32>,
    },
}

/// Delivery disposition reported on every [`DesktopReply`] (`eval-bcu-05`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum DesktopActionDisposition {
    #[default]
    NotDelivered,
    DeliveredVerified,
    DeliveredUnverified,
    Unknown,
}

/// Sanitized error categories returned on failed [`DesktopReply`] calls (`eval-bcu-05`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum DesktopErrorCode {
    Busy,
    Revoked,
    NoSession,
    Permission,
    Unsupported,
    StaleTarget,
    Timeout,
    Disconnected,
    CleanupPending,
    InvalidRequest,
}

/// Bounded summary of one running application returned by [`DesktopOp::ListApps`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DesktopAppView {
    pub handle: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bundle_or_exe: Option<String>,
    pub window_count: u32,
}

/// Bounded summary of one window returned by [`DesktopOp::ListWindows`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DesktopWindowView {
    pub handle: String,
    pub app_name: String,
    pub title: String,
    pub pid_birth_tag: String,
    pub focused: bool,
    pub minimized: bool,
}

/// Bounded semantic UI accessibility tree node returned by [`DesktopOp::InspectWindow`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DesktopNodeView {
    pub handle: String,
    pub role: String,
    pub label: String,
    #[serde(default)]
    pub state: Vec<String>,
    #[serde(default)]
    pub actions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub value: Option<String>,
    #[serde(default)]
    pub children: Vec<DesktopNodeView>,
}

/// Bounded typed reply returned by `BoardCall::DesktopRun`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DesktopReply {
    pub ok: bool,
    pub target_label: String,
    pub disposition: DesktopActionDisposition,
    #[serde(default)]
    pub apps: Vec<DesktopAppView>,
    #[serde(default)]
    pub windows: Vec<DesktopWindowView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub root: Option<DesktopNodeView>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub incomplete_reason: Option<String>,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error_code: Option<DesktopErrorCode>,
}

/// Content-free local probe snapshot describing Computer Use readiness on this host (`BCU-09`).
/// Carried as optional `computer_runtime` on [`crate::capabilities::HostCapabilitiesView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DesktopReadinessView {
    pub session_class: String,
    pub engine_available: bool,
    pub engine_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub engine_version: Option<String>,
    pub semantic_supported: bool,
    pub image_supported: bool,
    pub input_supported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub accessibility_granted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub screen_recording_granted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub responsible_app: Option<String>,
    pub evidence_level: String,
    #[serde(default)]
    pub relaunch_required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub remediation: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_ops_and_enums_round_trip() {
        for mode in DesktopTextMode::ALL {
            assert_eq!(DesktopTextMode::from_word(mode.word()), Some(mode));
            assert_eq!(serde_json::to_value(mode).unwrap(), serde_json::json!(mode.word()));
        }
        for dir in DesktopScrollDirection::ALL {
            assert_eq!(DesktopScrollDirection::from_word(dir.word()), Some(dir));
            assert_eq!(serde_json::to_value(dir).unwrap(), serde_json::json!(dir.word()));
        }

        let ops = [
            (DesktopOp::ListApps, "listApps"),
            (DesktopOp::ListWindows { app: Some("Calculator".into()) }, "listWindows"),
            (DesktopOp::ListWindows { app: None }, "listWindows"),
            (
                DesktopOp::InspectWindow {
                    window_handle: "win-1".into(),
                    max_depth: Some(4),
                    max_nodes: Some(128),
                },
                "inspectWindow",
            ),
            (DesktopOp::InvokeControl { element_handle: "el-1".into() }, "invokeControl"),
            (
                DesktopOp::SetText {
                    element_handle: "el-2".into(),
                    text: "hello".into(),
                    mode: DesktopTextMode::Insert,
                },
                "setText",
            ),
            (
                DesktopOp::Scroll {
                    element_handle: "el-3".into(),
                    direction: DesktopScrollDirection::Down,
                    amount: Some(3),
                },
                "scroll",
            ),
        ];
        for (op, expected_tag) in ops {
            let val = serde_json::to_value(&op).unwrap();
            assert_eq!(val["op"], expected_tag);
            assert_eq!(serde_json::from_value::<DesktopOp>(val).unwrap(), op);
        }
    }

    #[test]
    fn desktop_reply_and_readiness_round_trip() {
        let reply = DesktopReply {
            ok: true,
            target_label: "Desktop · mac-studio · Aqua".into(),
            disposition: DesktopActionDisposition::DeliveredVerified,
            apps: vec![DesktopAppView {
                handle: "app-1".into(),
                name: "Notes".into(),
                bundle_or_exe: Some("com.apple.Notes".into()),
                window_count: 2,
            }],
            windows: vec![DesktopWindowView {
                handle: "win-1".into(),
                app_name: "Notes".into(),
                title: "Scratch".into(),
                pid_birth_tag: "42:1700000000".into(),
                focused: true,
                minimized: false,
            }],
            root: Some(DesktopNodeView {
                handle: "el-root".into(),
                role: "window".into(),
                label: "Scratch".into(),
                state: vec!["focused".into()],
                actions: vec!["raise".into()],
                value: None,
                children: vec![DesktopNodeView {
                    handle: "el-btn".into(),
                    role: "button".into(),
                    label: "Save".into(),
                    state: vec!["enabled".into()],
                    actions: vec!["press".into()],
                    value: Some("Save".into()),
                    children: Vec::new(),
                }],
            }),
            truncated: true,
            incomplete_reason: Some("node limit reached".into()),
            message: "Inspected window.".into(),
            error_code: None,
        };
        let encoded = serde_json::to_value(&reply).unwrap();
        assert_eq!(encoded["targetLabel"], "Desktop · mac-studio · Aqua");
        assert_eq!(encoded["disposition"], "deliveredVerified");
        assert_eq!(serde_json::from_value::<DesktopReply>(encoded).unwrap(), reply);

        let failed = DesktopReply {
            ok: false,
            target_label: "Desktop · win-box · Session 0".into(),
            disposition: DesktopActionDisposition::NotDelivered,
            apps: Vec::new(),
            windows: Vec::new(),
            root: None,
            truncated: false,
            incomplete_reason: None,
            message: "No interactive desktop session.".into(),
            error_code: Some(DesktopErrorCode::NoSession),
        };
        let failed_val = serde_json::to_value(&failed).unwrap();
        assert_eq!(failed_val["errorCode"], "noSession");
        assert_eq!(serde_json::from_value::<DesktopReply>(failed_val).unwrap(), failed);

        let readiness = DesktopReadinessView {
            session_class: "macos-aqua".into(),
            engine_available: false,
            engine_name: "agent-desktop".into(),
            engine_version: Some("1.4.1".into()),
            semantic_supported: true,
            image_supported: false,
            input_supported: true,
            accessibility_granted: Some(false),
            screen_recording_granted: Some(false),
            responsible_app: Some("ConsensFlow".into()),
            evidence_level: "probe-only".into(),
            relaunch_required: false,
            reason: Some("Accessibility permission not granted.".into()),
            remediation: Some("Grant Accessibility to ConsensFlow in System Settings.".into()),
        };
        let r_val = serde_json::to_value(&readiness).unwrap();
        assert_eq!(r_val["sessionClass"], "macos-aqua");
        assert_eq!(r_val["accessibilityGranted"], false);
        assert_eq!(serde_json::from_value::<DesktopReadinessView>(r_val).unwrap(), readiness);
    }
}
