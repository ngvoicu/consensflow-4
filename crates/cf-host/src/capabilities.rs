//! Per-host capability settings (`Browser Use` / `Computer Use`), read-only 6-harness config
//! scanning, zero-cost local `Verify` probes, and 12-row status view (`BCU-07` — Stream A Track 1).
//!
//! `server.rs` delegates `HostRequest::HostCapabilitiesGet`, `HostCapabilitiesSet`, and
//! `HostCapabilitiesVerify` directly here. Every status row and every terminal launch calls the
//! exact same pure [`cf_harness::capabilities::plan_harness_capabilities`] function so Settings
//! and launches can never disagree.

use std::collections::{BTreeMap, HashSet};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_base::time::{Clock as _, SystemClock};
use cf_harness::capabilities::{
    classify_mcp_server, combined_fingerprint, plan_harness_capabilities, scan_harness_config, CapabilityEngineState,
    CompetingServerKind, DesktopSessionKind, EngineReadiness, HarnessCapabilityPlan, HarnessConfigScan, MachineFacts,
    SurfaceProbeOutcome,
};
use cf_process::{Heard, Program};
use cf_proto::{
    CapabilityKind, CapabilityMode, HarnessEffectiveIntegration, HostCapabilitiesSettings, HostCapabilitiesView,
    HostErrorCode, HostRequest, HostResponse,
};
use serde_json::Value;

use crate::board::{BoardRuntime, LaunchedCapabilities};
use crate::browser::{BrowserEngine as _, BrowserEngineProbe, PlaywrightLibraryEngine};
use crate::history::Folders;
use crate::server::HostIdentity;

/// Strict upper bound for any single local zero-cost `Verify` subprocess probe.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// In-memory cache of the most recent local `HostCapabilitiesVerify` run on this host.
///
/// Cleared on host restart (never persisted), settings change, config/binary fingerprint change,
/// or browser engine readiness change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VerifiedCapabilitiesCache {
    pub(crate) revision: u64,
    pub(crate) config_fingerprint: String,
    pub(crate) per_harness_fingerprints: BTreeMap<String, String>,
    pub(crate) browser_engine_state: String,
    /// Disposable engine self-test probe outcome recorded during `Verify` when `BrowserUse` is
    /// `ConsensFlow` (`None` when `BrowserUse` is `Native` and no self-test was run).
    pub(crate) browser_self_test: Option<BrowserEngineProbe>,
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

/// Maps the local [`BrowserEngineProbe`] and desktop session facts into the planner's
/// [`EngineReadiness`].
///
/// Computer Use honestly reports `UnsupportedMachine` on headless/Session 0 hosts and
/// `EngineMissing` on interactive hosts in `alpha.35` — never falsely claiming `Working`.
pub(crate) fn engine_readiness(
    os: &str,
    env: &Env,
    browser_probe: &BrowserEngineProbe,
    browser_self_test_passed: bool,
) -> EngineReadiness {
    let browser = if browser_probe.available {
        CapabilityEngineState::Ready
    } else {
        let detail = browser_probe
            .detail
            .clone()
            .unwrap_or_else(|| "ConsensFlow browser engine is not installed on this host.".to_owned());
        let lower = detail.to_ascii_lowercase();
        let is_browser_binary_missing =
            (lower.contains("chromium") || lower.contains("browser binary")) && !lower.contains("not configured");
        if is_browser_binary_missing {
            CapabilityEngineState::BrowserMissing { detail: detail.clone(), install_hint: Some(detail) }
        } else {
            CapabilityEngineState::EngineMissing { detail }
        }
    };

    let computer = match desktop_session_kind(os, env) {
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
                detail: "ConsensFlow Computer Use engine is not installed in this release.".to_owned(),
            }
        }
    };

    EngineReadiness {
        browser,
        computer,
        browser_self_test_passed: browser_probe.available && browser_self_test_passed,
        computer_self_test_passed: false,
    }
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
    desktop: DesktopSessionKind,
    launch_dir_has_percent: bool,
    browser_engine_state: String,
    engine: EngineReadiness,
    harnesses: Vec<ScannedHarness>,
    per_harness_fingerprints: BTreeMap<String, String>,
    combined_fingerprint: String,
}

