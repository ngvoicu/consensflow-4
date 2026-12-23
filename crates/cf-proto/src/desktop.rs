//! Vendor-neutral Computer Use (`[BCU-09]`, `T-1929`) wire contracts for the host `Desktop`
//! interface, agent `BoardCall::DesktopRun` operations, bounded replies, dynamic availability,
//! and host desktop readiness probes.

use std::fmt;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Default meaningful accessibility tree depth for [`DesktopOp::InspectWindow`] (`T-1929` §3.1).
pub const DESKTOP_DEFAULT_MAX_DEPTH: u8 = 16;
/// Hard ceiling on meaningful accessibility tree depth for [`DesktopOp::InspectWindow`].
pub const DESKTOP_HARD_MAX_DEPTH: u8 = 32;
/// Default returned accessibility node count for [`DesktopOp::InspectWindow`].
pub const DESKTOP_DEFAULT_MAX_NODES: u16 = 250;
/// Hard ceiling on returned accessibility node count for [`DesktopOp::InspectWindow`].
pub const DESKTOP_HARD_MAX_NODES: u16 = 512;
/// Default match limit for [`DesktopOp::Find`].
pub const DESKTOP_FIND_DEFAULT_LIMIT: u8 = 10;
/// Hard ceiling on match limit for [`DesktopOp::Find`].
pub const DESKTOP_FIND_MAX_LIMIT: u8 = 50;
/// Hard ceiling on scroll increment for [`DesktopOp::Scroll`].
pub const DESKTOP_SCROLL_MAX_AMOUNT: u32 = 100;
/// Maximum canonical accessibility role query length in UTF-8 bytes.
pub const DESKTOP_ROLE_MAX_BYTES: usize = 64;
/// Maximum accessibility name query length in UTF-8 bytes.
pub const DESKTOP_NAME_MAX_BYTES: usize = 256;
/// Hard ceiling on frame pixel coordinates for [`DesktopOp::Pointer`].
pub const DESKTOP_COORD_MAX: u16 = 16_383;
/// Hard ceiling on distinct modifier count for [`DesktopOp::Hotkey`].
pub const DESKTOP_HOTKEY_MAX_MODIFIERS: usize = 3;
/// Maximum returned screenshot longest edge in pixels (`T-1929` §3.4).
pub const DESKTOP_IMAGE_MAX_EDGE: u16 = 1_600;
/// Maximum returned raw PNG screenshot byte length (`T-1929` §3.4).
pub const DESKTOP_IMAGE_MAX_RAW_BYTES: usize = 320 * 1024;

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

/// Scoped UI surface inspected or searched for a verified window (`T-1929` §3.1, §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum DesktopSurface {
    #[default]
    Window,
    Menubar,
    Menu,
}

impl DesktopSurface {
    pub const ALL: [Self; 3] = [Self::Window, Self::Menubar, Self::Menu];

    pub const fn word(self) -> &'static str {
        match self {
            Self::Window => "window",
            Self::Menubar => "menubar",
            Self::Menu => "menu",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "window" => Some(Self::Window),
            "menubar" => Some(Self::Menubar),
            "menu" => Some(Self::Menu),
            _ => None,
        }
    }
}

/// Visible frame-relative pointer gesture accepted by [`DesktopOp::Pointer`] (`T-1929` §3.2, §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum DesktopGesture {
    Click,
    RightClick,
    DoubleClick,
    Hover,
    Move,
    Drag,
}

impl DesktopGesture {
    pub const ALL: [Self; 6] = [Self::Click, Self::RightClick, Self::DoubleClick, Self::Hover, Self::Move, Self::Drag];

    pub const fn word(self) -> &'static str {
        match self {
            Self::Click => "click",
            Self::RightClick => "rightClick",
            Self::DoubleClick => "doubleClick",
            Self::Hover => "hover",
            Self::Move => "move",
            Self::Drag => "drag",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "click" => Some(Self::Click),
            "rightClick" => Some(Self::RightClick),
            "doubleClick" => Some(Self::DoubleClick),
            "hover" => Some(Self::Hover),
            "move" => Some(Self::Move),
            "drag" => Some(Self::Drag),
            _ => None,
        }
    }

    /// Whether this gesture requires destination coordinates `(to_x, to_y)`.
    pub const fn requires_destination(self) -> bool {
        matches!(self, Self::Drag)
    }

    /// Whether this gesture posts button-down events requiring the independent held-input guard.
    pub const fn holds_button(self) -> bool {
        matches!(self, Self::Click | Self::RightClick | Self::DoubleClick | Self::Drag)
    }
}

