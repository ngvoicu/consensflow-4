//! Swappable `AgentDesktopEngine` adapter implementing the private [`Desktop`] trait (`[BCU-09]`,
//! `eval-bcu-05`).
//!
//! Security & containment guarantees:
//! - Accepts ONLY reviewed compatible helpers (`config.binary_override`, explicit
//!   `CF4_AGENT_DESKTOP_BIN` verified against a sibling `.manifest.json` + SHA-256, managed
//!   `<cf_home>/runtime/agent-desktop[.exe]` verified against
//!   `<cf_home>/runtime/agent-desktop.manifest.json`, or bundled sibling `agent-desktop[.exe]`
//!   next to `current_exe()` verified against a sibling or macOS `.app`
//!   `Contents/Resources/agent-desktop.manifest.json`).
//!   Blind `PATH` discovery is completely forbidden so stock upstream `agent-desktop 1.4.1`
//!   (carrying an unscoped macOS legacy process sweep) is never executed. `probe()` NEVER spawns
//!   any subprocess; `self_test()` runs `version` ONLY AFTER strict manifest + SHA-256 verification.
//! - Spawns every child through `desktop/process.rs` with Unix start-gate + independent EOF
//!   watchdog / Windows suspended resume gate + Job Object, stripped whitelisted env,
//!   `DO_NOT_TRACK=1`, and per-lease `AGENT_DESKTOP_HOME=<cx.state_dir>/ad-home` (`0o700`),
//!   removing `ad-home` cleanly on termination, revocation, or error while never touching sibling
//!   lease directories.
//! - Maps ONLY the 6 typed [`DesktopOp`] variants to the real `agent-desktop v1.4.1` CLI contract
//!   (`list-apps`, `list-windows`, `snapshot --window-id`, `click`, `set-value --stdin`,
//!   `type --stdin`, `scroll`), sending `SetText` payloads strictly over async child `stdin` raced
//!   inside `tokio::select!` against `cx.cancel` and `cx.deadline`.
//! - Requires typed positive JSON receipts (`"ok": true` + explicit positive `disposition` for
//!   mutations, explicit typed payloads for reads), redacts all sensitive/protected accessibility
//!   nodes BEFORE projection, and emits strictly fixed static public error messages (never leaking
//!   raw child `stderr`).

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cf_base::env::Env;
#[cfg(test)]
use cf_proto::DesktopNodeView;
use cf_proto::{
    DesktopActionDisposition, DesktopAppView, DesktopErrorCode, DesktopFrame, DesktopGesture, DesktopOp, DesktopOpKind,
    DesktopReadinessView, DesktopReply, DesktopSurface, DesktopWindowView, DESKTOP_FIND_DEFAULT_LIMIT,
    DESKTOP_FIND_MAX_LIMIT, DESKTOP_SCROLL_MAX_AMOUNT,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio::sync::oneshot;

use super::handles::{
    is_safe_target_field, is_valid_pid_birth_tag, BoundHandle, HandleKind, HandleScope, HandleStore, WindowGeometry,
};
use super::image as desktop_image;
use super::policy::{self, HelperFeatures};
pub use super::policy::{ALL_REVIEWED_FEATURES, REVIEWED_PATCH_REVISION};
use super::preflight::{probe_os_preflight, PreflightOverride};
use super::process::{
    ensure_private_dir, spawn_desktop_worker_gated, DesktopSpawnError, DesktopWorkerSpawn, PreReleaseAbort,
    DEFAULT_KILL_VERIFY_TIMEOUT, PARENT_LIVENESS_FD_ENV,
};
use super::projection;
#[cfg(not(test))]
use super::session_lock::DesktopSessionLock;
use super::{
    bound_desktop_reply, format_target_label, is_headless_session_class, is_mutating_op, op_action_name, ActionContext,
    BoxFuture, Desktop, DesktopEngineError, ProbeContext, SessionEligibility,
};

/// Private child env var enabling contained, shadowless, bounded PNG capture (`T-1929` §3.4).
const SCOPED_SCREENSHOT_ENV: &str = "CF4_DESKTOP_SCOPED_SCREENSHOT";
/// Private child env var carrying JSON expected target identity & bounds for same-process
/// pre-input verification (`T-1929` §3.2).
const EXPECTED_TARGET_ENV: &str = "CF4_DESKTOP_EXPECTED_TARGET";

/// Environment override naming an explicit reviewed `agent-desktop` executable path (must be
/// accompanied by a matching sibling `.manifest.json` with verified SHA-256).
pub const AGENT_DESKTOP_BIN_ENV: &str = "CF4_AGENT_DESKTOP_BIN";

/// Strict byte ceiling for reading child stdout (< 512 KiB so wire replies stay well under 1 MiB).
pub const MAX_CHILD_STDOUT_BYTES: usize = 512 * 1024 - 1;

/// Strict byte ceiling for capturing private diagnostic stderr (never returned in public errors).
const MAX_CHILD_STDERR_BYTES: usize = 16 * 1024;

/// Maximum sibling review manifest file size accepted before failing closed.
pub const MAX_HELPER_MANIFEST_BYTES: u64 = 16 * 1024;

/// Strict upper bound for the content-free local reviewed executor self-test (`[BCU-09]`, Blocker #14).
pub const SELF_TEST_TIMEOUT: Duration = Duration::from_secs(3);

/// Default and ceiling bounds for accessibility tree projections (`T-1929` §3.1.2).
const DEFAULT_MAX_DEPTH: usize = projection::DEFAULT_MAX_DEPTH;
const HARD_MAX_DEPTH: usize = projection::HARD_MAX_DEPTH;
const DEFAULT_MAX_NODES: usize = projection::DEFAULT_MAX_NODES;
const HARD_MAX_NODES: usize = projection::HARD_MAX_NODES;
const MAX_LIST_ITEMS: usize = 256;
const MAX_NODE_STRING_CHARS: usize = 256;

/// Reviewed CF4 helper binary manifest (`<name>.manifest.json`) proving the helper is a CF4-reviewed
/// build with the upstream unscoped macOS legacy process sweep removed (`[BCU-09]`, Blocker #8,
/// `T-1929` §4.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDesktopManifest {
    pub schema_version: u32,
    pub cf4_reviewed: bool,
    pub mac_legacy_sweep_removed: bool,
    #[serde(default)]
    pub cf4_patch_revision: Option<u32>,
    #[serde(default)]
    pub features: Vec<String>,
    pub sha256: String,
}

/// Verified helper binary metadata including digest, sibling manifest digest, and reviewed features.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VerifiedHelperBinary {
    pub path: PathBuf,
    pub manifest_path: Option<PathBuf>,
    pub binary_sha256: String,
    pub manifest_sha256: Option<String>,
    pub features: HelperFeatures,
    pub size_bytes: u64,
    pub mtime_ns: u128,
}

/// Optional test-only synchronization hook invoked AFTER crash-manifest persistence and BEFORE
/// releasing the Unix start-gate / Windows resume gate.
#[cfg(test)]
pub(crate) type PreGateHook = Arc<dyn Fn(&super::process::OwnedDesktopProcessRecord) + Send + Sync>;

/// Configuration for [`AgentDesktopEngine`].
#[derive(Clone, Default)]
pub struct AgentDesktopConfig {
    /// Explicit executable override (primarily for tests/injection).
    pub binary_override: Option<PathBuf>,
    /// Optional deterministic OS preflight override for unit and contract tests.
    pub preflight_override: Option<PreflightOverride>,
    /// Bounded verification window after immediate kill on cancellation/timeout.
    pub kill_verify_timeout: Option<Duration>,
    /// Test-only hook simulating an unconfirmable/non-reapable teardown failure AFTER killing the
    /// real child cleanly (so tests never leak OS processes while verifying `CleanupFailed`).
    #[cfg(test)]
    pub simulate_cleanup_failure: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Test-only hook pausing strictly at the pre-release start-gate (after manifest persistence,
    /// BEFORE `execve` / resume) so tests can prove pre-gate Stop guarantees zero worker execution.
    #[cfg(test)]
    pub pre_gate_hook: Option<PreGateHook>,
    /// Test-only override for `std::env::current_exe()` so bundled-sibling discovery tests can
    /// verify both macOS `.app` and standalone/remote layouts deterministically.
    #[cfg(test)]
    pub current_exe_override: Option<PathBuf>,
}

impl std::fmt::Debug for AgentDesktopConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentDesktopConfig")
            .field("binary_override", &self.binary_override)
            .field("preflight_override", &self.preflight_override)
            .field("kill_verify_timeout", &self.kill_verify_timeout)
            .finish()
    }
}

#[cfg(all(test, target_os = "macos"))]
#[derive(Default)]
pub(super) struct FixtureControls {
    pub window: std::sync::OnceLock<(u32, String)>,
    pub pause: std::sync::atomic::AtomicBool,
    pub pause_after_arm: std::sync::atomic::AtomicBool,
    pub armed_worker: std::sync::OnceLock<Arc<super::process::WorkerKillControl>>,
    pub field_change_refused: std::sync::atomic::AtomicBool,
    pub ax_mismatch: std::sync::atomic::AtomicBool,
    pub secure_field_refused_before_capture: std::sync::atomic::AtomicBool,
}

// The pinned helper uses the same reason for a non-shareable window and a
// secure AX field. Match its fixed diagnostic privately, before ad-home
// cleanup removes the post-spawn marker. Never retain or log the receipt.
#[cfg(all(test, target_os = "macos"))]
fn secure_field_refused_before_capture(tmp: &Path, stdout: &[u8]) -> bool {
    if !tmp.is_dir() || !matches!(tmp.join("capture-paused").try_exists(), Ok(false)) {
        return false;
    }
    let Ok(receipt) = serde_json::from_slice::<Value>(stdout) else {
        return false;
    };
    let error = &receipt["error"];
    receipt["command"] == "screenshot"
        && receipt["ok"] == false
        && receipt.get("data").is_none()
        && error["code"] == "STALE_TARGET"
        && error["details"]["kind"] == "cf4_target"
        && error["details"]["reason"] == "protected"
        && error["message"] == "The target window shows a protected text field"
        && error["disposition"]["delivery"] == "not_delivered"
}

/// Swappable `agent-desktop` one-shot subprocess adapter implementing [`Desktop`].
pub struct AgentDesktopEngine {
    config: AgentDesktopConfig,
    handles: HandleStore,
    // Opt-in ignored test only. The production binary has no runtime gate override.
    #[cfg(all(test, target_os = "macos"))]
    pub(super) fixture: Option<Arc<FixtureControls>>,
}

impl Default for AgentDesktopEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentDesktopEngine {
    pub fn new() -> Self {
        Self::with_config(AgentDesktopConfig::default())
    }

    pub fn with_config(config: AgentDesktopConfig) -> Self {
        Self {
            config,
            handles: HandleStore::new(),
            #[cfg(all(test, target_os = "macos"))]
            fixture: None,
        }
    }

    /// Runs the strictly local, zero-prompt, zero-subprocess readiness probe synchronously.
    /// NEVER invokes `agent-desktop version` (or any subprocess)!
    pub(crate) fn probe_sync(&self, cx: &ProbeContext) -> DesktopReadinessView {
        let preflight = probe_os_preflight(&cx.os, &cx.env, self.config.preflight_override.as_ref());
        let binary = discover_reviewed_binary(&self.config, &cx.env, &cx.os, false);
        let engine_available = binary.is_some();
        let features = binary.as_ref().map(|b| b.features.clone()).unwrap_or_default();
        let engine_name = if engine_available { "agent-desktop".to_owned() } else { "none".to_owned() };
        let headless = is_headless_session_class(&preflight.session_class);
        let ax_denied = preflight.accessibility_granted == Some(false);

        let availability = policy::derive_availability(&preflight, engine_available, &features, cx.browser_auth_active);
        // Missing optional Screen Recording MUST NOT disable verified semantic AX actions.
        let semantic_supported = availability.supports_op(DesktopOpKind::InspectWindow);
        let image_supported = availability.supports_op(DesktopOpKind::Screenshot);
        let input_supported = availability.supports_op(DesktopOpKind::InvokeControl)
            || availability.supports_op(DesktopOpKind::PressKey)
            || availability.supports_op(DesktopOpKind::Pointer);

        let (reason, remediation) = if cx.browser_auth_active {
            (Some(super::SIGN_IN_PAUSE.to_owned()), None)
        } else if headless {
            (
                preflight
                    .reason
                    .or_else(|| Some("No interactive desktop session is available on this host.".to_owned())),
                preflight
                    .remediation
                    .or_else(|| Some("Start the host from an interactive signed-in desktop session.".to_owned())),
            )
        } else if !engine_available {
            (
                Some(
                    "Reviewed ConsensFlow Computer Use engine (agent-desktop) is not installed or failed manifest verification."
                        .to_owned(),
                ),
                Some(
                    "Install the CF4-reviewed agent-desktop runtime and matching manifest, then click Run checks."
                        .to_owned(),
                ),
            )
        } else if ax_denied {
            (preflight.reason, preflight.remediation)
        } else {
            (None, None)
        };

        DesktopReadinessView {
            session_class: preflight.session_class,
            engine_available,
            engine_name,
            engine_version: None,
            semantic_supported,
            image_supported,
            input_supported,
            availability: Some(Box::new(availability)),
            accessibility_granted: preflight.accessibility_granted,
            screen_recording_granted: preflight.screen_recording_granted,
            responsible_app: preflight.responsible_app,
            evidence_level: preflight.evidence_level,
            relaunch_required: preflight.relaunch_required,
            reason,
            remediation,
        }
    }

    /// Lightweight session-only preflight helper (delegates to [`Self::probe_eligibility_sync`],
    /// calling ONLY `probe_os_preflight` with ZERO helper discovery and ZERO SHA-256 hashing).
    #[cfg(all(test, unix))]
    pub(crate) fn probe_session_only_sync(&self, cx: &ProbeContext) -> (String, Option<String>) {
        let elig = self.probe_eligibility_sync(cx);
        (elig.session_class, elig.reason)
    }

    /// Lightweight OS session & permission eligibility probe calling ONLY `probe_os_preflight`
    /// with ZERO helper binary discovery and ZERO SHA-256 hashing (`m-6098`, Perf #10).
    pub(crate) fn probe_eligibility_sync(&self, cx: &ProbeContext) -> SessionEligibility {
        let preflight = probe_os_preflight(&cx.os, &cx.env, self.config.preflight_override.as_ref());
        SessionEligibility {
            session_class: preflight.session_class,
            accessibility_granted: preflight.accessibility_granted,
            reason: preflight.reason,
        }
    }

    /// Computes a non-secret fingerprint of the resolved helper binary (path + size + mtime +
    /// SHA-256 + sibling manifest digest + verified status) so replacing or modifying the binary
    /// immediately invalidates cached `Verify` results (`[BCU-09]`, Blocker #14).
    pub(crate) fn runtime_fingerprint_in_env(&self, env: &Env) -> String {
        compute_runtime_fingerprint(&self.config, env)
    }

    fn verify_timeout(&self) -> Duration {
        self.config.kill_verify_timeout.unwrap_or(DEFAULT_KILL_VERIFY_TIMEOUT)
    }

    #[cfg(test)]
    fn should_simulate_cleanup_failure(&self) -> bool {
        self.config.simulate_cleanup_failure.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::SeqCst))
    }

    #[cfg(not(test))]
    fn should_simulate_cleanup_failure(&self) -> bool {
        false
    }
}

/// Convenience local readiness probe for `capabilities::engine_readiness` (zero subprocesses,
/// zero OS prompts, never runs `agent-desktop version`).
#[cfg(all(test, unix))]
pub(crate) fn probe_local_readiness(
    os: &str,
    arch: &str,
    env: &Env,
    host_id: &str,
    host_label: &str,
) -> DesktopReadinessView {
    let engine = AgentDesktopEngine::new();
    engine.probe_sync(&ProbeContext {
        host_id: host_id.to_owned(),
        host_label: host_label.to_owned(),
        os: os.to_owned(),
        arch: arch.to_owned(),
        env: env.clone(),
        browser_auth_active: !super::session_lock::DesktopSessionLock::from_env(env).sign_in_clear(),
    })
}

/// RAII private temporary directory for the local content-free `cf4-self-test` execution.
struct EphemeralSelfTestDir {
    path: PathBuf,
}

impl EphemeralSelfTestDir {
    fn create() -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "cf4-desktop-selftest-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        ensure_private_dir(&path)?;
        Ok(Self { path })
    }
}

impl Drop for EphemeralSelfTestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