fn collect_host_scan(board: Option<&Arc<BoardRuntime>>, identity: &HostIdentity, env: &Env) -> HostScanSnapshot {
    let desktop = desktop_session_kind(&identity.os, env);
    let (browser_probe, runtime_fp) = match board {
        Some(board) => (board.browser().probe_in_env(env), board.browser().runtime_fingerprint_in_env(env)),
        None => {
            let engine = PlaywrightLibraryEngine::new();
            (engine.probe_in_env(env), engine.runtime_fingerprint_in_env(env))
        }
    };
    let browser_engine_state = browser_engine_state_key(&browser_probe, &runtime_fp);
    let engine = engine_readiness(&identity.os, env, &browser_probe, false);
    let folders = Folders::of(env);

    let launches_root = board
        .map(|b| b.launches_root().to_path_buf())
        .or_else(|| env.cf_home().map(|h| h.join("launches")))
        .unwrap_or_else(|| PathBuf::from(&identity.home_dir).join(".consensflow4").join("launches"));
    let launch_dir_has_percent = cf_harness::agy::hook_path_unsupported(&launches_root, identity.os == "windows");

    let mut harnesses = Vec::with_capacity(6);
    let mut per_harness_fingerprints = BTreeMap::new();
    let desktop_str = format!("{desktop:?}");
    let mut fp_parts: Vec<(&str, String)> = Vec::with_capacity(9);
    fp_parts.push(("desktop", desktop_str));
    fp_parts.push(("browser_runtime", runtime_fp));
    fp_parts.push(("agy_hook_path", if launch_dir_has_percent { "unsupported" } else { "ok" }.to_owned()));

    for meta in cf_harness::all_meta() {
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
        desktop,
        launch_dir_has_percent,
        browser_engine_state,
        engine,
        harnesses,
        per_harness_fingerprints,
        combined_fingerprint,
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "pure view builder joining snapshot, engine readiness, verify probes, and live panes"
)]
fn build_view_from_snapshot(
    settings: HostCapabilitiesSettings,
    identity: &HostIdentity,
    env: &Env,
    snapshot: &HostScanSnapshot,
    engine: &EngineReadiness,
    probe_outcomes: Option<&BTreeMap<String, SurfaceProbeOutcome>>,
    verified_at_ms: Option<u64>,
    live_launched: &[LaunchedCapabilities],
) -> HostCapabilitiesView {
    let host_platform = format!("{}/{}", identity.os, identity.arch);
    let headless = is_headless(&identity.os, env);
    let machine_label = format!("{} ({host_platform})", identity.hostname);

    let mut rows = Vec::with_capacity(12);
    for scanned in &snapshot.harnesses {
        let machine = MachineFacts {
            os: identity.os.clone(),
            arch: identity.arch.clone(),
            desktop: snapshot.desktop,
            harness_installed: scanned.binary.is_some(),
            machine_label: machine_label.clone(),
            launch_dir_has_percent: snapshot.launch_dir_has_percent,
        };
        let probe = probe_outcomes.and_then(|map| map.get(scanned.id));
        let plan = plan_harness_capabilities(scanned.id, settings, &scanned.scan, &machine, engine, probe);

        for mut row in [plan.browser_row, plan.computer_row] {
            row.machine_label = machine_label.clone();
            row.needs_relaunch = live_launched.iter().any(|launched| {
                if launched.harness != scanned.id {
                    return false;
                }
                if launched.revision < settings.revision {
                    return true;
                }
                let launched_effective = match row.capability {
                    CapabilityKind::BrowserUse => launched.effective_browser,
                    CapabilityKind::ComputerUse => launched.effective_computer,
                };
                launched_effective != row.effective_integration
            });
            rows.push(row);
        }
    }

    HostCapabilitiesView {
        settings,
        rows,
        verified_at_ms,
        host_platform,
        is_headless: headless,
        auth_browser_supported: auth_browser_supported(&identity.os, headless),
    }
}