/// Closed allowlisted key tokens accepted by [`DesktopOp::PressKey`] and [`DesktopOp::Hotkey`]
/// (`T-1929` §3.2, §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum DesktopKey {
    Tab,
    Return,
    Escape,
    Space,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Backspace,
    Delete,
    Comma,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    A,
    C,
    F,
    S,
    V,
    X,
    Z,
}

impl DesktopKey {
    pub const ALL: [Self; 31] = [
        Self::Tab,
        Self::Return,
        Self::Escape,
        Self::Space,
        Self::Up,
        Self::Down,
        Self::Left,
        Self::Right,
        Self::Home,
        Self::End,
        Self::PageUp,
        Self::PageDown,
        Self::Backspace,
        Self::Delete,
        Self::Comma,
        Self::Digit1,
        Self::Digit2,
        Self::Digit3,
        Self::Digit4,
        Self::Digit5,
        Self::Digit6,
        Self::Digit7,
        Self::Digit8,
        Self::Digit9,
        Self::A,
        Self::C,
        Self::F,
        Self::S,
        Self::V,
        Self::X,
        Self::Z,
    ];

    /// Standalone keys allowed for [`DesktopOp::PressKey`] (`T-1929` §3.2).
    pub const STANDALONE: [Self; 14] = [
        Self::Tab,
        Self::Return,
        Self::Escape,
        Self::Space,
        Self::Up,
        Self::Down,
        Self::Left,
        Self::Right,
        Self::Home,
        Self::End,
        Self::PageUp,
        Self::PageDown,
        Self::Backspace,
        Self::Delete,
    ];

    pub const fn word(self) -> &'static str {
        match self {
            Self::Tab => "tab",
            Self::Return => "return",
            Self::Escape => "escape",
            Self::Space => "space",
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::Right => "right",
            Self::Home => "home",
            Self::End => "end",
            Self::PageUp => "pageUp",
            Self::PageDown => "pageDown",
            Self::Backspace => "backspace",
            Self::Delete => "delete",
            Self::Comma => "comma",
            Self::Digit1 => "digit1",
            Self::Digit2 => "digit2",
            Self::Digit3 => "digit3",
            Self::Digit4 => "digit4",
            Self::Digit5 => "digit5",
            Self::Digit6 => "digit6",
            Self::Digit7 => "digit7",
            Self::Digit8 => "digit8",
            Self::Digit9 => "digit9",
            Self::A => "a",
            Self::C => "c",
            Self::F => "f",
            Self::S => "s",
            Self::V => "v",
            Self::X => "x",
            Self::Z => "z",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "tab" => Some(Self::Tab),
            "return" => Some(Self::Return),
            "escape" => Some(Self::Escape),
            "space" => Some(Self::Space),
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "home" => Some(Self::Home),
            "end" => Some(Self::End),
            "pageUp" => Some(Self::PageUp),
            "pageDown" => Some(Self::PageDown),
            "backspace" => Some(Self::Backspace),
            "delete" => Some(Self::Delete),
            "comma" => Some(Self::Comma),
            "digit1" => Some(Self::Digit1),
            "digit2" => Some(Self::Digit2),
            "digit3" => Some(Self::Digit3),
            "digit4" => Some(Self::Digit4),
            "digit5" => Some(Self::Digit5),
            "digit6" => Some(Self::Digit6),
            "digit7" => Some(Self::Digit7),
            "digit8" => Some(Self::Digit8),
            "digit9" => Some(Self::Digit9),
            "a" => Some(Self::A),
            "c" => Some(Self::C),
            "f" => Some(Self::F),
            "s" => Some(Self::S),
            "v" => Some(Self::V),
            "x" => Some(Self::X),
            "z" => Some(Self::Z),
            _ => None,
        }
    }

    /// Whether this key is allowed for standalone [`DesktopOp::PressKey`].
    pub const fn is_standalone(self) -> bool {
        matches!(
            self,
            Self::Tab
                | Self::Return
                | Self::Escape
                | Self::Space
                | Self::Up
                | Self::Down
                | Self::Left
                | Self::Right
                | Self::Home
                | Self::End
                | Self::PageUp
                | Self::PageDown
                | Self::Backspace
                | Self::Delete
        )
    }
}

