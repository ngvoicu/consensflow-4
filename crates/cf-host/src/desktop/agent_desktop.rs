//! Swappable `AgentDesktopEngine` adapter implementing the private [`Desktop`] trait (`[BCU-09]`,
//! `eval-bcu-05`).
//!
//! Security & containment guarantees:
//! - Accepts ONLY reviewed compatible helpers (`config.binary_override`, explicit
//!   `CF4_AGENT_DESKTOP_BIN` verified against a sibling `.manifest.json` + SHA-256, or managed
//!   `<cf_home>/runtime/agent-desktop[.exe]` verified against `<cf_home>/runtime/agent-desktop.manifest.json`).
//!   Blind `PATH` discovery is completely forbidden so stock upstream `agent-desktop 1.4.1`
//!   (carrying an unscoped macOS legacy process sweep) is never executed. NEVER runs `version`.
//! - Spawns every child through `desktop/process.rs` with Unix start-gate + independent EOF
//!   watchdog / Windows suspended resume gate + Job Object, stripped whitelisted env,
//!   `DO_NOT_TRACK=1`, and per-lease `AGENT_DESKTOP_HOME=<cx.state_dir>/ad-home` (`0o700`),
//!   removing `ad-home` cleanly on termination, revocation, or error while never touching sibling
//!   lease directories.
//! - Maps ONLY the 6 typed [`DesktopOp`] variants to fixed qualified CLI flags (`--window`,
//!   `--pid-birth`, `--snapshot`, `--ref`), sending `SetText` payloads strictly over async child
//!   `stdin` raced inside `tokio::select!` against `cx.cancel` and `cx.deadline`.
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
use cf_proto::{
    DesktopActionDisposition, DesktopAppView, DesktopErrorCode, DesktopNodeView, DesktopOp, DesktopReadinessView,
    DesktopReply, DesktopWindowView,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio::sync::oneshot;

use super::handles::{is_safe_target_field, is_valid_pid_birth_tag, HandleKind, HandleScope, HandleStore};
use super::preflight::{probe_os_preflight, PreflightOverride};
use super::process::{
    ensure_private_dir, spawn_desktop_worker_gated, DesktopSpawnError, DesktopWorkerSpawn, PreReleaseAbort,
    DEFAULT_KILL_VERIFY_TIMEOUT, PARENT_LIVENESS_FD_ENV,
};
#[cfg(not(test))]
use super::session_lock::DesktopSessionLock;
use super::{
    bound_desktop_reply, format_target_label, is_headless_session_class, is_mutating_op, op_action_name, ActionContext,
    BoxFuture, Desktop, DesktopEngineError, ProbeContext,
};

/// Environment override naming an explicit reviewed `agent-desktop` executable path (must be
/// accompanied by a matching sibling `.manifest.json` with verified SHA-256).
pub const AGENT_DESKTOP_BIN_ENV: &str = "CF4_AGENT_DESKTOP_BIN";

/// Strict byte ceiling for reading child stdout (< 512 KiB so wire replies stay well under 1 MiB).
pub const MAX_CHILD_STDOUT_BYTES: usize = 512 * 1024 - 1;

/// Strict byte ceiling for capturing private diagnostic stderr (never returned in public errors).
const MAX_CHILD_STDERR_BYTES: usize = 16 * 1024;

/// Maximum sibling review manifest file size accepted before failing closed.
const MAX_HELPER_MANIFEST_BYTES: u64 = 16 * 1024;

/// Strict upper bound for the content-free local reviewed executor self-test (`[BCU-09]`, Blocker #14).
pub const SELF_TEST_TIMEOUT: Duration = Duration::from_secs(3);

/// Default and ceiling bounds for accessibility tree projections.
const DEFAULT_MAX_DEPTH: usize = 8;
const HARD_MAX_DEPTH: usize = 16;
const DEFAULT_MAX_NODES: usize = 250;
const HARD_MAX_NODES: usize = 512;
const MAX_LIST_ITEMS: usize = 256;
const MAX_NODE_STRING_CHARS: usize = 256;
const MAX_NODE_VALUE_CHARS: usize = 512;
const MAX_NODE_TAGS: usize = 32;

/// Reviewed CF4 helper binary manifest (`<name>.manifest.json`) proving the helper is a CF4-reviewed
/// build with the upstream unscoped macOS legacy process sweep removed (`[BCU-09]`, Blocker #8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDesktopManifest {
    pub schema_version: u32,
    pub cf4_reviewed: bool,
    pub mac_legacy_sweep_removed: bool,
    pub sha256: String,
}

/// Verified helper binary metadata including digest and sibling manifest digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VerifiedHelperBinary {
    pub path: PathBuf,
    pub manifest_path: Option<PathBuf>,
    pub binary_sha256: String,
    pub manifest_sha256: Option<String>,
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

