//! Platform policy, allowlisted keys/hotkeys, dynamic [`DesktopAvailability`] derivation,
//! frame pixel-to-point conversion, and browser sign-in window isolation (`T-1929` §3.2, §4.1).

use cf_proto::{
    DesktopActionDisposition, DesktopAvailability, DesktopChord, DesktopErrorCode, DesktopGesture, DesktopKey,
    DesktopModifier, DesktopOp, DesktopOpKind, DesktopSurface, DESKTOP_COORD_MAX, DESKTOP_FIND_MAX_LIMIT,
    DESKTOP_HARD_MAX_DEPTH, DESKTOP_HARD_MAX_NODES, DESKTOP_HOTKEY_MAX_MODIFIERS, DESKTOP_NAME_MAX_BYTES,
    DESKTOP_ROLE_MAX_BYTES, DESKTOP_SCROLL_MAX_AMOUNT,
};

use super::handles::BoundFrameMeta;
use super::preflight::OsPreflight;
use super::DesktopEngineError;

/// The helper patch this host reviewed. Revision 4 added exact field verification after the keyboard
/// guard acknowledges input; revision 5 added Ctrl+C/X/V to the Windows key map and release guard.
pub(super) const REVIEWED_PATCH_REVISION: u32 = 5;

/// Reviewed helper feature token proving `find --name-stdin` is compiled into the helper.
pub const FEATURE_SAFE_FIND_STDIN: &str = "safe-find-stdin";
/// Reviewed helper feature token proving same-process pre-input target verification is compiled in.
pub const FEATURE_TARGET_VERIFY: &str = "target-verify";
/// Reviewed helper feature token proving contained shadowless bounded PNG capture is compiled in.
pub const FEATURE_CONTAINED_SCREENSHOT: &str = "contained-screenshot";
/// Reviewed helper feature token proving independent held-input release-guard protocol is compiled in.
pub const FEATURE_GUARDED_INPUT: &str = "guarded-input";

/// All reviewed helper feature tokens expected for a full Wave-1 `agent-desktop` v2 build.
pub const ALL_REVIEWED_FEATURES: &[&str] =
    &[FEATURE_SAFE_FIND_STDIN, FEATURE_TARGET_VERIFY, FEATURE_CONTAINED_SCREENSHOT, FEATURE_GUARDED_INPUT];

/// All supported platforms require the complete reviewed feature set.
pub fn reviewed_features_for_os(os: &str, features: &[String]) -> bool {
    if !matches!(os, "macos" | "windows" | "linux") {
        return false;
    }
    let required = ALL_REVIEWED_FEATURES;
    features.len() == required.len() && required.iter().all(|expected| features.iter().any(|name| name == expected))
}

/// Parsed set of reviewed helper capabilities from `agent-desktop.manifest.json` (and self-test).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HelperFeatures {
    pub patch_revision: Option<u32>,
    pub safe_find_stdin: bool,
    pub target_verify: bool,
    pub contained_screenshot: bool,
    pub guarded_input: bool,
}

impl HelperFeatures {
    pub fn from_manifest(patch_revision: Option<u32>, features: &[String]) -> Self {
        if patch_revision != Some(REVIEWED_PATCH_REVISION) {
            return Self::default();
        }
        let has = |token: &str| features.iter().any(|f| f == token);
        Self {
            patch_revision,
            safe_find_stdin: has(FEATURE_SAFE_FIND_STDIN),
            target_verify: has(FEATURE_TARGET_VERIFY),
            contained_screenshot: has(FEATURE_CONTAINED_SCREENSHOT),
            guarded_input: has(FEATURE_GUARDED_INPUT),
        }
    }
}

/// Standalone keys allowed for [`DesktopOp::PressKey`] on interactive sessions (`T-1929` §3.2).
pub fn allowed_standalone_keys(session_class: &str) -> Vec<DesktopKey> {
    if !matches!(session_class, "macos-aqua" | "windows-interactive") {
        return Vec::new();
    }
    DesktopKey::STANDALONE.to_vec()
}

