//! Local-only, bounded, zero-prompt, zero-screenshot OS readiness preflights for Computer Use
//! (`[BCU-09]`, `eval-bcu-05`).
//!
//! - **macOS:** queries CoreGraphics `CGSessionCopyCurrentDictionary()` (`kCGSSessionOnConsoleKey`,
//!   `kCGSSessionLoginDoneKey`, `CGSSessionScreenIsLocked`) plus
//!   `AXIsProcessTrustedWithOptions({ kAXTrustedCheckOptionPrompt: false })` and
//!   `CGPreflightScreenCaptureAccess()` directly via Apple framework FFI with RAII `CFRelease`,
//!   and infers the honest TCC responsible app name without ever showing an OS prompt or taking a
//!   screenshot. Missing optional Screen Recording never disables verified semantic AX actions.
//! - **Windows:** verifies real Win32 session state (`ProcessIdToSessionId`, `WTSConnectState`,
//!   `WTSGetActiveConsoleSessionId`, `GetProcessWindowStation` + `WSF_VISIBLE`, and
//!   `OpenInputDesktop` + `UOI_NAME == "Default"`) rather than trusting `SESSIONNAME` alone.
//! - **Linux:** honestly inspects `WAYLAND_DISPLAY` and `DISPLAY`.
//! - **Cross-OS / synthetic tests:** when `os != std::env::consts::OS` or an explicit
//!   [`PreflightOverride`] is supplied, evaluates pure `Env` classification without invoking host
//!   native FFI for a different operating system.

use std::path::Path;

use cf_base::env::Env;

/// Environment override naming the responsible macOS app shown in TCC remediation guidance.
pub const RESPONSIBLE_APP_ENV: &str = "CF4_RESPONSIBLE_APP";

/// Normalized local OS preflight result (session class + OS permission state), independent of
/// whether the `agent-desktop` executable is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsPreflight {
    pub session_class: String,
    pub accessibility_granted: Option<bool>,
    pub screen_recording_granted: Option<bool>,
    pub responsible_app: Option<String>,
    pub evidence_level: String,
    pub relaunch_required: bool,
    pub reason: Option<String>,
    pub remediation: Option<String>,
}

/// Optional deterministic override used by unit and contract tests so tests never depend on or
/// alter live OS permissions or interactive desktop sessions.
#[derive(Debug, Clone, Default)]
pub struct PreflightOverride {
    pub session_class: Option<String>,
    pub accessibility_granted: Option<Option<bool>>,
    pub screen_recording_granted: Option<Option<bool>>,
    pub responsible_app: Option<Option<String>>,
    pub evidence_level: Option<String>,
    pub relaunch_required: Option<bool>,
    pub reason: Option<Option<String>>,
    pub remediation: Option<Option<String>>,
}

impl PreflightOverride {
    /// Convenience constructor for an interactive, accessibility-granted simulated session.
    #[cfg(all(test, unix))]
    pub(crate) fn ready_for(os: &str) -> Self {
        let (session_class, ax, sr) = match os {
            "macos" => ("macos-aqua", Some(Some(true)), Some(Some(false))),
            "windows" => ("windows-interactive", Some(None), Some(None)),
            "linux" => ("linux-x11", Some(None), Some(None)),
            _ => ("macos-aqua", Some(Some(true)), Some(Some(false))),
        };
        Self {
            session_class: Some(session_class.to_owned()),
            accessibility_granted: ax,
            screen_recording_granted: sr,
            responsible_app: Some(Some("ConsensFlow".to_owned())),
            evidence_level: Some("test-override".to_owned()),
            relaunch_required: Some(false),
            reason: Some(None),
            remediation: Some(None),
        }
    }
}

/// Runs the strictly local, zero-prompt, zero-screenshot OS preflight for `os` and `env`.
///
/// - When `override_cfg` is `Some`, starts from pure `Env` classification and applies explicit
///   override fields without touching host-native OS APIs.
/// - When `override_cfg` is `None` and `os == std::env::consts::OS`, executes the real native OS
///   preflight for this machine.
/// - When `os != std::env::consts::OS`, uses pure `Env` classification so cross-OS unit tests on
///   another host OS never execute mismatched native FFI.
pub fn probe_os_preflight(os: &str, env: &Env, override_cfg: Option<&PreflightOverride>) -> OsPreflight {
    if let Some(ov) = override_cfg {
        let mut base = probe_simulated_env(os, env);
        apply_override(&mut base, ov);
        return base;
    }

    if os == std::env::consts::OS {
        return probe_native_os(env);
    }

    probe_simulated_env(os, env)
}

fn apply_override(target: &mut OsPreflight, ov: &PreflightOverride) {
    if let Some(class) = &ov.session_class {
        target.session_class = class.clone();
    }
    if let Some(ax) = ov.accessibility_granted {
        target.accessibility_granted = ax;
    }
    if let Some(sr) = ov.screen_recording_granted {
        target.screen_recording_granted = sr;
    }
    if let Some(app) = &ov.responsible_app {
        target.responsible_app = app.clone();
    }
    if let Some(level) = &ov.evidence_level {
        target.evidence_level = level.clone();
    }
    if let Some(relaunch) = ov.relaunch_required {
        target.relaunch_required = relaunch;
    }
    if let Some(reason) = &ov.reason {
        target.reason = reason.clone();
    } else if target.accessibility_granted == Some(false) && target.reason.is_none() {
        let app = target.responsible_app.as_deref().unwrap_or("ConsensFlow");
        let (reason, _) = macos_control_permission_copy(app, None);
        target.reason = Some(reason);
    }
    if let Some(remediation) = &ov.remediation {
        target.remediation = remediation.clone();
    } else if target.accessibility_granted == Some(false) && target.remediation.is_none() {
        let app = target.responsible_app.as_deref().unwrap_or("ConsensFlow");
        let (_, remediation) = macos_control_permission_copy(app, None);
        target.remediation = Some(remediation);
    }
}