/// Swappable `agent-desktop` one-shot subprocess adapter implementing [`Desktop`].
pub struct AgentDesktopEngine {
    config: AgentDesktopConfig,
    handles: HandleStore,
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
        Self { config, handles: HandleStore::new() }
    }

    /// Runs the strictly local, zero-prompt, zero-subprocess readiness probe synchronously.
    /// NEVER invokes `agent-desktop version` (or any subprocess)!
    pub(crate) fn probe_sync(&self, cx: &ProbeContext) -> DesktopReadinessView {
        let preflight = probe_os_preflight(&cx.os, &cx.env, self.config.preflight_override.as_ref());
        let binary = discover_reviewed_binary(&self.config, &cx.env, false);
        let engine_available = binary.is_some();
        let engine_name = if engine_available { "agent-desktop".to_owned() } else { "none".to_owned() };
        let headless = is_headless_session_class(&preflight.session_class);
        let ax_denied = preflight.accessibility_granted == Some(false);

        // Missing optional Screen Recording MUST NOT disable verified semantic AX actions.
        let semantic_supported = engine_available && !headless && !ax_denied;
        let input_supported = semantic_supported;

        let (reason, remediation) = if headless {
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
                    "Install the CF4-reviewed agent-desktop runtime and matching manifest, then Verify.".to_owned(),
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
            image_supported: false,
            input_supported,
            accessibility_granted: preflight.accessibility_granted,
            screen_recording_granted: preflight.screen_recording_granted,
            responsible_app: preflight.responsible_app,
            evidence_level: preflight.evidence_level,
            relaunch_required: preflight.relaunch_required,
            reason,
            remediation,
        }
    }

    /// Lightweight session-only preflight check calling ONLY `probe_os_preflight` with ZERO helper
    /// binary discovery and ZERO SHA-256 hashing (`[BCU-09]`, Perf #10).
    pub(crate) fn probe_session_only_sync(&self, cx: &ProbeContext) -> (String, Option<String>) {
        let preflight = probe_os_preflight(&cx.os, &cx.env, self.config.preflight_override.as_ref());
        (preflight.session_class, preflight.reason)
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

    fn probe_session_only(&self, cx: ProbeContext) -> BoxFuture<'_, (String, Option<String>)> {
        Box::pin(async move { self.probe_session_only_sync(&cx) })
    }

    fn runtime_fingerprint(&self, env: &Env) -> String {
        self.runtime_fingerprint_in_env(env)
    }

    /// Executes a strictly local, bounded (<= 3 s), content-free, zero-prompt, zero-screenshot
    /// reviewed executor self-test (`--json cf4-self-test`, NEVER upstream `version`!) after
    /// verifying static OS preflight + reviewed `.manifest.json` & SHA-256 digest (`[BCU-09]`,
    /// Blocker #14).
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
            let Some(verified_bin) = discover_reviewed_binary(&self.config, &cx.env, true) else {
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
                args: vec![OsString::from("--json"), OsString::from("cf4-self-test")],
                env: child_env,
                pipe_stdin: false,
                host_id: cx.host_id.clone(),
                state_root,
                state_dir,
                ad_home,
                session_lock_path: None,
                spawn_gate: None,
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

            let version = validate_self_test_output(&io)?;
            Ok(DesktopReadinessView {
                session_class: preflight.session_class,
                engine_available: true,
                engine_name: "agent-desktop".to_owned(),
                engine_version: version,
                semantic_supported: true,
                image_supported: false,
                input_supported: true,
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

            // 2. Scope & qualified handle validation BEFORE spawning any child binary.
            let scope = HandleScope {
                host_id: cx.host_id.clone(),
                boot_id: cx.boot_id.clone(),
                lease_generation: cx.lease_generation,
                controller_epoch: cx.controller_epoch,
            };
            self.handles.sync_scope(&scope);

            let prepared = prepare_command(&self.handles, &scope, &op)?;

            // 3. Re-verify OS preflight & reviewed binary locally (zero `agent-desktop version`!).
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
            let Some(verified_bin) = discover_reviewed_binary(&self.config, &cx.env, false) else {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::Unsupported,
                    DesktopActionDisposition::NotDelivered,
                    "Reviewed ConsensFlow Computer Use engine (agent-desktop) is not installed on this host.",
                ));
            };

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
            let child_env = build_clean_child_env(&cx.env, &ad_home);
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

                    let target_label = format_target_label(&cx.host_label, cx.session_label.as_deref());
                    let parsed = parse_worker_reply(
                        &self.handles,
                        &scope,
                        &op,
                        prepared.bound_target.as_ref(),
                        target_label,
                        io,
                    );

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

/// Validates the strict typed JSON response of `--json cf4-self-test` (`[BCU-09]`, Blocker #14).
///
/// Requires exit status 0 AND explicit JSON `{ "ok": true, "cf4Reviewed": true,
/// "macLegacySweepRemoved": true, "semanticReady": true }`. Any inert `echo ok` / `exit 0` / `{}`
/// script fails closed!
fn validate_self_test_output(io: &WorkerIoResult) -> Result<Option<String>, DesktopEngineError> {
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
    let payload = root.get("data").unwrap_or(&root);
    let bool_field = |k: &str| payload.get(k).or_else(|| root.get(k)).and_then(Value::as_bool) == Some(true);
    if !bool_field("cf4Reviewed") || !bool_field("macLegacySweepRemoved") || !bool_field("semanticReady") {
        return Err(fail());
    }
    let version = str_field(payload, &["version", "engineVersion"])
        .or_else(|| str_field(&root, &["version", "engineVersion"]))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && s.len() <= 32 && s.chars().all(|c| c.is_ascii_graphic()));
    Ok(version)
}

/// Resolves the candidate binary path strictly WITHOUT blind `PATH` discovery (`[BCU-09]`,
/// Blocker #8). Returns `(candidate_path, is_explicit_override)`.
fn candidate_binary_path(config: &AgentDesktopConfig, env: &Env) -> Option<(PathBuf, bool)> {
    if let Some(override_bin) = &config.binary_override {
        return Some((override_bin.clone(), true));
    }
    if let Some(env_bin) = env.text(AGENT_DESKTOP_BIN_ENV).map(str::trim).filter(|s| !s.is_empty()) {
        return Some((PathBuf::from(env_bin), false));
    }
    if let Some(cf_home) = env.cf_home() {
        let bin_name = if cfg!(windows) { "agent-desktop.exe" } else { "agent-desktop" };
        return Some((cf_home.join("runtime").join(bin_name), false));
    }
    None
}

/// Discovers ONLY a reviewed compatible `agent-desktop` executable (NEVER searches `PATH`!):
/// 1. Explicit `config.binary_override` (verifying sibling manifest if present, and ALWAYS
///    requiring sibling manifest when `require_manifest_for_override` is `true`, e.g. `self_test`)
/// 2. Explicit `CF4_AGENT_DESKTOP_BIN` ONLY with a verified sibling `.manifest.json` + matching SHA-256
/// 3. Managed `<cf_home>/runtime/agent-desktop[.exe]` ONLY with a verified sibling
///    `<cf_home>/runtime/agent-desktop.manifest.json` + matching SHA-256
pub(crate) fn discover_reviewed_binary(
    config: &AgentDesktopConfig,
    env: &Env,
    require_manifest_for_override: bool,
) -> Option<VerifiedHelperBinary> {
    let (candidate, is_override) = candidate_binary_path(config, env)?;
    let require_manifest = !is_override || require_manifest_for_override;
    verify_reviewed_binary(&candidate, require_manifest)
}

/// Convenience path-only wrapper over [`discover_reviewed_binary`].
#[cfg(all(test, unix))]
pub(crate) fn discover_binary(config: &AgentDesktopConfig, env: &Env) -> Option<PathBuf> {
    discover_reviewed_binary(config, env, false).map(|v| v.path)
}

