//! Per-host capability settings (`Browser Use` / `Computer Use`), 6-harness verification view,
//! authenticated CF4 browser handover/viewer contracts, and single vendor-neutral browser control
//! wire types (`BCU-07`, `BCU-08`).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The two per-host agent capabilities configured in host Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum CapabilityKind {
    BrowserUse,
    ComputerUse,
}

impl CapabilityKind {
    pub const ALL: [Self; 2] = [Self::BrowserUse, Self::ComputerUse];

    pub const fn word(self) -> &'static str {
        match self {
            Self::BrowserUse => "browserUse",
            Self::ComputerUse => "computerUse",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "browserUse" | "browser_use" | "browser-use" => Some(Self::BrowserUse),
            "computerUse" | "computer_use" | "computer-use" => Some(Self::ComputerUse),
            _ => None,
        }
    }
}

/// Per-host choice for one capability: keep the harness's native integration or use ConsensFlow's
/// host-managed integration (no separate `Disabled` mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum CapabilityMode {
    #[default]
    Native,
    ConsensFlow,
}

impl CapabilityMode {
    pub const ALL: [Self; 2] = [Self::Native, Self::ConsensFlow];

    pub const fn word(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::ConsensFlow => "consensflow",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "native" => Some(Self::Native),
            "consensflow" => Some(Self::ConsensFlow),
            _ => None,
        }
    }
}

/// Persisted per-host capability settings (`app_settings['host_capabilities']`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HostCapabilitiesSettings {
    #[serde(default)]
    pub browser_use: CapabilityMode,
    #[serde(default)]
    pub computer_use: CapabilityMode,
    #[serde(default)]
    #[ts(type = "number")]
    pub revision: u64,
}

/// Observed verification / usability state for one `(harness, capability)` row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum HarnessCapabilityState {
    Enabled,
    Working,
    Unverified,
    Unavailable,
    Unsupported,
}

/// Which integration a newly launched terminal for this harness actually receives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum HarnessEffectiveIntegration {
    Native,
    ConsensFlow,
    None,
}

/// One row in the host's 6-harness × 2-capability (12-row) status table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HarnessCapabilityRow {
    pub harness: String,
    pub capability: CapabilityKind,
    pub chosen: CapabilityMode,
    pub effective_integration: HarnessEffectiveIntegration,
    pub machine_label: String,
    pub state: HarnessCapabilityState,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub remediation: Option<String>,
    #[serde(default)]
    pub needs_relaunch: bool,
    #[serde(default)]
    pub detected_conflicts: Vec<String>,
}

/// Runtime provisioning & readiness state of ConsensFlow's host-private browser automation runtime
/// (`m-5361` Choice B).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum BrowserRuntimeState {
    Ready,
    MissingNode,
    MissingNpm,
    MissingRuntime,
    MissingBrowser,
    RevisionMismatch,
    Provisioning,
    Failed,
}

/// Distribution backing persistent signed-in CF4 browser sessions (`ManualOnly` &
/// `ControlledPersistent`) on this host (`m-5361` G1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum PersistentBrowserKind {
    VendorSigned,
    CftTrustedOnly,
    Unavailable,
}

/// Compact runtime, auto-provisioning, and persistent browser distribution snapshot for this host
/// (`m-5361`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BrowserRuntimeStatusView {
    pub state: BrowserRuntimeState,
    pub can_auto_provision: bool,
    pub pinned_playwright_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub installed_playwright_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_chromium_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub installed_chromium_revision: Option<String>,
    pub persistent_browser_kind: PersistentBrowserKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub persistent_browser_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub persistent_browser_notice: Option<String>,
    #[serde(default)]
    pub disposable_verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub manual_prerequisite: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub detail: Option<String>,
}