impl Desktop for AgentDesktopEngine {
    fn probe(&self, cx: ProbeContext) -> BoxFuture<'_, Result<DesktopReadinessView, DesktopEngineError>> {
        Box::pin(async move { Ok(self.probe_sync(&cx)) })
    }

    fn probe_eligibility(&self, cx: ProbeContext) -> BoxFuture<'_, SessionEligibility> {
        Box::pin(async move { self.probe_eligibility_sync(&cx) })
    }

    fn runtime_fingerprint(&self, env: &Env) -> String {
        self.runtime_fingerprint_in_env(env)
    }

    /// Executes a strictly local, bounded (<= 3 s), content-free, zero-prompt, zero-screenshot
    /// reviewed executor self-test (`agent-desktop version`) strictly AFTER verifying static OS
    /// preflight + reviewed `.manifest.json` (`cf4Reviewed: true`, `macLegacySweepRemoved: true`)
    /// & SHA-256 digest (`[BCU-09]`, `T-1868`).
    fn self_test(&self, cx: ProbeContext) -> BoxFuture<'_, Result<DesktopReadinessView, DesktopEngineError>> {
        Box::pin(async move {
            let preflight = probe_os_preflight(&cx.os, &cx.env, self.config.preflight_override.as_ref());
            if is_headless_session_class(&preflight.session_class) {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::NoSession,
                    DesktopActionDisposition::NotDelivered,
                    preflight
                        .reason
                        .unwrap_or_else(|| "No interactive desktop session is available on this host.".to_owned()),
                ));
            }
            if preflight.accessibility_granted == Some(false) {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::Permission,
                    DesktopActionDisposition::NotDelivered,
                    preflight
                        .reason
                        .unwrap_or_else(|| "Operating-system Accessibility permission is not granted.".to_owned()),
                ));
            }

            // Self-test ALWAYS requires a verified sibling `.manifest.json` + matching SHA-256!
            let Some(verified_bin) = discover_reviewed_binary(&self.config, &cx.env, &cx.os, true) else {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::Unsupported,
                    DesktopActionDisposition::NotDelivered,
                    "Reviewed Computer Use engine manifest or SHA-256 verification failed.",
                ));
            };

            let temp = EphemeralSelfTestDir::create().map_err(|_| {
                DesktopEngineError::new(
                    DesktopErrorCode::Unsupported,
                    DesktopActionDisposition::NotDelivered,
                    "Failed to prepare isolated directory for Computer Use self-test.",
                )
            })?;
            let state_root = temp.path.join("root");
            let state_dir = state_root.join("lease-selftest");
            let ad_home = state_dir.join("ad-home");
            let child_env = build_clean_child_env(&cx.env, &ad_home);
            let deadline = Instant::now() + SELF_TEST_TIMEOUT;

            let spawn_spec = DesktopWorkerSpawn {
                program: verified_bin.path,
                args: vec![OsString::from("version")],
                env: child_env,
                pipe_stdin: false,
                host_id: cx.host_id.clone(),
                state_root,
                state_dir,
                ad_home,
                session_lock_path: None,
                spawn_gate: None,
                use_release_guard: false,
            };

            let worker = tokio::task::spawn_blocking(move || {
                spawn_desktop_worker_gated(spawn_spec, |_| {
                    if Instant::now() >= deadline {
                        return Err(PreReleaseAbort::TimedOut);
                    }
                    Ok(())
                })
            })
            .await
            .map_err(|_| {
                DesktopEngineError::new(
                    DesktopErrorCode::Unsupported,
                    DesktopActionDisposition::NotDelivered,
                    "Computer Use self-test launch task failed.",
                )
            })?
            .map_err(|err| {
                tracing::debug!(error = %err, "desktop self-test worker spawn failed");
                DesktopEngineError::new(
                    DesktopErrorCode::Unsupported,
                    DesktopActionDisposition::NotDelivered,
                    "Failed to launch Computer Use engine self-test.",
                )
            })?;

            let kill = Arc::clone(&worker.kill);
            #[cfg(all(test, target_os = "macos"))]
            if let Some(fixture) = &self.fixture {
                if fixture.pause_after_arm.load(std::sync::atomic::Ordering::SeqCst) {
                    assert!(fixture.armed_worker.set(Arc::clone(&kill)).is_ok());
                }
            }
            let mut child = worker.child;
            let (io_tx, mut io_rx) = oneshot::channel::<WorkerIoResult>();
            tokio::task::spawn_blocking(move || {
                let res = collect_child_output(&mut child);
                let _ = io_tx.send(res);
            });

            let verify_timeout = self.verify_timeout();
            let io = tokio::select! {
                biased;
                _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {
                    kill.kill_now();
                    let _ = tokio::time::timeout(verify_timeout, &mut io_rx).await;
                    let kill_verify = Arc::clone(&kill);
                    let _ = tokio::task::spawn_blocking(move || kill_verify.verify_tree_empty(verify_timeout)).await;
                    let _ = kill.finalize_confirmed_exit(true);
                    return Err(DesktopEngineError::new(
                        DesktopErrorCode::Timeout,
                        DesktopActionDisposition::NotDelivered,
                        "Computer Use engine self-test timed out.",
                    ));
                }
                res = &mut io_rx => match res {
                    Ok(io) => io,
                    Err(_) => {
                        kill.kill_now();
                        let kill_verify = Arc::clone(&kill);
                        let _ = tokio::task::spawn_blocking(move || kill_verify.verify_tree_empty(verify_timeout)).await;
                        let _ = kill.finalize_confirmed_exit(true);
                        return Err(DesktopEngineError::new(
                            DesktopErrorCode::Unsupported,
                            DesktopActionDisposition::NotDelivered,
                            "Computer Use engine self-test I/O failed.",
                        ));
                    }
                }
            };

            let kill_check = Arc::clone(&kill);
            let stray_ok = tokio::task::spawn_blocking(move || kill_check.ensure_no_stray_descendants(verify_timeout))
                .await
                .is_ok_and(|r| r.is_ok());
            let _ = kill.finalize_confirmed_exit(true);

            if !stray_ok {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::CleanupPending,
                    DesktopActionDisposition::NotDelivered,
                    "Computer Use engine self-test left background processes.",
                ));
            }

            let (version, bin_features) = validate_self_test_output_with_features(&io, &cx.os, &cx.arch)?;
            if verified_bin.features != bin_features {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::Unsupported,
                    DesktopActionDisposition::NotDelivered,
                    "Computer Use build does not match its reviewed manifest.",
                ));
            }
            let availability = policy::derive_availability(&preflight, true, &bin_features, cx.browser_auth_active);
            let semantic_supported = availability.supports_op(DesktopOpKind::InspectWindow);
            let image_supported = availability.supports_op(DesktopOpKind::Screenshot);
            let input_supported = availability.supports_op(DesktopOpKind::InvokeControl)
                || availability.supports_op(DesktopOpKind::PressKey)
                || availability.supports_op(DesktopOpKind::Pointer);
            Ok(DesktopReadinessView {
                session_class: preflight.session_class,
                engine_available: true,
                engine_name: "agent-desktop".to_owned(),
                engine_version: version,
                semantic_supported,
                image_supported,
                input_supported,
                availability: Some(Box::new(availability)),
                accessibility_granted: preflight.accessibility_granted,
                screen_recording_granted: preflight.screen_recording_granted,
                responsible_app: preflight.responsible_app,
                evidence_level: "self-test".to_owned(),
                relaunch_required: preflight.relaunch_required,
                reason: None,
                remediation: None,
            })
        })
    }

    fn execute(&self, mut cx: ActionContext, op: DesktopOp) -> BoxFuture<'_, Result<DesktopReply, DesktopEngineError>> {
        Box::pin(async move {
            let mutating = is_mutating_op(&op);
            let interrupted_disposition =
                if mutating { DesktopActionDisposition::Unknown } else { DesktopActionDisposition::NotDelivered };

            // 1. Pre-spawn cancellation and deadline checks (`NotDelivered`).
            if *cx.cancel.borrow() {
                self.handles.clear();
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::Revoked,
                    DesktopActionDisposition::NotDelivered,
                    "Desktop operation was cancelled before execution.",
                ));
            }
            if Instant::now() >= cx.deadline {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::Timeout,
                    DesktopActionDisposition::NotDelivered,
                    "Desktop operation deadline expired before execution.",
                ));
            }

            // 2. Scope sync + pre-check legacy target handles before spawning any child binary.
            let scope = HandleScope {
                host_id: cx.host_id.clone(),
                boot_id: cx.boot_id.clone(),
                lease_generation: cx.lease_generation,
                controller_epoch: cx.controller_epoch,
            };
            self.handles.sync_scope(&scope);

            // Preserve legacy stale-handle precedence before binary/preflight lookup for the
            // original v1 ops without consuming single-use frames.
            if !op.is_extended() {
                validate_legacy_op_handles(&self.handles, &scope, &op)?;
            }

            // 3. Re-verify OS preflight, reviewed binary, and live availability (`T-1929` §2.3, §4.1).
            let preflight = probe_os_preflight(std::env::consts::OS, &cx.env, self.config.preflight_override.as_ref());
            if is_headless_session_class(&preflight.session_class) {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::NoSession,
                    DesktopActionDisposition::NotDelivered,
                    preflight
                        .reason
                        .unwrap_or_else(|| "No interactive desktop session is available on this host.".to_owned()),
                ));
            }
            if preflight.accessibility_granted == Some(false) {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::Permission,
                    DesktopActionDisposition::NotDelivered,
                    preflight
                        .reason
                        .unwrap_or_else(|| "Operating-system Accessibility permission is not granted.".to_owned()),
                ));
            }
            let Some(verified_bin) = discover_reviewed_binary(&self.config, &cx.env, std::env::consts::OS, false)
            else {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::Unsupported,
                    DesktopActionDisposition::NotDelivered,
                    "Reviewed ConsensFlow Computer Use engine (agent-desktop) is not installed on this host.",
                ));
            };
            let availability =
                policy::derive_availability(&preflight, true, &verified_bin.features, cx.browser_auth_active);
            #[cfg(all(test, target_os = "macos"))]
            let availability = if self.fixture.is_some() && matches!(op, DesktopOp::Pointer { .. }) {
                // Only unverified clicks need a fixture-only route. All other
                // live trials exercise production policy.
                policy::derive_with_evidence(
                    &preflight,
                    true,
                    &verified_bin.features,
                    cx.browser_auth_active,
                    policy::VerifiedRoutes {
                        screenshot: true,
                        gestures: &[DesktopGesture::Click, DesktopGesture::RightClick, DesktopGesture::DoubleClick],
                        ..Default::default()
                    },
                )
            } else {
                availability
            };
            policy::validate_op_against_availability(&availability, &op)?;

            let target_checks = matches!(preflight.session_class.as_str(), "macos-aqua" | "windows-interactive")
                && verified_bin.features.target_verify;
            let prepared =
                prepare_command(&self.handles, &scope, &op, target_checks.then_some(&verified_bin.features))?;

            // 4. Final pre-spawn cancellation & deadline fence.
            if *cx.cancel.borrow() {
                self.handles.clear();
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::Revoked,
                    DesktopActionDisposition::NotDelivered,
                    "Desktop operation was cancelled before spawning worker.",
                ));
            }
            if Instant::now() >= cx.deadline {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::Timeout,
                    DesktopActionDisposition::NotDelivered,
                    "Desktop operation deadline expired before spawning worker.",
                ));
            }

            // 5. Spawn supervised child paused at Unix start-gate / Windows suspended gate so
            //    identity + watchdog + manifest + final atomic cancel/deadline gate ALL complete
            //    BEFORE `execve` / `resume_suspended` runs (`[BCU-09]`, Blocker #2).
            let ad_home = cx.state_dir.join("ad-home");
            let mut child_env = build_clean_child_env(&cx.env, &ad_home);
            child_env.extend(prepared.extra_env);
            #[cfg(all(test, target_os = "macos"))]
            if let Some(fixture) = &self.fixture {
                if let Some(target) = &prepared.bound_target {
                    let (pid, window_id) = fixture.window.get().ok_or_else(stale_observation)?;
                    assert_eq!(&target.window_id, window_id);
                    assert!(target.pid_birth_tag.starts_with(&format!("{pid}:")));
                } else {
                    assert!(matches!(&op, DesktopOp::ListWindows { app:Some(name) } if name=="CF4Fixture"));
                }
            }
            #[cfg(all(test, target_os = "macos"))]
            if self.fixture.as_ref().is_some_and(|f| f.pause.load(std::sync::atomic::Ordering::SeqCst)) {
                if matches!(op, DesktopOp::Screenshot { .. }) {
                    child_env.push(("CF4_DESKTOP_TEST_PAUSE_CAPTURE".into(), "1".into()));
                } else if prepared.use_release_guard {
                    child_env.push(("CF4_DESKTOP_TEST_HOLD_AFTER_DOWN_MS".into(), "5000".into()));
                }
            }
            #[cfg(all(test, target_os = "macos"))]
            if self.fixture.as_ref().is_some_and(|f| f.pause_after_arm.load(std::sync::atomic::Ordering::SeqCst)) {
                assert!(prepared.use_release_guard);
                child_env.push(("CF4_DESKTOP_TEST_PAUSE_AFTER_ARM".into(), "1".into()));
            }
            let session_lock_path = {
                #[cfg(test)]
                {
                    cx.env
                        .text(super::session_lock::DESKTOP_LOCK_PATH_ENV)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(PathBuf::from)
                }
                #[cfg(not(test))]
                {
                    DesktopSessionLock::from_env(&cx.env).file_path().map(Path::to_path_buf)
                }
            };
            let spawn_spec = DesktopWorkerSpawn {
                program: verified_bin.path,
                args: prepared.args,
                env: child_env,
                pipe_stdin: prepared.stdin_payload.is_some(),
                host_id: cx.host_id.clone(),
                state_root: cx.state_root.clone(),
                state_dir: cx.state_dir.clone(),
                ad_home: ad_home.clone(),
                session_lock_path,
                spawn_gate: Some((Arc::clone(&cx.spawn_gate), cx.deadline)),
                use_release_guard: prepared.use_release_guard,
            };

            let gate_cancel = cx.cancel.clone();
            let gate_deadline = cx.deadline;
            #[cfg(test)]
            let pre_gate_hook = self.config.pre_gate_hook.clone();

            let spawn_res = tokio::task::spawn_blocking(move || {
                spawn_desktop_worker_gated(spawn_spec, |record| {
                    #[cfg(test)]
                    if let Some(hook) = pre_gate_hook.as_ref() {
                        hook(record);
                    }
                    #[cfg(not(test))]
                    let _ = record;

                    if *gate_cancel.borrow() {
                        return Err(PreReleaseAbort::Cancelled);
                    }
                    if Instant::now() >= gate_deadline {
                        return Err(PreReleaseAbort::TimedOut);
                    }
                    Ok(())
                })
            })
            .await;

            let worker = match spawn_res {
                Ok(Ok(worker)) => worker,
                Ok(Err(DesktopSpawnError::PreStart { code, message })) => {
                    tracing::debug!(op = op_action_name(&op), error = %message, "desktop worker pre-start abort");
                    if code == DesktopErrorCode::Revoked {
                        self.handles.clear();
                    }
                    return Err(DesktopEngineError::new(
                        code,
                        DesktopActionDisposition::NotDelivered,
                        fixed_public_error_message(code),
                    ));
                }
                Ok(Err(DesktopSpawnError::PostStart { code, message })) => {
                    tracing::debug!(op = op_action_name(&op), error = %message, "desktop worker post-start failure");
                    self.handles.clear();
                    return Err(DesktopEngineError::new(
                        code,
                        interrupted_disposition,
                        fixed_public_error_message(code),
                    ));
                }
                Err(_) => {
                    self.handles.clear();
                    return Err(DesktopEngineError::new(
                        DesktopErrorCode::CleanupPending,
                        interrupted_disposition,
                        "Desktop worker launch task terminated unexpectedly.",
                    ));
                }
            };

            let kill = Arc::clone(&worker.kill);
            #[cfg(all(test, target_os = "macos"))]
            if let Some(fixture) = &self.fixture {
                if fixture.pause_after_arm.load(std::sync::atomic::Ordering::SeqCst) {
                    assert!(fixture.armed_worker.set(Arc::clone(&kill)).is_ok());
                }
            }
            let mut child = worker.child;
            let verify_timeout = self.verify_timeout();

            // 6a. Check `cx.cancel` and `cx.deadline` BEFORE starting or writing a single byte to
            //     child `stdin` (`[BCU-09]`, Blocker #2/#16).
            if *cx.cancel.borrow() || Instant::now() >= cx.deadline {
                let is_cancel = *cx.cancel.borrow();
                drop(child.stdin.take());
                let kill_start = Instant::now();
                kill.kill_now();
                let (io_tx, io_rx) = oneshot::channel::<WorkerIoResult>();
                tokio::task::spawn_blocking(move || {
                    let _ = io_tx.send(collect_child_output(&mut child));
                });
                let reaped = tokio::time::timeout(verify_timeout, io_rx).await.is_ok();
                let remaining = verify_timeout.saturating_sub(kill_start.elapsed());
                let kill_verify = Arc::clone(&kill);
                let tree_res = tokio::task::spawn_blocking(move || kill_verify.verify_tree_empty(remaining)).await;
                let tree_ok = matches!(tree_res, Ok(Ok(())));
                let simulated_fail = self.should_simulate_cleanup_failure();
                self.handles.clear();
                if reaped && tree_ok && !simulated_fail {
                    if let Err(err) = kill.finalize_confirmed_exit(true) {
                        tracing::debug!(error = %err, "desktop worker finalize after immediate post-spawn cancel failed");
                        return Err(DesktopEngineError::new(
                            DesktopErrorCode::CleanupPending,
                            interrupted_disposition,
                            fixed_public_error_message(DesktopErrorCode::CleanupPending),
                        ));
                    }
                    let code = if is_cancel { DesktopErrorCode::Revoked } else { DesktopErrorCode::Timeout };
                    return Err(DesktopEngineError::new(
                        code,
                        interrupted_disposition,
                        fixed_public_error_message(code),
                    ));
                }
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::CleanupPending,
                    interrupted_disposition,
                    fixed_public_error_message(DesktopErrorCode::CleanupPending),
                ));
            }

            // 6b. Drive `SetText` stdin writing strictly in a separate background task (NEVER
            //     synchronously before racing `cx.cancel` / `cx.deadline`!), re-checking
            //     `cx.cancel` and `cx.deadline` BEFORE writing a single byte and between chunks
            //     (`[BCU-09]`, Blocker #2/#16).
            let stdin_task = match (child.stdin.take(), prepared.stdin_payload) {
                (Some(mut stdin), Some(payload)) => {
                    let stdin_cancel = cx.cancel.clone();
                    let stdin_deadline = cx.deadline;
                    Some(tokio::task::spawn_blocking(move || {
                        if *stdin_cancel.borrow() || Instant::now() >= stdin_deadline {
                            drop(stdin);
                            return;
                        }
                        for chunk in payload.chunks(4096) {
                            if *stdin_cancel.borrow() || Instant::now() >= stdin_deadline {
                                drop(stdin);
                                return;
                            }
                            if stdin.write_all(chunk).is_err() {
                                drop(stdin);
                                return;
                            }
                        }
                        if !*stdin_cancel.borrow() && Instant::now() < stdin_deadline {
                            let _ = stdin.flush();
                        }
                        drop(stdin);
                    }))
                }
                (Some(stdin), None) => {
                    drop(stdin);
                    None
                }
                _ => None,
            };

            let (io_tx, mut io_rx) = oneshot::channel::<WorkerIoResult>();
            tokio::task::spawn_blocking(move || {
                let res = collect_child_output(&mut child);
                let _ = io_tx.send(res);
            });

            // 7. Race completion against immediate cancellation and monotonic deadline.
            enum Race {
                Done(Result<WorkerIoResult, oneshot::error::RecvError>),
                Cancelled,
                TimedOut,
            }

            let race = tokio::select! {
                biased;
                _ = wait_for_cancel(&mut cx.cancel) => Race::Cancelled,
                _ = tokio::time::sleep_until(tokio::time::Instant::from_std(cx.deadline)) => Race::TimedOut,
                res = &mut io_rx => Race::Done(res),
            };

            match race {
                Race::Cancelled | Race::TimedOut => {
                    let is_cancel = matches!(race, Race::Cancelled);
                    let kill_start = Instant::now();
                    kill.kill_now();

                    // Wait for direct child reap + stdin writer exit (EPIPE after SIGKILL) + verify
                    // entire process group / Job Object is empty.
                    let reaped = tokio::time::timeout(verify_timeout, &mut io_rx).await.is_ok();
                    if let Some(stdin_handle) = stdin_task {
                        let rem = verify_timeout.saturating_sub(kill_start.elapsed());
                        let _ = tokio::time::timeout(rem, stdin_handle).await;
                    }
                    let remaining = verify_timeout.saturating_sub(kill_start.elapsed());
                    let kill_verify = Arc::clone(&kill);
                    let tree_res = tokio::task::spawn_blocking(move || kill_verify.verify_tree_empty(remaining)).await;
                    let tree_ok = matches!(tree_res, Ok(Ok(())));
                    let simulated_fail = self.should_simulate_cleanup_failure();

                    self.handles.clear();
                    if reaped && tree_ok && !simulated_fail {
                        if let Err(err) = kill.finalize_confirmed_exit(true) {
                            tracing::debug!(error = %err, "desktop worker finalize after cancel failed");
                            return Err(DesktopEngineError::new(
                                DesktopErrorCode::CleanupPending,
                                interrupted_disposition,
                                fixed_public_error_message(DesktopErrorCode::CleanupPending),
                            ));
                        }
                        let code = if is_cancel { DesktopErrorCode::Revoked } else { DesktopErrorCode::Timeout };
                        return Err(DesktopEngineError::new(
                            code,
                            interrupted_disposition,
                            fixed_public_error_message(code),
                        ));
                    }

                    if let Ok(Err(why)) = tree_res {
                        tracing::debug!(error = %why, "desktop worker tree verify failed");
                    }
                    Err(DesktopEngineError::new(
                        DesktopErrorCode::CleanupPending,
                        interrupted_disposition,
                        fixed_public_error_message(DesktopErrorCode::CleanupPending),
                    ))
                }
                Race::Done(io_res) => {
                    if let Some(stdin_handle) = stdin_task {
                        let _ = tokio::time::timeout(verify_timeout, stdin_handle).await;
                    }

                    // Confirm zero stray descendants even after normal child exit.
                    let kill_check = Arc::clone(&kill);
                    let stray_res =
                        tokio::task::spawn_blocking(move || kill_check.ensure_no_stray_descendants(verify_timeout))
                            .await;
                    if !matches!(stray_res, Ok(Ok(()))) {
                        self.handles.clear();
                        if let Ok(Err(why)) = stray_res {
                            tracing::debug!(error = %why, "desktop worker left stray descendants");
                        }
                        return Err(DesktopEngineError::new(
                            DesktopErrorCode::CleanupPending,
                            interrupted_disposition,
                            fixed_public_error_message(DesktopErrorCode::CleanupPending),
                        ));
                    }

                    // Late-completion race: if cancellation arrived right as child exited, discard
                    // output, clean up `ad-home` & handles, and report Revoked.
                    if *cx.cancel.borrow() {
                        self.handles.clear();
                        if let Err(err) = kill.finalize_confirmed_exit(true) {
                            tracing::debug!(error = %err, "desktop worker finalize after late cancel failed");
                            return Err(DesktopEngineError::new(
                                DesktopErrorCode::CleanupPending,
                                interrupted_disposition,
                                fixed_public_error_message(DesktopErrorCode::CleanupPending),
                            ));
                        }
                        return Err(DesktopEngineError::new(
                            DesktopErrorCode::Revoked,
                            interrupted_disposition,
                            fixed_public_error_message(DesktopErrorCode::Revoked),
                        ));
                    }

                    let io = match io_res {
                        Ok(io) => io,
                        Err(_) => {
                            let _ = kill.finalize_confirmed_exit(true);
                            return Err(DesktopEngineError::new(
                                DesktopErrorCode::CleanupPending,
                                interrupted_disposition,
                                "Desktop worker I/O task terminated unexpectedly.",
                            ));
                        }
                    };

                    #[cfg(all(test, target_os = "macos"))]
                    if let Some(fixture) = &self.fixture {
                        if matches!(op, DesktopOp::SetText { .. }) && !io.stdout_exceeded {
                            // Retain only the fixed reason bit, never the payload.
                            let refused = serde_json::from_slice::<Value>(&io.stdout).is_ok_and(|receipt| {
                                let error = &receipt["error"];
                                fixture.ax_mismatch.store(
                                    receipt["ok"] == false
                                        && error["code"] == "ACTION_FAILED"
                                        && error["message"] == "Post-action state does not match the requested change",
                                    std::sync::atomic::Ordering::SeqCst,
                                );
                                receipt["ok"] == false
                                    && error["code"] == "STALE_TARGET"
                                    && error["details"]["kind"] == "cf4_target"
                                    && error["details"]["reason"] == "focus_changed"
                            });
                            fixture.field_change_refused.store(refused, std::sync::atomic::Ordering::SeqCst);
                        }
                        if matches!(op, DesktopOp::Screenshot { .. })
                            && fixture.pause.load(std::sync::atomic::Ordering::SeqCst)
                        {
                            fixture.secure_field_refused_before_capture.store(
                                !io.stdout_exceeded
                                    && secure_field_refused_before_capture(&ad_home.join("tmp"), &io.stdout),
                                std::sync::atomic::Ordering::SeqCst,
                            );
                        }
                    }
                    let target_label = format_target_label(&cx.host_label, cx.session_label.as_deref());
                    let parsed = parse_worker_reply(
                        &self.handles,
                        &scope,
                        cx.browser_pid,
                        &op,
                        prepared.bound_target.as_ref(),
                        target_label,
                        io,
                    );

                    // Invalidate stale frames & element handles for the mutated window after any
                    // mutating desktop action (`T-1929` §3.4: frames are single-use and invalidated
                    // after any desktop mutation).
                    if is_mutating_op(&op) {
                        if let Some(bt) = prepared.bound_target.as_ref() {
                            if !bt.pid_birth_tag.is_empty() && !bt.window_id.is_empty() {
                                self.handles.invalidate_window_observations(&scope, &bt.pid_birth_tag, &bt.window_id);
                            }
                        }
                    }

                    // Clean up per-lease `ad-home` on ANY error while preserving active-lease
                    // `ad-home` only for successful ops within the current lease generation
                    // (`[BCU-09]`, Blocker #11).
                    let remove_ad_home = parsed.is_err();
                    if let Err(err) = kill.finalize_confirmed_exit(remove_ad_home) {
                        tracing::debug!(error = %err, "desktop worker finalize failed");
                        return Err(DesktopEngineError::new(
                            DesktopErrorCode::CleanupPending,
                            interrupted_disposition,
                            fixed_public_error_message(DesktopErrorCode::CleanupPending),
                        ));
                    }

                    parsed
                }
            }
        })
    }
}

async fn wait_for_cancel(cancel: &mut tokio::sync::watch::Receiver<bool>) {
    if *cancel.borrow() {
        return;
    }
    loop {
        if cancel.changed().await.is_err() {
            // Sender dropped without setting true: wait indefinitely so completion/deadline wins.
            std::future::pending::<()>().await;
        }
        if *cancel.borrow() {
            return;
        }
    }
}

fn normalize_expected_os(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "darwin" | "macos" => "macos".to_owned(),
        other => other.to_owned(),
    }
}

fn normalize_expected_arch(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "arm64" | "aarch64" => "aarch64".to_owned(),
        "x64" | "amd64" | "x86_64" => "x86_64".to_owned(),
        other => other.to_owned(),
    }
}

/// Validates the strict typed JSON response of `agent-desktop version` (`[BCU-09]`, `T-1868`) run
/// strictly against a manifest-verified CF4-patched helper binary.
///
/// Requires exit status 0 AND the exact `agent-desktop v1.4.1` envelope:
/// `{ "ok": true, "command": "version", "data": { "version": "<semver>", "os": "<os>", "target": "<arch>" } }`.
/// Any inert `echo ok` / `exit 0` / `{}` / `{"ok": true}` / wrong-platform script fails closed!
#[cfg(all(test, unix))]
fn validate_self_test_output(
    io: &WorkerIoResult,
    expected_os: &str,
    expected_arch: &str,
) -> Result<Option<String>, DesktopEngineError> {
    validate_self_test_output_with_features(io, expected_os, expected_arch).map(|(v, _)| v)
}

fn validate_self_test_output_with_features(
    io: &WorkerIoResult,
    expected_os: &str,
    expected_arch: &str,
) -> Result<(Option<String>, HelperFeatures), DesktopEngineError> {
    let fail = || {
        DesktopEngineError::new(
            DesktopErrorCode::Unsupported,
            DesktopActionDisposition::NotDelivered,
            "Computer Use engine failed reviewed self-test verification.",
        )
    };
    let Ok(status) = &io.status else {
        return Err(fail());
    };
    if !status.success() || io.stdout_exceeded {
        tracing::debug!(exit_code = status.code(), stdout_exceeded = io.stdout_exceeded, "self-test failed exit/size");
        return Err(fail());
    }
    let Ok(root) = serde_json::from_slice::<Value>(&io.stdout) else {
        return Err(fail());
    };
    if root.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(fail());
    }
    if root.get("command").and_then(Value::as_str) != Some("version") {
        return Err(fail());
    }
    let Some(data) = root.get("data").filter(|v| v.is_object()) else {
        return Err(fail());
    };
    if data.get("version").and_then(Value::as_str) != Some("1.4.1") {
        return Err(fail());
    }
    let Some(reported_os) = str_field(data, &["os"]).map(|s| normalize_expected_os(&s)) else {
        return Err(fail());
    };
    let Some(reported_arch) = str_field(data, &["target", "arch"]).map(|s| normalize_expected_arch(&s)) else {
        return Err(fail());
    };
    if reported_os != normalize_expected_os(expected_os) || reported_arch != normalize_expected_arch(expected_arch) {
        tracing::debug!(
            reported_os = %reported_os,
            expected_os = %expected_os,
            reported_arch = %reported_arch,
            expected_arch = %expected_arch,
            "self-test platform mismatch"
        );
        return Err(fail());
    }
    let features = if !matches!(expected_os, "macos" | "linux")
        || data.get("cf4PatchRevision").is_some()
        || data.get("cf4Features").is_some()
    {
        let list = data.get("cf4Features").and_then(Value::as_array).ok_or_else(fail)?;
        let names = list.iter().map(|v| v.as_str().map(str::to_owned)).collect::<Option<Vec<_>>>().ok_or_else(fail)?;
        if data.get("cf4PatchRevision").and_then(Value::as_u64) != Some(u64::from(policy::REVIEWED_PATCH_REVISION))
            || !policy::reviewed_features_for_os(expected_os, &names)
        {
            return Err(fail());
        }
        HelperFeatures::from_manifest(Some(policy::REVIEWED_PATCH_REVISION), &names)
    } else {
        HelperFeatures::default()
    };
    Ok((Some("1.4.1".to_owned()), features))
}

fn current_exe_path(config: &AgentDesktopConfig) -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(exe) = &config.current_exe_override {
        return Some(exe.clone());
    }
    #[cfg(not(test))]
    let _ = config;
    std::env::current_exe().ok()
}

/// Resolves the candidate binary path strictly WITHOUT blind `PATH` discovery (`[BCU-09]`,
/// `T-1868`). Returns `(candidate_path, is_explicit_override)`.
///
/// Strict precedence:
/// 1. `config.binary_override` (explicit override; never falls through)
/// 2. `CF4_AGENT_DESKTOP_BIN` (explicit env path; never falls through)
/// 3. `<cf_home>/runtime/agent-desktop[.exe]` (used if present on disk or if `cf_home` is
///    non-absolute so tampered/relative overrides fail closed instead of falling through)
/// 4. Bundled sibling `agent-desktop[.exe]` next to `std::env::current_exe()` (macOS `.app`
///    `Contents/MacOS/agent-desktop` or remote host `<release_dir>/agent-desktop`)
fn candidate_binary_path(config: &AgentDesktopConfig, env: &Env) -> Option<(PathBuf, bool)> {
    if let Some(override_bin) = &config.binary_override {
        return Some((override_bin.clone(), true));
    }
    if let Some(env_bin) = env.text(AGENT_DESKTOP_BIN_ENV).map(str::trim).filter(|s| !s.is_empty()) {
        return Some((PathBuf::from(env_bin), false));
    }
    let bin_name = if cfg!(windows) { "agent-desktop.exe" } else { "agent-desktop" };
    let runtime_candidate = env.cf_home().map(|cf_home| cf_home.join("runtime").join(bin_name));
    if let Some(ref runtime_bin) = runtime_candidate {
        // Non-absolute `CONSENSFLOW4_HOME` or an existing runtime binary (even if unmanifested
        // or tampered) MUST fail closed rather than silently falling back to a bundled sibling.
        if !runtime_bin.is_absolute() || std::fs::symlink_metadata(runtime_bin).is_ok() {
            return Some((runtime_bin.clone(), false));
        }
    }
    if let Some(sibling) = current_exe_path(config)
        .and_then(|exe| exe.parent().map(|dir| dir.join(bin_name)))
        .filter(|p| p.is_absolute() && std::fs::symlink_metadata(p).is_ok())
    {
        return Some((sibling, false));
    }
    runtime_candidate.map(|p| (p, false))
}

/// Discovers ONLY a reviewed compatible `agent-desktop` executable (NEVER searches `PATH`!):
/// 1. Explicit `config.binary_override` (verifying sibling manifest if present, and ALWAYS
///    requiring sibling manifest when `require_manifest_for_override` is `true`, e.g. `self_test`)
/// 2. Explicit `CF4_AGENT_DESKTOP_BIN` ONLY with a verified sibling `.manifest.json` + matching SHA-256
/// 3. Managed `<cf_home>/runtime/agent-desktop[.exe]` ONLY with a verified sibling
///    `<cf_home>/runtime/agent-desktop.manifest.json` + matching SHA-256
/// 4. Bundled sibling `agent-desktop[.exe]` next to `std::env::current_exe()` ONLY with a verified
///    sibling or macOS `.app` `Contents/Resources/agent-desktop.manifest.json` + matching SHA-256
pub(crate) fn discover_reviewed_binary(
    config: &AgentDesktopConfig,
    env: &Env,
    expected_os: &str,
    require_manifest_for_override: bool,
) -> Option<VerifiedHelperBinary> {
    let (candidate, is_override) = candidate_binary_path(config, env)?;
    let require_manifest = !is_override || require_manifest_for_override;
    verify_reviewed_binary(&candidate, expected_os, require_manifest)
}