fn sibling_manifest_path(binary: &Path) -> Option<PathBuf> {
    let dir = binary.parent()?;
    if let Some(stem) = binary.file_stem().and_then(|s| s.to_str()).filter(|s| !s.is_empty()) {
        let exact = dir.join(format!("{stem}.manifest.json"));
        if std::fs::symlink_metadata(&exact).is_ok() {
            return Some(exact);
        }
    }
    let canonical = dir.join("agent-desktop.manifest.json");
    if std::fs::symlink_metadata(&canonical).is_ok() {
        return Some(canonical);
    }
    None
}

/// Requires `path` to be an explicit ABSOLUTE path, canonicalizes it (`std::fs::canonicalize`)
/// BEFORE hashing and locating its sibling `.manifest.json`, and returns ONLY the exact
/// canonicalized absolute `PathBuf` (`[BCU-09]`, Blocker #8).
///
/// Bare relative filenames (e.g. `CF4_AGENT_DESKTOP_BIN=my-helper`) or relative paths are ALWAYS
/// refused so a working-directory fixture can never pass SHA-256 while `Command::new` launches a
/// different binary via `PATH`.
fn verify_reviewed_binary(path: &Path, require_manifest: bool) -> Option<VerifiedHelperBinary> {
    if !path.is_absolute() {
        return None;
    }
    let canonical = std::fs::canonicalize(path).ok()?;
    if !canonical.is_absolute() || !is_valid_executable(&canonical) {
        return None;
    }
    let meta = std::fs::metadata(&canonical).ok()?;
    let size_bytes = meta.len();
    let mtime_ns =
        meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    let binary_sha256 = sha256_file_hex(&canonical).ok()?;

    let Some(manifest_path) = sibling_manifest_path(&canonical) else {
        if require_manifest {
            return None;
        }
        return Some(VerifiedHelperBinary {
            path: canonical,
            manifest_path: None,
            binary_sha256,
            manifest_sha256: None,
            size_bytes,
            mtime_ns,
        });
    };

    let (manifest, manifest_sha256) = read_and_verify_manifest(&manifest_path, &binary_sha256)?;
    let _ = manifest;

    Some(VerifiedHelperBinary {
        path: canonical,
        manifest_path: Some(manifest_path),
        binary_sha256,
        manifest_sha256: Some(manifest_sha256),
        size_bytes,
        mtime_ns,
    })
}