/// Complete per-host capability settings & 12-row verification snapshot returned by
/// `HostRequest::HostCapabilitiesGet`, `HostCapabilitiesSet`, `HostCapabilitiesVerify`, and
/// `HostBrowserProvision`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HostCapabilitiesView {
    pub settings: HostCapabilitiesSettings,
    pub rows: Vec<HarnessCapabilityRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub verified_at_ms: Option<u64>,
    pub host_platform: String,
    pub is_headless: bool,
    pub auth_browser_supported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub browser_runtime: Option<BrowserRuntimeStatusView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub computer_runtime: Option<crate::desktop::DesktopReadinessView>,
}

/// Lifecycle state of the host's CF4-managed persistent authenticated browser session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum BrowserAuthState {
    #[default]
    Idle,
    AwaitingLogin,
    Authenticated,
    Expired,
    Stopped,
}

/// One live agent waiting for owner sign-in on the host-shared CF4 browser profile (`m-5611`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BrowserLoginRequester {
    #[ts(type = "number")]
    pub project_id: i64,
    pub project_slug: String,
    pub member: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub task_id: Option<String>,
    pub reason: String,
}

/// One host-scoped pending login request merged by `(host, profile, origin)` (`m-5611`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BrowserLoginRequestView {
    pub id: String,
    pub host_label: String,
    pub origin: String,
    pub url: String,
    pub requesters: Vec<BrowserLoginRequester>,
    #[ts(type = "number")]
    pub created_at_ms: u64,
    #[ts(type = "number")]
    pub expires_at_ms: u64,
}

/// Owner-facing status snapshot of the host-shared authenticated CF4 browser handover session.
///
/// `same_user_notice` carries a plain-language boundary notice stating logins are shared across
/// projects on this host and that other same-user processes could observe the profile or display
/// (`m-4556`, `m-5229`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BrowserAuthSessionView {
    pub state: BrowserAuthState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub same_user_notice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub persistent_browser_kind: Option<PersistentBrowserKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub persistent_browser_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub persistent_browser_notice: Option<String>,
    pub interactive_viewer_available: bool,
    pub viewer_token_active: bool,
    #[ts(type = "number")]
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<BrowserLoginRequestView>>", optional)]
    pub pending_login_requests: Vec<BrowserLoginRequestView>,
}

/// Active interactive remote browser viewer session (e.g. headless Linux Xvnc-over-SSH stream).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BrowserViewerView {
    pub viewer_id: String,
    pub active: bool,
    pub width: u16,
    pub height: u16,
}

/// Owner input forwarded over the authenticated SSH channel to a remote interactive browser viewer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export)]
pub enum BrowserViewerInputEvent {
    MouseMove {
        x: u16,
        y: u16,
    },
    MouseButton {
        x: u16,
        y: u16,
        button: u8,
        pressed: bool,
    },
    Wheel {
        x: u16,
        y: u16,
        dx: i32,
        dy: i32,
    },
    Key {
        key: String,
        pressed: bool,
        #[serde(default)]
        modifiers: u8,
    },
    Text {
        text: String,
    },
    Resize {
        width: u16,
        height: u16,
    },
}

/// Browser target selected for a single CF4 Browser tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum BrowserTarget {
    #[default]
    Isolated,
    Authenticated,
}

/// Vendor-neutral operation accepted by the single CF4 Browser control interface (`eval-bcu-04`).
/// Never exposes arbitrary script execution, raw CDP endpoints, or host profile paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "action", rename_all = "camelCase")]
#[ts(export)]
pub enum BrowserAction {
    Open {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        viewport: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        color_scheme: Option<String>,
    },
    Inspect,
    Click {
        element_ref: String,
    },
    Fill {
        element_ref: String,
        value: String,
    },
    Press {
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        element_ref: Option<String>,
    },
    Wait {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        selector: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        timeout_ms: Option<u32>,
    },
    SelectTab {
        tab_ref: String,
    },
    CloseTab {
        tab_ref: String,
    },
    CloseSession,
    /// Requests owner sign-in on this host's shared CF4 browser profile for `url` (`m-5611`).
    RequestLogin {
        url: String,
        reason: String,
    },
}