/// Closed side-neutral modifier tokens accepted by [`DesktopOp::Hotkey`] (`T-1929` §3.2, §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum DesktopModifier {
    Cmd,
    Ctrl,
    Alt,
    Shift,
}

impl DesktopModifier {
    pub const ALL: [Self; 4] = [Self::Cmd, Self::Ctrl, Self::Alt, Self::Shift];

    pub const fn word(self) -> &'static str {
        match self {
            Self::Cmd => "cmd",
            Self::Ctrl => "ctrl",
            Self::Alt => "alt",
            Self::Shift => "shift",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "cmd" => Some(Self::Cmd),
            "ctrl" => Some(Self::Ctrl),
            "alt" => Some(Self::Alt),
            "shift" => Some(Self::Shift),
            _ => None,
        }
    }
}

/// Closed set of 13 executable [`DesktopOp`] variant names (`T-1929` §4.1).
/// Single exhaustive mapping used for availability reporting, action names, and mutability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum DesktopOpKind {
    ListApps,
    ListWindows,
    InspectWindow,
    Find,
    InvokeControl,
    FocusControl,
    SetText,
    Scroll,
    FocusWindow,
    PressKey,
    Hotkey,
    Screenshot,
    Pointer,
}

impl DesktopOpKind {
    pub const ALL: [Self; 13] = [
        Self::ListApps,
        Self::ListWindows,
        Self::InspectWindow,
        Self::Find,
        Self::InvokeControl,
        Self::FocusControl,
        Self::SetText,
        Self::Scroll,
        Self::FocusWindow,
        Self::PressKey,
        Self::Hotkey,
        Self::Screenshot,
        Self::Pointer,
    ];

    pub const fn word(self) -> &'static str {
        match self {
            Self::ListApps => "listApps",
            Self::ListWindows => "listWindows",
            Self::InspectWindow => "inspectWindow",
            Self::Find => "find",
            Self::InvokeControl => "invokeControl",
            Self::FocusControl => "focusControl",
            Self::SetText => "setText",
            Self::Scroll => "scroll",
            Self::FocusWindow => "focusWindow",
            Self::PressKey => "pressKey",
            Self::Hotkey => "hotkey",
            Self::Screenshot => "screenshot",
            Self::Pointer => "pointer",
        }
    }

    pub fn from_word(text: &str) -> Option<Self> {
        match text {
            "listApps" => Some(Self::ListApps),
            "listWindows" => Some(Self::ListWindows),
            "inspectWindow" => Some(Self::InspectWindow),
            "find" => Some(Self::Find),
            "invokeControl" => Some(Self::InvokeControl),
            "focusControl" => Some(Self::FocusControl),
            "setText" => Some(Self::SetText),
            "scroll" => Some(Self::Scroll),
            "focusWindow" => Some(Self::FocusWindow),
            "pressKey" => Some(Self::PressKey),
            "hotkey" => Some(Self::Hotkey),
            "screenshot" => Some(Self::Screenshot),
            "pointer" => Some(Self::Pointer),
            _ => None,
        }
    }

    /// Only list, inspect, find, and screenshot are reads; every other op mutates desktop state
    /// (`T-1929` §3.2).
    pub const fn is_mutating(self) -> bool {
        !matches!(self, Self::ListApps | Self::ListWindows | Self::InspectWindow | Self::Find | Self::Screenshot)
    }

    /// Whether this operation variant requires [`crate::COMPUTER_USE_EXTENDED_CAPABILITY`] (`"computer-use-v2"`).
    pub const fn is_extended(self) -> bool {
        matches!(
            self,
            Self::Find
                | Self::FocusWindow
                | Self::FocusControl
                | Self::PressKey
                | Self::Hotkey
                | Self::Screenshot
                | Self::Pointer
        )
    }
}