fn read_and_verify_manifest(
    manifest_path: &Path,
    expected_binary_sha256: &str,
) -> Option<(AgentDesktopManifest, String)> {
    let meta = std::fs::symlink_metadata(manifest_path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_HELPER_MANIFEST_BYTES {
        return None;
    }
    let bytes = std::fs::read(manifest_path).ok()?;
    let manifest_sha256 = hex_lower(&Sha256::digest(&bytes));
    let parsed: AgentDesktopManifest = serde_json::from_slice(&bytes).ok()?;
    if parsed.schema_version != 1 || !parsed.cf4_reviewed || !parsed.mac_legacy_sweep_removed {
        return None;
    }
    let declared = parsed.sha256.trim();
    if declared.len() != 64 || !declared.eq_ignore_ascii_case(expected_binary_sha256) {
        return None;
    }
    Some((parsed, manifest_sha256))
}

fn compute_runtime_fingerprint(config: &AgentDesktopConfig, env: &Env) -> String {
    let Some((candidate, is_override)) = candidate_binary_path(config, env) else {
        return "missing".to_owned();
    };
    if !candidate.is_absolute() {
        return format!("path={};non-absolute-refused", candidate.display());
    }
    let Ok(canonical) = std::fs::canonicalize(&candidate) else {
        return format!("path={};missing", candidate.display());
    };
    let meta = match std::fs::metadata(&canonical) {
        Ok(m) if m.is_file() => m,
        _ => return format!("path={};missing", canonical.display()),
    };
    let size = meta.len();
    let mtime_ns =
        meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    let bin_sha = sha256_file_hex(&canonical).unwrap_or_else(|_| "unreadable".to_owned());
    let manifest_part = match sibling_manifest_path(&canonical) {
        Some(mp) => {
            let msha = sha256_file_hex(&mp).unwrap_or_else(|_| "unreadable".to_owned());
            let mvalid = read_and_verify_manifest(&mp, &bin_sha).is_some();
            format!("manifest={};msha={msha};mvalid={mvalid}", mp.display())
        }
        None => "manifest=none".to_owned(),
    };
    let verified = verify_reviewed_binary(&canonical, !is_override).is_some();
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
    let manifest =
        AgentDesktopManifest { schema_version: 1, cf4_reviewed: true, mac_legacy_sweep_removed: true, sha256 };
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
/// keys, and proxy variables, while setting `AGENT_DESKTOP_HOME` and `DO_NOT_TRACK=1`.
pub(crate) fn build_clean_child_env(host_env: &Env, ad_home: &Path) -> Vec<(OsString, OsString)> {
    let mut out = Vec::new();
    for (k, v) in host_env.iter() {
        let Some(key) = k.to_str() else {
            continue;
        };
        if key == PARENT_LIVENESS_FD_ENV || key.starts_with("CF4_") || key.starts_with("CONSENSFLOW") {
            continue;
        }
        if is_whitelisted_env_key(key) {
            out.push((OsString::from(key), v.to_os_string()));
        }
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
    bound_target: Option<super::handles::BoundHandle>,
}

fn push_qualified_element_args(
    args: &mut Vec<OsString>,
    bound: &super::handles::BoundHandle,
) -> Result<(), DesktopEngineError> {
    let Some(snapshot_id) = bound.snapshot_id.as_deref().filter(|s| is_safe_target_field(s)) else {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::StaleTarget,
            DesktopActionDisposition::NotDelivered,
            "Desktop target handle is stale or invalid; list windows or inspect the window again.",
        ));
    };
    args.push(OsString::from("--window"));
    args.push(OsString::from(&bound.window_id));
    args.push(OsString::from("--pid-birth"));
    args.push(OsString::from(&bound.pid_birth_tag));
    args.push(OsString::from("--snapshot"));
    args.push(OsString::from(snapshot_id));
    args.push(OsString::from("--ref"));
    args.push(OsString::from(&bound.raw_ref));
    Ok(())
}

fn prepare_command(
    handles: &HandleStore,
    scope: &HandleScope,
    op: &DesktopOp,
) -> Result<PreparedCommand, DesktopEngineError> {
    let mut args = vec![OsString::from("--json")];
    let mut stdin_payload = None;
    let mut bound_target = None;

    match op {
        DesktopOp::ListApps => {
            args.push(OsString::from("list-apps"));
        }
        DesktopOp::ListWindows { app } => {
            args.push(OsString::from("list-windows"));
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
        DesktopOp::InspectWindow { window_handle, max_depth, max_nodes } => {
            let bound = handles.resolve(scope, HandleKind::Window, window_handle)?;
            args.push(OsString::from("snapshot"));
            args.push(OsString::from("--window"));
            args.push(OsString::from(&bound.window_id));
            args.push(OsString::from("--pid-birth"));
            args.push(OsString::from(&bound.pid_birth_tag));
            if let Some(depth) = max_depth {
                let clamped = usize::from(*depth).clamp(1, HARD_MAX_DEPTH);
                args.push(OsString::from("--max-depth"));
                args.push(OsString::from(clamped.to_string()));
            }
            if let Some(nodes) = max_nodes {
                let clamped = usize::from(*nodes).clamp(1, HARD_MAX_NODES);
                args.push(OsString::from("--max-nodes"));
                args.push(OsString::from(clamped.to_string()));
            }
            bound_target = Some(bound);
        }
        DesktopOp::InvokeControl { element_handle } => {
            let bound = handles.resolve(scope, HandleKind::Element, element_handle)?;
            args.push(OsString::from("press"));
            push_qualified_element_args(&mut args, &bound)?;
            bound_target = Some(bound);
        }
        DesktopOp::SetText { element_handle, text, mode } => {
            let bound = handles.resolve(scope, HandleKind::Element, element_handle)?;
            args.push(OsString::from("type"));
            push_qualified_element_args(&mut args, &bound)?;
            args.push(OsString::from("--mode"));
            args.push(OsString::from(mode.word()));
            args.push(OsString::from("--stdin"));
            // Send `text` STRICTLY via async child stdin, NEVER in argv!
            stdin_payload = Some(text.as_bytes().to_vec());
            bound_target = Some(bound);
        }
        DesktopOp::Scroll { element_handle, direction, amount } => {
            let bound = handles.resolve(scope, HandleKind::Element, element_handle)?;
            args.push(OsString::from("scroll"));
            push_qualified_element_args(&mut args, &bound)?;
            args.push(OsString::from("--direction"));
            args.push(OsString::from(direction.word()));
            if let Some(amt) = amount {
                args.push(OsString::from("--amount"));
                args.push(OsString::from((*amt).clamp(1, 100).to_string()));
            }
            bound_target = Some(bound);
        }
    }

    Ok(PreparedCommand { args, stdin_payload, bound_target })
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
            "Desktop worker output exceeded maximum safe size bound; inspect a narrower window subtree.",
        ));
    }

    let parsed_json: Option<Value> = serde_json::from_slice(&io.stdout).ok();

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
    let payload = root_val.get("data").unwrap_or(&root_val);

    let reply = match op {
        DesktopOp::ListApps => {
            reject_negative_read_disposition(positive_disposition)?;
            let (apps, truncated, incomplete_reason) = parse_apps(handles, scope, payload)?;
            DesktopReply {
                ok: true,
                target_label,
                disposition: DesktopActionDisposition::DeliveredVerified,
                apps,
                windows: Vec::new(),
                root: None,
                truncated,
                incomplete_reason,
                message: "Listed desktop applications.".to_owned(),
                error_code: None,
            }
        }
        DesktopOp::ListWindows { .. } => {
            reject_negative_read_disposition(positive_disposition)?;
            let (windows, truncated, incomplete_reason) = parse_windows(handles, scope, payload)?;
            DesktopReply {
                ok: true,
                target_label,
                disposition: DesktopActionDisposition::DeliveredVerified,
                apps: Vec::new(),
                windows,
                root: None,
                truncated,
                incomplete_reason,
                message: "Listed desktop windows.".to_owned(),
                error_code: None,
            }
        }
        DesktopOp::InspectWindow { max_depth, max_nodes, .. } => {
            reject_negative_read_disposition(positive_disposition)?;
            let depth_cap = max_depth.map_or(DEFAULT_MAX_DEPTH, |d| usize::from(d).clamp(1, HARD_MAX_DEPTH));
            let node_cap = max_nodes.map_or(DEFAULT_MAX_NODES, |n| usize::from(n).clamp(1, HARD_MAX_NODES));
            let (root, truncated, incomplete_reason) =
                parse_snapshot_tree(handles, scope, bound_target, &root_val, payload, depth_cap, node_cap)?;
            DesktopReply {
                ok: true,
                target_label,
                disposition: DesktopActionDisposition::DeliveredVerified,
                apps: Vec::new(),
                windows: Vec::new(),
                root: Some(root),
                truncated,
                incomplete_reason,
                message: "Inspected desktop window.".to_owned(),
                error_code: None,
            }
        }
        DesktopOp::InvokeControl { .. } => {
            let disposition = require_positive_mutation_disposition(positive_disposition)?;
            DesktopReply {
                ok: true,
                target_label,
                disposition,
                apps: Vec::new(),
                windows: Vec::new(),
                root: None,
                truncated: false,
                incomplete_reason: None,
                message: "Invoked desktop control.".to_owned(),
                error_code: None,
            }
        }
        DesktopOp::SetText { .. } => {
            // NEVER echo `SetText` payload text back into reply messages!
            let disposition = require_positive_mutation_disposition(positive_disposition)?;
            DesktopReply {
                ok: true,
                target_label,
                disposition,
                apps: Vec::new(),
                windows: Vec::new(),
                root: None,
                truncated: false,
                incomplete_reason: None,
                message: "Updated text control.".to_owned(),
                error_code: None,
            }
        }
        DesktopOp::Scroll { .. } => {
            let disposition = require_positive_mutation_disposition(positive_disposition)?;
            DesktopReply {
                ok: true,
                target_label,
                disposition,
                apps: Vec::new(),
                windows: Vec::new(),
                root: None,
                truncated: false,
                incomplete_reason: None,
                message: "Scrolled desktop control.".to_owned(),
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

fn parse_disposition_field(val: &Value) -> DispositionField {
    let Some(raw_val) = val.get("disposition") else {
        return DispositionField::Absent;
    };
    let Some(raw) = raw_val.as_str() else {
        return DispositionField::Invalid;
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "deliveredverified" | "delivered_verified" | "verified" => {
            DispositionField::Valid(DesktopActionDisposition::DeliveredVerified)
        }
        "deliveredunverified" | "delivered_unverified" | "unverified" => {
            DispositionField::Valid(DesktopActionDisposition::DeliveredUnverified)
        }
        "notdelivered" | "not_delivered" => DispositionField::Valid(DesktopActionDisposition::NotDelivered),
        "unknown" => DispositionField::Valid(DesktopActionDisposition::Unknown),
        _ => DispositionField::Invalid,
    }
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

fn parse_apps(
    handles: &HandleStore,
    scope: &HandleScope,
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
    let mut truncated = payload.get("truncated").and_then(Value::as_bool).unwrap_or(false);
    let mut reason = payload
        .get("incompleteReason")
        .or_else(|| payload.get("incomplete_reason"))
        .and_then(Value::as_str)
        .map(|s| clamp_chars(s, MAX_NODE_STRING_CHARS));

    for (idx, item) in items.iter().enumerate() {
        if idx >= MAX_LIST_ITEMS {
            truncated = true;
            if reason.is_none() {
                reason = Some(format!("application list truncated at {MAX_LIST_ITEMS} items"));
            }
            break;
        }
        let name = str_field(item, &["name", "title", "app"]).unwrap_or_else(|| format!("App {}", idx + 1));
        let bundle_or_exe = str_field(item, &["bundleOrExe", "bundle_or_exe", "bundleId", "bundle_id", "exe"])
            .map(|s| clamp_chars(&s, MAX_NODE_STRING_CHARS));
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
        let clean_name = clamp_chars(&name, MAX_NODE_STRING_CHARS);
        let handle =
            handles.mint(scope, HandleKind::App, pid_birth_tag, String::new(), clean_name.clone(), None, raw_ref);
        apps.push(DesktopAppView { handle, name: clean_name, bundle_or_exe, window_count });
    }
    Ok((apps, truncated, reason))
}

fn parse_windows(
    handles: &HandleStore,
    scope: &HandleScope,
    payload: &Value,
) -> Result<(Vec<DesktopWindowView>, bool, Option<String>), DesktopEngineError> {
    let Some(items) = payload.get("windows").and_then(Value::as_array) else {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::NotDelivered,
            "Desktop worker omitted window list in response.",
        ));
    };

    struct ValidatedWindow {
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
    let mut truncated = payload.get("truncated").and_then(Value::as_bool).unwrap_or(false);
    let mut reason = payload
        .get("incompleteReason")
        .or_else(|| payload.get("incomplete_reason"))
        .and_then(Value::as_str)
        .map(|s| clamp_chars(s, MAX_NODE_STRING_CHARS));

    // Validate ALL window identities across the ENTIRE received payload BEFORE applying projection
    // limits (`MAX_LIST_ITEMS`) or minting any handle (`[BCU-09]`, Blocker #12):
    // - Require real `<pid>:<birth>` birth tag (NEVER synthesize `pid:<pid>`, NEVER truncate!).
    // - Reject missing, unsafe, over-long/truncated `window_id` or `pid_birth_tag`.
    // - Reject duplicate/ambiguous raw window identities even past `MAX_LIST_ITEMS`.
    for (idx, item) in items.iter().enumerate() {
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
        let app_name =
            clamp_chars(&str_field(item, &["appName", "app_name", "app"]).unwrap_or_default(), MAX_NODE_STRING_CHARS);
        let title = clamp_chars(&str_field(item, &["title", "name"]).unwrap_or_default(), MAX_NODE_STRING_CHARS);
        let focused = item.get("focused").and_then(Value::as_bool).unwrap_or(false);
        let minimized = item.get("minimized").and_then(Value::as_bool).unwrap_or(false);
        validated.push(ValidatedWindow { raw_ref, pid_birth_tag, app_name, title, focused, minimized });
    }

    let mut windows = Vec::with_capacity(validated.len());
    for item in validated {
        let app_or_window = if item.app_name.is_empty() { item.title.clone() } else { item.app_name.clone() };
        let handle = handles.mint(
            scope,
            HandleKind::Window,
            item.pid_birth_tag.clone(),
            item.raw_ref.clone(),
            app_or_window,
            None,
            item.raw_ref,
        );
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

struct ParsedNode {
    raw_ref: Option<String>,
    role: String,
    label: String,
    state: Vec<String>,
    actions: Vec<String>,
    value: Option<String>,
    children: Vec<ParsedNode>,
}

fn parse_snapshot_tree(
    handles: &HandleStore,
    scope: &HandleScope,
    bound_window: Option<&super::handles::BoundHandle>,
    root_val: &Value,
    payload: &Value,
    max_depth: usize,
    max_nodes: usize,
) -> Result<(DesktopNodeView, bool, Option<String>), DesktopEngineError> {
    let mut truncated = payload.get("truncated").and_then(Value::as_bool).unwrap_or(false);
    let mut reason = payload
        .get("incompleteReason")
        .or_else(|| payload.get("incomplete_reason"))
        .and_then(Value::as_str)
        .map(|s| clamp_chars(s, MAX_NODE_STRING_CHARS));

    let Some(root_json) =
        payload.get("root").or_else(|| payload.get("tree")).or_else(|| payload.get("node")).filter(|v| v.is_object())
    else {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::NotDelivered,
            "Desktop worker omitted accessibility tree in response.",
        ));
    };

    let Some(bound) = bound_window else {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::StaleTarget,
            DesktopActionDisposition::NotDelivered,
            "Desktop target handle is stale or invalid; list windows or inspect the window again.",
        ));
    };

    // Blocker #12: Require a non-empty, non-truncated helper `snapshotId` and reject contradictions
    // between root and nested `data`.
    let root_snap_id = str_field(root_val, &["snapshotId", "snapshot_id"]);
    let data_snap_id =
        if std::ptr::eq(root_val, payload) { None } else { str_field(payload, &["snapshotId", "snapshot_id"]) };
    if let (Some(a), Some(b)) = (root_snap_id.as_deref(), data_snap_id.as_deref()) {
        if a != b {
            return Err(DesktopEngineError::new(
                DesktopErrorCode::InvalidRequest,
                DesktopActionDisposition::NotDelivered,
                "Desktop worker returned conflicting snapshot identifiers.",
            ));
        }
    }
    let Some(helper_snapshot_id) = data_snap_id.or(root_snap_id) else {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::NotDelivered,
            "Desktop worker omitted required snapshotId in window inspection response.",
        ));
    };
    if !is_safe_target_field(&helper_snapshot_id) {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::NotDelivered,
            "Desktop worker returned an invalid or over-long snapshotId.",
        ));
    }

    // If the snapshot response reports window/process identity, verify it strictly against
    // `bound` and refuse bare PID-only fallbacks (`pid:42` or raw `pid` without `pidBirthTag`)!
    verify_optional_snapshot_identity(payload, bound)?;
    if !std::ptr::eq(root_val, payload) {
        verify_optional_snapshot_identity(root_val, bound)?;
    }

    // Validate element ref safety & uniqueness across the ENTIRE received JSON tree BEFORE
    // applying `max_depth` / `max_nodes` projection limits or mutating `HandleStore`, so a
    // duplicate `@e1` beyond the truncation boundary can never produce an ambiguous executable
    // handle (`[BCU-09]`, Blocker #12).
    validate_full_tree_refs(root_json)?;

    // Parse & project the bounded tree BEFORE mutating `HandleStore`.
    let mut nodes_left = max_nodes;
    let mut seen_refs: HashSet<String> = HashSet::new();
    let parsed_root = parse_node(root_json, max_depth, &mut nodes_left, &mut seen_refs, &mut truncated, &mut reason)?;

    // Bind the helper's exact `snapshotId` alongside a fresh monotonic controller generation and
    // immediately invalidate ALL element handles from prior snapshots of this window (`Blocker #12`).
    let bound_snapshot =
        handles.begin_window_snapshot(scope, &bound.pid_birth_tag, &bound.window_id, &helper_snapshot_id)?;

    let ctx = TreeMintCtx {
        handles,
        scope,
        pid_birth_tag: &bound.pid_birth_tag,
        window_id: &bound.window_id,
        app_or_window: &bound.app_or_window,
        snapshot: &bound_snapshot,
    };
    let root = mint_parsed_node(parsed_root, &ctx);
    Ok((root, truncated, reason))
}