/// Convenience path-only wrapper over [`discover_reviewed_binary`].
#[cfg(all(test, unix))]
pub(crate) fn discover_binary(config: &AgentDesktopConfig, env: &Env) -> Option<PathBuf> {
    discover_reviewed_binary(config, env, std::env::consts::OS, false).map(|v| v.path)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HelperManifestResolution {
    Found(PathBuf),
    Missing,
    Forbidden,
}

/// Returns `Some(contents_dir)` when `binary` lies inside a macOS `.app` bundle's
/// `.../Contents/MacOS/` directory (either parented by a `.app` directory or beside `Contents/Info.plist`).
fn macos_app_contents_dir_for_binary(binary: &Path) -> Option<PathBuf> {
    let macos_dir = binary.parent()?;
    if macos_dir.file_name().is_none_or(|name| name != "MacOS") {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name().is_none_or(|name| name != "Contents") {
        return None;
    }
    let is_app_dir =
        contents_dir.parent().and_then(|p| p.extension()).is_some_and(|ext| ext.eq_ignore_ascii_case("app"));
    let has_plist = std::fs::symlink_metadata(contents_dir.join("Info.plist")).is_ok();
    (is_app_dir || has_plist).then(|| contents_dir.to_path_buf())
}

fn has_stray_macos_dir_manifest(binary: &Path) -> bool {
    let Some(dir) = binary.parent() else {
        return false;
    };
    if std::fs::symlink_metadata(dir.join("agent-desktop.manifest.json")).is_ok() {
        return true;
    }
    if let Some(stem) = binary.file_stem().and_then(|s| s.to_str()).filter(|s| !s.is_empty()) {
        if std::fs::symlink_metadata(dir.join(format!("{stem}.manifest.json"))).is_ok() {
            return true;
        }
    }
    false
}

fn resolve_macos_app_manifest(binary: &Path, contents_dir: &Path) -> HelperManifestResolution {
    // Reject indirect/symlinked helper binaries inside `.app/Contents/MacOS/` BEFORE canonicalization,
    // reject any stray `.manifest.json` inside `Contents/MacOS/` (Apple TN2206), and accept ONLY
    // `Contents/Resources/agent-desktop.manifest.json` beside a real `Contents/Info.plist`.
    let Ok(bin_meta) = std::fs::symlink_metadata(binary) else {
        return HelperManifestResolution::Forbidden;
    };
    if bin_meta.file_type().is_symlink() || !bin_meta.is_file() {
        return HelperManifestResolution::Forbidden;
    }
    if has_stray_macos_dir_manifest(binary) {
        return HelperManifestResolution::Forbidden;
    }
    let info_plist = contents_dir.join("Info.plist");
    let resources_dir = contents_dir.join("Resources");
    if !std::fs::symlink_metadata(&info_plist).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file())
        || !std::fs::symlink_metadata(&resources_dir).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
    {
        return HelperManifestResolution::Forbidden;
    }
    let bundle_manifest = resources_dir.join("agent-desktop.manifest.json");
    if std::fs::symlink_metadata(&bundle_manifest).is_ok() {
        HelperManifestResolution::Found(bundle_manifest)
    } else {
        HelperManifestResolution::Missing
    }
}

fn standalone_sibling_manifest_path(binary: &Path) -> HelperManifestResolution {
    let Some(dir) = binary.parent() else {
        return HelperManifestResolution::Missing;
    };
    if let Some(stem) = binary.file_stem().and_then(|s| s.to_str()).filter(|s| !s.is_empty()) {
        let exact = dir.join(format!("{stem}.manifest.json"));
        if std::fs::symlink_metadata(&exact).is_ok() {
            return HelperManifestResolution::Found(exact);
        }
    }
    let canonical = dir.join("agent-desktop.manifest.json");
    if std::fs::symlink_metadata(&canonical).is_ok() {
        return HelperManifestResolution::Found(canonical);
    }
    HelperManifestResolution::Missing
}

/// Resolves the reviewed manifest path for `candidate`, enforcing macOS `.app` bundle layout rules
/// BEFORE canonicalization (refusing symlinked `.app` helpers and stray `Contents/MacOS/*.manifest.json`,
/// accepting ONLY `Contents/Resources/agent-desktop.manifest.json` for `.app` bundles and sibling
/// manifests ONLY for standalone binaries).
fn resolve_canonical_helper_and_manifest(path: &Path) -> Option<(PathBuf, HelperManifestResolution)> {
    if !path.is_absolute() {
        return None;
    }
    if let Some(contents_dir) = macos_app_contents_dir_for_binary(path) {
        let pre_res = resolve_macos_app_manifest(path, &contents_dir);
        if pre_res == HelperManifestResolution::Forbidden {
            return Some((path.to_path_buf(), HelperManifestResolution::Forbidden));
        }
        let canonical = std::fs::canonicalize(path).ok()?;
        let Some(canon_contents) = macos_app_contents_dir_for_binary(&canonical) else {
            return Some((canonical, HelperManifestResolution::Forbidden));
        };
        let canon_res = resolve_macos_app_manifest(&canonical, &canon_contents);
        return Some((canonical, canon_res));
    }
    let canonical = std::fs::canonicalize(path).ok()?;
    if let Some(canon_contents) = macos_app_contents_dir_for_binary(&canonical) {
        let canon_res = resolve_macos_app_manifest(&canonical, &canon_contents);
        return Some((canonical, canon_res));
    }
    let res = standalone_sibling_manifest_path(&canonical);
    Some((canonical, res))
}

/// Requires `path` to be an explicit ABSOLUTE path, enforces macOS `.app` bundle layout BEFORE
/// canonicalization, canonicalizes (`std::fs::canonicalize`) BEFORE hashing and manifest
/// verification, and returns ONLY the exact canonicalized absolute `PathBuf` (`[BCU-09]`,
/// Blocker #8, `T-1868`).
///
/// Bare relative filenames (e.g. `CF4_AGENT_DESKTOP_BIN=my-helper`) or relative paths are ALWAYS
/// refused so a working-directory fixture can never pass SHA-256 while `Command::new` launches a
/// different binary via `PATH`.
fn verify_reviewed_binary(path: &Path, expected_os: &str, require_manifest: bool) -> Option<VerifiedHelperBinary> {
    let (canonical, manifest_res) = resolve_canonical_helper_and_manifest(path)?;
    if manifest_res == HelperManifestResolution::Forbidden {
        return None;
    }
    if !canonical.is_absolute() || !is_valid_executable(&canonical) {
        return None;
    }
    let meta = std::fs::metadata(&canonical).ok()?;
    let size_bytes = meta.len();
    let mtime_ns =
        meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    let binary_sha256 = sha256_file_hex(&canonical).ok()?;

    let manifest_path = match manifest_res {
        HelperManifestResolution::Found(mp) => mp,
        HelperManifestResolution::Missing => {
            if require_manifest {
                return None;
            }
            return Some(VerifiedHelperBinary {
                path: canonical,
                manifest_path: None,
                binary_sha256,
                manifest_sha256: None,
                features: HelperFeatures::default(),
                size_bytes,
                mtime_ns,
            });
        }
        HelperManifestResolution::Forbidden => return None,
    };

    let (manifest, manifest_sha256) = read_and_verify_manifest(&manifest_path, expected_os, &binary_sha256)?;
    let features = HelperFeatures::from_manifest(manifest.cf4_patch_revision, &manifest.features);

    Some(VerifiedHelperBinary {
        path: canonical,
        manifest_path: Some(manifest_path),
        binary_sha256,
        manifest_sha256: Some(manifest_sha256),
        features,
        size_bytes,
        mtime_ns,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManifestPolicyMode {
    /// Runtime helper launch and same-release CI archive verification: requires an exact match
    /// against this build's `REVIEWED_PATCH_REVISION` and reviewed feature set.
    SameRelease,
    /// Forward-compatible check used by an older installed macOS app verifying a newer update
    /// bundle: refuses patch-revision downgrades below this build's `REVIEWED_PATCH_REVISION`,
    /// enforces exact features when the revision matches this build, and accepts newer patch
    /// revisions and additive schema versions/features (validated strictly by the new release at
    /// runtime).
    UpdateCandidate,
}

/// Validates raw `agent-desktop.manifest.json` bytes against `expected_binary_sha256` and returns
/// the lowercase hex SHA-256 of the manifest bytes on success.
pub fn validate_agent_desktop_manifest_bytes(bytes: &[u8], expected_binary_sha256: &str) -> Result<String, String> {
    // The release checker also verifies macOS archives on Linux.
    validate_agent_desktop_manifest_bytes_for_os("macos", bytes, expected_binary_sha256)
}

pub fn validate_agent_desktop_manifest_bytes_for_os(
    expected_os: &str,
    bytes: &[u8],
    expected_binary_sha256: &str,
) -> Result<String, String> {
    validate_agent_desktop_manifest_bytes_inner(
        expected_os,
        bytes,
        expected_binary_sha256,
        ManifestPolicyMode::SameRelease,
    )
}

/// Forward-compatible variant of [`validate_agent_desktop_manifest_bytes_for_os`] for an older
/// installed app verifying a newer update bundle before swapping it into place.
pub fn validate_agent_desktop_manifest_bytes_for_update(
    expected_os: &str,
    bytes: &[u8],
    expected_binary_sha256: &str,
) -> Result<String, String> {
    validate_agent_desktop_manifest_bytes_inner(
        expected_os,
        bytes,
        expected_binary_sha256,
        ManifestPolicyMode::UpdateCandidate,
    )
}

fn valid_future_feature_list(features: &[String]) -> bool {
    let mut seen = HashSet::with_capacity(features.len());
    features.iter().all(|name| {
        !name.is_empty() && name.trim() == name && !name.chars().any(char::is_control) && seen.insert(name.as_str())
    })
}

fn validate_agent_desktop_manifest_bytes_inner(
    expected_os: &str,
    bytes: &[u8],
    expected_binary_sha256: &str,
    mode: ManifestPolicyMode,
) -> Result<String, String> {
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_HELPER_MANIFEST_BYTES {
        return Err(format!("agent-desktop manifest exceeds {MAX_HELPER_MANIFEST_BYTES} bytes"));
    }
    let manifest_sha256 = hex_lower(&Sha256::digest(bytes));
    let parsed: AgentDesktopManifest =
        serde_json::from_slice(bytes).map_err(|e| format!("agent-desktop manifest is not valid JSON: {e}"))?;
    match mode {
        ManifestPolicyMode::SameRelease => {
            if parsed.schema_version != 1 {
                return Err(format!("agent-desktop manifest schemaVersion is {}, expected 1", parsed.schema_version));
            }
        }
        ManifestPolicyMode::UpdateCandidate => {
            if parsed.schema_version < 1 {
                return Err(format!(
                    "agent-desktop manifest schemaVersion is {}, expected >= 1",
                    parsed.schema_version
                ));
            }
        }
    }
    if !parsed.cf4_reviewed {
        return Err("agent-desktop manifest cf4Reviewed must be true".to_owned());
    }
    if !parsed.mac_legacy_sweep_removed {
        return Err("agent-desktop manifest macLegacySweepRemoved must be true".to_owned());
    }
    match mode {
        ManifestPolicyMode::SameRelease => {
            // Only older Unix installations predate revisioned manifests.
            if (!matches!(expected_os, "macos" | "linux")
                || parsed.cf4_patch_revision.is_some()
                || !parsed.features.is_empty())
                && (parsed.cf4_patch_revision != Some(policy::REVIEWED_PATCH_REVISION)
                    || !policy::reviewed_features_for_os(expected_os, &parsed.features))
            {
                return Err("agent-desktop manifest contains an unreviewed patch or feature set".to_owned());
            }
        }
        ManifestPolicyMode::UpdateCandidate => {
            let Some(rev) = parsed.cf4_patch_revision else {
                return Err("agent-desktop manifest is missing cf4PatchRevision".to_owned());
            };
            if rev < policy::REVIEWED_PATCH_REVISION {
                return Err(format!(
                    "agent-desktop manifest patch revision {rev} is older than installed revision {}",
                    policy::REVIEWED_PATCH_REVISION
                ));
            }
            if rev == policy::REVIEWED_PATCH_REVISION {
                if !policy::reviewed_features_for_os(expected_os, &parsed.features) {
                    return Err("agent-desktop manifest contains an unreviewed patch or feature set".to_owned());
                }
            } else if !valid_future_feature_list(&parsed.features) {
                return Err("agent-desktop manifest contains invalid feature entries".to_owned());
            }
        }
    }
    let declared = parsed.sha256.trim();
    if declared.len() != 64
        || !declared.bytes().all(|b| b.is_ascii_hexdigit())
        || !declared.eq_ignore_ascii_case(expected_binary_sha256)
    {
        let binary = if expected_os == "macos" { "Contents/MacOS/agent-desktop" } else { "agent-desktop binary" };
        return Err(format!("agent-desktop manifest sha256 does not match {binary}"));
    }
    Ok(manifest_sha256)
}

/// Validates a macOS `.app` bundle's `Contents/Resources/agent-desktop.manifest.json` against its
/// signed `Contents/MacOS/agent-desktop` executable and refuses any stray manifest under
/// `Contents/MacOS/` (Apple TN2206). Requires exact same-release patch revision and feature set.
pub fn verify_macos_app_agent_desktop_manifest(bundle: &Path) -> Result<(), String> {
    verify_macos_app_agent_desktop_manifest_inner(bundle, ManifestPolicyMode::SameRelease)
}

/// Forward-compatible macOS `.app` bundle check for the in-app updater verifying a newer release
/// candidate before swapping it into place: refuses stray `Contents/MacOS/` manifests, sha256
/// mismatches, unreviewed flags, and patch-revision downgrades, while accepting newer patch
/// revisions and additive schema versions/features.
pub fn verify_macos_app_agent_desktop_manifest_for_update(bundle: &Path) -> Result<(), String> {
    verify_macos_app_agent_desktop_manifest_inner(bundle, ManifestPolicyMode::UpdateCandidate)
}

fn verify_macos_app_agent_desktop_manifest_inner(bundle: &Path, mode: ManifestPolicyMode) -> Result<(), String> {
    let stray = bundle.join("Contents/MacOS/agent-desktop.manifest.json");
    if std::fs::symlink_metadata(&stray).is_ok() {
        return Err("Contents/MacOS/agent-desktop.manifest.json is forbidden in a macOS .app bundle".to_owned());
    }
    let binary = bundle.join("Contents/MacOS/agent-desktop");
    let bin_meta = std::fs::symlink_metadata(&binary)
        .map_err(|e| format!("Contents/MacOS/agent-desktop could not be read: {e}"))?;
    if bin_meta.file_type().is_symlink() || !bin_meta.is_file() {
        return Err("Contents/MacOS/agent-desktop must be a regular file".to_owned());
    }
    let manifest = bundle.join("Contents/Resources/agent-desktop.manifest.json");
    let manifest_meta = std::fs::symlink_metadata(&manifest)
        .map_err(|_| "The update is missing Contents/Resources/agent-desktop.manifest.json.".to_owned())?;
    if manifest_meta.file_type().is_symlink() || !manifest_meta.is_file() {
        return Err("Contents/Resources/agent-desktop.manifest.json must be a regular file.".to_owned());
    }
    if manifest_meta.len() > MAX_HELPER_MANIFEST_BYTES {
        return Err(format!(
            "Contents/Resources/agent-desktop.manifest.json exceeds {MAX_HELPER_MANIFEST_BYTES} bytes."
        ));
    }
    let expected_sha =
        sha256_file_hex(&binary).map_err(|e| format!("Contents/MacOS/agent-desktop could not be hashed: {e}"))?;
    let bytes = std::fs::read(&manifest)
        .map_err(|e| format!("Contents/Resources/agent-desktop.manifest.json could not be read: {e}"))?;
    let _ = validate_agent_desktop_manifest_bytes_inner("macos", &bytes, &expected_sha, mode)?;
    Ok(())
}

fn read_and_verify_manifest(
    manifest_path: &Path,
    expected_os: &str,
    expected_binary_sha256: &str,
) -> Option<(AgentDesktopManifest, String)> {
    let meta = std::fs::symlink_metadata(manifest_path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_HELPER_MANIFEST_BYTES {
        return None;
    }
    let bytes = std::fs::read(manifest_path).ok()?;
    let manifest_sha256 =
        validate_agent_desktop_manifest_bytes_for_os(expected_os, &bytes, expected_binary_sha256).ok()?;
    let parsed: AgentDesktopManifest = serde_json::from_slice(&bytes).ok()?;
    Some((parsed, manifest_sha256))
}

fn compute_runtime_fingerprint(config: &AgentDesktopConfig, env: &Env) -> String {
    let Some((candidate, is_override)) = candidate_binary_path(config, env) else {
        return "missing".to_owned();
    };
    if !candidate.is_absolute() {
        return format!("path={};non-absolute-refused", candidate.display());
    }
    let Some((canonical, manifest_res)) = resolve_canonical_helper_and_manifest(&candidate) else {
        return format!("path={};missing", candidate.display());
    };
    if manifest_res == HelperManifestResolution::Forbidden {
        return format!("path={};manifest=forbidden;verified=false", canonical.display());
    }
    let meta = match std::fs::metadata(&canonical) {
        Ok(m) if m.is_file() => m,
        _ => return format!("path={};missing", canonical.display()),
    };
    let size = meta.len();
    let mtime_ns =
        meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    let bin_sha = sha256_file_hex(&canonical).unwrap_or_else(|_| "unreadable".to_owned());
    let manifest_part = match manifest_res {
        HelperManifestResolution::Found(mp) => {
            let msha = sha256_file_hex(&mp).unwrap_or_else(|_| "unreadable".to_owned());
            let mvalid = read_and_verify_manifest(&mp, std::env::consts::OS, &bin_sha).is_some();
            format!("manifest={};msha={msha};mvalid={mvalid}", mp.display())
        }
        HelperManifestResolution::Missing => "manifest=none".to_owned(),
        HelperManifestResolution::Forbidden => "manifest=forbidden".to_owned(),
    };
    let verified = verify_reviewed_binary(&candidate, std::env::consts::OS, !is_override).is_some();
    format!(
        "path={};size={size};mtime={mtime_ns};sha256={bin_sha};{manifest_part};verified={verified}",
        canonical.display()
    )
}

#[cfg(all(test, unix))]
thread_local! {
    static SHA256_FILE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(all(test, unix))]
pub(crate) fn reset_sha256_file_call_count() {
    SHA256_FILE_CALLS.with(|c| c.set(0));
}

#[cfg(all(test, unix))]
pub(crate) fn sha256_file_call_count() -> usize {
    SHA256_FILE_CALLS.with(std::cell::Cell::get)
}

pub(crate) fn sha256_file_hex(path: &Path) -> std::io::Result<String> {
    #[cfg(all(test, unix))]
    SHA256_FILE_CALLS.with(|c| c.set(c.get().saturating_add(1)));

    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Test helper that computes the real SHA-256 of `binary_path` and writes a matching reviewed
/// sibling `<stem>.manifest.json`.
#[cfg(test)]
#[cfg(unix)]
#[allow(clippy::expect_used)]
pub(crate) fn write_reviewed_manifest(binary_path: &Path) -> PathBuf {
    let sha256 = sha256_file_hex(binary_path).expect("compute binary sha256");
    let stem = binary_path.file_stem().and_then(|s| s.to_str()).unwrap_or("agent-desktop");
    let manifest_path = binary_path.parent().expect("binary parent dir").join(format!("{stem}.manifest.json"));
    let manifest = AgentDesktopManifest {
        schema_version: 1,
        cf4_reviewed: true,
        mac_legacy_sweep_removed: true,
        cf4_patch_revision: None,
        features: Vec::new(),
        sha256,
    };
    let encoded = serde_json::to_vec_pretty(&manifest).expect("encode manifest");
    std::fs::write(&manifest_path, encoded).expect("write manifest");
    manifest_path
}

fn is_valid_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Constructs a strictly whitelisted child environment stripping ALL `CF4_*`, harness tokens, API
/// keys, and proxy variables, setting `AGENT_DESKTOP_HOME`, `DO_NOT_TRACK=1`, and pinning
/// `TMPDIR` / `TEMP` inside `<ad_home>/tmp` so screenshot temp files never touch `/tmp` (`T-1929` §3.4).
pub(crate) fn build_clean_child_env(host_env: &Env, ad_home: &Path) -> Vec<(OsString, OsString)> {
    let mut out = Vec::new();
    for (k, v) in host_env.iter() {
        let Some(key) = k.to_str() else {
            continue;
        };
        if key == PARENT_LIVENESS_FD_ENV || key.starts_with("CF4_") || key.starts_with("CONSENSFLOW") {
            continue;
        }
        if key.eq_ignore_ascii_case("TMPDIR") || key.eq_ignore_ascii_case("TEMP") || key.eq_ignore_ascii_case("TMP") {
            continue;
        }
        if is_whitelisted_env_key(key) {
            out.push((OsString::from(key), v.to_os_string()));
        }
    }
    let tmp_dir = ad_home.join("tmp");
    out.push((OsString::from("TMPDIR"), tmp_dir.as_os_str().to_os_string()));
    #[cfg(windows)]
    {
        out.push((OsString::from("TEMP"), tmp_dir.as_os_str().to_os_string()));
        out.push((OsString::from("TMP"), tmp_dir.as_os_str().to_os_string()));
    }
    out.push((OsString::from("AGENT_DESKTOP_HOME"), ad_home.as_os_str().to_os_string()));
    out.push((OsString::from("DO_NOT_TRACK"), OsString::from("1")));
    out
}

fn is_whitelisted_env_key(key: &str) -> bool {
    let exact = |candidate: &str| {
        #[cfg(windows)]
        {
            key.eq_ignore_ascii_case(candidate)
        }
        #[cfg(not(windows))]
        {
            key == candidate
        }
    };

    if exact("PATH")
        || exact("HOME")
        || exact("USERPROFILE")
        || exact("TMPDIR")
        || exact("TEMP")
        || exact("LANG")
        || key.starts_with("LC_")
    {
        return true;
    }
    #[cfg(target_os = "linux")]
    if matches!(key, "DISPLAY" | "WAYLAND_DISPLAY" | "XAUTHORITY") {
        return true;
    }
    #[cfg(windows)]
    if exact("SystemRoot")
        || exact("WINDIR")
        || exact("APPDATA")
        || exact("LOCALAPPDATA")
        || exact("PATHEXT")
        || exact("COMSPEC")
    {
        return true;
    }
    false
}

struct PreparedCommand {
    args: Vec<OsString>,
    stdin_payload: Option<Vec<u8>>,
    extra_env: Vec<(OsString, OsString)>,
    bound_target: Option<super::handles::BoundHandle>,
    use_release_guard: bool,
}

/// Normalizes and validates an element reference for `snapshot_id` into the exact executable
/// `agent-desktop v1.4.1` qualified ref (`@<snapshot_id>:<local>`), failing closed on missing
/// components, cross-snapshot prefixes, or over-long qualified tokens.
pub(super) fn qualify_snapshot_element_ref(
    snapshot_id: &str,
    raw_ref: &str,
    error_code: DesktopErrorCode,
    message: &'static str,
) -> Result<String, DesktopEngineError> {
    let fail = || DesktopEngineError::new(error_code, DesktopActionDisposition::NotDelivered, message);
    if !is_safe_target_field(snapshot_id) || !is_safe_target_field(raw_ref) {
        return Err(fail());
    }
    let expected_prefix = format!("@{snapshot_id}:");
    let qualified = if let Some(local) = raw_ref.strip_prefix(&expected_prefix) {
        if local.is_empty() {
            return Err(fail());
        }
        raw_ref.to_owned()
    } else if raw_ref.starts_with('@') && raw_ref.contains(':') {
        // Explicit snapshot prefix naming a different snapshot -> fail closed!
        return Err(fail());
    } else {
        let local = raw_ref.strip_prefix('@').unwrap_or(raw_ref);
        if local.is_empty() {
            return Err(fail());
        }
        format!("@{snapshot_id}:{local}")
    };
    if !is_safe_target_field(&qualified) {
        return Err(fail());
    }
    Ok(qualified)
}

/// Formats a qualified `agent-desktop v1.4.1` element reference (`@<snapshot_id>:e<N>`) from a
/// bound element handle, failing closed on missing snapshot binding or cross-snapshot mismatch.
fn qualified_element_ref(bound: &super::handles::BoundHandle) -> Result<String, DesktopEngineError> {
    let Some(snapshot_id) = bound.snapshot_id.as_deref() else {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::StaleTarget,
            DesktopActionDisposition::NotDelivered,
            "Desktop target handle is stale or invalid; list windows or inspect the window again.",
        ));
    };
    qualify_snapshot_element_ref(
        snapshot_id,
        bound.raw_ref.as_str(),
        DesktopErrorCode::StaleTarget,
        "Desktop target handle is stale or invalid; list windows or inspect the window again.",
    )
}

/// Exact `agent-desktop v1.4.1` CLI subcommand name corresponding to `op`.
fn expected_op_command(op: &DesktopOp) -> &'static str {
    match op {
        DesktopOp::ListApps => "list-apps",
        DesktopOp::ListWindows { .. } => "list-windows",
        DesktopOp::InspectWindow { .. } => "snapshot",
        DesktopOp::Find { .. } => "find",
        DesktopOp::InvokeControl { .. } => "click",
        DesktopOp::FocusControl { .. } => "focus",
        DesktopOp::SetText { mode: cf_proto::DesktopTextMode::Replace, .. } => "set-value",
        DesktopOp::SetText { mode: cf_proto::DesktopTextMode::Insert, .. } => "type",
        DesktopOp::Scroll { .. } => "scroll",
        DesktopOp::FocusWindow { .. } => "focus-window",
        DesktopOp::PressKey { .. } | DesktopOp::Hotkey { .. } => "press",
        DesktopOp::Screenshot { .. } => "screenshot",
        DesktopOp::Pointer { gesture, .. } => match gesture {
            cf_proto::DesktopGesture::Click
            | cf_proto::DesktopGesture::RightClick
            | cf_proto::DesktopGesture::DoubleClick => "mouse-click",
            cf_proto::DesktopGesture::Hover => "hover",
            cf_proto::DesktopGesture::Move => "mouse-move",
            cf_proto::DesktopGesture::Drag => "drag",
        },
    }
}

fn window_geometry(item: &Value) -> Option<WindowGeometry> {
    let rect = item.get("bounds")?;
    let bounds = [
        rect.get("x")?.as_f64()?,
        rect.get("y")?.as_f64()?,
        rect.get("width")?.as_f64()?,
        rect.get("height")?.as_f64()?,
    ];
    let scale = item.get("scale_factor")?.as_f64()?;
    (bounds.iter().all(|v| v.is_finite()) && bounds[2] > 0. && bounds[3] > 0. && scale > 0. && scale <= 8.)
        .then_some(WindowGeometry { bounds, scale })
}

fn stale_observation() -> DesktopEngineError {
    DesktopEngineError::new(
        DesktopErrorCode::StaleTarget,
        DesktopActionDisposition::NotDelivered,
        "Desktop target or window geometry could not be verified. List windows again.",
    )
}

fn expected_target(bound: &BoundHandle, require_frontmost: bool) -> Result<Value, DesktopEngineError> {
    let (pid, instance) = bound.pid_birth_tag.split_once(':').ok_or_else(stale_observation)?;
    let pid = pid.parse::<u32>().map_err(|_| stale_observation())?;
    let WindowGeometry { bounds: [x, y, width, height], scale } = bound.geometry.ok_or_else(stale_observation)?;
    Ok(serde_json::json!({
        "pid":pid, "processInstance":instance, "windowId":bound.window_id,
        "requireFrontmost":require_frontmost, "scaleFactor":scale,
        "bounds":{"x":x,"y":y,"width":width,"height":height}
    }))
}

fn observation_target(
    handles: &HandleStore,
    scope: &HandleScope,
    window: &BoundHandle,
    root: Option<&str>,
    surface: DesktopSurface,
    args: &mut Vec<OsString>,
) -> Result<(), DesktopEngineError> {
    if let Some(token) = root {
        let element = handles.resolve(scope, HandleKind::Element, token)?;
        if surface != DesktopSurface::Window
            || element.pid_birth_tag != window.pid_birth_tag
            || element.window_id != window.window_id
            || element.geometry != window.geometry
            || element.element_meta.as_ref().is_none_or(|m| m.protected || m.surface != surface)
        {
            return Err(stale_observation());
        }
        args.extend([OsString::from("--root"), OsString::from(qualified_element_ref(&element)?)]);
    } else {
        args.extend([OsString::from("--window-id"), OsString::from(&window.window_id)]);
        if surface != DesktopSurface::Window {
            args.extend([OsString::from("--surface"), OsString::from(surface.word())]);
        }
    }
    Ok(())
}

fn validate_legacy_op_handles(
    handles: &HandleStore,
    scope: &HandleScope,
    op: &DesktopOp,
) -> Result<(), DesktopEngineError> {
    match op {
        DesktopOp::ListApps => Ok(()),
        DesktopOp::ListWindows { app } => {
            if let Some(raw_app) = app.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                if HandleStore::looks_like_opaque_handle(raw_app) {
                    let _ = handles.resolve(scope, HandleKind::App, raw_app)?;
                } else if !is_safe_target_field(raw_app) {
                    return Err(DesktopEngineError::new(
                        DesktopErrorCode::InvalidRequest,
                        DesktopActionDisposition::NotDelivered,
                        "Invalid application filter.",
                    ));
                }
            }
            Ok(())
        }
        DesktopOp::InspectWindow { window_handle, .. } => {
            let _ = handles.resolve(scope, HandleKind::Window, window_handle)?;
            Ok(())
        }
        DesktopOp::InvokeControl { element_handle }
        | DesktopOp::SetText { element_handle, .. }
        | DesktopOp::Scroll { element_handle, .. } => {
            let bound = handles.resolve(scope, HandleKind::Element, element_handle)?;
            let _ = qualified_element_ref(&bound)?;
            Ok(())
        }
        _ => Ok(()),
    }
}

fn prepare_command(
    handles: &HandleStore,
    scope: &HandleScope,
    op: &DesktopOp,
    target_features: Option<&HelperFeatures>,
) -> Result<PreparedCommand, DesktopEngineError> {
    let target_checks = target_features.is_some();
    // Real `agent-desktop v1.4.1` always prints its structured JSON envelope on stdout and does
    // not accept a global `--json` flag (`T-1868`).
    let mut args = Vec::new();
    let mut stdin_payload = None;
    let mut extra_env = Vec::new();
    let mut bound_target = None;
    let mut use_release_guard = false;

    match op {
        DesktopOp::ListApps => {
            args.push(OsString::from("list-apps"));
        }
        DesktopOp::ListWindows { app } => {
            args.push(OsString::from("list-windows"));
            if target_checks {
                extra_env.push(("CF4_DESKTOP_WINDOW_GEOMETRY".into(), "1".into()));
            }
            if let Some(raw_app) = app.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let resolved_app = if HandleStore::looks_like_opaque_handle(raw_app) {
                    let bound = handles.resolve(scope, HandleKind::App, raw_app)?;
                    let val = bound.raw_ref.clone();
                    bound_target = Some(bound);
                    val
                } else {
                    if !is_safe_target_field(raw_app) {
                        return Err(DesktopEngineError::new(
                            DesktopErrorCode::InvalidRequest,
                            DesktopActionDisposition::NotDelivered,
                            "Invalid application filter.",
                        ));
                    }
                    raw_app.to_owned()
                };
                args.push(OsString::from("--app"));
                args.push(OsString::from(resolved_app));
            }
        }
        DesktopOp::InspectWindow { window_handle, root_handle, surface, max_depth, .. } => {
            let bound_win = handles.resolve(scope, HandleKind::Window, window_handle)?;
            args.push(OsString::from("snapshot"));
            observation_target(
                handles,
                scope,
                &bound_win,
                root_handle.as_deref(),
                surface.unwrap_or_default(),
                &mut args,
            )?;
            if target_checks {
                args.extend(["--timeout-ms".into(), "5000".into()]);
            }
            let clamped_depth = max_depth.map_or(DEFAULT_MAX_DEPTH, |d| usize::from(d).clamp(1, HARD_MAX_DEPTH));
            args.push(OsString::from("--max-depth"));
            args.push(OsString::from(clamped_depth.to_string()));
            // Note: `agent-desktop v1.4.1` has no `--max-nodes` flag; `max_nodes` is enforced
            // strictly during local tree projection in `projection::parse_snapshot_tree`.
            bound_target = Some(bound_win);
        }
        DesktopOp::Find { window_handle, root_handle, surface, role, name, exact, limit } => {
            let bound_win = handles.resolve(scope, HandleKind::Window, window_handle)?;
            args.push(OsString::from("find"));
            observation_target(
                handles,
                scope,
                &bound_win,
                root_handle.as_deref(),
                surface.unwrap_or_default(),
                &mut args,
            )?;
            if target_checks {
                args.extend(["--timeout-ms".into(), "5000".into()]);
            }
            if let Some(raw_role) = role.as_deref() {
                // Keep even a leading dash inside the role value, never a new flag.
                args.push(OsString::from(format!("--role={raw_role}")));
            }
            if let Some(raw_name) = name.as_deref().filter(|s| !s.is_empty()) {
                // `T-1929` §3.1.3: Pass search text via `--name-stdin`, NEVER in argv!
                args.push(OsString::from("--name-stdin"));
                stdin_payload = Some(raw_name.as_bytes().to_vec());
            }
            if exact.unwrap_or(false) {
                args.push(OsString::from("--exact"));
            }
            let capped_limit = limit.map_or(DESKTOP_FIND_DEFAULT_LIMIT, |n| n.clamp(1, DESKTOP_FIND_MAX_LIMIT));
            args.push(OsString::from("--limit"));
            args.push(OsString::from(capped_limit.to_string()));
            bound_target = Some(bound_win);
        }
        DesktopOp::InvokeControl { element_handle } => {
            let bound = handles.resolve(scope, HandleKind::Element, element_handle)?;
            let qualified = qualified_element_ref(&bound)?;
            args.push(OsString::from("click"));
            args.push(OsString::from(qualified));
            bound_target = Some(bound);
        }
        DesktopOp::FocusControl { element_handle } => {
            let bound = handles.resolve(scope, HandleKind::Element, element_handle)?;
            let qualified = qualified_element_ref(&bound)?;
            args.push(OsString::from("focus"));
            args.push(OsString::from(qualified));
            bound_target = Some(bound);
        }
        DesktopOp::SetText { element_handle, text, mode } => {
            let bound = handles.resolve(scope, HandleKind::Element, element_handle)?;
            let qualified = qualified_element_ref(&bound)?;
            let subcommand = match mode {
                cf_proto::DesktopTextMode::Replace => "set-value",
                cf_proto::DesktopTextMode::Insert => "type",
            };
            args.push(OsString::from(subcommand));
            args.push(OsString::from(qualified));
            args.push(OsString::from("--stdin"));
            // Send `text` STRICTLY via async child stdin, NEVER in argv!
            stdin_payload = Some(text.as_bytes().to_vec());
            // Focused cell editors can use PID keyboard delivery in both modes.
            // Ordinary AX write failure must never redirect into another field.
            use_release_guard = target_features.is_some_and(|features| features.guarded_input);
            bound_target = Some(bound);
        }
        DesktopOp::Scroll { element_handle, direction, amount } => {
            let bound = handles.resolve(scope, HandleKind::Element, element_handle)?;
            let qualified = qualified_element_ref(&bound)?;
            args.push(OsString::from("scroll"));
            args.push(OsString::from(qualified));
            args.push(OsString::from("--direction"));
            args.push(OsString::from(direction.word()));
            if let Some(amt) = amount {
                args.push(OsString::from("--amount"));
                args.push(OsString::from((*amt).clamp(1, DESKTOP_SCROLL_MAX_AMOUNT).to_string()));
            }
            bound_target = Some(bound);
        }
        DesktopOp::FocusWindow { window_handle } => {
            let bound = handles.resolve(scope, HandleKind::Window, window_handle)?;
            args.push(OsString::from("--headed"));
            args.push(OsString::from("focus-window"));
            args.push(OsString::from("--window-id"));
            args.push(OsString::from(&bound.window_id));
            bound_target = Some(bound);
        }
        DesktopOp::PressKey { window_handle, key } => {
            let bound = handles.resolve(scope, HandleKind::Window, window_handle)?;
            args.push(OsString::from("press"));
            args.push(OsString::from("--window-id"));
            args.push(OsString::from(&bound.window_id));
            args.push(OsString::from(policy::helper_key_token(*key)));
            use_release_guard = true;
            bound_target = Some(bound);
        }
        DesktopOp::Hotkey { window_handle, modifiers, key } => {
            let bound = handles.resolve(scope, HandleKind::Window, window_handle)?;
            args.push(OsString::from("press"));
            args.push(OsString::from("--window-id"));
            args.push(OsString::from(&bound.window_id));
            args.push(OsString::from(policy::helper_chord_token(modifiers, *key)));
            use_release_guard = true;
            bound_target = Some(bound);
        }
        DesktopOp::Screenshot { window_handle } => {
            let bound = handles.resolve(scope, HandleKind::Window, window_handle)?;
            extra_env.push((OsString::from(SCOPED_SCREENSHOT_ENV), OsString::from("1")));
            args.push(OsString::from("screenshot"));
            args.push(OsString::from("--window-id"));
            args.push(OsString::from(&bound.window_id));
            bound_target = Some(bound);
        }
        DesktopOp::Pointer { window_handle, frame_handle, gesture, x, y, to_x, to_y } => {
            // Single-use frame handle consumption (`T-1929` §3.4): bind strictly to BOTH the
            // resolved window handle and its current observation generation before translating
            // frame-local pixels to screen points for same-process verification inside the helper.
            let bound_win = handles.resolve(scope, HandleKind::Window, window_handle)?;
            let bound = handles.consume_frame(scope, frame_handle, &bound_win.pid_birth_tag, &bound_win.window_id)?;
            let Some(frame_meta) = bound.frame_meta.as_ref() else {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::StaleTarget,
                    DesktopActionDisposition::NotDelivered,
                    "Desktop frame handle is stale or missing geometry; capture a fresh screenshot.",
                ));
            };
            let (sx, sy) = policy::frame_pixel_to_screen_point(frame_meta, *x, *y)?;
            if !target_checks {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::Unsupported,
                    DesktopActionDisposition::NotDelivered,
                    "No verified route for the requested pointer gesture.",
                ));
            }
            if to_x.is_some() || to_y.is_some() {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::InvalidRequest,
                    DesktopActionDisposition::NotDelivered,
                    "Destination coordinates are only valid for drag gestures.",
                ));
            }
            let mut target = expected_target(&bound, true)?;
            target["point"] = serde_json::json!({"x":sx, "y":sy});
            extra_env.push((EXPECTED_TARGET_ENV.into(), target.to_string().into()));
            args.push(OsString::from("--headed"));
            match gesture {
                DesktopGesture::Click | DesktopGesture::RightClick | DesktopGesture::DoubleClick => {
                    // Only the window-relative route can deliver a guarded PID click.
                    // Absolute coordinates remain private to the helper's hit test.
                    let x = sx - frame_meta.window_x;
                    let y = sy - frame_meta.window_y;
                    let button = if *gesture == DesktopGesture::RightClick { "right" } else { "left" };
                    let count = if *gesture == DesktopGesture::DoubleClick { "2" } else { "1" };
                    args.extend([
                        "mouse-click".into(),
                        "--window-id".into(),
                        bound.window_id.clone().into(),
                        format!("--window-xy={x},{y}").into(),
                        "--button".into(),
                        button.into(),
                        "--count".into(),
                        count.into(),
                    ]);
                    use_release_guard = true;
                }
                DesktopGesture::Hover | DesktopGesture::Move => {
                    let command = if *gesture == DesktopGesture::Hover { "hover" } else { "mouse-move" };
                    args.push(OsString::from(command));
                    args.push(OsString::from(format!("--xy={sx},{sy}")));
                }
                DesktopGesture::Drag => {
                    // The pinned helper can only emit a system-wide drag.
                    return Err(DesktopEngineError::new(
                        DesktopErrorCode::Unsupported,
                        DesktopActionDisposition::NotDelivered,
                        "No guarded drag route is available.",
                    ));
                }
            }
            bound_target = Some(bound);
        }
    }

    if target_checks && !matches!(op, DesktopOp::Pointer { .. } | DesktopOp::ListWindows { .. } | DesktopOp::ListApps) {
        let bound = bound_target.as_ref().ok_or_else(stale_observation)?;
        if let Some(meta) = &bound.element_meta {
            if meta.protected
                || meta.surface != DesktopSurface::Window
                    && (!matches!(op, DesktopOp::InvokeControl { .. })
                        || !projection::is_pressable_menu_item(&meta.role, &meta.actions))
            {
                return Err(stale_observation());
            }
        }
        let require_frontmost = match op {
            DesktopOp::FocusWindow { .. } => false,
            DesktopOp::InspectWindow { surface, .. } | DesktopOp::Find { surface, .. } => {
                surface.unwrap_or_default() != DesktopSurface::Window
            }
            _ => true,
        };
        let target = expected_target(bound, require_frontmost)?;
        extra_env.push((EXPECTED_TARGET_ENV.into(), target.to_string().into()));
    }
    Ok(PreparedCommand { args, stdin_payload, extra_env, bound_target, use_release_guard })
}