/// Per-platform canonical allowlist of [`DesktopChord`] hotkeys (`T-1929` §3.2).
/// Strictly excludes quit, close, launcher, desktop-switching, power, and arbitrary text combos.
pub fn allowed_hotkeys(session_class: &str) -> Vec<DesktopChord> {
    use DesktopModifier::{Cmd, Ctrl, Shift};
    let primary = match session_class {
        "macos-aqua" => Cmd,
        "windows-interactive" => Ctrl,
        _ => return Vec::new(),
    };
    let mut chords = vec![
        DesktopChord::new(vec![Shift], DesktopKey::Tab),
        DesktopChord::new(vec![Shift], DesktopKey::Return),
        DesktopChord::new(vec![primary], DesktopKey::Comma),
        DesktopChord::new(vec![primary], DesktopKey::A),
        DesktopChord::new(vec![primary], DesktopKey::C),
        DesktopChord::new(vec![primary], DesktopKey::X),
        DesktopChord::new(vec![primary], DesktopKey::V),
        DesktopChord::new(vec![primary], DesktopKey::Z),
        DesktopChord::new(vec![primary, Shift], DesktopKey::Z),
        DesktopChord::new(vec![primary], DesktopKey::F),
        DesktopChord::new(vec![primary], DesktopKey::S),
    ];
    for digit in [
        DesktopKey::Digit1,
        DesktopKey::Digit2,
        DesktopKey::Digit3,
        DesktopKey::Digit4,
        DesktopKey::Digit5,
        DesktopKey::Digit6,
        DesktopKey::Digit7,
        DesktopKey::Digit8,
        DesktopKey::Digit9,
    ] {
        chords.push(DesktopChord::new(vec![primary], digit));
    }
    chords
}

// Each route requires independent live fixture evidence in addition to
// the reviewed helper features. No environment or manifest can enable it.
#[derive(Clone, Copy, Default)]
pub(super) struct VerifiedRoutes {
    pub screenshot: bool,
    pub gestures: &'static [DesktopGesture],
    pub keys: bool,
    pub hotkeys: bool,
}

const VERIFIED: VerifiedRoutes = VerifiedRoutes {
    // Scoped AppKit captures passed positive, protected-field and
    // suspended-capture Stop/SIGKILL trials. Click delivery is unproven.
    screenshot: true,
    gestures: &[],
    // Tab, Shift+Tab and Command+2 passed post-down Stop and SIGKILL
    // trials with the expected event flags and matched releases.
    keys: true,
    hotkeys: true,
};

/// Derives live [`DesktopAvailability`] by intersecting reviewed helper features, OS/session
/// backend, zero-prompt permissions, and browser-auth isolation (`T-1929` §4.1).
///
/// Never advertises an operation, surface, gesture, key, or hotkey whose safety gate or OS
/// prerequisite is absent.
pub fn derive_availability(
    preflight: &OsPreflight,
    engine_available: bool,
    features: &HelperFeatures,
    browser_auth_active: bool,
) -> DesktopAvailability {
    derive_with_evidence(preflight, engine_available, features, browser_auth_active, VERIFIED)
}