fn verify_optional_snapshot_identity(
    obj: &Value,
    bound: &super::handles::BoundHandle,
) -> Result<(), DesktopEngineError> {
    if obj.get("pidBirthTag").is_some() || obj.get("pid_birth_tag").is_some() {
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
    if let Some(reported_win) = str_field(obj, &["windowId", "window_id"]) {
        if !is_safe_target_field(&reported_win) || reported_win != bound.window_id {
            return Err(DesktopEngineError::new(
                DesktopErrorCode::StaleTarget,
                DesktopActionDisposition::NotDelivered,
                "Desktop window identifier changed during inspection; list windows again.",
            ));
        }
    }
    Ok(())
}

struct TreeMintCtx<'a> {
    handles: &'a HandleStore,
    scope: &'a HandleScope,
    pid_birth_tag: &'a str,
    window_id: &'a str,
    app_or_window: &'a str,
    snapshot: &'a (u64, String),
}

fn mint_parsed_node(node: ParsedNode, ctx: &TreeMintCtx<'_>) -> DesktopNodeView {
    let handle = match node.raw_ref {
        Some(raw_ref) => ctx.handles.mint(
            ctx.scope,
            HandleKind::Element,
            ctx.pid_birth_tag.to_owned(),
            ctx.window_id.to_owned(),
            ctx.app_or_window.to_owned(),
            Some(ctx.snapshot.clone()),
            raw_ref,
        ),
        None => String::new(),
    };
    let children = node.children.into_iter().map(|c| mint_parsed_node(c, ctx)).collect();
    DesktopNodeView {
        handle,
        role: node.role,
        label: node.label,
        state: node.state,
        actions: node.actions,
        value: node.value,
        children,
    }
}