struct WorkerIoResult {
    status: std::io::Result<ExitStatus>,
    stdout: Vec<u8>,
    stdout_exceeded: bool,
    stderr: Vec<u8>,
}

/// Collects bounded child stdout/stderr and reaps the child via `child.wait()`.
/// Stdin is intentionally written in a separate concurrent task raced inside `tokio::select!`.
fn collect_child_output(child: &mut std::process::Child) -> WorkerIoResult {
    let stderr_thread = child.stderr.take().map(|stderr| {
        std::thread::spawn(move || {
            let mut captured = Vec::new();
            let mut limited = stderr.take(MAX_CHILD_STDERR_BYTES as u64);
            let _ = limited.read_to_end(&mut captured);
            // Drain any remaining stderr to EOF so child never stalls on a full pipe.
            let mut rest = limited.into_inner();
            let _ = std::io::copy(&mut rest, &mut std::io::sink());
            captured
        })
    });

    let mut stdout_buf = Vec::new();
    let mut stdout_exceeded = false;
    if let Some(stdout) = child.stdout.take() {
        let cap = (MAX_CHILD_STDOUT_BYTES + 1) as u64;
        let mut limited = stdout.take(cap);
        let _ = limited.read_to_end(&mut stdout_buf);
        if stdout_buf.len() > MAX_CHILD_STDOUT_BYTES {
            stdout_exceeded = true;
            stdout_buf.truncate(MAX_CHILD_STDOUT_BYTES);
            let mut rest = limited.into_inner();
            let _ = std::io::copy(&mut rest, &mut std::io::sink());
        }
    }

    let status = child.wait();
    let stderr = stderr_thread.and_then(|t| t.join().ok()).unwrap_or_default();

    WorkerIoResult { status, stdout: stdout_buf, stdout_exceeded, stderr }
}

fn parse_worker_reply(
    handles: &HandleStore,
    scope: &HandleScope,
    browser_pid: Option<u32>,
    op: &DesktopOp,
    bound_target: Option<&super::handles::BoundHandle>,
    target_label: String,
    io: WorkerIoResult,
) -> Result<DesktopReply, DesktopEngineError> {
    let mutating = is_mutating_op(op);
    let fail_disp = if mutating { DesktopActionDisposition::Unknown } else { DesktopActionDisposition::NotDelivered };

    let status = io.status.map_err(|err| {
        tracing::debug!(op = op_action_name(op), error = %err, "desktop worker wait failed");
        DesktopEngineError::new(DesktopErrorCode::Unsupported, fail_disp, "Desktop worker process failed unexpectedly.")
    })?;

    if io.stdout_exceeded {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            fail_disp,
            "Desktop worker output was too large. Try a narrower find or an inspection with rootHandle.",
        ));
    }

    let parsed_json: Option<Value> = serde_json::from_slice(&io.stdout).ok();
    // Reject contradictory negative receipts too. Legacy test and v1 envelopes may omit
    // a version, but a v2 bound operation must be acknowledged by the pinned protocol.
    if parsed_json.as_ref().is_some_and(|root| {
        let version = root.get("version");
        (version.is_some() || bound_target.is_some_and(|b| b.geometry.is_some()))
            && version.and_then(Value::as_str) != Some("2.7")
            || root.get("command").is_some_and(|c| c.as_str() != Some(expected_op_command(op)))
    }) {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            fail_disp,
            "Desktop worker returned an unexpected command or protocol version.",
        ));
    }

    // Critical #13: Inspect receipt consistency BEFORE branching so contradictory root/data `ok`,
    // conflicting success+error envelopes, or disagreeing `disposition` fields ALWAYS fail closed
    // as `Unknown` (`ok: false`)!
    let (receipt_disposition, positive_disposition) = if let Some(root) = parsed_json.as_ref() {
        if has_contradictory_ok(root) || has_conflicting_error_envelope(root) {
            return Err(DesktopEngineError::new(
                DesktopErrorCode::InvalidRequest,
                DesktopActionDisposition::Unknown,
                "Desktop worker returned a contradictory receipt.",
            ));
        }
        let all_disp = match resolve_receipt_disposition(root) {
            ReceiptDisposition::ContradictoryOrInvalid => {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::InvalidRequest,
                    DesktopActionDisposition::Unknown,
                    "Desktop worker returned a contradictory receipt.",
                ));
            }
            ReceiptDisposition::Absent => None,
            ReceiptDisposition::Valid(d) => Some(d),
        };
        let pos_disp = match resolve_positive_receipt_disposition(root) {
            ReceiptDisposition::ContradictoryOrInvalid => {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::InvalidRequest,
                    DesktopActionDisposition::Unknown,
                    "Desktop worker returned a contradictory receipt.",
                ));
            }
            ReceiptDisposition::Absent => None,
            ReceiptDisposition::Valid(d) => Some(d),
        };
        (all_disp, pos_disp)
    } else {
        (None, None)
    };

    // Non-zero exit code OR explicit `ok: false` -> classify into fixed static public error,
    // preserving explicit `disposition: "unknown"` (NEVER downgrading to `NotDelivered`!).
    let ok_flag = parsed_json.as_ref().and_then(|v| v.get("ok")).and_then(Value::as_bool);
    if !status.success() || ok_flag == Some(false) {
        return Err(map_worker_error(op, parsed_json.as_ref(), receipt_disposition, &io.stderr, status));
    }

    // Require valid JSON AND explicit `"ok": true` (exit-zero `{}` MUST NEVER succeed!).
    let root_val = parsed_json.ok_or_else(|| {
        tracing::debug!(op = op_action_name(op), "desktop worker returned non-JSON stdout on exit 0");
        DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            fail_disp,
            "Desktop worker returned malformed JSON output.",
        )
    })?;
    if ok_flag != Some(true) {
        tracing::debug!(op = op_action_name(op), "desktop worker omitted ok:true on exit 0");
        return Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            fail_disp,
            "Desktop worker returned an unverified response.",
        ));
    }
    // Every `agent-desktop v1.4.1` envelope names the executed subcommand in `command`; fail closed
    // if `command` is missing, non-string, or disagrees with the prepared operation (`T-1868`).
    let expected_cmd = expected_op_command(op);
    if root_val.get("command").and_then(Value::as_str) != Some(expected_cmd) {
        tracing::debug!(
            op = op_action_name(op),
            expected_cmd,
            "desktop worker returned mismatched or missing command receipt"
        );
        return Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            fail_disp,
            "Desktop worker returned a receipt for a different command.",
        ));
    }
    let payload = root_val.get("data").unwrap_or(&root_val);

    let reply = match op {
        DesktopOp::ListApps => {
            reject_negative_read_disposition(positive_disposition)?;
            let (apps, truncated, incomplete_reason) = parse_apps(handles, scope, browser_pid, payload)?;
            DesktopReply {
                ok: true,
                target_label,
                disposition: DesktopActionDisposition::DeliveredVerified,
                apps,
                windows: Vec::new(),
                root: None,
                matches: None,
                frame: None,
                image: None,
                truncated,
                incomplete_reason,
                message: "Listed desktop applications.".to_owned(),
                error_code: None,
            }
        }
        DesktopOp::ListWindows { .. } => {
            reject_negative_read_disposition(positive_disposition)?;
            let (windows, truncated, incomplete_reason) = parse_windows(handles, scope, browser_pid, payload)?;
            DesktopReply {
                ok: true,
                target_label,
                disposition: DesktopActionDisposition::DeliveredVerified,
                apps: Vec::new(),
                windows,
                root: None,
                matches: None,
                frame: None,
                image: None,
                truncated,
                incomplete_reason,
                message: "Listed desktop windows.".to_owned(),
                error_code: None,
            }
        }
        DesktopOp::InspectWindow { surface, max_depth, max_nodes, .. } => {
            reject_negative_read_disposition(positive_disposition)?;
            let depth_cap = max_depth.map_or(DEFAULT_MAX_DEPTH, |d| usize::from(d).clamp(1, HARD_MAX_DEPTH));
            let node_cap = max_nodes.map_or(DEFAULT_MAX_NODES, |n| usize::from(n).clamp(1, HARD_MAX_NODES));
            let (root, truncated, incomplete_reason) = projection::parse_snapshot_tree(
                handles,
                scope,
                bound_target,
                surface.unwrap_or_default(),
                &root_val,
                payload,
                depth_cap,
                node_cap,
            )?;
            DesktopReply {
                ok: true,
                target_label,
                disposition: DesktopActionDisposition::DeliveredVerified,
                apps: Vec::new(),
                windows: Vec::new(),
                root: Some(root),
                matches: None,
                frame: None,
                image: None,
                truncated,
                incomplete_reason,
                message: "Inspected desktop window.".to_owned(),
                error_code: None,
            }
        }
        DesktopOp::Find { surface, limit, .. } => {
            reject_negative_read_disposition(positive_disposition)?;
            let (matches, truncated, incomplete_reason) = projection::parse_find_matches(
                handles,
                scope,
                bound_target,
                surface.unwrap_or_default(),
                &root_val,
                payload,
                *limit,
            )?;
            let count = matches.len();
            DesktopReply {
                ok: true,
                target_label,
                disposition: DesktopActionDisposition::DeliveredVerified,
                apps: Vec::new(),
                windows: Vec::new(),
                root: None,
                matches: Some(matches),
                frame: None,
                image: None,
                truncated,
                incomplete_reason,
                message: format!("Found {count} matching desktop control(s)."),
                error_code: None,
            }
        }
        DesktopOp::Screenshot { .. } => {
            reject_negative_read_disposition(positive_disposition)?;
            let Some(bound) = bound_target else {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::StaleTarget,
                    DesktopActionDisposition::NotDelivered,
                    "Desktop target handle is stale or invalid; list windows again.",
                ));
            };
            verify_optional_snapshot_identity(payload, bound)?;
            if !std::ptr::eq(&root_val, payload) {
                verify_optional_snapshot_identity(&root_val, bound)?;
            }
            let validated = desktop_image::parse_and_validate_screenshot(payload)?;
            if bound.geometry
                != Some(WindowGeometry {
                    bounds: [validated.window_x, validated.window_y, validated.window_width, validated.window_height],
                    scale: validated.scale_factor,
                })
            {
                return Err(stale_observation());
            }
            let (obs_gen, _) = handles.begin_window_observation(scope, &bound.pid_birth_tag, &bound.window_id, None)?;
            let frame_meta = super::handles::BoundFrameMeta {
                width: validated.width,
                height: validated.height,
                window_x: validated.window_x,
                window_y: validated.window_y,
                window_width: validated.window_width,
                window_height: validated.window_height,
                scale_factor: validated.scale_factor,
                consumed: false,
            };
            let frame_handle = handles.mint_frame(scope, bound, obs_gen, frame_meta);
            DesktopReply {
                ok: true,
                target_label,
                disposition: DesktopActionDisposition::DeliveredVerified,
                apps: Vec::new(),
                windows: Vec::new(),
                root: None,
                matches: None,
                frame: Some(DesktopFrame { handle: frame_handle, width: validated.width, height: validated.height }),
                image: Some(validated.image),
                truncated: false,
                incomplete_reason: None,
                message: format!("Captured desktop window screenshot ({}x{}).", validated.width, validated.height),
                error_code: None,
            }
        }
        _ => {
            if matches!(op, DesktopOp::FocusWindow { .. }) {
                verify_focus_receipt(bound_target, payload, positive_disposition)?;
            }
            let disposition = require_positive_mutation_disposition(positive_disposition)?;
            if let DesktopOp::Pointer { gesture, x, y, .. } = op {
                if matches!(gesture, DesktopGesture::Click | DesktopGesture::RightClick | DesktopGesture::DoubleClick) {
                    verify_click_receipt(bound_target, payload, *gesture, *x, *y, disposition)?;
                }
            }
            let message = match op {
                DesktopOp::InvokeControl { .. } => "Invoked desktop control.".to_owned(),
                DesktopOp::FocusControl { .. } => "Focused desktop control.".to_owned(),
                DesktopOp::SetText { .. } => "Updated text control.".to_owned(),
                DesktopOp::Scroll { .. } => "Scrolled desktop control.".to_owned(),
                DesktopOp::FocusWindow { .. } => "Focused desktop window.".to_owned(),
                DesktopOp::PressKey { .. } => "Pressed desktop key.".to_owned(),
                DesktopOp::Hotkey { .. } => "Sent desktop hotkey.".to_owned(),
                DesktopOp::Pointer { gesture, .. } => format!("Performed desktop pointer {}.", gesture.word()),
                _ => unreachable!("read actions have a separate reply shape"),
            };
            DesktopReply {
                ok: true,
                target_label,
                disposition,
                apps: Vec::new(),
                windows: Vec::new(),
                root: None,
                matches: None,
                frame: None,
                image: None,
                truncated: false,
                incomplete_reason: None,
                message,
                error_code: None,
            }
        }
    };

    Ok(bound_desktop_reply(reply))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DispositionField {
    Absent,
    Valid(DesktopActionDisposition),
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReceiptDisposition {
    Absent,
    Valid(DesktopActionDisposition),
    ContradictoryOrInvalid,
}

fn has_contradictory_ok(root: &Value) -> bool {
    let root_ok = root.get("ok").and_then(Value::as_bool);
    let data_ok = root.get("data").and_then(|d| d.get("ok")).and_then(Value::as_bool);
    matches!((root_ok, data_ok), (Some(a), Some(b)) if a != b)
}

/// Returns `true` when a receipt claims `ok: true` (at root or nested `data`) while ALSO carrying
/// a non-null `error` envelope (`[BCU-09]`, Blocker #13). Conflicting success/error envelopes MUST
/// fail closed as `Unknown` (`ok: false`).
fn has_conflicting_error_envelope(root: &Value) -> bool {
    let claims_ok = root.get("ok").and_then(Value::as_bool) == Some(true)
        || root.get("data").and_then(|d| d.get("ok")).and_then(Value::as_bool) == Some(true);
    let has_error = root.get("error").is_some_and(|e| !e.is_null())
        || root.get("data").and_then(|d| d.get("error")).is_some_and(|e| !e.is_null());
    claims_ok && has_error
}

fn parse_disposition_word(raw: &str) -> Option<(DesktopActionDisposition, &'static str)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "deliveredverified" | "delivered_verified" | "verified" => {
            Some((DesktopActionDisposition::DeliveredVerified, "unsafe"))
        }
        "deliveredunverified" | "delivered_unverified" | "unverified" => {
            Some((DesktopActionDisposition::DeliveredUnverified, "unsafe"))
        }
        "notdelivered" | "not_delivered" => Some((DesktopActionDisposition::NotDelivered, "safe")),
        "deliveryuncertain" | "delivery_uncertain" => Some((DesktopActionDisposition::Unknown, "unsafe")),
        "unknown" => Some((DesktopActionDisposition::Unknown, "unknown")),
        _ => None,
    }
}

fn parse_disposition_field(val: &Value) -> DispositionField {
    let Some(raw_val) = val.get("disposition") else {
        return DispositionField::Absent;
    };
    if let Some(raw) = raw_val.as_str() {
        return match parse_disposition_word(raw) {
            Some((disp, _)) => DispositionField::Valid(disp),
            None => DispositionField::Invalid,
        };
    }
    // Real `agent-desktop v1.4.1` `DeliverySemantics` JSON object:
    // `{"delivery": "delivered_verified" | "delivered_unverified" | "not_delivered" | "delivery_uncertain" | "unknown", "retry": "safe" | "unsafe" | "unknown"}`.
    // Matches upstream `DeliverySemantics::deserialize`: BOTH `delivery` and consistent `retry` are required.
    if let Some(obj) = raw_val.as_object() {
        let Some(delivery_raw) = obj.get("delivery").and_then(Value::as_str) else {
            return DispositionField::Invalid;
        };
        let Some((disp, expected_retry)) = parse_disposition_word(delivery_raw) else {
            return DispositionField::Invalid;
        };
        let Some(retry_raw) = obj.get("retry").and_then(Value::as_str) else {
            return DispositionField::Invalid;
        };
        if !retry_raw.trim().eq_ignore_ascii_case(expected_retry) {
            return DispositionField::Invalid;
        }
        return DispositionField::Valid(disp);
    }
    DispositionField::Invalid
}

fn combine_disposition_fields(fields: &[DispositionField]) -> ReceiptDisposition {
    let mut resolved: Option<DesktopActionDisposition> = None;
    for &field in fields {
        match field {
            DispositionField::Absent => {}
            DispositionField::Invalid => return ReceiptDisposition::ContradictoryOrInvalid,
            DispositionField::Valid(disp) => {
                if let Some(prev) = resolved {
                    if prev != disp {
                        return ReceiptDisposition::ContradictoryOrInvalid;
                    }
                } else {
                    resolved = Some(disp);
                }
            }
        }
    }
    match resolved {
        Some(disp) => ReceiptDisposition::Valid(disp),
        None => ReceiptDisposition::Absent,
    }
}

/// Checks `disposition` across root JSON, nested `data`, and nested `error` (used on error paths
/// and contradiction detection): if ANY field is invalid or ANY two present fields disagree,
/// returns [`ReceiptDisposition::ContradictoryOrInvalid`] so the caller fails closed as `Unknown`.
fn resolve_receipt_disposition(root: &Value) -> ReceiptDisposition {
    combine_disposition_fields(&[
        parse_disposition_field(root),
        root.get("data").map_or(DispositionField::Absent, parse_disposition_field),
        root.get("error").map_or(DispositionField::Absent, parse_disposition_field),
    ])
}

/// Extracts positive delivery evidence ONLY from root JSON and nested `data` (NEVER from an
/// `error` object, `[BCU-09]`, Blocker #13).
fn resolve_positive_receipt_disposition(root: &Value) -> ReceiptDisposition {
    combine_disposition_fields(&[
        parse_disposition_field(root),
        root.get("data").map_or(DispositionField::Absent, parse_disposition_field),
    ])
}

fn reject_negative_read_disposition(
    receipt_disposition: Option<DesktopActionDisposition>,
) -> Result<(), DesktopEngineError> {
    match receipt_disposition {
        Some(DesktopActionDisposition::Unknown) => Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::Unknown,
            "Desktop worker returned an unverified disposition.",
        )),
        Some(DesktopActionDisposition::NotDelivered) => Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::NotDelivered,
            "Desktop action was not delivered.",
        )),
        _ => Ok(()),
    }
}

/// A semantic press or a PID click without a cursor move cannot satisfy a
/// visible click. A conflicting post-dispatch receipt is never retryable.
fn verify_click_receipt(
    target: Option<&BoundHandle>,
    payload: &Value,
    gesture: DesktopGesture,
    x: u16,
    y: u16,
    disposition: DesktopActionDisposition,
) -> Result<(), DesktopEngineError> {
    let uncertain = || {
        DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::Unknown,
            "The helper did not confirm a visible click on the requested window.",
        )
    };
    let bound = target.ok_or_else(uncertain)?;
    let frame = bound.frame_meta.as_ref().ok_or_else(uncertain)?;
    let (sx, sy) = policy::frame_pixel_to_screen_point(frame, x, y).map_err(|_| uncertain())?;
    let (pid, instance) = bound.pid_birth_tag.split_once(':').ok_or_else(uncertain)?;
    let reported = &payload["target"];
    let count = if gesture == DesktopGesture::DoubleClick { 2 } else { 1 };
    let physical = |step: &Value, label: &str| {
        step["label"] == label
            && step["outcome"] == "succeeded"
            && step["mechanism"] == "physical_synthetic"
            && step["verified"] == false
    };
    let Some([moved, clicked]) = payload["steps"].as_array().map(Vec::as_slice) else {
        return Err(uncertain());
    };
    if disposition != DesktopActionDisposition::DeliveredUnverified
        || payload["action"] != "mouse-click"
        || !physical(moved, "CGEventPostCursorMove")
        || !physical(clicked, "CGEventPostToPid")
        || reported["kind"] != "window"
        || reported["id"] != bound.window_id
        || reported["process"]["pid"] != pid.parse::<u32>().map_err(|_| uncertain())?
        || reported["process"]["instance"] != instance
        || payload["window_id"] != bound.window_id
        || payload["count"] != count
        || payload["window_x"].as_f64().is_none_or(|v| (v - (sx - frame.window_x)).abs() > 1e-6)
        || payload["window_y"].as_f64().is_none_or(|v| (v - (sy - frame.window_y)).abs() > 1e-6)
    {
        return Err(uncertain());
    }
    Ok(())
}

/// The pinned helper reports an already-focused window with a verified
/// identity and a no-op disposition. Never relabel a no-op as delivered.
fn verify_focus_receipt(
    target: Option<&BoundHandle>,
    payload: &Value,
    disposition: Option<DesktopActionDisposition>,
) -> Result<(), DesktopEngineError> {
    let verified = target.zip(payload.get("focused")).is_some_and(|(target, window)| {
        window.get("is_focused").and_then(Value::as_bool) == Some(true)
            && window.get("id").and_then(Value::as_str) == Some(&target.window_id)
            && require_real_pid_birth_tag(window).is_ok_and(|tag| tag == target.pid_birth_tag)
    });
    if !verified {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::StaleTarget,
            DesktopActionDisposition::Unknown,
            "The helper did not confirm focus on the requested window.",
        ));
    }
    if disposition == Some(DesktopActionDisposition::NotDelivered) {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::NotDelivered,
            "The requested window was already focused. No action was sent.",
        ));
    }
    Ok(())
}

/// Requires an explicit positive delivery disposition (`DeliveredVerified` or `DeliveredUnverified`)
/// for mutating operations (`[BCU-09]`, Blocker #13).
///
/// - Missing/unrecognized or `Unknown` disposition fails closed as `Unknown` (`ok: false`).
/// - `NotDelivered` NEVER returns `ok: true`; fails closed as `NotDelivered` (`ok: false`).
fn require_positive_mutation_disposition(
    parsed: Option<DesktopActionDisposition>,
) -> Result<DesktopActionDisposition, DesktopEngineError> {
    match parsed {
        Some(DesktopActionDisposition::DeliveredVerified) => Ok(DesktopActionDisposition::DeliveredVerified),
        Some(DesktopActionDisposition::DeliveredUnverified) => Ok(DesktopActionDisposition::DeliveredUnverified),
        Some(DesktopActionDisposition::NotDelivered) => Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::NotDelivered,
            "Desktop action was not delivered.",
        )),
        Some(DesktopActionDisposition::Unknown) | None => Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::Unknown,
            "Desktop worker did not confirm action delivery.",
        )),
    }
}

fn inventory_label(text: &str) -> String {
    if projection::contains_private_path(text) || text.chars().any(char::is_control) {
        return "[protected]".to_owned();
    }
    clamp_chars(text, MAX_NODE_STRING_CHARS)
}

/// Whether a listed application or window is the CF4 browser's. It is its owner's, so desktop agents
/// never learn of it and get no handle for it.
fn is_browser_of_owner(item: &Value, browser_pid: Option<u32>) -> bool {
    let Some(browser_pid) = browser_pid else { return false };
    let listed_pid = item.get("pid").and_then(Value::as_u64).or_else(|| {
        let tag = str_field(item, &["pidBirthTag", "pid_birth_tag"])?;
        tag.split_once(':')?.0.parse().ok()
    });
    listed_pid == Some(u64::from(browser_pid))
}