pub(super) fn derive_with_evidence(
    preflight: &OsPreflight,
    engine_available: bool,
    features: &HelperFeatures,
    browser_auth_active: bool,
    verified: VerifiedRoutes,
) -> DesktopAvailability {
    let session = preflight.session_class.as_str();
    let is_macos = session == "macos-aqua";
    let is_windows = session == "windows-interactive";
    if !engine_available
        || browser_auth_active
        || !matches!(session, "macos-aqua" | "windows-interactive" | "linux-x11" | "linux-wayland")
        || preflight.accessibility_granted == Some(false)
        || (is_macos && preflight.accessibility_granted != Some(true))
    {
        return DesktopAvailability::default();
    }

    let mut operations = vec![
        DesktopOpKind::ListApps,
        DesktopOpKind::ListWindows,
        DesktopOpKind::InspectWindow,
        DesktopOpKind::InvokeControl,
    ];
    let extended =
        (is_macos || is_windows) && features.patch_revision == Some(REVIEWED_PATCH_REVISION) && features.target_verify;
    // A native text operation can fall back to focused keyboard delivery.
    if !(is_macos || is_windows) || (extended && features.guarded_input) {
        operations.push(DesktopOpKind::SetText);
    }
    if is_macos || is_windows {
        operations.push(DesktopOpKind::Scroll);
    }
    let mut surfaces = vec![DesktopSurface::Window];
    if extended {
        // This build proves application menubar ancestry only. Popup menu roots
        // cannot be tied to the supplied window reliably.
        if is_macos {
            surfaces.push(DesktopSurface::Menubar);
        }
        if features.safe_find_stdin {
            operations.push(DesktopOpKind::Find);
        }
        operations.extend([DesktopOpKind::FocusWindow, DesktopOpKind::FocusControl]);
    }

    let mut keys = Vec::new();
    let mut hotkeys = Vec::new();
    if extended && features.guarded_input {
        if verified.keys {
            keys = allowed_standalone_keys(session);
            operations.push(DesktopOpKind::PressKey);
        }
        if verified.hotkeys {
            hotkeys = allowed_hotkeys(session);
            operations.push(DesktopOpKind::Hotkey);
        }
    }

    let mut gestures = Vec::new();
    if extended
        && features.contained_screenshot
        && verified.screenshot
        && ((is_macos && preflight.screen_recording_granted == Some(true))
            || (is_windows && preflight.screen_recording_granted != Some(false)))
    {
        operations.push(DesktopOpKind::Screenshot);
        if is_macos && features.guarded_input && !verified.gestures.is_empty() {
            gestures.extend_from_slice(verified.gestures);
            operations.push(DesktopOpKind::Pointer);
        }
    }

    DesktopAvailability { operations, surfaces, gestures, keys, hotkeys, rooted: extended }
}

fn check_scope(
    avail: &DesktopAvailability,
    root: Option<&str>,
    surface: Option<DesktopSurface>,
) -> Result<(), DesktopEngineError> {
    if surface.is_some_and(|s| !avail.supports_surface(s)) || (root.is_some() && !avail.rooted) {
        return Err(DesktopEngineError::unsupported("Desktop inspection scope unavailable on this host."));
    }
    if let Some(token) = root {
        if token.trim().is_empty() || surface.unwrap_or_default() != DesktopSurface::Window {
            return Err(invalid_req("A subtree requires a current window element."));
        }
    }
    Ok(())
}

