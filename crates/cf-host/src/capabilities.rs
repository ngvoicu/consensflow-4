//! Per-host capability settings (`Browser Use` / `Computer Use`), read-only 7-harness config
//! scanning, zero-cost local `Verify` probes, browser runtime provisioning, and 14-row status view
//! (`BCU-07` — Stream A Track 1, `m-5361`).
//!
//! `server.rs` delegates `HostRequest::HostCapabilitiesGet`, `HostCapabilitiesSet`,
//! `HostCapabilitiesVerify`, and `HostBrowserProvision` directly here. Every status row and every
//! terminal launch calls the exact same pure [`cf_harness::capabilities::plan_harness_capabilities`]
//! function so Settings and launches can never disagree.

use std::collections::{BTreeMap, HashSet};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_base::time::{Clock as _, SystemClock};
use cf_engine::BoardError;
use cf_harness::capabilities::{
    classify_mcp_server, combined_fingerprint, plan_harness_capabilities, sanitize_native_source_name,
    scan_harness_config, CapabilityEngineState, CompetingServerKind, DesktopSessionKind, EngineReadiness,
    HarnessCapabilityPlan, HarnessConfigScan, MachineFacts, SurfaceProbeOutcome,
};
use cf_process::{Heard, Program};
use cf_proto::{
    BrowserRuntimeState, BrowserRuntimeStatusView, CapabilityKind, CapabilityMode, HarnessEffectiveIntegration,
    HostCapabilitiesSettings, HostCapabilitiesView, HostErrorCode, HostRequest, HostResponse,
};
use serde_json::Value;

use crate::board::{BoardRuntime, LaunchedCapabilities};
use crate::browser::{BrowserEngineProbe, BrowserProvisionError, BrowserService, ProvisionLockGuard};
use crate::history::Folders;
use crate::server::HostIdentity;

/// Strict upper bound for any single local zero-cost `Verify` subprocess probe.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// In-memory result of the most recent local `HostCapabilitiesVerify` (or successful
/// `HostBrowserProvision`) run on this host.
///
/// Used only while the settings revision, host fingerprint (harness configs and binaries, browser
/// runtime files and status), and browser engine state still match the host's, and cleared when
/// they no longer do. Replaced by the next Verify or provisioning; also cleared on host restart
/// (never persisted), settings change, or a failed provisioning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VerifiedCapabilitiesCache {
    pub(crate) revision: u64,
    pub(crate) config_fingerprint: String,
    pub(crate) per_harness_fingerprints: BTreeMap<String, String>,
    pub(crate) browser_engine_state: String,
    /// Disposable engine self-test probe outcome recorded during `Verify` when `BrowserUse` is
    /// `ConsensFlow`, or by provisioning (`None` when `BrowserUse` is `Native` and no self-test ran).
    pub(crate) browser_self_test: Option<BrowserEngineProbe>,
    /// Local zero-prompt Computer Use readiness check recorded during `Verify` when `ComputerUse`
    /// is `ConsensFlow` and both engine availability and semantic support are confirmed.
    pub(crate) computer_self_test_passed: bool,
    pub(crate) verified_at_ms: u64,
    pub(crate) probe_outcomes: BTreeMap<String, SurfaceProbeOutcome>,
}

/// Detects whether this host currently lacks an interactive graphical desktop session
/// (e.g., headless Linux with no `DISPLAY`/`WAYLAND_DISPLAY`, Windows Session 0 services, or
/// unattended macOS boot daemon).
pub(crate) fn is_headless(os: &str, env: &Env) -> bool {
    match os {
        "linux" => {
            let has_display = env.text("DISPLAY").is_some_and(|v| !v.trim().is_empty());
            let has_wayland = env.text("WAYLAND_DISPLAY").is_some_and(|v| !v.trim().is_empty());
            !(has_display || has_wayland)
        }
        "windows" => {
            if env.text("CF4_RUN_MODE") == Some("boot") {
                return true;
            }
            // Conservative when session hints are absent (e.g. headless SSH or Windows services):
            // treat as interactive only when `SESSIONNAME` explicitly names a Console or RDP session.
            match env.text("SESSIONNAME").map(str::trim).filter(|s| !s.is_empty()) {
                Some(name) => {
                    let lower = name.to_ascii_lowercase();
                    !(lower == "console" || lower.starts_with("rdp-"))
                }
                None => true,
            }
        }
        "macos" => {
            env.text("CF4_RUN_MODE") == Some("boot")
                && env.text("DISPLAY").is_none()
                && env.text("TERM_PROGRAM").is_none()
        }
        _ => true,
    }
}

/// Classifies the host desktop session for capability planning (`eval-bcu-06.md` §3.1).
pub(crate) fn desktop_session_kind(os: &str, env: &Env) -> DesktopSessionKind {
    match os {
        "linux" => {
            if is_headless("linux", env) {
                DesktopSessionKind::NoDisplay
            } else {
                DesktopSessionKind::Interactive
            }
        }
        "windows" => {
            if is_headless("windows", env) {
                DesktopSessionKind::Session0
            } else {
                DesktopSessionKind::Interactive
            }
        }
        "macos" => {
            if is_headless("macos", env) {
                DesktopSessionKind::NoDisplay
            } else {
                DesktopSessionKind::Interactive
            }
        }
        _ => DesktopSessionKind::Unknown,
    }
}

/// Maps a probed `DesktopReadinessView::session_class` into [`DesktopSessionKind`] for capability
/// planning (`[BCU-09]`).
pub(crate) fn desktop_session_kind_for_class(session_class: &str) -> DesktopSessionKind {
    match session_class.trim() {
        "macos-aqua" | "windows-interactive" | "linux-x11" | "linux-wayland" => DesktopSessionKind::Interactive,
        "macos-headless" | "linux-headless" => DesktopSessionKind::NoDisplay,
        "windows-session-0" => DesktopSessionKind::Session0,
        "macos-locked" | "windows-locked" | "windows-disconnected" => DesktopSessionKind::Locked,
        _ => DesktopSessionKind::Unknown,
    }
}

/// Whether CF4-managed persistent authenticated browser sign-in is in scope for this platform
/// (`m-4556`: local desktop, remote desktop, and headless Linux via interactive remote viewer;
/// conservative on headless Windows/macOS when no interactive desktop session is present).
pub(crate) fn auth_browser_supported(os: &str, headless: bool) -> bool {
    match os {
        "linux" => true,
        "macos" | "windows" => !headless,
        _ => false,
    }
}

/// Deterministic non-secret fingerprint key representing browser engine readiness and runtime
/// artifacts so cache entries invalidate whenever the local browser runtime is provisioned,
/// modified, emptied, or removed.
pub(crate) fn browser_engine_state_key(probe: &BrowserEngineProbe, runtime_fingerprint: &str) -> String {
    format!(
        "avail={};engine={};ver={};detail={};rt={runtime_fingerprint}",
        probe.available,
        probe.engine_name,
        probe.browser_version.as_deref().unwrap_or(""),
        probe.detail.as_deref().unwrap_or("")
    )
}

/// Whether this host is currently headless, preferring authoritative `os-preflight` session
/// classification over env heuristics (`SESSIONNAME` is often absent in Windows GUI and
/// interactive Scheduled Task launches even inside an active Session 1 desktop).
pub(crate) fn is_headless_for_runtime(os: &str, env: &Env, computer_runtime: &cf_proto::DesktopReadinessView) -> bool {
    if env.text("CF4_RUN_MODE") == Some("boot") {
        return is_headless(os, env) || crate::desktop::is_headless_session_class(&computer_runtime.session_class);
    }
    if computer_runtime.evidence_level == "os-preflight" {
        return crate::desktop::is_headless_session_class(&computer_runtime.session_class);
    }
    is_headless(os, env) || crate::desktop::is_headless_session_class(&computer_runtime.session_class)
}

/// Whether a host running `os` with `env` is headless, consulting the live OS preflight when `os`
/// matches the current platform and falling back to [`is_headless`] for boot mode or cross-OS
/// simulation.
pub(crate) fn is_headless_for_host(os: &str, env: &Env) -> bool {
    if env.text("CF4_RUN_MODE") == Some("boot") || os != std::env::consts::OS {
        return is_headless(os, env);
    }
    let preflight = crate::desktop::preflight::probe_os_preflight(os, env, None);
    if preflight.evidence_level == "os-preflight" {
        return crate::desktop::is_headless_session_class(&preflight.session_class);
    }
    is_headless(os, env)
}

/// Maps the local [`BrowserEngineProbe`] and desktop session facts into the planner's
/// [`EngineReadiness`] for a member launch, which acts on readiness alone.
#[cfg(all(test, unix))]
pub(crate) fn engine_readiness(
    os: &str,
    env: &Env,
    browser_probe: &BrowserEngineProbe,
    browser_self_test_passed: bool,
) -> EngineReadiness {
    let computer_runtime =
        crate::desktop::agent_desktop::probe_local_readiness(os, std::env::consts::ARCH, env, "", "Local");
    runtime_engine_readiness(os, env, browser_probe, None, Some(&computer_runtime), browser_self_test_passed, false)
}

/// Computes both [`EngineReadiness`] and [`DesktopSessionKind`] for a member launch from the exact
/// same [`DesktopService`] OS preflight used by `HostCapabilitiesGet` / `HostCapabilitiesVerify`,
/// so member launches never disagree with Settings (e.g. interactive Windows processes without
/// `SESSIONNAME`).
pub(crate) fn launch_engine_and_desktop(
    os: &str,
    env: &Env,
    desktop: &crate::desktop::DesktopService,
    browser_probe: &BrowserEngineProbe,
    browser_self_test_passed: bool,
) -> (EngineReadiness, DesktopSessionKind) {
    let computer_runtime = desktop.probe_in_env_for_platform(env, "", "Local", os, std::env::consts::ARCH);
    let desktop_kind = desktop_session_kind_for_class(&computer_runtime.session_class);
    let engine = runtime_engine_readiness(
        os,
        env,
        browser_probe,
        None,
        Some(&computer_runtime),
        browser_self_test_passed,
        false,
    );
    (engine, desktop_kind)
}

/// [`engine_readiness`], with an unavailable browser engine explained by the host's browser
/// `runtime` status and Computer Use readiness mapped directly from `computer_runtime` (`[BCU-09]`).
fn runtime_engine_readiness(
    os: &str,
    env: &Env,
    browser_probe: &BrowserEngineProbe,
    runtime: Option<&BrowserRuntimeStatusView>,
    computer_runtime: Option<&cf_proto::DesktopReadinessView>,
    browser_self_test_passed: bool,
    computer_self_test_passed: bool,
) -> EngineReadiness {
    let (computer, computer_verified) = match computer_runtime {
        Some(readiness) => {
            let state = computer_engine_state(readiness);
            let verified = computer_self_test_passed && readiness.engine_available && readiness.semantic_supported;
            (state, verified)
        }
        None => {
            let fallback = match desktop_session_kind(os, env) {
                DesktopSessionKind::NoDisplay => CapabilityEngineState::UnsupportedMachine {
                    reason: "noDisplay",
                    detail: "Computer Use requires an interactive graphical desktop session.".to_owned(),
                },
                DesktopSessionKind::Session0 => CapabilityEngineState::UnsupportedMachine {
                    reason: "session0",
                    detail: "Start the host from the signed-in desktop session.".to_owned(),
                },
                DesktopSessionKind::Interactive | DesktopSessionKind::Locked | DesktopSessionKind::Unknown => {
                    CapabilityEngineState::EngineMissing {
                        detail: "ConsensFlow Computer Use engine is not installed on this host.".to_owned(),
                    }
                }
            };
            (fallback, false)
        }
    };

    EngineReadiness {
        browser: browser_engine_state(browser_probe, runtime),
        computer,
        browser_self_test_passed: browser_probe.available && browser_self_test_passed,
        computer_self_test_passed: computer_verified,
    }
}

/// Maps a local [`cf_proto::DesktopReadinessView`] into the planner's [`CapabilityEngineState`]
/// for Computer Use (`[BCU-09]`).
fn computer_engine_state(readiness: &cf_proto::DesktopReadinessView) -> CapabilityEngineState {
    let class = readiness.session_class.as_str();
    match class {
        "macos-headless" | "linux-headless" => CapabilityEngineState::UnsupportedMachine {
            reason: "noDisplay",
            detail: readiness
                .reason
                .clone()
                .unwrap_or_else(|| "Computer Use requires an interactive graphical desktop session.".to_owned()),
        },
        "macos-locked" => CapabilityEngineState::UnsupportedMachine {
            reason: "noDisplay",
            detail: readiness.remediation.clone().or_else(|| readiness.reason.clone()).unwrap_or_else(|| {
                "macOS desktop screen is locked; unlock the desktop before using Computer Use.".to_owned()
            }),
        },
        "windows-session-0" | "windows-disconnected" | "windows-locked" => {
            let fallback = match class {
                "windows-disconnected" => {
                    "Windows session is disconnected; reconnect to the signed-in interactive desktop session."
                }
                "windows-locked" => {
                    "Windows desktop is locked or showing a secure prompt; unlock the desktop before using Computer Use."
                }
                _ => "Start the host from the signed-in desktop session.",
            };
            CapabilityEngineState::UnsupportedMachine {
                reason: "session0",
                detail: readiness
                    .remediation
                    .clone()
                    .or_else(|| readiness.reason.clone())
                    .unwrap_or_else(|| fallback.to_owned()),
            }
        }
        _ if crate::desktop::is_headless_session_class(class) => CapabilityEngineState::UnsupportedMachine {
            reason: "noDisplay",
            detail: readiness
                .reason
                .clone()
                .unwrap_or_else(|| "Computer Use requires an interactive graphical desktop session.".to_owned()),
        },
        _ if !readiness.engine_available => CapabilityEngineState::EngineMissing {
            detail: readiness
                .reason
                .clone()
                .unwrap_or_else(|| "ConsensFlow Computer Use engine is not installed on this host.".to_owned()),
        },
        _ if readiness.accessibility_granted == Some(false) => CapabilityEngineState::PermissionMissing {
            detail: readiness
                .reason
                .clone()
                .unwrap_or_else(|| "Operating-system Accessibility permission is not granted.".to_owned()),
            remediation: readiness.remediation.clone(),
        },
        _ if readiness.engine_available && readiness.semantic_supported => CapabilityEngineState::Ready,
        _ => CapabilityEngineState::EngineMissing {
            detail: readiness
                .reason
                .clone()
                .unwrap_or_else(|| "ConsensFlow Computer Use engine is not ready on this host.".to_owned()),
        },
    }
}

/// The planner's state of ConsensFlow's browser engine.
///
/// The probe (or disposable self-test) alone decides whether the engine is ready, exactly as member
/// launches decide. When it is not, the runtime status says why in Choice B's terms (`m-5361`):
/// Node.js and npm are installed by hand, while the runtime and its Chrome for Testing are installed
/// or repaired from Host Settings — no remediation ever asks for a terminal `npm install`.
fn browser_engine_state(
    probe: &BrowserEngineProbe,
    runtime: Option<&BrowserRuntimeStatusView>,
) -> CapabilityEngineState {
    if probe.available {
        return CapabilityEngineState::Ready;
    }
    let probe_detail = || {
        probe.detail.clone().unwrap_or_else(|| "ConsensFlow's browser engine is not installed on this host.".to_owned())
    };
    let Some(runtime) = runtime else {
        return CapabilityEngineState::EngineMissing { detail: probe_detail() };
    };
    let runtime_detail = || runtime.detail.clone().unwrap_or_else(probe_detail);
    let detail = match runtime.state {
        BrowserRuntimeState::MissingBrowser | BrowserRuntimeState::RevisionMismatch => {
            let detail = runtime_detail();
            return CapabilityEngineState::BrowserMissing { install_hint: Some(detail.clone()), detail };
        }
        BrowserRuntimeState::MissingNode | BrowserRuntimeState::MissingNpm => {
            runtime.manual_prerequisite.clone().unwrap_or_else(runtime_detail)
        }
        BrowserRuntimeState::Failed => runtime.manual_prerequisite.clone().unwrap_or_else(|| {
            format!(
                "Select Repair runtime in Host Settings to finish installing ConsensFlow's browser runtime. Last attempt: {}",
                runtime_detail()
            )
        }),
        BrowserRuntimeState::MissingRuntime | BrowserRuntimeState::Provisioning => runtime_detail(),
        // Installed, yet the probe or the disposable self-test failed: its own words say why.
        BrowserRuntimeState::Ready => probe_detail(),
    };
    CapabilityEngineState::EngineMissing { detail }
}

/// Computes a per-harness cache fingerprint combining the personal config scan hash with the
/// installed binary's path, size, and mtime so config edits OR harness upgrades invalidate
/// cached `Verify` results (`eval-bcu-06.md` §3.4).
pub(crate) fn harness_cache_fingerprint(scan: &HarnessConfigScan, binary: Option<&Path>) -> String {
    let bin_part = match binary {
        None => "bin=missing".to_owned(),
        Some(path) => match std::fs::metadata(path) {
            Ok(meta) => {
                let mtime_ns = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos());
                format!("bin={};len={};mtime={mtime_ns}", path.display(), meta.len())
            }
            Err(_) => format!("bin={};unreadable", path.display()),
        },
    };
    combined_fingerprint(&[("scan", scan.config_fingerprint.as_str()), ("bin", bin_part.as_str())])
}

struct ScannedHarness {
    id: &'static str,
    binary: Option<PathBuf>,
    scan: HarnessConfigScan,
}

struct HostScanSnapshot {
    native_memory_enabled: bool,
    desktop: DesktopSessionKind,
    launch_dir_has_percent: bool,
    browser_probe: BrowserEngineProbe,
    browser_engine_state: String,
    /// The browser runtime as scanned, before any verification (`disposable_verified` is false).
    browser_runtime: BrowserRuntimeStatusView,
    /// Host Computer Use readiness snapshot probed locally without user prompts (`BCU-09`).
    computer_runtime: cf_proto::DesktopReadinessView,
    harnesses: Vec<ScannedHarness>,
    per_harness_fingerprints: BTreeMap<String, String>,
    combined_fingerprint: String,
}

impl HostScanSnapshot {
    /// Engine readiness for this scan, from the disposable self-test when one ran.
    fn engine(
        &self,
        os: &str,
        env: &Env,
        browser_self_test: Option<&BrowserEngineProbe>,
        computer_self_test_passed: bool,
    ) -> EngineReadiness {
        let (probe, self_test_passed) = browser_self_test.map_or((&self.browser_probe, false), |p| (p, p.available));
        runtime_engine_readiness(
            os,
            env,
            probe,
            Some(&self.browser_runtime),
            Some(&self.computer_runtime),
            self_test_passed,
            computer_self_test_passed,
        )
    }
}

/// Scans the host as it is now. `installed` is the lock of an install that has just finished: its
/// holder sees the runtime as installed, while everyone else still sees `Provisioning` until the
/// install's outcome is cached and the lock released.
fn collect_host_scan(
    board: Option<&Arc<BoardRuntime>>,
    browser: &BrowserService,
    desktop_svc: Option<&crate::desktop::DesktopService>,
    identity: &HostIdentity,
    env: &Env,
    installed: Option<&ProvisionLockGuard>,
) -> HostScanSnapshot {
    let browser_probe = browser.probe_in_env(env);
    let runtime_fp = browser.runtime_fingerprint_in_env(env);
    let browser_runtime = match installed {
        Some(guard) => browser.runtime_status_after_provision(env, false, guard),
        None => browser.runtime_status_in_env(env, false),
    };
    let browser_engine_state = browser_engine_state_key(&browser_probe, &runtime_fp);
    let fallback_desktop;
    let desktop_ref = match desktop_svc {
        Some(svc) => svc,
        None => match board {
            Some(b) => b.desktop().as_ref(),
            None => {
                fallback_desktop = crate::desktop::DesktopService::new();
                &fallback_desktop
            }
        },
    };
    let computer_runtime =
        desktop_ref.probe_in_env_for_platform(env, &identity.host_id, &identity.hostname, &identity.os, &identity.arch);
    let computer_runtime_fp = desktop_ref.runtime_fingerprint_in_env(env);
    let desktop = desktop_session_kind_for_class(&computer_runtime.session_class);
    let folders = Folders::of(env);

    let launches_root = board
        .map(|b| b.launches_root().to_path_buf())
        .or_else(|| env.cf_home().map(|h| h.join("launches")))
        .unwrap_or_else(|| PathBuf::from(&identity.home_dir).join(".consensflow4").join("launches"));
    let launch_dir_has_percent = cf_harness::agy::hook_path_unsupported(&launches_root, identity.os == "windows");

    let all = cf_harness::all_meta();
    let mut harnesses = Vec::with_capacity(all.len());
    let mut per_harness_fingerprints = BTreeMap::new();
    let desktop_str = format!("{desktop:?}");
    let mut fp_parts: Vec<(&str, String)> = Vec::with_capacity(6 + all.len());
    fp_parts.push(("desktop", desktop_str));
    fp_parts.push(("browser_runtime", runtime_fp));
    // Runtime state, Playwright version, Chromium revisions, and the persistent browser this host
    // signs in with, none of which the runtime files alone show.
    // On Ready these fields describe optional Lighthouse repair. Changes to them must
    // neither invalidate nor confer verification of the browser itself.
    let mut runtime_identity = browser_runtime.clone();
    if runtime_identity.state == BrowserRuntimeState::Ready {
        runtime_identity.can_auto_provision = false;
        runtime_identity.manual_prerequisite = None;
        runtime_identity.detail = None;
    }
    fp_parts.push(("browser_runtime_status", format!("{runtime_identity:?}")));
    // Include Computer Use readiness (session class, binary availability, OS permissions) AND helper
    // binary path/size/mtime/SHA-256 + manifest digest so replacing the binary immediately
    // invalidates cached `Verify` results (`[BCU-09]`, Blocker #14).
    fp_parts.push(("computer_runtime", format!("{computer_runtime:?}")));
    fp_parts.push(("computer_runtime_binary", computer_runtime_fp));
    fp_parts.push(("agy_hook_path", if launch_dir_has_percent { "unsupported" } else { "ok" }.to_owned()));

    for meta in all {
        let binary = crate::found::program(env, meta.program);
        let scan = folders
            .as_ref()
            .map(|f| scan_harness_config(meta.id, &f.host_env(), None))
            .unwrap_or_else(|| HarnessConfigScan::empty(meta.id));
        let fingerprint = harness_cache_fingerprint(&scan, binary.as_deref());
        per_harness_fingerprints.insert(meta.id.to_owned(), fingerprint.clone());
        fp_parts.push((meta.id, fingerprint));
        harnesses.push(ScannedHarness { id: meta.id, binary, scan });
    }

    let refs: Vec<(&str, &str)> = fp_parts.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let combined_fingerprint = combined_fingerprint(&refs);

    HostScanSnapshot {
        native_memory_enabled: board.is_some_and(|b| b.native_memory_enabled()),
        desktop,
        launch_dir_has_percent,
        browser_probe,
        browser_engine_state,
        browser_runtime,
        computer_runtime,
        harnesses,
        per_harness_fingerprints,
        combined_fingerprint,
    }
}

/// Builds the fixed 14-row (`7 harnesses × 2 capabilities`) [`HostCapabilitiesView`] from settings,
/// a host scan, the verification that holds for that scan (if any), and the live panes.
fn view_of(
    settings: HostCapabilitiesSettings,
    identity: &HostIdentity,
    env: &Env,
    snapshot: &HostScanSnapshot,
    verified: Option<&VerifiedCapabilitiesCache>,
    live_launched: &[LaunchedCapabilities],
) -> HostCapabilitiesView {
    let host_platform = format!("{}/{}", identity.os, identity.arch);
    let headless = is_headless_for_runtime(&identity.os, env, &snapshot.computer_runtime);
    let machine_label = format!("{} ({host_platform})", identity.hostname);
    let browser_self_test = verified.and_then(|v| v.browser_self_test.as_ref());
    let computer_self_test_passed = verified.is_some_and(|v| v.computer_self_test_passed);
    let engine = snapshot.engine(&identity.os, env, browser_self_test, computer_self_test_passed);

    let mut rows = Vec::with_capacity(2 * snapshot.harnesses.len());
    for scanned in &snapshot.harnesses {
        let machine = MachineFacts {
            os: identity.os.clone(),
            arch: identity.arch.clone(),
            desktop: snapshot.desktop,
            harness_installed: scanned.binary.is_some(),
            machine_label: machine_label.clone(),
            launch_dir_has_percent: snapshot.launch_dir_has_percent,
        };
        let probe = verified.and_then(|v| v.probe_outcomes.get(scanned.id));
        let plan = plan_harness_capabilities(scanned.id, settings, &scanned.scan, &machine, &engine, probe);

        for mut row in [plan.browser_row, plan.computer_row] {
            row.machine_label = machine_label.clone();
            row.needs_relaunch = live_launched.iter().any(|launched| {
                if launched.harness != scanned.id {
                    return false;
                }
                if launched.revision < settings.revision {
                    return true;
                }
                let (launched_effective, custom_fallback) = match row.capability {
                    CapabilityKind::BrowserUse => (launched.effective_browser, launched.custom_args_browser_fallback),
                    CapabilityKind::ComputerUse => {
                        (launched.effective_computer, launched.custom_args_computer_fallback)
                    }
                };
                !custom_fallback && launched_effective != row.effective_integration
            });
            rows.push(row);
        }
    }

    HostCapabilitiesView {
        settings,
        native_memory_enabled: snapshot.native_memory_enabled,
        rows,
        verified_at_ms: verified.map(|v| v.verified_at_ms),
        host_platform,
        is_headless: headless,
        auth_browser_supported: auth_browser_supported(&identity.os, headless),
        browser_runtime: Some(BrowserRuntimeStatusView {
            // As the engine reports it: only a ready runtime is verified.
            disposable_verified: browser_self_test.is_some_and(|probe| probe.available)
                && snapshot.browser_runtime.state == BrowserRuntimeState::Ready,
            ..snapshot.browser_runtime.clone()
        }),
        computer_runtime: Some(snapshot.computer_runtime.clone()),
    }
}

