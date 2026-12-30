//! Per-host capability settings (`Browser Use` / `Computer Use`), 7-harness verification view,
//! authenticated CF4 browser handover/viewer contracts, and single vendor-neutral browser control
//! wire types (`BCU-07`, `BCU-08`).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::desktop::DesktopImage;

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

/// How a harness provides a native capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum NativeSourceKind {
    BuiltInAvailable,
    BuiltInEnabledGlobal,
    BuiltInEnabledProject,
    BuiltInEnabledEnv,
    Plugin,
    PersonalMcp,
}

/// Where a native source was detected, without paths or environment values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum NativeConfigSource {
    BuiltIn,
    ClaudeJson,
    ClaudeProjectConfig,
    ClaudeSettingsJson,
    CodexConfigToml,
    PiMcpJson,
    AgyMcpConfigJson,
    MuseSettingsJson,
    MuseEnv,
    DevinConfigJson,
    GrokConfigToml,
}

/// What happens to this source when the owner selects ConsensFlow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum NativeSwitchBehavior {
    AutoDisabled,
    AutoServiceStripped,
    AutoDisabledWhenBothConsensFlow,
    ToolsExcludedServerStarts,
    ManualDisableRequired,
}

/// One display-safe native integration on a harness capability row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HarnessNativeSource {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub classifier: Option<String>,
    pub kind: NativeSourceKind,
    pub config_source: NativeConfigSource,
    pub on_switch_to_consensflow: NativeSwitchBehavior,
}

/// One row in the host's 7-harness × 2-capability (14-row) status table.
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<HarnessNativeSource>>", optional)]
    pub native_sources: Vec<HarnessNativeSource>,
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

/// Whether this host has a browser for signed-in pages: the vendor's own Google Chrome, 144 or
/// newer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum PersistentBrowserKind {
    VendorSigned,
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

/// Complete per-host capability settings & 14-row verification snapshot returned by
/// `HostRequest::HostCapabilitiesGet`, `HostCapabilitiesSet`, `HostCapabilitiesVerify`, and
/// `HostBrowserProvision`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HostCapabilitiesView {
    pub settings: HostCapabilitiesSettings,
    // Per-host launch preference, independent of the browser and computer settings revision.
    #[serde(default)]
    pub native_memory_enabled: bool,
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

/// What the CF4 browser of this host is doing: one Chrome per host, which belongs to its owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum BrowserAuthState {
    /// Not open. It opens by itself when an agent needs it.
    #[default]
    Idle,
    /// Opening.
    Starting,
    /// Open. The owner has not switched on Chrome's remote debugging yet.
    AwaitingSetup,
    /// Open. Chrome asks the owner to allow the connection.
    AwaitingAllow,
    /// Connected: agents can use signed-in pages.
    Ready,
    /// Open, but the owner refused the connection or it was lost. Only the owner connects again.
    Disconnected,
    /// Closed by the owner. Agents cannot use it until the owner opens it.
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

/// One host-scoped pending login request merged by `(host, profile, origin)` (`m-5611`, `m-6131`).
/// `open_error` surfaces any actionable host auto-open failure directly on the `For You` item.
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub open_error: Option<String>,
}

/// Owner-facing status snapshot of this host's CF4 browser.
///
/// `same_user_notice` carries a plain-language boundary notice stating logins are shared across
/// projects on this host and that other same-user processes could observe the profile or display
/// (`m-4556`, `m-5229`). `browser_running` says whether the CF4 browser's Chrome runs, connected or
/// not: Stop and the viewer follow it and not `state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BrowserAuthSessionView {
    pub state: BrowserAuthState,
    pub browser_running: bool,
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

/// One `(element_ref, value)` entry in a typed [`BrowserAction::FillFields`] batch (`T-1869`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BrowserFillField {
    pub element_ref: String,
    pub value: String,
}

/// Which way [`BrowserAction::Scroll`] moves the page or the area under an element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum BrowserScrollDirection {
    Up,
    Down,
    Left,
    Right,
}