/// Validates `op` against `avail` and protocol bounds BEFORE spawning any worker (`T-1929` §3.2, §4.1).
pub fn validate_op_against_availability(avail: &DesktopAvailability, op: &DesktopOp) -> Result<(), DesktopEngineError> {
    let kind = op.kind();
    if !avail.supports_op(kind) {
        return Err(DesktopEngineError::unsupported(format!(
            "Desktop operation '{}' is not available in the current host session or helper build.",
            kind.word()
        )));
    }
    match op {
        DesktopOp::ListApps | DesktopOp::ListWindows { .. } => Ok(()),
        DesktopOp::InspectWindow { root_handle, surface, max_depth, max_nodes, .. } => {
            check_scope(avail, root_handle.as_deref(), *surface)?;
            if *max_depth == Some(0)
                || *max_nodes == Some(0)
                || op.needs_extended_capability()
                    && (max_depth.is_some_and(|d| d > DESKTOP_HARD_MAX_DEPTH)
                        || max_nodes.is_some_and(|n| n > DESKTOP_HARD_MAX_NODES))
            {
                return Err(invalid_req("Invalid desktop inspection depth or node count."));
            }
            Ok(())
        }
        DesktopOp::Find { root_handle, surface, role, name, limit, .. } => {
            check_scope(avail, root_handle.as_deref(), *surface)?;
            if role.is_none() && name.is_none() {
                return Err(invalid_req("find requires at least one of role or name."));
            }
            if role.as_ref().is_some_and(|r| {
                r.trim().is_empty() || r.len() > DESKTOP_ROLE_MAX_BYTES || r.chars().any(char::is_control)
            }) {
                return Err(invalid_req("Invalid desktop role."));
            }
            if name.as_ref().is_some_and(|n| {
                n.trim().is_empty() || n.len() > DESKTOP_NAME_MAX_BYTES || n.chars().any(char::is_control)
            }) {
                return Err(invalid_req("Invalid desktop name."));
            }
            if limit.is_some_and(|n| !(1..=DESKTOP_FIND_MAX_LIMIT).contains(&n)) {
                return Err(invalid_req("Invalid desktop find limit."));
            }
            Ok(())
        }
        DesktopOp::InvokeControl { .. } | DesktopOp::FocusControl { .. } | DesktopOp::FocusWindow { .. } => Ok(()),
        DesktopOp::SetText { .. } => Ok(()),
        DesktopOp::Scroll { amount, .. } => {
            if let Some(amt) = amount {
                if *amt == 0 || *amt > DESKTOP_SCROLL_MAX_AMOUNT {
                    return Err(invalid_req(format!(
                        "scroll amount must be between 1 and {DESKTOP_SCROLL_MAX_AMOUNT}."
                    )));
                }
            }
            Ok(())
        }
        DesktopOp::PressKey { key, .. } => {
            if !key.is_standalone() || !avail.supports_key(*key) {
                return Err(DesktopEngineError::unsupported(format!(
                    "Desktop key '{}' is not allowed for pressKey on this host.",
                    key.word()
                )));
            }
            Ok(())
        }
        DesktopOp::Hotkey { modifiers, key, .. } => {
            if modifiers.is_empty() || modifiers.len() > DESKTOP_HOTKEY_MAX_MODIFIERS {
                return Err(invalid_req("hotkey requires between 1 and 3 distinct modifiers."));
            }
            let mut dedup = modifiers.clone();
            dedup.sort();
            dedup.dedup();
            if dedup.len() != modifiers.len() {
                return Err(invalid_req("hotkey modifiers must be distinct."));
            }
            if !avail.supports_hotkey(modifiers, *key) {
                return Err(DesktopEngineError::unsupported("Requested hotkey chord is not on this host's allowlist."));
            }
            Ok(())
        }
        DesktopOp::Screenshot { .. } => Ok(()),
        DesktopOp::Pointer { gesture, x, y, to_x, to_y, .. } => {
            if !avail.supports_gesture(*gesture) {
                return Err(DesktopEngineError::unsupported(format!(
                    "Desktop pointer gesture '{}' is not available on this host.",
                    gesture.word()
                )));
            }
            if *x > DESKTOP_COORD_MAX || *y > DESKTOP_COORD_MAX {
                return Err(invalid_req("pointer coordinates exceed allowed frame range."));
            }
            if gesture.requires_destination() {
                match (to_x, to_y) {
                    (Some(tx), Some(ty)) if *tx <= DESKTOP_COORD_MAX && *ty <= DESKTOP_COORD_MAX => {}
                    _ => return Err(invalid_req("drag requires valid finite toX and toY coordinates.")),
                }
            } else if to_x.is_some() || to_y.is_some() {
                return Err(invalid_req("toX and toY are only allowed for pointer drag."));
            }
            Ok(())
        }
    }
}