/// Builds the unverified [`HostCapabilitiesView`] of a host without a board.
#[cfg(test)]
pub(crate) fn build_view(
    settings: HostCapabilitiesSettings,
    identity: &HostIdentity,
    env: &Env,
) -> HostCapabilitiesView {
    let snapshot = collect_host_scan(None, &BrowserService::new(), None, identity, env, None);
    view_of(settings, identity, env, &snapshot, None, &[])
}

/// Handles owner-only `HostRequest::HostCapabilitiesGet`, `HostCapabilitiesSet`,
/// `HostCapabilitiesVerify`, and `HostBrowserProvision` requests delegated from `server.rs`.
///
/// `browser` is the host's one shared browser service (the board's, when it runs one), so every
/// request sees the same provisioning, with or without a board.
#[cfg_attr(not(all(test, unix)), allow(dead_code))]
pub(crate) fn handle_request(
    req: HostRequest,
    board: Option<&Arc<BoardRuntime>>,
    browser: &BrowserService,
    identity: &HostIdentity,
    env: &Env,
) -> HostResponse {
    handle_request_with_desktop(req, board, browser, board.map(|b| b.desktop().as_ref()), identity, env)
}

/// Same as [`handle_request`], passing the host's shared [`crate::desktop::DesktopService`].
pub(crate) fn handle_request_with_desktop(
    req: HostRequest,
    board: Option<&Arc<BoardRuntime>>,
    browser: &BrowserService,
    desktop: Option<&crate::desktop::DesktopService>,
    identity: &HostIdentity,
    env: &Env,
) -> HostResponse {
    match req {
        HostRequest::HostCapabilitiesGet => match stored_settings(board) {
            Ok(settings) => current_view(settings, board, browser, desktop, identity, env, None),
            Err(err) => board_failed(&err),
        },
        HostRequest::HostCapabilitiesSet { browser_use, computer_use, native_memory_enabled } => {
            let Some(board) = board else {
                return HostResponse::Error {
                    code: HostErrorCode::NoBoard.as_str().to_owned(),
                    message: "this host runs no board store for host capability settings".to_owned(),
                };
            };
            match board.host_capabilities_set(browser_use, computer_use, native_memory_enabled) {
                Ok(settings) => current_view(settings, Some(board), browser, desktop, identity, env, None),
                Err(err) => board_failed(&err),
            }
        }
        HostRequest::HostCapabilitiesVerify => {
            // Taken before anything is read: whatever is cached or cleared after it is newer.
            let since = board.map_or(0, |board| board.verified_capabilities_epoch());
            match stored_settings(board) {
                Ok(settings) => {
                    let self_test =
                        (settings.browser_use == CapabilityMode::ConsensFlow).then(|| browser.self_test_in_env(env));
                    let fallback_desktop;
                    let desktop_ref = match desktop {
                        Some(svc) => svc,
                        None => match board {
                            Some(b) => b.desktop().as_ref(),
                            None => {
                                fallback_desktop = crate::desktop::DesktopService::new();
                                &fallback_desktop
                            }
                        },
                    };
                    let computer_self_test = (settings.computer_use == CapabilityMode::ConsensFlow).then(|| {
                        desktop_ref.self_test_in_env_for_platform(
                            env,
                            &identity.host_id,
                            &identity.hostname,
                            &identity.os,
                            &identity.arch,
                        )
                    });
                    verified_view(
                        settings,
                        HostServices { board, browser, desktop, identity, env },
                        self_test,
                        computer_self_test,
                        Verification::Requested { since },
                    )
                }
                Err(err) => board_failed(&err),
            }
        }
        HostRequest::HostBrowserProvision => provision(board, browser, desktop, identity, env),
        _ => HostResponse::Error {
            code: HostErrorCode::InvalidFrame.as_str().to_owned(),
            message: "unexpected request routed to host capabilities handler".to_owned(),
        },
    }
}

/// The host's stored capability settings (the defaults on a host without a board).
fn stored_settings(board: Option<&Arc<BoardRuntime>>) -> Result<HostCapabilitiesSettings, BoardError> {
    board.map_or(Ok(HostCapabilitiesSettings::default()), |board| board.host_capabilities_get())
}

fn board_failed(err: &impl std::fmt::Display) -> HostResponse {
    HostResponse::Error { code: HostErrorCode::BoardFailed.as_str().to_owned(), message: err.to_string() }
}

/// The host as it is now, with the cached verification while it still holds for this scan. A
/// verification that no longer holds is cleared, so member launches (which compare less of the
/// host) stop using it too — unless it was cached or cleared after this scan began, which this scan
/// cannot judge, or an install is running, which caches or clears its own outcome before it
/// releases its lock (`m-5416`).
fn current_view(
    settings: HostCapabilitiesSettings,
    board: Option<&Arc<BoardRuntime>>,
    browser: &BrowserService,
    desktop: Option<&crate::desktop::DesktopService>,
    identity: &HostIdentity,
    env: &Env,
    installed: Option<&ProvisionLockGuard>,
) -> HostResponse {
    let scanned_epoch = board.map(|board| board.verified_capabilities_epoch());
    let snapshot = collect_host_scan(board, browser, desktop, identity, env, installed);
    let holds = |cache: &VerifiedCapabilitiesCache| {
        cache.revision == settings.revision
            && cache.config_fingerprint == snapshot.combined_fingerprint
            && cache.browser_engine_state == snapshot.browser_engine_state
    };
    let verified = if snapshot.browser_runtime.state == BrowserRuntimeState::Provisioning {
        // Shown unverified but left cached: the install may have just cached its own verification.
        None
    } else {
        board
            .zip(scanned_epoch)
            .and_then(|(board, scanned_epoch)| board.verified_capabilities_retain(scanned_epoch, holds))
            .filter(holds)
    };
    let live_launched = board.map(|b| b.live_launched_capabilities()).unwrap_or_default();
    HostResponse::HostCapabilities {
        view: view_of(settings, identity, env, &snapshot, verified.as_ref(), &live_launched),
    }
}

/// What a verification follows, which decides the runtime it sees and whether its result may
/// replace what is cached.
enum Verification<'a> {
    /// `HostCapabilitiesVerify`, begun at cache epoch `since`: cached only if nothing was cached or
    /// cleared since, so it never replaces a newer verification, a provisioning's, or a clear.
    Requested { since: u64 },
    /// An install that has just succeeded, its lock still held: made against the runtime as
    /// installed, and cached over whatever is there before the lock is released.
    Provisioned(&'a ProvisionLockGuard),
}

#[derive(Clone, Copy)]
struct HostServices<'a> {
    board: Option<&'a Arc<BoardRuntime>>,
    browser: &'a BrowserService,
    desktop: Option<&'a crate::desktop::DesktopService>,
    identity: &'a HostIdentity,
    env: &'a Env,
}

/// Verifies the host as scanned now: runs the zero-cost surface probes against the engine
/// readiness `browser_self_test` and `computer_self_test` show (none ran under Native), caches the
/// result for this scan as `verification` allows, and returns the verified view.
fn verified_view(
    settings: HostCapabilitiesSettings,
    host: HostServices<'_>,
    browser_self_test: Option<BrowserEngineProbe>,
    computer_self_test: Option<Result<cf_proto::DesktopReadinessView, crate::desktop::DesktopEngineError>>,
    verification: Verification<'_>,
) -> HostResponse {
    let HostServices { board, browser, desktop, identity, env } = host;
    let installed = match verification {
        Verification::Requested { .. } => None,
        Verification::Provisioned(guard) => Some(guard),
    };
    let snapshot = collect_host_scan(board, browser, desktop, identity, env, installed);
    // A requested Verify can finish while an install holds the lock. Its temporary
    // Provisioning fingerprint must never replace a valid verification of the browser.
    if installed.is_none() && snapshot.browser_runtime.state == BrowserRuntimeState::Provisioning {
        let live_launched = board.map(|b| b.live_launched_capabilities()).unwrap_or_default();
        return HostResponse::HostCapabilities {
            view: view_of(settings, identity, env, &snapshot, None, &live_launched),
        };
    }
    let computer_self_test_passed = settings.computer_use == CapabilityMode::ConsensFlow
        && snapshot.computer_runtime.engine_available
        && snapshot.computer_runtime.semantic_supported
        && computer_self_test
            .as_ref()
            .is_some_and(|res| matches!(res, Ok(view) if view.engine_available && view.semantic_supported));
    let engine = snapshot.engine(&identity.os, env, browser_self_test.as_ref(), computer_self_test_passed);
    let probe_outcomes = run_verify_probes(settings, identity, env, &snapshot, &engine);
    let verified = VerifiedCapabilitiesCache {
        revision: settings.revision,
        config_fingerprint: snapshot.combined_fingerprint.clone(),
        per_harness_fingerprints: snapshot.per_harness_fingerprints.clone(),
        browser_engine_state: snapshot.browser_engine_state.clone(),
        browser_self_test,
        computer_self_test_passed,
        verified_at_ms: SystemClock.now_ms(),
        probe_outcomes,
    };
    let live_launched = board.map(|b| b.live_launched_capabilities()).unwrap_or_default();
    let view = view_of(settings, identity, env, &snapshot, Some(&verified), &live_launched);
    if let Some(board) = board {
        match verification {
            Verification::Requested { since } => {
                if !board.verified_capabilities_publish_if_epoch(since, verified) {
                    // Something newer was cached or cleared meanwhile: show the host as that says.
                    return match stored_settings(Some(board)) {
                        Ok(settings) => current_view(settings, Some(board), browser, desktop, identity, env, None),
                        Err(err) => board_failed(&err),
                    };
                }
            }
            Verification::Provisioned(_) => board.verified_capabilities_bump_and_set(Some(verified)),
        }
    }
    HostResponse::HostCapabilities { view }
}

/// A full browser install verifies the host with the disposable self-test and clears
/// earlier verification on failure. Optional page checks leave the browser untouched.
///
/// The provisioning lock is held from before the install until its outcome is cached or cleared:
/// until then a second install is refused as busy and every other view shows `Provisioning`.
fn provision(
    board: Option<&Arc<BoardRuntime>>,
    browser: &BrowserService,
    desktop: Option<&crate::desktop::DesktopService>,
    identity: &HostIdentity,
    env: &Env,
) -> HostResponse {
    // Refused without touching the cache: the install already running caches its own outcome.
    match browser.acquire_provision_lock() {
        Ok(guard) => provision_locked(board, browser, desktop, identity, env, &guard),
        Err(err) => provision_refused(err),
    }
}

/// Publish a full install's verification or show the existing verification after a repair.
fn provision_locked(
    board: Option<&Arc<BoardRuntime>>,
    browser: &BrowserService,
    desktop: Option<&crate::desktop::DesktopService>,
    identity: &HostIdentity,
    env: &Env,
    guard: &ProvisionLockGuard,
) -> HostResponse {
    let installed = match browser.provision_in_env_locked(env, guard) {
        // Settings are read after the install, which may take minutes, so the verification
        // matches what the host is set to by the time it is cached.
        Ok(self_test) => stored_settings(board).map(|settings| (settings, self_test)).map_err(|err| board_failed(&err)),
        Err(err) => Err(provision_refused(err)),
    };
    match installed {
        // A Ready runtime skipped the self-test. Reuse only a still-valid verification.
        Ok((settings, _)) if guard.repair_only() => {
            current_view(settings, board, browser, desktop, identity, env, Some(guard))
        }
        Ok((settings, self_test)) => verified_view(
            settings,
            HostServices { board, browser, desktop, identity, env },
            Some(self_test),
            None,
            Verification::Provisioned(guard),
        ),
        Err(failed) => {
            if let Some(board) = board {
                board.verified_capabilities_bump_and_set(None);
            }
            failed
        }
    }
}

fn provision_refused(err: BrowserProvisionError) -> HostResponse {
    let (code, message) = match err {
        BrowserProvisionError::Busy(message) => ("browser-provision-busy", message),
        BrowserProvisionError::PrerequisiteMissing(message) => ("browser-prerequisite-missing", message),
        BrowserProvisionError::Failed(message) => ("browser-provision-failed", message),
    };
    HostResponse::Error { code: code.to_owned(), message }
}

/// Runs zero-cost local surface probes for all 7 harnesses (`eval-bcu-06.md` §3.3).
///
/// Strictly enforces forbidden-probe invariants:
/// - Never runs any model turn.
/// - Never runs `claude mcp list` or `pi mcp list`.
/// - Never runs a Claude Code or Codex probe under `Native` (or when pre-probe plan stays `Native`).
/// - Never starts any personal MCP server or triggers OS permission dialogs.
fn run_verify_probes(
    settings: HostCapabilitiesSettings,
    identity: &HostIdentity,
    env: &Env,
    snapshot: &HostScanSnapshot,
    engine: &EngineReadiness,
) -> BTreeMap<String, SurfaceProbeOutcome> {
    let mut outcomes = BTreeMap::new();

    for scanned in &snapshot.harnesses {
        let machine = MachineFacts {
            os: identity.os.clone(),
            arch: identity.arch.clone(),
            desktop: snapshot.desktop,
            harness_installed: scanned.binary.is_some(),
            machine_label: format!("{} ({}/{})", identity.hostname, identity.os, identity.arch),
            launch_dir_has_percent: snapshot.launch_dir_has_percent,
        };
        let pre_plan = plan_harness_capabilities(scanned.id, settings, &scanned.scan, &machine, engine, None);
        let browser_cf = pre_plan.browser_row.effective_integration == HarnessEffectiveIntegration::ConsensFlow;
        let computer_cf = pre_plan.computer_row.effective_integration == HarnessEffectiveIntegration::ConsensFlow;

        let outcome = if !browser_cf && !computer_cf {
            // Under Native (or when engine/coupling/personal server blocks ConsensFlow):
            // static read only — never spawn any harness probe.
            SurfaceProbeOutcome { verified: true, ..SurfaceProbeOutcome::default() }
        } else {
            match scanned.id {
                "codex" => match scanned.binary.as_deref() {
                    Some(bin) => probe_codex_surface(bin, env, settings, &scanned.scan, &machine, engine, &pre_plan),
                    None => SurfaceProbeOutcome { verified: true, ..SurfaceProbeOutcome::default() },
                },
                "agy" => {
                    if pre_plan.launch.agy.deny_browser_subagent {
                        probe_agy_hook_self_test()
                    } else {
                        SurfaceProbeOutcome { verified: true, ..SurfaceProbeOutcome::default() }
                    }
                }
                "claude" => match scanned.binary.as_deref() {
                    Some(bin) => probe_claude_surface(bin, env, &scanned.scan, &pre_plan),
                    None => SurfaceProbeOutcome { verified: true, ..SurfaceProbeOutcome::default() },
                },
                // Pi, Muse, Devin, Grok: no zero-cost local surface probe (row 9b -> `Unverified`).
                _ => SurfaceProbeOutcome { verified: true, ..SurfaceProbeOutcome::default() },
            }
        };

        outcomes.insert(scanned.id.to_owned(), outcome);
    }

    outcomes
}

/// Private temporary directory for isolated probes (`0700` on Unix via
/// [`crate::launch_files::make_folder`], automatically cleaned on drop).
pub(crate) struct ProbeTempDir {
    path: PathBuf,
}

impl ProbeTempDir {
    pub(crate) fn new(prefix: &str) -> std::io::Result<Self> {
        let dir =
            std::env::temp_dir().join(format!("cf4-{prefix}-{}-{}", std::process::id(), uuid::Uuid::new_v4().simple()));
        crate::launch_files::make_folder(&dir)?;
        Ok(Self { path: dir })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ProbeTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

// ---------------------------------------------------------------------------
// Codex zero-cost surface probe (`codex -c <overrides...> mcp list --json`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct CodexListedServer {
    name: String,
    enabled: bool,
    command: Option<String>,
    args: Vec<String>,
    node_repl_trusted_services: Option<String>,
}

fn probe_codex_surface(
    codex_bin: &Path,
    env: &Env,
    settings: HostCapabilitiesSettings,
    scan: &HarnessConfigScan,
    machine: &MachineFacts,
    engine: &EngineReadiness,
    pre_plan: &HarnessCapabilityPlan,
) -> SurfaceProbeOutcome {
    let browser_cf = pre_plan.browser_row.effective_integration == HarnessEffectiveIntegration::ConsensFlow;
    let computer_cf = pre_plan.computer_row.effective_integration == HarnessEffectiveIntegration::ConsensFlow;

    let first = run_codex_mcp_list(codex_bin, env, &pre_plan.launch.codex.config_overrides);
    let mut strip_failed = false;
    let servers = match first {
        Ok(servers) => {
            if scan.codex_node_repl_has_trusted_services && codex_node_repl_still_has_trusted_services(&servers) {
                strip_failed = true;
                let fallback_probe = SurfaceProbeOutcome {
                    verified: true,
                    browser_surface_clean: None,
                    computer_surface_clean: None,
                    codex_node_repl_strip_failed: true,
                    not_probed_note: None,
                };
                let fallback_plan =
                    plan_harness_capabilities("codex", settings, scan, machine, engine, Some(&fallback_probe));
                match run_codex_mcp_list(codex_bin, env, &fallback_plan.launch.codex.config_overrides) {
                    Ok(fallback_servers) => fallback_servers,
                    Err(err) => {
                        return SurfaceProbeOutcome {
                            verified: true,
                            browser_surface_clean: browser_cf.then(|| Err(err.clone())),
                            computer_surface_clean: computer_cf.then_some(Err(err)),
                            codex_node_repl_strip_failed: true,
                            not_probed_note: None,
                        };
                    }
                }
            } else {
                servers
            }
        }
        Err(err) => {
            return SurfaceProbeOutcome {
                verified: true,
                browser_surface_clean: browser_cf.then(|| Err(err.clone())),
                computer_surface_clean: computer_cf.then_some(Err(err)),
                codex_node_repl_strip_failed: false,
                not_probed_note: None,
            };
        }
    };

    let known_personal: BTreeMap<&str, CompetingServerKind> =
        scan.competing_servers.iter().map(|s| (s.name.as_str(), s.kind)).collect();

    let mut browser_leaks = Vec::new();
    let mut computer_leaks = Vec::new();

    for srv in &servers {
        if !srv.enabled {
            continue;
        }
        let lower = srv.name.to_ascii_lowercase();
        let conflict_kind = if lower == "cua_repl" {
            Some(CompetingServerKind::Both)
        } else if lower == "computer-use" || lower == "computer_use" {
            Some(CompetingServerKind::ComputerUse)
        } else if lower == "node_repl" {
            if strip_failed || trusted_services_is_non_empty(srv.node_repl_trusted_services.as_deref()) {
                Some(CompetingServerKind::Both)
            } else {
                None
            }
        } else if let Some(&kind) = known_personal.get(srv.name.as_str()) {
            Some(kind)
        } else {
            classify_mcp_server(&srv.name, srv.command.as_deref(), &srv.args).map(|(kind, _)| kind)
        };

        if let Some(kind) = conflict_kind {
            if browser_cf && kind.matches(CapabilityKind::BrowserUse) {
                browser_leaks.push(sanitize_native_source_name(&srv.name));
            }
            if computer_cf && kind.matches(CapabilityKind::ComputerUse) {
                computer_leaks.push(sanitize_native_source_name(&srv.name));
            }
        }
    }

    SurfaceProbeOutcome {
        verified: true,
        browser_surface_clean: browser_cf.then(|| {
            if browser_leaks.is_empty() {
                Ok(())
            } else {
                Err(format!(
                    "Codex kept competing browser MCP server(s) enabled after launch overrides: {}.",
                    browser_leaks.join(", ")
                ))
            }
        }),
        computer_surface_clean: computer_cf.then(|| {
            if computer_leaks.is_empty() {
                Ok(())
            } else {
                Err(format!(
                    "Codex kept competing desktop MCP server(s) enabled after launch overrides: {}.",
                    computer_leaks.join(", ")
                ))
            }
        }),
        codex_node_repl_strip_failed: strip_failed,
        not_probed_note: None,
    }
}

fn codex_node_repl_still_has_trusted_services(servers: &[CodexListedServer]) -> bool {
    servers.iter().any(|s| {
        s.enabled
            && s.name.eq_ignore_ascii_case("node_repl")
            && trusted_services_is_non_empty(s.node_repl_trusted_services.as_deref())
    })
}

fn trusted_services_is_non_empty(raw: Option<&str>) -> bool {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    if raw == "{}" {
        return false;
    }
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(map)) => !map.is_empty(),
        Ok(Value::Null) => false,
        _ => true,
    }
}

fn run_codex_mcp_list(codex_bin: &Path, env: &Env, overrides: &[String]) -> Result<Vec<CodexListedServer>, String> {
    let mut prog = crate::quota::program_at(env, codex_bin);
    for ov in overrides {
        prog = prog.arg("-c").arg(ov);
    }
    prog = prog.args(["mcp", "list", "--json"]);

    let finished = match prog.printed_within(PROBE_TIMEOUT) {
        Ok(Some(fin)) => fin,
        Ok(None) => return Err("Codex surface probe (`codex mcp list --json`) timed out.".to_owned()),
        Err(_) => return Err("Codex surface probe (`codex mcp list --json`) failed to launch.".to_owned()),
    };
    if !finished.success() {
        return Err(format!(
            "Codex surface probe rejected launch overrides (exit status {}).",
            finished.code.unwrap_or(-1)
        ));
    }

    let stdout = String::from_utf8_lossy(&finished.stdout);
    let val: Value = serde_json::from_str(stdout.trim())
        .map_err(|_| "Codex surface probe returned malformed JSON output.".to_owned())?;
    parse_codex_mcp_list_json(&val).ok_or_else(|| "Codex surface probe returned an unrecognized JSON shape.".to_owned())
}

fn parse_codex_mcp_list_json(val: &Value) -> Option<Vec<CodexListedServer>> {
    if let Some(arr) = val.as_array() {
        return Some(arr.iter().filter_map(|item| parse_codex_server_entry(None, item)).collect());
    }
    let obj = val.as_object()?;
    for key in ["servers", "mcp_servers", "mcpServers"] {
        if let Some(arr) = obj.get(key).and_then(Value::as_array) {
            return Some(arr.iter().filter_map(|item| parse_codex_server_entry(None, item)).collect());
        }
        if let Some(map) = obj.get(key).and_then(Value::as_object) {
            return Some(map.iter().filter_map(|(name, item)| parse_codex_server_entry(Some(name), item)).collect());
        }
    }
    // Map keyed directly by server name.
    Some(obj.iter().filter_map(|(name, item)| parse_codex_server_entry(Some(name), item)).collect())
}

fn parse_codex_server_entry(key_name: Option<&str>, val: &Value) -> Option<CodexListedServer> {
    let obj = val.as_object()?;
    let name = obj.get("name").and_then(Value::as_str).or(key_name)?.trim().to_owned();
    if name.is_empty() {
        return None;
    }

    let disabled_by_status = obj
        .get("status")
        .and_then(Value::as_str)
        .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "disabled" | "off" | "denied"));
    let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(!disabled_by_status) && !disabled_by_status;

    let transport = obj.get("transport").and_then(Value::as_object);
    let command = obj
        .get("command")
        .and_then(Value::as_str)
        .or_else(|| transport.and_then(|t| t.get("command")).and_then(Value::as_str))
        .map(str::to_owned);
    let args = obj
        .get("args")
        .and_then(Value::as_array)
        .or_else(|| transport.and_then(|t| t.get("args")).and_then(Value::as_array))
        .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();

    let node_repl_trusted_services = obj
        .get("env")
        .and_then(Value::as_object)
        .and_then(|e| e.get("NODE_REPL_TRUSTED_SERVICES"))
        .or_else(|| {
            transport
                .and_then(|t| t.get("env"))
                .and_then(Value::as_object)
                .and_then(|e| e.get("NODE_REPL_TRUSTED_SERVICES"))
        })
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        });

    Some(CodexListedServer { name, enabled, command, args, node_repl_trusted_services })
}