fn parse_apps(
    handles: &HandleStore,
    scope: &HandleScope,
    browser_pid: Option<u32>,
    payload: &Value,
) -> Result<(Vec<DesktopAppView>, bool, Option<String>), DesktopEngineError> {
    let Some(items) = payload.get("apps").and_then(Value::as_array) else {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::NotDelivered,
            "Desktop worker omitted application list in response.",
        ));
    };
    let mut apps = Vec::new();
    let mut truncated = payload.get("truncated").and_then(Value::as_bool).unwrap_or(false)
        || payload.get("complete").and_then(Value::as_bool) == Some(false);
    let mut reason = truncated.then(|| "application inventory was incomplete".to_owned());

    for (idx, item) in items.iter().filter(|item| !is_browser_of_owner(item, browser_pid)).enumerate() {
        if idx >= MAX_LIST_ITEMS {
            truncated = true;
            if reason.is_none() {
                reason = Some(format!("application list truncated at {MAX_LIST_ITEMS} items"));
            }
            break;
        }
        let name = str_field(item, &["name", "title", "app"]).unwrap_or_else(|| format!("App {}", idx + 1));
        let bundle_or_exe = str_field(item, &["bundleOrExe", "bundle_or_exe", "bundleId", "bundle_id", "exe"])
            .filter(|s| !projection::contains_private_path(s) && !s.chars().any(char::is_control))
            .map(|s| inventory_label(&s));
        let raw_ref =
            str_field(item, &["ref", "id", "handle"]).or_else(|| bundle_or_exe.clone()).unwrap_or_else(|| name.clone());
        if !is_safe_target_field(&raw_ref) {
            continue;
        }
        let pid_birth_tag = extract_optional_pid_birth_tag(item)?;
        let window_count = item
            .get("windowCount")
            .or_else(|| item.get("window_count"))
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0);
        let clean_name = inventory_label(&name);
        let handle =
            handles.mint(scope, HandleKind::App, pid_birth_tag, String::new(), clean_name.clone(), None, raw_ref);
        apps.push(DesktopAppView { handle, name: clean_name, bundle_or_exe, window_count });
    }
    Ok((apps, truncated, reason))
}

fn parse_windows(
    handles: &HandleStore,
    scope: &HandleScope,
    browser_pid: Option<u32>,
    payload: &Value,
) -> Result<(Vec<DesktopWindowView>, bool, Option<String>), DesktopEngineError> {
    // Real `agent-desktop v1.4.1` `list-windows` returns `data` directly as a JSON array of
    // `WindowInfo` objects; also accept `{ "windows": [...] }` envelopes.
    let Some(items) = payload.as_array().or_else(|| payload.get("windows").and_then(Value::as_array)) else {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::NotDelivered,
            "Desktop worker omitted window list in response.",
        ));
    };

    struct ValidatedWindow {
        geometry: Option<WindowGeometry>,
        raw_ref: String,
        pid_birth_tag: String,
        app_name: String,
        title: String,
        focused: bool,
        minimized: bool,
    }

    let mut validated = Vec::new();
    let mut seen_raw_refs: HashSet<String> = HashSet::new();
    let mut seen_keys: HashSet<(String, String)> = HashSet::new();
    let mut truncated = payload.get("truncated").and_then(Value::as_bool).unwrap_or(false)
        || payload.get("complete").and_then(Value::as_bool) == Some(false);
    let mut reason = truncated.then(|| "window inventory was incomplete".to_owned());

    // Validate ALL window identities across the ENTIRE received payload BEFORE applying projection
    // limits (`MAX_LIST_ITEMS`) or minting any handle (`[BCU-09]`, Blocker #12):
    // - Require real `<pid>:<birth>` birth tag (NEVER synthesize `pid:<pid>`, NEVER truncate!).
    // - Reject missing, unsafe, over-long/truncated `window_id` or `pid_birth_tag`.
    // - Reject duplicate/ambiguous raw window identities even past `MAX_LIST_ITEMS`.
    for (idx, item) in items.iter().filter(|item| !is_browser_of_owner(item, browser_pid)).enumerate() {
        let Some(raw_ref) = str_field(item, &["ref", "id", "windowId", "window_id", "handle"]) else {
            return Err(DesktopEngineError::new(
                DesktopErrorCode::InvalidRequest,
                DesktopActionDisposition::NotDelivered,
                "Desktop worker returned a window missing a qualified window identifier.",
            ));
        };
        if !is_safe_target_field(&raw_ref) {
            return Err(DesktopEngineError::new(
                DesktopErrorCode::InvalidRequest,
                DesktopActionDisposition::NotDelivered,
                "Desktop worker returned an invalid or over-long window identifier.",
            ));
        }
        let pid_birth_tag = require_real_pid_birth_tag(item)?;
        if !seen_raw_refs.insert(raw_ref.clone()) || !seen_keys.insert((pid_birth_tag.clone(), raw_ref.clone())) {
            return Err(DesktopEngineError::new(
                DesktopErrorCode::InvalidRequest,
                DesktopActionDisposition::NotDelivered,
                "Desktop worker returned duplicate or ambiguous window identifiers.",
            ));
        }
        if idx >= MAX_LIST_ITEMS {
            truncated = true;
            if reason.is_none() {
                reason = Some(format!("window list truncated at {MAX_LIST_ITEMS} items"));
            }
            continue;
        }
        let app_name = inventory_label(&str_field(item, &["appName", "app_name", "app"]).unwrap_or_default());
        let title = inventory_label(&str_field(item, &["title", "name"]).unwrap_or_default());
        let focused = item.get("is_focused").or_else(|| item.get("focused")).and_then(Value::as_bool).unwrap_or(false);
        let minimized = item.get("minimized").and_then(Value::as_bool).unwrap_or(false);
        let geometry = window_geometry(item);
        validated.push(ValidatedWindow { geometry, raw_ref, pid_birth_tag, app_name, title, focused, minimized });
    }

    let mut windows = Vec::with_capacity(validated.len());
    for item in validated {
        let app_or_window = if item.app_name.is_empty() { item.title.clone() } else { item.app_name.clone() };
        let handle = handles.mint_window(scope, item.pid_birth_tag.clone(), item.raw_ref, app_or_window, item.geometry);
        windows.push(DesktopWindowView {
            handle,
            app_name: item.app_name,
            title: item.title,
            pid_birth_tag: item.pid_birth_tag,
            focused: item.focused,
            minimized: item.minimized,
        });
    }
    Ok((windows, truncated, reason))
}

#[cfg(test)]
fn parse_snapshot_tree(
    handles: &HandleStore,
    scope: &HandleScope,
    bound_window: Option<&super::handles::BoundHandle>,
    root_val: &Value,
    payload: &Value,
    max_depth: usize,
    max_nodes: usize,
) -> Result<(DesktopNodeView, bool, Option<String>), DesktopEngineError> {
    projection::parse_snapshot_tree(
        handles,
        scope,
        bound_window,
        DesktopSurface::Window,
        root_val,
        payload,
        max_depth,
        max_nodes,
    )
}

pub(super) fn verify_optional_snapshot_identity(
    obj: &Value,
    bound: &super::handles::BoundHandle,
) -> Result<(), DesktopEngineError> {
    if obj.get("pidBirthTag").is_some()
        || obj.get("pid_birth_tag").is_some()
        || obj.get("process_instance").is_some()
        || obj.get("processInstance").is_some()
    {
        let reported = require_real_pid_birth_tag(obj)?;
        if reported != bound.pid_birth_tag {
            return Err(DesktopEngineError::new(
                DesktopErrorCode::StaleTarget,
                DesktopActionDisposition::NotDelivered,
                "Desktop window process birth tag changed during inspection; list windows again.",
            ));
        }
    } else if obj.get("pid").is_some() {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::NotDelivered,
            "Desktop worker returned bare PID without required process birth tag.",
        ));
    }
    for key in ["windowId", "window_id"] {
        if obj.get(key).is_some_and(|id| id.as_str() != Some(&bound.window_id)) {
            return Err(stale_observation());
        }
    }
    if let Some(window) = obj.get("window").filter(|v| !v.is_null()) {
        if !window.is_object() || window.get("id").is_some_and(|id| id.as_str() != Some(&bound.window_id)) {
            return Err(stale_observation());
        }
        verify_optional_snapshot_identity(window, bound)?;
    }
    Ok(())
}

pub(super) fn extract_validated_element_ref(node: &Value) -> Result<Option<String>, DesktopEngineError> {
    let mut token = None;
    for key in ["ref_id", "ref", "id", "handle"] {
        let Some(value) = node.get(key).filter(|v| !v.is_null()) else { continue };
        let raw = value.as_str().filter(|s| is_safe_target_field(s));
        if raw.is_none() || token.is_some_and(|previous| Some(previous) != raw) {
            return Err(DesktopEngineError::new(
                DesktopErrorCode::InvalidRequest,
                DesktopActionDisposition::NotDelivered,
                "Desktop worker returned an invalid or ambiguous element reference.",
            ));
        }
        token = raw;
    }
    Ok(token.map(str::to_owned))
}

/// Inspects the COMPLETE UNTRUNCATED raw JSON node — raw `role`/`subrole`/`class`/`type` strings,
/// EVERY entry of BOTH raw `state` AND `states` arrays (without `MAX_NODE_TAGS` or char clamping),
/// and ALL boolean flags — BEFORE projecting a node into [`DesktopNodeView`] (`[BCU-09]`,
/// Blocker #13).
pub(crate) fn is_sensitive_raw_node(node: &Value) -> bool {
    for key in [
        "role",
        "subrole",
        "subRole",
        "class",
        "className",
        "class_name",
        "controlType",
        "control_type",
        "axRole",
        "ax_role",
        "axSubrole",
        "ax_subrole",
        "roleDescription",
        "role_description",
        "type",
        "inputType",
        "input_type",
    ] {
        if let Some(text) = node.get(key).and_then(Value::as_str) {
            if is_sensitive_type_indicator(text) {
                return true;
            }
        }
    }
    // Inspect EVERY entry of BOTH `state`, `states`, AND `dom_classes` with ZERO truncation!
    for state_key in ["state", "states", "dom_classes"] {
        match node.get(state_key) {
            Some(Value::Array(arr)) => {
                for entry in arr {
                    if let Some(tag) = entry.as_str() {
                        if is_sensitive_state_token(tag) {
                            return true;
                        }
                    }
                }
            }
            Some(Value::String(single)) if is_sensitive_state_token(single) => {
                return true;
            }
            _ => {}
        }
    }
    for flag in [
        "isPassword",
        "is_password",
        "password",
        "protected",
        "isProtected",
        "is_protected",
        "secure",
        "isSecure",
        "is_secure",
        "masked",
        "isMasked",
        "is_masked",
        "hidden",
        "isHidden",
        "is_hidden",
        "secret",
        "isSecret",
        "is_secret",
        "sensitive",
        "isSensitive",
        "is_sensitive",
    ] {
        if node.get(flag).and_then(Value::as_bool) == Some(true) {
            return true;
        }
    }
    false
}

/// Matches role/subrole/class indicators for sensitive/protected inputs (`password`, `secure`,
/// `secret`, `passcode`, `pin`, `protected`, `masked`, `sensitive`, `credential`, `token`, `auth`).
fn is_sensitive_type_indicator(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("password")
        || lower.contains("secure")
        || lower.contains("secret")
        || lower.contains("passcode")
        || lower.contains("protected")
        || lower.contains("masked")
        || lower.contains("sensitive")
        || lower.contains("credential")
        || lower.contains("token")
        || lower.contains("auth")
    {
        return true;
    }
    // Check `pin` on camelCase / delimiter word boundaries so `AXPinField` / `pinInput` / `pin_code`
    // match cleanly without false-matching unrelated roles like `spinbutton`.
    has_identifier_token(raw, "pin")
}

fn is_sensitive_state_token(tag: &str) -> bool {
    let lower = tag.to_ascii_lowercase();
    lower.contains("protected")
        || lower.contains("secure")
        || lower.contains("password")
        || lower.contains("masked")
        || lower.contains("hidden")
        || lower.contains("secret")
        || lower.contains("sensitive")
        || lower.contains("passcode")
        || lower.contains("credential")
        || lower.contains("token")
        || has_identifier_token(tag, "pin")
}

/// Splits camelCase / PascalCase / ACRONYMWord / snake_case / kebab-case / whitespace identifiers
/// into lowercase tokens and checks whether any token equals `needle`.
fn has_identifier_token(raw: &str, needle: &str) -> bool {
    let chars: Vec<char> = raw.chars().collect();
    let mut token = String::new();
    for (idx, &ch) in chars.iter().enumerate() {
        if !ch.is_ascii_alphanumeric() {
            if token == needle {
                return true;
            }
            token.clear();
            continue;
        }
        if ch.is_ascii_uppercase() && !token.is_empty() {
            let prev = chars[idx - 1];
            let next_is_lower = chars.get(idx + 1).is_some_and(char::is_ascii_lowercase);
            if prev.is_ascii_lowercase() || (prev.is_ascii_uppercase() && next_is_lower) {
                if token == needle {
                    return true;
                }
                token.clear();
            }
        }
        token.push(ch.to_ascii_lowercase());
    }
    token == needle
}

/// Returns `true` for any accessibility node representing a password, secret, secure, protected,
/// sensitive, hidden, or masked field whose value MUST be redacted (`value = None`).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn is_protected_node(role: &str, state: &[String]) -> bool {
    if is_sensitive_type_indicator(role) {
        return true;
    }
    state.iter().any(|tag| is_sensitive_state_token(tag))
}

/// Fixed, static, sanitized public error messages mapped strictly from [`DesktopErrorCode`]
/// (`[BCU-09]`, Blocker #13). Raw child `stderr` and raw worker strings NEVER appear here.
fn fixed_public_error_message(code: DesktopErrorCode) -> &'static str {
    match code {
        DesktopErrorCode::StaleTarget => {
            "Desktop target handle is stale or no longer present; list windows or inspect the window again."
        }
        DesktopErrorCode::Permission => "Operating-system Accessibility permission denied for desktop action.",
        DesktopErrorCode::NoSession => "No interactive desktop session is available on this host.",
        DesktopErrorCode::Timeout => "Desktop operation timed out and was cancelled.",
        DesktopErrorCode::Busy => "Desktop engine is currently busy; retry when available.",
        DesktopErrorCode::InvalidRequest => "Desktop operation request was rejected by the desktop engine.",
        DesktopErrorCode::CleanupPending => "Desktop worker cleanup is pending; reconcile required.",
        DesktopErrorCode::Revoked => "Desktop operation was cancelled.",
        DesktopErrorCode::Disconnected => "Desktop control session disconnected.",
        DesktopErrorCode::Unsupported => "Desktop operation failed in the desktop engine.",
    }
}

fn map_worker_error(
    op: &DesktopOp,
    parsed_json: Option<&Value>,
    explicit_disposition: Option<DesktopActionDisposition>,
    stderr: &[u8],
    status: ExitStatus,
) -> DesktopEngineError {
    let err_obj = parsed_json.and_then(|v| v.get("error")).or(parsed_json);
    let raw_code = err_obj.and_then(|e| str_field(e, &["code", "errorCode", "error_code"])).unwrap_or_default();
    let lower_code = raw_code.to_ascii_lowercase();

    // Log ONLY bounded non-secret diagnostic metadata privately via `tracing::debug!`!
    // NEVER forward raw child `stderr` or raw worker messages into public errors (`Blocker #13`).
    tracing::debug!(
        op = op_action_name(op),
        exit_code = status.code(),
        raw_code = %clamp_chars(&raw_code, 64),
        stderr_bytes = stderr.len(),
        "desktop worker exited with error"
    );

    let upper_code = raw_code.trim().to_ascii_uppercase();
    let code = match upper_code.as_str() {
        "PERM_DENIED" => DesktopErrorCode::Permission,
        "STALE_REF"
        | "STALE_TARGET"
        | "SNAPSHOT_NOT_FOUND"
        | "WINDOW_NOT_FOUND"
        | "ELEMENT_NOT_FOUND"
        | "APP_NOT_FOUND"
        | "NOTIFICATION_NOT_FOUND" => DesktopErrorCode::StaleTarget,
        "TIMEOUT" | "APP_UNRESPONSIVE" => DesktopErrorCode::Timeout,
        "POLICY_DENIED" | "ACTION_NOT_SUPPORTED" | "PLATFORM_NOT_SUPPORTED" | "INTERNAL" => {
            DesktopErrorCode::Unsupported
        }
        "INVALID_ARGS" | "AMBIGUOUS_TARGET" | "TREE_TOO_LARGE" | "TEXT_DROPPED" | "ACTION_FAILED" => {
            DesktopErrorCode::InvalidRequest
        }
        _ if lower_code.contains("stale") || lower_code.contains("not_found") || lower_code.contains("notfound") => {
            DesktopErrorCode::StaleTarget
        }
        _ if lower_code.contains("perm") || lower_code.contains("access") || lower_code.contains("denied") => {
            DesktopErrorCode::Permission
        }
        _ if lower_code.contains("session") || lower_code.contains("locked") || lower_code.contains("display") => {
            DesktopErrorCode::NoSession
        }
        _ if lower_code.contains("timeout") || lower_code.contains("deadline") => DesktopErrorCode::Timeout,
        _ if lower_code.contains("busy") => DesktopErrorCode::Busy,
        _ if lower_code.contains("invalid") => DesktopErrorCode::InvalidRequest,
        _ => DesktopErrorCode::Unsupported,
    };

    let pre_delivery_unsupported =
        matches!(upper_code.as_str(), "POLICY_DENIED" | "ACTION_NOT_SUPPORTED" | "PLATFORM_NOT_SUPPORTED");
    let uncertain_mutation_error =
        matches!(upper_code.as_str(), "ACTION_FAILED" | "TEXT_DROPPED") && is_mutating_op(op);
    let default_disposition = if uncertain_mutation_error {
        DesktopActionDisposition::Unknown
    } else if pre_delivery_unsupported {
        DesktopActionDisposition::NotDelivered
    } else {
        match code {
            DesktopErrorCode::StaleTarget
            | DesktopErrorCode::Permission
            | DesktopErrorCode::NoSession
            | DesktopErrorCode::InvalidRequest => DesktopActionDisposition::NotDelivered,
            _ if is_mutating_op(op) => DesktopActionDisposition::Unknown,
            _ => DesktopActionDisposition::NotDelivered,
        }
    };

    // Blocker #13 & T-1868: NEVER downgrade an explicit helper `disposition: "unknown"` (or
    // contradictory `delivered*` alongside an error) to `NotDelivered`! When the helper explicitly
    // attests `NotDelivered` (already validated as `delivery=not_delivered` + `retry=safe` for
    // `DeliverySemantics` objects, e.g. pre-dispatch `TIMEOUT` / `POLICY_DENIED`), preserve
    // `NotDelivered`; when disposition is omitted (`None`), fail closed to `default_disposition`.
    let disposition = match explicit_disposition {
        Some(
            DesktopActionDisposition::Unknown
            | DesktopActionDisposition::DeliveredVerified
            | DesktopActionDisposition::DeliveredUnverified,
        ) => DesktopActionDisposition::Unknown,
        Some(DesktopActionDisposition::NotDelivered) => DesktopActionDisposition::NotDelivered,
        None => default_disposition,
    };

    DesktopEngineError::new(code, disposition, fixed_public_error_message(code))
}

pub(super) fn str_field(obj: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(s) = obj.get(*key).and_then(Value::as_str) {
            return Some(s.to_owned());
        }
    }
    None
}

pub(super) fn string_list_field(obj: &Value, keys: &[&str], max_items: usize, max_chars: usize) -> Vec<String> {
    for key in keys {
        if let Some(arr) = obj.get(*key).and_then(Value::as_array) {
            return arr.iter().filter_map(Value::as_str).take(max_items).map(|s| clamp_chars(s, max_chars)).collect();
        }
    }
    Vec::new()
}

/// Projects state tags from BOTH `"state"` and `"states"` (deduplicated, bounded) strictly AFTER
/// [`is_sensitive_raw_node`] has inspected the full untruncated raw arrays.
pub(super) fn collect_projected_states(obj: &Value, max_items: usize, max_chars: usize) -> Vec<String> {
    let mut out = Vec::new();
    for key in ["state", "states"] {
        match obj.get(key) {
            Some(Value::Array(arr)) => {
                for raw in arr.iter().filter_map(Value::as_str) {
                    if out.len() >= max_items {
                        return out;
                    }
                    let clamped = clamp_chars(raw, max_chars);
                    if !out.iter().any(|existing: &String| existing.eq_ignore_ascii_case(&clamped)) {
                        out.push(clamped);
                    }
                }
            }
            Some(Value::String(raw)) if out.len() < max_items => {
                let clamped = clamp_chars(raw, max_chars);
                if !out.iter().any(|existing: &String| existing.eq_ignore_ascii_case(&clamped)) {
                    out.push(clamped);
                }
            }
            _ => {}
        }
    }
    out
}

/// Combines real `agent-desktop v1.4.1` `(pid, process_instance)` fields into a `<pid>:<birth>`
/// process birth tag (NEVER synthesizes bare `pid:<pid>` when `process_instance` is absent).
fn extract_pid_birth_tag_from_pair(obj: &Value) -> Option<String> {
    let pid = obj.get("pid").and_then(Value::as_u64).filter(|&p| p > 0 && u32::try_from(p).is_ok())?;
    let instance = obj
        .get("process_instance")
        .or_else(|| obj.get("processInstance"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(format!("{pid}:{instance}"))
}

/// Requires a real `<pid>:<birth>` process birth tag from `pidBirthTag` / `pid_birth_tag` or real
/// `(pid, process_instance)` pair (NEVER synthesizes `pid:<pid>`, NEVER truncates — `[BCU-09]`,
/// Blocker #12, `T-1868`).
fn require_real_pid_birth_tag(obj: &Value) -> Result<String, DesktopEngineError> {
    let Some(tag) = str_field(obj, &["pidBirthTag", "pid_birth_tag"]).or_else(|| extract_pid_birth_tag_from_pair(obj))
    else {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::NotDelivered,
            "Desktop worker omitted required process birth tag.",
        ));
    };
    let pair = tag.split_once(':');
    if !is_valid_pid_birth_tag(&tag)
        || ["pidBirthTag", "pid_birth_tag"]
            .into_iter()
            .any(|key| obj.get(key).is_some_and(|v| v.as_str() != Some(&tag)))
        || obj.get("pid").is_some_and(|pid| pid.as_u64().is_none_or(|p| Some(p) != pair.and_then(|v| v.0.parse().ok())))
        || ["process_instance", "processInstance"]
            .into_iter()
            .any(|key| obj.get(key).is_some_and(|v| v.as_str() != pair.map(|v| v.1)))
    {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::NotDelivered,
            "Desktop worker returned an invalid, bare-PID, or over-long process birth tag.",
        ));
    }
    Ok(tag)
}

/// Optional birth tag extraction for `ListApps` (validates if present, NEVER synthesizes `pid:<pid>`).
fn extract_optional_pid_birth_tag(obj: &Value) -> Result<String, DesktopEngineError> {
    if obj.get("pidBirthTag").is_none()
        && obj.get("pid_birth_tag").is_none()
        && obj.get("process_instance").is_none()
        && obj.get("processInstance").is_none()
    {
        return Ok(String::new());
    }
    require_real_pid_birth_tag(obj)
}