impl BrowserScrollDirection {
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
        Self::ALL.into_iter().find(|direction| direction.word() == text)
    }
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
    /// Captures the tab as a PNG with sensitive fields covered.
    Screenshot {
        #[serde(default)]
        full_page: bool,
    },
    Click {
        element_ref: String,
    },
    Hover {
        element_ref: String,
    },
    /// Turns the mouse wheel over an element, or over the middle of the page.
    Scroll {
        direction: BrowserScrollDirection,
        /// CSS pixels. Most of one screen when left out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        amount: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        element_ref: Option<String>,
    },
    Fill {
        element_ref: String,
        value: String,
    },
    /// Batch-fills 1..=16 fillable fields in an isolated session (`T-1869`).
    FillFields {
        fields: Vec<BrowserFillField>,
    },
    /// Gives local files to a file input, or to the file chooser a button opens.
    Upload {
        element_ref: String,
        paths: Vec<String>,
    },
    /// Clicks an element and saves the file it downloads on this host.
    Download {
        element_ref: String,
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

/// Furthest one [`BrowserAction::Scroll`] goes, in CSS pixels.
pub const MAX_BROWSER_SCROLL_PIXELS: u32 = 20_000;
/// Most files one [`BrowserAction::Upload`] takes.
pub const MAX_BROWSER_UPLOAD_FILES: usize = 10;
/// Maximum UTF-8 byte length of one [`BrowserAction::Upload`] path.
pub const MAX_BROWSER_UPLOAD_PATH_BYTES: usize = 4096;
/// Maximum UTF-8 byte length of a `BrowserAction::Press` key / chord.
pub const MAX_BROWSER_PRESS_KEY_BYTES: usize = 64;
/// Maximum UTF-8 byte length of a browser `element_ref`.
pub const MAX_BROWSER_ELEMENT_REF_BYTES: usize = 128;
/// Maximum number of fields accepted in one [`BrowserAction::FillFields`] batch (`T-1869`).
pub const MAX_BROWSER_FILL_FIELDS: usize = 16;
/// Maximum combined UTF-8 value bytes across all entries in [`BrowserAction::FillFields`] (`T-1869`).
pub const MAX_BROWSER_FILL_FIELDS_TOTAL_BYTES: usize = 16 * 1024;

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

/// Validates a [`BrowserAction::FillFields`] batch without echoing raw element refs or values (`T-1869`).
///
/// Enforces:
/// - `1..=16` fields ([`MAX_BROWSER_FILL_FIELDS`])
/// - Total UTF-8 value bytes `<= 16,384` ([`MAX_BROWSER_FILL_FIELDS_TOTAL_BYTES`])
/// - Every `element_ref` passes [`validate_browser_element_ref`]
/// - No duplicate `element_ref` values within the same batch
pub fn validate_browser_fill_fields(fields: &[BrowserFillField]) -> Result<(), String> {
    if fields.is_empty() {
        return Err("fillFields requires at least 1 field".to_owned());
    }
    if fields.len() > MAX_BROWSER_FILL_FIELDS {
        return Err(format!("fillFields accepts at most {MAX_BROWSER_FILL_FIELDS} fields per call"));
    }
    let mut total_bytes: usize = 0;
    let mut seen = std::collections::HashSet::with_capacity(fields.len());
    for (idx, field) in fields.iter().enumerate() {
        validate_browser_element_ref(&field.element_ref).map_err(|why| format!("field[{idx}]: {why}"))?;
        if !seen.insert(field.element_ref.as_str()) {
            return Err(format!("field[{idx}]: duplicate element reference in fillFields batch"));
        }
        total_bytes = total_bytes.saturating_add(field.value.len());
        if total_bytes > MAX_BROWSER_FILL_FIELDS_TOTAL_BYTES {
            return Err(format!(
                "fillFields total value size exceeds maximum of {MAX_BROWSER_FILL_FIELDS_TOTAL_BYTES} bytes"
            ));
        }
    }
    Ok(())
}

/// Validates a [`BrowserAction::Scroll`] distance.
pub fn validate_browser_scroll_amount(amount: u32) -> Result<(), String> {
    if (1..=MAX_BROWSER_SCROLL_PIXELS).contains(&amount) {
        Ok(())
    } else {
        Err(format!("a scroll amount is 1 to {MAX_BROWSER_SCROLL_PIXELS} pixels"))
    }
}

/// Validates the shape of [`BrowserAction::Upload`] paths without echoing them. Whether each one is
/// a readable regular file is the host's to check.
pub fn validate_browser_upload_paths(paths: &[String]) -> Result<(), String> {
    if paths.is_empty() || paths.len() > MAX_BROWSER_UPLOAD_FILES {
        return Err(format!("upload takes 1 to {MAX_BROWSER_UPLOAD_FILES} files"));
    }
    for (idx, path) in paths.iter().enumerate() {
        if path.len() > MAX_BROWSER_UPLOAD_PATH_BYTES || path.chars().any(char::is_control) {
            return Err(format!("path[{idx}] is too long or contains control characters"));
        }
        if !std::path::Path::new(path).is_absolute() {
            return Err(format!("path[{idx}] must be an absolute path"));
        }
    }
    Ok(())
}

/// A file one [`BrowserAction::Download`] saved in this host's managed download folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BrowserDownload {
    pub file_name: String,
    pub path: String,
    #[ts(type = "number")]
    pub size_bytes: u64,
}