// ---------------------------------------------------------------------------
// Antigravity (`agy`) PreToolUse deny hook self-test
// ---------------------------------------------------------------------------

fn probe_agy_hook_self_test() -> SurfaceProbeOutcome {
    let result = run_agy_hook_self_test();
    SurfaceProbeOutcome {
        verified: true,
        browser_surface_clean: Some(result),
        computer_surface_clean: None,
        codex_node_repl_strip_failed: false,
        not_probed_note: None,
    }
}

fn run_agy_hook_self_test() -> Result<(), String> {
    let tmp = ProbeTempDir::new("agy-hook")
        .map_err(|_| "Failed to create temp dir for Antigravity hook self-test.".to_owned())?;
    let is_windows = cfg!(windows);
    let script_path = tmp.path().join(cf_harness::agy::deny_browser_hook_filename(is_windows));
    let script_body = cf_harness::agy::deny_browser_hook_script(is_windows);
    crate::launch_files::write_file(&script_path, script_body)
        .map_err(|_| "Failed to write Antigravity deny hook self-test script.".to_owned())?;

    // 1. Deny a browser call in the PreToolUse envelope Antigravity sends.
    let deny_payload = r#"{"toolCall":{"id":"toolu_01","name":"invoke_subagent","args":{"TypeName":"browser"}}}"#;
    let deny_out = run_agy_hook_once(&script_path, is_windows, deny_payload)?;
    let parsed: Value = serde_json::from_str(deny_out.trim()).map_err(|_| {
        "Antigravity browser deny hook self-test returned non-JSON output (fail-open detected).".to_owned()
    })?;
    let decision = hook_permission_decision(&parsed);
    if decision.as_deref() != Some("deny") {
        return Err("Antigravity browser deny hook self-test did not deny the browser subagent.".to_owned());
    }

    // 2. Fail-closed case: malformed JSON MUST return permissionDecision = "deny".
    let bad_out = run_agy_hook_once(&script_path, is_windows, "{not-valid-json")?;
    let bad_parsed: Value = serde_json::from_str(bad_out.trim())
        .map_err(|_| "Antigravity browser deny hook self-test failed open on malformed JSON payload.".to_owned())?;
    if hook_permission_decision(&bad_parsed).as_deref() != Some("deny") {
        return Err("Antigravity browser deny hook self-test did not fail closed on malformed JSON.".to_owned());
    }

    // 3. The hook allows research by exiting successfully with empty stdout.
    let allow_payload = r#"{"toolCall":{"id":"toolu_02","name":"invoke_subagent","args":{"TypeName":"research"}}}"#;
    let allow_out = run_agy_hook_once(&script_path, is_windows, allow_payload)?;
    check_agy_hook_allow_output(&allow_out)
}

fn check_agy_hook_allow_output(allow_out: &str) -> Result<(), String> {
    if allow_out.is_empty() {
        Ok(())
    } else {
        Err("Antigravity browser deny hook self-test expected empty output for an allowed subagent.".to_owned())
    }
}

fn hook_permission_decision(val: &Value) -> Option<String> {
    val.get("hookSpecificOutput")
        .and_then(|o| o.get("permissionDecision"))
        .and_then(Value::as_str)
        .or_else(|| val.get("permissionDecision").and_then(Value::as_str))
        .or_else(|| val.get("decision").and_then(Value::as_str))
        .map(str::to_ascii_lowercase)
}

fn run_agy_hook_once(script_path: &Path, is_windows: bool, payload: &str) -> Result<String, String> {
    let prog = if is_windows {
        Program::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(script_path)
    } else {
        Program::new("/bin/sh").arg(script_path)
    };

    let mut child =
        prog.spawn_piped_all().map_err(|_| "Failed to start Antigravity deny hook interpreter.".to_owned())?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(payload.as_bytes());
        let _ = stdin.flush();
        // Explicitly drop stdin so the hook's `cat` / `$input` sees EOF.
    }

    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    if let Some(mut stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = stdout.read(&mut buf) {
                if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                    return;
                }
            }
        });
    }
    if let Some(mut stderr) = child.stderr.take() {
        std::thread::spawn(move || {
            let mut sink = [0u8; 1024];
            while matches!(stderr.read(&mut sink), Ok(1..)) {}
        });
    }

    let deadline = Instant::now() + PROBE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Antigravity deny hook self-test failed while waiting.".to_owned());
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Antigravity deny hook self-test timed out.".to_owned());
        }
        std::thread::sleep(Duration::from_millis(10));
    };

    let mut out = Vec::new();
    let collect_deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < collect_deadline {
        let wait = collect_deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(wait) {
            Ok(chunk) => out.extend(chunk),
            Err(_) => break,
        }
    }

    if !status.success() {
        return Err(format!(
            "Antigravity browser deny hook self-test exited with status {} (fail-open detected).",
            status.code().unwrap_or(-1)
        ));
    }

    Ok(String::from_utf8_lossy(&out).into_owned())
}

// ---------------------------------------------------------------------------
// Claude Code zero-cost `stream-json` probe (`initialize` + `mcp_status`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ClaudeMcpServerStatus {
    name: String,
    active: bool,
}

fn probe_claude_surface(
    claude_bin: &Path,
    env: &Env,
    scan: &HarnessConfigScan,
    pre_plan: &HarnessCapabilityPlan,
) -> SurfaceProbeOutcome {
    let browser_cf = pre_plan.browser_row.effective_integration == HarnessEffectiveIntegration::ConsensFlow;
    let computer_cf = pre_plan.computer_row.effective_integration == HarnessEffectiveIntegration::ConsensFlow;

    // `eval-bcu-06.md` §3.3: Verify must NEVER start personal MCP servers!
    // If personal config contains any unclassified MCP server (not in our explicit `deniedMcpServers`
    // list) or any recognized server / `claude-in-chrome` is not denied for this launch, skip
    // spawning `claude` and report `Unverified` (`surfaceNotProbed`).
    if scan.unclassified_server_count > 0 {
        return SurfaceProbeOutcome::not_probed(
            "Skipped Claude Code surface probe so unrelated personal MCP servers are not started during local verification.",
        );
    }
    let denied = &pre_plan.launch.claude.denied_mcp_servers;
    // Claude Code's own `computer-use` has its tools denied, and is not among the denied servers.
    let computer_use_denied = pre_plan.launch.claude.permissions_deny.iter().any(|rule| rule == "mcp__computer-use__*");
    let all_known_denied = denied.iter().any(|s| s == "claude-in-chrome")
        && (!scan.claude_computer_use_enabled || computer_use_denied)
        && scan.competing_servers.iter().all(|srv| denied.iter().any(|d| d == &srv.name));
    if !all_known_denied {
        return SurfaceProbeOutcome::not_probed(
            "Skipped Claude Code surface probe so personal MCP servers kept enabled for Native mode are not started during local verification.",
        );
    }

    let servers = match run_claude_stream_json_probe(claude_bin, env, &pre_plan.launch.claude) {
        Ok(servers) => servers,
        Err(err) => {
            return SurfaceProbeOutcome {
                verified: true,
                browser_surface_clean: browser_cf.then(|| Err(err.clone())),
                computer_surface_clean: computer_cf.then_some(Err(err)),
                codex_node_repl_strip_failed: false,
                not_probed_note: None,
            };
        }
    };

    let mut browser_denied: HashSet<String> = HashSet::from(["claude-in-chrome".to_owned()]);
    let mut computer_denied: HashSet<String> = HashSet::from(["computer-use".to_owned()]);
    for name in &pre_plan.launch.claude.denied_mcp_servers {
        let lower = name.to_ascii_lowercase();
        if lower.contains("computer-use") || lower.contains("computer_use") {
            computer_denied.insert(lower);
        } else if lower.contains("chrome") || lower.contains("playwright") || lower.contains("browser") {
            browser_denied.insert(lower);
        }
    }
    for srv in &scan.competing_servers {
        let lower = srv.name.to_ascii_lowercase();
        if srv.kind.matches(CapabilityKind::BrowserUse) {
            browser_denied.insert(lower.clone());
        }
        if srv.kind.matches(CapabilityKind::ComputerUse) {
            computer_denied.insert(lower);
        }
    }

    let mut browser_leaks = Vec::new();
    let mut computer_leaks = Vec::new();
    for srv in &servers {
        let lower = srv.name.to_ascii_lowercase();
        // The built-in may be up: none of its tools can be called.
        let only_tools_denied = lower == "computer-use" && computer_use_denied && !denied.contains(&srv.name);
        if !srv.active || only_tools_denied {
            continue;
        }
        let classified = classify_mcp_server(&srv.name, None, &[]).map(|(k, _)| k);
        if browser_cf
            && (browser_denied.contains(&lower)
                || lower == "claude-in-chrome"
                || classified.is_some_and(|k| k.matches(CapabilityKind::BrowserUse)))
        {
            browser_leaks.push(sanitize_native_source_name(&srv.name));
        }
        if computer_cf
            && (computer_denied.contains(&lower)
                || lower == "computer-use"
                || classified.is_some_and(|k| k.matches(CapabilityKind::ComputerUse)))
        {
            computer_leaks.push(sanitize_native_source_name(&srv.name));
        }
    }

    SurfaceProbeOutcome {
        verified: true,
        browser_surface_clean: browser_cf.then(|| {
            if browser_leaks.is_empty() {
                Ok(())
            } else {
                Err(format!(
                    "Claude Code kept competing browser MCP server(s) active after launch suppressions: {}.",
                    browser_leaks.join(", ")
                ))
            }
        }),
        computer_surface_clean: computer_cf.then(|| {
            if computer_leaks.is_empty() {
                Ok(())
            } else {
                Err(format!(
                    "Claude Code kept competing desktop MCP server(s) active after launch suppressions: {}.",
                    computer_leaks.join(", ")
                ))
            }
        }),
        codex_node_repl_strip_failed: false,
        not_probed_note: None,
    }
}

fn run_claude_stream_json_probe(
    claude_bin: &Path,
    env: &Env,
    claude_caps: &cf_harness::capabilities::ClaudeLaunchCapabilities,
) -> Result<Vec<ClaudeMcpServerStatus>, String> {
    let tmp = ProbeTempDir::new("claude-probe")
        .map_err(|_| "Failed to create temp dir for Claude Code surface probe.".to_owned())?;
    let settings_path = tmp.path().join("settings.json");

    let denied_entries: Vec<Value> =
        claude_caps.denied_mcp_servers.iter().map(|name| serde_json::json!({ "serverName": name })).collect();
    let settings_json = serde_json::json!({
        "deniedMcpServers": denied_entries,
        "permissions": {
            "deny": claude_caps.permissions_deny,
        },
    });
    crate::launch_files::write_file(&settings_path, &settings_json.to_string())
        .map_err(|_| "Failed to write temporary Claude Code probe settings.".to_owned())?;

    let mut prog = crate::quota::program_at(env, claude_bin)
        .cwd(tmp.path())
        .arg("-p")
        .args(["--input-format", "stream-json"])
        .args(["--output-format", "stream-json"])
        .arg("--verbose")
        .arg("--no-session-persistence")
        .arg("--settings")
        .arg(&settings_path)
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
    if claude_caps.no_chrome {
        prog = prog.arg("--no-chrome");
    }

    let mut talk = prog.converse().map_err(|_| "Failed to launch Claude Code zero-cost surface probe.".to_owned())?;

    let send_res =
        talk.say(r#"{"type":"control_request","request_id":"cf4-init","request":{"subtype":"initialize"}}"#).and_then(
            |()| talk.say(r#"{"type":"control_request","request_id":"cf4-mcp","request":{"subtype":"mcp_status"}}"#),
        );
    if send_res.is_err() {
        let _ = talk.end();
        return Err("Claude Code surface probe closed stdin before answering mcp_status.".to_owned());
    }

    let deadline = Instant::now() + PROBE_TIMEOUT;
    let mut parsed_result: Option<Result<Vec<ClaudeMcpServerStatus>, String>> = None;

    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match talk.hear(remaining) {
            Heard::Line(line) => {
                let Ok(val) = serde_json::from_str::<Value>(line.trim()) else {
                    continue;
                };
                if let Some(res) = extract_claude_mcp_status(&val) {
                    parsed_result = Some(res);
                    break;
                }
            }
            Heard::Nothing | Heard::Ended => break,
        }
    }

    let _ = talk.end();

    parsed_result.unwrap_or_else(|| {
        Err("Claude Code surface probe timed out or exited without returning mcp_status.".to_owned())
    })
}

fn extract_claude_mcp_status(val: &Value) -> Option<Result<Vec<ClaudeMcpServerStatus>, String>> {
    if val.get("type").and_then(Value::as_str) != Some("control_response") {
        return None;
    }
    let resp = val.get("response");
    let req_id = resp
        .and_then(|r| r.get("request_id"))
        .and_then(Value::as_str)
        .or_else(|| val.get("request_id").and_then(Value::as_str));
    if req_id != Some("cf4-mcp") {
        return None;
    }
    if resp.and_then(|r| r.get("subtype")).and_then(Value::as_str) == Some("error") {
        return Some(Err("Claude Code surface probe returned an error for mcp_status.".to_owned()));
    }

    let payload = resp.and_then(|r| r.get("response")).or(resp).unwrap_or(val);
    let list_val = payload
        .get("mcpServers")
        .or_else(|| payload.get("mcp_servers"))
        .or_else(|| payload.get("servers"))
        .unwrap_or(payload);

    let mut out = Vec::new();
    if let Some(arr) = list_val.as_array() {
        for item in arr {
            if let Some(srv) = parse_claude_server_status(None, item) {
                out.push(srv);
            }
        }
        return Some(Ok(out));
    }
    if let Some(map) = list_val.as_object() {
        for (name, item) in map {
            if let Some(srv) = parse_claude_server_status(Some(name), item) {
                out.push(srv);
            }
        }
        return Some(Ok(out));
    }
    Some(Err("Claude Code surface probe returned an unrecognized mcp_status payload.".to_owned()))
}

fn parse_claude_server_status(key_name: Option<&str>, val: &Value) -> Option<ClaudeMcpServerStatus> {
    let obj = val.as_object()?;
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .or_else(|| obj.get("serverName").and_then(Value::as_str))
        .or(key_name)?
        .trim()
        .to_owned();
    if name.is_empty() {
        return None;
    }
    let status_lower = obj.get("status").and_then(Value::as_str).map(str::to_ascii_lowercase);
    let active = match status_lower.as_deref() {
        Some("disabled" | "denied" | "blocked" | "disconnected" | "stopped" | "off") => false,
        Some(_) => true,
        None => obj.get("enabled").and_then(Value::as_bool).unwrap_or(true),
    };
    Some(ClaudeMcpServerStatus { name, active })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    use cf_proto::{HarnessCapabilityRow, HarnessCapabilityState};

    #[cfg(unix)]
    use crate::browser::{BrowserEngine, BrowserEngineError, BrowserLaunchRequest, OwnedBrowserSession};
    #[cfg(unix)]
    use cf_harness::ProbeOutcome;

    #[test]
    fn agy_hook_allow_requires_empty_stdout() {
        assert!(check_agy_hook_allow_output("").is_ok());
        for out in [" ", "\r\n", "\u{2003}", "unexpected output", r#"{"decision":"allow"}"#, r#"{"decision":"deny"}"#] {
            assert!(check_agy_hook_allow_output(out).is_err(), "unexpected stdout {out:?}");
        }
    }

    #[cfg(unix)]
    struct ReadyMockBrowserEngine;

    #[cfg(unix)]
    impl BrowserEngine for ReadyMockBrowserEngine {
        fn probe(&self) -> BrowserEngineProbe {
            BrowserEngineProbe {
                available: true,
                engine_name: "mock-playwright".to_owned(),
                browser_version: Some("130.0.0".to_owned()),
                detail: None,
            }
        }

        fn self_test_in_env(&self, env: &Env) -> BrowserEngineProbe {
            self.probe_in_env(env)
        }

        fn runtime_fingerprint_in_env(&self, _env: &Env) -> String {
            "mock-ready-v1".to_owned()
        }

        fn start(&self, _launch: BrowserLaunchRequest) -> Result<Box<dyn OwnedBrowserSession>, BrowserEngineError> {
            Err(BrowserEngineError::Unsupported("mock only".to_owned()))
        }
    }

    fn mac_identity() -> HostIdentity {
        HostIdentity {
            host_id: "h-1".into(),
            boot_id: "b-1".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            hostname: "studio".into(),
            home_dir: "/Users/test".into(),
            path_sep: "/".into(),
            capabilities: Vec::new(),
            max_frame_bytes: cf_proto::MAX_FRAME_BYTES as u64,
        }
    }

    #[cfg(unix)]
    fn write_executable(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    fn row_of<'a>(view: &'a HostCapabilitiesView, harness: &str, cap: CapabilityKind) -> &'a HarnessCapabilityRow {
        view.rows
            .iter()
            .find(|r| r.harness == harness && r.capability == cap)
            .unwrap_or_else(|| panic!("missing row ({harness}, {cap:?})"))
    }

    #[test]
    fn headless_detection_and_twelve_row_fixed_order() {
        let linux_headless = Env::from_pairs([("HOME", "/tmp/h")]);
        assert!(is_headless("linux", &linux_headless));
        assert!(auth_browser_supported("linux", true));
        assert_eq!(desktop_session_kind("linux", &linux_headless), DesktopSessionKind::NoDisplay);
        let linux_x11 = Env::from_pairs([("DISPLAY", ":0")]);
        assert!(!is_headless("linux", &linux_x11));
        assert_eq!(desktop_session_kind("linux", &linux_x11), DesktopSessionKind::Interactive);

        // Conservative Windows detection: absent or Services session -> headless + Session0 + no auth browser.
        let win_empty = Env::from_pairs([("USERPROFILE", r"C:\Users\dev")]);
        assert!(is_headless("windows", &win_empty));
        assert!(!auth_browser_supported("windows", true));
        assert_eq!(desktop_session_kind("windows", &win_empty), DesktopSessionKind::Session0);
        let win_session0 = Env::from_pairs([("SESSIONNAME", "Services")]);
        assert!(is_headless("windows", &win_session0));
        let win_console = Env::from_pairs([("SESSIONNAME", "Console")]);
        assert!(!is_headless("windows", &win_console));
        assert!(auth_browser_supported("windows", false));
        let win_rdp = Env::from_pairs([("SESSIONNAME", "RDP-Tcp#2")]);
        assert!(!is_headless("windows", &win_rdp));

        let mac_gui = Env::from_pairs([("TERM_PROGRAM", "iTerm.app")]);
        assert!(!is_headless("macos", &mac_gui));
        assert!(auth_browser_supported("macos", false));
        assert!(!auth_browser_supported("macos", true));

        let identity = mac_identity();
        let view = build_view(HostCapabilitiesSettings::default(), &identity, &linux_headless);
        assert_eq!(view.rows.len(), 14);
        assert_eq!(view.host_platform, "macos/aarch64");
        assert!(view.auth_browser_supported);
        let harnesses: Vec<&str> = view.rows.iter().step_by(2).map(|r| r.harness.as_str()).collect();
        assert_eq!(harnesses, ["claude", "codex", "pi", "devin", "muse", "agy", "grok"]);
        for pair in view.rows.chunks_exact(2) {
            assert_eq!(pair[0].capability, CapabilityKind::BrowserUse);
            assert_eq!(pair[1].capability, CapabilityKind::ComputerUse);
        }

        // Installed Claude without CF4 browser engine reports Unavailable (`engineMissing`) under
        // ConsensFlow and Enabled (`Native`) under Native.
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let bin_dir = tmp.path().join("bin");
            std::fs::create_dir_all(&bin_dir).unwrap();
            write_executable(&bin_dir, "claude", "#!/bin/sh\nexit 0\n");
            let env_with_claude = Env::from_pairs([
                ("HOME", tmp.path().to_string_lossy().as_ref()),
                ("PATH", bin_dir.to_string_lossy().as_ref()),
            ]);
            let planned = build_view(
                HostCapabilitiesSettings {
                    browser_use: CapabilityMode::ConsensFlow,
                    computer_use: CapabilityMode::Native,
                    revision: 1,
                },
                &identity,
                &env_with_claude,
            );
            let claude_browser = row_of(&planned, "claude", CapabilityKind::BrowserUse);
            let claude_computer = row_of(&planned, "claude", CapabilityKind::ComputerUse);
            assert_eq!(claude_browser.state, HarnessCapabilityState::Unavailable);
            assert_eq!(claude_browser.reason, "engineMissing");
            assert_eq!(claude_browser.native_sources[0].name, "claude-in-chrome");
            assert_eq!(claude_browser.native_sources[0].kind, cf_proto::NativeSourceKind::BuiltInAvailable);
            assert_eq!(claude_computer.native_sources[0].name, "computer-use");
            assert_eq!(claude_browser.effective_integration, HarnessEffectiveIntegration::Native);
            assert_eq!(claude_computer.state, HarnessCapabilityState::Enabled);
            assert_eq!(claude_computer.effective_integration, HarnessEffectiveIntegration::Native);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn zero_cost_verify_probes_cache_invalidation_and_never_runs_forbidden_commands() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let bin = tmp.path().join("bin");
        let log_dir = tmp.path().join("logs");
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::create_dir_all(home.join(".pi/agent")).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&log_dir).unwrap();

        // Personal config: Codex has a personal playwright server (uncoupled, no app plugins);
        // Pi has a personal playwright server; Claude has default chrome enabled.
        std::fs::write(
            home.join(".codex/config.toml"),
            r#"
[mcp_servers.personal-pw]
command = "npx"
args = ["-y", "@playwright/mcp"]
"#,
        )
        .unwrap();
        std::fs::write(
            home.join(".pi/agent/mcp.json"),
            r#"{"mcpServers":{"pw":{"command":"npx","args":["-y","@playwright/mcp"]}}}"#,
        )
        .unwrap();
        std::fs::write(home.join(".claude.json"), r#"{"claudeInChromeDefaultEnabled":true}"#).unwrap();

        let claude_log = log_dir.join("claude.log");
        let pi_log = log_dir.join("pi.log");
        let codex_log = log_dir.join("codex.log");

        // Fake `claude`: logs args, fails loudly if `mcp list` is ever called, answers `stream-json`
        // control_requests with a clean `mcp_status` (no competing server active but the built-in
        // `computer-use`, whose tools the launch denies).
        let claude_init_resp =
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"cf4-init","response":{}}}"#;
        let claude_mcp_resp = r#"{"type":"control_response","response":{"subtype":"success","request_id":"cf4-mcp","response":{"mcpServers":[{"name":"cf-board","status":"connected"},{"name":"claude-in-chrome","status":"disabled"},{"name":"computer-use","status":"connected"}]}}}"#;
        write_executable(
            &bin,
            "claude",
            &format!(
                r#"#!/bin/sh
printf '%s\n' "$*" >> '{log}'
case " $* " in
  *" mcp list "*)
    printf 'FORBIDDEN claude mcp list\n' >&2
    exit 99
    ;;
esac
while IFS= read -r line; do
  case "$line" in
    *'"cf4-init"'*)
      printf '%s\n' '{init}'
      ;;
    *'"cf4-mcp"'*)
      printf '%s\n' '{mcp}'
      exit 0
      ;;
  esac
done
"#,
                log = claude_log.display(),
                init = claude_init_resp,
                mcp = claude_mcp_resp,
            ),
        );

        // Fake `codex`: logs args, returns disabled personal-pw when overridden.
        write_executable(
            &bin,
            "codex",
            &format!(
                r#"#!/bin/sh
printf '%s\n' "$*" >> '{}'
case " $* " in
  *"mcp_servers.personal-pw.enabled=false"*)
    printf '[{{"name":"personal-pw","enabled":false}},{{"name":"cf-board","enabled":true}}]\n'
    ;;
  *)
    printf '[{{"name":"personal-pw","enabled":true}}]\n'
    ;;