/// Maximum UTF-8 byte length of a `BrowserAction::Press` key / chord.
pub const MAX_BROWSER_PRESS_KEY_BYTES: usize = 64;
/// Maximum UTF-8 byte length of a browser `element_ref`.
pub const MAX_BROWSER_ELEMENT_REF_BYTES: usize = 128;

/// Playwright's modifier keys in canonical spelling: the only keys a `press` chord may hold
/// down before its base key.
const BROWSER_PRESS_MODIFIERS: [&str; 5] = ["Shift", "Control", "Alt", "Meta", "ControlOrMeta"];

/// Validates and canonicalizes a `BrowserAction::Press` key or modifier chord (`T-1807`, `m-5820`).
///
/// Accepts a single key name (`"Enter"`, `"a"`), `" "` for Space, `"+"` for Plus, or unique
/// modifier prefixes (`Shift`, `Control`, `Alt`, `Meta`, `ControlOrMeta`, case-insensitive, each
/// at most once, including against the base key so `Shift+Shift` is refused) joined by `+` before
/// one base key (`"Shift+Tab"`, `"Shift+ "`, `"Control++"`). Never echoes raw rejected input.
pub fn canonicalize_browser_press_key(raw: &str) -> Result<String, String> {
    let refused = || {
        format!(
            "a key is one key name or \" \" for Space, after any of Shift, Control, Alt, Meta, or ControlOrMeta \
             joined by + (e.g. \"Shift+Tab\"), at most {MAX_BROWSER_PRESS_KEY_BYTES} bytes, without other spaces or \
             control characters"
        )
    };
    if raw.is_empty() || raw.len() > MAX_BROWSER_PRESS_KEY_BYTES || raw.chars().any(char::is_control) {
        return Err(refused());
    }
    let (modifiers, base) = match (raw, raw.strip_suffix("++")) {
        ("+", _) => (None, "+"),
        (_, Some(modifiers)) => (Some(modifiers), "+"),
        _ => raw.rsplit_once('+').map_or((None, raw), |(modifiers, base)| (Some(modifiers), base)),
    };
    if !matches!(base, " " | "+") && (base.is_empty() || base.contains(char::is_whitespace)) {
        return Err(refused());
    }
    let mut chord: Vec<&str> = Vec::new();
    for written in modifiers.into_iter().flat_map(|modifiers| modifiers.split('+')) {
        let modifier =
            BROWSER_PRESS_MODIFIERS.into_iter().find(|m| m.eq_ignore_ascii_case(written)).ok_or_else(refused)?;
        if chord.contains(&modifier) {
            return Err(refused());
        }
        chord.push(modifier);
    }
    if let Some(base_mod) = BROWSER_PRESS_MODIFIERS.into_iter().find(|m| m.eq_ignore_ascii_case(base)) {
        if chord.contains(&base_mod) {
            return Err(refused());
        }
    }
    chord.push(base);
    Ok(chord.join("+"))
}

/// Validates a browser `element_ref` without echoing raw rejected input.
pub fn validate_browser_element_ref(raw: &str) -> Result<(), String> {
    if raw.is_empty()
        || raw.len() > MAX_BROWSER_ELEMENT_REF_BYTES
        || raw.bytes().any(|b| b <= 0x20 || b == 0x7f)
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("an element reference must be non-empty without spaces or control characters".to_owned());
    }
    Ok(())
}

/// Structured, compact failure diagnostics returned on browser action failure (`m-4533`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BrowserFailureDiagnostics {
    pub failing_step: String,
    #[serde(default)]
    pub console_errors: Vec<String>,
    #[serde(default)]
    pub failed_requests: Vec<String>,
    #[serde(default)]
    pub dom_changes: Vec<String>,
}

/// Bounded typed reply returned by `BoardCall::BrowserRun`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BrowserActionResult {
    pub ok: bool,
    pub target: BrowserTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tab_ref: Option<String>,
    #[serde(default)]
    pub open_tabs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    #[serde(default)]
    pub observation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub failure: Option<BrowserFailureDiagnostics>,
}