/// Builds the fixed 12-row (`6 harnesses × 2 capabilities`) [`HostCapabilitiesView`] from persisted
/// settings, local read-only config scans, and optional cached `Verify` probe results.
#[cfg(test)]
pub(crate) fn build_view(
    settings: HostCapabilitiesSettings,
    identity: &HostIdentity,
    env: &Env,
    verified_at_ms: Option<u64>,
) -> HostCapabilitiesView {
    let snapshot = collect_host_scan(None, identity, env);
    build_view_from_snapshot(settings, identity, env, &snapshot, &snapshot.engine, None, verified_at_ms, &[])
}

fn effective_engine_with_cache(
    os: &str,
    env: &Env,
    snapshot: &HostScanSnapshot,
    cached: Option<&VerifiedCapabilitiesCache>,
) -> EngineReadiness {
    match cached.and_then(|c| c.browser_self_test.as_ref()) {
        Some(self_test_probe) => engine_readiness(os, env, self_test_probe, self_test_probe.available),
        None => snapshot.engine.clone(),
    }
}

/// Handles owner-only `HostRequest::HostCapabilitiesGet`, `HostCapabilitiesSet`, and
/// `HostCapabilitiesVerify` requests delegated from `server.rs`.
pub(crate) fn handle_request(
    req: HostRequest,
    board: Option<&Arc<BoardRuntime>>,
    identity: &HostIdentity,
    env: &Env,
) -> HostResponse {
    match req {
        HostRequest::HostCapabilitiesGet => {
            let settings = match board {
                Some(board) => match board.host_capabilities_get() {
                    Ok(settings) => settings,
                    Err(err) => {
                        return HostResponse::Error {
                            code: HostErrorCode::BoardFailed.as_str().to_owned(),
                            message: err.to_string(),
                        };
                    }
                },
                None => HostCapabilitiesSettings::default(),
            };
            let snapshot = collect_host_scan(board, identity, env);
            let cached = board.and_then(|b| {
                let cache = b.verified_capabilities_get()?;
                if cache.revision == settings.revision
                    && cache.config_fingerprint == snapshot.combined_fingerprint
                    && cache.browser_engine_state == snapshot.browser_engine_state
                {
                    Some(cache)
                } else {
                    b.clear_verified_capabilities();
                    None
                }
            });
            let engine = effective_engine_with_cache(&identity.os, env, &snapshot, cached.as_ref());
            let live_launched = board.map(|b| b.live_launched_capabilities()).unwrap_or_default();
            let view = build_view_from_snapshot(
                settings,
                identity,
                env,
                &snapshot,
                &engine,
                cached.as_ref().map(|c| &c.probe_outcomes),
                cached.as_ref().map(|c| c.verified_at_ms),
                &live_launched,
            );
            HostResponse::HostCapabilities { view }
        }
        HostRequest::HostCapabilitiesSet { browser_use, computer_use } => {
            let Some(board) = board else {
                return HostResponse::Error {
                    code: HostErrorCode::NoBoard.as_str().to_owned(),
                    message: "this host runs no board store for host capability settings".to_owned(),
                };
            };
            let settings = match board.host_capabilities_set(browser_use, computer_use) {
                Ok(settings) => settings,
                Err(err) => {
                    return HostResponse::Error {
                        code: HostErrorCode::BoardFailed.as_str().to_owned(),
                        message: err.to_string(),
                    };
                }
            };
            let snapshot = collect_host_scan(Some(board), identity, env);
            let cached = board.verified_capabilities_get().filter(|c| {
                c.revision == settings.revision
                    && c.config_fingerprint == snapshot.combined_fingerprint
                    && c.browser_engine_state == snapshot.browser_engine_state
            });
            if cached.is_none() {
                board.clear_verified_capabilities();
            }
            let engine = effective_engine_with_cache(&identity.os, env, &snapshot, cached.as_ref());
            let live_launched = board.live_launched_capabilities();
            let view = build_view_from_snapshot(
                settings,
                identity,
                env,
                &snapshot,
                &engine,
                cached.as_ref().map(|c| &c.probe_outcomes),
                cached.as_ref().map(|c| c.verified_at_ms),
                &live_launched,
            );
            HostResponse::HostCapabilities { view }
        }
        HostRequest::HostCapabilitiesVerify => {
            let settings = match board {
                Some(board) => match board.host_capabilities_get() {
                    Ok(settings) => settings,
                    Err(err) => {
                        return HostResponse::Error {
                            code: HostErrorCode::BoardFailed.as_str().to_owned(),
                            message: err.to_string(),
                        };
                    }
                },
                None => HostCapabilitiesSettings::default(),
            };
            let snapshot = collect_host_scan(board, identity, env);
            let (verify_engine, browser_self_test) = if settings.browser_use == CapabilityMode::ConsensFlow {
                let self_test_probe = match board {
                    Some(board) => board.browser().self_test_in_env(env),
                    None => PlaywrightLibraryEngine::new().self_test_in_env(env),
                };
                let eng = engine_readiness(&identity.os, env, &self_test_probe, self_test_probe.available);
                (eng, Some(self_test_probe))
            } else {
                (snapshot.engine.clone(), None)
            };
            let probe_outcomes = run_verify_probes(settings, identity, env, &snapshot, &verify_engine);
            let now_ms = SystemClock.now_ms();
            if let Some(board) = board {
                board.verified_capabilities_set(Some(VerifiedCapabilitiesCache {
                    revision: settings.revision,
                    config_fingerprint: snapshot.combined_fingerprint.clone(),
                    per_harness_fingerprints: snapshot.per_harness_fingerprints.clone(),
                    browser_engine_state: snapshot.browser_engine_state.clone(),
                    browser_self_test,
                    verified_at_ms: now_ms,
                    probe_outcomes: probe_outcomes.clone(),
                }));
            }
            let live_launched = board.map(|b| b.live_launched_capabilities()).unwrap_or_default();
            let view = build_view_from_snapshot(
                settings,
                identity,
                env,
                &snapshot,
                &verify_engine,
                Some(&probe_outcomes),
                Some(now_ms),
                &live_launched,
            );
            HostResponse::HostCapabilities { view }
        }
        _ => HostResponse::Error {
            code: HostErrorCode::InvalidFrame.as_str().to_owned(),
            message: "unexpected request routed to host capabilities handler".to_owned(),
        },
    }
}