/// Converts a top-left pixel coordinate `(px, py)` inside a validated [`BoundFrameMeta`] into
/// logical screen points `(screen_x, screen_y)` using measured frame ratios (`T-1929` §3.2).
/// Never clamps out-of-bounds pixels; fails closed instead.
pub fn frame_pixel_to_screen_point(frame: &BoundFrameMeta, px: u16, py: u16) -> Result<(f64, f64), DesktopEngineError> {
    if frame.width == 0
        || frame.height == 0
        || !frame.window_x.is_finite()
        || !frame.window_y.is_finite()
        || !frame.window_width.is_finite()
        || !frame.window_height.is_finite()
        || frame.window_width <= 0.0
        || frame.window_height <= 0.0
    {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::StaleTarget,
            DesktopActionDisposition::NotDelivered,
            "Desktop frame geometry is invalid; capture a fresh screenshot.",
        ));
    }
    if px >= frame.width || py >= frame.height {
        return Err(invalid_req("Pointer pixel coordinate lies outside the captured window frame."));
    }
    let rel_x = (f64::from(px) + 0.5) / f64::from(frame.width);
    let rel_y = (f64::from(py) + 0.5) / f64::from(frame.height);
    let screen_x = frame.window_x + rel_x * frame.window_width;
    let screen_y = frame.window_y + rel_y * frame.window_height;
    if !screen_x.is_finite() || !screen_y.is_finite() {
        return Err(invalid_req("Computed pointer screen coordinate is not finite."));
    }
    Ok((screen_x, screen_y))
}

/// Formats a [`DesktopKey`] for `agent-desktop press` CLI syntax (`T-1929` §3.2).
pub fn helper_key_token(key: DesktopKey) -> &'static str {
    match key {
        DesktopKey::Tab => "tab",
        DesktopKey::Return => "return",
        DesktopKey::Escape => "escape",
        DesktopKey::Space => "space",
        DesktopKey::Up => "up",
        DesktopKey::Down => "down",
        DesktopKey::Left => "left",
        DesktopKey::Right => "right",
        DesktopKey::Home => "home",
        DesktopKey::End => "end",
        DesktopKey::PageUp => "pageup",
        DesktopKey::PageDown => "pagedown",
        DesktopKey::Backspace => "backspace",
        // The helper aliases "delete" to backspace (51). Forward Delete is 117.
        DesktopKey::Delete => "forwarddelete",
        DesktopKey::A => "a",
        DesktopKey::C => "c",
        DesktopKey::F => "f",
        DesktopKey::S => "s",
        DesktopKey::V => "v",
        DesktopKey::X => "x",
        DesktopKey::Z => "z",
        DesktopKey::Comma => ",",
        DesktopKey::Digit1 => "1",
        DesktopKey::Digit2 => "2",
        DesktopKey::Digit3 => "3",
        DesktopKey::Digit4 => "4",
        DesktopKey::Digit5 => "5",
        DesktopKey::Digit6 => "6",
        DesktopKey::Digit7 => "7",
        DesktopKey::Digit8 => "8",
        DesktopKey::Digit9 => "9",
    }
}

/// Formats a [`DesktopModifier`] for `agent-desktop press` CLI chord syntax.
pub fn helper_modifier_token(modifier: DesktopModifier) -> &'static str {
    match modifier {
        DesktopModifier::Cmd => "cmd",
        DesktopModifier::Ctrl => "ctrl",
        DesktopModifier::Alt => "alt",
        DesktopModifier::Shift => "shift",
    }
}

/// Formats a validated hotkey chord for `agent-desktop press` (`"cmd+,"`, `"shift+tab"`, etc.).
pub fn helper_chord_token(modifiers: &[DesktopModifier], key: DesktopKey) -> String {
    let mut parts: Vec<&'static str> = modifiers.iter().map(|m| helper_modifier_token(*m)).collect();
    parts.push(helper_key_token(key));
    parts.join("+")
}