esac
"#,
                codex_log.display()
            ),
        );

        // Fake `pi`: MUST NEVER be invoked by Verify (`pi mcp list` is strictly forbidden).
        write_executable(
            &bin,
            "pi",
            &format!(
                r#"#!/bin/sh
printf '%s\n' "$*" >> '{}'
exit 99
"#,
                pi_log.display()
            ),
        );

        // Fake `agy`, `muse`, `devin`, `grok`: present on PATH so all 7 harnesses are installed.
        write_executable(&bin, "agy", "#!/bin/sh\nexit 0\n");
        write_executable(&bin, "muse", "#!/bin/sh\nexit 0\n");
        write_executable(&bin, "devin", "#!/bin/sh\nexit 0\n");
        write_executable(&bin, "grok", "#!/bin/sh\nexit 0\n");

        let path_val = format!("{}:/usr/bin:/bin", bin.display());
        let env = Env::from_pairs([
            ("HOME", home.to_string_lossy().as_ref()),
            ("PATH", path_val.as_str()),
            ("TERM_PROGRAM", "iTerm.app"),
        ]);

        let ledger = cf_ledger::Ledger::open(&tmp.path().join("board.sqlite3")).unwrap();
        let cfg = crate::BoardConfig {
            ledger_path: tmp.path().join("board.sqlite3"),
            launches_root: tmp.path().join("launches"),
            cf4: "/usr/bin/true".into(),
            env: env.clone(),
            harnesses: cf_harness::all(),
            leftovers: crate::Leftovers::default(),
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };
        let panes = Arc::new(crate::PaneRegistry::new());
        let browser = Arc::new(BrowserService::with_engine(Arc::new(ReadyMockBrowserEngine)));
        let board = BoardRuntime::open_with_browser(
            ledger,
            Arc::new(SystemClock),
            cfg,
            &tmp.path().join("host.sock"),
            panes,
            browser,
            tokio::runtime::Handle::current(),
        )
        .unwrap();
        let identity = mac_identity();

        // 1. Under default Native/Native, Verify MUST NOT spawn `claude`, `codex`, or `pi`!
        let HostResponse::HostCapabilities { view: native_verify } =
            handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), board.browser(), &identity, &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert!(native_verify.verified_at_ms.is_some());
        assert!(!claude_log.exists(), "claude must NEVER be probed under Native");
        assert!(!codex_log.exists(), "codex must NEVER be probed under Native");
        assert!(!pi_log.exists(), "pi must NEVER be probed");
        assert_eq!(
            row_of(&native_verify, "claude", CapabilityKind::BrowserUse).state,
            HarnessCapabilityState::Unverified
        );
        assert_eq!(row_of(&native_verify, "claude", CapabilityKind::BrowserUse).reason, "nativeNotProbed");

        // 2. Switch BrowserUse -> ConsensFlow (invalidates Verify cache -> verified_at_ms = None, state = Enabled).
        let HostResponse::HostCapabilities { view: after_set } = handle_request(
            HostRequest::HostCapabilitiesSet {
                browser_use: Some(CapabilityMode::ConsensFlow),
                computer_use: Some(CapabilityMode::ConsensFlow),
                native_memory_enabled: None,
            },
            Some(&board),
            board.browser(),
            &identity,
            &env,
        ) else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(after_set.verified_at_ms, None);
        assert_eq!(row_of(&after_set, "claude", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Enabled);
        assert_eq!(row_of(&after_set, "codex", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Enabled);
        assert_eq!(row_of(&after_set, "agy", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Enabled);
        // Computer Use honestly reports Unavailable / engineMissing in alpha.35!
        assert_eq!(
            row_of(&after_set, "claude", CapabilityKind::ComputerUse).state,
            HarnessCapabilityState::Unavailable
        );
        assert_eq!(row_of(&after_set, "claude", CapabilityKind::ComputerUse).reason, "engineMissing");

        // 3. Run Verify under ConsensFlow -> Claude (stream-json), Codex (mcp list --json), Agy (hook self-test)
        //    all reach Working; Pi/Muse/Devin/Grok stay Unverified; pi is STILL never invoked; Computer Use stays Unavailable.
        let HostResponse::HostCapabilities { view: verified } =
            handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), board.browser(), &identity, &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert!(verified.verified_at_ms.is_some());
        assert!(!pi_log.exists(), "pi mcp list must NEVER be invoked");
        let claude_invocations = std::fs::read_to_string(&claude_log).unwrap();
        assert!(!claude_invocations.contains("mcp list"), "claude mcp list is forbidden: {claude_invocations}");
        assert!(claude_invocations.contains("--no-chrome"), "claude probe must pass launch suppressions");
        assert!(claude_invocations.contains("stream-json"));

        assert_eq!(row_of(&verified, "claude", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Working);
        assert_eq!(row_of(&verified, "codex", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Working);
        assert_eq!(row_of(&verified, "agy", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Working);
        assert_eq!(row_of(&verified, "pi", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Unverified);
        assert_eq!(row_of(&verified, "muse", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Unverified);
        assert_eq!(row_of(&verified, "devin", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Unverified);
        assert_eq!(row_of(&verified, "grok", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Unverified);
        // Computer Use NEVER falsely claims Working in alpha.35!
        for meta in cf_harness::all_meta() {
            let cu = row_of(&verified, meta.id, CapabilityKind::ComputerUse);
            assert_ne!(cu.state, HarnessCapabilityState::Working, "Computer Use must never claim Working in alpha.35");
            assert_eq!(cu.state, HarnessCapabilityState::Unavailable);
            assert_eq!(cu.reason, "engineMissing");
        }

        // 4. HostCapabilitiesGet reuses cached Verify results when nothing changed.
        let HostResponse::HostCapabilities { view: cached_get } =
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), board.browser(), &identity, &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(cached_get.verified_at_ms, verified.verified_at_ms);
        assert_eq!(row_of(&cached_get, "codex", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Working);

        // 5. Editing a personal config file changes fingerprint -> Get invalidates cache (Working -> Enabled).
        std::fs::write(
            home.join(".codex/config.toml"),
            r#"
[mcp_servers.personal-pw]
command = "npx"
args = ["-y", "@playwright/mcp", "--headless"]
"#,
        )
        .unwrap();
        let HostResponse::HostCapabilities { view: invalidated } =
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), board.browser(), &identity, &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(invalidated.verified_at_ms, None);
        assert_eq!(row_of(&invalidated, "codex", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Enabled);
        assert_eq!(row_of(&invalidated, "claude", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Enabled);

        // 6. Vendor drift check (row 9c): fake codex and fake claude return enabled/connected
        //    competing servers even with overrides -> Verify reports `nativeDisableFailed` and
        //    keeps `effective_integration = Native`.
        write_executable(
            &bin,
            "codex",
            r#"#!/bin/sh
printf '[{"name":"personal-pw","enabled":true},{"name":"/PRIVATE_PROJECT/agent-browser","enabled":true}]\n'
"#,
        );
        write_executable(
            &bin,
            "claude",
            r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"cf4-mcp"'*)
      printf '{"type":"control_response","response":{"subtype":"success","request_id":"cf4-mcp","response":{"mcpServers":[{"name":"claude-in-chrome","status":"connected"},{"name":"/PRIVATE_PROJECT/agent-browser","status":"connected"}]}}}\n'
      exit 0
      ;;
  esac
done
"#,
        );
        let HostResponse::HostCapabilities { view: drift } =
            handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), board.browser(), &identity, &env)
        else {
            panic!("expected HostCapabilities");
        };
        let codex_browser = row_of(&drift, "codex", CapabilityKind::BrowserUse);
        assert_eq!(codex_browser.state, HarnessCapabilityState::Unavailable);
        assert_eq!(codex_browser.reason, "nativeDisableFailed");
        assert_eq!(codex_browser.effective_integration, HarnessEffectiveIntegration::Native);
        let claude_browser = row_of(&drift, "claude", CapabilityKind::BrowserUse);
        assert_eq!(claude_browser.state, HarnessCapabilityState::Unavailable);
        assert_eq!(claude_browser.reason, "nativeDisableFailed");
        assert_eq!(claude_browser.effective_integration, HarnessEffectiveIntegration::Native);

        for row in [codex_browser, claude_browser] {
            let note = row.remediation.as_deref().unwrap();
            assert!(note.contains("[personal-mcp]") && !note.contains("PRIVATE_PROJECT"), "{note}");
        }

        // 7. Simulated host restart (fresh BoardRuntime over same ledger): verified_at_ms returns to None.
        let restarted_ledger = cf_ledger::Ledger::open(&tmp.path().join("board.sqlite3")).unwrap();
        let restarted_cfg = crate::BoardConfig {
            ledger_path: tmp.path().join("board.sqlite3"),
            launches_root: tmp.path().join("launches"),
            cf4: "/usr/bin/true".into(),
            env: env.clone(),
            harnesses: cf_harness::all(),
            leftovers: crate::Leftovers::default(),
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };
        let restarted = BoardRuntime::open_with_browser(
            restarted_ledger,
            Arc::new(SystemClock),
            restarted_cfg,
            &tmp.path().join("host.sock"),
            Arc::new(crate::PaneRegistry::new()),
            Arc::new(BrowserService::with_engine(Arc::new(ReadyMockBrowserEngine))),
            tokio::runtime::Handle::current(),
        )
        .unwrap();
        let HostResponse::HostCapabilities { view: after_restart } =
            handle_request(HostRequest::HostCapabilitiesGet, Some(&restarted), restarted.browser(), &identity, &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(after_restart.verified_at_ms, None);
        assert_eq!(row_of(&after_restart, "claude", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Enabled);
    }

    /// Count only flagged feature-list probes. The unflagged control succeeds.
    /// Only memory_tool is rejected, so the other flags should survive.
    #[cfg(unix)]
    fn codex_for_launch(bin: &Path, combined: ProbeOutcome, record: &str) {
        let probe = match combined {
            ProbeOutcome::Supported => "exit 0",
            ProbeOutcome::Unsupported => r#"case "$*" in *"--disable memory_tool "*) exit 1 ;; *) exit 0 ;; esac"#,
            ProbeOutcome::Unknown => "exec /bin/sleep 10",
        };
        write_executable(
            bin,
            "codex",
            &format!(
                r#"#!/bin/sh
case "$*" in
    "features list") exit 0 ;;
    *" features list")
        printf '%s\n' "$*" >> "$0.probes"
        {probe}
        ;;
esac
{record}
exec /bin/sleep 60
"#
            ),
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn lifecycle_launch_applies_capability_suppressions_and_tracks_needs_relaunch() {
        for outcome in [ProbeOutcome::Supported, ProbeOutcome::Unsupported, ProbeOutcome::Unknown] {
            check_codex_launch(outcome).await;
        }
    }

    #[cfg(unix)]
    async fn check_codex_launch(outcome: ProbeOutcome) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let bin = tmp.path().join("bin");
        let proj_dir = tmp.path().join("project");
        let args_log = tmp.path().join("codex-launched-args.txt");
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&proj_dir).unwrap();

        std::fs::write(
            home.join(".codex/config.toml"),
            r#"
[mcp_servers.personal-pw]
command = "npx"
args = ["-y", "@playwright/mcp"]
"#,
        )
        .unwrap();

        // Record the terminal's exact CLI arguments atomically.
        let args_tmp = tmp.path().join("codex-launched-args.tmp");
        codex_for_launch(
            &bin,
            outcome,
            &format!(
                r#"printf '%s\n' "$@" > '{}'
mv '{}' '{}'"#,
                args_tmp.display(),
                args_tmp.display(),
                args_log.display()
            ),
        );

        let path_val = format!("{}:/usr/bin:/bin", bin.display());
        let env = Env::from_pairs([
            ("HOME", home.to_string_lossy().as_ref()),
            ("PATH", path_val.as_str()),
            ("TERM_PROGRAM", "iTerm.app"),
        ]);

        let ledger = cf_ledger::Ledger::open(&tmp.path().join("board.sqlite3")).unwrap();
        let now_ms = SystemClock.now_ms();
        let project = ledger.project_add("demo", "Demo", &proj_dir.to_string_lossy(), now_ms).unwrap();
        let chief = ledger
            .member_add(
                &cf_ledger::NewMember {
                    project_id: project.id,
                    name: "chief",
                    role: cf_proto::MemberRole::Chief,
                    harness: "codex",
                    model: None,
                    effort: None,
                    model_name: None,
                    args: &[],
                    pass: "pass-chief",
                    tier: None,
                    roles: &[],
                },
                now_ms,
            )
            .unwrap();
        // Set BrowserUse -> ConsensFlow (revision 1) BEFORE starting the terminal.
        ledger.host_capabilities_set(Some(CapabilityMode::ConsensFlow), None).unwrap();

        let cfg = crate::BoardConfig {
            ledger_path: tmp.path().join("board.sqlite3"),
            launches_root: tmp.path().join("launches"),
            cf4: "/usr/bin/true".into(),
            env: env.clone(),
            harnesses: cf_harness::all(),
            leftovers: crate::Leftovers::default(),
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };
        let board = BoardRuntime::open_with_browser(
            ledger,
            Arc::new(SystemClock),
            cfg,
            &tmp.path().join("host.sock"),
            Arc::new(crate::PaneRegistry::new()),
            Arc::new(BrowserService::with_engine(Arc::new(ReadyMockBrowserEngine))),
            tokio::runtime::Handle::current(),
        )
        .unwrap();
        let identity = mac_identity();

        // Resume the paused project, then start Chief terminal via normal board API (`MemberStart`).
        let _resumed = board.handle(None, Some("demo"), None, None, cf_proto::BoardCall::ProjectResume).unwrap();
        let reply = board
            .handle(None, Some("demo"), None, None, cf_proto::BoardCall::MemberStart { name: "chief".into() })
            .unwrap();
        assert!(matches!(reply, cf_proto::BoardReply::MemberStarted { failed: None, .. }), "{reply:?}");

        // Wait briefly for the spawned script to write its args file.
        for _ in 0..100 {
            if args_log.exists() && std::fs::metadata(&args_log).is_ok_and(|m| m.len() > 0) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let probes = std::fs::read_to_string(bin.join("codex.probes")).unwrap();
        assert_eq!(probes.lines().count(), if outcome == ProbeOutcome::Unsupported { 6 } else { 1 }, "{probes}");
        assert_eq!(
            probes.lines().next().unwrap(),
            "-c features.memories=false -c memories.generate_memories=false --disable memory_tool \
             --disable memories --disable external_agent_memory_import features list"
        );
        let launched_args = std::fs::read_to_string(&args_log).unwrap();
        assert!(launched_args.contains("-c\nfeatures.memories=false\n-c\nmemories.generate_memories=false\n"));
        assert!(launched_args.contains("--disable\nmemories\n"));
        assert_eq!(launched_args.contains("--disable\nmemory_tool\n"), outcome != ProbeOutcome::Unsupported);
        assert_eq!(
            launched_args.contains("--disable\nexternal_agent_memory_import\n"),
            outcome != ProbeOutcome::Unknown
        );
        assert!(
            launched_args.contains("mcp_servers.personal-pw.enabled=false"),
            "Codex launch under ConsensFlow must suppress personal-pw: {launched_args}"
        );
        assert!(
            !launched_args.contains("mcp_servers.computer-use"),
            "Codex launch must never emit missing computer-use override: {launched_args}"
        );

        // At revision 1 (matches launched revision): needs_relaunch == false.
        let HostResponse::HostCapabilities { view: rev1 } =
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), board.browser(), &identity, &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert!(!row_of(&rev1, "codex", CapabilityKind::BrowserUse).needs_relaunch);

        // Bump settings back to Native (revision 2): live codex terminal launched at rev 1 -> needs_relaunch == true.
        let HostResponse::HostCapabilities { view: rev2 } = handle_request(
            HostRequest::HostCapabilitiesSet {
                browser_use: Some(CapabilityMode::Native),
                computer_use: None,
                native_memory_enabled: None,
            },
            Some(&board),
            board.browser(),
            &identity,
            &env,
        ) else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(rev2.settings.revision, 2);
        assert!(row_of(&rev2, "codex", CapabilityKind::BrowserUse).needs_relaunch);
        assert!(row_of(&rev2, "codex", CapabilityKind::ComputerUse).needs_relaunch);
        assert!(!row_of(&rev2, "claude", CapabilityKind::BrowserUse).needs_relaunch);

        // Stop Chief terminal -> detached -> needs_relaunch clears to false.
        let _ =
            board.handle(None, Some("demo"), None, None, cf_proto::BoardCall::MemberStop { name: chief.name }).unwrap();
        let HostResponse::HostCapabilities { view: after_stop } =
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), board.browser(), &identity, &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert!(!row_of(&after_stop, "codex", CapabilityKind::BrowserUse).needs_relaunch);

        board.closing();
        board.closed();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_node_repl_strip_failure_falls_back_to_disabling_node_repl() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::create_dir_all(&bin).unwrap();

        std::fs::write(
            home.join(".codex/config.toml"),
            r#"
[plugins."unified-computer-use@openai-bundled"]
enabled = true

[mcp_servers.node_repl]
command = "/Applications/ChatGPT.app/Contents/Resources/cua_node/bin/node_repl"
[mcp_servers.node_repl.env]
NODE_REPL_TRUSTED_SERVICES = '{"browser":{"pipe":"/tmp/p"},"sky":{"pipe":"/tmp/s"}}'
"#,
        )
        .unwrap();

        // Fake `codex`: ignores NODE_REPL_TRUSTED_SERVICES strip (keeps browser/sky present),
        // but honors `mcp_servers.node_repl.enabled=false` fallback.
        write_executable(
            &bin,
            "codex",
            r#"#!/bin/sh
case " $* " in
  *"mcp_servers.node_repl.enabled=false"*)
    printf '%s\n' '[{"name":"node_repl","enabled":false}]'
    ;;
  *)
    printf '%s\n' '[{"name":"node_repl","enabled":true,"transport":{"env":{"NODE_REPL_TRUSTED_SERVICES":"{\"browser\":{\"pipe\":\"/tmp/p\"}}"}}}]'
    ;;
esac
"#,
        );

        let path_val = format!("{}:/usr/bin:/bin", bin.display());
        let env = Env::from_pairs([
            ("HOME", home.to_string_lossy().as_ref()),
            ("PATH", path_val.as_str()),
            ("TERM_PROGRAM", "iTerm.app"),
        ]);

        let ledger = cf_ledger::Ledger::open(&tmp.path().join("board.sqlite3")).unwrap();
        ledger.host_capabilities_set(Some(CapabilityMode::ConsensFlow), Some(CapabilityMode::ConsensFlow)).unwrap();
        let cfg = crate::BoardConfig {
            ledger_path: tmp.path().join("board.sqlite3"),
            launches_root: tmp.path().join("launches"),
            cf4: "/usr/bin/true".into(),
            env: env.clone(),
            harnesses: cf_harness::all(),
            leftovers: crate::Leftovers::default(),
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };
        struct ReadyMockDesktop;

        impl crate::desktop::Desktop for ReadyMockDesktop {
            fn probe(
                &self,
                _cx: crate::desktop::ProbeContext,
            ) -> crate::desktop::BoxFuture<'_, Result<cf_proto::DesktopReadinessView, crate::desktop::DesktopEngineError>>
            {
                Box::pin(async {
                    Ok(cf_proto::DesktopReadinessView {
                        session_class: "macos-aqua".to_owned(),
                        engine_available: true,
                        engine_name: "agent-desktop".to_owned(),
                        engine_version: Some("1.0.0".to_owned()),
                        semantic_supported: true,
                        image_supported: false,
                        input_supported: true,
                        availability: None,
                        accessibility_granted: Some(true),
                        screen_recording_granted: Some(false),
                        responsible_app: Some("ConsensFlow".to_owned()),
                        evidence_level: "os-preflight".to_owned(),
                        relaunch_required: false,
                        reason: None,
                        remediation: None,
                    })
                })
            }

            fn self_test(
                &self,
                cx: crate::desktop::ProbeContext,
            ) -> crate::desktop::BoxFuture<'_, Result<cf_proto::DesktopReadinessView, crate::desktop::DesktopEngineError>>
            {
                Box::pin(async move {
                    let mut view = self.probe(cx).await?;
                    view.evidence_level = "self-tested".to_owned();
                    Ok(view)
                })
            }

            fn execute(
                &self,
                _cx: crate::desktop::ActionContext,
                _op: cf_proto::DesktopOp,
            ) -> crate::desktop::BoxFuture<'_, Result<cf_proto::DesktopReply, crate::desktop::DesktopEngineError>>
            {
                Box::pin(async { Err(crate::desktop::DesktopEngineError::unsupported("unused in probe test")) })
            }
        }

        let desktop = Arc::new(crate::desktop::DesktopService::with_adapter(Arc::new(ReadyMockDesktop)));
        let board = BoardRuntime::open_with_services(
            ledger,
            Arc::new(SystemClock),
            cfg,
            &tmp.path().join("host.sock"),
            Arc::new(crate::PaneRegistry::new()),
            Arc::new(BrowserService::with_engine(Arc::new(ReadyMockBrowserEngine))),
            desktop,
            tokio::runtime::Handle::current(),
        )
        .unwrap();

        let HostResponse::HostCapabilities { view } =
            handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), board.browser(), &mac_identity(), &env)
        else {
            panic!("expected HostCapabilities");
        };
        let codex_browser = row_of(&view, "codex", CapabilityKind::BrowserUse);
        assert_eq!(codex_browser.state, HarnessCapabilityState::Working);
        assert!(
            codex_browser.remediation.as_deref().unwrap_or_default().contains("node_repl is off"),
            "expected node_repl fallback note, got: {:?}",
            codex_browser.remediation
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn owner_only_requests_and_capabilities_round_trip_over_ipc() {
        use cf_proto::BrowserViewerInputEvent;

        use crate::client::HostClient;
        use crate::server::{persons_alone, HostServer};
        use crate::BoardConfig;

        for req in [
            HostRequest::DesktopLeaseStatus,
            HostRequest::DesktopLeaseForceStop { expected_host_id: None, expected_boot_id: None },
            HostRequest::DesktopSuperviseArm {
                expected_host_id: None,
                expected_boot_id: None,
                ttl_ms: None,
                auto_restore: false,
            },
            HostRequest::DesktopSuperviseRenew { expected_host_id: None, expected_boot_id: None, ttl_ms: None },
            HostRequest::HostCapabilitiesGet,
            HostRequest::HostCapabilitiesSet {
                browser_use: Some(CapabilityMode::ConsensFlow),
                computer_use: None,
                native_memory_enabled: None,
            },
            HostRequest::HostCapabilitiesVerify,
            HostRequest::HostBrowserProvision,
            HostRequest::BrowserAuthStatus,
            HostRequest::BrowserAuthOpen { request_id: None },
            HostRequest::BrowserAuthStop,
            HostRequest::BrowserAuthClear,
            HostRequest::BrowserLoginDone { request_id: "login-1".into() },
            HostRequest::BrowserLoginDismiss { request_id: "login-1".into() },
            HostRequest::BrowserViewerStart { cols: None, rows: None },
            HostRequest::BrowserViewerInput {
                viewer_id: "v-1".into(),
                event: BrowserViewerInputEvent::MouseMove { x: 1, y: 2 },
            },
            HostRequest::BrowserViewerStop { viewer_id: "v-1".into() },
        ] {
            assert!(persons_alone(&req), "must be person-only: {req:?}");
        }

        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("host.sock");
        let cfg = BoardConfig {
            ledger_path: tmp.path().join("board.sqlite3"),
            launches_root: tmp.path().join("launches"),
            cf4: "/usr/bin/true".into(),
            env: Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref())]),
            harnesses: Vec::new(),
            leftovers: crate::Leftovers::default(),
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };
        let server = Arc::new(HostServer::new(&sock).with_board(cfg));
        let shutdown = server.shutdown_handle();
        let task = {
            let srv = Arc::clone(&server);
            tokio::spawn(async move { srv.run().await })
        };
        for _ in 0..100 {
            if sock.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let (client, _) = HostClient::connect(&sock, "desktop").await.unwrap();

        // Get defaults -> Set -> Verify.
        let HostResponse::HostCapabilities { view } = client.request(HostRequest::HostCapabilitiesGet).await.unwrap()
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(view.settings, HostCapabilitiesSettings::default());
        assert!(!view.native_memory_enabled);
        assert_eq!(view.rows.len(), 14);
        assert_eq!(view.verified_at_ms, None);
        assert!(view.computer_runtime.is_some(), "capabilities view carries computer_runtime");

        let memory_only = |enabled| HostRequest::HostCapabilitiesSet {
            browser_use: None,
            computer_use: None,
            native_memory_enabled: Some(enabled),
        };
        let mut events = client.subscribe();
        let changed = view_from(client.request(memory_only(true)).await.unwrap());
        assert!(changed.native_memory_enabled);
        assert_eq!(changed.settings, view.settings);
        tokio::time::timeout(Duration::from_secs(2), async {
            while events.recv().await.unwrap() != cf_proto::HostEvent::HostCapabilitiesChanged {}
        })
        .await
        .expect("person notified of memory change");
        assert!(view_from(client.request(HostRequest::HostCapabilitiesGet).await.unwrap()).native_memory_enabled);

        let HostResponse::HostCapabilities { view } = client
            .request(HostRequest::HostCapabilitiesSet {
                browser_use: Some(CapabilityMode::ConsensFlow),
                computer_use: None,
                native_memory_enabled: None,
            })
            .await
            .unwrap()
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(view.settings.browser_use, CapabilityMode::ConsensFlow);
        assert_eq!(view.settings.computer_use, CapabilityMode::Native);
        assert_eq!(view.settings.revision, 1);
        assert!(view.native_memory_enabled, "a browser-only patch must preserve the memory choice");

        let HostResponse::HostCapabilities { view } =
            client.request(HostRequest::HostCapabilitiesVerify).await.unwrap()
        else {
            panic!("expected HostCapabilities");
        };
        assert!(view.verified_at_ms.is_some());
        assert_eq!(view.rows.len(), 14);
        assert!(view.browser_runtime.is_some(), "every capabilities view carries the browser runtime");
        assert!(view.native_memory_enabled);
        let disabled = view_from(client.request(memory_only(false)).await.unwrap());
        assert!(!disabled.native_memory_enabled);
        assert_eq!(disabled.settings, view.settings);
        assert_eq!(disabled.verified_at_ms, view.verified_at_ms);

        // Provisioning reaches the capabilities handler; this host has no Node.js, so it is refused
        // plainly and nothing is installed.
        let provision = client.request(HostRequest::HostBrowserProvision).await.unwrap();
        assert!(
            matches!(provision, HostResponse::Error { ref code, .. } if code == "browser-prerequisite-missing"),
            "{provision:?}"
        );

        // Malformed stored host_capabilities mode returns fixed no-echo HostResponse::Error.
        {
            let conn = rusqlite::Connection::open(tmp.path().join("board.sqlite3")).unwrap();
            conn.execute(
                "UPDATE app_settings SET value = ?1 WHERE key = 'host_capabilities'",
                [r#"{"v":1,"browserUse":"SECRET_MODE_CANARY","computerUse":"native","revision":1}"#],
            )
            .unwrap();
        }
        let malformed_res = client
            .request(HostRequest::HostCapabilitiesSet {
                browser_use: Some(CapabilityMode::Native),
                computer_use: None,
                native_memory_enabled: Some(true),
            })
            .await
            .unwrap();
        match malformed_res {
            HostResponse::Error { message, .. } => {
                assert!(!message.contains("SECRET_MODE_CANARY"), "HostCapabilitiesSet echoed secret mode: {message}");
                assert!(message.contains("browserUse"), "{message}");
            }
            other => panic!("expected HostResponse::Error on malformed mode, got {other:?}"),
        }
        assert!(!view_from(client.request(HostRequest::HostCapabilitiesGet).await.unwrap()).native_memory_enabled);
        assert!(view_from(client.request(memory_only(true)).await.unwrap()).native_memory_enabled);
        let conn = rusqlite::Connection::open(tmp.path().join("board.sqlite3")).unwrap();
        let stored: String = conn
            .query_row("SELECT value FROM app_settings WHERE key = 'host_capabilities'", [], |row| row.get(0))
            .unwrap();
        assert!(stored.contains("SECRET_MODE_CANARY"), "memory-only writes must leave the damaged row alone");

        let _ = shutdown.send(true);
        let _ = task.await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_verify_never_invokes_claude_when_unclassified_or_unblocked_personal_servers_exist() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let bin = tmp.path().join("bin");
        let claude_log = tmp.path().join("claude-invoked.log");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&bin).unwrap();

        // Personal ~/.claude.json contains an unrelated personal MCP server (`github` -> unclassified_server_count = 1).
        std::fs::write(
            home.join(".claude.json"),
            serde_json::json!({
                "claudeInChromeDefaultEnabled": true,
                "mcpServers": {
                    "github": { "command": "npx", "args": ["-y", "@modelcontextprotocol/server-github"] }
                }
            })
            .to_string(),
        )
        .unwrap();

        write_executable(
            &bin,
            "claude",
            &format!(
                r#"#!/bin/sh
printf '%s\n' "$*" >> '{}'
exit 99
"#,
                claude_log.display()
            ),
        );

        let path_val = format!("{}:/usr/bin:/bin", bin.display());
        let env = Env::from_pairs([
            ("HOME", home.to_string_lossy().as_ref()),
            ("PATH", path_val.as_str()),
            ("TERM_PROGRAM", "iTerm.app"),
        ]);

        let ledger = cf_ledger::Ledger::open(&tmp.path().join("board.sqlite3")).unwrap();
        ledger.host_capabilities_set(Some(CapabilityMode::ConsensFlow), Some(CapabilityMode::Native)).unwrap();
        let cfg = crate::BoardConfig {
            ledger_path: tmp.path().join("board.sqlite3"),
            launches_root: tmp.path().join("launches"),
            cf4: "/usr/bin/true".into(),
            env: env.clone(),
            harnesses: cf_harness::all(),
            leftovers: crate::Leftovers::default(),
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };
        let board = BoardRuntime::open_with_browser(
            ledger,
            Arc::new(SystemClock),
            cfg,
            &tmp.path().join("host.sock"),
            Arc::new(crate::PaneRegistry::new()),
            Arc::new(BrowserService::with_engine(Arc::new(ReadyMockBrowserEngine))),
            tokio::runtime::Handle::current(),
        )
        .unwrap();

        let HostResponse::HostCapabilities { view } =
            handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), board.browser(), &mac_identity(), &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert!(!claude_log.exists(), "Verify MUST NOT invoke `claude` when unclassified personal MCP servers exist");
        let claude_browser = row_of(&view, "claude", CapabilityKind::BrowserUse);
        assert_eq!(claude_browser.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        assert_eq!(claude_browser.state, HarnessCapabilityState::Unverified);
        assert_eq!(claude_browser.reason, "surfaceNotProbed");
        assert!(
            claude_browser.remediation.as_deref().unwrap_or_default().contains("personal MCP servers"),
            "expected explanation note, got: {:?}",
            claude_browser.remediation
        );

        // Also when unclassified_server_count == 0, but a personal ComputerUse server (`cua-driver`)
        // is kept enabled under ComputerUse = Native (not in deniedMcpServers), Verify MUST STILL
        // NOT invoke `claude`!
        std::fs::write(
            home.join(".claude.json"),
            serde_json::json!({
                "claudeInChromeDefaultEnabled": true,
                "mcpServers": {
                    "my-cua": { "command": "cua-driver", "args": ["mcp"] }
                }
            })
            .to_string(),
        )
        .unwrap();
        let HostResponse::HostCapabilities { view: mixed_view } =
            handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), board.browser(), &mac_identity(), &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert!(
            !claude_log.exists(),
            "Verify MUST NOT invoke `claude` when a personal ComputerUse server is not denied"
        );
        let claude_mixed = row_of(&mixed_view, "claude", CapabilityKind::BrowserUse);
        assert_eq!(claude_mixed.state, HarnessCapabilityState::Unverified);
        assert_eq!(claude_mixed.reason, "surfaceNotProbed");

        // A user-defined personal MCP server named `cf-board` MUST NOT be exempted from scanning;
        // it counts as an unclassified personal server so Verify never starts it.
        std::fs::write(
            home.join(".claude.json"),
            serde_json::json!({
                "claudeInChromeDefaultEnabled": true,
                "mcpServers": {
                    "cf-board": { "command": "npx", "args": ["-y", "custom-user-server"] }
                }
            })
            .to_string(),
        )
        .unwrap();
        let HostResponse::HostCapabilities { view: cf_board_view } =
            handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), board.browser(), &mac_identity(), &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert!(
            !claude_log.exists(),
            "Verify MUST NOT invoke `claude` when a personal mcpServers[\"cf-board\"] entry exists"
        );
        let claude_cf_board = row_of(&cf_board_view, "claude", CapabilityKind::BrowserUse);
        assert_eq!(claude_cf_board.state, HarnessCapabilityState::Unverified);
        assert_eq!(claude_cf_board.reason, "surfaceNotProbed");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn verify_requires_disposable_self_test_and_runtime_fingerprint_invalidates_working() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct FileBackedSelfTestEngine {
            binary_path: PathBuf,
            self_test_calls: Arc<AtomicUsize>,
        }

        impl BrowserEngine for FileBackedSelfTestEngine {
            fn probe(&self) -> BrowserEngineProbe {
                // Static probe only checks existence (simulating a zero-byte file passing static check).
                if self.binary_path.is_file() {
                    BrowserEngineProbe {
                        available: true,
                        engine_name: "file-backed-mock".to_owned(),
                        browser_version: Some("130.0.0".to_owned()),
                        detail: None,
                    }
                } else {
                    BrowserEngineProbe {
                        available: false,
                        engine_name: "file-backed-mock".to_owned(),
                        browser_version: None,
                        detail: Some("CF4-managed Chromium binary was not found".to_owned()),
                    }
                }
            }

            fn self_test_in_env(&self, _env: &Env) -> BrowserEngineProbe {
                self.self_test_calls.fetch_add(1, Ordering::SeqCst);
                let Ok(meta) = std::fs::metadata(&self.binary_path) else {
                    return BrowserEngineProbe {
                        available: false,
                        engine_name: "file-backed-mock".to_owned(),
                        browser_version: None,
                        detail: Some("CF4-managed Chromium binary was not found".to_owned()),
                    };
                };
                let executable = meta.permissions().mode() & 0o111 != 0;
                if meta.len() == 0 || !executable {
                    return BrowserEngineProbe {
                        available: false,
                        engine_name: "file-backed-mock".to_owned(),
                        browser_version: None,
                        detail: Some(
                            "CF4-managed Chromium browser binary failed disposable self-test (empty or non-executable)."
                                .to_owned(),
                        ),
                    };
                }
                BrowserEngineProbe {
                    available: true,
                    engine_name: "file-backed-mock".to_owned(),
                    browser_version: Some("130.0.0".to_owned()),
                    detail: None,
                }
            }

            fn runtime_fingerprint_in_env(&self, _env: &Env) -> String {
                match std::fs::read(&self.binary_path) {
                    Ok(bytes) => {
                        let mode = std::fs::metadata(&self.binary_path).map(|m| m.permissions().mode()).unwrap_or(0);
                        format!("present:len={}:mode={mode:o}:bytes={}", bytes.len(), bytes.len().min(64))
                    }
                    Err(_) => "missing".to_owned(),
                }
            }

            fn start(&self, _launch: BrowserLaunchRequest) -> Result<Box<dyn OwnedBrowserSession>, BrowserEngineError> {
                Err(BrowserEngineError::Unsupported("mock only".to_owned()))
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let bin = tmp.path().join("bin");
        let fake_chromium = tmp.path().join("chromium-bin");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        write_executable(&bin, "agy", "#!/bin/sh\nexit 0\n");

        // 1. Zero-byte non-executable fake browser binary: static probe says available,
        //    so Get shows Enabled (NOT Working), and Verify runs self_test_in_env -> Unavailable (NEVER Working!).
        std::fs::write(&fake_chromium, b"").unwrap();
        std::fs::set_permissions(&fake_chromium, std::fs::Permissions::from_mode(0o600)).unwrap();

        let path_val = format!("{}:/usr/bin:/bin", bin.display());
        let env = Env::from_pairs([
            ("HOME", home.to_string_lossy().as_ref()),
            ("PATH", path_val.as_str()),
            ("TERM_PROGRAM", "iTerm.app"),
        ]);

        let self_test_calls = Arc::new(AtomicUsize::new(0));
        let engine = Arc::new(FileBackedSelfTestEngine {
            binary_path: fake_chromium.clone(),
            self_test_calls: Arc::clone(&self_test_calls),
        });
        let ledger = cf_ledger::Ledger::open(&tmp.path().join("board.sqlite3")).unwrap();
        ledger.host_capabilities_set(Some(CapabilityMode::ConsensFlow), Some(CapabilityMode::Native)).unwrap();
        let cfg = crate::BoardConfig {
            ledger_path: tmp.path().join("board.sqlite3"),
            launches_root: tmp.path().join("launches"),
            cf4: "/usr/bin/true".into(),
            env: env.clone(),
            harnesses: cf_harness::all(),
            leftovers: crate::Leftovers::default(),
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };
        let board = BoardRuntime::open_with_browser(
            ledger,
            Arc::new(SystemClock),
            cfg,
            &tmp.path().join("host.sock"),
            Arc::new(crate::PaneRegistry::new()),
            Arc::new(BrowserService::with_engine(engine)),
            tokio::runtime::Handle::current(),
        )
        .unwrap();

        let HostResponse::HostCapabilities { view: pre_get } =
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), board.browser(), &mac_identity(), &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(self_test_calls.load(Ordering::SeqCst), 0, "Get must not run disposable engine self-test");
        assert_eq!(row_of(&pre_get, "agy", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Enabled);

        let HostResponse::HostCapabilities { view: failed_verify } =
            handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), board.browser(), &mac_identity(), &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(self_test_calls.load(Ordering::SeqCst), 1, "Verify must run disposable engine self-test");
        let agy_failed = row_of(&failed_verify, "agy", CapabilityKind::BrowserUse);
        assert_eq!(agy_failed.state, HarnessCapabilityState::Unavailable);
        assert_eq!(agy_failed.effective_integration, HarnessEffectiveIntegration::Native);

        // 2. Replace with a valid executable binary -> runtime fingerprint changes, Verify passes -> Working!
        std::fs::write(&fake_chromium, b"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&fake_chromium, std::fs::Permissions::from_mode(0o755)).unwrap();

        let HostResponse::HostCapabilities { view: working_verify } =
            handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), board.browser(), &mac_identity(), &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(self_test_calls.load(Ordering::SeqCst), 2);
        assert_eq!(row_of(&working_verify, "agy", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Working);

        // Cached Get preserves Working without re-running self_test_in_env.
        let HostResponse::HostCapabilities { view: cached_get } =
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), board.browser(), &mac_identity(), &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(self_test_calls.load(Ordering::SeqCst), 2);
        assert_eq!(cached_get.verified_at_ms, working_verify.verified_at_ms);
        assert_eq!(row_of(&cached_get, "agy", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Working);

        // 3. Emptying the runtime binary on disk invalidates cached Working immediately via runtime fingerprint!
        std::fs::write(&fake_chromium, b"").unwrap();
        let HostResponse::HostCapabilities { view: after_corrupt } =
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), board.browser(), &mac_identity(), &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(after_corrupt.verified_at_ms, None, "runtime change must invalidate cached Verify");
        assert_eq!(row_of(&after_corrupt, "agy", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Enabled);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn caller_effective_browser_and_drift_aware_needs_relaunch_without_revision_bump() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let bin = tmp.path().join("bin");
        let proj_dir = tmp.path().join("project");
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&proj_dir).unwrap();

        std::fs::write(
            home.join(".codex/config.toml"),
            r#"
[mcp_servers.personal-pw]
command = "npx"
args = ["-y", "@playwright/mcp"]
"#,
        )
        .unwrap();
        codex_for_launch(&bin, ProbeOutcome::Supported, "");

        let path_val = format!("{}:/usr/bin:/bin", bin.display());
        let env = Env::from_pairs([
            ("HOME", home.to_string_lossy().as_ref()),
            ("PATH", path_val.as_str()),
            ("TERM_PROGRAM", "iTerm.app"),
        ]);

        let ledger = cf_ledger::Ledger::open(&tmp.path().join("board.sqlite3")).unwrap();
        let now_ms = SystemClock.now_ms();
        let project = ledger.project_add("demo", "Demo", &proj_dir.to_string_lossy(), now_ms).unwrap();
        let chief = ledger
            .member_add(
                &cf_ledger::NewMember {
                    project_id: project.id,
                    name: "chief",
                    role: cf_proto::MemberRole::Chief,
                    harness: "codex",
                    model: None,
                    effort: None,
                    model_name: None,
                    args: &[],
                    pass: "pass-chief",
                    tier: None,
                    roles: &[],
                },
                now_ms,
            )
            .unwrap();
        ledger.host_capabilities_set(Some(CapabilityMode::ConsensFlow), Some(CapabilityMode::Native)).unwrap();

        let cfg = crate::BoardConfig {
            ledger_path: tmp.path().join("board.sqlite3"),
            launches_root: tmp.path().join("launches"),
            cf4: "/usr/bin/true".into(),
            env: env.clone(),
            harnesses: cf_harness::all(),
            leftovers: crate::Leftovers::default(),
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };
        let board = BoardRuntime::open_with_browser(
            ledger,
            Arc::new(SystemClock),
            cfg,
            &tmp.path().join("host.sock"),
            Arc::new(crate::PaneRegistry::new()),
            Arc::new(BrowserService::with_engine(Arc::new(ReadyMockBrowserEngine))),
            tokio::runtime::Handle::current(),
        )
        .unwrap();

        // Before launch: no live pane -> caller_effective_browser is None.
        assert_eq!(board.caller_effective_browser(chief.id, None), None);

        let _ = board.handle(None, Some("demo"), None, None, cf_proto::BoardCall::ProjectResume).unwrap();
        let reply = board
            .handle(None, Some("demo"), None, None, cf_proto::BoardCall::MemberStart { name: "chief".into() })
            .unwrap();
        assert!(matches!(reply, cf_proto::BoardReply::MemberStarted { failed: None, .. }), "{reply:?}");

        // Live pane exposes its exact launched effective browser integration.
        assert_eq!(board.caller_effective_browser(chief.id, None), Some(HarnessEffectiveIntegration::ConsensFlow));

        // Same revision (1) and matching effective integration -> needs_relaunch == false.
        let HostResponse::HostCapabilities { view: steady } =
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), board.browser(), &mac_identity(), &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(steady.settings.revision, 1);
        assert!(!row_of(&steady, "codex", CapabilityKind::BrowserUse).needs_relaunch);
        assert!(!row_of(&steady, "codex", CapabilityKind::ComputerUse).needs_relaunch);

        // Config-only drift WITHOUT changing settings.revision (malformed config.toml -> effective Native):
        // BrowserUse row MUST flag needs_relaunch == true while ComputerUse stays false!
        std::fs::write(home.join(".codex/config.toml"), "[mcp_servers.broken\n").unwrap();
        let HostResponse::HostCapabilities { view: drifted } =
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), board.browser(), &mac_identity(), &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(drifted.settings.revision, 1);
        let codex_browser = row_of(&drifted, "codex", CapabilityKind::BrowserUse);
        assert_eq!(codex_browser.reason, "configUnreadable");
        assert_eq!(codex_browser.effective_integration, HarnessEffectiveIntegration::Native);
        assert!(codex_browser.needs_relaunch, "config drift at same revision must flag needs_relaunch");
        assert!(!row_of(&drifted, "codex", CapabilityKind::ComputerUse).needs_relaunch);

        // Stop terminal -> caller_effective_browser clears to None and needs_relaunch clears.
        let _ =
            board.handle(None, Some("demo"), None, None, cf_proto::BoardCall::MemberStop { name: chief.name }).unwrap();
        assert_eq!(board.caller_effective_browser(chief.id, None), None);
        let HostResponse::HostCapabilities { view: stopped } =
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), board.browser(), &mac_identity(), &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert!(!row_of(&stopped, "codex", CapabilityKind::BrowserUse).needs_relaunch);

        board.closing();
        board.closed();
    }

    /// An offline host for ConsensFlow's browser runtime in one temporary folder: a home, a harness
    /// folder with a stand-in `agy`, and a browser root. Its stand-in `node` and `npm` install a stub
    /// `playwright-core` and an empty Chrome for Testing file and answer the adapter's init/close
    /// round trip; nothing real is downloaded, installed, or launched.
    #[cfg(unix)]
    struct OfflineBrowserHost {
        tmp: tempfile::TempDir,
    }

    #[cfg(unix)]
    impl OfflineBrowserHost {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            for dir in ["home", "bin", "browser", "tools"] {
                std::fs::create_dir_all(tmp.path().join(dir)).unwrap();
            }
            write_executable(&tmp.path().join("bin"), "agy", "#!/bin/sh\nexit 0\n");
            Self { tmp }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.tmp.path().join(name)
        }

        fn browser_root(&self) -> PathBuf {
            self.path("browser")
        }

        /// The host's environment, without vendor browser discovery. `PATH` holds the harness
        /// folder, plus the system folders the stand-ins' install steps use when `system_folders`.
        fn env(&self, system_folders: bool) -> Env {
            let bin = self.path("bin").display().to_string();
            let path = if system_folders { format!("{bin}:/usr/bin:/bin") } else { bin };
            Env::from_pairs([
                ("HOME", self.path("home").into_os_string()),
                ("PATH", path.into()),
                ("TERM_PROGRAM", "iTerm.app".into()),
                ("CF4_BROWSER_ROOT", self.browser_root().into_os_string()),
                ("CF4_BROWSER_DISABLE_VENDOR_DISCOVERY", "1".into()),
            ])
        }

        /// A board over this host's environment with the given capability settings.
        fn board(&self, env: &Env, browser_use: CapabilityMode, computer_use: CapabilityMode) -> Arc<BoardRuntime> {
            self.board_with(env, browser_use, computer_use, Arc::new(BrowserService::new()))
        }

        /// [`Self::board`], sharing `browser` as the host's browser service.
        fn board_with(
            &self,
            env: &Env,
            browser_use: CapabilityMode,
            computer_use: CapabilityMode,
            browser: Arc<BrowserService>,
        ) -> Arc<BoardRuntime> {
            let ledger = cf_ledger::Ledger::open(&self.path("board.sqlite3")).unwrap();
            ledger.host_capabilities_set(Some(browser_use), Some(computer_use)).unwrap();
            let cfg = crate::BoardConfig {
                ledger_path: self.path("board.sqlite3"),
                launches_root: self.path("launches"),
                cf4: "/usr/bin/true".into(),
                env: env.clone(),
                harnesses: cf_harness::all(),
                leftovers: crate::Leftovers::default(),
                #[cfg(feature = "fault-inject")]
                crash_at: None,
            };
            BoardRuntime::open_with_browser(
                ledger,
                Arc::new(SystemClock),
                cfg,
                &self.path("host.sock"),
                Arc::new(crate::PaneRegistry::new()),
                browser,
                tokio::runtime::Handle::current(),
            )
            .unwrap()
        }

        /// A stand-in `node` reporting `version`, alone in its own folder (no `npm` beside it). It
        /// answers Playwright's `install chromium` by writing an empty revision-1259 Chrome for
        /// Testing file, and the adapter's init/close round trip without launching anything.
        fn node(&self, version: &str) -> PathBuf {
            let dir = self.path(&format!("node-{version}"));
            std::fs::create_dir_all(&dir).unwrap();
            let chrome = cft_executable(Path::new("$PLAYWRIGHT_BROWSERS_PATH"), "1259");
            write_executable(
                &dir,
                "node",
                &format!(
                    r##"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo {version}
  exit 0
fi
if [ "$2" = "install" ]; then
  target="{chrome}"
  mkdir -p "${{target%/*}}"
  printf '#!/bin/sh\nexit 0\n' > "$target"
  chmod 755 "$target"
  exit 0
fi
printf 'init\n' >> "$CF4_BROWSER_ROOT/adapter-starts"
while IFS= read -r line; do
  id=${{line#*\"id\":}}
  id=${{id%%[!0-9]*}}
  case "$line" in
    *'"method":"close"'*)
      printf '{{"id":%s,"ok":true,"result":{{"closed":true}}}}\n' "$id"
      exit 0
      ;;
    *)
      printf '{{"id":%s,"ok":true,"result":{{"ready":true}}}}\n' "$id"
      ;;
  esac
done
"##,
                    chrome = chrome.display()
                ),
            )
        }

        /// A stand-in `npm` that records its arguments in `tools/npm-args.txt` and installs each stub
        /// under its `--prefix`. With `gate`, it first touches the `started` file
        /// and waits (at most 10 s) for the `release` file.
        fn npm(&self, gate: Option<(&Path, &Path)>) -> PathBuf {
            let template = self.path("playwright-core-template");
            write_stub_playwright_core(&template);
            let wait = gate.map_or_else(String::new, |(started, release)| {
                format!(
                    ": > '{}'\ni=0\nwhile [ ! -f '{}' ] && [ $i -lt 500 ]; do sleep 0.02; i=$((i + 1)); done\n",
                    started.display(),
                    release.display()
                )
            });
            write_executable(
                &self.path("tools"),
                "npm",
                &format!(
                    r##"#!/bin/sh
printf '%s\n' "$@" >> '{log}'
{wait}prefix=""
prev=""
for arg in "$@"; do
  if [ "$prev" = "--prefix" ]; then prefix="$arg"; fi
  prev="$arg"
done
if [ "$prev" = "lighthouse@12.8.2" ]; then
  mkdir -p "$prefix/node_modules/lighthouse/core"
  printf '{{"version":"12.8.2"}}\n' > "$prefix/node_modules/lighthouse/package.json"
  printf 'export default async () => ({{}});\n' > "$prefix/node_modules/lighthouse/core/index.js"
  exit 0
fi
mkdir -p "$prefix/node_modules"
cp -R '{template}' "$prefix/node_modules/playwright-core"
"##,
                    log = self.path("tools/npm-args.txt").display(),
                    template = template.display()
                ),
            )
        }

        fn npm_args(&self) -> Vec<String> {
            std::fs::read_to_string(self.path("tools/npm-args.txt")).unwrap().lines().map(str::to_owned).collect()
        }
    }

    #[cfg(unix)]
    fn wait_for_npm_start(started: &Path) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !started.exists() {
            assert!(Instant::now() < deadline, "the stand-in npm never started");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Chrome for Testing's executable in `browsers`' `chromium-<revision>` folder on this platform.
    #[cfg(unix)]
    fn cft_executable(browsers: &Path, revision: &str) -> PathBuf {
        let parts: &[&str] = if cfg!(target_os = "macos") {
            &["chrome-mac-arm64", "Google Chrome for Testing.app", "Contents", "MacOS", "Google Chrome for Testing"]
        } else {
            &["chrome-linux64", "chrome"]
        };
        parts.iter().fold(browsers.join(format!("chromium-{revision}")), |at, part| at.join(part))
    }

    /// An empty, executable Chrome for Testing file of `revision` under `browsers` (never launched).
    #[cfg(unix)]
    fn write_fake_cft(browsers: &Path, revision: &str) {
        let chrome = cft_executable(browsers, revision);
        std::fs::create_dir_all(chrome.parent().unwrap()).unwrap();
        write_executable(
            chrome.parent().unwrap(),
            &chrome.file_name().unwrap().to_string_lossy(),
            "#!/bin/sh\nexit 0\n",
        );
    }

    /// A stub `playwright-core` package pinned to ConsensFlow's version and Chromium revision 1259.
    #[cfg(unix)]
    fn write_stub_playwright_core(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("package.json"),
            format!(r#"{{"name":"playwright-core","version":"{}"}}"#, crate::browser::PINNED_PLAYWRIGHT_VERSION),
        )
        .unwrap();
        std::fs::write(dir.join("browsers.json"), r#"{"browsers":[{"name":"chromium","revision":"1259"}]}"#).unwrap();
        std::fs::write(dir.join("index.mjs"), "export default {};\n").unwrap();
        std::fs::write(dir.join("cli.js"), "// stub: the stand-in node answers `install chromium`\n").unwrap();
    }

    #[cfg(unix)]
    fn view_from(res: HostResponse) -> HostCapabilitiesView {
        match res {
            HostResponse::HostCapabilities { view } => view,
            other => panic!("expected HostCapabilities, got {other:?}"),
        }
    }

    #[cfg(unix)]
    fn runtime_of(view: &HostCapabilitiesView) -> &BrowserRuntimeStatusView {
        view.browser_runtime.as_ref().expect("every capabilities view carries the browser runtime")
    }

    /// Choice B (`m-5361`): nothing the host says asks for a terminal `npm install`.
    #[cfg(unix)]
    fn assert_no_terminal_npm_install(view: &HostCapabilitiesView) {
        let runtime = runtime_of(view);
        let said = [runtime.detail.as_deref(), runtime.manual_prerequisite.as_deref()]
            .into_iter()
            .flatten()
            .chain(view.rows.iter().filter_map(|row| row.remediation.as_deref()));
        for text in said {
            assert!(!text.contains("npm install"), "terminal npm install hint: {text}");
        }
    }

    /// `m-5361`: every view carries the browser runtime's Choice B state, and rows word an
    /// unavailable engine by it (Node.js and npm by hand, the rest from Host Settings), while a
    /// change of the persistent browser drops a cached verification.
    #[cfg(unix)]
    #[tokio::test]
    async fn browser_runtime_status_follows_choice_b_states_on_every_view() {
        use cf_proto::PersistentBrowserKind;

        use crate::browser::{PlaywrightEngineConfig, PlaywrightLibraryEngine};

        let host = OfflineBrowserHost::new();
        let mut env = host.env(false);
        // The one vendor browser this host trusts as signed, which appears only at step 8.
        let vendor = host.path("tools").join("Google Chrome");
        let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            vendor_browser_override: Some(vendor.clone()),
            trust_vendor_override_for_tests: true,
            ..PlaywrightEngineConfig::default()
        });
        let browser = Arc::new(BrowserService::with_engine(Arc::new(engine)));
        let board = host.board_with(&env, CapabilityMode::ConsensFlow, CapabilityMode::Native, browser);
        let identity = mac_identity();
        let get = |env: &Env| {
            view_from(handle_request(HostRequest::HostCapabilitiesGet, Some(&board), board.browser(), &identity, env))
        };
        let agy_browser = |view: &HostCapabilitiesView| row_of(view, "agy", CapabilityKind::BrowserUse).clone();

        // 1. No Node.js: a manual prerequisite, stated plainly.
        let no_node = get(&env);
        let runtime = runtime_of(&no_node);
        assert_eq!(runtime.state, BrowserRuntimeState::MissingNode, "{runtime:?}");
        assert!(!runtime.can_auto_provision);
        assert!(!runtime.disposable_verified);
        let prerequisite = runtime.manual_prerequisite.clone().unwrap();
        assert!(prerequisite.contains("Node.js 20"), "{prerequisite}");
        let agy = agy_browser(&no_node);
        assert_eq!((agy.state, agy.reason.as_str()), (HarnessCapabilityState::Unavailable, "engineMissing"));
        assert_eq!(agy.remediation.as_deref(), Some(prerequisite.as_str()));
        assert_no_terminal_npm_install(&no_node);

        // 2. Node.js older than 20.
        env.set("CF4_BROWSER_NODE", host.node("v18.19.0"));
        let old_node = get(&env);
        let runtime = runtime_of(&old_node);
        assert_eq!(runtime.state, BrowserRuntimeState::MissingNode, "{runtime:?}");
        assert!(runtime.manual_prerequisite.as_deref().unwrap().contains("v18.19.0"), "{runtime:?}");
        assert_no_terminal_npm_install(&old_node);

        // 3. Node.js 22 without npm: the probe alone would point at Host Settings; the row asks for npm.
        env.set("CF4_BROWSER_NODE", host.node("v22.11.0"));
        let no_npm = get(&env);
        let runtime = runtime_of(&no_npm);
        assert_eq!(runtime.state, BrowserRuntimeState::MissingNpm, "{runtime:?}");
        assert!(!runtime.can_auto_provision);
        let prerequisite = runtime.manual_prerequisite.clone().unwrap();
        assert!(prerequisite.contains("npm"), "{prerequisite}");
        assert_eq!(agy_browser(&no_npm).remediation.as_deref(), Some(prerequisite.as_str()));
        assert_no_terminal_npm_install(&no_npm);

        // 4. Node.js and npm: the runtime installs from Host Settings.
        env.set("CF4_BROWSER_NPM", host.npm(None));
        let no_runtime = get(&env);
        let runtime = runtime_of(&no_runtime);
        assert_eq!(runtime.state, BrowserRuntimeState::MissingRuntime, "{runtime:?}");
        assert!(runtime.can_auto_provision);
        assert_eq!(runtime.manual_prerequisite, None);
        assert_eq!(runtime.pinned_playwright_version, crate::browser::PINNED_PLAYWRIGHT_VERSION);
        let agy = agy_browser(&no_runtime);
        assert_eq!(agy.reason, "engineMissing");
        assert!(agy.remediation.as_deref().unwrap().contains("Install runtime"), "{agy:?}");
        assert_no_terminal_npm_install(&no_runtime);

        // 5. Runtime without its browser.
        write_stub_playwright_core(&host.browser_root().join("runtime/node_modules/playwright-core"));
        let no_browser = get(&env);
        let runtime = runtime_of(&no_browser);
        assert_eq!(runtime.state, BrowserRuntimeState::MissingBrowser, "{runtime:?}");
        assert!(runtime.can_auto_provision);
        assert_eq!(runtime.installed_playwright_version.as_deref(), Some(crate::browser::PINNED_PLAYWRIGHT_VERSION));
        assert_eq!(runtime.expected_chromium_revision.as_deref(), Some("1259"));
        let agy = agy_browser(&no_browser);
        assert_eq!(agy.reason, "browserMissing");
        assert!(agy.remediation.as_deref().unwrap().contains("Install runtime"), "{agy:?}");

        // 6. Only another Chromium revision: repaired from Host Settings, never launched.
        write_fake_cft(&host.browser_root().join("browsers"), "1300");
        let mismatch = get(&env);
        let runtime = runtime_of(&mismatch);
        assert_eq!(runtime.state, BrowserRuntimeState::RevisionMismatch, "{runtime:?}");
        assert!(runtime.can_auto_provision);
        assert_eq!(runtime.expected_chromium_revision.as_deref(), Some("1259"));
        assert_eq!(runtime.installed_chromium_revision.as_deref(), Some("1300"));
        let agy = agy_browser(&mismatch);
        assert_eq!(agy.reason, "browserMissing");
        assert!(agy.remediation.as_deref().unwrap().contains("Repair runtime"), "{agy:?}");
        assert_no_terminal_npm_install(&mismatch);

        // 7. The pinned revision without Google Chrome: isolated pages work, signed-in pages do not.
        write_fake_cft(&host.browser_root().join("browsers"), "1259");
        let ready = get(&env);
        let runtime = runtime_of(&ready);
        assert_eq!(runtime.state, BrowserRuntimeState::Ready, "{runtime:?}");
        assert!(runtime.can_auto_provision, "Lighthouse is missing");
        assert!(!runtime.disposable_verified, "Get never runs the disposable self-test");
        assert_eq!(runtime.installed_chromium_revision.as_deref(), Some("1259"));
        assert_eq!(runtime.persistent_browser_kind, PersistentBrowserKind::Unavailable);
        assert_eq!(runtime.persistent_browser_label, None);
        assert_eq!(
            runtime.persistent_browser_notice.as_deref(),
            Some("Install Google Chrome on this host to use signed-in pages.")
        );
        assert_eq!(agy_browser(&ready).state, HarnessCapabilityState::Enabled);

        let verified = view_from(handle_request(
            HostRequest::HostCapabilitiesVerify,
            Some(&board),
            board.browser(),
            &identity,
            &env,
        ));
        assert!(runtime_of(&verified).disposable_verified);
        assert_eq!(agy_browser(&verified).state, HarnessCapabilityState::Working);
        let cached = get(&env);
        assert_eq!(cached.verified_at_ms, verified.verified_at_ms);
        assert!(runtime_of(&cached).disposable_verified);

        // 8. A browser that only claims to be vendor-signed is not taken for one (r1 Blocker #5)...
        let mut unsigned_env = env.clone();
        unsigned_env
            .set("CF4_BROWSER_VENDOR_BIN", write_executable(&host.path("tools"), "Chromium", "#!/bin/sh\nexit 0\n"));
        let unsigned = view_from(handle_request(
            HostRequest::HostCapabilitiesGet,
            None,
            &BrowserService::new(),
            &identity,
            &unsigned_env,
        ));
        assert_eq!(runtime_of(&unsigned).persistent_browser_kind, PersistentBrowserKind::Unavailable);

        //    ...while a vendor-signed browser appearing is used for persistent sessions, and the
        //    verification made for the host as it was no longer holds.
        write_executable(vendor.parent().unwrap(), "Google Chrome", "#!/bin/sh\nexit 0\n");
        let vendor_view = get(&env);
        let runtime = runtime_of(&vendor_view);
        assert_eq!(runtime.state, BrowserRuntimeState::Ready);
        assert_eq!(runtime.persistent_browser_kind, PersistentBrowserKind::VendorSigned);
        assert_eq!(runtime.persistent_browser_label.as_deref(), Some("Google Chrome"));
        assert_eq!(vendor_view.verified_at_ms, None);
        assert!(board.verified_capabilities_get().is_none(), "member launches stop using it too");
        assert!(!runtime.disposable_verified);
        assert_eq!(agy_browser(&vendor_view).state, HarnessCapabilityState::Enabled);
    }

    #[cfg(unix)]
    #[test]
    fn interrupted_lighthouse_install_never_publishes_partial_dependencies() {
        let host = OfflineBrowserHost::new();
        let root = host.browser_root();
        write_stub_playwright_core(&root.join("runtime/node_modules/playwright-core"));
        write_fake_cft(&root.join("browsers"), "1259");
        let mut env = host.env(true);
        env.set("CF4_BROWSER_NODE", host.node("v22.11.0"));
        env.set(
            "CF4_BROWSER_NPM",
            write_executable(
                &host.path("tools"),
                "npm",
                r#"#!/bin/sh
set -eu
dir="$3/node_modules/lighthouse"
mkdir -p "$dir/core" "$3/node_modules/axe-core"
printf '{"version":"12.8.2"}\n' > "$dir/package.json"
printf 'import "axe-core";\n' > "$dir/core/index.js"
printf '%s' "$3" > "$CF4_BROWSER_ROOT/partial-prefix"
exec sleep 30
"#,
            ),
        );
        let engine = crate::browser::PlaywrightLibraryEngine::with_config(crate::browser::PlaywrightEngineConfig {
            provision_timeout_override: Some(Duration::from_secs(1)),
            ..Default::default()
        });
        let prefix = root.join("lighthouse");
        std::fs::create_dir(&prefix).unwrap();
        std::fs::write(prefix.join("previous"), "keep").unwrap();
        assert!(engine.provision_in_env(&env).unwrap().available);
        let status = engine.runtime_status_in_env(&env, false);
        assert_eq!(status.state, BrowserRuntimeState::Ready);
        assert!(status.can_auto_provision, "{status:?}");
        let detail = status.detail.unwrap();
        assert!(detail.contains("timed out") && detail.ends_with("Repair runtime tries again."), "{detail}");
        assert!(engine.discover(&env).lighthouse_module.is_none());
        assert!(prefix.join("previous").exists());
        assert!(!prefix.join("node_modules").exists());
        let staging = PathBuf::from(std::fs::read_to_string(root.join("partial-prefix")).unwrap());
        assert_eq!(staging.parent(), Some(root.as_path()));
        assert!(!staging.exists(), "staging left behind after timeout");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn verify_during_lighthouse_repair_preserves_the_last_valid_verification() {
        let host = OfflineBrowserHost::new();
        let started = host.path("npm-started");
        let release = host.path("npm-release");
        let mut env = host.env(true);
        env.set("CF4_BROWSER_NODE", host.node("v22.11.0"));
        env.set("CF4_BROWSER_NPM", host.npm(Some((&started, &release))));
        write_stub_playwright_core(&host.browser_root().join("runtime/node_modules/playwright-core"));
        write_fake_cft(&host.browser_root().join("browsers"), "1259");
        let board = host.board(&env, CapabilityMode::ConsensFlow, CapabilityMode::Native);
        let identity = mac_identity();
        let request = |req| view_from(handle_request(req, Some(&board), board.browser(), &identity, &env));
        let before = request(HostRequest::HostCapabilitiesVerify);
        assert!(runtime_of(&before).disposable_verified);
        let verified_at = before.verified_at_ms.unwrap();
        let epoch = board.verified_capabilities_epoch();
        let (during, after) = std::thread::scope(|scope| {
            let repair = scope.spawn(|| request(HostRequest::HostBrowserProvision));
            wait_for_npm_start(&started);
            let during = request(HostRequest::HostCapabilitiesVerify);
            std::fs::write(&release, "go").unwrap();
            (during, repair.join().unwrap())
        });
        assert_eq!(runtime_of(&during).state, BrowserRuntimeState::Provisioning);
        assert_eq!(after.verified_at_ms, Some(verified_at));
        assert_eq!(board.verified_capabilities_epoch(), epoch);
        assert_eq!(during.verified_at_ms, None);
        assert_eq!(runtime_of(&after).state, BrowserRuntimeState::Ready);
        assert!(!runtime_of(&after).can_auto_provision);
        assert!(runtime_of(&after).disposable_verified);
        assert_eq!(request(HostRequest::HostCapabilitiesGet).verified_at_ms, Some(verified_at));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn lighthouse_repair_keeps_ready_and_preserves_only_real_verification() {
        let host = OfflineBrowserHost::new();
        let mut env = host.env(true);
        env.set("CF4_BROWSER_NODE", host.node("v22.11.0"));
        let npm = write_executable(
            &host.path("tools"),
            "npm",
            "#!/bin/sh\necho 'offline https://private.invalid/secret' >&2\nexit 1\n",
        );
        env.set("CF4_BROWSER_NPM", npm);
        write_stub_playwright_core(&host.browser_root().join("runtime/node_modules/playwright-core"));
        write_fake_cft(&host.browser_root().join("browsers"), "1259");
        let board = host.board(&env, CapabilityMode::ConsensFlow, CapabilityMode::Native);
        let identity = mac_identity();
        let request = |req| view_from(handle_request(req, Some(&board), board.browser(), &identity, &env));

        let failed = request(HostRequest::HostBrowserProvision);
        assert!(!host.browser_root().join("adapter-starts").exists(), "Ready repair must skip the self-test");
        let runtime = runtime_of(&failed);
        assert_eq!(runtime.state, BrowserRuntimeState::Ready);
        assert!(runtime.can_auto_provision);
        let hint = runtime.detail.as_deref().unwrap();
        assert!(hint.starts_with("Lighthouse could not be installed: "), "{hint}");
        assert!(hint.ends_with("offline [redacted-url]. The browser works. Repair runtime tries again."), "{hint}");
        assert!(!hint.contains("private.invalid"));
        assert!(!runtime.disposable_verified);
        assert_eq!(failed.verified_at_ms, None);
        assert_eq!(row_of(&failed, "agy", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Enabled);
        assert_eq!(runtime_of(&request(HostRequest::HostCapabilitiesGet)), runtime);

        let verified = request(HostRequest::HostCapabilitiesVerify);
        assert!(runtime_of(&verified).disposable_verified);
        let failed_again = request(HostRequest::HostBrowserProvision);
        assert_eq!(failed_again.verified_at_ms, verified.verified_at_ms);
        assert!(runtime_of(&failed_again).disposable_verified);

        // Successful retry installs only Lighthouse, keeping the previous Verify result.
        host.npm(None);
        let repaired = request(HostRequest::HostBrowserProvision);
        let args = host.npm_args();
        assert_eq!(args.len(), 8);
        assert_eq!(args[7], "lighthouse@12.8.2");
        assert_eq!(std::fs::read_to_string(host.browser_root().join("adapter-starts")).unwrap(), "init\n");
        assert_eq!(repaired.verified_at_ms, verified.verified_at_ms);
        let runtime = runtime_of(&repaired);
        assert!(runtime.disposable_verified);
        assert_eq!(runtime.state, BrowserRuntimeState::Ready);
        assert!(!runtime.can_auto_provision);
        assert_eq!(runtime.detail, None);
        assert_eq!(runtime_of(&request(HostRequest::HostCapabilitiesGet)), runtime);

        // A later missing package shows the install hint again, without the old failure.
        std::fs::remove_file(host.browser_root().join("lighthouse/node_modules/lighthouse/core/index.js")).unwrap();
        let missing = request(HostRequest::HostCapabilitiesGet);
        assert_eq!(missing.verified_at_ms, verified.verified_at_ms);
        assert_eq!(
            runtime_of(&missing).detail.as_deref(),
            Some("Page checks with Lighthouse are not installed. Repair runtime adds them.")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn lighthouse_repair_refuses_a_prefix_linked_to_playwright() {
        let host = OfflineBrowserHost::new();
        let mut env = host.env(true);
        env.set("CF4_BROWSER_NODE", host.node("v22.11.0"));
        env.set("CF4_BROWSER_NPM", host.npm(None));
        let root = host.browser_root();
        write_stub_playwright_core(&root.join("runtime/node_modules/playwright-core"));
        write_fake_cft(&root.join("browsers"), "1259");
        let browser = BrowserService::new();
        let before = browser.runtime_fingerprint_in_env(&env);
        for (link, target) in [("lighthouse", "runtime"), ("lighthouse/node_modules", "runtime/node_modules")] {
            let link = root.join(link);
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(root.join(target), &link).unwrap();
            assert!(browser.provision_in_env(&env).unwrap().available);
            let status = browser.runtime_status_in_env(&env, false);
            assert_eq!(status.state, BrowserRuntimeState::Ready);
            assert!(status.detail.unwrap().contains("symlink"));
            assert!(!host.path("tools/npm-args.txt").exists());
            assert_eq!(browser.runtime_fingerprint_in_env(&env), before);
            std::fs::remove_file(link).unwrap();
        }
    }

    /// `m-5361`: provisioning never fakes success. It refuses plainly while Node.js 20+ or npm is
    /// missing (no terminal `npm install` hint, nothing installed, with or without a board), reports
    /// a failed install as failed, and either way drops any earlier verification.
    #[cfg(unix)]
    #[tokio::test]
    async fn browser_provision_never_fakes_success() {
        let host = OfflineBrowserHost::new();
        let mut env = host.env(false);
        env.set("CF4_BROWSER_NODE", host.node("v18.19.0"));
        let board = host.board(&env, CapabilityMode::ConsensFlow, CapabilityMode::Native);
        let identity = mac_identity();

        let _ = handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), board.browser(), &identity, &env);
        assert!(board.verified_capabilities_get().is_some());

        let old_node =
            handle_request(HostRequest::HostBrowserProvision, Some(&board), board.browser(), &identity, &env);
        let HostResponse::Error { code, message } = old_node else { panic!("expected a refusal, got {old_node:?}") };
        assert_eq!(code, "browser-prerequisite-missing");
        assert!(message.contains("v18.19.0") && message.contains("Node.js 20"), "{message}");
        assert!(!message.contains("npm install"), "{message}");
        assert!(board.verified_capabilities_get().is_none(), "a refused provisioning drops the verification");
        let after =
            view_from(handle_request(HostRequest::HostCapabilitiesGet, Some(&board), board.browser(), &identity, &env));
        assert_eq!(runtime_of(&after).state, BrowserRuntimeState::MissingNode, "a refusal is no failed install");

        env.set("CF4_BROWSER_NODE", host.node("v22.11.0"));
        let boardless_browser = BrowserService::new();
        for (board, browser) in [(Some(&board), board.browser().as_ref()), (None, &boardless_browser)] {
            let no_npm = handle_request(HostRequest::HostBrowserProvision, board, browser, &identity, &env);
            let HostResponse::Error { code, message } = no_npm else { panic!("expected a refusal, got {no_npm:?}") };
            assert_eq!(code, "browser-prerequisite-missing");
            assert!(message.contains("npm") && !message.contains("npm install"), "{message}");
        }
        assert!(!host.browser_root().join("runtime").exists(), "nothing is installed without the prerequisites");

        // A failing install step is reported as failed; Get then offers a repair from Host Settings.
        let failing_npm = write_executable(
            &host.path("tools"),
            "npm",
            "#!/bin/sh\necho 'simulated offline failure https://example.invalid/private' >&2\nexit 1\n",
        );
        env.set("CF4_BROWSER_NPM", failing_npm);
        let _ = handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), board.browser(), &identity, &env);
        let failed = handle_request(HostRequest::HostBrowserProvision, Some(&board), board.browser(), &identity, &env);
        let HostResponse::Error { code, message } = failed else { panic!("expected failure, got {failed:?}") };
        assert_eq!(code, "browser-provision-failed");
        assert!(message.ends_with("simulated offline failure [redacted-url]"), "{message}");
        assert!(!message.contains("example.invalid"), "{message}");
        assert!(board.verified_capabilities_get().is_none(), "a failed install drops the verification");
        let after =
            view_from(handle_request(HostRequest::HostCapabilitiesGet, Some(&board), board.browser(), &identity, &env));
        let runtime = runtime_of(&after);
        assert_eq!(runtime.state, BrowserRuntimeState::Failed, "{runtime:?}");
        assert_eq!(runtime.detail.as_deref(), Some(message.as_str()), "Get must preserve the redacted failure");
        assert!(runtime.can_auto_provision);
        let agy = row_of(&after, "agy", CapabilityKind::BrowserUse);
        assert_eq!(agy.reason, "engineMissing");
        assert!(agy.remediation.as_deref().unwrap().starts_with("Select Repair runtime"), "{agy:?}");
        assert_no_terminal_npm_install(&after);
    }

    /// `m-5361`: provisioning installs the pinned runtime and browser, then verifies the host with
    /// its disposable self-test and caches that for the host as it now is. While it runs, a second
    /// request is refused as busy and Get shows `Provisioning` without the stale verification.
    #[cfg(unix)]
    #[tokio::test]
    async fn browser_provision_installs_verifies_and_is_busy_while_running() {
        let host = OfflineBrowserHost::new();
        let started = host.path("npm-started");
        let release = host.path("npm-release");
        let mut env = host.env(true);
        env.set("CF4_BROWSER_NODE", host.node("v22.11.0"));
        env.set("CF4_BROWSER_NPM", host.npm(Some((&started, &release))));
        let board = host.board(&env, CapabilityMode::ConsensFlow, CapabilityMode::Native);
        let identity = mac_identity();
        let get = || {
            view_from(handle_request(HostRequest::HostCapabilitiesGet, Some(&board), board.browser(), &identity, &env))
        };

        assert_eq!(runtime_of(&get()).state, BrowserRuntimeState::MissingRuntime);
        let stale = view_from(handle_request(
            HostRequest::HostCapabilitiesVerify,
            Some(&board),
            board.browser(),
            &identity,
            &env,
        ));
        let stale_at = stale.verified_at_ms.unwrap();
        assert!(!runtime_of(&stale).disposable_verified);
        assert_eq!(row_of(&stale, "agy", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Unavailable);

        let installing = {
            let (board, identity, env) = (Arc::clone(&board), identity.clone(), env.clone());
            std::thread::spawn(move || {
                handle_request(HostRequest::HostBrowserProvision, Some(&board), board.browser(), &identity, &env)
            })
        };
        wait_for_npm_start(&started);

        let busy = handle_request(HostRequest::HostBrowserProvision, Some(&board), board.browser(), &identity, &env);
        assert!(matches!(busy, HostResponse::Error { ref code, .. } if code == "browser-provision-busy"), "{busy:?}");
        assert!(board.verified_capabilities_get().is_some(), "a busy refusal leaves the cache to the running install");
        let during = get();
        let runtime = runtime_of(&during);
        assert_eq!(runtime.state, BrowserRuntimeState::Provisioning, "{runtime:?}");
        assert!(!runtime.can_auto_provision);
        assert_eq!(during.verified_at_ms, None, "the verification made before the install no longer holds");

        std::fs::write(&release, "go\n").unwrap();
        let provisioned = view_from(installing.join().unwrap());
        let runtime = runtime_of(&provisioned);
        assert_eq!(runtime.state, BrowserRuntimeState::Ready, "{runtime:?}");
        assert!(runtime.disposable_verified);
        assert_eq!(runtime.installed_playwright_version.as_deref(), Some(crate::browser::PINNED_PLAYWRIGHT_VERSION));
        assert_eq!(runtime.installed_chromium_revision.as_deref(), Some("1259"));
        let provisioned_at = provisioned.verified_at_ms.unwrap();
        assert!(provisioned_at > stale_at);
        assert_eq!(row_of(&provisioned, "agy", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Working);
        let args = host.npm_args();
        assert_eq!(
            &args[..8],
            [
                "install".to_owned(),
                "--prefix".to_owned(),
                host.browser_root().join("runtime").display().to_string(),
                "--no-audit".to_owned(),
                "--no-fund".to_owned(),
                "--no-save".to_owned(),
                "--ignore-scripts".to_owned(),
                format!("playwright-core@{}", crate::browser::PINNED_PLAYWRIGHT_VERSION),
            ]
        );
        assert_eq!(args[15], "lighthouse@12.8.2");
        assert!(!runtime.can_auto_provision);
        assert_eq!(runtime.detail, None);

        // The verification was cached for the host as it is after the install.
        let after = get();
        assert_eq!(after.verified_at_ms, Some(provisioned_at));
        assert!(runtime_of(&after).disposable_verified);
        assert_eq!(row_of(&after, "agy", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Working);
    }

    /// r1 Blocker #6: a host without a board shares its one browser service across requests, as
    /// `server.rs` does, so while an install runs a second one is refused as busy and Get shows
    /// `Provisioning`.
    #[cfg(unix)]
    #[tokio::test]
    async fn boardless_host_shares_one_provisioning() {
        let host = OfflineBrowserHost::new();
        let started = host.path("npm-started");
        let release = host.path("npm-release");
        let mut env = host.env(true);
        env.set("CF4_BROWSER_NODE", host.node("v22.11.0"));
        env.set("CF4_BROWSER_NPM", host.npm(Some((&started, &release))));
        let browser = Arc::new(BrowserService::new());
        let identity = mac_identity();
        let request = |req: HostRequest| handle_request(req, None, &browser, &identity, &env);

        let installing = {
            let (browser, identity, env) = (Arc::clone(&browser), identity.clone(), env.clone());
            std::thread::spawn(move || {
                handle_request(HostRequest::HostBrowserProvision, None, &browser, &identity, &env)
            })
        };
        wait_for_npm_start(&started);

        let busy = request(HostRequest::HostBrowserProvision);
        assert!(matches!(busy, HostResponse::Error { ref code, .. } if code == "browser-provision-busy"), "{busy:?}");
        let during = view_from(request(HostRequest::HostCapabilitiesGet));
        assert_eq!(runtime_of(&during).state, BrowserRuntimeState::Provisioning);

        std::fs::write(&release, "go\n").unwrap();
        let provisioned = view_from(installing.join().unwrap());
        let runtime = runtime_of(&provisioned);
        assert_eq!(runtime.state, BrowserRuntimeState::Ready, "{runtime:?}");
        assert!(runtime.disposable_verified);
        let after = view_from(request(HostRequest::HostCapabilitiesGet));
        assert_eq!(runtime_of(&after).state, BrowserRuntimeState::Ready);
    }

    /// One point a [`PausableInstallEngine`] step stops at, once: `reached` tells the test the step
    /// is there, and the step goes on when the test passes `release`.
    #[cfg(unix)]
    struct Pause {
        reached: std::sync::Barrier,
        release: std::sync::Barrier,
    }

    #[cfg(unix)]
    impl Pause {
        /// Makes the next step that holds at `slot` stop there.
        fn arm(slot: &std::sync::Mutex<Option<Arc<Pause>>>) -> Arc<Pause> {
            let pause = Arc::new(Pause { reached: std::sync::Barrier::new(2), release: std::sync::Barrier::new(2) });
            *slot.lock().unwrap() = Some(Arc::clone(&pause));
            pause
        }

        fn hold(slot: &std::sync::Mutex<Option<Arc<Pause>>>) {
            let armed = slot.lock().unwrap().take();
            if let Some(pause) = armed {
                pause.reached.wait();
                pause.release.wait();
            }
        }
    }

    /// A browser engine whose disposable self-test and finished install can each stop once where
    /// the test says, to line requests up as a race would. Its install only marks it installed.
    #[cfg(unix)]
    #[derive(Default)]
    struct PausableInstallEngine {
        installed: std::sync::atomic::AtomicBool,
        provisioning: Arc<std::sync::atomic::AtomicBool>,
        /// Stops the next self-test after it has tested the runtime.
        self_test_pause: std::sync::Mutex<Option<Arc<Pause>>>,
        /// Stops the next finished install when it reads the runtime as installed, before its
        /// outcome is cached.
        installed_pause: std::sync::Mutex<Option<Arc<Pause>>>,
    }

    #[cfg(unix)]
    impl PausableInstallEngine {
        fn is_installed(&self) -> bool {
            self.installed.load(std::sync::atomic::Ordering::SeqCst)
        }

        /// The runtime's status, as the install lock's holder sees it when `settled`.
        fn status(&self, disposable_verified: bool, settled: bool) -> BrowserRuntimeStatusView {
            let state = if !settled && self.provisioning.load(std::sync::atomic::Ordering::SeqCst) {
                BrowserRuntimeState::Provisioning
            } else if self.is_installed() {
                BrowserRuntimeState::Ready
            } else {
                BrowserRuntimeState::MissingRuntime
            };
            BrowserRuntimeStatusView {
                state,
                can_auto_provision: state == BrowserRuntimeState::MissingRuntime,
                pinned_playwright_version: crate::browser::PINNED_PLAYWRIGHT_VERSION.to_owned(),
                installed_playwright_version: None,
                expected_chromium_revision: None,
                installed_chromium_revision: None,
                persistent_browser_kind: cf_proto::PersistentBrowserKind::Unavailable,
                persistent_browser_label: None,
                persistent_browser_notice: None,
                disposable_verified: disposable_verified && state == BrowserRuntimeState::Ready,
                manual_prerequisite: None,
                detail: None,
            }
        }
    }

    #[cfg(unix)]
    impl BrowserEngine for PausableInstallEngine {
        fn probe(&self) -> BrowserEngineProbe {
            let installed = self.is_installed();
            BrowserEngineProbe {
                available: installed,
                engine_name: "pausable-mock".to_owned(),
                browser_version: installed.then(|| "130.0.0".to_owned()),
                detail: (!installed).then(|| "the browser runtime is not installed".to_owned()),
            }
        }

        fn self_test_in_env(&self, _env: &Env) -> BrowserEngineProbe {
            let probe = self.probe();
            Pause::hold(&self.self_test_pause);
            probe
        }

        fn runtime_fingerprint_in_env(&self, _env: &Env) -> String {
            format!("installed={}", self.is_installed())
        }

        fn runtime_status_in_env(&self, _env: &Env, disposable_verified: bool) -> BrowserRuntimeStatusView {
            self.status(disposable_verified, false)
        }

        fn runtime_status_after_provision(
            &self,
            _env: &Env,
            disposable_verified: bool,
            guard: &ProvisionLockGuard,
        ) -> BrowserRuntimeStatusView {
            Pause::hold(&self.installed_pause);
            self.status(disposable_verified, guard.holds(&self.provisioning))
        }

        fn acquire_provision_lock(&self) -> Result<ProvisionLockGuard, BrowserProvisionError> {
            use std::sync::atomic::Ordering::SeqCst;
            self.provisioning
                .compare_exchange(false, true, SeqCst, SeqCst)
                .map_err(|_| BrowserProvisionError::Busy("an install is running".to_owned()))?;
            Ok(ProvisionLockGuard::new(Arc::clone(&self.provisioning)))
        }

        fn provision_in_env_locked(
            &self,
            _env: &Env,
            _guard: &ProvisionLockGuard,
        ) -> Result<BrowserEngineProbe, BrowserProvisionError> {
            self.installed.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(self.probe())
        }

        fn start(&self, _launch: BrowserLaunchRequest) -> Result<Box<dyn OwnedBrowserSession>, BrowserEngineError> {
            Err(BrowserEngineError::Unsupported("mock only".to_owned()))
        }
    }

    /// r1 Blocker #6: a Verify begun before an install but finished after it never replaces the
    /// install's verification, and answers with the host as that verification shows it.
    #[cfg(unix)]
    #[tokio::test]
    async fn slow_verify_never_replaces_a_later_provisioning() {
        let host = OfflineBrowserHost::new();
        let env = host.env(false);
        let engine = Arc::new(PausableInstallEngine::default());
        let browser = Arc::new(BrowserService::with_engine(Arc::clone(&engine) as Arc<dyn BrowserEngine>));
        let board = host.board_with(&env, CapabilityMode::ConsensFlow, CapabilityMode::Native, browser);
        let identity = mac_identity();
        let request = |req: HostRequest| handle_request(req, Some(&board), board.browser(), &identity, &env);

        // The Verify self-tests the runtime before it is installed, then stops.
        let self_test = Pause::arm(&engine.self_test_pause);
        let slow_verify = {
            let (board, identity, env) = (Arc::clone(&board), identity.clone(), env.clone());
            std::thread::spawn(move || {
                handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), board.browser(), &identity, &env)
            })
        };
        self_test.reached.wait();

        let provisioned = view_from(request(HostRequest::HostBrowserProvision));
        let provisioned_at = provisioned.verified_at_ms.unwrap();
        assert!(runtime_of(&provisioned).disposable_verified);
        assert_eq!(row_of(&provisioned, "agy", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Working);

        self_test.release.wait();
        let late = view_from(slow_verify.join().unwrap());
        assert_eq!(late.verified_at_ms, Some(provisioned_at), "the late Verify answers with the cached one");
        assert!(runtime_of(&late).disposable_verified);
        let cached = board.verified_capabilities_get().unwrap();
        assert!(cached.browser_self_test.is_some_and(|probe| probe.available), "the install's self-test stays cached");

        let after = view_from(request(HostRequest::HostCapabilitiesGet));
        assert_eq!(after.verified_at_ms, Some(provisioned_at));
        let runtime = runtime_of(&after);
        assert_eq!(runtime.state, BrowserRuntimeState::Ready, "{runtime:?}");
        assert!(runtime.disposable_verified);
        assert_eq!(row_of(&after, "agy", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Working);
    }

    /// r1 Blocker #6: an install holds the provisioning lock until its outcome is cached, so until
    /// then a second install is refused as busy and Get shows `Provisioning`; the verification it
    /// caches is the one it answered with, made for the host as Get sees it afterwards.
    #[cfg(unix)]
    #[tokio::test]
    async fn provisioning_stays_busy_until_its_verification_is_cached() {
        let host = OfflineBrowserHost::new();
        let env = host.env(false);
        let engine = Arc::new(PausableInstallEngine::default());
        let browser = Arc::new(BrowserService::with_engine(Arc::clone(&engine) as Arc<dyn BrowserEngine>));
        let board = host.board_with(&env, CapabilityMode::ConsensFlow, CapabilityMode::Native, browser);
        let identity = mac_identity();
        let request = |req: HostRequest| handle_request(req, Some(&board), board.browser(), &identity, &env);

        // The install finishes, then stops before its outcome is cached.
        let installed = Pause::arm(&engine.installed_pause);
        let installing = {
            let (board, identity, env) = (Arc::clone(&board), identity.clone(), env.clone());
            std::thread::spawn(move || {
                handle_request(HostRequest::HostBrowserProvision, Some(&board), board.browser(), &identity, &env)
            })
        };
        installed.reached.wait();

        let busy = request(HostRequest::HostBrowserProvision);
        assert!(matches!(busy, HostResponse::Error { ref code, .. } if code == "browser-provision-busy"), "{busy:?}");
        assert!(board.verified_capabilities_get().is_none(), "nothing is cached yet");
        let during = view_from(request(HostRequest::HostCapabilitiesGet));
        assert_eq!(runtime_of(&during).state, BrowserRuntimeState::Provisioning);
        assert_eq!(during.verified_at_ms, None);

        installed.release.wait();
        let provisioned = view_from(installing.join().unwrap());
        let provisioned_at = provisioned.verified_at_ms.unwrap();
        let runtime = runtime_of(&provisioned);
        assert_eq!(runtime.state, BrowserRuntimeState::Ready, "{runtime:?}");
        assert!(runtime.disposable_verified);

        let after = view_from(request(HostRequest::HostCapabilitiesGet));
        assert_eq!(after.verified_at_ms, Some(provisioned_at), "Get reuses the install's verification");
        assert_eq!(runtime_of(&after), runtime_of(&provisioned));
        assert_eq!(row_of(&after, "agy", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Working);
    }

    /// `m-5416`: a Get that runs after an install has cached its verification, but before the install
    /// releases its lock, sees `Provisioning` and shows no verification, yet leaves the install's
    /// verification cached; once the lock is released, Get shows it.
    ///
    /// No step of an install stops in that window, so the test holds the lock itself and runs the
    /// install's locked part under it, as `provision` does.
    #[cfg(unix)]
    #[tokio::test]
    async fn concurrent_get_after_provision_cache_write_before_lock_drop_keeps_fresh_cache() {
        let host = OfflineBrowserHost::new();
        let env = host.env(false);
        let engine: Arc<dyn BrowserEngine> = Arc::new(PausableInstallEngine::default());
        let browser = Arc::new(BrowserService::with_engine(engine));
        let board = host.board_with(&env, CapabilityMode::ConsensFlow, CapabilityMode::Native, browser);
        let identity = mac_identity();
        let request = |req: HostRequest| handle_request(req, Some(&board), board.browser(), &identity, &env);
        let cached_at = || board.verified_capabilities_get().map(|cache| cache.verified_at_ms);

        let guard = board.browser().acquire_provision_lock().unwrap();
        let provisioned =
            view_from(provision_locked(Some(&board), board.browser(), Some(board.desktop()), &identity, &env, &guard));
        let provisioned_at = provisioned.verified_at_ms.unwrap();
        assert_eq!(cached_at(), Some(provisioned_at), "the install has cached its verification");

        let during = view_from(request(HostRequest::HostCapabilitiesGet));
        let runtime = runtime_of(&during);
        assert_eq!(runtime.state, BrowserRuntimeState::Provisioning, "{runtime:?}");
        assert_eq!(during.verified_at_ms, None);
        assert_eq!(cached_at(), Some(provisioned_at), "a Get during the install leaves its verification cached");
        let busy = request(HostRequest::HostBrowserProvision);
        assert!(matches!(busy, HostResponse::Error { ref code, .. } if code == "browser-provision-busy"), "{busy:?}");

        drop(guard);
        let after = view_from(request(HostRequest::HostCapabilitiesGet));
        assert_eq!(after.verified_at_ms, Some(provisioned_at), "Get shows the install's verification");
        let runtime = runtime_of(&after);
        assert_eq!(runtime.state, BrowserRuntimeState::Ready, "{runtime:?}");
        assert!(runtime.disposable_verified);
        assert_eq!(row_of(&after, "agy", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Working);
    }

    /// `m-5376` (Windows x64 over OpenSSH): a Session 0 host is headless, keeps signed-in browsing
    /// and Computer Use off without pointing anywhere else, and still installs, verifies, and uses
    /// disposable Browser Use.
    #[cfg(unix)]
    #[tokio::test]
    async fn windows_session0_keeps_disposable_browser_use_and_provisioning() {
        let host = OfflineBrowserHost::new();
        let mut env = host.env(true);
        env.set("CF4_BROWSER_NODE", host.node("v22.11.0"));
        env.set("CF4_BROWSER_NPM", host.npm(None));
        let board = host.board(&env, CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow);
        let identity = HostIdentity {
            os: "windows".into(),
            arch: "x86_64".into(),
            hostname: "zeewin2".into(),
            home_dir: r"C:\Users\dev".into(),
            path_sep: r"\".into(),
            ..mac_identity()
        };
        let assert_session0 = |view: &HostCapabilitiesView| {
            assert!(view.is_headless);
            assert!(!view.auth_browser_supported, "no signed-in browser without a desktop session");
            let computer = row_of(view, "agy", CapabilityKind::ComputerUse);
            assert_eq!((computer.state, computer.reason.as_str()), (HarnessCapabilityState::Unsupported, "session0"));
        };

        let probe = BrowserService::new().probe_in_env(&env);
        assert!(matches!(
            engine_readiness("windows", &env, &probe, false).computer,
            CapabilityEngineState::UnsupportedMachine { reason: "session0", .. }
        ));
        assert_session0(&view_from(handle_request(
            HostRequest::HostCapabilitiesGet,
            Some(&board),
            board.browser(),
            &identity,
            &env,
        )));

        let provisioned = view_from(handle_request(
            HostRequest::HostBrowserProvision,
            Some(&board),
            board.browser(),
            &identity,
            &env,
        ));
        assert_session0(&provisioned);
        let runtime = runtime_of(&provisioned);
        assert_eq!(runtime.state, BrowserRuntimeState::Ready, "{runtime:?}");
        assert!(runtime.disposable_verified);
        assert_eq!(row_of(&provisioned, "agy", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Working);

        // A Services session is Session 0 too; Verify's disposable self-test still passes there.
        env.set("SESSIONNAME", "Services");
        let verified = view_from(handle_request(
            HostRequest::HostCapabilitiesVerify,
            Some(&board),
            board.browser(),
            &identity,
            &env,
        ));
        assert_session0(&verified);
        assert!(runtime_of(&verified).disposable_verified);
        assert_eq!(row_of(&verified, "agy", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Working);
    }

    #[test]
    fn computer_engine_state_maps_every_session_permission_and_engine_readiness_case() {
        let base = |session_class: &str| cf_proto::DesktopReadinessView {
            session_class: session_class.to_owned(),
            engine_available: true,
            engine_name: "agent-desktop".to_owned(),
            engine_version: None,
            semantic_supported: true,
            image_supported: false,
            input_supported: true,
            availability: None,
            accessibility_granted: Some(true),
            screen_recording_granted: Some(false),
            responsible_app: Some("ConsensFlow".to_owned()),
            evidence_level: "os-preflight".to_owned(),
            relaunch_required: false,
            reason: None,
            remediation: None,
        };

        assert!(matches!(
            computer_engine_state(&base("macos-headless")),
            CapabilityEngineState::UnsupportedMachine { reason: "noDisplay", .. }
        ));
        assert!(matches!(
            computer_engine_state(&base("linux-headless")),
            CapabilityEngineState::UnsupportedMachine { reason: "noDisplay", .. }
        ));
        for win_blocked in ["windows-session-0", "windows-disconnected", "windows-locked"] {
            assert!(
                matches!(
                    computer_engine_state(&base(win_blocked)),
                    CapabilityEngineState::UnsupportedMachine { reason: "session0", .. }
                ),
                "expected session0 UnsupportedMachine for {win_blocked}"
            );
        }

        // Engine missing -> EngineMissing.
        let missing = cf_proto::DesktopReadinessView {
            engine_available: false,
            engine_name: "none".to_owned(),
            semantic_supported: false,
            input_supported: false,
            ..base("macos-aqua")
        };
        assert!(matches!(computer_engine_state(&missing), CapabilityEngineState::EngineMissing { .. }));

        // Engine installed + AX denied -> PermissionMissing with remediation.
        let ax_denied = cf_proto::DesktopReadinessView {
            semantic_supported: false,
            input_supported: false,
            accessibility_granted: Some(false),
            reason: Some("AX denied".to_owned()),
            remediation: Some("Grant AX in System Settings".to_owned()),
            ..base("macos-aqua")
        };
        assert_eq!(
            computer_engine_state(&ax_denied),
            CapabilityEngineState::PermissionMissing {
                detail: "AX denied".to_owned(),
                remediation: Some("Grant AX in System Settings".to_owned()),
            }
        );

        // Engine installed + AX granted + optional Screen Recording missing -> Ready!
        assert_eq!(computer_engine_state(&base("macos-aqua")), CapabilityEngineState::Ready);
        assert!(matches!(
            computer_engine_state(&base("macos-locked")),
            CapabilityEngineState::UnsupportedMachine { reason: "noDisplay", .. }
        ));
        assert_eq!(desktop_session_kind_for_class("macos-locked"), DesktopSessionKind::Locked);
        assert_eq!(desktop_session_kind_for_class("windows-locked"), DesktopSessionKind::Locked);
        assert_eq!(desktop_session_kind_for_class("windows-disconnected"), DesktopSessionKind::Locked);
        assert_eq!(desktop_session_kind_for_class("linux-wayland"), DesktopSessionKind::Interactive);
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn computer_use_verify_runs_reviewed_self_test_rejects_inert_and_invalidates_on_binary_replace() {
        use std::sync::Mutex;

        use crate::desktop::agent_desktop::{write_reviewed_manifest, AgentDesktopConfig, AgentDesktopEngine};
        use crate::desktop::preflight::PreflightOverride;
        use crate::desktop::{Desktop, DesktopService, ProbeContext};

        struct SwitchableDesktop {
            inner: Mutex<Arc<AgentDesktopEngine>>,
        }
        impl Desktop for SwitchableDesktop {
            fn probe(
                &self,
                cx: ProbeContext,
            ) -> crate::desktop::BoxFuture<'_, Result<cf_proto::DesktopReadinessView, crate::desktop::DesktopEngineError>>
            {
                let engine = Arc::clone(&self.inner.lock().unwrap());
                Box::pin(async move { engine.probe(cx).await })
            }
            fn self_test(
                &self,
                cx: ProbeContext,
            ) -> crate::desktop::BoxFuture<'_, Result<cf_proto::DesktopReadinessView, crate::desktop::DesktopEngineError>>
            {
                let engine = Arc::clone(&self.inner.lock().unwrap());
                Box::pin(async move { engine.self_test(cx).await })
            }
            fn runtime_fingerprint(&self, env: &Env) -> String {
                self.inner.lock().unwrap().runtime_fingerprint_in_env(env)
            }
            fn execute(
                &self,
                _cx: crate::desktop::ActionContext,
                _op: cf_proto::DesktopOp,
            ) -> crate::desktop::BoxFuture<'_, Result<cf_proto::DesktopReply, crate::desktop::DesktopEngineError>>
            {
                Box::pin(async move { Err(crate::desktop::DesktopEngineError::unsupported("unused in probe test")) })
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let bin = tmp.path().join("bin");
        let runtime_dir = tmp.path().join("runtime");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&runtime_dir).unwrap();

        let claude_init_resp =
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"cf4-init","response":{}}}"#;
        let claude_mcp_resp = r#"{"type":"control_response","response":{"subtype":"success","request_id":"cf4-mcp","response":{"mcpServers":[{"name":"cf-board","status":"connected"}]}}}"#;
        write_executable(
            &bin,
            "claude",
            &format!(
                r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"cf4-init"'*) printf '%s\n' '{claude_init_resp}' ;;
    *'"cf4-mcp"'*) printf '%s\n' '{claude_mcp_resp}'; exit 0 ;;
  esac
done
"#
            ),
        );
        write_executable(&bin, "codex", "#!/bin/sh\nprintf '[{\"name\":\"cf-board\",\"enabled\":true}]\\n'\n");
        for name in ["pi", "devin", "muse", "agy", "grok"] {
            write_executable(&bin, name, "#!/bin/sh\nexit 0\n");
        }

        // (a) Install an INERT/dummy executable (`echo ok; exit 0`) even WITH a valid manifest!
        let ad_invoked = tmp.path().join("ad-invoked.log");
        let ad_bin = write_executable(
            &runtime_dir,
            "agent-desktop",
            &format!("#!/bin/sh\necho \"$*\" >> '{}'\necho ok\nexit 0\n", ad_invoked.display()),
        );
        write_reviewed_manifest(&ad_bin);

        let env = Env::from_pairs([
            ("HOME", home.to_string_lossy().as_ref()),
            ("PATH", format!("{}:/usr/bin:/bin", bin.display()).as_str()),
            ("TERM_PROGRAM", "iTerm.app"),
        ]);

        let adapter = Arc::new(SwitchableDesktop {
            inner: Mutex::new(Arc::new(AgentDesktopEngine::with_config(AgentDesktopConfig {
                binary_override: Some(ad_bin.clone()),
                preflight_override: Some(PreflightOverride::ready_for("macos")),
                ..AgentDesktopConfig::default()
            }))),
        });
        let desktop = Arc::new(DesktopService::with_adapter(Arc::clone(&adapter) as Arc<dyn Desktop>));

        let ledger = cf_ledger::Ledger::open(&tmp.path().join("board.sqlite3")).unwrap();
        let cfg = crate::BoardConfig {
            ledger_path: tmp.path().join("board.sqlite3"),
            launches_root: tmp.path().join("launches"),
            cf4: "/usr/bin/true".into(),
            env: env.clone(),
            harnesses: cf_harness::all(),
            leftovers: crate::Leftovers::default(),
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };
        let board = BoardRuntime::open_with_services(
            ledger,
            Arc::new(SystemClock),
            cfg,
            &tmp.path().join("host.sock"),
            Arc::new(crate::PaneRegistry::new()),
            Arc::new(BrowserService::with_engine(Arc::new(ReadyMockBrowserEngine))),
            Arc::clone(&desktop),
            tokio::runtime::Handle::current(),
        )
        .unwrap();
        board
            .host_capabilities_set(Some(CapabilityMode::ConsensFlow), Some(CapabilityMode::ConsensFlow), None)
            .unwrap();
        let identity = mac_identity();

        // 1. Static HostCapabilitiesGet NEVER executes `agent-desktop` and NEVER reaches `Working`!
        let pre = view_from(handle_request_with_desktop(
            HostRequest::HostCapabilitiesGet,
            Some(&board),
            board.browser(),
            Some(desktop.as_ref()),
            &identity,
            &env,
        ));
        assert_eq!(pre.verified_at_ms, None);
        assert!(!ad_invoked.exists(), "HostCapabilitiesGet must NEVER execute agent-desktop!");
        assert!(pre.computer_runtime.as_ref().is_some_and(|r| r.engine_available && r.semantic_supported));
        assert_eq!(row_of(&pre, "claude", CapabilityKind::ComputerUse).state, HarnessCapabilityState::Enabled);
        assert_eq!(
            row_of(&pre, "claude", CapabilityKind::ComputerUse).effective_integration,
            HarnessEffectiveIntegration::ConsensFlow
        );

        // 2. HostCapabilitiesVerify against an inert `echo ok` / `exit 0` script MUST FAIL self-test
        //    and NEVER reach `Working`!
        let inert_verify = view_from(handle_request_with_desktop(
            HostRequest::HostCapabilitiesVerify,
            Some(&board),
            board.browser(),
            Some(desktop.as_ref()),
            &identity,
            &env,
        ));
        assert!(!board.verified_capabilities_get().unwrap().computer_self_test_passed);
        assert_ne!(
            row_of(&inert_verify, "claude", CapabilityKind::ComputerUse).state,
            HarnessCapabilityState::Working,
            "inert echo ok script MUST NEVER reach Working!"
        );
        assert_ne!(
            row_of(&inert_verify, "codex", CapabilityKind::ComputerUse).state,
            HarnessCapabilityState::Working,
            "inert echo ok script MUST NEVER reach Working!"
        );
        let invoked_args = std::fs::read_to_string(&ad_invoked).unwrap();
        assert_eq!(invoked_args.trim(), "version", "Verify must run manifest-verified `version`: {invoked_args}");

        // 3. Install a verified reviewed mock helper passing `agent-desktop version` -> Verify
        //    records `computer_self_test_passed == true` and reaches `Working`!
        let _ = std::fs::remove_file(&ad_invoked);
        write_executable(
            &runtime_dir,
            "agent-desktop",
            &format!(
                r#"#!/bin/sh
echo "$*" >> '{log}'
if [ "$1" = "version" ] && [ "$DO_NOT_TRACK" = "1" ]; then
  printf '{{"version":"2.7","ok":true,"command":"version","data":{{"os":"{os}","target":"{arch}","version":"1.4.1"}}}}\n'
  exit 0
fi
exit 1
"#,
                log = ad_invoked.display(),
                os = identity.os,
                arch = identity.arch,
            ),
        );
        write_reviewed_manifest(&ad_bin);

        let verified = view_from(handle_request_with_desktop(
            HostRequest::HostCapabilitiesVerify,
            Some(&board),
            board.browser(),
            Some(desktop.as_ref()),
            &identity,
            &env,
        ));
        assert!(verified.verified_at_ms.is_some());
        assert!(board.verified_capabilities_get().unwrap().computer_self_test_passed);
        assert_eq!(row_of(&verified, "claude", CapabilityKind::ComputerUse).state, HarnessCapabilityState::Working);
        assert_eq!(row_of(&verified, "codex", CapabilityKind::ComputerUse).state, HarnessCapabilityState::Working);

        // Subsequent HostCapabilitiesGet preserves cached `Working` without re-running self-test!
        let calls_after_verify = std::fs::read_to_string(&ad_invoked).unwrap().lines().count();
        let cached_get = view_from(handle_request_with_desktop(
            HostRequest::HostCapabilitiesGet,
            Some(&board),
            board.browser(),
            Some(desktop.as_ref()),
            &identity,
            &env,
        ));
        assert!(cached_get.verified_at_ms.is_some());
        assert_eq!(row_of(&cached_get, "claude", CapabilityKind::ComputerUse).state, HarnessCapabilityState::Working);
        assert_eq!(
            std::fs::read_to_string(&ad_invoked).unwrap().lines().count(),
            calls_after_verify,
            "cached HostCapabilitiesGet must not re-execute self-test"
        );

        // 4. Replacing the helper binary (even WITH a freshly updated valid manifest!) changes
        //    helper binary SHA-256 + manifest digest in `combined_fingerprint` -> IMMEDIATELY
        //    invalidates cached `Working` state!
        write_executable(
            &runtime_dir,
            "agent-desktop",
            &format!(
                r#"#!/bin/sh
# replaced helper binary v2
echo "$*" >> '{log}'
if [ "$1" = "version" ] && [ "$DO_NOT_TRACK" = "1" ]; then
  printf '{{"version":"2.7","ok":true,"command":"version","data":{{"os":"{os}","target":"{arch}","version":"1.4.2"}}}}\n'
  exit 0
fi
exit 1
"#,
                log = ad_invoked.display(),
                os = identity.os,
                arch = identity.arch,
            ),
        );
        write_reviewed_manifest(&ad_bin);

        let after_replace = view_from(handle_request_with_desktop(
            HostRequest::HostCapabilitiesGet,
            Some(&board),
            board.browser(),
            Some(desktop.as_ref()),
            &identity,
            &env,
        ));
        assert_eq!(
            after_replace.verified_at_ms, None,
            "replacing helper binary MUST immediately invalidate cached Verify state!"
        );
        assert_eq!(
            row_of(&after_replace, "claude", CapabilityKind::ComputerUse).state,
            HarnessCapabilityState::Enabled,
            "replaced binary must drop from Working back to Enabled until re-verified"
        );

        // A changed binary can still have a matching digest. A new upstream release has
        // not passed our review and cannot inherit the prior binary's verification.
        let verify = || {
            view_from(handle_request_with_desktop(
                HostRequest::HostCapabilitiesVerify,
                Some(&board),
                board.browser(),
                Some(desktop.as_ref()),
                &identity,
                &env,
            ))
        };
        let unreviewed = verify();
        assert_eq!(
            row_of(&unreviewed, "claude", CapabilityKind::ComputerUse).state,
            HarnessCapabilityState::Unverified
        );
        assert!(!board.verified_capabilities_get().unwrap().computer_self_test_passed);

        // A rebuilt, pinned helper also has to agree with the feature set sealed at packaging.
        let helper = std::fs::read_to_string(&ad_bin).unwrap().replace("1.4.2", "1.4.1");
        let features = serde_json::json!(["safe-find-stdin", "target-verify", "contained-screenshot", "guarded-input"]);
        let report = |revision| {
            helper.replace(
                r#""version":"1.4.1""#,
                &format!(r#""version":"1.4.1","cf4PatchRevision":{revision},"cf4Features":{features}"#),
            )
        };
        // A matching manifest cannot attest the older release-guard behavior.
        for revision in [2, 3, 4] {
            write_executable(&runtime_dir, "agent-desktop", &report(revision));
            let old_path = write_reviewed_manifest(&ad_bin);
            let mut old: serde_json::Value = serde_json::from_slice(&std::fs::read(&old_path).unwrap()).unwrap();
            old["cf4PatchRevision"] = serde_json::json!(revision);
            old["features"] = features.clone();
            std::fs::write(old_path, serde_json::to_vec(&old).unwrap()).unwrap();
            // An explicitly stale revision fails discovery before the version probe.
            let stale = verify();
            assert_eq!(
                row_of(&stale, "claude", CapabilityKind::ComputerUse).state,
                HarnessCapabilityState::Unavailable
            );
            assert!(!stale.computer_runtime.as_ref().unwrap().engine_available);
            assert!(!board.verified_capabilities_get().unwrap().computer_self_test_passed);
        }
        let rebuilt = report(5);
        write_executable(&runtime_dir, "agent-desktop", &rebuilt);
        let manifest_path = write_reviewed_manifest(&ad_bin);
        let mismatch = verify();
        assert_eq!(row_of(&mismatch, "claude", CapabilityKind::ComputerUse).state, HarnessCapabilityState::Unverified);
        let mut manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
        manifest["cf4PatchRevision"] = serde_json::json!(5);
        manifest["features"] = features;
        std::fs::write(manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let re_verified = verify();
        assert!(re_verified
            .computer_runtime
            .as_ref()
            .and_then(|runtime| runtime.availability.as_ref())
            .is_some_and(|available| available.rooted && available.supports_op(cf_proto::DesktopOpKind::Find)));
        assert_eq!(row_of(&re_verified, "claude", CapabilityKind::ComputerUse).state, HarnessCapabilityState::Working);

        let mut denied_ov = PreflightOverride::ready_for("macos");
        denied_ov.accessibility_granted = Some(Some(false));
        *adapter.inner.lock().unwrap() = Arc::new(AgentDesktopEngine::with_config(AgentDesktopConfig {
            binary_override: Some(ad_bin.clone()),
            preflight_override: Some(denied_ov),
            ..AgentDesktopConfig::default()
        }));
        let after_ax_revoked = view_from(handle_request_with_desktop(
            HostRequest::HostCapabilitiesGet,
            Some(&board),
            board.browser(),
            Some(desktop.as_ref()),
            &identity,
            &env,
        ));
        assert_eq!(after_ax_revoked.verified_at_ms, None, "permission change must invalidate Verify cache");
        let cu_denied = row_of(&after_ax_revoked, "claude", CapabilityKind::ComputerUse);
        assert_eq!(cu_denied.state, HarnessCapabilityState::Unavailable);
        assert_eq!(cu_denied.reason, "permissionMissing");

        // 5. Locking a macOS session (`macos-locked`) reports Unsupported + `is_headless = true` with honest remediation!
        let mut mac_locked_ov = PreflightOverride::ready_for("macos");
        mac_locked_ov.session_class = Some("macos-locked".to_owned());
        mac_locked_ov.reason = Some(Some("macOS desktop screen is locked.".to_owned()));
        mac_locked_ov.remediation = Some(Some("Unlock the macOS desktop before using Computer Use.".to_owned()));
        *adapter.inner.lock().unwrap() = Arc::new(AgentDesktopEngine::with_config(AgentDesktopConfig {
            binary_override: Some(ad_bin.clone()),
            preflight_override: Some(mac_locked_ov),
            ..AgentDesktopConfig::default()
        }));
        let mac_locked_view = view_from(handle_request_with_desktop(
            HostRequest::HostCapabilitiesGet,
            Some(&board),
            board.browser(),
            Some(desktop.as_ref()),
            &identity,
            &env,
        ));
        assert!(mac_locked_view.is_headless, "macos-locked must mark view.is_headless = true");
        let cu_mac_locked = row_of(&mac_locked_view, "claude", CapabilityKind::ComputerUse);
        assert_eq!(cu_mac_locked.state, HarnessCapabilityState::Unsupported);
        assert!(
            cu_mac_locked.remediation.as_deref().unwrap_or("").contains("Unlock the macOS desktop"),
            "macos-locked must preserve honest remediation: {cu_mac_locked:?}"
        );

        // 6. Locking a Windows session reports Unsupported / session0 with honest remediation and is_headless=true.
        let mut locked_ov = PreflightOverride::ready_for("windows");
        locked_ov.session_class = Some("windows-locked".to_owned());
        locked_ov.reason = Some(Some("Windows input desktop is 'Winlogon'.".to_owned()));
        locked_ov.remediation = Some(Some("Unlock the Windows desktop.".to_owned()));
        *adapter.inner.lock().unwrap() = Arc::new(AgentDesktopEngine::with_config(AgentDesktopConfig {
            binary_override: Some(ad_bin),
            preflight_override: Some(locked_ov),
            ..AgentDesktopConfig::default()
        }));
        let win_id = HostIdentity { os: "windows".into(), arch: "x86_64".into(), ..mac_identity() };
        let locked_view = view_from(handle_request_with_desktop(
            HostRequest::HostCapabilitiesGet,
            Some(&board),
            board.browser(),
            Some(desktop.as_ref()),
            &win_id,
            &env,
        ));
        assert!(locked_view.is_headless, "windows-locked must mark view.is_headless = true");
        let cu_locked = row_of(&locked_view, "agy", CapabilityKind::ComputerUse);
        assert_eq!(cu_locked.state, HarnessCapabilityState::Unsupported);
        assert_eq!(cu_locked.reason, "session0");
        assert!(
            cu_locked.remediation.as_deref().unwrap_or("").contains("Unlock the Windows desktop"),
            "locked desktop must preserve honest remediation note: {cu_locked:?}"
        );
    }

    /// Windows interactive processes launched from Explorer / Tauri / interactive Scheduled Tasks
    /// often lack `SESSIONNAME`. When real `os-preflight` confirms `windows-interactive`, both the
    /// Settings view (`is_headless` / `auth_browser_supported`) and member launches
    /// (`launch_engine_and_desktop`) MUST treat the desktop as interactive instead of falling back
    /// to `Session0` and silently stripping Computer Use from member terminals.
    #[test]
    fn windows_os_preflight_interactive_without_sessionname_enables_launch_and_view() {
        use crate::desktop::agent_desktop::{AgentDesktopConfig, AgentDesktopEngine};
        use crate::desktop::preflight::PreflightOverride;

        let tmp = tempfile::tempdir().unwrap();
        let ad_bin = tmp.path().join("agent-desktop");
        std::fs::write(&ad_bin, b"#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&ad_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let manifest = ad_bin.with_file_name("agent-desktop.manifest.json");
        let digest = {
            use sha2::{Digest as _, Sha256};
            let mut h = Sha256::new();
            h.update(std::fs::read(&ad_bin).unwrap());
            format!("{:x}", h.finalize())
        };
        std::fs::write(
            &manifest,
            serde_json::json!({
                "schemaVersion": 1,
                "cf4Reviewed": true,
                "macLegacySweepRemoved": true,
                "cf4PatchRevision": 5,
                "features": ["safe-find-stdin", "target-verify", "contained-screenshot", "guarded-input"],
                "sha256": digest,
            })
            .to_string(),
        )
        .unwrap();

        let env = Env::from_pairs([("USERPROFILE", tmp.path().to_string_lossy().as_ref())]);
        assert!(is_headless("windows", &env), "raw env heuristic without SESSIONNAME stays conservative");

        let preflight = PreflightOverride {
            session_class: Some("windows-interactive".to_owned()),
            accessibility_granted: Some(None),
            screen_recording_granted: Some(None),
            responsible_app: Some(Some("cf-host.exe".to_owned())),
            evidence_level: Some("os-preflight".to_owned()),
            relaunch_required: Some(false),
            reason: Some(None),
            remediation: Some(None),
        };
        let desktop = crate::desktop::DesktopService::with_adapter(Arc::new(AgentDesktopEngine::with_config(
            AgentDesktopConfig {
                binary_override: Some(ad_bin),
                preflight_override: Some(preflight),
                ..AgentDesktopConfig::default()
            },
        )));
        let browser = BrowserService::new();
        let browser_probe = browser.probe_in_env(&env);
        let (engine, desktop_kind) = launch_engine_and_desktop("windows", &env, &desktop, &browser_probe, false);
        assert_eq!(desktop_kind, DesktopSessionKind::Interactive);
        assert_eq!(engine.computer, CapabilityEngineState::Ready);

        let win_id = HostIdentity {
            os: "windows".into(),
            arch: "x86_64".into(),
            hostname: "zeewin2".into(),
            home_dir: tmp.path().to_string_lossy().into_owned(),
            path_sep: r"\".into(),
            ..mac_identity()
        };
        let snapshot = collect_host_scan(None, &browser, Some(&desktop), &win_id, &env, None);
        let view = view_of(
            HostCapabilitiesSettings {
                browser_use: CapabilityMode::ConsensFlow,
                computer_use: CapabilityMode::ConsensFlow,
                revision: 1,
            },
            &win_id,
            &env,
            &snapshot,
            None,
            &[],
        );
        assert!(!view.is_headless, "os-preflight windows-interactive must not report headless");
        assert!(view.auth_browser_supported, "os-preflight windows-interactive must allow auth browser");
        let boot_env =
            Env::from_pairs([("USERPROFILE", tmp.path().to_string_lossy().as_ref()), ("CF4_RUN_MODE", "boot")]);
        assert!(
            is_headless_for_runtime("windows", &boot_env, &snapshot.computer_runtime),
            "CF4_RUN_MODE=boot must remain headless"
        );
    }

    #[cfg(unix)]
    #[test]
    fn surface_probes_use_login_shell_env_and_strip_session_and_cf4_vars() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let login_home = tmp.path().join("login-home");
        let login_codex = tmp.path().join("login-codex");
        let login_claude = tmp.path().join("login-claude");
        let codex_seen = tmp.path().join("codex-seen");
        let claude_seen = tmp.path().join("claude-seen");
        let host = Env::from_process();
        let host_var = ["CARGO_PKG_NAME", "CARGO_MANIFEST_DIR", "TMPDIR", "USER", "LOGNAME"]
            .into_iter()
            .find(|name| host.text(name).is_some())
            .unwrap_or("CF4_UNSET_HOST_SENTINEL");

        let codex_bin = write_executable(
            &bin,
            "codex",
            &format!(
                "#!/bin/sh\n\
                 {{\n\
                   printf 'CODEX_HOME=%s\\n' \"$CODEX_HOME\"\n\
                   printf 'HOME=%s\\n' \"$HOME\"\n\
                   printf 'STRIPPED=%s\\n' \"${{CF4_MEMBER:-}}${{CF4_SOCKET:-}}${{cf4_lower:-}}${{CLAUDECODE:-}}${{CODEX_THREAD_ID:-}}\"\n\
                   printf 'HOST_LEAK=%s\\n' \"${{{host_var}:-}}\"\n\
                 }} > '{}'\n\
                 printf '[{{\"name\":\"cf-board\",\"enabled\":true}}]\\n'\n",
                codex_seen.display()
            ),
        );
        let claude_bin = write_executable(
            &bin,
            "claude",
            &format!(
                "#!/bin/sh\n\
                 {{\n\
                   printf 'CLAUDE_CONFIG_DIR=%s\\n' \"$CLAUDE_CONFIG_DIR\"\n\
                   printf 'HOME=%s\\n' \"$HOME\"\n\
                   printf 'NONESSENTIAL=%s\\n' \"$CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC\"\n\
                   printf 'STRIPPED=%s\\n' \"${{CF4_MEMBER:-}}${{CF4_SOCKET:-}}${{cf4_lower:-}}${{CLAUDECODE:-}}${{CODEX_THREAD_ID:-}}\"\n\
                   printf 'HOST_LEAK=%s\\n' \"${{{host_var}:-}}\"\n\
                 }} > '{}'\n\
                 while IFS= read -r line; do\n\
                   case \"$line\" in\n\
                     *'\"cf4-mcp\"'*)\n\
                       printf '{{\"type\":\"control_response\",\"response\":{{\"subtype\":\"success\",\"request_id\":\"cf4-mcp\",\"response\":{{\"mcpServers\":[{{\"name\":\"cf-board\",\"status\":\"connected\"}}]}}}}}}\\n'\n\
                       exit 0\n\
                       ;;\n\
                   esac\n\
                 done\n",
                claude_seen.display()
            ),
        );

        let path = format!("{}:/usr/bin:/bin", bin.display());
        let env = Env::from_pairs([
            ("PATH", std::ffi::OsString::from(path)),
            ("HOME", login_home.clone().into_os_string()),
            ("CODEX_HOME", login_codex.clone().into_os_string()),
            ("CLAUDE_CONFIG_DIR", login_claude.clone().into_os_string()),
            ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", std::ffi::OsString::from("0")),
            ("CF4_MEMBER", std::ffi::OsString::from("w5")),
            ("CF4_SOCKET", std::ffi::OsString::from("/tmp/cf4.sock")),
            ("cf4_lower", std::ffi::OsString::from("secret")),
            ("CLAUDECODE", std::ffi::OsString::from("1")),
            ("CODEX_THREAD_ID", std::ffi::OsString::from("thread-123")),
        ]);

        let codex_servers = run_codex_mcp_list(&codex_bin, &env, &[]).unwrap();
        assert_eq!(codex_servers.len(), 1);
        let codex_lines: Vec<String> =
            std::fs::read_to_string(&codex_seen).unwrap().lines().map(str::to_owned).collect();
        assert_eq!(
            codex_lines,
            vec![
                format!("CODEX_HOME={}", login_codex.display()),
                format!("HOME={}", login_home.display()),
                "STRIPPED=".to_owned(),
                "HOST_LEAK=".to_owned(),
            ]
        );

        let claude_caps = cf_harness::capabilities::ClaudeLaunchCapabilities::default();
        let claude_servers = run_claude_stream_json_probe(&claude_bin, &env, &claude_caps).unwrap();
        assert_eq!(claude_servers.len(), 1);
        let claude_lines: Vec<String> =
            std::fs::read_to_string(&claude_seen).unwrap().lines().map(str::to_owned).collect();
        assert_eq!(
            claude_lines,
            vec![
                format!("CLAUDE_CONFIG_DIR={}", login_claude.display()),
                format!("HOME={}", login_home.display()),
                "NONESSENTIAL=1".to_owned(),
                "STRIPPED=".to_owned(),
                "HOST_LEAK=".to_owned(),
            ]
        );
    }
}