/// One allowlisted modifier+key chord reported in [`DesktopAvailability::hotkeys`] (`T-1929` §4.1).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DesktopChord {
    pub modifiers: Vec<DesktopModifier>,
    pub key: DesktopKey,
}

impl DesktopChord {
    pub fn new(mut modifiers: Vec<DesktopModifier>, key: DesktopKey) -> Self {
        modifiers.sort();
        modifiers.dedup();
        Self { modifiers, key }
    }

    /// Canonical display form, e.g. `"cmd+comma"` or `"shift+tab"`.
    pub fn display_chord(&self) -> String {
        let mut parts: Vec<&'static str> = self.modifiers.iter().map(|m| m.word()).collect();
        parts.push(self.key.word());
        parts.join("+")
    }
}

/// Live host-derived desktop operation availability (`T-1929` §4.1).
/// Derived by intersecting reviewed helper features, OS/session backend, zero-prompt permissions,
/// platform evidence, and host policy. Never advertises unavailable operations.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DesktopAvailability {
    #[serde(default)]
    pub operations: Vec<DesktopOpKind>,
    #[serde(default)]
    pub surfaces: Vec<DesktopSurface>,
    #[serde(default)]
    pub gestures: Vec<DesktopGesture>,
    #[serde(default)]
    pub keys: Vec<DesktopKey>,
    #[serde(default)]
    pub hotkeys: Vec<DesktopChord>,
    #[serde(default)]
    pub rooted: bool,
}

impl DesktopAvailability {
    pub fn supports_op(&self, kind: DesktopOpKind) -> bool {
        self.operations.contains(&kind)
    }

    pub fn supports_surface(&self, surface: DesktopSurface) -> bool {
        self.surfaces.contains(&surface)
    }

    pub fn supports_gesture(&self, gesture: DesktopGesture) -> bool {
        self.gestures.contains(&gesture)
    }

    pub fn supports_key(&self, key: DesktopKey) -> bool {
        self.keys.contains(&key)
    }

    pub fn supports_hotkey(&self, modifiers: &[DesktopModifier], key: DesktopKey) -> bool {
        let canonical = DesktopChord::new(modifiers.to_vec(), key);
        self.hotkeys.iter().any(|allowed| DesktopChord::new(allowed.modifiers.clone(), allowed.key) == canonical)
    }
}

/// Opaque single-use frame reference paired with a successful screenshot (`T-1929` §3.4, §4.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DesktopFrame {
    pub handle: String,
    pub width: u16,
    pub height: u16,
}

/// Supported desktop screenshot MIME type (`T-1929` §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub enum DesktopImageMime {
    #[default]
    #[serde(rename = "image/png")]
    ImagePng,
}

impl DesktopImageMime {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ImagePng => "image/png",
        }
    }
}

/// Bounded base64-encoded window screenshot image (`T-1929` §3.4, §4.1).
/// Implements a custom [`fmt::Debug`] that NEVER prints image bytes.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DesktopImage {
    pub mime_type: DesktopImageMime,
    pub data_base64: String,
}

impl fmt::Debug for DesktopImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DesktopImage")
            .field("mime_type", &self.mime_type)
            .field("data_base64_len", &self.data_base64.len())
            .finish()
    }
}

/// Typed desktop operation accepted by the single CF4 Desktop control interface (`BCU-09`,
/// `T-1929`). Never exposes arbitrary vendor schemas, browser navigation/CDP, raw screen
/// coordinates, or arbitrary process launches.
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        root_handle: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        surface: Option<DesktopSurface>,
    },
    Find {
        window_handle: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        root_handle: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        surface: Option<DesktopSurface>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        role: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        exact: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limit: Option<u8>,
    },
    InvokeControl {
        element_handle: String,
    },
    FocusControl {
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
    FocusWindow {
        window_handle: String,
    },
    PressKey {
        window_handle: String,
        key: DesktopKey,
    },
    Hotkey {
        window_handle: String,
        modifiers: Vec<DesktopModifier>,
        key: DesktopKey,
    },
    Screenshot {
        window_handle: String,
    },
    Pointer {
        window_handle: String,
        frame_handle: String,
        gesture: DesktopGesture,
        x: u16,
        y: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        to_x: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        to_y: Option<u16>,
    },
}