fn parse_node(
    node: &Value,
    depth_left: usize,
    nodes_left: &mut usize,
    seen_refs: &mut HashSet<String>,
    truncated: &mut bool,
    reason: &mut Option<String>,
) -> Result<ParsedNode, DesktopEngineError> {
    *nodes_left = nodes_left.saturating_sub(1);

    // CRITICAL (`Blocker #13`): Check the COMPLETE UNTRUNCATED raw node (raw `role`, `subrole`,
    // `class`, ALL entries of BOTH raw `state` AND `states` arrays without `MAX_NODE_TAGS` limit,
    // and ALL boolean flags) BEFORE clamping strings/states or projecting `value`!
    let sensitive = is_sensitive_raw_node(node);

    let role = clamp_chars(&str_field(node, &["role"]).unwrap_or_else(|| "unknown".to_owned()), 128);
    let label = clamp_chars(&str_field(node, &["label", "name", "title"]).unwrap_or_default(), MAX_NODE_STRING_CHARS);

    let mut state = collect_projected_states(node, MAX_NODE_TAGS, 64);
    for (flag_key, state_name) in [
        ("protected", "protected"),
        ("isProtected", "protected"),
        ("is_protected", "protected"),
        ("secure", "secure"),
        ("isSecure", "secure"),
        ("is_secure", "secure"),
        ("password", "password"),
        ("isPassword", "password"),
        ("is_password", "password"),
        ("masked", "masked"),
        ("isMasked", "masked"),
        ("is_masked", "masked"),
        ("hidden", "hidden"),
        ("isHidden", "hidden"),
        ("is_hidden", "hidden"),
        ("secret", "secret"),
        ("isSecret", "secret"),
        ("is_secret", "secret"),
        ("sensitive", "sensitive"),
        ("isSensitive", "sensitive"),
        ("is_sensitive", "sensitive"),
        ("focused", "focused"),
        ("disabled", "disabled"),
    ] {
        if node.get(flag_key).and_then(Value::as_bool) == Some(true)
            && !state.iter().any(|s| s.eq_ignore_ascii_case(state_name))
        {
            state.push(state_name.to_owned());
        }
    }

    let actions = string_list_field(node, &["actions"], MAX_NODE_TAGS, 64);

    let value = if sensitive {
        None
    } else {
        str_field(node, &["value"]).map(|v| {
            if v.chars().count() > MAX_NODE_VALUE_CHARS {
                *truncated = true;
                if reason.is_none() {
                    *reason = Some("accessibility tree value truncated to safe bound".to_owned());
                }
            }
            clamp_chars(&v, MAX_NODE_VALUE_CHARS)
        })
    };

    // Blocker #12: If a raw element ref field is present, validate it WITHOUT truncation and
    // reject any duplicate/ambiguous ref within the same `InspectWindow` tree!
    let raw_ref = extract_validated_element_ref(node)?;
    if let Some(ref tok) = raw_ref {
        if !seen_refs.insert(tok.clone()) {
            return Err(DesktopEngineError::new(
                DesktopErrorCode::InvalidRequest,
                DesktopActionDisposition::NotDelivered,
                "Desktop worker returned duplicate or ambiguous element references in window tree.",
            ));
        }
    }

    let mut children = Vec::new();
    if let Some(raw_children) = node.get("children").and_then(Value::as_array) {
        if !raw_children.is_empty() {
            if depth_left == 0 {
                *truncated = true;
                if reason.is_none() {
                    *reason = Some("accessibility tree truncated at max_depth".to_owned());
                }
            } else {
                for child in raw_children {
                    if *nodes_left == 0 {
                        *truncated = true;
                        if reason.is_none() {
                            *reason = Some("accessibility tree truncated at max_nodes".to_owned());
                        }
                        break;
                    }
                    children.push(parse_node(child, depth_left - 1, nodes_left, seen_refs, truncated, reason)?);
                }
            }
        }
    }

    Ok(ParsedNode { raw_ref, role, label, state, actions, value, children })
}