/// System Settings URL for the legacy macOS Accessibility pane (macOS 26 and earlier).
pub const MACOS_ACCESSIBILITY_PANE_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";
/// System Settings URL for the top-level Privacy & Security pane (macOS 27+, where non-assistive
/// desktop control moved out of Accessibility into Device Control and Data Access / System & App
/// Protection Override).
pub const MACOS_SECURITY_PANE_URL: &str = "x-apple.systempreferences:com.apple.preference.security";
/// System Settings URL for Screen & System Audio Recording (optional macOS window screenshots).
pub const MACOS_SCREEN_RECORDING_PANE_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";

/// Parses a macOS `kern.osproductversion` string (e.g. `"27.3"` or `"15.4.1"`) into `(major, minor)`.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn parse_macos_major_minor(raw: &str) -> Option<(u32, u32)> {
    let parts = crate::desktop_feed::parse_os_version(raw.trim()).ok()?;
    match parts.as_slice() {
        [major, minor, _] => Some((*major, *minor)),
        _ => None,
    }
}

/// The running Mac's `(major, minor)` OS version, read without a subprocess via `sysctlbyname`;
/// `None` off macOS or when unreadable.
pub fn current_macos_version() -> Option<(u32, u32)> {
    #[cfg(target_os = "macos")]
    {
        macos::read_product_version().and_then(|raw| parse_macos_major_minor(&raw))
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// System Settings URL to open for macOS desktop-control permissions:
/// - macOS 26 and earlier open `?Privacy_Accessibility`.
/// - macOS 27+ (and unknown versions) open top-level Privacy & Security so macOS 27.3+ users are
///   never sent into the empty assistive-only Accessibility screen.
pub fn macos_control_permission_settings_url(version: Option<(u32, u32)>) -> &'static str {
    match version {
        Some((major, _)) if major <= 26 => MACOS_ACCESSIBILITY_PANE_URL,
        _ => MACOS_SECURITY_PANE_URL,
    }
}

/// Honest macOS version-aware `(reason, remediation)` copy when desktop-control permission
/// (`AXIsProcessTrustedWithOptions`) is not granted:
/// - macOS 27.3+: `System & App Protection Override` (Accessibility is assistive-only, no `+`).
/// - macOS 27.0–27.2: `Device Control and Data Access`.
/// - macOS 26 and earlier: `Accessibility`.
/// - Unknown / simulated: names `System & App Protection Override` with fallback note for <= 26.
pub fn macos_control_permission_copy(app_label: &str, version: Option<(u32, u32)>) -> (String, String) {
    match version {
        Some((major, minor)) if major > 27 || (major == 27 && minor >= 3) => (
            format!("macOS System & App Protection Override permission is not granted for {app_label}."),
            format!(
                "Open System Settings > Privacy & Security > System & App Protection Override, click + to add and \
                 allow {app_label} (not Accessibility, which macOS 27.3+ reserves for assistive tools), then click Run \
                 checks."
            ),
        ),
        Some((27, _)) => (
            format!("macOS Device Control and Data Access permission is not granted for {app_label}."),
            format!(
                "Open System Settings > Privacy & Security > Device Control and Data Access, add and allow \
                 {app_label}, then click Run checks."
            ),
        ),
        Some(_) => (
            format!("macOS Accessibility permission is not granted for {app_label}."),
            format!(
                "Open System Settings > Privacy & Security > Accessibility, turn on {app_label} (click + to add it if \
                 not listed), then click Run checks."
            ),
        ),
        None => (
            format!("macOS desktop control permission is not granted for {app_label}."),
            format!(
                "Open System Settings > Privacy & Security > System & App Protection Override (or Accessibility on \
                 macOS 26 and earlier), add and allow {app_label}, then click Run checks."
            ),
        ),
    }
}

/// Explicitly triggers macOS's native desktop-control permission prompt
/// (`AXIsProcessTrustedWithOptions({ kAXTrustedCheckOptionPrompt: true })`) when the user clicks
/// the permission button in Settings. Never called automatically by preflight or `Run checks`.
/// Returns whether permission is currently granted (`false` off macOS).
pub fn request_macos_control_permission_prompt() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::request_ax_trusted_with_prompt()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Explicitly triggers macOS's native Screen Recording permission registration
/// (`CGRequestScreenCaptureAccess`) when the user clicks `Open Screen Recording` in Settings.
/// Never called automatically by preflight or `Run checks`. Returns whether permission is
/// currently granted (`false` off macOS).
pub fn request_macos_screen_recording_prompt() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::request_screen_recording_with_prompt()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

fn probe_native_os(env: &Env) -> OsPreflight {
    #[cfg(target_os = "macos")]
    {
        macos::probe(env)
    }
    #[cfg(windows)]
    {
        windows::probe(env)
    }
    #[cfg(target_os = "linux")]
    {
        probe_linux_env(env, "os-preflight")
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        probe_simulated_env(std::env::consts::OS, env)
    }
}

/// Pure `Env`-based classification used for cross-OS simulation and unit testing without native FFI.
pub(crate) fn probe_simulated_env(os: &str, env: &Env) -> OsPreflight {
    match os {
        "macos" => {
            let responsible_app = responsible_app_from_env_or_exe(env, false);
            if crate::capabilities::is_headless("macos", env) {
                OsPreflight {
                    session_class: "macos-headless".to_owned(),
                    accessibility_granted: None,
                    screen_recording_granted: None,
                    responsible_app,
                    evidence_level: "env-simulated".to_owned(),
                    relaunch_required: false,
                    reason: Some(
                        "Host is running in headless boot mode without an interactive macOS GUI session.".to_owned(),
                    ),
                    remediation: Some(
                        "Start the ConsensFlow host from your signed-in macOS desktop session.".to_owned(),
                    ),
                }
            } else {
                OsPreflight {
                    session_class: "macos-aqua".to_owned(),
                    accessibility_granted: None,
                    screen_recording_granted: None,
                    responsible_app,
                    evidence_level: "env-simulated".to_owned(),
                    relaunch_required: false,
                    reason: None,
                    remediation: None,
                }
            }
        }
        "windows" => {
            if crate::capabilities::is_headless("windows", env) {
                OsPreflight {
                    session_class: "windows-session-0".to_owned(),
                    accessibility_granted: None,
                    screen_recording_granted: None,
                    responsible_app: None,
                    evidence_level: "env-simulated".to_owned(),
                    relaunch_required: false,
                    reason: Some("Host is running outside a signed-in interactive Windows desktop session.".to_owned()),
                    remediation: Some("Start the host from the signed-in desktop session.".to_owned()),
                }
            } else {
                OsPreflight {
                    session_class: "windows-interactive".to_owned(),
                    accessibility_granted: None,
                    screen_recording_granted: None,
                    responsible_app: None,
                    evidence_level: "env-simulated".to_owned(),
                    relaunch_required: false,
                    reason: None,
                    remediation: None,
                }
            }
        }
        "linux" => probe_linux_env(env, "env-simulated"),
        other => OsPreflight {
            session_class: format!("{other}-unknown"),
            accessibility_granted: None,
            screen_recording_granted: None,
            responsible_app: None,
            evidence_level: "env-simulated".to_owned(),
            relaunch_required: false,
            reason: Some(format!("Unsupported desktop operating system '{other}'.")),
            remediation: None,
        },
    }
}

fn probe_linux_env(env: &Env, evidence_level: &str) -> OsPreflight {
    let has_wayland = env.text("WAYLAND_DISPLAY").is_some_and(|v| !v.trim().is_empty());
    let has_x11 = env.text("DISPLAY").is_some_and(|v| !v.trim().is_empty());
    if has_wayland {
        OsPreflight {
            session_class: "linux-wayland".to_owned(),
            accessibility_granted: None,
            screen_recording_granted: None,
            responsible_app: None,
            evidence_level: evidence_level.to_owned(),
            relaunch_required: false,
            reason: None,
            remediation: None,
        }
    } else if has_x11 {
        OsPreflight {
            session_class: "linux-x11".to_owned(),
            accessibility_granted: None,
            screen_recording_granted: None,
            responsible_app: None,
            evidence_level: evidence_level.to_owned(),
            relaunch_required: false,
            reason: None,
            remediation: None,
        }
    } else {
        OsPreflight {
            session_class: "linux-headless".to_owned(),
            accessibility_granted: None,
            screen_recording_granted: None,
            responsible_app: None,
            evidence_level: evidence_level.to_owned(),
            relaunch_required: false,
            reason: Some("No graphical Linux display (DISPLAY or WAYLAND_DISPLAY) is available.".to_owned()),
            remediation: Some("Start the host inside an interactive X11 or Wayland desktop session.".to_owned()),
        }
    }
}

/// Resolves `responsible_app`: `CF4_RESPONSIBLE_APP` if set, otherwise inferred from the current
/// executable path when `fallback_current_exe` is enabled.
fn responsible_app_from_env_or_exe(env: &Env, fallback_current_exe: bool) -> Option<String> {
    if let Some(explicit) = env.text(RESPONSIBLE_APP_ENV).map(str::trim).filter(|s| !s.is_empty()) {
        return Some(explicit.to_owned());
    }
    if fallback_current_exe {
        if let Ok(exe) = std::env::current_exe() {
            return infer_responsible_app_from_exe(&exe);
        }
    }
    None
}

/// Infers an honest responsible app display name from an executable path:
/// walks `.app` bundle ancestors first (e.g. `/Applications/ConsensFlow.app/Contents/MacOS/cf-host`
/// -> `"ConsensFlow"`), falling back to the executable basename.
pub(crate) fn infer_responsible_app_from_exe(exe: &Path) -> Option<String> {
    for ancestor in exe.ancestors() {
        let is_app_bundle =
            ancestor.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("app"));
        if is_app_bundle {
            if let Some(stem) = ancestor.file_stem().and_then(|s| s.to_str()).map(str::trim).filter(|s| !s.is_empty()) {
                return Some(stem.to_owned());
            }
        }
    }
    exe.file_name().and_then(|n| n.to_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// Pure Windows session classifier shared between the real Win32 FFI probe and cross-platform unit
/// tests. Never trusts `SESSIONNAME` alone.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn classify_windows_session(
    pid_session: Option<u32>,
    connect_state: Option<i32>,
    active_console_session: Option<u32>,
    winsta_visible: bool,
    input_desktop_name: Option<&str>,
) -> OsPreflight {
    const WTS_ACTIVE: i32 = 0;
    const WTS_DISCONNECTED: i32 = 4;

    let session_id = match pid_session {
        Some(0) => {
            return OsPreflight {
                session_class: "windows-session-0".to_owned(),
                accessibility_granted: None,
                screen_recording_granted: None,
                responsible_app: None,
                evidence_level: "os-preflight".to_owned(),
                relaunch_required: false,
                reason: Some(
                    "Host is running in Windows Session 0 (non-interactive service or SSH session).".to_owned(),
                ),
                remediation: Some("Start the host from the signed-in interactive Windows desktop session.".to_owned()),
            };
        }
        Some(id) => id,
        None => {
            return OsPreflight {
                session_class: "windows-session-0".to_owned(),
                accessibility_granted: None,
                screen_recording_granted: None,
                responsible_app: None,
                evidence_level: "os-preflight".to_owned(),
                relaunch_required: false,
                reason: Some("Unable to verify the host's Windows session ID.".to_owned()),
                remediation: Some("Start the host from the signed-in interactive Windows desktop session.".to_owned()),
            };
        }
    };

    // Remember: `OpenInputDesktop` can still succeed on a disconnected RDP session, so WTS connect
    // state MUST be checked first (`eval-bcu-05`).
    match connect_state {
        Some(WTS_DISCONNECTED) => {
            return OsPreflight {
                session_class: "windows-disconnected".to_owned(),
                accessibility_granted: None,
                screen_recording_granted: None,
                responsible_app: None,
                evidence_level: "os-preflight".to_owned(),
                relaunch_required: false,
                reason: Some(
                    "Windows user session is disconnected (for example a disconnected RDP session).".to_owned(),
                ),
                remediation: Some(
                    "Reconnect to the signed-in interactive Windows session before using Computer Use.".to_owned(),
                ),
            };
        }
        Some(WTS_ACTIVE) => {}
        Some(_) => {
            // Non-active connect state: allow only if this session is verified as the active console.
            if active_console_session != Some(session_id) {
                return OsPreflight {
                    session_class: "windows-disconnected".to_owned(),
                    accessibility_granted: None,
                    screen_recording_granted: None,
                    responsible_app: None,
                    evidence_level: "os-preflight".to_owned(),
                    relaunch_required: false,
                    reason: Some(
                        "Windows session is not active on the console or an active remote session.".to_owned(),
                    ),
                    remediation: Some(
                        "Sign in or reconnect to the active interactive Windows desktop session.".to_owned(),
                    ),
                };
            }
        }
        None => {
            // WTS query failed: fall back strictly to active console verification; otherwise fail closed.
            if active_console_session != Some(session_id) {
                return OsPreflight {
                    session_class: "windows-disconnected".to_owned(),
                    accessibility_granted: None,
                    screen_recording_granted: None,
                    responsible_app: None,
                    evidence_level: "os-preflight".to_owned(),
                    relaunch_required: false,
                    reason: Some("Unable to confirm an active interactive Windows session.".to_owned()),
                    remediation: Some(
                        "Start the host from the signed-in interactive Windows desktop session.".to_owned(),
                    ),
                };
            }
        }
    }

    if !winsta_visible {
        return OsPreflight {
            session_class: "windows-session-0".to_owned(),
            accessibility_granted: None,
            screen_recording_granted: None,
            responsible_app: None,
            evidence_level: "os-preflight".to_owned(),
            relaunch_required: false,
            reason: Some("Host process window station is not interactive (WSF_VISIBLE is absent).".to_owned()),
            remediation: Some("Start the host from the signed-in interactive Windows desktop session.".to_owned()),
        };
    }

    match input_desktop_name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) if name.eq_ignore_ascii_case("Default") => OsPreflight {
            session_class: "windows-interactive".to_owned(),
            accessibility_granted: None,
            screen_recording_granted: None,
            responsible_app: None,
            evidence_level: "os-preflight".to_owned(),
            relaunch_required: false,
            reason: None,
            remediation: None,
        },
        Some(other) => OsPreflight {
            session_class: "windows-locked".to_owned(),
            accessibility_granted: None,
            screen_recording_granted: None,
            responsible_app: None,
            evidence_level: "os-preflight".to_owned(),
            relaunch_required: false,
            reason: Some(format!(
                "Windows input desktop is '{other}' (locked screen or secure UAC desktop), not 'Default'."
            )),
            remediation: Some(
                "Unlock the Windows desktop and dismiss any lock screen or UAC prompt before using Computer Use."
                    .to_owned(),
            ),
        },
        None => OsPreflight {
            session_class: "windows-locked".to_owned(),
            accessibility_granted: None,
            screen_recording_granted: None,
            responsible_app: None,
            evidence_level: "os-preflight".to_owned(),
            relaunch_required: false,
            reason: Some(
                "Windows interactive input desktop is inaccessible (desktop locked, UAC active, or no input desktop)."
                    .to_owned(),
            ),
            remediation: Some(
                "Unlock the Windows desktop and dismiss any lock screen or UAC prompt before using Computer Use."
                    .to_owned(),
            ),
        },
    }
}