/// Runs zero-cost local surface probes for all 6 harnesses (`eval-bcu-06.md` §3.3).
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
                // Pi, Muse, Devin: no zero-cost local surface probe (row 9b -> `Unverified`).
                _ => SurfaceProbeOutcome { verified: true, ..SurfaceProbeOutcome::default() },
            }
        };

        outcomes.insert(scanned.id.to_owned(), outcome);
    }

    outcomes
}

/// RAII private temporary directory for zero-cost local `Verify` probes (`0700` on Unix via
/// [`crate::launch_files::make_folder`], automatically cleaned on drop).
struct ProbeTempDir {
    path: PathBuf,
}

impl ProbeTempDir {
    fn new(prefix: &str) -> std::io::Result<Self> {
        let dir =
            std::env::temp_dir().join(format!("cf4-{prefix}-{}-{}", std::process::id(), uuid::Uuid::new_v4().simple()));
        crate::launch_files::make_folder(&dir)?;
        Ok(Self { path: dir })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ProbeTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Builds a [`Program`] populated with every variable from `env` so probes observe the exact host
/// environment (including deterministic test `PATH`/`HOME`/`CODEX_HOME`/`CLAUDE_CONFIG_DIR`).
fn program_with_env(binary: &Path, env: &Env) -> Program {
    let mut prog = Program::new(binary);
    for (k, v) in env.iter() {
        prog = prog.env(k, v);
    }
    prog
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
                browser_leaks.push(srv.name.clone());
            }
            if computer_cf && kind.matches(CapabilityKind::ComputerUse) {
                computer_leaks.push(srv.name.clone());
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
    let mut prog = program_with_env(codex_bin, env);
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

    // 1. Positive case: `invoke_subagent` with `TypeName: "browser"` MUST return permissionDecision = "deny".
    let deny_payload =
        r#"{"tool_name":"invoke_subagent","tool_input":{"TypeName":"browser","Prompt":"open https://example.com"}}"#;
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

    // 3. Negative case: `invoke_subagent` with `TypeName: "research"` MUST NOT be denied.
    let allow_payload = r#"{"tool_name":"invoke_subagent","tool_input":{"TypeName":"research","Prompt":"read files"}}"#;
    let allow_out = run_agy_hook_once(&script_path, is_windows, allow_payload)?;
    let trimmed = allow_out.trim();
    if !trimmed.is_empty() {
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            if hook_permission_decision(&val).as_deref() == Some("deny") {
                return Err("Antigravity browser deny hook self-test over-blocked a non-browser subagent.".to_owned());
            }
        }
    }

    Ok(())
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
    let all_known_denied = denied.iter().any(|s| s == "claude-in-chrome")
        && (!scan.claude_computer_use_enabled || denied.iter().any(|s| s == "computer-use"))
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
        if !srv.active {
            continue;
        }
        let lower = srv.name.to_ascii_lowercase();
        let classified = classify_mcp_server(&srv.name, None, &[]).map(|(k, _)| k);
        if browser_cf
            && (browser_denied.contains(&lower)
                || lower == "claude-in-chrome"
                || classified.is_some_and(|k| k.matches(CapabilityKind::BrowserUse)))
        {
            browser_leaks.push(srv.name.clone());
        }
        if computer_cf
            && (computer_denied.contains(&lower)
                || lower == "computer-use"
                || classified.is_some_and(|k| k.matches(CapabilityKind::ComputerUse)))
        {
            computer_leaks.push(srv.name.clone());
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

    let mut prog = program_with_env(claude_bin, env)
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
    use crate::browser::{
        BrowserEngine, BrowserEngineError, BrowserLaunchRequest, BrowserService, OwnedBrowserSession,
    };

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
        let view = build_view(HostCapabilitiesSettings::default(), &identity, &linux_headless, None);
        assert_eq!(view.rows.len(), 12);
        assert_eq!(view.host_platform, "macos/aarch64");
        assert!(view.auth_browser_supported);
        let harnesses: Vec<&str> = view.rows.iter().step_by(2).map(|r| r.harness.as_str()).collect();
        assert_eq!(harnesses, ["claude", "codex", "pi", "devin", "muse", "agy"]);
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
                None,
            );
            let claude_browser = row_of(&planned, "claude", CapabilityKind::BrowserUse);
            let claude_computer = row_of(&planned, "claude", CapabilityKind::ComputerUse);
            assert_eq!(claude_browser.state, HarnessCapabilityState::Unavailable);
            assert_eq!(claude_browser.reason, "engineMissing");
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
        // control_requests with a clean `mcp_status` (no competing server active).
        let claude_init_resp =
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"cf4-init","response":{}}}"#;
        let claude_mcp_resp = r#"{"type":"control_response","response":{"subtype":"success","request_id":"cf4-mcp","response":{"mcpServers":[{"name":"cf-board","status":"connected"},{"name":"claude-in-chrome","status":"disabled"}]}}}"#;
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

        // Fake `agy`, `muse`, `devin`: present on PATH so all 6 harnesses are installed.
        write_executable(&bin, "agy", "#!/bin/sh\nexit 0\n");
        write_executable(&bin, "muse", "#!/bin/sh\nexit 0\n");
        write_executable(&bin, "devin", "#!/bin/sh\nexit 0\n");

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
            handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), &identity, &env)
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
            },
            Some(&board),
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
        //    all reach Working; Pi/Muse/Devin stay Unverified; pi is STILL never invoked; Computer Use stays Unavailable.
        let HostResponse::HostCapabilities { view: verified } =
            handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), &identity, &env)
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
        // Computer Use NEVER falsely claims Working in alpha.35!
        for meta in cf_harness::all_meta() {
            let cu = row_of(&verified, meta.id, CapabilityKind::ComputerUse);
            assert_ne!(cu.state, HarnessCapabilityState::Working, "Computer Use must never claim Working in alpha.35");
            assert_eq!(cu.state, HarnessCapabilityState::Unavailable);
            assert_eq!(cu.reason, "engineMissing");
        }

        // 4. HostCapabilitiesGet reuses cached Verify results when nothing changed.
        let HostResponse::HostCapabilities { view: cached_get } =
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), &identity, &env)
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
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), &identity, &env)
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
printf '[{"name":"personal-pw","enabled":true}]\n'
"#,
        );
        write_executable(
            &bin,
            "claude",
            r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"cf4-mcp"'*)
      printf '{"type":"control_response","response":{"subtype":"success","request_id":"cf4-mcp","response":{"mcpServers":[{"name":"claude-in-chrome","status":"connected"}]}}}\n'
      exit 0
      ;;
  esac
done
"#,
        );
        let HostResponse::HostCapabilities { view: drift } =
            handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), &identity, &env)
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
            handle_request(HostRequest::HostCapabilitiesGet, Some(&restarted), &identity, &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(after_restart.verified_at_ms, None);
        assert_eq!(row_of(&after_restart, "claude", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Enabled);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn lifecycle_launch_applies_capability_suppressions_and_tracks_needs_relaunch() {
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

        // Fake `codex` binary that logs its exact CLI arguments and stays alive until stopped.
        write_executable(
            &bin,
            "codex",
            &format!(
                r#"#!/bin/sh
printf '%s\n' "$@" > '{}'
exec /bin/sleep 60
"#,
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
                    backup_of: None,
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
        let launched_args = std::fs::read_to_string(&args_log).unwrap();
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
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), &identity, &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert!(!row_of(&rev1, "codex", CapabilityKind::BrowserUse).needs_relaunch);

        // Bump settings back to Native (revision 2): live codex terminal launched at rev 1 -> needs_relaunch == true.
        let HostResponse::HostCapabilities { view: rev2 } = handle_request(
            HostRequest::HostCapabilitiesSet { browser_use: Some(CapabilityMode::Native), computer_use: None },
            Some(&board),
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
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), &identity, &env)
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
            handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), &mac_identity(), &env)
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
    async fn owner_only_requests_advertised_and_capabilities_round_trip_over_ipc() {
        use cf_proto::{
            BrowserViewerInputEvent, BROWSER_USE_CAPABILITY, HOST_CAPABILITIES_CAPABILITY, NATIVE_SPECS_CAPABILITY,
        };

        use crate::client::HostClient;
        use crate::server::{persons_alone, HostServer};
        use crate::BoardConfig;

        for req in [
            HostRequest::HostCapabilitiesGet,
            HostRequest::HostCapabilitiesSet { browser_use: Some(CapabilityMode::ConsensFlow), computer_use: None },
            HostRequest::HostCapabilitiesVerify,
            HostRequest::BrowserAuthStatus { project_slug: "demo".into() },
            HostRequest::BrowserAuthOpen { project_slug: "demo".into(), url: None },
            HostRequest::BrowserAuthResume { project_slug: "demo".into() },
            HostRequest::BrowserAuthStop { project_slug: "demo".into() },
            HostRequest::BrowserAuthClear { project_slug: "demo".into() },
            HostRequest::BrowserViewerStart { project_slug: "demo".into(), cols: None, rows: None },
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

        let (client, hello) = HostClient::connect(&sock, "desktop").await.unwrap();
        let HostResponse::Hello { capabilities, .. } = hello else { panic!("expected Hello") };
        for cap in [HOST_CAPABILITIES_CAPABILITY, BROWSER_USE_CAPABILITY, NATIVE_SPECS_CAPABILITY] {
            assert!(capabilities.iter().any(|c| c == cap), "missing capability {cap}: {capabilities:?}");
        }

        // Get defaults -> Set -> Verify.
        let HostResponse::HostCapabilities { view } = client.request(HostRequest::HostCapabilitiesGet).await.unwrap()
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(view.settings, HostCapabilitiesSettings::default());
        assert_eq!(view.rows.len(), 12);
        assert_eq!(view.verified_at_ms, None);

        let HostResponse::HostCapabilities { view } = client
            .request(HostRequest::HostCapabilitiesSet {
                browser_use: Some(CapabilityMode::ConsensFlow),
                computer_use: None,
            })
            .await
            .unwrap()
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(view.settings.browser_use, CapabilityMode::ConsensFlow);
        assert_eq!(view.settings.computer_use, CapabilityMode::Native);
        assert_eq!(view.settings.revision, 1);

        let HostResponse::HostCapabilities { view } =
            client.request(HostRequest::HostCapabilitiesVerify).await.unwrap()
        else {
            panic!("expected HostCapabilities");
        };
        assert!(view.verified_at_ms.is_some());
        assert_eq!(view.rows.len(), 12);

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
            .request(HostRequest::HostCapabilitiesSet { browser_use: Some(CapabilityMode::Native), computer_use: None })
            .await
            .unwrap();
        match malformed_res {
            HostResponse::Error { message, .. } => {
                assert!(!message.contains("SECRET_MODE_CANARY"), "HostCapabilitiesSet echoed secret mode: {message}");
                assert!(message.contains("browserUse"), "{message}");
            }
            other => panic!("expected HostResponse::Error on malformed mode, got {other:?}"),
        }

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
            handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), &mac_identity(), &env)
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
            handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), &mac_identity(), &env)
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
            handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), &mac_identity(), &env)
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
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), &mac_identity(), &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(self_test_calls.load(Ordering::SeqCst), 0, "Get must not run disposable engine self-test");
        assert_eq!(row_of(&pre_get, "agy", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Enabled);

        let HostResponse::HostCapabilities { view: failed_verify } =
            handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), &mac_identity(), &env)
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
            handle_request(HostRequest::HostCapabilitiesVerify, Some(&board), &mac_identity(), &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(self_test_calls.load(Ordering::SeqCst), 2);
        assert_eq!(row_of(&working_verify, "agy", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Working);

        // Cached Get preserves Working without re-running self_test_in_env.
        let HostResponse::HostCapabilities { view: cached_get } =
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), &mac_identity(), &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert_eq!(self_test_calls.load(Ordering::SeqCst), 2);
        assert_eq!(cached_get.verified_at_ms, working_verify.verified_at_ms);
        assert_eq!(row_of(&cached_get, "agy", CapabilityKind::BrowserUse).state, HarnessCapabilityState::Working);

        // 3. Emptying the runtime binary on disk invalidates cached Working immediately via runtime fingerprint!
        std::fs::write(&fake_chromium, b"").unwrap();
        let HostResponse::HostCapabilities { view: after_corrupt } =
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), &mac_identity(), &env)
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
        write_executable(&bin, "codex", "#!/bin/sh\nexec /bin/sleep 60\n");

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
                    backup_of: None,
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
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), &mac_identity(), &env)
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
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), &mac_identity(), &env)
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
            handle_request(HostRequest::HostCapabilitiesGet, Some(&board), &mac_identity(), &env)
        else {
            panic!("expected HostCapabilities");
        };
        assert!(!row_of(&stopped, "codex", CapabilityKind::BrowserUse).needs_relaunch);

        board.closing();
        board.closed();
    }
}