/// Iteratively validates every node's raw element ref across the COMPLETE received JSON tree
/// before `max_depth` / `max_nodes` projection limits or handle minting (`[BCU-09]`, Blocker #12).
fn validate_full_tree_refs(root_json: &Value) -> Result<(), DesktopEngineError> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut stack: Vec<&Value> = vec![root_json];
    while let Some(node) = stack.pop() {
        if let Some(tok) = extract_validated_element_ref(node)? {
            if !seen.insert(tok) {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::InvalidRequest,
                    DesktopActionDisposition::NotDelivered,
                    "Desktop worker returned duplicate or ambiguous element references in window tree.",
                ));
            }
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            for child in children.iter().rev() {
                stack.push(child);
            }
        }
    }
    Ok(())
}

fn extract_validated_element_ref(node: &Value) -> Result<Option<String>, DesktopEngineError> {
    let present = node.get("ref").or_else(|| node.get("id")).or_else(|| node.get("handle"));
    let Some(val) = present else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(raw) = val.as_str() else {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::NotDelivered,
            "Desktop worker returned a non-string element reference.",
        ));
    };
    if !is_safe_target_field(raw) {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::NotDelivered,
            "Desktop worker returned an invalid or over-long element reference.",
        ));
    }
    Ok(Some(raw.to_owned()))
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
    // Inspect EVERY entry of BOTH `state` AND `states` with ZERO truncation!
    for state_key in ["state", "states"] {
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

    let code = if lower_code.contains("stale") || lower_code.contains("not_found") || lower_code.contains("notfound") {
        DesktopErrorCode::StaleTarget
    } else if lower_code.contains("perm") || lower_code.contains("access") || lower_code.contains("denied") {
        DesktopErrorCode::Permission
    } else if lower_code.contains("session") || lower_code.contains("locked") || lower_code.contains("display") {
        DesktopErrorCode::NoSession
    } else if lower_code.contains("timeout") || lower_code.contains("deadline") {
        DesktopErrorCode::Timeout
    } else if lower_code.contains("busy") {
        DesktopErrorCode::Busy
    } else if lower_code.contains("invalid") {
        DesktopErrorCode::InvalidRequest
    } else {
        DesktopErrorCode::Unsupported
    };

    let default_disposition = match code {
        DesktopErrorCode::StaleTarget
        | DesktopErrorCode::Permission
        | DesktopErrorCode::NoSession
        | DesktopErrorCode::InvalidRequest => DesktopActionDisposition::NotDelivered,
        _ if is_mutating_op(op) => DesktopActionDisposition::Unknown,
        _ => DesktopActionDisposition::NotDelivered,
    };

    // Blocker #13: NEVER downgrade an explicit helper `disposition: "unknown"` (or contradictory
    // `delivered*` alongside an error) to `NotDelivered`!
    let disposition = match explicit_disposition {
        Some(
            DesktopActionDisposition::Unknown
            | DesktopActionDisposition::DeliveredVerified
            | DesktopActionDisposition::DeliveredUnverified,
        ) => DesktopActionDisposition::Unknown,
        Some(DesktopActionDisposition::NotDelivered) | None => default_disposition,
    };

    DesktopEngineError::new(code, disposition, fixed_public_error_message(code))
}

fn str_field(obj: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(s) = obj.get(*key).and_then(Value::as_str) {
            return Some(s.to_owned());
        }
    }
    None
}

fn string_list_field(obj: &Value, keys: &[&str], max_items: usize, max_chars: usize) -> Vec<String> {
    for key in keys {
        if let Some(arr) = obj.get(*key).and_then(Value::as_array) {
            return arr.iter().filter_map(Value::as_str).take(max_items).map(|s| clamp_chars(s, max_chars)).collect();
        }
    }
    Vec::new()
}