impl DesktopOp {
    pub const fn kind(&self) -> DesktopOpKind {
        match self {
            Self::ListApps => DesktopOpKind::ListApps,
            Self::ListWindows { .. } => DesktopOpKind::ListWindows,
            Self::InspectWindow { .. } => DesktopOpKind::InspectWindow,
            Self::Find { .. } => DesktopOpKind::Find,
            Self::InvokeControl { .. } => DesktopOpKind::InvokeControl,
            Self::FocusControl { .. } => DesktopOpKind::FocusControl,
            Self::SetText { .. } => DesktopOpKind::SetText,
            Self::Scroll { .. } => DesktopOpKind::Scroll,
            Self::FocusWindow { .. } => DesktopOpKind::FocusWindow,
            Self::PressKey { .. } => DesktopOpKind::PressKey,
            Self::Hotkey { .. } => DesktopOpKind::Hotkey,
            Self::Screenshot { .. } => DesktopOpKind::Screenshot,
            Self::Pointer { .. } => DesktopOpKind::Pointer,
        }
    }

    pub const fn action_name(&self) -> &'static str {
        self.kind().word()
    }

    pub const fn is_mutating(&self) -> bool {
        self.kind().is_mutating()
    }

    /// Returns `true` when sending this operation requires
    /// [`crate::COMPUTER_USE_EXTENDED_CAPABILITY`] (`"computer-use-v2"`) alongside
    /// [`crate::COMPUTER_USE_CAPABILITY`] (`T-1929` §4.1).
    pub fn needs_extended_capability(&self) -> bool {
        self.kind().is_extended()
            || matches!(
                self,
                Self::InspectWindow { root_handle: Some(_), .. } | Self::InspectWindow { surface: Some(_), .. }
            )
    }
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

/// Bounded semantic UI accessibility tree node returned by [`DesktopOp::InspectWindow`] and
/// [`DesktopOp::Find`].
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub matches: Option<Vec<DesktopNodeView>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub frame: Option<DesktopFrame>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image: Option<DesktopImage>,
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