/// Per-field execution outcome inside a [`BrowserAction::FillFields`] batch receipt (`T-1869`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum BrowserFillFieldStatus {
    Filled,
    Failed,
    Skipped,
}

/// Compact per-field outcome record returned on [`BrowserActionResult::field_results`] (`T-1869`).
/// Never carries or echoes the submitted input value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BrowserFillFieldResult {
    pub index: u32,
    pub element_ref: String,
    pub status: BrowserFillFieldStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub completed_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub failed_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub failed_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub field_results: Option<Vec<BrowserFillFieldResult>>,
    /// The picture a [`BrowserAction::Screenshot`] took.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image: Option<DesktopImage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub download: Option<BrowserDownload>,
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
    fn native_sources_are_optional_on_protocol_29_rows() {
        let mut wire = serde_json::json!({
            "harness": "claude", "capability": "browserUse", "chosen": "native",
            "effectiveIntegration": "native", "machineLabel": "local", "state": "enabled",
            "reason": "enabled", "needsRelaunch": false, "detectedConflicts": []
        });
        let mut row: HarnessCapabilityRow = serde_json::from_value(wire.clone()).unwrap();
        assert!(row.native_sources.is_empty());
        assert_eq!(serde_json::to_value(&row).unwrap(), wire);
        row.native_sources.push(HarnessNativeSource {
            name: "claude-in-chrome".into(),
            classifier: None,
            kind: NativeSourceKind::BuiltInEnabledProject,
            config_source: NativeConfigSource::ClaudeProjectConfig,
            on_switch_to_consensflow: NativeSwitchBehavior::AutoDisabled,
        });
        wire["nativeSources"] = serde_json::json!([{
            "name": "claude-in-chrome", "kind": "builtInEnabledProject",
            "configSource": "claudeProjectConfig", "onSwitchToConsensflow": "autoDisabled"
        }]);
        assert_eq!(serde_json::to_value(&row).unwrap(), wire);
        assert_eq!(serde_json::from_value::<HarnessCapabilityRow>(wire).unwrap(), row);
    }

    #[test]
    fn grok_config_source_round_trips() {
        let source = NativeConfigSource::GrokConfigToml;
        let wire = serde_json::json!("grokConfigToml");
        assert_eq!(serde_json::to_value(source).unwrap(), wire);
        assert_eq!(serde_json::from_value::<NativeConfigSource>(wire).unwrap(), source);
    }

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
            open_error: Some("Host browser not provisioned yet.".to_owned()),
        };
        let auth_with = BrowserAuthSessionView {
            state: BrowserAuthState::AwaitingSetup,
            browser_running: true,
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
        assert_eq!(auth_with_val["state"], "awaitingSetup");
        assert_eq!(auth_with_val["browserRunning"], true);
        assert_eq!(auth_with_val["pendingLoginRequests"][0]["openError"], "Host browser not provisioned yet.");
        assert_eq!(serde_json::from_value::<BrowserAuthSessionView>(auth_with_val).unwrap(), auth_with);

        let auth_empty = BrowserAuthSessionView {
            state: BrowserAuthState::Idle,
            browser_running: false,
            pending_login_requests: Vec::new(),
            ..auth_with
        };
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

    #[test]
    fn fill_fields_action_receipt_and_validator_round_trip() {
        let action = BrowserAction::FillFields {
            fields: vec![
                BrowserFillField { element_ref: "el-1-1".to_owned(), value: "Alice".to_owned() },
                BrowserFillField { element_ref: "el-1-2".to_owned(), value: "alice@example.test".to_owned() },
            ],
        };
        let encoded = serde_json::to_value(&action).unwrap();
        assert_eq!(
            encoded,
            serde_json::json!({
                "action": "fillFields",
                "fields": [
                    { "elementRef": "el-1-1", "value": "Alice" },
                    { "elementRef": "el-1-2", "value": "alice@example.test" }
                ]
            })
        );
        assert_eq!(serde_json::from_value::<BrowserAction>(encoded).unwrap(), action);

        // Single-action BrowserActionResult omits all optional batch receipt fields.
        let single = BrowserActionResult {
            image: None,
            download: None,
            ok: true,
            target: BrowserTarget::Isolated,
            tab_ref: Some("tab-1".to_owned()),
            open_tabs: vec!["tab-1".to_owned()],
            url: Some("http://127.0.0.1:3000/".to_owned()),
            title: None,
            observation: "Page ready.".to_owned(),
            failure: None,
            completed_count: None,
            failed_index: None,
            failed_ref: None,
            field_results: None,
        };
        let single_val = serde_json::to_value(&single).unwrap();
        for key in ["completedCount", "failedIndex", "failedRef", "fieldResults"] {
            assert!(single_val.get(key).is_none(), "single reply must omit {key}: {single_val}");
        }
        assert_eq!(serde_json::from_value::<BrowserActionResult>(single_val).unwrap(), single);

        // Batch receipt round-trips cleanly.
        let batch = BrowserActionResult {
            image: None,
            download: None,
            ok: false,
            completed_count: Some(1),
            failed_index: Some(1),
            failed_ref: Some("el-1-2".to_owned()),
            field_results: Some(vec![
                BrowserFillFieldResult {
                    index: 0,
                    element_ref: "el-1-1".to_owned(),
                    status: BrowserFillFieldStatus::Filled,
                    reason: None,
                },
                BrowserFillFieldResult {
                    index: 1,
                    element_ref: "el-1-2".to_owned(),
                    status: BrowserFillFieldStatus::Failed,
                    reason: Some("invalid_fill_value".to_owned()),
                },
                BrowserFillFieldResult {
                    index: 2,
                    element_ref: "el-1-3".to_owned(),
                    status: BrowserFillFieldStatus::Skipped,
                    reason: None,
                },
            ]),
            ..single
        };
        let batch_val = serde_json::to_value(&batch).unwrap();
        assert_eq!(batch_val["completedCount"], 1);
        assert_eq!(batch_val["failedIndex"], 1);
        assert_eq!(batch_val["failedRef"], "el-1-2");
        assert_eq!(batch_val["fieldResults"][0]["status"], "filled");
        assert!(batch_val["fieldResults"][0].get("reason").is_none());
        assert_eq!(batch_val["fieldResults"][1]["status"], "failed");
        assert_eq!(batch_val["fieldResults"][1]["reason"], "invalid_fill_value");
        assert_eq!(batch_val["fieldResults"][2]["status"], "skipped");
        assert_eq!(serde_json::from_value::<BrowserActionResult>(batch_val).unwrap(), batch);

        // Shared batch validator enforces bounds, non-empty refs, uniqueness, and no-echo.
        assert!(validate_browser_fill_fields(&[]).is_err());
        let max_fields: Vec<BrowserFillField> = (0..MAX_BROWSER_FILL_FIELDS)
            .map(|i| BrowserFillField { element_ref: format!("el-1-{i}"), value: "x".to_owned() })
            .collect();
        assert!(validate_browser_fill_fields(&max_fields).is_ok());
        let mut too_many = max_fields;
        too_many.push(BrowserFillField { element_ref: "el-1-extra".to_owned(), value: "x".to_owned() });
        assert!(validate_browser_fill_fields(&too_many).is_err());

        let exact_bytes = vec![BrowserFillField {
            element_ref: "el-1-1".to_owned(),
            value: "a".repeat(MAX_BROWSER_FILL_FIELDS_TOTAL_BYTES),
        }];
        assert!(validate_browser_fill_fields(&exact_bytes).is_ok());
        let over_bytes = vec![
            BrowserFillField {
                element_ref: "el-1-1".to_owned(),
                value: "a".repeat(MAX_BROWSER_FILL_FIELDS_TOTAL_BYTES),
            },
            BrowserFillField { element_ref: "el-1-2".to_owned(), value: "b".to_owned() },
        ];
        assert!(validate_browser_fill_fields(&over_bytes).is_err());

        const CANARY: &str = "SECRET_FILL_CANARY_99";
        let dup_err = validate_browser_fill_fields(&[
            BrowserFillField { element_ref: "el-1-1".to_owned(), value: CANARY.to_owned() },
            BrowserFillField { element_ref: "el-1-1".to_owned(), value: "other".to_owned() },
        ])
        .unwrap_err();
        assert!(dup_err.contains("field[1]") && !dup_err.contains(CANARY) && !dup_err.contains("el-1-1"), "{dup_err}");

        let bad_ref_err = validate_browser_fill_fields(&[BrowserFillField {
            element_ref: format!(" {CANARY} "),
            value: CANARY.to_owned(),
        }])
        .unwrap_err();
        assert!(bad_ref_err.contains("field[0]") && !bad_ref_err.contains(CANARY), "{bad_ref_err}");
    }

    #[test]
    fn page_actions_round_trip_and_leave_unset_options_off_the_wire() {
        let cases = [
            (BrowserAction::Screenshot { full_page: true }, r#"{"action":"screenshot","full_page":true}"#),
            (BrowserAction::Hover { element_ref: "el-1-2".to_owned() }, r#"{"action":"hover","element_ref":"el-1-2"}"#),
            (
                BrowserAction::Scroll { direction: BrowserScrollDirection::Down, amount: None, element_ref: None },
                r#"{"action":"scroll","direction":"down"}"#,
            ),
            (
                BrowserAction::Upload { element_ref: "el-1-2".to_owned(), paths: vec!["/a.txt".to_owned()] },
                r#"{"action":"upload","element_ref":"el-1-2","paths":["/a.txt"]}"#,
            ),
            (
                BrowserAction::Download { element_ref: "el-1-2".to_owned() },
                r#"{"action":"download","element_ref":"el-1-2"}"#,
            ),
        ];
        for (action, wire) in cases {
            assert_eq!(serde_json::to_string(&action).unwrap(), wire);
            assert_eq!(serde_json::from_str::<BrowserAction>(wire).unwrap(), action);
        }
        let plain: BrowserAction = serde_json::from_str(r#"{"action":"screenshot"}"#).unwrap();
        assert_eq!(plain, BrowserAction::Screenshot { full_page: false });
        for direction in BrowserScrollDirection::ALL {
            assert_eq!(BrowserScrollDirection::from_word(direction.word()), Some(direction));
        }
    }

    #[test]
    fn scroll_and_upload_limits_are_checked_without_echoing_paths() {
        assert!(validate_browser_scroll_amount(0).is_err());
        assert!(validate_browser_scroll_amount(MAX_BROWSER_SCROLL_PIXELS).is_ok());
        assert!(validate_browser_scroll_amount(MAX_BROWSER_SCROLL_PIXELS + 1).is_err());

        let absolute = std::env::temp_dir().join("report.csv").to_string_lossy().into_owned();
        assert!(validate_browser_upload_paths(std::slice::from_ref(&absolute)).is_ok());
        assert!(validate_browser_upload_paths(&[]).is_err());
        assert!(validate_browser_upload_paths(&vec![absolute.clone(); MAX_BROWSER_UPLOAD_FILES + 1]).is_err());
        for bad in ["CANARY-relative.txt".to_owned(), format!("{absolute}\nCANARY")] {
            let why = validate_browser_upload_paths(&[absolute.clone(), bad]).unwrap_err();
            assert!(why.starts_with("path[1]") && !why.contains("CANARY"), "{why}");
        }
    }
}