pub(super) fn clamp_chars(raw: &str, max_chars: usize) -> String {
    if raw.chars().count() <= max_chars {
        return raw.to_owned();
    }
    raw.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_agents_see_every_application_and_window_but_the_browser_of_the_owner() {
        let handles = HandleStore::new();
        let scope = HandleScope { host_id: "h".into(), boot_id: "b".into(), lease_generation: 1, controller_epoch: 1 };
        // The owner's own Chrome has the same name, and another process.
        let listed = serde_json::json!({
            "apps": [
                {"name": "Google Chrome", "pid": 4242, "bundle_id": "com.google.Chrome"},
                {"name": "Google Chrome", "pid": 77, "bundle_id": "com.google.Chrome"},
            ],
            "windows": [
                {"id": "w-1", "app_name": "Google Chrome", "title": "Sign in", "pid": 4242, "pidBirthTag": "4242:birth"},
                {"id": "w-2", "app_name": "Google Chrome", "title": "Sign in", "pidBirthTag": "4242:birth"},
                {"id": "w-3", "app_name": "Google Chrome", "title": "News", "pid": 77, "pidBirthTag": "77:birth"},
            ],
        });
        for (browser_pid, apps, windows) in
            [(Some(4242), 1, vec!["News"]), (None, 2, vec!["Sign in", "Sign in", "News"])]
        {
            let (seen, truncated, _) = parse_apps(&handles, &scope, browser_pid, &listed).unwrap();
            assert_eq!((seen.len(), truncated), (apps, false));
            let (seen, truncated, _) = parse_windows(&handles, &scope, browser_pid, &listed).unwrap();
            let titles: Vec<_> = seen.iter().map(|window| window.title.as_str()).collect();
            assert_eq!((titles, truncated), (windows, false), "agents are not told that something is left out");
        }
    }

    #[test]
    fn reviewed_manifest_requires_the_target_platform_features() {
        let sha = "a".repeat(64);
        let mut manifest = serde_json::json!({
            "schemaVersion": 1, "cf4Reviewed": true, "macLegacySweepRemoved": true,
            "cf4PatchRevision": policy::REVIEWED_PATCH_REVISION, "sha256": sha,
        });
        let accepts = |os, data: &Value| {
            validate_agent_desktop_manifest_bytes_for_os(os, &serde_json::to_vec(data).unwrap(), &sha).is_ok()
        };
        for os in ["windows", "macos"] {
            assert!(!accepts(os, &manifest));
        }
        for (features, windows, macos) in [
            (serde_json::json!(["safe-find-stdin"]), false, false),
            (serde_json::json!(&policy::ALL_REVIEWED_FEATURES[..3]), false, false),
            (serde_json::json!(policy::ALL_REVIEWED_FEATURES), true, true),
            (serde_json::json!([]), false, false),
            (serde_json::json!(["unreviewed"]), false, false),
            (serde_json::json!(["safe-find-stdin", "safe-find-stdin"]), false, false),
        ] {
            manifest["features"] = features;
            assert_eq!(accepts("windows", &manifest), windows);
            assert_eq!(accepts("macos", &manifest), macos);
            assert_eq!(
                validate_agent_desktop_manifest_bytes(&serde_json::to_vec(&manifest).unwrap(), &sha).is_ok(),
                macos
            );
        }
        manifest.as_object_mut().unwrap().remove("features");
        manifest.as_object_mut().unwrap().remove("cf4PatchRevision");
        assert!(!accepts("windows", &manifest));
    }

    #[test]
    fn update_manifest_validation_is_forward_compatible_without_allowing_downgrades() {
        let sha = "b".repeat(64);
        let check_update = |data: &Value| {
            validate_agent_desktop_manifest_bytes_for_update("macos", &serde_json::to_vec(data).unwrap(), &sha)
        };
        let check_strict = |data: &Value| {
            validate_agent_desktop_manifest_bytes_for_os("macos", &serde_json::to_vec(data).unwrap(), &sha)
        };

        // Same revision with exact reviewed features: accepted by both.
        let same_rev = serde_json::json!({
            "schemaVersion": 1, "cf4Reviewed": true, "macLegacySweepRemoved": true,
            "cf4PatchRevision": policy::REVIEWED_PATCH_REVISION,
            "features": policy::ALL_REVIEWED_FEATURES,
            "sha256": sha,
        });
        assert!(check_update(&same_rev).is_ok());
        assert!(check_strict(&same_rev).is_ok());

        // Same revision with wrong features: refused by both.
        let mut same_rev_bad_features = same_rev.clone();
        same_rev_bad_features["features"] = serde_json::json!(["safe-find-stdin"]);
        assert!(check_update(&same_rev_bad_features).is_err());

        // Newer revision with new/renamed features, schemaVersion 2, and additive fields:
        // accepted for update candidates, still rejected by strict same-release validation.
        let future_rev = serde_json::json!({
            "schemaVersion": 2, "cf4Reviewed": true, "macLegacySweepRemoved": true,
            "cf4PatchRevision": policy::REVIEWED_PATCH_REVISION + 1,
            "features": ["safe-find-stdin", "future-guard-v2"],
            "extraFutureMetadata": { "channel": "alpha" },
            "sha256": sha,
        });
        assert!(check_update(&future_rev).is_ok());
        assert!(check_strict(&future_rev).is_err());

        // Newer revision with malformed feature tokens (empty, padded, control char, duplicate): refused.
        for bad_features in [
            serde_json::json!([""]),
            serde_json::json!([" padded"]),
            serde_json::json!(["bad\nfeat"]),
            serde_json::json!(["dup", "dup"]),
        ] {
            let mut m = future_rev.clone();
            m["features"] = bad_features;
            assert!(check_update(&m).is_err());
        }

        // Downgraded revision or missing revision: refused.
        let mut downgrade = same_rev.clone();
        downgrade["cf4PatchRevision"] = (policy::REVIEWED_PATCH_REVISION - 1).into();
        assert!(check_update(&downgrade).unwrap_err().contains("older than installed revision"));

        let mut missing_rev = same_rev.clone();
        missing_rev.as_object_mut().unwrap().remove("cf4PatchRevision");
        assert!(check_update(&missing_rev).unwrap_err().contains("missing cf4PatchRevision"));

        // schemaVersion 0, cf4Reviewed false, macLegacySweepRemoved false, wrong sha256: refused.
        for (field, val) in [
            ("schemaVersion", serde_json::json!(0)),
            ("cf4Reviewed", serde_json::json!(false)),
            ("macLegacySweepRemoved", serde_json::json!(false)),
            ("sha256", serde_json::json!("c".repeat(64))),
        ] {
            let mut m = future_rev.clone();
            m[field] = val.clone();
            assert!(check_update(&m).is_err(), "expected refusal when {field} is {val}");
        }
    }

    #[test]
    fn windows_version_requires_all_four_reviewed_features() {
        let mut version = serde_json::json!({
            "ok": true, "command": "version",
            "data": {"version": "1.4.1", "os": "windows", "target": "x86_64"}
        });
        let verify = |value: &Value| {
            let io = WorkerIoResult {
                status: Ok(ExitStatus::default()),
                stdout: serde_json::to_vec(value).unwrap(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            };
            validate_self_test_output_with_features(&io, "windows", "x86_64")
        };
        assert!(verify(&version).is_err());
        version["data"]["cf4PatchRevision"] = policy::REVIEWED_PATCH_REVISION.into();
        version["data"]["cf4Features"] = serde_json::json!(["safe-find-stdin"]);
        assert!(verify(&version).is_err());
        version["data"]["cf4Features"] = serde_json::json!(&policy::ALL_REVIEWED_FEATURES[..3]);
        assert!(verify(&version).is_err());
        version["data"]["cf4Features"] = serde_json::json!(policy::ALL_REVIEWED_FEATURES);
        let (_, actual) = verify(&version).unwrap();
        assert!(actual.safe_find_stdin && actual.target_verify && actual.contained_screenshot && actual.guarded_input);
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "requires CF4_TEST_WINDOWS_HELPER_DIR with the built helper and manifest"]
    async fn real_windows_bundled_agent_desktop_smoke() {
        let mut env = Env::from_process();
        let dir = env.path("CF4_TEST_WINDOWS_HELPER_DIR").expect("built Windows helper directory");
        let home = tempfile::tempdir().unwrap();
        env.set("CONSENSFLOW4_HOME", home.path());
        env.set(AGENT_DESKTOP_BIN_ENV, "");
        // Hosted runners may be in session 0. Simulate only session eligibility, then exercise
        // real sibling discovery, hash verification and the supervised version subprocess.
        let engine = AgentDesktopEngine::with_config(AgentDesktopConfig {
            current_exe_override: Some(dir.join("cf-host.exe")),
            preflight_override: Some(PreflightOverride {
                session_class: Some("windows-interactive".into()),
                ..Default::default()
            }),
            ..Default::default()
        });
        let cx = ProbeContext {
            host_id: "windows-smoke".into(),
            host_label: "Windows".into(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            env,
            browser_auth_active: false,
        };
        let probe = engine.probe_sync(&cx);
        assert!(probe.engine_available, "{probe:?}");
        let verified = engine.self_test(cx).await.expect("Windows helper self-test");
        assert_eq!(verified.engine_version.as_deref(), Some("1.4.1"));
        assert_eq!(verified.availability, probe.availability);
        let availability = verified.availability.unwrap();
        assert_eq!(availability.operations.len(), 12);
        assert_eq!(availability.surfaces, [DesktopSurface::Window]);
        assert!(availability.rooted);
        assert_eq!(availability.keys.len(), 14);
        assert_eq!(availability.hotkeys.len(), 20);
        assert!(availability.gestures.is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn secure_field_proof_excludes_other_stale_errors_and_any_spawned_capture() {
        let tmp = tempfile::tempdir().unwrap();
        let receipt = serde_json::json!({
            "ok": false, "command": "screenshot",
            "error": {
                "code": "STALE_TARGET",
                "details": {"kind":"cf4_target", "reason":"protected"},
                "message":"The target window shows a protected text field",
                "disposition": {"delivery":"not_delivered", "retry":"safe"}
            }
        });
        let proves = |v: &Value| secure_field_refused_before_capture(tmp.path(), &serde_json::to_vec(v).unwrap());
        assert!(proves(&receipt));
        for other in ["frontmost", "bounds", "protected_unproven"] {
            let mut denied = receipt.clone();
            denied["error"]["details"]["reason"] = other.into();
            assert!(!proves(&denied));
        }
        let mut sharing = receipt.clone();
        sharing["error"]["message"] = "The target window content is protected".into();
        assert!(!proves(&sharing));
        std::fs::write(tmp.path().join("capture-paused"), "123").unwrap();
        assert!(!proves(&receipt));
    }

    #[test]
    fn focus_receipt_requires_same_process_and_exact_key_window() {
        let handles = HandleStore::new();
        let scope = HandleScope { host_id: "h".into(), boot_id: "b".into(), lease_generation: 1, controller_epoch: 1 };
        let handle = handles.mint_window(&scope, "42:birth".into(), "w-2".into(), "Demo".into(), None);
        let target = handles.resolve(&scope, HandleKind::Window, &handle).unwrap();
        let payload = serde_json::json!({"focused": {
            "id": "w-2", "pid": 42, "process_instance": "birth", "is_focused": true
        }});
        let delivered = Some(DesktopActionDisposition::DeliveredVerified);
        verify_focus_receipt(Some(&target), &payload, delivered).unwrap();
        let noop =
            verify_focus_receipt(Some(&target), &payload, Some(DesktopActionDisposition::NotDelivered)).unwrap_err();
        assert_eq!(noop.disposition, DesktopActionDisposition::NotDelivered);
        for (field, bad) in [
            ("id", Value::from("w-1")),
            ("pid", Value::from(43)),
            ("process_instance", Value::from("other")),
            ("is_focused", Value::from(false)),
        ] {
            let mut other = payload.clone();
            other["focused"][field] = bad;
            assert_eq!(
                verify_focus_receipt(Some(&target), &other, delivered).unwrap_err().disposition,
                DesktopActionDisposition::Unknown
            );
        }
    }

    #[test]
    fn windows_keyboard_commands_bind_the_window_and_request_a_release_guard() {
        let handles = HandleStore::new();
        let scope = HandleScope { host_id: "h".into(), boot_id: "b".into(), lease_generation: 1, controller_epoch: 1 };
        let win = handles.mint_window(
            &scope,
            "42:windows-proc-v1:100:2".into(),
            "w-12".into(),
            "Fixture".into(),
            Some(WindowGeometry { bounds: [0., 0., 400., 300.], scale: 1.5 }),
        );
        let window = handles.resolve(&scope, HandleKind::Window, &win).unwrap();
        let (generation, _) =
            handles.begin_window_observation(&scope, &window.pid_birth_tag, "w-12", Some("s1")).unwrap();
        let element = handles.mint_element(
            &scope,
            &window,
            (generation, "s1".into()),
            "@e1".into(),
            super::super::handles::BoundElementMeta {
                surface: DesktopSurface::Window,
                role: "textbox".into(),
                actions: vec![],
                protected: false,
            },
        );
        let names = policy::ALL_REVIEWED_FEATURES.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let features = HelperFeatures::from_manifest(Some(policy::REVIEWED_PATCH_REVISION), &names);
        let keys = policy::allowed_standalone_keys("windows-interactive")
            .into_iter()
            .map(|key| DesktopOp::PressKey { window_handle: win.clone(), key });
        let chords = policy::allowed_hotkeys("windows-interactive").into_iter().map(|chord| DesktopOp::Hotkey {
            window_handle: win.clone(),
            modifiers: chord.modifiers,
            key: chord.key,
        });
        let text_ops = [cf_proto::DesktopTextMode::Replace, cf_proto::DesktopTextMode::Insert]
            .map(|mode| DesktopOp::SetText { element_handle: element.clone(), text: "private".into(), mode });
        for op in keys.chain(chords).chain(text_ops) {
            let cmd = prepare_command(&handles, &scope, &op, Some(&features)).unwrap();
            assert!(cmd.use_release_guard);
            assert!(!cmd.args.iter().any(|arg| arg == "--headed"));
            let (_, target) = cmd.extra_env.iter().find(|(key, _)| key == EXPECTED_TARGET_ENV).unwrap();
            let target: Value = serde_json::from_str(target.to_str().unwrap()).unwrap();
            assert_eq!(target["processInstance"], "windows-proc-v1:100:2");
            assert_eq!(target["windowId"], "w-12");
            assert_eq!(target["scaleFactor"], 1.5);
            assert_eq!(target["requireFrontmost"], true);
        }
    }

    #[test]
    fn guarded_click_uses_window_coordinates_and_consumes_only_its_frame() {
        let handles = HandleStore::new();
        let scope = HandleScope { host_id: "h".into(), boot_id: "b".into(), lease_generation: 1, controller_epoch: 1 };
        let geometry = WindowGeometry { bounds: [-120., 60., 100., 80.], scale: 2. };
        let window_handle = handles.mint_window(
            &scope,
            "10:macos-proc-v1:200:100".into(),
            "w-7".into(),
            "Fixture".into(),
            Some(geometry),
        );
        let window = handles.resolve(&scope, HandleKind::Window, &window_handle).unwrap();
        let features = HelperFeatures { target_verify: true, guarded_input: true, ..Default::default() };
        for (gesture, button, count) in [
            (DesktopGesture::Click, "left", "1"),
            (DesktopGesture::RightClick, "right", "1"),
            (DesktopGesture::DoubleClick, "left", "2"),
        ] {
            let (generation, _) = handles.begin_window_observation(&scope, &window.pid_birth_tag, "w-7", None).unwrap();
            let frame_handle = handles.mint_frame(
                &scope,
                &window,
                generation,
                super::super::handles::BoundFrameMeta {
                    width: 200,
                    height: 160,
                    window_x: -120.,
                    window_y: 60.,
                    window_width: 100.,
                    window_height: 80.,
                    scale_factor: 2.,
                    consumed: false,
                },
            );
            let op = DesktopOp::Pointer {
                window_handle: window_handle.clone(),
                frame_handle,
                gesture,
                x: 100,
                y: 80,
                to_x: None,
                to_y: None,
            };
            let prepared = prepare_command(&handles, &scope, &op, Some(&features)).unwrap();
            assert!(prepared.use_release_guard);
            assert_eq!(
                prepared.args,
                [
                    "--headed",
                    "mouse-click",
                    "--window-id",
                    "w-7",
                    "--window-xy=50.25,40.25",
                    "--button",
                    button,
                    "--count",
                    count,
                ]
            );
            assert_eq!(prepared.extra_env.len(), 1);
            let (name, value) = &prepared.extra_env[0];
            assert_eq!(name, EXPECTED_TARGET_ENV);
            let target: Value = serde_json::from_str(value.to_str().unwrap()).unwrap();
            assert_eq!(target["pid"], 10);
            assert_eq!(target["processInstance"], "macos-proc-v1:200:100");
            assert_eq!(target["requireFrontmost"], true);
            assert_eq!(target["windowId"], "w-7");
            assert_eq!(target["point"], serde_json::json!({"x": -69.75, "y":100.25}));
            assert!(prepare_command(&handles, &scope, &op, Some(&features)).is_err());

            let receipt = serde_json::json!({
                "action":"mouse-click", "count":count.parse::<u32>().unwrap(),
                "window_id":"w-7", "window_x":50.25, "window_y":40.25,
                "target":{"kind":"window", "id":"w-7", "process":{"pid":10,"instance":"macos-proc-v1:200:100"}},
                "steps":[
                    {"label":"CGEventPostCursorMove", "mechanism":"physical_synthetic", "outcome":"succeeded", "verified":false},
                    {"label":"CGEventPostToPid", "mechanism":"physical_synthetic", "outcome":"succeeded", "verified":false}
                ]
            });
            let check = |v: &Value| {
                verify_click_receipt(
                    prepared.bound_target.as_ref(),
                    v,
                    gesture,
                    100,
                    80,
                    DesktopActionDisposition::DeliveredUnverified,
                )
            };
            check(&receipt).unwrap();
            for (path, bad) in [
                ("/steps", serde_json::json!([receipt["steps"][1]])),
                ("/steps/1/label", Value::from("AXPress")),
                ("/steps/0/mechanism", Value::from("semantic_api")),
                ("/steps/0/outcome", Value::from("skipped")),
                ("/target/process/instance", Value::from("other")),
                ("/target/id", Value::from("w-8")),
                ("/count", Value::from(3)),
                ("/window_x", Value::from(-69.75)),
            ] {
                let mut other = receipt.clone();
                *other.pointer_mut(path).unwrap() = bad;
                assert_eq!(check(&other).unwrap_err().disposition, DesktopActionDisposition::Unknown);
            }
        }
    }

    #[test]
    fn clean_child_env_strips_cf4_secrets_and_proxies_and_sets_ad_home_and_dnt() {
        let host_env = Env::from_pairs([
            ("PATH", "/usr/bin:/bin"),
            ("HOME", "/Users/alice"),
            ("LANG", "en_US.UTF-8"),
            ("LC_ALL", "C"),
            ("CF4_TOKEN", "secret-cf4-token"),
            ("CF4_AGENT_DESKTOP_BIN", "/tmp/bin"),
            ("CONSENSFLOW4_HOME", "/Users/alice/.consensflow4"),
            ("ANTHROPIC_API_KEY", "sk-ant-secret"),
            ("OPENAI_API_KEY", "sk-openai-secret"),
            ("HTTP_PROXY", "http://proxy:8080"),
            ("HTTPS_PROXY", "http://proxy:8080"),
        ]);
        let ad_home = PathBuf::from("/tmp/state/lease-1/ad-home");
        let cleaned = build_clean_child_env(&host_env, &ad_home);
        let map: std::collections::HashMap<String, String> = cleaned
            .into_iter()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned()))
            .collect();

        assert_eq!(map.get("PATH").map(String::as_str), Some("/usr/bin:/bin"));
        assert_eq!(map.get("HOME").map(String::as_str), Some("/Users/alice"));
        assert_eq!(map.get("LANG").map(String::as_str), Some("en_US.UTF-8"));
        assert_eq!(map.get("LC_ALL").map(String::as_str), Some("C"));
        assert_eq!(map.get("AGENT_DESKTOP_HOME").map(String::as_str), Some("/tmp/state/lease-1/ad-home"));
        assert_eq!(map.get("DO_NOT_TRACK").map(String::as_str), Some("1"));

        for forbidden in [
            "CF4_TOKEN",
            "CF4_AGENT_DESKTOP_BIN",
            "CONSENSFLOW4_HOME",
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "HTTP_PROXY",
            "HTTPS_PROXY",
        ] {
            assert!(!map.contains_key(forbidden), "forbidden var {forbidden} leaked into child env");
        }
    }

    #[test]
    fn pre_projection_redaction_strips_all_sensitive_roles_subroles_classes_states_and_flags() {
        assert!(is_protected_node("AXSecureTextField", &[]));
        assert!(is_protected_node("passwordField", &[]));
        assert!(is_protected_node("secureTextField", &[]));
        assert!(is_protected_node("secretInput", &[]));
        assert!(is_protected_node("passcodeEntry", &[]));
        assert!(is_protected_node("AXPinField", &[]));
        assert!(is_protected_node("credentialBox", &[]));
        assert!(is_protected_node("authTokenInput", &[]));
        assert!(is_protected_node("text", &["enabled".into(), "protected".into()]));
        assert!(is_protected_node("text", &["masked".into()]));
        assert!(is_protected_node("text", &["secure".into()]));
        assert!(is_protected_node("text", &["hidden".into()]));
        assert!(is_protected_node("text", &["secret".into()]));
        assert!(!is_protected_node("textfield", &["enabled".into(), "focused".into()]));
        assert!(!is_protected_node("spinbutton", &["enabled".into()]));

        let handles = HandleStore::new();
        let scope = HandleScope { host_id: "h".into(), boot_id: "b".into(), lease_generation: 1, controller_epoch: 1 };
        let win_h =
            handles.mint(&scope, HandleKind::Window, "10:100".into(), "@w1".into(), "Login".into(), None, "@w1".into());
        let bound_win = handles.resolve(&scope, HandleKind::Window, &win_h).unwrap();

        let payload = serde_json::json!({
            "snapshotId": "snap-redaction-1",
            "root": {
                "ref": "@w1",
                "role": "window",
                "label": "Login",
                "children": [
                    { "ref": "@e1", "role": "textfield", "label": "User", "value": "alice" },
                    { "ref": "@e2", "role": "AXSecureTextField", "label": "Pass", "value": "TOP_SECRET_PW" },
                    { "ref": "@e3", "role": "textfield", "subrole": "AXSecureTextField", "label": "Sub", "value": "SUBROLE_SECRET" },
                    { "ref": "@e4", "role": "textfield", "className": "CredentialField", "label": "Cred", "value": "CRED_SECRET" },
                    { "ref": "@e5", "role": "textfield", "label": "API Key", "state": ["protected"], "value": "SECRET_KEY" },
                    { "ref": "@e6", "role": "textfield", "label": "Hidden", "state": ["hidden"], "value": "HIDDEN_SECRET" },
                    { "ref": "@e7", "role": "textfield", "label": "PIN", "masked": true, "value": "9999" },
                    { "ref": "@e8", "role": "textfield", "label": "Flagged", "isPassword": true, "value": "FLAG_SECRET" }
                ]
            }
        });
        let (root, truncated, _) =
            parse_snapshot_tree(&handles, &scope, Some(&bound_win), &payload, &payload, 8, 64).unwrap();
        assert!(!truncated);
        assert_eq!(root.children[0].value.as_deref(), Some("alice"));
        for idx in 1..root.children.len() {
            assert_eq!(root.children[idx].value, None, "sensitive child {idx} must have value = None");
        }
        let serialized = serde_json::to_string(&root).unwrap();
        for canary in
            ["TOP_SECRET_PW", "SUBROLE_SECRET", "CRED_SECRET", "SECRET_KEY", "HIDDEN_SECRET", "9999", "FLAG_SECRET"]
        {
            assert!(!serialized.contains(canary), "secret canary {canary} leaked into projected tree");
        }
    }

    #[cfg(unix)]
    #[test]
    fn typed_receipts_refuse_empty_exit_zero_and_not_delivered_and_never_leak_stderr() {
        use std::os::unix::process::ExitStatusExt as _;

        let handles = HandleStore::new();
        let scope = HandleScope { host_id: "h".into(), boot_id: "b".into(), lease_generation: 1, controller_epoch: 1 };
        let ok_status = ExitStatus::from_raw(0);
        let fail_status = ExitStatus::from_raw(256); // exit code 1

        // 1. Exit-0 `{}` on mutating op MUST be refused as `Unknown` (NEVER `DeliveredVerified`!).
        let err_empty = parse_worker_reply(
            &handles,
            &scope,
            None,
            &DesktopOp::InvokeControl { element_handle: "cfel_1_a".into() },
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(ok_status),
                stdout: b"{}".to_vec(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(err_empty.disposition, DesktopActionDisposition::Unknown);
        assert_eq!(err_empty.code, DesktopErrorCode::InvalidRequest);

        // 2. Exit-0 `{"ok": true}` without explicit `disposition` on mutating op -> `Unknown`!
        let err_no_disp = parse_worker_reply(
            &handles,
            &scope,
            None,
            &DesktopOp::InvokeControl { element_handle: "cfel_1_a".into() },
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(ok_status),
                stdout: br#"{"ok":true,"data":{}}"#.to_vec(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(err_no_disp.disposition, DesktopActionDisposition::Unknown);

        // 3. Exit-0 `{"ok": true, "command": "click", "data": {"disposition": "notDelivered"}}` MUST NEVER return `ok: true`!
        let err_nd = parse_worker_reply(
            &handles,
            &scope,
            None,
            &DesktopOp::InvokeControl { element_handle: "cfel_1_a".into() },
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(ok_status),
                stdout: br#"{"ok":true,"command":"click","data":{"disposition":"notDelivered"}}"#.to_vec(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(err_nd.disposition, DesktopActionDisposition::NotDelivered);

        // 4. Exit-0 `{}` and `{"ok": true}` without typed array/tree on read ops fail closed!
        for read_op in [
            DesktopOp::ListApps,
            DesktopOp::ListWindows { app: None },
            DesktopOp::InspectWindow {
                window_handle: "cfwin_1_a".into(),
                max_depth: None,
                max_nodes: None,
                root_handle: None,
                surface: None,
            },
        ] {
            for payload in [b"{}".as_slice(), br#"{"ok":true,"data":{}}"#.as_slice()] {
                let err = parse_worker_reply(
                    &handles,
                    &scope,
                    None,
                    &read_op,
                    None,
                    "Desktop · Local".into(),
                    WorkerIoResult {
                        status: Ok(ok_status),
                        stdout: payload.to_vec(),
                        stdout_exceeded: false,
                        stderr: Vec::new(),
                    },
                )
                .unwrap_err();
                assert_eq!(err.disposition, DesktopActionDisposition::NotDelivered);
                assert_eq!(err.code, DesktopErrorCode::InvalidRequest);
            }
        }

        // 5. Raw child stderr text MUST NEVER leak into public error messages!
        let secret_stderr = b"FATAL: /Users/alice/.secret/token=STDERR_CANARY_9911 crashed";
        let err_stderr = parse_worker_reply(
            &handles,
            &scope,
            None,
            &DesktopOp::ListApps,
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(fail_status),
                stdout: br#"{"ok":false,"error":{"code":"stale_target","message":"RAW_WORKER_SECRET_PATH"}}"#.to_vec(),
                stdout_exceeded: false,
                stderr: secret_stderr.to_vec(),
            },
        )
        .unwrap_err();
        assert_eq!(err_stderr.code, DesktopErrorCode::StaleTarget);
        assert!(!err_stderr.message.contains("STDERR_CANARY_9911"), "raw stderr leaked: {}", err_stderr.message);
        assert!(
            !err_stderr.message.contains("RAW_WORKER_SECRET_PATH"),
            "raw worker msg leaked: {}",
            err_stderr.message
        );
    }

    #[cfg(unix)]
    #[test]
    fn reviewed_helper_discovery_refuses_blind_path_and_verifies_manifest_sha256() {
        use std::os::unix::fs::PermissionsExt as _;

        let tmp = tempfile::tempdir().unwrap();
        let sentinel = tmp.path().join("invoked.marker");
        let make_bin = |dir: &Path, name: &str| {
            std::fs::create_dir_all(dir).unwrap();
            let path = dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\necho \"$*\" >> '{}'\nexit 0\n", sentinel.display())).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };

        // 1. Blind PATH binary MUST BE REFUSED even with a manifest sitting on PATH!
        let path_dir = tmp.path().join("path-bin");
        let path_bin = make_bin(&path_dir, "agent-desktop");
        write_reviewed_manifest(&path_bin);
        let env_path_only = Env::from_pairs([("PATH", path_dir.to_string_lossy().as_ref())]);
        assert_eq!(
            discover_binary(&AgentDesktopConfig::default(), &env_path_only),
            None,
            "blind PATH agent-desktop must NEVER be discovered"
        );

        // 2. Managed `<cf_home>/runtime/agent-desktop` WITHOUT manifest is REFUSED.
        let cf_home = tmp.path().join("cf-home");
        let runtime_bin = make_bin(&cf_home.join("runtime"), "agent-desktop");
        let env_runtime = Env::from_pairs([
            ("PATH", path_dir.to_string_lossy().as_ref()),
            ("CONSENSFLOW4_HOME", cf_home.to_string_lossy().as_ref()),
        ]);
        assert_eq!(
            discover_binary(&AgentDesktopConfig::default(), &env_runtime),
            None,
            "unmanifested managed runtime binary must be refused"
        );

        // 3. Managed `<cf_home>/runtime/agent-desktop` WITH valid manifest & SHA-256 is ACCEPTED
        //    and returned as its canonicalized absolute path!
        let runtime_manifest = write_reviewed_manifest(&runtime_bin);
        let canon_runtime_bin = std::fs::canonicalize(&runtime_bin).unwrap();
        assert_eq!(discover_binary(&AgentDesktopConfig::default(), &env_runtime), Some(canon_runtime_bin.clone()));

        // Tampering with the binary mismatches SHA-256 -> IMMEDIATELY REFUSED!
        std::fs::write(&runtime_bin, "#!/bin/sh\necho tampered\n").unwrap();
        assert_eq!(
            discover_binary(&AgentDesktopConfig::default(), &env_runtime),
            None,
            "tampered binary with SHA-256 mismatch must be refused"
        );
        // Re-sign manifest with `macLegacySweepRemoved: false` -> REFUSED!
        let tampered_sha = sha256_file_hex(&runtime_bin).unwrap();
        std::fs::write(
            &runtime_manifest,
            serde_json::to_vec(&AgentDesktopManifest {
                schema_version: 1,
                cf4_reviewed: true,
                mac_legacy_sweep_removed: false,
                cf4_patch_revision: None,
                features: Vec::new(),
                sha256: tampered_sha,
            })
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            discover_binary(&AgentDesktopConfig::default(), &env_runtime),
            None,
            "manifest with macLegacySweepRemoved=false must be refused"
        );
        // Restore valid manifest.
        write_reviewed_manifest(&runtime_bin);
        assert_eq!(discover_binary(&AgentDesktopConfig::default(), &env_runtime), Some(canon_runtime_bin));

        // 4. `CF4_AGENT_DESKTOP_BIN` requires a matching sibling `.manifest.json`!
        let env_bin = make_bin(&tmp.path().join("env-bin"), "agent-desktop");
        let canon_env_bin = std::fs::canonicalize(&env_bin).unwrap();
        let env_explicit = Env::from_pairs([
            ("PATH", path_dir.to_string_lossy().as_ref()),
            ("CONSENSFLOW4_HOME", cf_home.to_string_lossy().as_ref()),
            (AGENT_DESKTOP_BIN_ENV, env_bin.to_string_lossy().as_ref()),
        ]);
        assert_eq!(
            discover_binary(&AgentDesktopConfig::default(), &env_explicit),
            None,
            "CF4_AGENT_DESKTOP_BIN without manifest must fail closed (never fall back)"
        );
        write_reviewed_manifest(&env_bin);
        assert_eq!(discover_binary(&AgentDesktopConfig::default(), &env_explicit), Some(canon_env_bin));

        // 5. `config.binary_override` beats everything; probe() NEVER executes any binary!
        let override_bin = make_bin(&tmp.path().join("override-bin"), "agent-desktop");
        let canon_override_bin = std::fs::canonicalize(&override_bin).unwrap();
        write_reviewed_manifest(&override_bin);
        let cfg = AgentDesktopConfig {
            binary_override: Some(override_bin),
            preflight_override: Some(PreflightOverride::ready_for("macos")),
            ..AgentDesktopConfig::default()
        };
        assert_eq!(discover_binary(&cfg, &env_explicit), Some(canon_override_bin));

        let engine = AgentDesktopEngine::with_config(cfg);
        let view = engine.probe_sync(&ProbeContext {
            host_id: "h1".into(),
            host_label: "Local".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            env: env_explicit,
            browser_auth_active: false,
        });
        assert!(view.engine_available);
        assert_eq!(view.engine_name, "agent-desktop");
        assert!(view.semantic_supported);
        assert!(!view.image_supported);
        assert_eq!(view.screen_recording_granted, Some(false));
        assert!(!sentinel.exists(), "probe() MUST NEVER execute agent-desktop binary or `agent-desktop version`!");
    }

    /// Critical #8 regression: bare relative filenames (`CF4_AGENT_DESKTOP_BIN=my-helper`,
    /// `./my-helper`, relative `CONSENSFLOW4_HOME`, relative `binary_override`) MUST be refused
    /// BEFORE hashing or manifest lookup; symlinked absolute paths resolve via `canonicalize`
    /// BEFORE SHA-256 and sibling manifest verification!
    #[cfg(unix)]
    #[test]
    fn bare_relative_helper_paths_refused_and_symlink_canonicalized() {
        use std::os::unix::fs::{symlink, PermissionsExt as _};

        let tmp = tempfile::tempdir().unwrap();
        let real_dir = tmp.path().join("real-bin");
        std::fs::create_dir_all(&real_dir).unwrap();
        let real_bin = real_dir.join("my-helper");
        std::fs::write(&real_bin, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&real_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        write_reviewed_manifest(&real_bin);

        // 1. Bare filename & relative paths in `CF4_AGENT_DESKTOP_BIN` MUST be refused!
        for rel in ["my-helper", "./my-helper", "../real-bin/my-helper"] {
            let env_rel =
                Env::from_pairs([("PATH", real_dir.to_string_lossy().as_ref()), (AGENT_DESKTOP_BIN_ENV, rel)]);
            assert_eq!(
                discover_reviewed_binary(&AgentDesktopConfig::default(), &env_rel, "macos", false),
                None,
                "relative CF4_AGENT_DESKTOP_BIN={rel:?} must be refused"
            );
            assert!(
                compute_runtime_fingerprint(&AgentDesktopConfig::default(), &env_rel).contains("non-absolute-refused"),
                "fingerprint must refuse relative CF4_AGENT_DESKTOP_BIN={rel:?}"
            );
        }

        // 2. Relative `binary_override` and relative `CONSENSFLOW4_HOME` MUST be refused!
        let rel_override_cfg =
            AgentDesktopConfig { binary_override: Some(PathBuf::from("my-helper")), ..AgentDesktopConfig::default() };
        let empty_env = Env::from_pairs(std::iter::empty::<(&str, &str)>());
        assert_eq!(discover_reviewed_binary(&rel_override_cfg, &empty_env, "macos", false), None);

        let rel_home_env = Env::from_pairs([("CONSENSFLOW4_HOME", "relative-cf-home")]);
        assert_eq!(discover_reviewed_binary(&AgentDesktopConfig::default(), &rel_home_env, "macos", false), None);

        // 3. Symlinked absolute path canonicalizes BEFORE SHA-256 and sibling manifest lookup,
        //    returning ONLY the canonicalized absolute `PathBuf`!
        let link_dir = tmp.path().join("link-dir");
        std::fs::create_dir_all(&link_dir).unwrap();
        let link_bin = link_dir.join("alias-helper");
        symlink(&real_bin, &link_bin).unwrap();
        let env_link = Env::from_pairs([(AGENT_DESKTOP_BIN_ENV, link_bin.to_string_lossy().as_ref())]);
        let verified = discover_reviewed_binary(&AgentDesktopConfig::default(), &env_link, "macos", false)
            .expect("canonical target with valid manifest must verify");
        assert!(verified.path.is_absolute());
        assert_eq!(verified.path, std::fs::canonicalize(&real_bin).unwrap());
    }

    /// Critical #12 regression: rejects bare PID-only (`pid:42`) fallback, over-long/truncated
    /// identity tokens, duplicate raw window identities, duplicate `@e1` element refs, missing/
    /// mismatched helper `snapshotId`, and binds & forwards the exact helper `snapshotId` verbatim!
    #[cfg(unix)]
    #[test]
    fn strict_target_identity_rejects_pid_only_overlong_duplicates_and_binds_helper_snapshot_id() {
        use std::os::unix::process::ExitStatusExt as _;

        let handles = HandleStore::new();
        let scope = HandleScope { host_id: "h".into(), boot_id: "b".into(), lease_generation: 1, controller_epoch: 1 };
        let ok_status = ExitStatus::from_raw(0);
        let run_parse = |op: &DesktopOp, bound: Option<&crate::desktop::handles::BoundHandle>, body: Value| {
            parse_worker_reply(
                &handles,
                &scope,
                None,
                op,
                bound,
                "Desktop · Local".into(),
                WorkerIoResult {
                    status: Ok(ok_status),
                    stdout: serde_json::to_vec(&body).unwrap(),
                    stdout_exceeded: false,
                    stderr: Vec::new(),
                },
            )
        };

        // 1. `ListWindows`: bare `pid` without `pidBirthTag` -> REFUSED (no `pid:42` synthesis!).
        let err_bare_pid = run_parse(
            &DesktopOp::ListWindows { app: None },
            None,
            serde_json::json!({"ok":true,"data":{"windows":[{"ref":"@w1","appName":"Notes","title":"Doc","pid":42}]}}),
        )
        .unwrap_err();
        assert_eq!(err_bare_pid.code, DesktopErrorCode::InvalidRequest);
        assert_eq!(err_bare_pid.disposition, DesktopActionDisposition::NotDelivered);

        // 2. `ListWindows`: explicit `"pidBirthTag": "pid:42"` -> REFUSED!
        let err_synth = run_parse(
            &DesktopOp::ListWindows { app: None },
            None,
            serde_json::json!({"ok":true,"data":{"windows":[{"ref":"@w1","appName":"Notes","title":"Doc","pidBirthTag":"pid:42"}]}}),
        )
        .unwrap_err();
        assert_eq!(err_synth.code, DesktopErrorCode::InvalidRequest);

        // 3. `ListWindows`: over-long `pidBirthTag` (>64) or over-long `windowId` (>256) -> REFUSED (NOT truncated!).
        let long_birth = format!("42:{}", "9".repeat(80));
        assert!(run_parse(
            &DesktopOp::ListWindows { app: None },
            None,
            serde_json::json!({"ok":true,"data":{"windows":[{"ref":"@w1","pidBirthTag":long_birth}]}}),
        )
        .is_err());
        let long_win = format!("@w{}", "x".repeat(300));
        assert!(run_parse(
            &DesktopOp::ListWindows { app: None },
            None,
            serde_json::json!({"ok":true,"data":{"windows":[{"ref":long_win,"pidBirthTag":"42:100"}]}}),
        )
        .is_err());

        // 4. `ListWindows`: duplicate raw window identity -> REFUSED!
        assert!(run_parse(
            &DesktopOp::ListWindows { app: None },
            None,
            serde_json::json!({"ok":true,"data":{"windows":[
                {"ref":"@w1","pidBirthTag":"42:100","title":"First"},
                {"ref":"@w1","pidBirthTag":"42:100","title":"Duplicate"}
            ]}}),
        )
        .is_err());

        // 5. Valid `ListWindows` succeeds and mints a bound window handle.
        let win_reply = run_parse(
            &DesktopOp::ListWindows { app: None },
            None,
            serde_json::json!({"ok":true,"command":"list-windows","data":{"windows":[{"ref":"@w1","appName":"Notes","title":"Doc","pidBirthTag":"42:100"}]}}),
        )
        .unwrap();
        let win_handle = win_reply.windows[0].handle.clone();
        let bound_win = handles.resolve(&scope, HandleKind::Window, &win_handle).unwrap();

        // 6. `InspectWindow`: missing or empty or over-long `snapshotId` -> REFUSED!
        for bad_snap in [
            serde_json::json!({"ok":true,"data":{"root":{"ref":"@root","role":"window"}}}),
            serde_json::json!({"ok":true,"data":{"snapshotId":"","root":{"ref":"@root","role":"window"}}}),
            serde_json::json!({"ok":true,"data":{"snapshotId":"s".repeat(300),"root":{"ref":"@root","role":"window"}}}),
        ] {
            assert!(run_parse(
                &DesktopOp::InspectWindow {
                    window_handle: win_handle.clone(),
                    max_depth: None,
                    max_nodes: None,
                    root_handle: None,
                    surface: None,
                },
                Some(&bound_win),
                bad_snap,
            )
            .is_err());
        }

        // 7. `InspectWindow`: bare `pid` without `pidBirthTag` or mismatched `pidBirthTag` -> REFUSED!
        assert!(run_parse(
            &DesktopOp::InspectWindow {
                window_handle: win_handle.clone(),
                max_depth: None,
                max_nodes: None,
                root_handle: None,
                surface: None,
            },
            Some(&bound_win),
            serde_json::json!({"ok":true,"data":{"snapshotId":"s-1","pid":42,"root":{"ref":"@root","role":"window"}}}),
        )
        .is_err());
        assert!(run_parse(
            &DesktopOp::InspectWindow {
                window_handle: win_handle.clone(),
                max_depth: None,
                max_nodes: None,
                root_handle: None,
                surface: None,
            },
            Some(&bound_win),
            serde_json::json!({"ok":true,"data":{"snapshotId":"s-1","pidBirthTag":"42:999","root":{"ref":"@root","role":"window"}}}),
        )
        .is_err());

        // 8. `InspectWindow`: valid snapshot binds EXACT helper `snapshotId` `"helper-snap-xyz"`!
        let snap_ok = run_parse(
            &DesktopOp::InspectWindow {
                window_handle: win_handle.clone(),
                max_depth: None,
                max_nodes: None,
                root_handle: None,
                surface: None,
            },
            Some(&bound_win),
            serde_json::json!({"ok":true,"command":"snapshot","data":{"snapshotId":"helper-snap-xyz","pidBirthTag":"42:100","root":{
                "ref":"@root","role":"window","children":[
                    {"ref":"@e1","role":"button","label":"OK"}
                ]
            }}}),
        )
        .unwrap();
        let el_handle = snap_ok.root.unwrap().children[0].handle.clone();

        // Forwarded CLI args for InvokeControl / SetText / Scroll MUST carry the real
        // `agent-desktop v1.4.1` subcommand and snapshot-qualified ref `@helper-snap-xyz:e1`
        // without any `--json` flag!
        let invoke_argv: Vec<String> =
            prepare_command(&handles, &scope, &DesktopOp::InvokeControl { element_handle: el_handle.clone() }, None)
                .unwrap()
                .args
                .iter()
                .map(|s| s.to_string_lossy().into_owned())
                .collect();
        assert_eq!(invoke_argv, vec!["click", "@helper-snap-xyz:e1"]);

        let replace_argv: Vec<String> = prepare_command(
            &handles,
            &scope,
            &DesktopOp::SetText {
                element_handle: el_handle.clone(),
                text: "hi".into(),
                mode: cf_proto::DesktopTextMode::Replace,
            },
            None,
        )
        .unwrap()
        .args
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
        assert_eq!(replace_argv, vec!["set-value", "@helper-snap-xyz:e1", "--stdin"]);

        let insert_argv: Vec<String> = prepare_command(
            &handles,
            &scope,
            &DesktopOp::SetText {
                element_handle: el_handle.clone(),
                text: "hi".into(),
                mode: cf_proto::DesktopTextMode::Insert,
            },
            None,
        )
        .unwrap()
        .args
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
        assert_eq!(insert_argv, vec!["type", "@helper-snap-xyz:e1", "--stdin"]);

        let scroll_argv: Vec<String> = prepare_command(
            &handles,
            &scope,
            &DesktopOp::Scroll {
                element_handle: el_handle.clone(),
                direction: cf_proto::DesktopScrollDirection::Down,
                amount: Some(1),
            },
            None,
        )
        .unwrap()
        .args
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
        assert_eq!(scroll_argv, vec!["scroll", "@helper-snap-xyz:e1", "--direction", "down", "--amount", "1"]);

        // 9. `InspectWindow`: duplicate raw element ref (`@e1` twice) AND over-long ref -> REFUSED
        //    atomically without corrupting the valid prior snapshot handle!
        let dup_err = run_parse(
            &DesktopOp::InspectWindow {
                window_handle: win_handle.clone(),
                max_depth: None,
                max_nodes: None,
                root_handle: None,
                surface: None,
            },
            Some(&bound_win),
            serde_json::json!({"ok":true,"command":"snapshot","data":{"snapshotId":"helper-snap-dup","root":{
                "ref":"@root","role":"window","children":[
                    {"ref":"@e1","role":"button","label":"Save"},
                    {"ref":"@e1","role":"button","label":"Delete"}
                ]
            }}}),
        )
        .unwrap_err();
        assert_eq!(dup_err.code, DesktopErrorCode::InvalidRequest);
        // Prior valid snapshot handle stayed intact because duplicate rejection is atomic!
        assert!(handles.resolve(&scope, HandleKind::Element, &el_handle).is_ok());

        let long_ref = format!("@e{}", "a".repeat(300));
        assert!(run_parse(
            &DesktopOp::InspectWindow {
                window_handle: win_handle.clone(),
                max_depth: None,
                max_nodes: None,
                root_handle: None,
                surface: None,
            },
            Some(&bound_win),
            serde_json::json!({"ok":true,"command":"snapshot","data":{"snapshotId":"helper-snap-long","root":{
                "ref":"@root","role":"window","children":[{"ref":long_ref,"role":"button"}]
            }}}),
        )
        .is_err());

        // 10. Second valid `InspectWindow` returning a different helper `snapshotId` (or even the
        //     same one!) immediately invalidates `el_handle` (`StaleTarget`)!
        let _snap2 = run_parse(
            &DesktopOp::InspectWindow {
                window_handle: win_handle,
                max_depth: None,
                max_nodes: None,
                root_handle: None,
                surface: None,
            },
            Some(&bound_win),
            serde_json::json!({"ok":true,"command":"snapshot","data":{"snapshotId":"helper-snap-new","root":{
                "ref":"@root","role":"window","children":[{"ref":"@e1","role":"button","label":"OK"}]
            }}}),
        )
        .unwrap();
        let stale_err = handles.resolve(&scope, HandleKind::Element, &el_handle).unwrap_err();
        assert_eq!(stale_err.code, DesktopErrorCode::StaleTarget);
        assert_eq!(stale_err.disposition, DesktopActionDisposition::NotDelivered);
    }

    /// Critical #13 regression: redaction inspects COMPLETE untruncated raw role + BOTH `state`
    /// and `states` arrays (including index 33+ `protected` and `"sensitive"`!), AND contradictory
    /// root/data receipts or explicit `disposition: "unknown"` with error ALWAYS return `Unknown`!
    #[cfg(unix)]
    #[test]
    fn pre_truncation_redaction_and_contradictory_receipts_fail_closed() {
        use std::os::unix::process::ExitStatusExt as _;

        let handles = HandleStore::new();
        let scope = HandleScope { host_id: "h".into(), boot_id: "b".into(), lease_generation: 1, controller_epoch: 1 };
        let win_h =
            handles.mint(&scope, HandleKind::Window, "10:100".into(), "@w1".into(), "App".into(), None, "@w1".into());
        let bound_win = handles.resolve(&scope, HandleKind::Window, &win_h).unwrap();

        // Build a state array with 34 benign tags followed by `"protected"` at index 34 (past MAX_NODE_TAGS=32!).
        let mut long_states: Vec<Value> = (0..34).map(|i| Value::String(format!("benign_{i}"))).collect();
        long_states.push(Value::String("protected".into()));
        let overlong_role = format!("{}PasswordField", "a".repeat(140));

        let payload = serde_json::json!({
            "snapshotId": "snap-redaction-2",
            "root": {
                "ref": "@root",
                "role": "window",
                "children": [
                    { "ref": "@e1", "role": "textfield", "state": long_states, "value": "STATE_34_SECRET" },
                    { "ref": "@e2", "role": "textfield", "state": ["enabled"], "states": ["protected"], "value": "SECOND_ARRAY_SECRET" },
                    { "ref": "@e3", "role": "textfield", "state": ["sensitive"], "value": "SENSITIVE_STATE_SECRET" },
                    { "ref": "@e4", "role": "sensitiveInput", "value": "SENSITIVE_ROLE_SECRET" },
                    { "ref": "@e5", "role": overlong_role, "value": "OVERLONG_ROLE_SECRET" },
                    { "ref": "@e6", "role": "textfield", "state": ["enabled"], "value": "SAFE_PUBLIC_VALUE" }
                ]
            }
        });
        let (root, _, _) = parse_snapshot_tree(&handles, &scope, Some(&bound_win), &payload, &payload, 8, 64).unwrap();
        for idx in 0..5 {
            assert_eq!(root.children[idx].value, None, "sensitive child {idx} must be redacted");
        }
        assert_eq!(root.children[5].value.as_deref(), Some("SAFE_PUBLIC_VALUE"));
        let serialized = serde_json::to_string(&root).unwrap();
        for canary in [
            "STATE_34_SECRET",
            "SECOND_ARRAY_SECRET",
            "SENSITIVE_STATE_SECRET",
            "SENSITIVE_ROLE_SECRET",
            "OVERLONG_ROLE_SECRET",
        ] {
            assert!(!serialized.contains(canary), "secret canary {canary} leaked!");
        }

        // Contradictory receipts -> ALWAYS `Unknown` (`ok: false`)!
        let ok_status = ExitStatus::from_raw(0);
        let fail_status = ExitStatus::from_raw(256);
        let invoke_op = DesktopOp::InvokeControl { element_handle: "cfel_1_a".into() };

        // 1. Root `notDelivered` + `data.deliveredVerified` -> `Unknown`!
        let contra_disp = parse_worker_reply(
            &handles,
            &scope,
            None,
            &invoke_op,
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(ok_status),
                stdout: br#"{"ok":true,"disposition":"notDelivered","data":{"disposition":"deliveredVerified"}}"#
                    .to_vec(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(contra_disp.disposition, DesktopActionDisposition::Unknown);
        assert_eq!(contra_disp.code, DesktopErrorCode::InvalidRequest);

        // 2. Root `ok: true` + `data.ok: false` -> `Unknown`!
        let contra_ok = parse_worker_reply(
            &handles,
            &scope,
            None,
            &invoke_op,
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(ok_status),
                stdout: br#"{"ok":true,"data":{"ok":false,"disposition":"deliveredVerified"}}"#.to_vec(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(contra_ok.disposition, DesktopActionDisposition::Unknown);

        // 3. Explicit `disposition: "unknown"` paired with error `"invalid"` -> MUST stay `Unknown`!
        let explicit_unknown = parse_worker_reply(
            &handles,
            &scope,
            None,
            &invoke_op,
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(fail_status),
                stdout: br#"{"ok":false,"disposition":"unknown","error":{"code":"invalid","message":"ambiguous"}}"#
                    .to_vec(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(explicit_unknown.code, DesktopErrorCode::InvalidRequest);
        assert_eq!(
            explicit_unknown.disposition,
            DesktopActionDisposition::Unknown,
            "explicit disposition=unknown must NEVER be downgraded to NotDelivered even on error=invalid!"
        );

        // 4. `ok: false` + `disposition: "deliveredVerified"` -> contradictory -> `Unknown`!
        let delivered_on_err = parse_worker_reply(
            &handles,
            &scope,
            None,
            &invoke_op,
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(fail_status),
                stdout: br#"{"ok":false,"disposition":"deliveredVerified","error":{"code":"invalid"}}"#.to_vec(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(delivered_on_err.disposition, DesktopActionDisposition::Unknown);

        // 5. Exit 0 with `ok: true` + `error` carrying `deliveredVerified` -> conflicting
        //    success/error envelope MUST fail closed as `Unknown` (never `ok: true DeliveredVerified`!).
        let err_obj_delivered = parse_worker_reply(
            &handles,
            &scope,
            None,
            &invoke_op,
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(ok_status),
                stdout: br#"{"ok":true,"error":{"code":"stale_target","disposition":"deliveredVerified"}}"#.to_vec(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(err_obj_delivered.disposition, DesktopActionDisposition::Unknown);
        assert_eq!(err_obj_delivered.code, DesktopErrorCode::InvalidRequest);

        // 6. Exit 0 with `ok: true` + nested `data.error` -> conflicting envelope -> `Unknown`!
        let nested_err = parse_worker_reply(
            &handles,
            &scope,
            None,
            &invoke_op,
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(ok_status),
                stdout: br#"{"ok":true,"data":{"disposition":"deliveredVerified","error":{"code":"invalid"}}}"#
                    .to_vec(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(nested_err.disposition, DesktopActionDisposition::Unknown);
        assert_eq!(nested_err.code, DesktopErrorCode::InvalidRequest);
    }

    /// Blocker #12 regression: duplicate element refs past `max_nodes` / `max_depth` AND duplicate
    /// window refs past `MAX_LIST_ITEMS` (position 257) MUST fail closed BEFORE minting any handle!
    #[cfg(unix)]
    #[test]
    fn full_payload_uniqueness_rejects_duplicates_beyond_projection_limits_before_minting() {
        use std::os::unix::process::ExitStatusExt as _;

        let handles = HandleStore::new();
        let scope =
            HandleScope { host_id: "h1".into(), boot_id: "b1".into(), lease_generation: 1, controller_epoch: 1 };
        let ok_status = ExitStatus::from_raw(0);

        // 1. ListWindows with 256 unique windows + 257th duplicating `@w1` -> MUST reject all 257
        //    and mint ZERO handles!
        let mut windows_json: Vec<serde_json::Value> = (1..=256)
            .map(|i| {
                serde_json::json!({
                    "ref": format!("@w{i}"),
                    "appName": "Notes",
                    "title": format!("Win {i}"),
                    "pidBirthTag": format!("100:{i}"),
                    "focused": i == 1,
                    "minimized": false,
                })
            })
            .collect();
        windows_json.push(serde_json::json!({
            "ref": "@w1",
            "appName": "Notes",
            "title": "Duplicate 257",
            "pidBirthTag": "200:999",
            "focused": false,
            "minimized": false,
        }));
        let dup_win_err = parse_worker_reply(
            &handles,
            &scope,
            None,
            &DesktopOp::ListWindows { app: None },
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(ok_status),
                stdout: serde_json::to_vec(&serde_json::json!({ "ok": true, "windows": windows_json })).unwrap(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(dup_win_err.code, DesktopErrorCode::InvalidRequest);
        assert_eq!(dup_win_err.disposition, DesktopActionDisposition::NotDelivered);
        assert_eq!(handles.len(), 0, "duplicate window at index 257 must mint ZERO handles");

        // 2. InspectWindow with Keep (`@e1`) and Discard (`@e1`) at `max_nodes = 2` (so Discard is
        //    past the node projection limit) -> MUST fail closed and mint ZERO element handles!
        let win_h = handles.mint(
            &scope,
            HandleKind::Window,
            "42:1700000001".into(),
            "win-1".into(),
            "Notes".into(),
            None,
            "win-1".into(),
        );
        let bound_win = handles.resolve(&scope, HandleKind::Window, &win_h).unwrap();
        let handles_before = handles.len();

        let tree_payload = serde_json::json!({
            "ok": true,
            "command": "snapshot",
            "snapshotId": "real1",
            "root": {
                "ref": "@root",
                "role": "window",
                "label": "Dialog",
                "children": [
                    { "ref": "@e1", "role": "button", "label": "Keep", "actions": ["press"] },
                    { "ref": "@e1", "role": "button", "label": "Discard", "actions": ["press"] }
                ]
            }
        });
        for (max_depth, max_nodes) in [(Some(4), Some(2)), (Some(1), Some(10)), (Some(4), Some(3))] {
            let err = parse_worker_reply(
                &handles,
                &scope,
                None,
                &DesktopOp::InspectWindow {
                    window_handle: win_h.clone(),
                    max_depth,
                    max_nodes,
                    root_handle: None,
                    surface: None,
                },
                Some(&bound_win),
                "Desktop · Local".into(),
                WorkerIoResult {
                    status: Ok(ok_status),
                    stdout: serde_json::to_vec(&tree_payload).unwrap(),
                    stdout_exceeded: false,
                    stderr: Vec::new(),
                },
            )
            .unwrap_err();
            assert_eq!(
                err.code,
                DesktopErrorCode::InvalidRequest,
                "duplicate @e1 must fail closed at max_depth={max_depth:?} max_nodes={max_nodes:?}"
            );
            assert_eq!(handles.len(), handles_before, "rejected ambiguous tree must not mint any handles");
        }

        // 3. Also test a duplicate nested deeper than `max_depth = 1` AND an aliased qualified vs
        //    unqualified ref (`@e1` vs `@real2:e1`) beyond projection limits (`T-1868` Blocker #4)!
        let deep_dup_payload = serde_json::json!({
            "ok": true,
            "command": "snapshot",
            "snapshotId": "real2",
            "root": {
                "ref": "@root",
                "role": "window",
                "label": "Dialog",
                "children": [
                    {
                        "ref": "@e1",
                        "role": "group",
                        "label": "Outer",
                        "children": [
                            { "ref": "@real2:e1", "role": "button", "label": "HiddenDeepQualifiedAlias" }
                        ]
                    }
                ]
            }
        });
        let deep_err = parse_worker_reply(
            &handles,
            &scope,
            None,
            &DesktopOp::InspectWindow {
                window_handle: win_h.clone(),
                max_depth: Some(1),
                max_nodes: Some(10),
                root_handle: None,
                surface: None,
            },
            Some(&bound_win),
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(ok_status),
                stdout: serde_json::to_vec(&deep_dup_payload).unwrap(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(deep_err.code, DesktopErrorCode::InvalidRequest);
        assert_eq!(handles.len(), handles_before);

        let shallow_alias_payload = serde_json::json!({
            "ok": true,
            "command": "snapshot",
            "snapshotId": "real3",
            "root": {
                "ref": "@root",
                "role": "window",
                "label": "Dialog",
                "children": [
                    { "ref": "@e1", "role": "button", "label": "Short" },
                    { "ref": "@real3:e1", "role": "button", "label": "QualifiedAlias" }
                ]
            }
        });
        let alias_err = parse_worker_reply(
            &handles,
            &scope,
            None,
            &DesktopOp::InspectWindow {
                window_handle: win_h,
                max_depth: Some(4),
                max_nodes: Some(10),
                root_handle: None,
                surface: None,
            },
            Some(&bound_win),
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(ok_status),
                stdout: serde_json::to_vec(&shallow_alias_payload).unwrap(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(alias_err.code, DesktopErrorCode::InvalidRequest);
        assert_eq!(handles.len(), handles_before);
    }

    /// Perf #10 regression: lightweight `probe_session_only_sync` calls ONLY `probe_os_preflight`
    /// with ZERO helper discovery and ZERO SHA-256 binary hashing!
    #[cfg(unix)]
    #[test]
    fn session_only_probe_performs_zero_binary_hashing() {
        use std::os::unix::fs::PermissionsExt as _;

        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("agent-desktop");
        std::fs::write(&bin, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        write_reviewed_manifest(&bin);

        let env = Env::from_pairs([(AGENT_DESKTOP_BIN_ENV, bin.to_string_lossy().as_ref())]);
        let engine = AgentDesktopEngine::with_config(AgentDesktopConfig {
            binary_override: None,
            preflight_override: Some(PreflightOverride::ready_for("macos")),
            ..AgentDesktopConfig::default()
        });
        let cx = ProbeContext {
            host_id: "h1".into(),
            host_label: "Local".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            env,
            browser_auth_active: false,
        };

        // Full `probe_sync` hashes the binary (verifies our counter works).
        reset_sha256_file_call_count();
        let full = engine.probe_sync(&cx);
        assert!(full.engine_available);
        assert!(sha256_file_call_count() >= 1, "full probe_sync must verify binary SHA-256");

        // Lightweight `probe_session_only_sync` MUST perform ZERO SHA-256 hashing!
        reset_sha256_file_call_count();
        let (session_class, reason) = engine.probe_session_only_sync(&cx);
        assert_eq!(session_class, "macos-aqua");
        assert_eq!(reason, None);
        assert_eq!(sha256_file_call_count(), 0, "session-only probe must perform ZERO SHA-256 binary hashing!");
    }

    /// T-1868 regression: verifies step-4 bundled sibling discovery for both macOS `.app` layout
    /// (`Contents/MacOS/agent-desktop` + `Contents/Resources/agent-desktop.manifest.json`) and
    /// standalone remote host layout (`<dir>/agent-desktop` + `<dir>/agent-desktop.manifest.json`),
    /// strict precedence (`override > CF4_AGENT_DESKTOP_BIN > runtime > bundled`), fail-closed on
    /// tampered runtime/override (never falling through to bundled), and rejection of symlinked
    /// `Info.plist` or symlinked manifests.
    #[cfg(unix)]
    #[test]
    fn bundled_sibling_discovery_supports_macos_app_and_remote_layouts_with_strict_precedence() {
        use std::os::unix::fs::{symlink, PermissionsExt as _};

        let tmp = tempfile::tempdir().unwrap();
        let make_exec = |path: &Path, body: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };

        // 1. macOS `.app` bundle layout: `Contents/MacOS/{cf-host,agent-desktop}` + `Contents/Info.plist`
        //    + `Contents/Resources/agent-desktop.manifest.json` (NO `.json` inside `Contents/MacOS/`).
        let app = tmp.path().join("ConsensFlow 4.app");
        let app_host = app.join("Contents/MacOS/cf-host");
        let app_ad = app.join("Contents/MacOS/agent-desktop");
        let app_plist = app.join("Contents/Info.plist");
        let app_res = app.join("Contents/Resources");
        make_exec(&app_host, "#!/bin/sh\nexit 0\n");
        make_exec(&app_ad, "#!/bin/sh\n# app bundled helper\nexit 0\n");
        std::fs::create_dir_all(&app_res).unwrap();
        std::fs::write(&app_plist, "<plist/>").unwrap();

        let app_sha = sha256_file_hex(&app_ad).unwrap();
        let app_manifest_path = app_res.join("agent-desktop.manifest.json");
        std::fs::write(
            &app_manifest_path,
            serde_json::to_vec_pretty(&AgentDesktopManifest {
                schema_version: 1,
                cf4_reviewed: true,
                mac_legacy_sweep_removed: true,
                cf4_patch_revision: None,
                features: Vec::new(),
                sha256: app_sha.clone(),
            })
            .unwrap(),
        )
        .unwrap();

        let cf_home = tmp.path().join("cf-home");
        std::fs::create_dir_all(&cf_home).unwrap();
        let env_empty_runtime = Env::from_pairs([("CONSENSFLOW4_HOME", cf_home.to_string_lossy().as_ref())]);
        let app_cfg =
            AgentDesktopConfig { current_exe_override: Some(app_host.clone()), ..AgentDesktopConfig::default() };

        // Step 4 discovers bundled `.app` helper & `Contents/Resources/agent-desktop.manifest.json`!
        let verified =
            discover_reviewed_binary(&app_cfg, &env_empty_runtime, "macos", true).expect("bundled .app helper");
        assert_eq!(verified.path, std::fs::canonicalize(&app_ad).unwrap());
        assert_eq!(
            verified.manifest_path.as_deref(),
            Some(app_manifest_path.as_path()).map(|p| std::fs::canonicalize(p).unwrap()).as_deref()
        );

        // Missing `Info.plist` MUST refuse `Contents/Resources/agent-desktop.manifest.json`!
        std::fs::remove_file(&app_plist).unwrap();
        assert_eq!(discover_reviewed_binary(&app_cfg, &env_empty_runtime, "macos", true), None);
        // Symlinked `Info.plist` MUST also be refused!
        let dummy_plist = tmp.path().join("other.plist");
        std::fs::write(&dummy_plist, "<plist/>").unwrap();
        symlink(&dummy_plist, &app_plist).unwrap();
        assert_eq!(discover_reviewed_binary(&app_cfg, &env_empty_runtime, "macos", true), None);
        // Restore real `Info.plist`.
        std::fs::remove_file(&app_plist).unwrap();
        std::fs::write(&app_plist, "<plist/>").unwrap();
        assert!(discover_reviewed_binary(&app_cfg, &env_empty_runtime, "macos", true).is_some());

        // Stray `Contents/MacOS/agent-desktop.manifest.json` MUST fail closed EVEN IF valid
        // (and MUST NEVER override an invalid `Contents/Resources/agent-desktop.manifest.json`)!
        let stray_macos_manifest = write_reviewed_manifest(&app_ad);
        std::fs::write(
            &app_manifest_path,
            r#"{"schemaVersion":1,"cf4Reviewed":true,"macLegacySweepRemoved":true,"sha256":"0000000000000000000000000000000000000000000000000000000000000000"}"#,
        )
        .unwrap();
        assert_eq!(
            discover_reviewed_binary(&app_cfg, &env_empty_runtime, "macos", false),
            None,
            "stray Contents/MacOS manifest must never override invalid Resources manifest"
        );
        assert!(compute_runtime_fingerprint(&app_cfg, &env_empty_runtime).contains("manifest=forbidden"));
        // Even after restoring valid Resources manifest, stray MacOS manifest stays forbidden.
        std::fs::write(
            &app_manifest_path,
            serde_json::to_vec_pretty(&AgentDesktopManifest {
                schema_version: 1,
                cf4_reviewed: true,
                mac_legacy_sweep_removed: true,
                cf4_patch_revision: None,
                features: Vec::new(),
                sha256: app_sha.clone(),
            })
            .unwrap(),
        )
        .unwrap();
        assert_eq!(discover_reviewed_binary(&app_cfg, &env_empty_runtime, "macos", false), None);
        std::fs::remove_file(&stray_macos_manifest).unwrap();
        assert!(discover_reviewed_binary(&app_cfg, &env_empty_runtime, "macos", true).is_some());

        // Symlinked `Contents/MacOS/agent-desktop` pointing to an external binary with a valid
        // external sibling manifest MUST be rejected BEFORE canonicalization!
        let ext_dir = tmp.path().join("external-helper");
        let ext_ad = ext_dir.join("agent-desktop");
        make_exec(&ext_ad, "#!/bin/sh\n# external binary\nexit 0\n");
        write_reviewed_manifest(&ext_ad);
        let symlink_app = tmp.path().join("SymlinkHelper.app");
        make_exec(&symlink_app.join("Contents/MacOS/cf-host"), "#!/bin/sh\nexit 0\n");
        std::fs::create_dir_all(symlink_app.join("Contents/Resources")).unwrap();
        std::fs::write(symlink_app.join("Contents/Info.plist"), "<plist/>").unwrap();
        symlink(&ext_ad, symlink_app.join("Contents/MacOS/agent-desktop")).unwrap();
        let sym_cfg = AgentDesktopConfig {
            current_exe_override: Some(symlink_app.join("Contents/MacOS/cf-host")),
            ..AgentDesktopConfig::default()
        };
        assert_eq!(
            discover_reviewed_binary(&sym_cfg, &env_empty_runtime, "macos", false),
            None,
            "symlinked helper inside .app/Contents/MacOS must be refused before canonicalization"
        );
        assert!(compute_runtime_fingerprint(&sym_cfg, &env_empty_runtime).contains("manifest=forbidden"));

        // 2. Tampered `<cf_home>/runtime/agent-desktop` (step 3) MUST fail closed and NEVER fall
        //    back silently to the bundled `.app` helper (step 4)!
        let runtime_ad = cf_home.join("runtime/agent-desktop");
        make_exec(&runtime_ad, "#!/bin/sh\n# tampered unmanifested runtime\nexit 0\n");
        assert_eq!(
            discover_reviewed_binary(&app_cfg, &env_empty_runtime, "macos", false),
            None,
            "present unmanifested runtime binary must fail closed instead of falling back to bundled sibling"
        );
        // Once valid manifest is placed in runtime, step 3 takes precedence over step 4.
        write_reviewed_manifest(&runtime_ad);
        assert_eq!(discover_binary(&app_cfg, &env_empty_runtime), Some(std::fs::canonicalize(&runtime_ad).unwrap()));

        // 3. Standalone remote host layout: `<releases/ver>/{cf-host,agent-desktop,agent-desktop.manifest.json}`.
        let remote_dir = tmp.path().join("releases/4.0.0-alpha.38");
        let remote_host = remote_dir.join("cf-host");
        let remote_ad = remote_dir.join("agent-desktop");
        make_exec(&remote_host, "#!/bin/sh\nexit 0\n");
        make_exec(&remote_ad, "#!/bin/sh\n# remote helper\nexit 0\n");
        write_reviewed_manifest(&remote_ad);
        let remote_cfg =
            AgentDesktopConfig { current_exe_override: Some(remote_host), ..AgentDesktopConfig::default() };
        let empty_home = tmp.path().join("remote-home");
        std::fs::create_dir_all(&empty_home).unwrap();
        let env_remote = Env::from_pairs([("CONSENSFLOW4_HOME", empty_home.to_string_lossy().as_ref())]);
        assert_eq!(discover_binary(&remote_cfg, &env_remote), Some(std::fs::canonicalize(&remote_ad).unwrap()));
    }

    /// T-1868 regression: verifies real `agent-desktop v1.4.1` JSON shapes across `version`
    /// self-test, `list-apps`, array `list-windows` with `(pid, process_instance)` + `is_focused`,
    /// `snapshot` with `tree.ref_id` + `available_actions` + `window.id`, object `disposition`
    /// (`DeliverySemantics`), and real `ErrorCode` classification (`POLICY_DENIED` vs `PERM_DENIED`).
    #[cfg(unix)]
    #[test]
    fn real_agent_desktop_v1_4_1_json_envelopes_parse_and_validate_strictly() {
        use std::os::unix::process::ExitStatusExt as _;

        let ok_status = ExitStatus::from_raw(0);
        let fail_status = ExitStatus::from_raw(256);

        // 1. `version` self-test validation accepts exact v1.4.1 payload and rejects wrong OS/arch or inert `{}`.
        let ok_version = WorkerIoResult {
            status: Ok(ok_status),
            stdout: br#"{"version":"2.7","ok":true,"command":"version","data":{"os":"macos","target":"aarch64","version":"1.4.1"}}"#.to_vec(),
            stdout_exceeded: false,
            stderr: Vec::new(),
        };
        assert_eq!(validate_self_test_output(&ok_version, "macos", "aarch64").unwrap().as_deref(), Some("1.4.1"));
        assert!(validate_self_test_output(&ok_version, "linux", "aarch64").is_err());
        assert!(validate_self_test_output(&ok_version, "macos", "x86_64").is_err());
        let inert = WorkerIoResult {
            status: Ok(ok_status),
            stdout: br#"{"ok":true}"#.to_vec(),
            stdout_exceeded: false,
            stderr: Vec::new(),
        };
        assert!(validate_self_test_output(&inert, "macos", "aarch64").is_err());

        // 2. Real `list-windows` array with `pid` + `process_instance` + `is_focused` + `minimized: null`.
        let handles = HandleStore::new();
        let scope = HandleScope { host_id: "h".into(), boot_id: "b".into(), lease_generation: 1, controller_epoch: 1 };
        let wins = parse_worker_reply(
            &handles,
            &scope, None,
            &DesktopOp::ListWindows { app: None },
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(ok_status),
                stdout: br#"{"version":"2.7","ok":true,"command":"list-windows","data":[{"id":"w-5036","title":"Demo","app_name":"Fixture","pid":67383,"process_instance":"macos-proc-v1:1797603339:203491","is_focused":true,"accessible":true,"minimized":null,"visible":true}]}"#.to_vec(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(wins.windows.len(), 1);
        assert_eq!(wins.windows[0].pid_birth_tag, "67383:macos-proc-v1:1797603339:203491");
        assert!(wins.windows[0].focused);
        assert!(!wins.windows[0].minimized);

        // 3. Real `snapshot` with `tree.ref_id`, `available_actions`, `window.id`, and `click` argv.
        let win_h = wins.windows[0].handle.clone();
        let bound_win = handles.resolve(&scope, HandleKind::Window, &win_h).unwrap();
        let snap_cmd = prepare_command(
            &handles,
            &scope,
            &DesktopOp::InspectWindow {
                window_handle: win_h.clone(),
                max_depth: Some(5),
                max_nodes: Some(40),
                root_handle: None,
                surface: None,
            },
            None,
        )
        .unwrap();
        let snap_argv: Vec<String> = snap_cmd.args.iter().map(|s| s.to_string_lossy().into_owned()).collect();
        assert_eq!(snap_argv, vec!["snapshot", "--window-id", "w-5036", "--max-depth", "5"]);

        let snap = parse_worker_reply(
            &handles,
            &scope, None,
            &DesktopOp::InspectWindow {
                window_handle: win_h.clone(),
                max_depth: Some(5),
                max_nodes: Some(40),
                root_handle: None,
                surface: None,
            },
            Some(&bound_win),
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(ok_status),
                stdout: br#"{"version":"2.7","ok":true,"command":"snapshot","data":{"app":"Fixture","window":{"id":"w-5036","title":"Demo"},"ref_count":2,"snapshot_id":"s8f3k2p9","complete":true,"tree":{"ref_id":"@s8f3k2p9:e1","role":"window","name":"Demo","states":["enabled"],"children":[{"ref_id":"@s8f3k2p9:e2","role":"button","name":"Apply","states":["enabled"],"available_actions":["press"]},{"ref_id":"@s8f3k2p9:e3","role":"textfield","name":"Token","dom_classes":["secret-token-input"],"value":"LEAK_ME_NOT"}]}}}"#.to_vec(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap();
        let root = snap.root.unwrap();
        assert_eq!(root.children[0].actions, vec!["press"]);
        assert_eq!(root.children[1].value, None, "dom_classes secret must be redacted");
        let btn_h = root.children[0].handle.clone();
        let click_argv: Vec<String> =
            prepare_command(&handles, &scope, &DesktopOp::InvokeControl { element_handle: btn_h.clone() }, None)
                .unwrap()
                .args
                .iter()
                .map(|s| s.to_string_lossy().into_owned())
                .collect();
        assert_eq!(click_argv, vec!["click", "@s8f3k2p9:e2"]);

        // 4. Real `DeliverySemantics` object dispositions: positive, uncertain, and retry contradiction.
        let click_ok = parse_worker_reply(
            &handles,
            &scope, None,
            &DesktopOp::InvokeControl { element_handle: btn_h.clone() },
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(ok_status),
                stdout: br#"{"version":"2.7","ok":true,"command":"click","data":{"action":"click","disposition":{"delivery":"delivered_verified","retry":"unsafe"}}}"#.to_vec(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(click_ok.disposition, DesktopActionDisposition::DeliveredVerified);

        let click_uncertain = parse_worker_reply(
            &handles,
            &scope, None,
            &DesktopOp::InvokeControl { element_handle: btn_h.clone() },
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(fail_status),
                stdout: br#"{"version":"2.7","ok":false,"command":"click","error":{"code":"ACTION_FAILED","message":"raw","disposition":{"delivery":"delivery_uncertain","retry":"unsafe"}}}"#.to_vec(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(click_uncertain.code, DesktopErrorCode::InvalidRequest);
        assert_eq!(click_uncertain.disposition, DesktopActionDisposition::Unknown);

        // Retry contradiction (`delivered_verified` paired with `retry: safe`) AND missing `retry`
        // BOTH fail closed (matching upstream `DeliverySemantics::deserialize`)!
        let bad_retry = parse_worker_reply(
            &handles,
            &scope, None,
            &DesktopOp::InvokeControl { element_handle: btn_h.clone() },
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(ok_status),
                stdout: br#"{"version":"2.7","ok":true,"command":"click","data":{"action":"click","disposition":{"delivery":"delivered_verified","retry":"safe"}}}"#.to_vec(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(bad_retry.disposition, DesktopActionDisposition::Unknown);

        let missing_retry = parse_worker_reply(
            &handles,
            &scope, None,
            &DesktopOp::InvokeControl { element_handle: btn_h.clone() },
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(ok_status),
                stdout: br#"{"version":"2.7","ok":true,"command":"click","data":{"action":"click","disposition":{"delivery":"delivered_verified"}}}"#.to_vec(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(missing_retry.code, DesktopErrorCode::InvalidRequest);
        assert_eq!(missing_retry.disposition, DesktopActionDisposition::Unknown);

        // Cross-command receipt (`command: "scroll"` returned for `InvokeControl`) AND missing
        // `command` MUST fail closed as `Unknown`!
        for bad_cmd_payload in [
            br#"{"version":"2.7","ok":true,"command":"scroll","data":{"action":"scroll","disposition":{"delivery":"delivered_verified","retry":"unsafe"}}}"#.as_slice(),
            br#"{"version":"2.7","ok":true,"data":{"action":"click","disposition":{"delivery":"delivered_verified","retry":"unsafe"}}}"#.as_slice(),
        ] {
            let wrong_cmd = parse_worker_reply(
                &handles,
                &scope, None,
                &DesktopOp::InvokeControl { element_handle: btn_h.clone() },
                None,
                "Desktop · Local".into(),
                WorkerIoResult {
                    status: Ok(ok_status),
                    stdout: bad_cmd_payload.to_vec(),
                    stdout_exceeded: false,
                    stderr: Vec::new(),
                },
            )
            .unwrap_err();
            assert_eq!(wrong_cmd.code, DesktopErrorCode::InvalidRequest);
            assert_eq!(wrong_cmd.disposition, DesktopActionDisposition::Unknown);
        }

        // 5. Real `ErrorCode`: `POLICY_DENIED` -> `Unsupported`, `PERM_DENIED` -> `Permission`,
        //    and `TIMEOUT` preserves explicit `not_delivered`/`safe` while failing closed to
        //    `Unknown` on `delivery_uncertain` or missing disposition!
        let timeout_not_delivered = parse_worker_reply(
            &handles,
            &scope, None,
            &DesktopOp::InvokeControl { element_handle: btn_h.clone() },
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(fail_status),
                stdout: br#"{"version":"2.7","ok":false,"command":"click","error":{"code":"TIMEOUT","message":"lease not acquired","disposition":{"delivery":"not_delivered","retry":"safe"}}}"#.to_vec(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(timeout_not_delivered.code, DesktopErrorCode::Timeout);
        assert_eq!(timeout_not_delivered.disposition, DesktopActionDisposition::NotDelivered);

        let timeout_omitted = parse_worker_reply(
            &handles,
            &scope, None,
            &DesktopOp::InvokeControl { element_handle: btn_h.clone() },
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(fail_status),
                stdout: br#"{"version":"2.7","ok":false,"command":"click","error":{"code":"TIMEOUT","message":"mid-action"}}"#.to_vec(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(timeout_omitted.code, DesktopErrorCode::Timeout);
        assert_eq!(timeout_omitted.disposition, DesktopActionDisposition::Unknown);
        let policy_err = parse_worker_reply(
            &handles,
            &scope, None,
            &DesktopOp::InvokeControl { element_handle: btn_h.clone() },
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(fail_status),
                stdout: br#"{"version":"2.7","ok":false,"command":"click","error":{"code":"POLICY_DENIED","message":"needs headed","disposition":{"delivery":"not_delivered","retry":"safe"}}}"#.to_vec(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(policy_err.code, DesktopErrorCode::Unsupported);
        assert_eq!(policy_err.disposition, DesktopActionDisposition::NotDelivered);

        let perm_err = parse_worker_reply(
            &handles,
            &scope, None,
            &DesktopOp::InvokeControl { element_handle: btn_h },
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(fail_status),
                stdout: br#"{"version":"2.7","ok":false,"command":"click","error":{"code":"PERM_DENIED","message":"no ax","disposition":{"delivery":"not_delivered","retry":"safe"}}}"#.to_vec(),
                stdout_exceeded: false,
                stderr: Vec::new(),
            },
        )
        .unwrap_err();
        assert_eq!(perm_err.code, DesktopErrorCode::Permission);
        assert_eq!(perm_err.disposition, DesktopActionDisposition::NotDelivered);
    }

    /// Opt-in live macOS signed-bundle verification (`T-1868`).
    ///
    /// Never runs in default `cargo test` (zero network/GUI dependence in offline CI). Run with:
    /// `CF4_TEST_REAL_MACOS_APP=/path/to/ConsensFlow\ 4.app cargo test --locked --offline -p cf-host --lib -- --ignored --exact desktop::agent_desktop::tests::real_macos_bundled_agent_desktop_smoke --nocapture`
    ///
    /// Optional env vars:
    /// - `CF4_TEST_REAL_MACOS_HOST_DIR`: unpacked `consensflow4-host-darwin-*` directory to verify
    ///   standalone remote host sibling discovery (`cf-host` + `agent-desktop` + `agent-desktop.manifest.json`).
    /// - `CF4_TEST_SCRATCH_WINDOW_TITLE`: title of a dedicated temporary test window owned by the
    ///   caller to exercise `InspectWindow`, password redaction (`CF4_TEST_SCRATCH_SECRET`),
    ///   `SetText`, `InvokeControl`, and `Scroll` without touching any personal app.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "opt-in real macOS signed bundle probe; set CF4_TEST_REAL_MACOS_APP"]
    async fn real_macos_bundled_agent_desktop_smoke() {
        let proc_env = Env::from_process();
        let app_dir = proc_env
            .path("CF4_TEST_REAL_MACOS_APP")
            .expect("CF4_TEST_REAL_MACOS_APP must point to a signed ConsensFlow 4.app");
        assert!(app_dir.is_dir(), "missing app bundle: {}", app_dir.display());
        verify_macos_app_agent_desktop_manifest(&app_dir).expect("app agent-desktop manifest must verify");

        let tmp = tempfile::tempdir().unwrap();
        let cf_home = tmp.path().join("cf-home");
        let state_root = tmp.path().join("state-root");
        let state_dir = state_root.join("lease-1");
        std::fs::create_dir_all(&cf_home).unwrap();
        std::fs::create_dir_all(&state_dir).unwrap();

        let env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("CONSENSFLOW4_HOME", cf_home.to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
            ("TERM_PROGRAM", "iTerm.app"),
        ]);

        // 1. Bundled `.app` sibling discovery (zero overrides, zero CF4_AGENT_DESKTOP_BIN, zero runtime/).
        let engine = AgentDesktopEngine::with_config(AgentDesktopConfig {
            current_exe_override: Some(app_dir.join("Contents/MacOS/cf-host")),
            ..AgentDesktopConfig::default()
        });
        let probe_cx = ProbeContext {
            host_id: "local-smoke".into(),
            host_label: "Local Mac".into(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            env: env.clone(),
            browser_auth_active: false,
        };
        let probed = engine.probe(probe_cx.clone()).await.expect("probe must succeed");
        assert!(probed.engine_available, "bundled .app probe should find agent-desktop: {probed:?}");
        assert_eq!(probed.engine_name, "agent-desktop");
        assert_eq!(probed.session_class, "macos-aqua");

        // 2. Real signed-binary `self_test` (`agent-desktop version` inside isolated ad-home).
        let self_tested = engine.self_test(probe_cx.clone()).await.expect("signed binary self_test must succeed");
        assert!(self_tested.engine_available, "self_test failed: {self_tested:?}");
        assert_eq!(self_tested.evidence_level, "self-test");
        assert_eq!(self_tested.engine_version.as_deref(), Some("1.4.1"));

        // 3. Tampered manifest in a copied `.app` MUST fail closed!
        let bad_app = tmp.path().join("Tampered.app");
        std::fs::create_dir_all(bad_app.join("Contents/MacOS")).unwrap();
        std::fs::create_dir_all(bad_app.join("Contents/Resources")).unwrap();
        std::fs::copy(app_dir.join("Contents/Info.plist"), bad_app.join("Contents/Info.plist")).unwrap();
        std::fs::copy(app_dir.join("Contents/MacOS/cf-host"), bad_app.join("Contents/MacOS/cf-host")).unwrap();
        std::fs::copy(app_dir.join("Contents/MacOS/agent-desktop"), bad_app.join("Contents/MacOS/agent-desktop"))
            .unwrap();
        std::fs::write(
            bad_app.join("Contents/Resources/agent-desktop.manifest.json"),
            r#"{"schemaVersion":1,"cf4Reviewed":true,"macLegacySweepRemoved":true,"sha256":"0000000000000000000000000000000000000000000000000000000000000000"}"#,
        )
        .unwrap();
        let bad_engine = AgentDesktopEngine::with_config(AgentDesktopConfig {
            current_exe_override: Some(bad_app.join("Contents/MacOS/cf-host")),
            ..AgentDesktopConfig::default()
        });
        let bad_probed = bad_engine.probe(probe_cx.clone()).await.expect("probe returns readiness");
        assert!(!bad_probed.engine_available, "tampered manifest must fail closed: {bad_probed:?}");
        assert!(!bad_probed.semantic_supported);

        // 4. Optional standalone remote macOS host archive layout (`<dir>/{cf-host,agent-desktop,agent-desktop.manifest.json}`).
        if let Some(host_dir) = proc_env.path("CF4_TEST_REAL_MACOS_HOST_DIR") {
            let remote_engine = AgentDesktopEngine::with_config(AgentDesktopConfig {
                current_exe_override: Some(host_dir.join("cf-host")),
                ..AgentDesktopConfig::default()
            });
            let remote_probed = remote_engine.probe(probe_cx.clone()).await.expect("remote probe");
            assert!(remote_probed.engine_available, "remote host layout discovery failed: {remote_probed:?}");
            let remote_self = remote_engine.self_test(probe_cx).await.expect("remote host self_test");
            assert_eq!(remote_self.engine_version.as_deref(), Some("1.4.1"));
        }

        // 5. Real non-destructive read-only `ListApps` and `ListWindows` via `AgentDesktopEngine`.
        let make_action_cx = |op_id: &str| {
            let (_tx, cancel) = tokio::sync::watch::channel(false);
            ActionContext {
                host_id: "local-smoke".into(),
                host_label: "Local Mac".into(),
                boot_id: "boot-smoke".into(),
                session_label: Some("Aqua".into()),
                lease_generation: 1,
                controller_epoch: 1,
                operation_id: op_id.into(),
                deadline: Instant::now() + Duration::from_secs(10),
                cancel,
                spawn_gate: Arc::new(crate::lease::SpawnGate::new()),
                env: env.clone(),
                state_root: state_root.clone(),
                state_dir: state_dir.clone(),
                browser_auth_active: false,
                browser_pid: None,
            }
        };

        let apps = engine.execute(make_action_cx("op-apps"), DesktopOp::ListApps).await.expect("ListApps failed");
        assert!(apps.ok, "ListApps not ok: {apps:?}");
        assert!(!apps.apps.is_empty(), "expected at least one running macOS app");
        assert!(apps.apps.iter().all(|a| a.handle.starts_with("cfapp_")));

        let wins = engine
            .execute(make_action_cx("op-wins"), DesktopOp::ListWindows { app: None })
            .await
            .expect("ListWindows failed");
        assert!(wins.ok, "ListWindows not ok: {wins:?}");
        assert!(wins
            .windows
            .iter()
            .all(|w| w.handle.starts_with("cfwin_") && w.pid_birth_tag.contains(":macos-proc-v1:")));
        eprintln!(
            "REAL_SMOKE_READONLY_OK: version={:?} apps={} windows={}",
            self_tested.engine_version,
            apps.apps.len(),
            wins.windows.len()
        );

        // 6. Optional isolated scratch window full 6-op + real NSSecureTextField redaction proof.
        if let Some(scratch_title) = proc_env.text("CF4_TEST_SCRATCH_WINDOW_TITLE") {
            let target_win = wins
                .windows
                .iter()
                .find(|w| w.title == scratch_title)
                .unwrap_or_else(|| panic!("scratch window {scratch_title:?} not found in {:?}", wins.windows));
            let snap = engine
                .execute(
                    make_action_cx("op-inspect"),
                    DesktopOp::InspectWindow {
                        window_handle: target_win.handle.clone(),
                        max_depth: Some(8),
                        max_nodes: Some(200),
                        root_handle: None,
                        surface: None,
                    },
                )
                .await
                .expect("InspectWindow on scratch window failed");
            assert!(snap.ok, "InspectWindow not ok: {snap:?}");
            if let Some(secret) = proc_env.text("CF4_TEST_SCRATCH_SECRET") {
                let serialized = serde_json::to_string(&snap).unwrap();
                assert!(!serialized.contains(secret), "NSSecureTextField secret leaked in InspectWindow reply!");
            }

            fn find_node<'a>(
                node: &'a DesktopNodeView,
                pred: &dyn Fn(&DesktopNodeView) -> bool,
            ) -> Option<&'a DesktopNodeView> {
                if pred(node) {
                    return Some(node);
                }
                for child in &node.children {
                    if let Some(found) = find_node(child, pred) {
                        return Some(found);
                    }
                }
                None
            }

            let root = snap.root.as_ref().expect("scratch snapshot root");
            let text_node = find_node(root, &|n| {
                n.role.to_ascii_lowercase().contains("textfield")
                    && !n.role.to_ascii_lowercase().contains("secure")
                    && n.value.as_deref() == Some("InitialText")
            })
            .unwrap_or_else(|| panic!("scratch text field not found in tree: {root:?}"));
            let btn_node = find_node(root, &|n| {
                n.role.to_ascii_lowercase().contains("button") && n.label.contains("TriggerAction")
            })
            .unwrap_or_else(|| panic!("scratch button not found in tree: {root:?}"));
            let scroll_node = find_node(root, &|n| n.role.to_ascii_lowercase().contains("scroll"))
                .unwrap_or_else(|| panic!("scratch scroll area not found in tree: {root:?}"));

            let set_rep = engine
                .execute(
                    make_action_cx("op-set-replace"),
                    DesktopOp::SetText {
                        element_handle: text_node.handle.clone(),
                        text: "ReplacedByCF4".into(),
                        mode: cf_proto::DesktopTextMode::Replace,
                    },
                )
                .await
                .expect("SetText(Replace) failed");
            assert!(set_rep.ok, "SetText(Replace) not ok: {set_rep:?}");
            assert!(!serde_json::to_string(&set_rep).unwrap().contains("ReplacedByCF4"));

            let set_ins = engine
                .execute(
                    make_action_cx("op-set-insert"),
                    DesktopOp::SetText {
                        element_handle: text_node.handle.clone(),
                        text: "+Appended".into(),
                        mode: cf_proto::DesktopTextMode::Insert,
                    },
                )
                .await
                .expect("SetText(Insert) failed");
            assert!(set_ins.ok, "SetText(Insert) not ok: {set_ins:?}");

            let clicked = engine
                .execute(
                    make_action_cx("op-click"),
                    DesktopOp::InvokeControl { element_handle: btn_node.handle.clone() },
                )
                .await
                .expect("InvokeControl failed");
            assert!(clicked.ok, "InvokeControl not ok: {clicked:?}");

            let scrolled = engine
                .execute(
                    make_action_cx("op-scroll"),
                    DesktopOp::Scroll {
                        element_handle: scroll_node.handle.clone(),
                        direction: cf_proto::DesktopScrollDirection::Down,
                        amount: Some(2),
                    },
                )
                .await
                .expect("Scroll failed");
            assert!(scrolled.ok, "Scroll not ok: {scrolled:?}");

            eprintln!(
                "REAL_SMOKE_SCRATCH_6OPS_OK: replace={:?} insert={:?} click={:?} scroll={:?}",
                set_rep.disposition, set_ins.disposition, clicked.disposition, scrolled.disposition
            );
        }
    }
}