/// Content-free local probe snapshot describing Computer Use readiness on this host (`BCU-09`,
/// `T-1929`). Carried as optional `computer_runtime` on [`crate::capabilities::HostCapabilitiesView`].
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
    pub availability: Option<Box<DesktopAvailability>>,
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
        for surface in DesktopSurface::ALL {
            assert_eq!(DesktopSurface::from_word(surface.word()), Some(surface));
            assert_eq!(serde_json::to_value(surface).unwrap(), serde_json::json!(surface.word()));
        }
        for gesture in DesktopGesture::ALL {
            assert_eq!(DesktopGesture::from_word(gesture.word()), Some(gesture));
            assert_eq!(serde_json::to_value(gesture).unwrap(), serde_json::json!(gesture.word()));
        }
        for key in DesktopKey::ALL {
            assert_eq!(DesktopKey::from_word(key.word()), Some(key));
            assert_eq!(key.is_standalone(), DesktopKey::STANDALONE.contains(&key));
            assert_eq!(serde_json::from_value::<DesktopKey>(serde_json::json!(key.word())).unwrap(), key);
            assert_eq!(serde_json::to_value(key).unwrap(), serde_json::json!(key.word()));
        }
        for modifier in DesktopModifier::ALL {
            assert_eq!(DesktopModifier::from_word(modifier.word()), Some(modifier));
            assert_eq!(serde_json::to_value(modifier).unwrap(), serde_json::json!(modifier.word()));
        }
        for kind in DesktopOpKind::ALL {
            assert_eq!(DesktopOpKind::from_word(kind.word()), Some(kind));
            assert_eq!(serde_json::to_value(kind).unwrap(), serde_json::json!(kind.word()));
        }

        let ops = [
            (DesktopOp::ListApps, "listApps", false, false),
            (DesktopOp::ListWindows { app: Some("Calculator".into()) }, "listWindows", false, false),
            (DesktopOp::ListWindows { app: None }, "listWindows", false, false),
            (
                DesktopOp::InspectWindow {
                    window_handle: "win-1".into(),
                    max_depth: Some(4),
                    max_nodes: Some(128),
                    root_handle: None,
                    surface: None,
                },
                "inspectWindow",
                false,
                false,
            ),
            (
                DesktopOp::InspectWindow {
                    window_handle: "win-1".into(),
                    max_depth: None,
                    max_nodes: None,
                    root_handle: Some("el-root".into()),
                    surface: Some(DesktopSurface::Menubar),
                },
                "inspectWindow",
                false,
                true,
            ),
            (
                DesktopOp::Find {
                    window_handle: "win-1".into(),
                    root_handle: Some("el-root".into()),
                    surface: Some(DesktopSurface::Window),
                    role: Some("button".into()),
                    name: Some("Usage".into()),
                    exact: Some(true),
                    limit: Some(10),
                },
                "find",
                false,
                true,
            ),
            (DesktopOp::InvokeControl { element_handle: "el-1".into() }, "invokeControl", true, false),
            (DesktopOp::FocusControl { element_handle: "el-1".into() }, "focusControl", true, true),
            (
                DesktopOp::SetText {
                    element_handle: "el-2".into(),
                    text: "hello".into(),
                    mode: DesktopTextMode::Insert,
                },
                "setText",
                true,
                false,
            ),
            (
                DesktopOp::Scroll {
                    element_handle: "el-3".into(),
                    direction: DesktopScrollDirection::Down,
                    amount: Some(3),
                },
                "scroll",
                true,
                false,
            ),
            (DesktopOp::FocusWindow { window_handle: "win-1".into() }, "focusWindow", true, true),
            (DesktopOp::PressKey { window_handle: "win-1".into(), key: DesktopKey::Tab }, "pressKey", true, true),
            (
                DesktopOp::Hotkey {
                    window_handle: "win-1".into(),
                    modifiers: vec![DesktopModifier::Cmd],
                    key: DesktopKey::Comma,
                },
                "hotkey",
                true,
                true,
            ),
            (DesktopOp::Screenshot { window_handle: "win-1".into() }, "screenshot", false, true),
            (
                DesktopOp::Pointer {
                    window_handle: "win-1".into(),
                    frame_handle: "fr-1".into(),
                    gesture: DesktopGesture::Drag,
                    x: 10,
                    y: 20,
                    to_x: Some(30),
                    to_y: Some(40),
                },
                "pointer",
                true,
                true,
            ),
        ];
        for (op, expected_tag, expected_mutating, expected_v2) in ops {
            assert_eq!(op.action_name(), expected_tag);
            assert_eq!(op.is_mutating(), expected_mutating);
            assert_eq!(op.needs_extended_capability(), expected_v2);
            let val = serde_json::to_value(&op).unwrap();
            assert_eq!(val["op"], expected_tag);
            assert_eq!(serde_json::from_value::<DesktopOp>(val).unwrap(), op);
        }
    }

    #[test]
    fn legacy_inspect_window_and_replies_deserialize_cleanly_without_v2_fields() {
        let old_inspect = serde_json::json!({
            "op": "inspectWindow",
            "window_handle": "win-1",
            "max_depth": 8,
            "max_nodes": 250
        });
        assert_eq!(
            serde_json::from_value::<DesktopOp>(old_inspect).unwrap(),
            DesktopOp::InspectWindow {
                window_handle: "win-1".into(),
                max_depth: Some(8),
                max_nodes: Some(250),
                root_handle: None,
                surface: None,
            }
        );

        let old_reply = serde_json::json!({
            "ok": true,
            "targetLabel": "Desktop · mac · Aqua",
            "disposition": "deliveredVerified",
            "apps": [],
            "windows": [],
            "truncated": false,
            "message": "OK"
        });
        let parsed: DesktopReply = serde_json::from_value(old_reply).unwrap();
        assert_eq!(parsed.matches, None);
        assert_eq!(parsed.frame, None);
        assert_eq!(parsed.image, None);
    }

    #[test]
    fn desktop_image_debug_never_exposes_base64_payload() {
        let image = DesktopImage {
            mime_type: DesktopImageMime::ImagePng,
            data_base64: "SECRET_BASE64_PIXELS_CANARY_12345".into(),
        };
        let debug = format!("{image:?}");
        assert!(!debug.contains("SECRET_BASE64_PIXELS_CANARY_12345"), "{debug}");
        assert!(debug.contains("data_base64_len"), "{debug}");
        let encoded = serde_json::to_value(&image).unwrap();
        assert_eq!(encoded["mimeType"], "image/png");
        assert_eq!(serde_json::from_value::<DesktopImage>(encoded).unwrap(), image);
    }

    #[test]
    fn desktop_reply_and_readiness_round_trip() {
        let availability = DesktopAvailability {
            operations: vec![DesktopOpKind::ListApps, DesktopOpKind::Find, DesktopOpKind::Screenshot],
            surfaces: vec![DesktopSurface::Window, DesktopSurface::Menubar],
            gestures: vec![DesktopGesture::Click],
            keys: vec![DesktopKey::Tab, DesktopKey::Return],
            hotkeys: vec![DesktopChord::new(vec![DesktopModifier::Cmd], DesktopKey::Comma)],
            rooted: true,
        };
        assert!(availability.supports_op(DesktopOpKind::Find));
        assert!(!availability.supports_op(DesktopOpKind::Pointer));
        assert!(availability.supports_hotkey(&[DesktopModifier::Cmd], DesktopKey::Comma));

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
            matches: Some(Vec::new()),
            frame: Some(DesktopFrame { handle: "cffr_1_abcd1234".into(), width: 800, height: 600 }),
            image: Some(DesktopImage { mime_type: DesktopImageMime::ImagePng, data_base64: "iVBORw==".into() }),
            truncated: true,
            incomplete_reason: Some("node limit reached".into()),
            message: "Inspected window.".into(),
            error_code: None,
        };
        let encoded = serde_json::to_value(&reply).unwrap();
        assert_eq!(encoded["targetLabel"], "Desktop · mac-studio · Aqua");
        assert_eq!(encoded["disposition"], "deliveredVerified");
        assert_eq!(encoded["matches"], serde_json::json!([]));
        assert_eq!(encoded["frame"]["handle"], "cffr_1_abcd1234");
        assert_eq!(encoded["image"]["mimeType"], "image/png");
        assert_eq!(serde_json::from_value::<DesktopReply>(encoded).unwrap(), reply);

        let failed = DesktopReply {
            ok: false,
            target_label: "Desktop · win-box · Session 0".into(),
            disposition: DesktopActionDisposition::NotDelivered,
            apps: Vec::new(),
            windows: Vec::new(),
            root: None,
            matches: None,
            frame: None,
            image: None,
            truncated: false,
            incomplete_reason: None,
            message: "No interactive desktop session.".into(),
            error_code: Some(DesktopErrorCode::NoSession),
        };
        let failed_val = serde_json::to_value(&failed).unwrap();
        assert_eq!(failed_val["errorCode"], "noSession");
        assert!(failed_val.get("matches").is_none());
        assert!(failed_val.get("frame").is_none());
        assert!(failed_val.get("image").is_none());
        assert_eq!(serde_json::from_value::<DesktopReply>(failed_val).unwrap(), failed);

        let readiness = DesktopReadinessView {
            session_class: "macos-aqua".into(),
            engine_available: false,
            engine_name: "agent-desktop".into(),
            engine_version: Some("1.4.1".into()),
            semantic_supported: true,
            image_supported: false,
            input_supported: true,
            availability: Some(Box::new(availability)),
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
        assert_eq!(r_val["availability"]["rooted"], true);
        assert_eq!(serde_json::from_value::<DesktopReadinessView>(r_val).unwrap(), readiness);
    }
}