/// Pure macOS session classifier shared between the real CoreGraphics FFI probe and cross-platform
/// unit tests (`[BCU-09]`, Blocker #10). Never infers Aqua solely from environment variables.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
#[allow(clippy::too_many_arguments)]
pub(crate) fn classify_macos_session(
    env_headless: bool,
    has_session_dict: bool,
    on_console: Option<bool>,
    login_done: Option<bool>,
    screen_locked: Option<bool>,
    responsible_app: Option<String>,
    macos_version: Option<(u32, u32)>,
    ax_granted: impl FnOnce() -> bool,
    screen_granted: impl FnOnce() -> bool,
) -> OsPreflight {
    if env_headless {
        return OsPreflight {
            session_class: "macos-headless".to_owned(),
            accessibility_granted: None,
            screen_recording_granted: None,
            responsible_app,
            evidence_level: "os-preflight".to_owned(),
            relaunch_required: false,
            reason: Some("Host is running in headless boot mode without an interactive macOS GUI session.".to_owned()),
            remediation: Some("Start the ConsensFlow host from your signed-in macOS desktop session.".to_owned()),
        };
    }

    if !has_session_dict {
        return OsPreflight {
            session_class: "macos-headless".to_owned(),
            accessibility_granted: None,
            screen_recording_granted: None,
            responsible_app,
            evidence_level: "os-preflight".to_owned(),
            relaunch_required: false,
            reason: Some("No interactive macOS Quartz GUI session is attached to this host.".to_owned()),
            remediation: Some("Start the ConsensFlow host from your signed-in macOS desktop session.".to_owned()),
        };
    }

    if screen_locked == Some(true) {
        return OsPreflight {
            session_class: "macos-locked".to_owned(),
            accessibility_granted: None,
            screen_recording_granted: None,
            responsible_app,
            evidence_level: "os-preflight".to_owned(),
            relaunch_required: false,
            reason: Some("macOS desktop screen is locked.".to_owned()),
            remediation: Some("Unlock the macOS desktop before using Computer Use.".to_owned()),
        };
    }

    if on_console != Some(true) || login_done == Some(false) {
        return OsPreflight {
            session_class: "macos-headless".to_owned(),
            accessibility_granted: None,
            screen_recording_granted: None,
            responsible_app,
            evidence_level: "os-preflight".to_owned(),
            relaunch_required: false,
            reason: Some("macOS GUI session is off-console or logged out.".to_owned()),
            remediation: Some(
                "Sign in to the active macOS console desktop session before using Computer Use.".to_owned(),
            ),
        };
    }

    let ax = ax_granted();
    let screen = screen_granted();
    let app_label = responsible_app.as_deref().unwrap_or("ConsensFlow");
    let (reason, remediation) = if ax {
        (None, None)
    } else {
        let (why, fix) = macos_control_permission_copy(app_label, macos_version);
        (Some(why), Some(fix))
    };

    OsPreflight {
        session_class: "macos-aqua".to_owned(),
        accessibility_granted: Some(ax),
        screen_recording_granted: Some(screen),
        responsible_app,
        evidence_level: "os-preflight".to_owned(),
        relaunch_required: false,
        reason,
        remediation,
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::c_void;

    use cf_base::env::Env;

    use super::{classify_macos_session, responsible_app_from_env_or_exe, OsPreflight};

    type CFAllocatorRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFTypeRef = *const c_void;
    type CFTypeID = usize;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_SINT32_TYPE: isize = 3;

    #[repr(C)]
    struct CfOpaque {
        _private: [u8; 0],
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        static kAXTrustedCheckOptionPrompt: CFTypeRef;
        fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> u8;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
        fn CGRequestScreenCaptureAccess() -> bool;
        fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFBooleanFalse: CFTypeRef;
        static kCFBooleanTrue: CFTypeRef;
        static kCFTypeDictionaryKeyCallBacks: CfOpaque;
        static kCFTypeDictionaryValueCallBacks: CfOpaque;
        fn CFDictionaryCreate(
            allocator: CFAllocatorRef,
            keys: *const *const c_void,
            values: *const *const c_void,
            num_values: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFDictionaryRef;
        fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: CFTypeRef) -> CFTypeRef;
        fn CFStringCreateWithBytes(
            alloc: CFAllocatorRef,
            bytes: *const u8,
            num_bytes: isize,
            encoding: u32,
            is_external_representation: u8,
        ) -> CFTypeRef;
        fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
        fn CFBooleanGetTypeID() -> CFTypeID;
        fn CFBooleanGetValue(boolean: CFTypeRef) -> u8;
        fn CFNumberGetTypeID() -> CFTypeID;
        fn CFNumberGetValue(number: CFTypeRef, the_type: isize, value_ptr: *mut c_void) -> u8;
        fn CFRelease(cf: CFTypeRef);
    }

    extern "C" {
        fn sysctlbyname(
            name: *const std::ffi::c_char,
            oldp: *mut c_void,
            oldlenp: *mut usize,
            newp: *const c_void,
            newlen: usize,
        ) -> i32;
    }

    const MAX_SYSCTL_BYTES: usize = 128;

    /// Reads `kern.osproductversion` without spawning a subprocess (e.g. `"27.3"` or `"15.4.1"`).
    pub(super) fn read_product_version() -> Option<String> {
        let name = c"kern.osproductversion";
        let mut size: usize = 0;
        // SAFETY: NUL-terminated sysctl name with null output buffer queries only the byte length.
        let rc = unsafe { sysctlbyname(name.as_ptr(), std::ptr::null_mut(), &mut size, std::ptr::null(), 0) };
        if rc != 0 || size == 0 || size > MAX_SYSCTL_BYTES {
            return None;
        }
        let mut buf = [0u8; MAX_SYSCTL_BYTES];
        let mut len = buf.len();
        // SAFETY: `buf` is writable for `len` bytes and `len` is initialized to its capacity.
        let rc = unsafe { sysctlbyname(name.as_ptr(), buf.as_mut_ptr().cast(), &mut len, std::ptr::null(), 0) };
        if rc != 0 || len > buf.len() {
            return None;
        }
        let raw = std::str::from_utf8(buf.get(..len)?).ok()?;
        Some(raw.trim_end_matches(|c: char| c == '\0' || c.is_whitespace()).to_owned())
    }

    struct CfOwned(CFTypeRef);

    impl Drop for CfOwned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was created by a CoreFoundation `Create`/`Copy` function and is released once.
                unsafe { CFRelease(self.0) };
            }
        }
    }

    /// Reads a boolean (or integer 0/1) entry from a CoreGraphics session dictionary without
    /// triggering any OS prompt.
    fn dict_bool(dict: CFDictionaryRef, key: &str) -> Option<bool> {
        let Ok(len) = isize::try_from(key.len()) else {
            return None;
        };
        // SAFETY: `key` bytes remain valid for the duration of `CFStringCreateWithBytes`; the
        // returned `CFString` is owned by `_key_guard` and released unconditionally on drop.
        // `CFDictionaryGetValue` returns a borrowed reference valid while `dict` is alive.
        unsafe {
            let cf_key = CFStringCreateWithBytes(std::ptr::null(), key.as_ptr(), len, K_CF_STRING_ENCODING_UTF8, 0);
            if cf_key.is_null() {
                return None;
            }
            let _key_guard = CfOwned(cf_key);
            let val = CFDictionaryGetValue(dict, cf_key);
            if val.is_null() {
                return None;
            }
            let type_id = CFGetTypeID(val);
            if type_id == CFBooleanGetTypeID() {
                return Some(CFBooleanGetValue(val) != 0);
            }
            if type_id == CFNumberGetTypeID() {
                let mut num: i32 = 0;
                if CFNumberGetValue(val, K_CF_NUMBER_SINT32_TYPE, std::ptr::from_mut(&mut num).cast()) != 0 {
                    return Some(num != 0);
                }
            }
            None
        }
    }

    /// Queries macOS desktop-control trust with `{ kAXTrustedCheckOptionPrompt: prompt }`.
    fn ax_trusted(prompt: bool) -> bool {
        // SAFETY: `kAXTrustedCheckOptionPrompt` and `kCFBooleanTrue`/`kCFBooleanFalse` are
        // immutable framework-owned CoreFoundation constants; `CFDictionaryCreate` retains them
        // and `CfOwned` releases the allocated dictionary unconditionally on drop.
        unsafe {
            let keys = [kAXTrustedCheckOptionPrompt];
            let values = [if prompt { kCFBooleanTrue } else { kCFBooleanFalse }];
            let dict = CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                1,
                (&raw const kCFTypeDictionaryKeyCallBacks).cast::<c_void>(),
                (&raw const kCFTypeDictionaryValueCallBacks).cast::<c_void>(),
            );
            if dict.is_null() {
                return false;
            }
            let _guard = CfOwned(dict);
            AXIsProcessTrustedWithOptions(dict) != 0
        }
    }

    /// Queries macOS Accessibility / Protection Override trust strictly with no OS prompt.
    fn check_ax_trusted_no_prompt() -> bool {
        ax_trusted(false)
    }

    /// Explicitly prompts macOS to register this app for desktop-control permission.
    pub(super) fn request_ax_trusted_with_prompt() -> bool {
        ax_trusted(true)
    }

    /// Queries macOS Screen Recording preflight with zero prompt and zero screenshot.
    fn check_screen_recording_no_prompt() -> bool {
        // SAFETY: `CGPreflightScreenCaptureAccess` is a pure read-only CoreGraphics preflight API
        // that never prompts the user or captures pixels.
        unsafe { CGPreflightScreenCaptureAccess() }
    }

    /// Explicitly registers this app for macOS Screen Recording permission on user click.
    pub(super) fn request_screen_recording_with_prompt() -> bool {
        // SAFETY: `CGRequestScreenCaptureAccess` takes no pointers and returns a plain boolean.
        unsafe { CGRequestScreenCaptureAccess() }
    }

    pub(super) fn probe(env: &Env) -> OsPreflight {
        let responsible_app = responsible_app_from_env_or_exe(env, true);
        let macos_version = super::current_macos_version();
        let env_headless = crate::capabilities::is_headless("macos", env);
        if env_headless {
            return classify_macos_session(
                true,
                false,
                None,
                None,
                None,
                responsible_app,
                macos_version,
                || false,
                || false,
            );
        }

        // SAFETY: `CGSessionCopyCurrentDictionary` is a pure read-only CoreGraphics session query
        // (zero TCC prompts, zero screenshots); non-null result is owned and released via `CfOwned`.
        let dict = unsafe { CGSessionCopyCurrentDictionary() };
        if dict.is_null() {
            return classify_macos_session(
                false,
                false,
                None,
                None,
                None,
                responsible_app,
                macos_version,
                || false,
                || false,
            );
        }
        let _dict_guard = CfOwned(dict);
        // Official Apple `CGSession.h` key strings (`kCGSessionOnConsoleKey` = `"kCGSSessionOnConsoleKey"`,
        // `kCGSessionLoginDoneKey` = `"kCGSSessionLoginDoneKey"`) + WindowServer lock key.
        let on_console = dict_bool(dict, "kCGSSessionOnConsoleKey");
        let login_done = dict_bool(dict, "kCGSSessionLoginDoneKey");
        let screen_locked = dict_bool(dict, "CGSSessionScreenIsLocked");

        classify_macos_session(
            false,
            true,
            on_console,
            login_done,
            screen_locked,
            responsible_app,
            macos_version,
            check_ax_trusted_no_prompt,
            check_screen_recording_no_prompt,
        )
    }
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;

    use cf_base::env::Env;
    use windows_sys::Win32::System::RemoteDesktop::{
        ProcessIdToSessionId, WTSConnectState, WTSFreeMemory, WTSGetActiveConsoleSessionId,
        WTSQuerySessionInformationW, WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION,
    };
    use windows_sys::Win32::System::StationsAndDesktops::{
        CloseDesktop, GetProcessWindowStation, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_READOBJECTS, HDESK,
        UOI_FLAGS, UOI_NAME, USEROBJECTFLAGS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;

    use super::{classify_windows_session, responsible_app_from_env_or_exe, OsPreflight};

    /// `WSF_VISIBLE` flag on `USEROBJECTFLAGS::dwFlags` for interactive window stations.
    const WSF_VISIBLE: u32 = 0x0001;

    struct WtsMemGuard(*mut c_void);

    impl Drop for WtsMemGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by `WTSQuerySessionInformationW` and is freed once.
                unsafe { WTSFreeMemory(self.0) };
            }
        }
    }

    struct DesktopGuard(HDESK);

    impl Drop for DesktopGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was returned by `OpenInputDesktop` and is closed once.
                unsafe { CloseDesktop(self.0) };
            }
        }
    }

    fn query_current_pid_session() -> Option<u32> {
        let mut session_id = 0u32;
        // SAFETY: plain Win32 query writing into a stack local.
        let ok = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session_id) };
        (ok != 0).then_some(session_id)
    }

    fn query_wts_connect_state() -> Option<i32> {
        let mut raw_ptr: *mut u16 = std::ptr::null_mut();
        let mut bytes_returned = 0u32;
        // SAFETY: Win32 allocates the buffer and `WtsMemGuard` unconditionally calls `WTSFreeMemory`.
        let ok = unsafe {
            WTSQuerySessionInformationW(
                WTS_CURRENT_SERVER_HANDLE,
                WTS_CURRENT_SESSION,
                WTSConnectState,
                &mut raw_ptr,
                &mut bytes_returned,
            )
        };
        if ok == 0 || raw_ptr.is_null() {
            return None;
        }
        let _guard = WtsMemGuard(raw_ptr.cast::<c_void>());
        if (bytes_returned as usize) < std::mem::size_of::<i32>() {
            return None;
        }
        // SAFETY: `bytes_returned >= size_of::<i32>()` and `raw_ptr` points to valid WTS memory
        // alive until `_guard` drops; `read_unaligned` avoids alignment assumptions.
        let state = unsafe { std::ptr::read_unaligned(raw_ptr.cast::<i32>()) };
        Some(state)
    }

    fn query_active_console_session() -> Option<u32> {
        // SAFETY: pure Win32 query returning `0xFFFF_FFFF` when no console session is attached.
        let id = unsafe { WTSGetActiveConsoleSessionId() };
        (id != u32::MAX).then_some(id)
    }

    fn query_winsta_visible() -> bool {
        // SAFETY: `GetProcessWindowStation` returns a process-owned handle that MUST NOT be closed.
        let h_winsta = unsafe { GetProcessWindowStation() };
        if h_winsta.is_null() {
            return false;
        }
        let mut flags = USEROBJECTFLAGS { fInherit: 0, fReserved: 0, dwFlags: 0 };
        let mut needed = 0u32;
        let Ok(size) = u32::try_from(std::mem::size_of::<USEROBJECTFLAGS>()) else {
            return false;
        };
        // SAFETY: `h_winsta` is valid for this call and `flags` is writable for `size` bytes.
        let ok = unsafe {
            GetUserObjectInformationW(h_winsta, UOI_FLAGS, std::ptr::from_mut(&mut flags).cast(), size, &mut needed)
        };
        ok != 0 && (flags.dwFlags & WSF_VISIBLE) != 0
    }

    fn query_input_desktop_name() -> Option<String> {
        // SAFETY: opens the current input desktop read-only; `DesktopGuard` always calls `CloseDesktop`.
        let h_desk = unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS) };
        if h_desk.is_null() {
            return None;
        }
        let guard = DesktopGuard(h_desk);
        let mut buf = [0u16; 256];
        let mut needed = 0u32;
        let Ok(byte_len) = u32::try_from(buf.len() * std::mem::size_of::<u16>()) else {
            return None;
        };
        // SAFETY: `guard.0` is open and `buf` is writable for `byte_len` bytes.
        let ok =
            unsafe { GetUserObjectInformationW(guard.0, UOI_NAME, buf.as_mut_ptr().cast(), byte_len, &mut needed) };
        if ok == 0 {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    pub(super) fn probe(env: &Env) -> OsPreflight {
        let pid_session = query_current_pid_session();
        let connect_state = query_wts_connect_state();
        let active_console = query_active_console_session();
        let winsta_visible = query_winsta_visible();
        let desktop_name = query_input_desktop_name();

        let mut preflight = classify_windows_session(
            pid_session,
            connect_state,
            active_console,
            winsta_visible,
            desktop_name.as_deref(),
        );
        preflight.responsible_app = responsible_app_from_env_or_exe(env, true);
        preflight
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn responsible_app_inference_prefers_app_bundle_then_exe_basename() {
        assert_eq!(
            infer_responsible_app_from_exe(&PathBuf::from("/Applications/ConsensFlow.app/Contents/MacOS/cf-host")),
            Some("ConsensFlow".to_owned())
        );
        assert_eq!(
            infer_responsible_app_from_exe(&PathBuf::from(
                "/Applications/ConsensFlow Candidate.app/Contents/Helpers/cf-host"
            )),
            Some("ConsensFlow Candidate".to_owned())
        );
        assert_eq!(
            infer_responsible_app_from_exe(&PathBuf::from("/usr/local/bin/cf-host")),
            Some("cf-host".to_owned())
        );
        let env = Env::from_pairs([(RESPONSIBLE_APP_ENV, "CustomApp")]);
        assert_eq!(responsible_app_from_env_or_exe(&env, true), Some("CustomApp".to_owned()));
    }

    #[test]
    fn windows_session_classifier_catches_session0_disconnected_locked_and_interactive() {
        // Session 0 -> windows-session-0 even if desktop name looks populated.
        let s0 = classify_windows_session(Some(0), Some(0), Some(1), true, Some("Default"));
        assert_eq!(s0.session_class, "windows-session-0");

        // Disconnected RDP: OpenInputDesktop can still return "Default" on disconnected RDP,
        // so WTSDisconnected MUST win!
        let disc = classify_windows_session(Some(2), Some(4), Some(1), true, Some("Default"));
        assert_eq!(disc.session_class, "windows-disconnected");

        // Active RDP session (session 2 != console 1, but WTSActive == 0) with visible winsta + Default desktop.
        let rdp_active = classify_windows_session(Some(2), Some(0), Some(1), true, Some("Default"));
        assert_eq!(rdp_active.session_class, "windows-interactive");
        assert!(rdp_active.reason.is_none());

        // Non-active non-console session -> windows-disconnected.
        let non_active = classify_windows_session(Some(2), Some(1), Some(1), true, Some("Default"));
        assert_eq!(non_active.session_class, "windows-disconnected");

        // Non-visible window station -> windows-session-0.
        let invisible = classify_windows_session(Some(1), Some(0), Some(1), false, Some("Default"));
        assert_eq!(invisible.session_class, "windows-session-0");

        // Locked / Winlogon / UAC secure desktop -> windows-locked.
        let winlogon = classify_windows_session(Some(1), Some(0), Some(1), true, Some("Winlogon"));
        assert_eq!(winlogon.session_class, "windows-locked");
        assert!(winlogon.reason.as_deref().unwrap_or("").contains("Winlogon"));

        let inaccessible = classify_windows_session(Some(1), Some(0), Some(1), true, None);
        assert_eq!(inaccessible.session_class, "windows-locked");

        // Console interactive unlocked Default desktop -> windows-interactive.
        let console = classify_windows_session(Some(1), Some(0), Some(1), true, Some("Default"));
        assert_eq!(console.session_class, "windows-interactive");
        assert!(console.reason.is_none());
    }

    #[test]
    fn linux_and_cross_os_simulated_preflights_classify_honestly() {
        let headless = Env::from_pairs([("HOME", "/tmp/h")]);
        assert_eq!(probe_os_preflight("linux", &headless, None).session_class, "linux-headless");

        let x11 = Env::from_pairs([("DISPLAY", ":0")]);
        assert_eq!(probe_os_preflight("linux", &x11, None).session_class, "linux-x11");

        let wayland = Env::from_pairs([("WAYLAND_DISPLAY", "wayland-0"), ("DISPLAY", ":0")]);
        assert_eq!(probe_os_preflight("linux", &wayland, None).session_class, "linux-wayland");

        // Cross-OS synthetic Windows check on Unix (or Unix check on Windows) uses pure env simulation.
        let win_empty = Env::from_pairs([("USERPROFILE", r"C:\Users\dev")]);
        let win_sim = probe_simulated_env("windows", &win_empty);
        assert_eq!(win_sim.session_class, "windows-session-0");
        let win_console = Env::from_pairs([("SESSIONNAME", "Console")]);
        assert_eq!(probe_simulated_env("windows", &win_console).session_class, "windows-interactive");

        // macOS boot daemon without GUI session reports macos-headless.
        let mac_boot = Env::from_pairs([("CF4_RUN_MODE", "boot")]);
        assert_eq!(probe_os_preflight("macos", &mac_boot, None).session_class, "macos-headless");
    }

    #[test]
    fn macos_session_classifier_detects_locked_off_console_logged_out_and_aqua() {
        // No CGSession dictionary -> macos-headless (never infers Aqua from env alone!).
        let no_dict = classify_macos_session(
            false,
            false,
            None,
            None,
            None,
            Some("ConsensFlow".into()),
            Some((27, 3)),
            || true,
            || true,
        );
        assert_eq!(no_dict.session_class, "macos-headless");
        assert!(no_dict.accessibility_granted.is_none());

        // Screen locked (`CGSSessionScreenIsLocked == true`) -> macos-locked!
        let locked = classify_macos_session(
            false,
            true,
            Some(true),
            Some(true),
            Some(true),
            Some("ConsensFlow".into()),
            Some((27, 3)),
            || true,
            || true,
        );
        assert_eq!(locked.session_class, "macos-locked");
        assert!(locked.reason.as_deref().unwrap_or("").contains("locked"));

        // Off-console (`kCGSSessionOnConsoleKey == false` or absent) -> macos-headless!
        let off_console = classify_macos_session(
            false,
            true,
            Some(false),
            Some(true),
            None,
            Some("ConsensFlow".into()),
            Some((27, 3)),
            || true,
            || true,
        );
        assert_eq!(off_console.session_class, "macos-headless");

        let absent_console = classify_macos_session(
            false,
            true,
            None,
            Some(true),
            None,
            Some("ConsensFlow".into()),
            Some((27, 3)),
            || true,
            || true,
        );
        assert_eq!(absent_console.session_class, "macos-headless");

        // Logged out (`kCGSSessionLoginDoneKey == false`) -> macos-headless!
        let logged_out = classify_macos_session(
            false,
            true,
            Some(true),
            Some(false),
            None,
            Some("ConsensFlow".into()),
            Some((27, 3)),
            || true,
            || true,
        );
        assert_eq!(logged_out.session_class, "macos-headless");

        // On-console, logged-in, unlocked -> macos-aqua with AX + Screen Recording status!
        let aqua = classify_macos_session(
            false,
            true,
            Some(true),
            Some(true),
            Some(false),
            Some("ConsensFlow".into()),
            Some((27, 3)),
            || true,
            || false,
        );
        assert_eq!(aqua.session_class, "macos-aqua");
        assert_eq!(aqua.accessibility_granted, Some(true));
        assert_eq!(aqua.screen_recording_granted, Some(false));
        assert!(aqua.reason.is_none());
    }

    #[test]
    fn macos_control_permission_copy_and_settings_url_match_os_version() {
        // macOS 26 and earlier: Accessibility pane + Accessibility anchor.
        for ver in [(15, 4), (26, 2)] {
            let (reason, fix) = macos_control_permission_copy("ConsensFlow 4", Some(ver));
            assert!(reason.contains("Accessibility permission"), "{ver:?}: {reason}");
            assert!(fix.contains("Privacy & Security > Accessibility"), "{ver:?}: {fix}");
            assert!(fix.contains("Run checks"), "{ver:?}: {fix}");
            assert!(!fix.contains("then Verify"), "{ver:?}: {fix}");
            assert_eq!(macos_control_permission_settings_url(Some(ver)), MACOS_ACCESSIBILITY_PANE_URL);
        }

        // macOS 27.0–27.2: Device Control and Data Access + top-level Privacy & Security URL.
        for ver in [(27, 0), (27, 2)] {
            let (reason, fix) = macos_control_permission_copy("ConsensFlow 4", Some(ver));
            assert!(reason.contains("Device Control and Data Access permission"), "{ver:?}: {reason}");
            assert!(fix.contains("Privacy & Security > Device Control and Data Access"), "{ver:?}: {fix}");
            assert!(fix.contains("Run checks"), "{ver:?}: {fix}");
            assert_eq!(macos_control_permission_settings_url(Some(ver)), MACOS_SECURITY_PANE_URL);
        }

        // macOS 27.3+: System & App Protection Override (explicitly warning off assistive-only Accessibility).
        for ver in [(27, 3), (27, 5), (28, 0)] {
            let (reason, fix) = macos_control_permission_copy("ConsensFlow 4", Some(ver));
            assert!(reason.contains("System & App Protection Override permission"), "{ver:?}: {reason}");
            assert!(fix.contains("Privacy & Security > System & App Protection Override"), "{ver:?}: {fix}");
            assert!(fix.contains("not Accessibility"), "{ver:?}: {fix}");
            assert!(fix.contains("Run checks"), "{ver:?}: {fix}");
            assert_eq!(macos_control_permission_settings_url(Some(ver)), MACOS_SECURITY_PANE_URL);
        }

        // Unknown / simulated macOS version: version-neutral guidance naming Protection Override + <= 26 fallback.
        let (reason, fix) = macos_control_permission_copy("ConsensFlow 4", None);
        assert!(reason.contains("desktop control permission"), "{reason}");
        assert!(fix.contains("System & App Protection Override"), "{fix}");
        assert!(fix.contains("Run checks"), "{fix}");
        assert_eq!(macos_control_permission_settings_url(None), MACOS_SECURITY_PANE_URL);

        // Aqua denied on macOS 27.3 surfaces Protection Override copy through classify_macos_session.
        let denied_273 = classify_macos_session(
            false,
            true,
            Some(true),
            Some(true),
            Some(false),
            Some("ConsensFlow 4".into()),
            Some((27, 3)),
            || false,
            || false,
        );
        assert_eq!(denied_273.accessibility_granted, Some(false));
        assert!(denied_273.reason.as_deref().unwrap_or("").contains("System & App Protection Override"));
        assert!(denied_273.remediation.as_deref().unwrap_or("").contains("System & App Protection Override"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_native_preflight_runs_zero_prompt_and_populates_permissions() {
        let env = Env::from_pairs([("TERM_PROGRAM", "Terminal.app")]);
        let preflight = probe_os_preflight("macos", &env, None);
        assert_eq!(preflight.evidence_level, "os-preflight");
        assert!(preflight.responsible_app.is_some());
        assert!(
            matches!(preflight.session_class.as_str(), "macos-aqua" | "macos-locked" | "macos-headless"),
            "unexpected macOS session_class: {}",
            preflight.session_class
        );
        if preflight.session_class == "macos-aqua" {
            assert!(preflight.accessibility_granted.is_some());
            assert!(preflight.screen_recording_granted.is_some());
        }
    }
}