fn invalid_req(msg: impl Into<String>) -> DesktopEngineError {
    DesktopEngineError::new(DesktopErrorCode::InvalidRequest, DesktopActionDisposition::NotDelivered, msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mac_preflight(ax: Option<bool>, sr: Option<bool>) -> OsPreflight {
        OsPreflight {
            session_class: "macos-aqua".to_owned(),
            accessibility_granted: ax,
            screen_recording_granted: sr,
            responsible_app: Some("ConsensFlow".to_owned()),
            evidence_level: "os-preflight".to_owned(),
            relaunch_required: false,
            reason: None,
            remediation: None,
        }
    }

    #[test]
    fn windows_interactive_exposes_twelve_window_operations_with_guarded_keys() {
        let names = ALL_REVIEWED_FEATURES.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(reviewed_features_for_os("windows", &names));
        assert!(!reviewed_features_for_os("windows", &names[..3]));
        let windows = OsPreflight { session_class: "windows-interactive".into(), ..mac_preflight(None, None) };
        let features = HelperFeatures::from_manifest(Some(REVIEWED_PATCH_REVISION), &names);
        let available = derive_availability(&windows, true, &features, false);
        let unguarded =
            derive_availability(&windows, true, &HelperFeatures { guarded_input: false, ..features.clone() }, false);
        for op in [DesktopOpKind::PressKey, DesktopOpKind::Hotkey, DesktopOpKind::SetText] {
            assert!(!unguarded.supports_op(op));
        }
        assert_eq!(
            available.operations,
            [
                DesktopOpKind::ListApps,
                DesktopOpKind::ListWindows,
                DesktopOpKind::InspectWindow,
                DesktopOpKind::InvokeControl,
                DesktopOpKind::SetText,
                DesktopOpKind::Scroll,
                DesktopOpKind::Find,
                DesktopOpKind::FocusWindow,
                DesktopOpKind::FocusControl,
                DesktopOpKind::PressKey,
                DesktopOpKind::Hotkey,
                DesktopOpKind::Screenshot,
            ]
        );
        assert_eq!(available.surfaces, [DesktopSurface::Window]);
        assert!(available.rooted);
        let denied = OsPreflight { screen_recording_granted: Some(false), ..windows.clone() };
        assert!(!derive_availability(&denied, true, &features, false).supports_op(DesktopOpKind::Screenshot));
        assert_eq!(available.keys, DesktopKey::STANDALONE);
        assert!(available.gestures.is_empty());
        let chords = available.hotkeys.iter().map(|c| helper_chord_token(&c.modifiers, c.key)).collect::<Vec<_>>();
        assert_eq!(
            chords,
            [
                "shift+tab",
                "shift+return",
                "ctrl+,",
                "ctrl+a",
                "ctrl+c",
                "ctrl+x",
                "ctrl+v",
                "ctrl+z",
                "ctrl+shift+z",
                "ctrl+f",
                "ctrl+s",
                "ctrl+1",
                "ctrl+2",
                "ctrl+3",
                "ctrl+4",
                "ctrl+5",
                "ctrl+6",
                "ctrl+7",
                "ctrl+8",
                "ctrl+9"
            ]
        );
        for denied in ["alt+f4", "ctrl+w", "ctrl+q", "cmd+a", "cmd+c", "alt+tab"] {
            assert!(!chords.iter().any(|c| c == denied));
        }
        assert!(derive_availability(&windows, true, &features, true).operations.is_empty());
    }

    #[test]
    fn availability_intersects_permissions_features_and_browser_auth_strictly() {
        let names = ALL_REVIEWED_FEATURES.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let all = HelperFeatures::from_manifest(Some(REVIEWED_PATCH_REVISION), &names);
        let legacy = HelperFeatures::default();
        assert_eq!(HelperFeatures::from_manifest(Some(REVIEWED_PATCH_REVISION - 1), &names), legacy);

        // 1. Legacy v1.4.1 build without v2 features never advertises find/focus/keys/screenshot/pointer.
        let avail_legacy = derive_availability(&mac_preflight(Some(true), Some(true)), true, &legacy, false);
        assert!(avail_legacy.supports_op(DesktopOpKind::InspectWindow));
        assert!(!avail_legacy.supports_op(DesktopOpKind::Find));
        for mode in [cf_proto::DesktopTextMode::Replace, cf_proto::DesktopTextMode::Insert] {
            let op = DesktopOp::SetText { element_handle: "fixture".into(), text: "A".into(), mode };
            assert!(validate_op_against_availability(&avail_legacy, &op).is_err());
            let current = derive_availability(&mac_preflight(Some(true), Some(true)), true, &all, false);
            assert!(validate_op_against_availability(&current, &op).is_ok());
        }
        assert!(!avail_legacy.supports_op(DesktopOpKind::FocusWindow));
        assert!(!avail_legacy.supports_op(DesktopOpKind::PressKey));
        assert!(!avail_legacy.supports_op(DesktopOpKind::Screenshot));
        assert!(!avail_legacy.supports_op(DesktopOpKind::Pointer));

        assert!(!avail_legacy.rooted);
        assert!(!avail_legacy.supports_surface(DesktopSurface::Menu));
        let granted = mac_preflight(Some(true), Some(true));
        let denied = mac_preflight(Some(true), Some(false));
        let semantic = derive_availability(&denied, true, &all, false);
        assert!(semantic.supports_op(DesktopOpKind::Find));
        assert!(semantic.supports_op(DesktopOpKind::FocusWindow));
        assert!(semantic.supports_surface(DesktopSurface::Menubar));
        assert!(!semantic.supports_surface(DesktopSurface::Menu));
        assert_eq!(semantic.supports_op(DesktopOpKind::PressKey), VERIFIED.keys);
        assert_eq!(semantic.supports_op(DesktopOpKind::Hotkey), VERIFIED.hotkeys);
        assert!(!semantic.supports_op(DesktopOpKind::Screenshot));
        assert!(!semantic.supports_op(DesktopOpKind::Pointer));
        let live = derive_availability(&granted, true, &all, false);
        assert_eq!(live.supports_op(DesktopOpKind::Screenshot), VERIFIED.screenshot);
        assert_eq!(live.gestures, VERIFIED.gestures);
        assert_eq!(live.supports_op(DesktopOpKind::Pointer), !live.gestures.is_empty());
        assert!(derive_availability(&granted, true, &all, true).operations.is_empty());
        for ax in [None, Some(false)] {
            assert!(derive_availability(&mac_preflight(ax, Some(true)), true, &all, false).operations.is_empty());
        }
        for platform in ["windows-interactive", "linux-x11", "linux-wayland"] {
            let other = OsPreflight { session_class: platform.into(), ..mac_preflight(Some(true), Some(true)) };
            let ops = derive_availability(&other, true, &all, false);
            assert_eq!(ops.supports_op(DesktopOpKind::Screenshot), platform == "windows-interactive");
            assert!(!ops.supports_op(DesktopOpKind::Pointer));
            assert_eq!(ops.supports_op(DesktopOpKind::PressKey), platform == "windows-interactive");
            assert_eq!(ops.supports_op(DesktopOpKind::Hotkey), platform == "windows-interactive");
            assert!(!ops.supports_surface(DesktopSurface::Menu));
        }
        let headless = OsPreflight { session_class: "macos-headless".into(), ..mac_preflight(Some(true), Some(true)) };
        assert!(derive_availability(&headless, true, &all, false).operations.is_empty());
    }

    #[test]
    fn unsupported_popup_reads_are_refused_before_command_preparation() {
        let all = HelperFeatures::from_manifest(
            Some(REVIEWED_PATCH_REVISION),
            &ALL_REVIEWED_FEATURES.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
        );
        let avail = derive_availability(&mac_preflight(Some(true), Some(true)), true, &all, false);
        assert_eq!(avail.surfaces, [DesktopSurface::Window, DesktopSurface::Menubar]);
        for op in [
            DesktopOp::InspectWindow {
                window_handle: "fixture".into(),
                root_handle: None,
                surface: Some(DesktopSurface::Menu),
                max_depth: None,
                max_nodes: None,
            },
            DesktopOp::Find {
                window_handle: "fixture".into(),
                root_handle: None,
                surface: Some(DesktopSurface::Menu),
                role: Some("menuitem".into()),
                name: None,
                exact: None,
                limit: None,
            },
        ] {
            assert!(avail.supports_op(op.kind()));
            let denied = validate_op_against_availability(&avail, &op).unwrap_err();
            assert_eq!(denied.code, DesktopErrorCode::Unsupported);
            assert_eq!(denied.disposition, DesktopActionDisposition::NotDelivered);
        }
    }

    #[test]
    fn standalone_key_evidence_does_not_authorize_hotkeys() {
        let all = HelperFeatures::from_manifest(
            Some(REVIEWED_PATCH_REVISION),
            &ALL_REVIEWED_FEATURES.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
        );
        let keys_only = derive_with_evidence(
            &mac_preflight(Some(true), Some(true)),
            true,
            &all,
            false,
            VerifiedRoutes { keys: true, ..Default::default() },
        );
        assert!(keys_only.supports_op(DesktopOpKind::PressKey));
        assert!(keys_only.supports_key(DesktopKey::Tab));
        assert!(!keys_only.supports_op(DesktopOpKind::Hotkey));
        assert!(keys_only.hotkeys.is_empty());
        let op = DesktopOp::Hotkey {
            window_handle: "fixture".into(),
            modifiers: vec![DesktopModifier::Shift],
            key: DesktopKey::Tab,
        };
        assert_eq!(validate_op_against_availability(&keys_only, &op).unwrap_err().code, DesktopErrorCode::Unsupported,);
    }

    #[test]
    fn frame_pixel_to_screen_point_maps_centers_and_rejects_out_of_bounds() {
        let frame = BoundFrameMeta {
            width: 800,
            height: 600,
            window_x: 100.0,
            window_y: 50.0,
            window_width: 400.0,
            window_height: 300.0,
            scale_factor: 2.0,
            consumed: false,
        };
        let (x, y) = frame_pixel_to_screen_point(&frame, 400, 300).unwrap();
        assert!((x - 300.25).abs() < 0.01, "x={x}");
        assert!((y - 200.25).abs() < 0.01, "y={y}");
        assert!(frame_pixel_to_screen_point(&frame, 800, 300).is_err());
        assert!(frame_pixel_to_screen_point(&frame, 400, 600).is_err());
    }

    #[test]
    fn editing_keys_and_chords_use_the_correct_helper_tokens() {
        let keys = allowed_standalone_keys("macos-aqua");
        for (key, token) in [(DesktopKey::Backspace, "backspace"), (DesktopKey::Delete, "forwarddelete")] {
            assert!(keys.contains(&key));
            assert_eq!(helper_key_token(key), token);
        }
        let chords = allowed_hotkeys("macos-aqua");
        for token in ["shift+return", "cmd+a", "cmd+c", "cmd+x", "cmd+v", "cmd+z", "cmd+shift+z", "cmd+f", "cmd+s"] {
            let chord = chords.iter().find(|c| c.display_chord() == token).unwrap();
            assert_eq!(helper_chord_token(&chord.modifiers, chord.key), token);
        }
        assert!(allowed_standalone_keys("linux-x11").is_empty());
    }

    #[test]
    fn hotkey_allowlist_excludes_dangerous_chords() {
        let chords = allowed_hotkeys("macos-aqua");
        assert!(chords.contains(&DesktopChord::new(vec![DesktopModifier::Cmd], DesktopKey::Comma)));
        assert!(chords.contains(&DesktopChord::new(vec![DesktopModifier::Shift], DesktopKey::Tab)));
        for allowed in ["cmd+c", "cmd+v", "cmd+x"] {
            assert!(chords.iter().any(|c| c.display_chord() == allowed), "{allowed}");
        }
        for forbidden in ["cmd+n", "cmd+q", "cmd+w", "cmd+h", "cmd+m", "cmd+backspace", "cmd+delete", "cmd+space"] {
            assert!(!chords.iter().any(|c| c.display_chord() == forbidden), "{forbidden}");
        }
        assert!(!chords.contains(&DesktopChord::new(vec![DesktopModifier::Ctrl], DesktopKey::Left)));
        assert_eq!(helper_chord_token(&[DesktopModifier::Cmd], DesktopKey::Comma), "cmd+,");
        assert_eq!(helper_chord_token(&[DesktopModifier::Shift], DesktopKey::Tab), "shift+tab");
    }
}