/// Projects state tags from BOTH `"state"` and `"states"` (deduplicated, bounded) strictly AFTER
/// [`is_sensitive_raw_node`] has inspected the full untruncated raw arrays.
fn collect_projected_states(obj: &Value, max_items: usize, max_chars: usize) -> Vec<String> {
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

/// Requires a real `<pid>:<birth>` process birth tag from `pidBirthTag` / `pid_birth_tag`
/// (NEVER synthesizes `pid:<pid>`, NEVER truncates — `[BCU-09]`, Blocker #12).
fn require_real_pid_birth_tag(obj: &Value) -> Result<String, DesktopEngineError> {
    let Some(tag) = str_field(obj, &["pidBirthTag", "pid_birth_tag"]) else {
        return Err(DesktopEngineError::new(
            DesktopErrorCode::InvalidRequest,
            DesktopActionDisposition::NotDelivered,
            "Desktop worker omitted required process birth tag.",
        ));
    };
    if !is_valid_pid_birth_tag(&tag) {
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
    if obj.get("pidBirthTag").is_none() && obj.get("pid_birth_tag").is_none() {
        return Ok(String::new());
    }
    require_real_pid_birth_tag(obj)
}

fn clamp_chars(raw: &str, max_chars: usize) -> String {
    if raw.chars().count() <= max_chars {
        return raw.to_owned();
    }
    raw.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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

        // 3. Exit-0 `{"ok": true, "data": {"disposition": "notDelivered"}}` MUST NEVER return `ok: true`!
        let err_nd = parse_worker_reply(
            &handles,
            &scope,
            &DesktopOp::InvokeControl { element_handle: "cfel_1_a".into() },
            None,
            "Desktop · Local".into(),
            WorkerIoResult {
                status: Ok(ok_status),
                stdout: br#"{"ok":true,"data":{"disposition":"notDelivered"}}"#.to_vec(),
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
            DesktopOp::InspectWindow { window_handle: "cfwin_1_a".into(), max_depth: None, max_nodes: None },
        ] {
            for payload in [b"{}".as_slice(), br#"{"ok":true,"data":{}}"#.as_slice()] {
                let err = parse_worker_reply(
                    &handles,
                    &scope,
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
                discover_reviewed_binary(&AgentDesktopConfig::default(), &env_rel, false),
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
        assert_eq!(discover_reviewed_binary(&rel_override_cfg, &empty_env, false), None);

        let rel_home_env = Env::from_pairs([("CONSENSFLOW4_HOME", "relative-cf-home")]);
        assert_eq!(discover_reviewed_binary(&AgentDesktopConfig::default(), &rel_home_env, false), None);

        // 3. Symlinked absolute path canonicalizes BEFORE SHA-256 and sibling manifest lookup,
        //    returning ONLY the canonicalized absolute `PathBuf`!
        let link_dir = tmp.path().join("link-dir");
        std::fs::create_dir_all(&link_dir).unwrap();
        let link_bin = link_dir.join("alias-helper");
        symlink(&real_bin, &link_bin).unwrap();
        let env_link = Env::from_pairs([(AGENT_DESKTOP_BIN_ENV, link_bin.to_string_lossy().as_ref())]);
        let verified = discover_reviewed_binary(&AgentDesktopConfig::default(), &env_link, false)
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
            serde_json::json!({"ok":true,"data":{"windows":[{"ref":"@w1","appName":"Notes","title":"Doc","pidBirthTag":"42:100"}]}}),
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
                &DesktopOp::InspectWindow { window_handle: win_handle.clone(), max_depth: None, max_nodes: None },
                Some(&bound_win),
                bad_snap,
            )
            .is_err());
        }

        // 7. `InspectWindow`: bare `pid` without `pidBirthTag` or mismatched `pidBirthTag` -> REFUSED!
        assert!(run_parse(
            &DesktopOp::InspectWindow { window_handle: win_handle.clone(), max_depth: None, max_nodes: None },
            Some(&bound_win),
            serde_json::json!({"ok":true,"data":{"snapshotId":"s-1","pid":42,"root":{"ref":"@root","role":"window"}}}),
        )
        .is_err());
        assert!(run_parse(
            &DesktopOp::InspectWindow { window_handle: win_handle.clone(), max_depth: None, max_nodes: None },
            Some(&bound_win),
            serde_json::json!({"ok":true,"data":{"snapshotId":"s-1","pidBirthTag":"42:999","root":{"ref":"@root","role":"window"}}}),
        )
        .is_err());

        // 8. `InspectWindow`: valid snapshot binds EXACT helper `snapshotId` `"helper-snap-xyz"`!
        let snap_ok = run_parse(
            &DesktopOp::InspectWindow { window_handle: win_handle.clone(), max_depth: None, max_nodes: None },
            Some(&bound_win),
            serde_json::json!({"ok":true,"data":{"snapshotId":"helper-snap-xyz","pidBirthTag":"42:100","root":{
                "ref":"@root","role":"window","children":[
                    {"ref":"@e1","role":"button","label":"OK"}
                ]
            }}}),
        )
        .unwrap();
        let el_handle = snap_ok.root.unwrap().children[0].handle.clone();

        // Forwarded CLI args for InvokeControl / SetText / Scroll MUST carry `--snapshot helper-snap-xyz`!
        for op in [
            DesktopOp::InvokeControl { element_handle: el_handle.clone() },
            DesktopOp::SetText {
                element_handle: el_handle.clone(),
                text: "hi".into(),
                mode: cf_proto::DesktopTextMode::Replace,
            },
            DesktopOp::Scroll {
                element_handle: el_handle.clone(),
                direction: cf_proto::DesktopScrollDirection::Down,
                amount: Some(1),
            },
        ] {
            let prepared = prepare_command(&handles, &scope, &op).unwrap();
            let argv: Vec<String> = prepared.args.iter().map(|s| s.to_string_lossy().into_owned()).collect();
            let snap_pos = argv.iter().position(|a| a == "--snapshot").expect("--snapshot flag missing");
            assert_eq!(argv.get(snap_pos + 1).map(String::as_str), Some("helper-snap-xyz"));
        }

        // 9. `InspectWindow`: duplicate raw element ref (`@e1` twice) AND over-long ref -> REFUSED
        //    atomically without corrupting the valid prior snapshot handle!
        let dup_err = run_parse(
            &DesktopOp::InspectWindow { window_handle: win_handle.clone(), max_depth: None, max_nodes: None },
            Some(&bound_win),
            serde_json::json!({"ok":true,"data":{"snapshotId":"helper-snap-dup","root":{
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
            &DesktopOp::InspectWindow { window_handle: win_handle.clone(), max_depth: None, max_nodes: None },
            Some(&bound_win),
            serde_json::json!({"ok":true,"data":{"snapshotId":"helper-snap-long","root":{
                "ref":"@root","role":"window","children":[{"ref":long_ref,"role":"button"}]
            }}}),
        )
        .is_err());

        // 10. Second valid `InspectWindow` returning a different helper `snapshotId` (or even the
        //     same one!) immediately invalidates `el_handle` (`StaleTarget`)!
        let _snap2 = run_parse(
            &DesktopOp::InspectWindow { window_handle: win_handle, max_depth: None, max_nodes: None },
            Some(&bound_win),
            serde_json::json!({"ok":true,"data":{"snapshotId":"helper-snap-new","root":{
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
                &DesktopOp::InspectWindow { window_handle: win_h.clone(), max_depth, max_nodes },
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

        // 3. Also test a duplicate nested deeper than `max_depth = 1`!
        let deep_dup_payload = serde_json::json!({
            "ok": true,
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
                            { "ref": "@e1", "role": "button", "label": "HiddenDeepDuplicate" }
                        ]
                    }
                ]
            }
        });
        let deep_err = parse_worker_reply(
            &handles,
            &scope,
            &DesktopOp::InspectWindow { window_handle: win_h, max_depth: Some(1), max_nodes: Some(10) },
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
}