/// Strictly allowlisted diagnostic operation run privately inside `cf-host` (`m-4533`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum BrowserDiagnosticKind {
    LighthousePerformanceSeo,
    InternalTraceMetrics,
}

/// Compact typed diagnostic result returned by `BoardCall::BrowserDiagnose`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BrowserDiagnosticResult {
    pub kind: BrowserDiagnosticKind,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub performance_score: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub seo_score: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub accessibility_score: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub best_practices_score: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub lcp_ms: Option<u32>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub issues: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_mode_and_settings_wire_round_trip() {
        let default = HostCapabilitiesSettings::default();
        assert_eq!(
            default,
            HostCapabilitiesSettings {
                browser_use: CapabilityMode::Native,
                computer_use: CapabilityMode::Native,
                revision: 0
            }
        );
        let wire = serde_json::json!({
            "browserUse": "consensflow",
            "computerUse": "native",
            "revision": 3
        });
        let decoded: HostCapabilitiesSettings = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(
            decoded,
            HostCapabilitiesSettings {
                browser_use: CapabilityMode::ConsensFlow,
                computer_use: CapabilityMode::Native,
                revision: 3,
            }
        );
        assert_eq!(serde_json::to_value(decoded).unwrap(), wire);

        for mode in CapabilityMode::ALL {
            assert_eq!(CapabilityMode::from_word(mode.word()), Some(mode));
            assert_eq!(serde_json::to_value(mode).unwrap(), serde_json::json!(mode.word()));
        }
        for kind in CapabilityKind::ALL {
            assert_eq!(CapabilityKind::from_word(kind.word()), Some(kind));
            assert_eq!(serde_json::to_value(kind).unwrap(), serde_json::json!(kind.word()));
        }
    }

    #[test]
    fn browser_action_and_diagnostic_contracts_round_trip() {
        let action = BrowserAction::Open {
            url: "http://127.0.0.1:3000".to_owned(),
            viewport: Some("1280x720".to_owned()),
            color_scheme: Some("dark".to_owned()),
        };
        let encoded = serde_json::to_value(&action).unwrap();
        assert_eq!(encoded["action"], "open");
        assert_eq!(serde_json::from_value::<BrowserAction>(encoded).unwrap(), action);

        let diag = BrowserDiagnosticResult {
            kind: BrowserDiagnosticKind::LighthousePerformanceSeo,
            ok: true,
            url: Some("http://127.0.0.1:3000".to_owned()),
            performance_score: Some(98),
            seo_score: Some(100),
            accessibility_score: Some(95),
            best_practices_score: Some(96),
            lcp_ms: Some(180),
            summary: "Lighthouse completed cleanly.".to_owned(),
            issues: Vec::new(),
        };
        let diag_val = serde_json::to_value(&diag).unwrap();
        assert_eq!(diag_val["kind"], "lighthousePerformanceSeo");
        assert_eq!(serde_json::from_value::<BrowserDiagnosticResult>(diag_val).unwrap(), diag);

        let viewer_ev = BrowserViewerInputEvent::Wheel { x: 100, y: 200, dx: 0, dy: -120 };
        let ev_val = serde_json::to_value(&viewer_ev).unwrap();
        assert_eq!(ev_val["kind"], "wheel");
        assert_eq!(serde_json::from_value::<BrowserViewerInputEvent>(ev_val).unwrap(), viewer_ev);

        let press_bare = BrowserAction::Press { key: "Escape".to_owned(), element_ref: None };
        let press_bare_val = serde_json::to_value(&press_bare).unwrap();
        assert_eq!(press_bare_val, serde_json::json!({ "action": "press", "key": "Escape" }));
        assert_eq!(serde_json::from_value::<BrowserAction>(press_bare_val).unwrap(), press_bare);

        let press_targeted = BrowserAction::Press { key: "Enter".to_owned(), element_ref: Some("el-1-2".to_owned()) };
        let press_targeted_val = serde_json::to_value(&press_targeted).unwrap();
        assert_eq!(
            press_targeted_val,
            serde_json::json!({ "action": "press", "key": "Enter", "element_ref": "el-1-2" })
        );
        assert_eq!(serde_json::from_value::<BrowserAction>(press_targeted_val).unwrap(), press_targeted);

        let login = BrowserAction::RequestLogin {
            url: "https://example.com/login".to_owned(),
            reason: "Need sign-in to check staging".to_owned(),
        };
        let login_val = serde_json::to_value(&login).unwrap();
        assert_eq!(login_val["action"], "requestLogin");
        assert_eq!(serde_json::from_value::<BrowserAction>(login_val).unwrap(), login);

        let pending_req = BrowserLoginRequestView {
            id: "login-1".to_owned(),
            host_label: "Local".to_owned(),
            origin: "https://example.com".to_owned(),
            url: "https://example.com/login".to_owned(),
            requesters: vec![BrowserLoginRequester {
                project_id: 7,
                project_slug: "demo".to_owned(),
                member: "w1".to_owned(),
                task_id: Some("T-4".to_owned()),
                reason: "Need sign-in to check staging".to_owned(),
            }],
            created_at_ms: 100,
            expires_at_ms: 900_100,
        };
        let auth_with = BrowserAuthSessionView {
            state: BrowserAuthState::Idle,
            same_user_notice: None,
            persistent_browser_kind: None,
            persistent_browser_label: None,
            persistent_browser_notice: None,
            interactive_viewer_available: false,
            viewer_token_active: false,
            updated_at_ms: 100,
            pending_login_requests: vec![pending_req],
        };
        let auth_with_val = serde_json::to_value(&auth_with).unwrap();
        assert!(auth_with_val.get("pendingLoginRequests").is_some());
        assert_eq!(serde_json::from_value::<BrowserAuthSessionView>(auth_with_val).unwrap(), auth_with);

        let auth_empty = BrowserAuthSessionView { pending_login_requests: Vec::new(), ..auth_with };
        let auth_empty_val = serde_json::to_value(&auth_empty).unwrap();
        assert!(auth_empty_val.get("pendingLoginRequests").is_none());
        assert_eq!(serde_json::from_value::<BrowserAuthSessionView>(auth_empty_val).unwrap(), auth_empty);
    }

    #[test]
    fn shared_browser_press_chord_validation_rejects_duplicate_and_non_modifier_prefixes() {
        assert_eq!(canonicalize_browser_press_key("Enter").unwrap(), "Enter");
        assert_eq!(canonicalize_browser_press_key(" ").unwrap(), " ");
        assert_eq!(canonicalize_browser_press_key("+").unwrap(), "+");
        assert_eq!(canonicalize_browser_press_key("shift+ ").unwrap(), "Shift+ ");
        assert_eq!(canonicalize_browser_press_key("control++").unwrap(), "Control++");
        assert_eq!(canonicalize_browser_press_key("controlormeta+shift+Enter").unwrap(), "ControlOrMeta+Shift+Enter");

        for bad in [
            "",
            "  ",
            "Enter+Tab",
            "Space+Escape",
            "Shift+Enter+Tab",
            "Shift+",
            "+Enter",
            "++",
            "Shift+Shift",
            "Control+control",
            "Shift+Shift+Enter",
            "Shift + Enter",
            "Enter\n",
        ] {
            let err = canonicalize_browser_press_key(bad).expect_err(&format!("{bad:?} must fail"));
            assert!(!err.contains("Enter+Tab") && !err.contains("Shift+Shift"), "{err}");
        }
        assert!(validate_browser_element_ref("el-1-2").is_ok());
        assert!(validate_browser_element_ref("").is_err());
        assert!(validate_browser_element_ref("el 1").is_err());
    }
}
