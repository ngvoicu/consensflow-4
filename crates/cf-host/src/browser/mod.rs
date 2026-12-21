//! Swappable host-owned `BrowserEngine` / `OwnedBrowserSession` contract and `BrowserService`
//! coordinator (`BCU-08` — Stream A Track 2).
//!
//! `server.rs` shares ONE `Arc<BrowserService>` with `BoardRuntime`, delegates
//! `HostRequest::BrowserAuth*` and `HostRequest::BrowserViewer*` (with owner-scoped
//! [`ViewerOwner`] frame delivery and disconnect cleanup) directly here, and `board/dispatch.rs`
//! delegates `BoardCall::BrowserRun` and `BoardCall::BrowserDiagnose` (completely off `self.turn`)
//! to [`BoardRuntime::handle_browser_call`].

pub mod auth;
pub mod diagnostics;
pub mod discovery;
pub mod playwright;
pub mod process;
pub mod provision;
pub mod sanitize;
pub mod viewer;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_base::time::{Clock, SystemClock};
use cf_engine::{BoardError, Caller};
use cf_ledger::Project;
use cf_proto::{
    BoardCall, BoardReply, BrowserAction, BrowserActionResult, BrowserAuthSessionView, BrowserAuthState,
    BrowserDiagnosticKind, BrowserDiagnosticResult, BrowserRuntimeState, BrowserRuntimeStatusView, BrowserTarget,
    HarnessEffectiveIntegration, HostErrorCode, HostEvent, HostRequest, HostResponse, PersistentBrowserKind,
};
use thiserror::Error;
use tokio::sync::{broadcast, mpsc};

pub use auth::DEFAULT_LOGIN_REQUEST_TTL;
pub use playwright::{PlaywrightEngineConfig, PlaywrightLibraryEngine, PINNED_PLAYWRIGHT_VERSION};

use crate::board::BoardRuntime;
use crate::capabilities::{auth_browser_supported, is_headless};
use crate::desktop::session_lock::{DesktopSessionLock, SignInInterlock};
use crate::server::HostIdentity;

use auth::{
    clear_host_profile_dir, close_all_and_partition, close_and_confirm, ensure_host_profile_dir,
    verify_profile_storage_initialized, verify_profile_storage_writable, verify_profile_unlocked, ActiveManualHandover,
    AuthRegistry, AuthenticatedHolder, AutoOpenClaim, ControlledAcquire, ControlledSessionSlot, LoginResolution,
    PendingLoginRequest, PendingLoginRequester, CONTROLLED_CLOSE_DEADLINE_MS, MANUAL_CLOSE_DEADLINE_MS,
};
use diagnostics::DIAG_CLOSE_DEADLINE_MS;
use process::{resolve_browser_root, ActiveDiagnosticRegistry, StartGate, StartScope};
use sanitize::{
    sanitize_action_result, sanitize_error_message, sanitize_login_reason, validate_http_url,
    validate_login_request_url,
};
use viewer::{interactive_viewer_available, ViewerManager, DEFAULT_VIEWER_HEIGHT, DEFAULT_VIEWER_WIDTH};

/// Callback invoked off-lock whenever pending agent login requests resolve, expire, are dismissed,
/// or are cleared (`m-5611`). Registered via `BoardLoginNotifier` holding a `Weak<Board>` (never
/// `Weak<BoardRuntime>`) to avoid reference cycles.
pub(crate) type LoginNotifyCallback = Arc<dyn Fn(Vec<PendingLoginRequest>, LoginResolution) + Send + Sync>;

/// Default idle timeout after which unused disposable browser sessions are automatically reaped.
pub const DEFAULT_DISPOSABLE_IDLE_TIMEOUT: Duration = Duration::from_secs(600);
/// Default watchdog timeout for unattached headless `AwaitingLogin` (`Xvnc` + `ManualOnly`)
/// sessions when the owner disconnects before calling `BrowserViewerStart`.
pub const DEFAULT_AWAITING_LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
/// Bounded shutdown deadline for disposable browser sessions.
const DISPOSABLE_CLOSE_DEADLINE_MS: u64 = 4_000;
/// Bounded wait for in-flight `engine.start_in_env` reservations to self-close on `Stop`/`AuthOpen`.
const START_DRAIN_WAIT: Duration = Duration::from_secs(2);
/// Maximum sleep interval between background reaper ticks while active sessions exist.
const MAX_REAPER_SLEEP: Duration = Duration::from_secs(30);

/// Owner connection identity and per-connection display-lane sender passed by `server.rs` into
/// [`BrowserService::handle_host_request`] for `BrowserViewerStart` / `BrowserViewerInput` /
/// `BrowserViewerStop` (`BCU-08`).
///
/// Viewer frames (`HostEvent::BrowserViewerFrame`) sent through `event_tx` are delivered strictly
/// to this owning client connection and never broadcast globally.
#[derive(Debug, Clone)]
pub struct ViewerOwner {
    pub conn_id: u64,
    pub event_tx: mpsc::Sender<HostEvent>,
}

/// Private launch mode requested by `BrowserService` (`eval-bcu-04b`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserLaunchMode {
    /// Ephemeral per-run isolated browser context (default for all agents).
    Disposable,
    /// Standalone manual owner sign-in browser with zero automation/capture/debugging channels.
    ManualOnly,
    /// Host-controlled persistent profile reused after verified owner sign-in handover.
    ControlledPersistent,
}

/// Non-secret availability report from the active [`BrowserEngine`] (`eval-bcu-04`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserEngineProbe {
    pub available: bool,
    pub engine_name: String,
    pub browser_version: Option<String>,
    pub detail: Option<String>,
}

/// Host-constructed launch parameters handed to [`BrowserEngine::start`].
/// Callers never supply arbitrary profile paths, CDP endpoints, or engine flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserLaunchRequest {
    pub mode: BrowserLaunchMode,
    pub session_key: String,
    pub profile_dir: Option<PathBuf>,
    pub url: Option<String>,
}

/// Verified shutdown outcome returned by [`OwnedBrowserSession::close`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserShutdownState {
    Closed,
    AlreadyClosed,
    CleanupPending { detail: String },
}

/// Non-destructive clean-exit observation returned by [`OwnedBrowserSession::wait_clean_exit`]
/// for manual sign-in handover (`eval-bcu-04b` §4: never force-kill on `BrowserAuthResume`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanExitStatus {
    /// Manual browser exited normally with exit code 0 and all descendants confirmed gone.
    CleanZero,
    /// Manual browser is still open and running; MUST NOT be force-killed on Resume.
    StillRunning,
    /// Manual browser exited with a non-zero exit code, was killed by a signal, or left descendants.
    Interrupted { detail: String },
}

/// Vendor-neutral typed error returned by [`BrowserEngine`] / [`OwnedBrowserSession`].
/// Never carries raw vendor stdout, CDP URLs, cookies, or credentials.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BrowserEngineError {
    #[error("browser engine unavailable: {0}")]
    Unavailable(String),
    #[error("browser operation unsupported: {0}")]
    Unsupported(String),
    #[error("browser operation refused: {0}")]
    Refused(String),
    #[error("browser operation timed out: {0}")]
    Timeout(String),
    #[error("browser operation cancelled: {0}")]
    Cancelled(String),
    #[error("browser session closed: {0}")]
    SessionClosed(String),
    #[error("browser engine error: {0}")]
    Internal(String),
    /// A manual spawn was attempted but no handle could confirm cleanup.
    #[error("manual browser launch requires recovery")]
    ManualLaunchUnconfirmed,
}

/// Typed failure returned by [`BrowserEngine::provision_in_env`] /
/// [`BrowserService::provision_in_env`] (`m-5361` Choice B).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BrowserProvisionError {
    #[error("browser runtime provisioning is already in progress: {0}")]
    Busy(String),
    #[error("browser runtime prerequisite missing: {0}")]
    PrerequisiteMissing(String),
    #[error("browser runtime provisioning failed: {0}")]
    Failed(String),
}

/// RAII lock guard holding exclusive browser runtime provisioning ownership on a [`BrowserEngine`]
/// until dropped (allowing callers such as `capabilities.rs` to keep the provisioning lock held
/// continuously across installation and post-provision cache publication/invalidation).
#[derive(Debug)]
pub struct ProvisionLockGuard {
    provisioning: Option<Arc<AtomicBool>>,
    provision_detail: Option<Arc<Mutex<Option<String>>>>,
}

impl ProvisionLockGuard {
    /// Creates an inert unlocked guard for mock or non-provisioning engines.
    pub fn unlocked() -> Self {
        Self { provisioning: None, provision_detail: None }
    }

    /// Creates an armed guard that resets `provisioning` back to `false` on `Drop`.
    pub(crate) fn new(provisioning: Arc<AtomicBool>) -> Self {
        Self { provisioning: Some(provisioning), provision_detail: None }
    }

    fn with_detail(mut self, detail: Arc<Mutex<Option<String>>>) -> Self {
        self.provision_detail = Some(detail);
        self
    }

    fn set_detail(&self, detail: Option<String>) {
        if let Some(slot) = &self.provision_detail {
            *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = detail;
        }
    }

    /// Returns `true` iff this guard holds the exact `provisioning` flag passed by the engine.
    pub(crate) fn holds(&self, flag: &Arc<AtomicBool>) -> bool {
        self.provisioning.as_ref().is_some_and(|held| Arc::ptr_eq(held, flag))
    }
}

impl Drop for ProvisionLockGuard {
    fn drop(&mut self) {
        // Clear this run's progress before another installer can acquire the lock.
        self.set_detail(None);
        if let Some(flag) = &self.provisioning {
            flag.store(false, Ordering::SeqCst);
        }
    }
}

/// One host-owned live browser session behind the single swappable [`BrowserEngine`] contract
/// (`eval-bcu-04`, `eval-bcu-04b`).
pub trait OwnedBrowserSession: Send + Sync {
    /// Executes one vendor-neutral browser action and returns a compact bounded result.
    fn perform(&self, action: &BrowserAction) -> Result<BrowserActionResult, BrowserEngineError>;

    /// Executes one allowlisted host-private diagnostic operation with verified child teardown.
    fn diagnose(
        &self,
        kind: BrowserDiagnosticKind,
        url: Option<&str>,
    ) -> Result<BrowserDiagnosticResult, BrowserEngineError>;

    /// Non-destructively reports whether a manual sign-in session is still running (`m-6131`).
    fn is_running(&self) -> bool {
        false
    }

    /// Best-effort brings an already-running manual sign-in browser window to the foreground
    /// without restarting, reloading, or discarding in-progress user input (`m-6131`).
    fn focus_window(&self) -> Result<bool, BrowserEngineError> {
        Ok(false)
    }

    /// Requests a graceful close of an open manual sign-in browser (NEVER `SIGKILL` /
    /// `TerminateProcess`) and waits boundedly up to `timeout_ms` for positive clean exit
    /// (`CleanZero`) so cookies and session storage flush cleanly before handover (`m-6131`).
    /// Defaults to [`Self::wait_clean_exit`] for synthetic mock sessions.
    fn close_gracefully(&self, timeout_ms: u64) -> Result<CleanExitStatus, BrowserEngineError> {
        self.wait_clean_exit(timeout_ms)
    }

    /// Checks whether a manual sign-in session exited cleanly on its own (exit status 0) within
    /// `timeout_ms` WITHOUT sending termination signals. Defaults to `CleanZero` for synthetic
    /// mock sessions; real [`ManualBrowserSession`] inspects `child.try_wait()` non-destructively.
    fn wait_clean_exit(&self, _timeout_ms: u64) -> Result<CleanExitStatus, BrowserEngineError> {
        Ok(CleanExitStatus::CleanZero)
    }

    /// Returns `true` if a manual sign-in session observed an OS credential-store initialization
    /// failure (e.g. Keychain / Secret Service / KWallet / OSCrypt unavailable) so logins could
    /// not be persisted (`m-5361` E).
    fn credential_store_failed(&self) -> bool {
        false
    }

    /// Closes the session and its owned process tree within `deadline_ms`.
    fn close(&self, deadline_ms: u64) -> Result<BrowserShutdownState, BrowserEngineError>;
}

/// Small swappable engine interface owned by `cf-host`. Swapping adapters requires zero changes to
/// UI, board, or the six harnesses (`m-3662`, `eval-bcu-04`).
pub trait BrowserEngine: Send + Sync {
    /// Local zero-cost availability probe (no network, no tab inspection, no OS prompts).
    fn probe(&self) -> BrowserEngineProbe;

    /// Local zero-cost availability probe evaluated strictly against the provided host [`Env`]
    /// (allowing deterministic offline probing without reading the live process environment).
    fn probe_in_env(&self, _env: &Env) -> BrowserEngineProbe {
        self.probe()
    }

    /// Runs a real disposable engine self-test strictly within `env` (used during `Verify` before
    /// promoting `ConsensFlow` Browser Use from `Enabled`/`Unverified` to `Working`).
    fn self_test_in_env(&self, env: &Env) -> BrowserEngineProbe {
        self.probe_in_env(env)
    }

    /// Computes a stable non-secret fingerprint of the resolved browser runtime binaries/assets in
    /// `env` so `Verify` cache invalidates when Node, adapter script, Playwright, or Chromium change.
    fn runtime_fingerprint_in_env(&self, _env: &Env) -> String {
        String::new()
    }

    /// Reports structured host-private browser runtime, provisioning readiness, and persistent
    /// browser distribution status strictly within `env` (`m-5361`).
    fn runtime_status_in_env(&self, env: &Env, disposable_verified: bool) -> BrowserRuntimeStatusView {
        let probe = self.probe_in_env(env);
        if probe.available {
            BrowserRuntimeStatusView {
                state: BrowserRuntimeState::Ready,
                can_auto_provision: false,
                pinned_playwright_version: PINNED_PLAYWRIGHT_VERSION.to_owned(),
                installed_playwright_version: None,
                expected_chromium_revision: None,
                installed_chromium_revision: None,
                persistent_browser_kind: PersistentBrowserKind::CftTrustedOnly,
                persistent_browser_label: Some(playwright::CFT_PERSISTENT_LABEL.to_owned()),
                persistent_browser_notice: Some(playwright::CFT_PERSISTENT_NOTICE.to_owned()),
                disposable_verified,
                manual_prerequisite: None,
                detail: probe.detail,
            }
        } else {
            BrowserRuntimeStatusView {
                state: BrowserRuntimeState::Failed,
                can_auto_provision: false,
                pinned_playwright_version: PINNED_PLAYWRIGHT_VERSION.to_owned(),
                installed_playwright_version: None,
                expected_chromium_revision: None,
                installed_chromium_revision: None,
                persistent_browser_kind: PersistentBrowserKind::Unavailable,
                persistent_browser_label: None,
                persistent_browser_notice: None,
                disposable_verified: false,
                manual_prerequisite: None,
                detail: probe.detail,
            }
        }
    }

    /// Acquires exclusive browser runtime provisioning ownership on this engine, returning an RAII
    /// [`ProvisionLockGuard`] that releases the lock on `Drop`. Defaults to an inert unlocked guard
    /// for mock/non-provisioning engines.
    fn acquire_provision_lock(&self) -> Result<ProvisionLockGuard, BrowserProvisionError> {
        Ok(ProvisionLockGuard::unlocked())
    }

    /// Provisions ConsensFlow's pinned host-private `playwright-core` runtime and revision-matched
    /// Chrome for Testing binary strictly within `env` while the caller holds `guard`, then runs
    /// `self_test_in_env` (`m-5361`).
    fn provision_in_env_locked(
        &self,
        _env: &Env,
        _guard: &ProvisionLockGuard,
    ) -> Result<BrowserEngineProbe, BrowserProvisionError> {
        Err(BrowserProvisionError::Failed(
            "automatic browser runtime provisioning is not supported by this browser engine".to_owned(),
        ))
    }

    /// Provisions ConsensFlow's pinned host-private `playwright-core` runtime and revision-matched
    /// Chrome for Testing binary strictly within `env`, then runs `self_test_in_env` (`m-5361`).
    fn provision_in_env(&self, env: &Env) -> Result<BrowserEngineProbe, BrowserProvisionError> {
        let guard = self.acquire_provision_lock()?;
        self.provision_in_env_locked(env, &guard)
    }

    /// Reports settled post-provision runtime status in `env` for the caller holding `_guard`
    /// (ignoring `self.provisioning == true` while regular `runtime_status_in_env` continues
    /// returning `Provisioning` until `_guard` drops).
    fn runtime_status_after_provision(
        &self,
        env: &Env,
        disposable_verified: bool,
        _guard: &ProvisionLockGuard,
    ) -> BrowserRuntimeStatusView {
        self.runtime_status_in_env(env, disposable_verified)
    }

    /// Returns `true` when this engine uses real Chromium persistent profiles and therefore requires
    /// initialized profile storage metadata (`Local State` / `Default/*`) before `BrowserAuthResume`
    /// can transition to `Authenticated`. Defaults to `false` for synthetic in-memory mock engines.
    fn requires_initialized_profile_storage(&self) -> bool {
        false
    }

    /// Verifies that any persistent browser binding metadata inside `profile_dir` is intact,
    /// executable, and (for vendor-signed bindings) still passes provenance verification.
    fn verify_profile_binding_available(&self, browser_root: &Path, profile_dir: &Path) -> Result<(), String> {
        if profile_dir.join(playwright::BROWSER_BINDING_FILE).exists() {
            playwright::verify_profile_binding_available(browser_root, profile_dir)
        } else {
            Ok(())
        }
    }

    /// Returns non-secret persistent browser disclosure `(kind, label, notice)` for
    /// [`BrowserAuthSessionView`]. Defaults to `(None, None, None)` for synthetic mock engines so
    /// status reads do not trigger extra `probe_in_env` calls.
    fn persistent_browser_disclosure_in_env(
        &self,
        _env: &Env,
    ) -> (Option<PersistentBrowserKind>, Option<String>, Option<String>) {
        (None, None, None)
    }

    /// Checks whether this engine can launch a persistent authenticated session (`ManualOnly` /
    /// `ControlledPersistent`) in `env`. Defaults to a single [`BrowserEngine::probe_in_env`] call.
    fn persistent_runtime_ready_in_env(&self, env: &Env) -> Result<(), String> {
        let probe = self.probe_in_env(env);
        if probe.available {
            Ok(())
        } else {
            Err(probe.detail.unwrap_or_else(|| "CF4 managed browser adapter is not configured on this host".to_owned()))
        }
    }

    /// Launches one owned browser session under host-generated paths and identity.
    fn start(&self, launch: BrowserLaunchRequest) -> Result<Box<dyn OwnedBrowserSession>, BrowserEngineError>;

    /// Launches one owned browser session evaluated strictly against `env` and an optional display
    /// override (e.g. headless Linux `Xvnc` `DISPLAY`). Defaults to [`BrowserEngine::start`] so
    /// minimal/mock engines need only implement `start`. For ManualOnly,
    /// Unavailable and Refused attest no spawn. Once a child has started
    /// or its launch is uncertain, preserve the fence (ManualLaunchUnconfirmed).
    fn start_in_env(
        &self,
        launch: BrowserLaunchRequest,
        _env: &Env,
        _display: Option<&str>,
    ) -> Result<Box<dyn OwnedBrowserSession>, BrowserEngineError> {
        self.start(launch)
    }
}

/// Unconfigured placeholder engine preserved for explicit contract testing.
#[derive(Debug, Default)]
pub struct StubBrowserEngine;

impl BrowserEngine for StubBrowserEngine {
    fn probe(&self) -> BrowserEngineProbe {
        BrowserEngineProbe {
            available: false,
            engine_name: "unconfigured".to_owned(),
            browser_version: None,
            detail: Some("CF4 host-private browser adapter is not configured yet".to_owned()),
        }
    }

    fn start(&self, _launch: BrowserLaunchRequest) -> Result<Box<dyn OwnedBrowserSession>, BrowserEngineError> {
        Err(BrowserEngineError::Unavailable("CF4 host-private browser adapter is not configured yet".to_owned()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SessionOwnerKey {
    project_incarnation: u64,
    member_id: Option<i64>,
    task_id: Option<i64>,
    run_gen: Option<i64>,
}

struct DisposableSlot {
    session: Arc<dyn OwnedBrowserSession>,
    op_lock: Mutex<()>,
    last_used: Mutex<Instant>,
    last_url: Mutex<Option<String>>,
}

struct PendingDisposable {
    key: SessionOwnerKey,
    session: Arc<dyn OwnedBrowserSession>,
}

/// Shared inner state held by [`BrowserService`] (and weakly referenced by the background
/// Condvar-driven idle / unattached-`AwaitingLogin` reaper thread so zero ref-cycles occur).
struct BrowserCore {
    engine: Arc<dyn BrowserEngine>,
    clock: Mutex<Arc<dyn Clock>>,
    host_env: Mutex<Option<Env>>,
    host_os: Mutex<Option<String>>,
    host_label: Mutex<Option<String>>,
    browser_root_override: Mutex<Option<PathBuf>>,
    idle_timeout: Mutex<Duration>,
    awaiting_login_timeout: Mutex<Duration>,
    login_request_ttl: Mutex<Duration>,
    /// Active owner-scoped viewer registrations keyed by `viewer_id`.
    viewers: Mutex<HashMap<String, ViewerOwner>>,
    /// Live host-level `Xvnc` + RFB 3.8 viewer manager.
    viewer_manager: ViewerManager,
    /// Host-shared authenticated handover registry.
    auth: AuthRegistry,
    /// Host-wide broadcast channel for Person-only `HostEvent::BrowserAuthChanged` updates (`m-5611`).
    auth_events: broadcast::Sender<BrowserAuthSessionView>,
    /// Weak-referenced board notification callback invoked off-lock when login requests resolve/expire/dismiss/clear.
    login_notifier: Mutex<Option<LoginNotifyCallback>>,
    /// Host-level mutex serializing owner auth/viewer lifecycle transitions (`AuthOpen`,
    /// `AuthResume`, `AuthStop`, `AuthClear`, `ViewerStart`, disconnect/watchdog teardown).
    /// The guard stays here across transitions until all manual handles close.
    auth_op_lock: Mutex<Option<SignInInterlock>>,
    #[cfg(test)]
    test_session: tempfile::TempDir,
    // Desktop workers register under auth_op_lock. Notify them before any sign-in
    // launch, even one that fails or closes before the next public status update.
    desktop_interrupt: broadcast::Sender<()>,
    desktop_workers: Mutex<usize>,
    desktop_drained: Condvar,
    /// Serializes fresh [`BrowserAuthSessionView`] snapshot computation and `auth_events`
    /// broadcast publication so concurrent auth transitions and login-request mutations never emit
    /// an older snapshot after a newer one.
    ///
    /// Lock ordering: ALWAYS acquired AFTER `auth_op_lock` and `auth.entry` are dropped (and never
    /// held while invoking `login_notifier`).
    auth_publish_lock: Mutex<()>,
    /// Parallel isolated disposable sessions keyed by `(project_incarnation, member_id, task_id, run_gen)`.
    disposable_sessions: Mutex<HashMap<SessionOwnerKey, Arc<DisposableSlot>>>,
    /// Disposable sessions whose `close()` returned `CleanupPending` or `Err`, retained for retry.
    pending_disposable_cleanup: Mutex<Vec<PendingDisposable>>,
    /// In-flight Layer 3 diagnostic sessions (including cleanup-pending handles).
    diagnostics: ActiveDiagnosticRegistry,
    /// Pre-start generation fences eliminating `engine.start_in_env` TOCTOU races.
    start_gate: Arc<StartGate>,
    #[cfg(all(test, unix))]
    observed_disconnects: Mutex<Vec<u64>>,
    #[cfg(all(test, unix))]
    last_viewer_owner: Mutex<Option<ViewerOwner>>,
}

/// Release the session interlock only after the authoritative cleanup result
/// is installed, while local desktop admission is still excluded.
struct AuthTransition<'a> {
    auth: &'a AuthRegistry,
    sign_in: std::sync::MutexGuard<'a, Option<SignInInterlock>>,
}

impl AuthTransition<'_> {
    /// The caller has drained and confirmed all previous handles. Bind the
    /// next ManualOnly process record to a fresh durable reservation.
    fn reserve_manual(&mut self) -> Result<String, BrowserEngineError> {
        let lock = self.sign_in.as_mut().ok_or(BrowserEngineError::ManualLaunchUnconfirmed)?;
        if let Some(previous) = lock.pending().cloned() {
            lock.clear_verified(&previous).map_err(|_| BrowserEngineError::ManualLaunchUnconfirmed)?;
        }
        lock.reserve().map_err(|_| BrowserEngineError::ManualLaunchUnconfirmed)
    }
}

impl Drop for AuthTransition<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.sign_in.take(); // The durable marker stays pending.
        } else if self.sign_in.is_some() && self.auth.can_release_sign_in() {
            if let Some(mut lock) = self.sign_in.take() {
                if let Some(launch) = lock.pending().cloned() {
                    // A failed removal leaves the marker in place for every home.
                    let _ = lock.clear_verified(&launch);
                }
            }
        }
    }
}

impl BrowserCore {
    fn auth_transition(&self) -> AuthTransition<'_> {
        AuthTransition {
            auth: &self.auth,
            sign_in: self.auth_op_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
        }
    }

    fn session_lock(&self) -> DesktopSessionLock {
        let env = self.effective_env();
        #[cfg(test)]
        if env.text(crate::desktop::session_lock::DESKTOP_LOCK_PATH_ENV).is_none() {
            return DesktopSessionLock::at(self.test_session.path().join("desktop.lock"));
        }
        DesktopSessionLock::from_env(&env)
    }

    fn try_sign_in_interlock(&self) -> Option<SignInInterlock> {
        self.session_lock().try_sign_in_interlock().filter(|lock| lock.pending().is_none())
    }

    fn now_ms(&self) -> u64 {
        let clock = Arc::clone(&self.clock.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        clock.now_ms()
    }

    fn effective_env(&self) -> Env {
        self.host_env
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_else(Env::from_process)
    }

    fn effective_host_os(&self) -> String {
        self.host_os
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_else(|| std::env::consts::OS.to_owned())
    }

    fn effective_host_label(&self) -> String {
        self.host_label
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_else(|| "Local".to_owned())
    }

    fn env_with_browser_root(&self, env: &Env) -> Env {
        let override_root =
            self.browser_root_override.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        match override_root {
            Some(root) if env.path("CF4_BROWSER_ROOT").is_none() => {
                let mut cloned = env.clone();
                cloned.set("CF4_BROWSER_ROOT", root.into_os_string());
                cloned
            }
            _ => env.clone(),
        }
    }

    fn browser_root_in(&self, env: &Env) -> PathBuf {
        let override_root =
            self.browser_root_override.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        resolve_browser_root(env, override_root.as_deref())
    }

    fn auth_status_view(
        &self,
        browser_root: &Path,
        env: &Env,
        viewer_avail: bool,
        viewer_active: bool,
    ) -> BrowserAuthSessionView {
        let effective = self.env_with_browser_root(env);
        let (kind, label, notice) = self.engine.persistent_browser_disclosure_in_env(&effective);
        let host_label = self.effective_host_label();
        self.auth.status_view(
            browser_root,
            self.now_ms(),
            &host_label,
            viewer_avail,
            viewer_active,
            kind,
            label,
            notice,
        )
    }

    fn current_auth_status(&self) -> BrowserAuthSessionView {
        let env = self.effective_env();
        let os = self.effective_host_os();
        let browser_root = self.browser_root_in(&env);
        let viewer_avail = interactive_viewer_available(&os, &env);
        let viewer_active = self.viewer_manager.has_active_viewer();
        self.auth_status_view(&browser_root, &env, viewer_avail, viewer_active)
    }

    /// Acquires `auth_publish_lock`, computes a fresh [`BrowserAuthSessionView`] snapshot right
    /// then, broadcasts it on `self.auth_events`, and returns that exact fresh snapshot.
    ///
    /// Lock ordering: MUST ONLY be called AFTER `auth_op_lock` and `auth.entry` are dropped.
    fn publish_auth_changed(&self, browser_root: &Path, env: &Env, viewer_avail: bool) -> BrowserAuthSessionView {
        let _publish_guard = self.auth_publish_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let viewer_active = self.viewer_manager.has_active_viewer();
        let view = self.auth_status_view(browser_root, env, viewer_avail, viewer_active);
        if self.auth_events.receiver_count() > 0 {
            let _ = self.auth_events.send(view.clone());
        }
        view
    }

    /// Acquires `auth_publish_lock`, computes a fresh [`BrowserAuthSessionView`] using the host's
    /// configured environment/OS, broadcasts it on `self.auth_events`, and returns it.
    ///
    /// Lock ordering: MUST ONLY be called AFTER `auth_op_lock` and `auth.entry` are dropped.
    fn publish_auth_changed_current(&self) -> BrowserAuthSessionView {
        let env = self.effective_env();
        let os = self.effective_host_os();
        let browser_root = self.browser_root_in(&env);
        let viewer_avail = interactive_viewer_available(&os, &env);
        self.publish_auth_changed(&browser_root, &env, viewer_avail)
    }

    /// Invokes the registered weak board callback off-lock for resolved/dismissed/expired/cleared
    /// pending login requests.
    fn notify_login_requests(&self, requests: Vec<PendingLoginRequest>, resolution: LoginResolution) {
        if requests.is_empty() {
            return;
        }
        let cb = self.login_notifier.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        if let Some(notify) = cb {
            notify(requests, resolution);
        }
    }

    /// Shared cleanup for abandoned auto-opened (`opened_for_login_request == true`) manual sign-in
    /// sessions whose LAST requester was removed (by expiry, task cancel/accept, member stop, or
    /// project close/remove/archive). Preserves merged requests with surviving requesters, manual
    /// Settings sessions, and sessions with an actively attached remote viewer (`m-6131`, `T-1961`).
    fn cleanup_abandoned_login_manual_sessions(&self, abandoned_origins: &[String]) -> bool {
        if abandoned_origins.is_empty()
            || !abandoned_origins.iter().any(|origin| self.auth.should_close_manual_for_login_origin(origin))
        {
            return false;
        }
        let _auth_guard = self.auth_transition();
        if self.viewer_manager.has_active_viewer()
            || !abandoned_origins.iter().any(|origin| self.auth.should_close_manual_for_login_origin(origin))
        {
            return false;
        }
        let env = self.effective_env();
        let browser_root = self.browser_root_in(&env);
        let next_state = match AuthRegistry::host_profile_exists_on_disk(&browser_root) {
            Ok(true) => BrowserAuthState::Stopped,
            _ => BrowserAuthState::Idle,
        };
        let now_ms = self.now_ms();
        self.start_gate.bump_host_auth();
        let (_, sessions) = self.auth.fence_and_detach_for_cleanup(Some(next_state), now_ms);
        let (unclosed, _) = close_all_and_partition(sessions, MANUAL_CLOSE_DEADLINE_MS);
        if !unclosed.is_empty() {
            self.auth.retain_pending_cleanup(unclosed, self.now_ms());
        }
        let _ = self.stop_host_viewer_and_display();
        true
    }

    /// Removes expired pending login requests, cleanly tears down any abandoned auto-opened manual
    /// session owned by an expired request (when no remote viewer is attached), publishes a fresh
    /// `BrowserAuthChanged`, and notifies all waiting requesters via board notes. Must NEVER be
    /// called while holding `auth_op_lock`, `auth.entry`, `auth_publish_lock`, or any `StartReservation`.
    fn reap_expired_login_requests(&self) -> usize {
        let expired = self.auth.take_expired_login_requests(self.now_ms());
        let count = expired.len();
        if count > 0 {
            let expired_origins: Vec<String> = expired.iter().map(|req| req.origin.clone()).collect();
            let _ = self.cleanup_abandoned_login_manual_sessions(&expired_origins);
            let _ = self.publish_auth_changed_current();
            self.notify_login_requests(expired, LoginResolution::Expired);
        }
        count
    }
    fn retain_pending_disposable(&self, key: SessionOwnerKey, session: Arc<dyn OwnedBrowserSession>) {
        self.pending_disposable_cleanup
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(PendingDisposable { key, session });
    }

    /// Unified single teardown path for this host's active remote viewer(s), `Xvnc` display, and
    /// any retained `CleanupPending` `Xvnc` child handles. Always unregisters viewer routes and
    /// propagates any viewer `CleanupPending` detail.
    fn stop_host_viewer_and_display(&self) -> Option<String> {
        let (removed_ids, pending_detail) = self.viewer_manager.stop_host();
        if !removed_ids.is_empty() {
            let mut viewers = self.viewers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            for vid in removed_ids {
                viewers.remove(&vid);
            }
        }
        pending_detail
    }

    fn drain_pending_disposables_where(&self, pred: impl Fn(&SessionOwnerKey) -> bool) -> (usize, Vec<String>) {
        let matched: Vec<(PendingDisposable, process::StartReservation)> = {
            let mut list = self.pending_disposable_cleanup.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut keep = Vec::new();
            let mut take = Vec::new();
            for item in list.drain(..) {
                if pred(&item.key) {
                    let close_res =
                        self.start_gate.reserve_close(StartScope::Isolated, Some(item.key.project_incarnation));
                    take.push((item, close_res));
                } else {
                    keep.push(item);
                }
            }
            *list = keep;
            take
        };
        let mut closed = 0;
        let mut errors = Vec::new();
        for (item, close_res) in matched {
            match close_and_confirm(item.session.as_ref(), DISPOSABLE_CLOSE_DEADLINE_MS) {
                Ok(()) => closed += 1,
                Err(detail) => {
                    errors.push(detail);
                    self.pending_disposable_cleanup
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(item);
                }
            }
            drop(close_res);
        }
        (closed, errors)
    }

    fn drain_pending_disposables_for_member(&self, member_id: i64, task_id: Option<i64>) -> usize {
        self.drain_pending_disposables_where(|k| {
            k.member_id == Some(member_id) && (task_id.is_none() || k.task_id == task_id)
        })
        .0
    }

    fn drain_pending_disposables_for_project_incarnation(&self, project_incarnation: u64) -> Result<(), String> {
        let (_, errors) = self.drain_pending_disposables_where(|k| k.project_incarnation == project_incarnation);
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    fn drain_pending_disposables_for_key(&self, key: &SessionOwnerKey) -> Result<(), String> {
        let (_, errors) = self.drain_pending_disposables_where(|k| k == key);
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    fn reap_idle_sessions(&self) -> usize {
        let timeout = *self.idle_timeout.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        let expired: Vec<(SessionOwnerKey, Arc<DisposableSlot>, process::StartReservation)> = {
            let mut map = self.disposable_sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let keys: Vec<SessionOwnerKey> = map
                .iter()
                .filter(|(_, slot)| {
                    let last = *slot.last_used.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    now.saturating_duration_since(last) >= timeout
                })
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter()
                .filter_map(|k| {
                    map.remove(&k).map(|slot| {
                        let close_res =
                            self.start_gate.reserve_close(StartScope::Isolated, Some(k.project_incarnation));
                        (k, slot, close_res)
                    })
                })
                .collect()
        };
        let count = expired.len();
        for (key, slot, close_res) in expired {
            if close_and_confirm(slot.session.as_ref(), DISPOSABLE_CLOSE_DEADLINE_MS).is_err() {
                self.retain_pending_disposable(key, Arc::clone(&slot.session));
            }
            drop(close_res);
        }
        count
    }

    fn reap_expired_awaiting_login(&self) -> usize {
        let timeout = *self.awaiting_login_timeout.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.auth.is_expired_unattached_awaiting_login(timeout) {
            return 0;
        }
        {
            let _auth_guard = self.auth_transition();
            if self.viewer_manager.has_active_viewer() {
                return 0;
            }
            if !self.auth.is_expired_unattached_awaiting_login(timeout) {
                return 0;
            }
            let now_ms = self.now_ms();
            self.start_gate.bump_host_auth();
            let (_, sessions) = self.auth.fence_and_detach_for_cleanup(Some(BrowserAuthState::Stopped), now_ms);
            let (unclosed, _) = close_all_and_partition(sessions, MANUAL_CLOSE_DEADLINE_MS);
            if !unclosed.is_empty() {
                self.auth.retain_pending_cleanup(unclosed, now_ms);
            }
            let _ = self.stop_host_viewer_and_display();
        }
        let _ = self.publish_auth_changed_current();
        1
    }

    fn next_reap_wait(&self) -> Option<Duration> {
        let now = Instant::now();
        let idle_timeout = *self.idle_timeout.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let disp_min = {
            let map = self.disposable_sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            map.values()
                .map(|slot| {
                    let last = *slot.last_used.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    idle_timeout.saturating_sub(now.saturating_duration_since(last))
                })
                .min()
        };
        let login_timeout = *self.awaiting_login_timeout.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let login_min = self.auth.next_awaiting_login_expiry(login_timeout, self.viewer_manager.has_active_viewer());
        let login_req_min = self.auth.next_login_request_expiry(self.now_ms());

        [disp_min, login_min, login_req_min].into_iter().flatten().min()
    }

    /// Tears down this host's manual sign-in browser, headless `Xvnc` display, and auth state
    /// when its owning client disconnects cleanly or unexpectedly.
    fn teardown_host_on_viewer_disconnect(&self) {
        {
            let _auth_guard = self.auth_transition();
            let now_ms = self.now_ms();
            self.start_gate.bump_host_auth();
            let (_, sessions) = self.auth.fence_and_detach_for_cleanup(Some(BrowserAuthState::Stopped), now_ms);
            let (unclosed, _) = close_all_and_partition(sessions, MANUAL_CLOSE_DEADLINE_MS);
            if !unclosed.is_empty() {
                self.auth.retain_pending_cleanup(unclosed, now_ms);
            }
            let _ = self.stop_host_viewer_and_display();
        }
        let _ = self.publish_auth_changed_current();
    }
}

struct ReaperState {
    shutdown: bool,
    wake_seq: u64,
}

struct BackgroundReaper {
    signal: Arc<(Mutex<ReaperState>, Condvar)>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl BackgroundReaper {
    fn new() -> Self {
        Self {
            signal: Arc::new((Mutex::new(ReaperState { shutdown: false, wake_seq: 0 }), Condvar::new())),
            thread: Mutex::new(None),
        }
    }

    fn ensure_started(&self, core: &Arc<BrowserCore>) {
        let mut handle_guard = self.thread.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if handle_guard.is_some() {
            self.notify();
            return;
        }
        {
            let mut st = self.signal.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            st.shutdown = false;
        }
        let weak: Weak<BrowserCore> = Arc::downgrade(core);
        let signal = Arc::clone(&self.signal);
        if let Ok(handle) = std::thread::Builder::new().name("cf-browser-reaper".to_owned()).spawn(move || {
            reaper_loop(weak, signal);
        }) {
            *handle_guard = Some(handle);
        }
    }

    fn notify(&self) {
        let (lock, cvar) = &*self.signal;
        let mut st = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        st.wake_seq = st.wake_seq.saturating_add(1);
        cvar.notify_all();
    }

    fn stop(&self) {
        {
            let (lock, cvar) = &*self.signal;
            let mut st = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            st.shutdown = true;
            st.wake_seq = st.wake_seq.saturating_add(1);
            cvar.notify_all();
        }
        if let Some(handle) = self.thread.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
            let _ = handle.join();
        }
    }
}

fn reaper_loop(weak: Weak<BrowserCore>, signal: Arc<(Mutex<ReaperState>, Condvar)>) {
    let (lock, cvar) = &*signal;
    loop {
        let seq_before = {
            let st = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.shutdown {
                return;
            }
            st.wake_seq
        };

        let Some(core) = weak.upgrade() else {
            return;
        };
        let _ = core.reap_idle_sessions();
        let _ = core.reap_expired_awaiting_login();
        let _ = core.reap_expired_login_requests();

        let wait =
            core.next_reap_wait().map_or(MAX_REAPER_SLEEP, |d| d.max(Duration::from_millis(5)).min(MAX_REAPER_SLEEP));
        drop(core);

        let st = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if st.shutdown {
            return;
        }
        if st.wake_seq != seq_before {
            continue;
        }
        let (st_after, _) = cvar.wait_timeout(st, wait).unwrap_or_else(std::sync::PoisonError::into_inner);
        if st_after.shutdown {
            return;
        }
    }
}

/// Host-scoped coordinator for isolated browser sessions, authenticated CF4-managed persistent
/// browser handover, Layer 3 host-private diagnostics, and owner-scoped headless interactive
/// remote viewer streaming (`BCU-08`).
///
/// One `Arc<BrowserService>` is shared between [`crate::server::HostServer`] and [`BoardRuntime`]
/// so owner auth/viewer controls and agent `BrowserRun`/`BrowserDiagnose` calls observe the exact
/// same live session registry.
pub struct BrowserService {
    core: Arc<BrowserCore>,
    reaper: BackgroundReaper,
}

/// Owned by the adapter task through cleanup, independent of caller cancellation.
pub(crate) struct DesktopWorker {
    core: Arc<BrowserCore>,
    interlock: Option<SignInInterlock>,
}

impl Drop for DesktopWorker {
    fn drop(&mut self) {
        // Release before waking the waiting same-host sign-in handler.
        self.interlock.take();
        let mut count = self.core.desktop_workers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *count -= 1;
        if *count == 0 {
            self.core.desktop_drained.notify_all();
        }
    }
}

impl Default for BrowserService {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for BrowserService {
    fn drop(&mut self) {
        self.reaper.stop();
    }
}

impl BrowserService {
    /// Creates a `BrowserService` backed by the default host-private [`PlaywrightLibraryEngine`].
    pub fn new() -> Self {
        Self::with_engine(Arc::new(PlaywrightLibraryEngine::new()))
    }

    /// Creates a `BrowserService` backed by a custom/swappable [`BrowserEngine`].
    pub fn with_engine(engine: Arc<dyn BrowserEngine>) -> Self {
        let (auth_events, _) = broadcast::channel(64);
        Self {
            core: Arc::new(BrowserCore {
                engine,
                clock: Mutex::new(Arc::new(SystemClock)),
                host_env: Mutex::new(None),
                host_os: Mutex::new(None),
                host_label: Mutex::new(None),
                browser_root_override: Mutex::new(None),
                idle_timeout: Mutex::new(DEFAULT_DISPOSABLE_IDLE_TIMEOUT),
                awaiting_login_timeout: Mutex::new(DEFAULT_AWAITING_LOGIN_TIMEOUT),
                login_request_ttl: Mutex::new(DEFAULT_LOGIN_REQUEST_TTL),
                viewers: Mutex::new(HashMap::new()),
                viewer_manager: ViewerManager::new(),
                auth: AuthRegistry::default(),
                auth_events,
                login_notifier: Mutex::new(None),
                auth_op_lock: Mutex::new(None),
                #[cfg(test)]
                test_session: tempfile::tempdir().unwrap(),
                desktop_interrupt: broadcast::channel(1).0,
                desktop_workers: Mutex::new(0),
                desktop_drained: Condvar::new(),
                auth_publish_lock: Mutex::new(()),
                disposable_sessions: Mutex::new(HashMap::new()),
                pending_disposable_cleanup: Mutex::new(Vec::new()),
                diagnostics: ActiveDiagnosticRegistry::default(),
                start_gate: Arc::new(StartGate::default()),
                #[cfg(all(test, unix))]
                observed_disconnects: Mutex::new(Vec::new()),
                #[cfg(all(test, unix))]
                last_viewer_owner: Mutex::new(None),
            }),
            reaper: BackgroundReaper::new(),
        }
    }

    /// Configures an injectable [`Clock`] (useful for deterministic TTL/expiry tests).
    pub fn with_clock(self, clock: Arc<dyn Clock>) -> Self {
        *self.core.clock.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = clock;
        self.reaper.notify();
        self
    }

    /// Configures the TTL after which unresolved agent login requests expire automatically.
    pub fn with_login_request_ttl(self, ttl: Duration) -> Self {
        *self.core.login_request_ttl.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = ttl;
        self.reaper.notify();
        self
    }

    /// Configures an explicit host OS name (`"macos"`, `"linux"`, `"windows"`) for deterministic tests.
    pub fn with_host_os(self, os: impl Into<String>) -> Self {
        *self.core.host_os.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(os.into());
        self
    }

    /// Configures an explicit host label surfaced in pending login requests.
    pub fn with_host_label(self, label: impl Into<String>) -> Self {
        *self.core.host_label.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(label.into());
        self
    }

    pub(crate) fn desktop_allowed(&self) -> bool {
        let Ok(_transition) = self.core.auth_op_lock.try_lock() else { return false };
        self.core.auth.permits_desktop() && self.core.session_lock().sign_in_clear()
    }

    pub(crate) fn try_desktop_worker(&self) -> Option<(DesktopWorker, broadcast::Receiver<()>)> {
        let _transition = self.core.auth_op_lock.try_lock().ok()?;
        if !self.core.auth.permits_desktop() {
            return None;
        }
        let interlock = self.core.try_sign_in_interlock()?;
        *self.core.desktop_workers.try_lock().ok()? += 1;
        let worker = DesktopWorker { core: Arc::clone(&self.core), interlock: Some(interlock) };
        Some((worker, self.core.desktop_interrupt.subscribe()))
    }

    // Only the blocking browser handler waits. Holding auth_op_lock prevents
    // new admissions. A worker retiring during sign-in never needs that lock.
    fn interrupt_desktop_before_login(&self, transition: &mut AuthTransition<'_>) -> bool {
        let _ = self.core.desktop_interrupt.send(());
        let Ok(count) = self.core.desktop_workers.lock() else { return false };
        if !self
            .core
            .desktop_drained
            .wait_timeout_while(count, START_DRAIN_WAIT, |n| *n != 0)
            .is_ok_and(|(count, _)| *count == 0)
        {
            return false;
        }
        // A worker in a different CF4 home cannot be interrupted through
        // this BrowserCore. Refuse before launch until its OS guard clears.
        if transition.sign_in.is_none() {
            *transition.sign_in = self.core.try_sign_in_interlock();
        }
        transition.sign_in.is_some()
    }

    /// Subscribes to Person-only host-wide [`BrowserAuthSessionView`] updates (`HostEvent::BrowserAuthChanged`).
    pub fn subscribe_auth(&self) -> broadcast::Receiver<BrowserAuthSessionView> {
        self.core.auth_events.subscribe()
    }

    /// Returns the host's current [`BrowserAuthSessionView`] snapshot (also used for broadcast lag recovery).
    pub fn current_auth_status(&self) -> BrowserAuthSessionView {
        self.core.current_auth_status()
    }

    /// Reaps any expired pending login requests, broadcasting `BrowserAuthChanged` and notifying
    /// waiting requesters via board notes. Returns the count of expired requests removed.
    pub fn reap_expired_login_requests(&self) -> usize {
        self.core.reap_expired_login_requests()
    }

    /// Registers a weak board callback invoked off-lock whenever pending login requests complete,
    /// are dismissed, expire, or are cleared (`m-5611`).
    pub(crate) fn set_login_notifier(&self, cb: LoginNotifyCallback) {
        *self.core.login_notifier.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cb);
    }

    /// Seeds host OS and hostname from [`HostIdentity`] without overwriting explicit test overrides.
    pub(crate) fn seed_host_identity(&self, os: &str, hostname: &str) {
        {
            let mut guard = self.core.host_os.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.is_none() && !os.trim().is_empty() {
                *guard = Some(os.trim().to_owned());
            }
        }
        {
            let mut guard = self.core.host_label.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.is_none() && !hostname.trim().is_empty() {
                *guard = Some(hostname.trim().to_owned());
            }
        }
    }

    /// Removes pending login requesters belonging to `project_id` without sending wake notes
    /// (called on `ProjectClose`, `ProjectRemove`, and `ProjectArchive`), cleanly tearing down any
    /// abandoned auto-opened manual browser when the last requester for its origin is removed, and
    /// publishing a fresh `BrowserAuthChanged` snapshot if anything changed.
    pub(crate) fn remove_login_requesters_for_project(&self, project_id: i64) {
        let (changed, removed_origins) =
            self.core.auth.remove_login_requesters_where(self.core.now_ms(), |r| r.project_id == project_id);
        let closed_manual = self.core.cleanup_abandoned_login_manual_sessions(&removed_origins);
        if changed || closed_manual {
            let _ = self.core.publish_auth_changed_current();
        }
    }

    /// Removes pending login requesters belonging to `(project_id, task_id)` without sending wake
    /// notes (called on `TaskCancel`, `TaskAccept`, and `TaskDelete`), cleanly tearing down any
    /// abandoned auto-opened manual browser when the last requester for its origin is removed, and
    /// publishing a fresh `BrowserAuthChanged` snapshot if anything changed.
    pub(crate) fn remove_login_requesters_for_task(&self, project_id: i64, task_id: i64) {
        let (changed, removed_origins) = self.core.auth.remove_login_requesters_where(self.core.now_ms(), |r| {
            r.project_id == project_id && r.task_id == Some(task_id)
        });
        let closed_manual = self.core.cleanup_abandoned_login_manual_sessions(&removed_origins);
        if changed || closed_manual {
            let _ = self.core.publish_auth_changed_current();
        }
    }

    /// Configures an explicit host [`Env`] snapshot (useful in deterministic offline tests).
    pub fn with_env(self, env: Env) -> Self {
        *self.core.host_env.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(env);
        self
    }

    /// Configures an explicit managed browser root directory (useful in deterministic offline tests).
    pub fn with_browser_root(self, root: PathBuf) -> Self {
        *self.core.browser_root_override.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(root);
        self
    }

    /// Configures the idle expiration timeout for disposable browser sessions.
    pub fn with_idle_timeout(self, timeout: Duration) -> Self {
        *self.core.idle_timeout.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = timeout;
        self.reaper.notify();
        self
    }

    /// Configures the expiry watchdog timeout for unattached headless `AwaitingLogin` sessions
    /// (`Xvnc` + `ManualOnly`) when a client disconnects before calling `BrowserViewerStart`.
    pub fn with_awaiting_login_timeout(self, timeout: Duration) -> Self {
        *self.core.awaiting_login_timeout.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = timeout;
        self.reaper.notify();
        self
    }

    pub fn engine(&self) -> &dyn BrowserEngine {
        self.core.engine.as_ref()
    }

    /// Runs a zero-cost local engine probe strictly within `env`.
    pub fn probe_in_env(&self, env: &Env) -> BrowserEngineProbe {
        self.core.engine.probe_in_env(env)
    }

    /// Runs a disposable engine self-test strictly within `env` (for `Verify` `Working` promotion).
    pub fn self_test_in_env(&self, env: &Env) -> BrowserEngineProbe {
        self.core.engine.self_test_in_env(env)
    }

    /// Returns a non-secret fingerprint of the resolved browser runtime in `env`.
    pub fn runtime_fingerprint_in_env(&self, env: &Env) -> String {
        let effective = self.env_with_browser_root(env);
        self.core.engine.runtime_fingerprint_in_env(&effective)
    }

    /// Reports structured host-private browser runtime, provisioning readiness, and persistent
    /// browser distribution status strictly within `env` (`m-5361`).
    pub fn runtime_status_in_env(&self, env: &Env, disposable_verified: bool) -> BrowserRuntimeStatusView {
        let effective = self.env_with_browser_root(env);
        self.core.engine.runtime_status_in_env(&effective, disposable_verified)
    }

    /// Acquires the exclusive provisioning lock on the active browser engine so callers (e.g.
    /// `capabilities.rs`) can keep provisioning serialized continuously until after cache
    /// publication or invalidation.
    pub fn acquire_provision_lock(&self) -> Result<ProvisionLockGuard, BrowserProvisionError> {
        self.core.engine.acquire_provision_lock()
    }

    /// Provisions ConsensFlow's pinned host-private browser runtime and revision-matched Chrome
    /// for Testing binary strictly within `env` while the caller holds `guard`, returning the
    /// verified disposable self-test probe (`m-5361`).
    pub fn provision_in_env_locked(
        &self,
        env: &Env,
        guard: &ProvisionLockGuard,
    ) -> Result<BrowserEngineProbe, BrowserProvisionError> {
        let effective = self.env_with_browser_root(env);
        self.core.engine.provision_in_env_locked(&effective, guard)
    }

    /// Reports settled post-provision browser runtime status strictly within `env` for the holder
    /// of `_guard` without releasing the provisioning lock early.
    pub fn runtime_status_after_provision(
        &self,
        env: &Env,
        disposable_verified: bool,
        guard: &ProvisionLockGuard,
    ) -> BrowserRuntimeStatusView {
        let effective = self.env_with_browser_root(env);
        self.core.engine.runtime_status_after_provision(&effective, disposable_verified, guard)
    }

    /// Provisions ConsensFlow's pinned host-private browser runtime and revision-matched Chrome
    /// for Testing binary strictly within `env`, returning the verified disposable self-test probe
    /// (`m-5361`).
    pub fn provision_in_env(&self, env: &Env) -> Result<BrowserEngineProbe, BrowserProvisionError> {
        let guard = self.acquire_provision_lock()?;
        self.provision_in_env_locked(env, &guard)
    }

    fn env_with_browser_root(&self, env: &Env) -> Env {
        self.core.env_with_browser_root(env)
    }

    fn persistent_runtime_ready(&self, env: &Env) -> Result<(), String> {
        let effective = self.env_with_browser_root(env);
        self.core.engine.persistent_runtime_ready_in_env(&effective)
    }

    fn auth_status_view(
        &self,
        browser_root: &Path,
        env: &Env,
        viewer_avail: bool,
        viewer_active: bool,
    ) -> BrowserAuthSessionView {
        self.core.auth_status_view(browser_root, env, viewer_avail, viewer_active)
    }

    fn publish_auth_changed(&self, browser_root: &Path, env: &Env, viewer_avail: bool) -> BrowserAuthSessionView {
        self.core.publish_auth_changed(browser_root, env, viewer_avail)
    }

    pub(crate) fn seed_host_env(&self, env: &Env) {
        let mut guard = self.core.host_env.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_none() {
            *guard = Some(env.clone());
        }
    }

    /// Authorizes a caller against its launched effective `BrowserUse` integration:
    /// - Counsel is always read-only -> `Err(BoardError::NotAllowed(...))`.
    /// - Any other `Caller::Member` MUST have launched with `Some(HarnessEffectiveIntegration::ConsensFlow)`;
    ///   otherwise returns `Err(BoardError::Refused(...))`.
    /// - `Caller::Person` is allowed directly.
    pub(crate) fn authorize_member_effective_browser(
        caller: &Caller,
        effective_browser: Option<HarnessEffectiveIntegration>,
    ) -> Result<(), BoardError> {
        if matches!(caller, Caller::Member(member) if member.role.is_counsel()) {
            return Err(BoardError::NotAllowed("Counsel is read-only and cannot invoke browser tools".to_owned()));
        }
        if matches!(caller, Caller::Member(_)) && effective_browser != Some(HarnessEffectiveIntegration::ConsensFlow) {
            return Err(BoardError::Refused(
                "Browser Use is not enabled under ConsensFlow for this terminal's launch; switch Browser Use to ConsensFlow in host Settings and relaunch."
                    .to_owned(),
            ));
        }
        Ok(())
    }

    fn effective_env(&self) -> Env {
        self.core.effective_env()
    }

    fn browser_root_in(&self, env: &Env) -> PathBuf {
        self.core.browser_root_in(env)
    }

    /// Classifies a browser [`BoardCall`] into its [`StartScope`] so `Isolated` disposable runs
    /// and non-blocking `RequestLogin` calls stay independent of host `AwaitingLogin` while
    /// `Authenticated` runs and diagnostics fence and drain cleanly with host auth transitions.
    pub(crate) fn start_scope_for_call(call: &BoardCall) -> StartScope {
        match call {
            BoardCall::BrowserRun { action: BrowserAction::RequestLogin { .. }, .. }
            | BoardCall::BrowserRun { target: BrowserTarget::Isolated, .. } => StartScope::Isolated,
            BoardCall::BrowserRun { target: BrowserTarget::Authenticated, .. } | BoardCall::BrowserDiagnose { .. } => {
                StartScope::HostAuth
            }
            _ => StartScope::Isolated,
        }
    }

    /// Acquires a pre-start [`process::StartReservation`] BEFORE live-run validation and
    /// `engine.probe_in_env` so a concurrent `Stop` / `ProjectRemove` / `BrowserAuthOpen` always
    /// fences in-flight browser calls cleanly (`T-1639` #3).
    pub(crate) fn reserve_start(
        &self,
        scope: StartScope,
        project_incarnation: Option<u64>,
        member_id: Option<i64>,
        task_id: Option<i64>,
    ) -> process::StartReservation {
        self.core.start_gate.reserve(scope, project_incarnation, member_id, task_id)
    }

    /// Stops and drains ONLY active disposable, controlled, and diagnostic sessions owned by a
    /// removed project incarnation (`project_incarnation`), fencing any in-flight starts for that
    /// incarnation.
    ///
    /// Preserves `<browser_root>/host-profile` on disk, never interrupts another project's
    /// legitimate active `ControlledPersistent` holder, and never interrupts an owner's active
    /// `AwaitingLogin` manual browser or remote viewer (`m-5229`).
    pub(crate) fn invalidate_project_incarnation(&self, project_incarnation: u64) {
        self.core.start_gate.bump_project_incarnation(project_incarnation);
        self.sweep_project_incarnation_sessions(project_incarnation);
        let _ = self.core.start_gate.wait_project_incarnation_drained(project_incarnation, START_DRAIN_WAIT);
        // Re-sweep after in-flight starts for this incarnation finish draining so late-published
        // handles are never missed.
        self.sweep_project_incarnation_sessions(project_incarnation);
    }

    fn sweep_project_incarnation_sessions(&self, project_incarnation: u64) {
        let _ = self.core.drain_pending_disposables_for_project_incarnation(project_incarnation);

        let disp: Vec<(SessionOwnerKey, Arc<DisposableSlot>, process::StartReservation)> = {
            let mut map = self.core.disposable_sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let keys: Vec<SessionOwnerKey> =
                map.keys().filter(|k| k.project_incarnation == project_incarnation).cloned().collect();
            keys.into_iter()
                .filter_map(|k| {
                    map.remove(&k).map(|slot| {
                        let close_res =
                            self.core.start_gate.reserve_close(StartScope::Isolated, Some(project_incarnation));
                        (k, slot, close_res)
                    })
                })
                .collect()
        };
        for (owner_key, slot, close_res) in disp {
            if close_and_confirm(slot.session.as_ref(), DISPOSABLE_CLOSE_DEADLINE_MS).is_err() {
                self.core.retain_pending_disposable(owner_key, Arc::clone(&slot.session));
            }
            drop(close_res);
        }

        let mut auth_changed = false;
        if let Some((slot, close_res, close_guard)) =
            self.core.auth.detach_controlled_for_project_incarnation(project_incarnation, &self.core.start_gate)
        {
            if close_and_confirm(slot.session.as_ref(), CONTROLLED_CLOSE_DEADLINE_MS).is_err() {
                self.core.auth.retain_pending_cleanup(vec![Arc::clone(&slot.session)], self.core.now_ms());
                auth_changed = true;
            }
            drop(close_guard);
            drop(close_res);
        }

        let (removed_any, removed_origins) = self
            .core
            .auth
            .remove_login_requesters_where(self.core.now_ms(), |r| r.project_incarnation == project_incarnation);
        let closed_manual = self.core.cleanup_abandoned_login_manual_sessions(&removed_origins);
        if removed_any || closed_manual {
            auth_changed = true;
        }
        if auth_changed {
            let _ = self.core.publish_auth_changed_current();
        }

        let (_, diag_pending) = self.core.diagnostics.stop_project_incarnation(
            project_incarnation,
            DIAG_CLOSE_DEADLINE_MS,
            &self.core.start_gate,
        );
        if let Some(detail) = diag_pending {
            tracing::warn!(project_incarnation, %detail, "diagnostic teardown still pending while removing project");
        }
    }

    /// Reaps any disposable browser sessions that have exceeded the configured idle timeout.
    pub fn reap_idle_sessions(&self) -> usize {
        self.core.reap_idle_sessions()
    }

    /// Stops and verifies teardown of any active browser sessions owned by `(member_id, task_id)`
    /// (preserving `<browser_root>/host-profile` on disk). Returns the count of stopped sessions.
    pub fn stop_member_sessions(&self, member_id: i64, task_id: Option<i64>) -> usize {
        self.core.start_gate.bump_member(member_id, task_id);
        let mut stopped = self.sweep_member_sessions(member_id, task_id);
        let _ = self.core.start_gate.wait_member_drained(member_id, START_DRAIN_WAIT);
        // Re-sweep after in-flight starts finish draining so late-published handles are never missed.
        stopped += self.sweep_member_sessions(member_id, task_id);
        stopped
    }

    fn sweep_member_sessions(&self, member_id: i64, task_id: Option<i64>) -> usize {
        let mut stopped = self.core.drain_pending_disposables_for_member(member_id, task_id);

        let disp: Vec<(SessionOwnerKey, Arc<DisposableSlot>, process::StartReservation)> = {
            let mut map = self.core.disposable_sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let keys: Vec<SessionOwnerKey> = map
                .keys()
                .filter(|k| k.member_id == Some(member_id) && (task_id.is_none() || k.task_id == task_id))
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|k| {
                    map.remove(&k).map(|slot| {
                        let close_res =
                            self.core.start_gate.reserve_close(StartScope::Isolated, Some(k.project_incarnation));
                        (k, slot, close_res)
                    })
                })
                .collect()
        };
        for (key, slot, close_res) in disp {
            if close_and_confirm(slot.session.as_ref(), DISPOSABLE_CLOSE_DEADLINE_MS).is_err() {
                self.core.retain_pending_disposable(key, Arc::clone(&slot.session));
            }
            drop(close_res);
            stopped += 1;
        }

        let mut auth_changed = false;
        if let Some((slot, close_res, close_guard)) =
            self.core.auth.detach_controlled_for_member(member_id, task_id, &self.core.start_gate)
        {
            if close_and_confirm(slot.session.as_ref(), CONTROLLED_CLOSE_DEADLINE_MS).is_err() {
                self.core.auth.retain_pending_cleanup(vec![Arc::clone(&slot.session)], self.core.now_ms());
                auth_changed = true;
            }
            drop(close_guard);
            drop(close_res);
            stopped += 1;
        }

        let (removed_any, removed_origins) = self.core.auth.remove_login_requesters_where(self.core.now_ms(), |r| {
            r.member_id == Some(member_id) && (task_id.is_none() || r.task_id == task_id)
        });
        let closed_manual = self.core.cleanup_abandoned_login_manual_sessions(&removed_origins);
        if removed_any || closed_manual {
            auth_changed = true;
        }
        if auth_changed {
            let _ = self.core.publish_auth_changed_current();
        }

        stopped += self.core.diagnostics.stop_member(member_id, task_id, DIAG_CLOSE_DEADLINE_MS, &self.core.start_gate);
        stopped
    }

    /// Stops and verifies teardown of all active browser sessions, manual auth windows, diagnostic
    /// children, and interactive remote viewers (called during host shutdown).
    pub fn stop_all_sessions(&self) -> usize {
        self.reaper.stop();
        self.core.start_gate.bump_all();
        let mut stopped = self.sweep_all_sessions();
        let _ = self.core.start_gate.wait_all_drained(START_DRAIN_WAIT);
        stopped += self.sweep_all_sessions();
        stopped
    }

    fn sweep_all_sessions(&self) -> usize {
        let mut stopped = 0;

        let disp: Vec<Arc<DisposableSlot>> = {
            let mut map = self.core.disposable_sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            map.drain().map(|(_, v)| v).collect()
        };
        for slot in disp {
            let _ = slot.session.close(DISPOSABLE_CLOSE_DEADLINE_MS);
            stopped += 1;
        }

        let pending_disp: Vec<PendingDisposable> = {
            let mut list =
                self.core.pending_disposable_cleanup.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *list)
        };
        for item in pending_disp {
            let _ = item.session.close(DISPOSABLE_CLOSE_DEADLINE_MS);
            stopped += 1;
        }

        {
            let _transition = self.core.auth_transition();
            let sessions = self.core.auth.detach_all();
            stopped += sessions.len();
            let (unclosed, _) = close_all_and_partition(sessions, MANUAL_CLOSE_DEADLINE_MS);
            self.core.auth.retain_pending_cleanup(unclosed, self.core.now_ms());
        }

        stopped += self.core.diagnostics.stop_all(DIAG_CLOSE_DEADLINE_MS, &self.core.start_gate);
        stopped += self.core.viewer_manager.stop_all();
        let extra_viewers = {
            let mut viewers = self.core.viewers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let n = viewers.len();
            viewers.clear();
            n
        };
        if stopped == 0 {
            stopped += extra_viewers;
        }
        stopped
    }

    /// Reaps confirmed stale owned browser/viewer processes recorded in `data_dir` from an earlier
    /// crashed host run using PID + start-identity verification (never kills unrelated processes).
    pub fn reconcile_orphans(&self, data_dir: &Path) -> usize {
        let _transition = self.core.auth_transition();
        let mut interlock = self.core.session_lock().try_sign_in_interlock();
        process::reconcile_with_sign_in(data_dir, interlock.as_mut())
    }

    /// Registers an owner-scoped viewer session so frames stream strictly to `owner.event_tx` and
    /// clean up automatically when `owner.conn_id` disconnects.
    pub fn register_viewer(&self, viewer_id: String, owner: ViewerOwner) {
        self.core.viewers.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(viewer_id, owner);
    }

    /// Unregisters one viewer session by ID. Returns `true` if it was active.
    pub fn unregister_viewer(&self, viewer_id: &str) -> bool {
        self.core.viewers.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(viewer_id).is_some()
    }

    /// Sends one viewer event (e.g. `HostEvent::BrowserViewerFrame`) strictly to the client
    /// connection that owns `viewer_id` without blocking on slow receivers.
    pub fn send_viewer_frame(&self, viewer_id: &str, event: HostEvent) -> bool {
        let tx = {
            let guard = self.core.viewers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.get(viewer_id).map(|owner| owner.event_tx.clone())
        };
        tx.is_some_and(|sender| sender.try_send(event).is_ok())
    }

    /// Returns the number of active viewer sessions currently owned by `conn_id`.
    pub fn active_viewer_count(&self, conn_id: u64) -> usize {
        self.core
            .viewers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter(|owner| owner.conn_id == conn_id)
            .count()
    }

    /// Invoked by `server.rs` in the client disconnect cleanup path (right beside pane detach
    /// cleanup) so any interactive viewer owned by `conn_id` AND its bound headless `Xvnc` display
    /// + manual browser session tear down promptly when the owning window/SSH session drops.
    pub fn on_client_disconnect(&self, conn_id: u64) -> Vec<String> {
        #[cfg(all(test, unix))]
        {
            self.core.observed_disconnects.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(conn_id);
        }
        let (stopped_rfb, stopped_viewer) = self.core.viewer_manager.stop_for_conn(conn_id);
        let mut viewers = self.core.viewers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut removed: Vec<String> =
            viewers.iter().filter(|(_, owner)| owner.conn_id == conn_id).map(|(id, _)| id.clone()).collect();
        for id in &removed {
            viewers.remove(id);
        }
        for id in stopped_rfb {
            viewers.remove(&id);
            if !removed.contains(&id) {
                removed.push(id);
            }
        }
        drop(viewers);

        // Also tear down this host's `AwaitingLogin` manual browser / headless `Xvnc` display if
        // `owner_conn_id == Some(conn_id)` even if `BrowserViewerStart` was never called.
        if stopped_viewer || self.core.auth.is_awaiting_login_owned_by_conn(conn_id) {
            self.core.teardown_host_on_viewer_disconnect();
        }
        removed
    }

    #[cfg(all(test, unix))]
    pub(crate) fn observed_disconnects(&self) -> Vec<u64> {
        self.core.observed_disconnects.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    #[cfg(all(test, unix))]
    pub(crate) fn last_viewer_owner(&self) -> Option<ViewerOwner> {
        self.core.last_viewer_owner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// Stops and verifies teardown of all active manual, controlled, pending-cleanup, viewer/Xvnc,
    /// and host diagnostic sessions, waits for all in-flight `HostAuth` `StartGate` starts and
    /// closes to drain, and RE-SWEEPS registries + pending cleanup queues before confirming
    /// completion. Leaves independent `BrowserTarget::Isolated` sessions untouched. Always revokes
    /// any active viewer & headless display BEFORE returning on error and retains any unclosed
    /// handles on `CleanupPending`.
    fn drain_host_auth_with_retention(
        &self,
        next_state: Option<BrowserAuthState>,
        close_deadline_ms: u64,
    ) -> Result<u64, String> {
        let now_ms = self.core.now_ms();
        self.core.start_gate.bump_host_auth();
        let (_, sessions) = self.core.auth.fence_and_detach_for_cleanup(next_state, now_ms);
        let (unclosed, mut errors) = close_all_and_partition(sessions, close_deadline_ms);
        if !unclosed.is_empty() {
            self.core.auth.retain_pending_cleanup(unclosed, self.core.now_ms());
        }
        // Always revoke/stop any prior active viewer & headless Xvnc display as part of draining
        // so failed reopens / drains can NEVER leave an orphaned display behind.
        if let Some(detail) = self.core.stop_host_viewer_and_display() {
            errors.push(detail);
        }
        let (_, diag_pending) = self.core.diagnostics.stop_host_diagnostics(DIAG_CLOSE_DEADLINE_MS);
        if let Some(detail) = diag_pending {
            errors.push(detail);
        }

        if !self.core.start_gate.wait_host_auth_drained(START_DRAIN_WAIT) {
            errors.push("an in-flight browser session start did not drain within deadline".to_owned());
        }

        // Post-drain re-sweep: catch ANY late-draining diagnostic/controlled/manual/viewer session
        // that published into `diagnostics` or `pending_cleanup` right before dropping its reservation.
        let (generation, late_sessions) = self.core.auth.fence_and_detach_for_cleanup(next_state, self.core.now_ms());
        if !late_sessions.is_empty() {
            let (late_unclosed, late_errors) = close_all_and_partition(late_sessions, close_deadline_ms);
            if !late_unclosed.is_empty() {
                self.core.auth.retain_pending_cleanup(late_unclosed, self.core.now_ms());
            }
            errors.extend(late_errors);
        }
        if let Some(detail) = self.core.stop_host_viewer_and_display() {
            errors.push(detail);
        }
        let (_, post_diag_pending) = self.core.diagnostics.stop_host_diagnostics(DIAG_CLOSE_DEADLINE_MS);
        if let Some(detail) = post_diag_pending {
            errors.push(detail);
        }

        if self.core.auth.has_pending_cleanup() {
            errors.push("browser cleanup is still pending on this host".to_owned());
        }
        if self.core.diagnostics.has_active() {
            errors.push("diagnostic child cleanup is still pending on this host".to_owned());
        }
        if self.core.viewer_manager.has_pending_cleanup() {
            errors.push("remote viewer display cleanup is still pending on this host".to_owned());
        }

        if !errors.is_empty() {
            self.core.auth.set_state(BrowserAuthState::Stopped, self.core.now_ms());
            return Err(errors.join("; "));
        }
        Ok(generation)
    }

    fn abort_manual_resume(
        &self,
        browser_root: &Path,
        gen: u64,
        storage_failed: bool,
        interrupted_detail: Option<&str>,
    ) -> HostResponse {
        let now_ms = self.core.now_ms();
        // NEVER force-kill on Resume (`T-1961` Blocker #2): detach the manual session and retain
        // it in `pending_cleanup` whenever its root or helper process tree is still running (or
        // cannot be confirmed empty), so explicit `Stop`/`Clear` or shutdown cleans it up without
        // `Resume` ever escalating to `SIGKILL` / `TerminateProcess`.
        if let Some(detached) = self.core.auth.detach_manual_if_current(gen) {
            if detached.is_running() {
                self.core.auth.retain_pending_cleanup(vec![detached], now_ms);
            }
        }
        let _ = self.core.stop_host_viewer_and_display();
        self.core.auth.mark_handover_interrupted(browser_root, now_ms);
        self.core.auth.set_state(BrowserAuthState::Stopped, now_ms);
        if storage_failed {
            return HostResponse::Error {
                code: "browser-storage-unavailable".to_owned(),
                message: "OS credential storage failed while running the CF4 sign-in browser, so logins could not be persisted; verify your desktop keychain or keyring is unlocked and sign in again".to_owned(),
            };
        }
        let detail = interrupted_detail.map(sanitize_error_message).unwrap_or_default();
        HostResponse::Error {
            code: "browser-handover-interrupted".to_owned(),
            message: format!(
                "the manual browser did not exit cleanly; reopen the CF4 browser and close it normally before resuming ({detail})"
            ),
        }
    }

    /// Launches a standalone `ManualOnly` CF4 browser strictly under `self.core.auth_op_lock`,
    /// shared by both explicit `BrowserAuthOpen` (`Show browser` / Settings) and automatic opening
    /// on `BrowserAction::RequestLogin` (`m-6131`).
    #[allow(clippy::too_many_arguments)]
    fn launch_manual_browser_locked(
        &self,
        transition: &mut AuthTransition<'_>,
        browser_root: &Path,
        env: &Env,
        host_os: &str,
        validated_url: Option<String>,
        handover_target: ActiveManualHandover,
        owner_conn_id: Option<u64>,
        expected_login: Option<&auth::ExpectedLoginRequest>,
    ) -> Result<(), (String, String, bool)> {
        // Every launch, including an agent's automatic request, must exclude desktop workers
        // before changing the current browser session or reserving a new process.
        if !self.interrupt_desktop_before_login(transition) {
            return Err((
                "browser-cleanup-pending".to_owned(),
                "Desktop work is still stopping. Retry sign-in after cleanup.".to_owned(),
                false,
            ));
        }
        let headless = is_headless(host_os, env);
        // Step 1: Atomically fence & drain all active controlled/manual/pending sessions,
        // host diagnostics, and in-flight `HostAuth` starts FIRST, then re-sweep.
        let generation = self
            .drain_host_auth_with_retention(Some(BrowserAuthState::AwaitingLogin), MANUAL_CLOSE_DEADLINE_MS)
            .map_err(|detail| {
                (
                    "browser-cleanup-pending".to_owned(),
                    format!("failed to stop active browser/diagnostic processes before sign-in: {detail}"),
                    true,
                )
            })?;

        // Revalidate that the exact authorizing pending login request `(id, origin, url)` still
        // exists BEFORE touching disk, writing the interruption marker, or spawning (`T-1963` #4, `T-1965`).
        if let Some(expected) = expected_login {
            if !self.core.auth.has_pending_login(expected) {
                let next_state = match AuthRegistry::host_profile_exists_on_disk(browser_root) {
                    Ok(true) => BrowserAuthState::Stopped,
                    _ => BrowserAuthState::Idle,
                };
                let _ = self.core.stop_host_viewer_and_display();
                self.core.auth.set_state(next_state, self.core.now_ms());
                return Err((
                    "login-request-cancelled".to_owned(),
                    "sign-in request was cancelled before browser launch".to_owned(),
                    true,
                ));
            }
        }

        // Step 2: Prepare host-owned single persistent profile directory (symlink-checked).
        let profile_dir = match ensure_host_profile_dir(browser_root) {
            Ok(dir) => dir,
            Err(msg) => {
                let _ = self.core.stop_host_viewer_and_display();
                self.core.auth.set_state(BrowserAuthState::Stopped, self.core.now_ms());
                return Err(("invalid-profile-path".to_owned(), msg, true));
            }
        };

        // Step 2b: Persist the handover-pending marker BEFORE launching `ManualOnly`, failing
        // closed if the marker cannot be written so disconnect, watchdog, manual `Stop`, or host
        // crash mid-login can NEVER later grant `Authenticated` without a positive `CleanZero` exit.
        let was_already_interrupted =
            match self.core.auth.mark_handover_pending_for_launch(browser_root, self.core.now_ms()) {
                Ok(was) => was,
                Err(msg) => {
                    let _ = self.core.stop_host_viewer_and_display();
                    self.core.auth.set_state(BrowserAuthState::Stopped, self.core.now_ms());
                    return Err(("invalid-profile-path".to_owned(), msg, true));
                }
            };

        // Step 3: On headless Linux, bind manual browser strictly to this host's private Xvnc
        // display (never silently redirect to laptop!).
        let is_headless_linux = host_os == "linux" && headless;
        let display_for_manual = if let Some(existing) = self.core.viewer_manager.active_display() {
            Some(existing)
        } else if is_headless_linux {
            match self.core.viewer_manager.ensure_display(
                DEFAULT_VIEWER_WIDTH,
                DEFAULT_VIEWER_HEIGHT,
                browser_root,
                env,
            ) {
                Ok((disp, _sock)) => Some(disp),
                Err((code, message)) => {
                    if !was_already_interrupted {
                        self.core.auth.clear_handover_interrupted(browser_root);
                    }
                    self.core.auth.set_state(BrowserAuthState::Idle, self.core.now_ms());
                    return Err((code, message, true));
                }
            }
        } else {
            None
        };

        // Step 4: Reserve StartGate (`HostAuth`, host-scoped) and launch standalone ManualOnly
        // browser (no driver, no debug pipe/port, no capture).
        let manual_reservation = self.core.start_gate.reserve(StartScope::HostAuth, None, None, None);
        let started = transition.reserve_manual().and_then(|session_key| {
            let launch = BrowserLaunchRequest {
                mode: BrowserLaunchMode::ManualOnly,
                session_key,
                profile_dir: Some(profile_dir),
                url: validated_url,
            };
            self.core.engine.start_in_env(launch, env, display_for_manual.as_deref())
        });
        let sess = match started {
            Ok(sess) => sess,
            Err(err) => {
                drop(manual_reservation);
                // Only a confirmed no-spawn may roll back. After an ambiguous spawn leave
                // both recovery markers intact.
                if !matches!(err, BrowserEngineError::Unavailable(_) | BrowserEngineError::Refused(_)) {
                    transition.sign_in.take();
                } else if !was_already_interrupted {
                    self.core.auth.clear_handover_interrupted(browser_root);
                }
                // ALWAYS tear down any prior active viewer & Xvnc display on failed reopen so
                // another connection can never inherit an orphaned display.
                let _ = self.core.stop_host_viewer_and_display();
                self.core.auth.set_state(BrowserAuthState::Stopped, self.core.now_ms());
                return Err(("browser-unavailable".to_owned(), sanitize_error_message(&err.to_string()), true));
            }
        };

        let manual_session: Arc<dyn OwnedBrowserSession> = Arc::from(sess);
        if !manual_reservation.is_valid() {
            if close_and_confirm(manual_session.as_ref(), MANUAL_CLOSE_DEADLINE_MS).is_err() {
                self.core.auth.retain_pending_cleanup(vec![manual_session], self.core.now_ms());
            }
            let _ = self.core.stop_host_viewer_and_display();
            drop(manual_reservation);
            return Err((
                "browser-cleanup-pending".to_owned(),
                "manual browser launch was cancelled by a concurrent stop".to_owned(),
                true,
            ));
        }
        if let Err(err) = self.core.auth.install_manual_session(
            generation,
            manual_session,
            is_headless_linux,
            owner_conn_id,
            handover_target,
            expected_login,
            self.core.now_ms(),
        ) {
            let (stale, request_gone) = match err {
                auth::InstallManualError::LoginRequestCancelled(s) => (s, true),
                auth::InstallManualError::Fenced(s) => (s, false),
            };
            let close_ok = close_and_confirm(stale.as_ref(), MANUAL_CLOSE_DEADLINE_MS).is_ok();
            if !close_ok {
                self.core.auth.retain_pending_cleanup(vec![stale], self.core.now_ms());
            }
            let _ = self.core.stop_host_viewer_and_display();
            drop(manual_reservation);
            if request_gone {
                // `engine.start_in_env` already spawned Chrome against `host-profile`, and
                // `close_and_confirm` only confirms termination (possibly forced), NEVER a
                // clean `CleanZero` exit. Preserve `.cf4-handover-interrupted` (`auth.rs:796-799`,
                // `T-1965`) so a subsequent `Resume` (even after restart) requires a fresh clean exit!
                if self.core.auth.current_state(browser_root) == BrowserAuthState::AwaitingLogin {
                    let next_state = match AuthRegistry::host_profile_exists_on_disk(browser_root) {
                        Ok(true) => BrowserAuthState::Stopped,
                        _ => BrowserAuthState::Idle,
                    };
                    self.core.auth.set_state(next_state, self.core.now_ms());
                }
                return Err((
                    "login-request-cancelled".to_owned(),
                    "sign-in request was cancelled during browser launch".to_owned(),
                    true,
                ));
            }
            return Err((
                "browser-cleanup-pending".to_owned(),
                "manual browser launch was superseded by a concurrent stop".to_owned(),
                true,
            ));
        }
        drop(manual_reservation);
        if is_headless_linux {
            // Start/wake the background watchdog so an unattached headless Xvnc + manual browser
            // never leaks if the owner disconnects before calling BrowserViewerStart.
            self.reaper.ensure_started(&self.core);
        }
        Ok(())
    }

    /// Handles owner-only host-level `HostRequest::BrowserAuth*`, `HostRequest::BrowserLogin*`,
    /// and `HostRequest::BrowserViewer*` requests delegated from `server.rs`. For
    /// `BrowserAuthOpen`, `BrowserLoginDismiss`, `BrowserViewerStart`, `BrowserViewerInput`, and
    /// `BrowserViewerStop`, `server.rs` supplies `viewer_owner = Some(ViewerOwner { conn_id,
    /// event_tx })` so owner-scoped binding and disconnect cleanup stay enforced.
    pub(crate) fn handle_host_request(
        &self,
        req: HostRequest,
        identity: &HostIdentity,
        env: &Env,
        viewer_owner: Option<ViewerOwner>,
    ) -> HostResponse {
        self.seed_host_env(env);
        self.seed_host_identity(&identity.os, &identity.hostname);
        let browser_root = self.browser_root_in(env);
        let viewer_avail = interactive_viewer_available(&identity.os, env);

        match req {
            HostRequest::BrowserAuthStatus => {
                let _ = self.core.reap_expired_login_requests();
                if let Err(msg) = AuthRegistry::host_profile_dir(&browser_root) {
                    return HostResponse::Error { code: "invalid-profile-path".to_owned(), message: msg };
                }
                let viewer_active = self.core.viewer_manager.has_active_viewer();
                let session = self.auth_status_view(&browser_root, env, viewer_avail, viewer_active);
                HostResponse::BrowserAuth { session }
            }
            HostRequest::BrowserAuthOpen { url, focus_if_open } => {
                let (validated_url, handover_target, target_origin) = match url {
                    Some(raw) => match validate_login_request_url(&raw) {
                        Ok((u, origin)) => {
                            (Some(u), ActiveManualHandover::SpecificOrigin(origin.clone()), Some(origin))
                        }
                        Err(msg) => return HostResponse::Error { code: "invalid-url".to_owned(), message: msg },
                    },
                    None => (None, ActiveManualHandover::UnspecifiedUrl, None),
                };

                let _ = self.core.reap_expired_login_requests();

                // Bind `Show browser` (`focus_if_open: true` with a specific URL) strictly to the
                // matching pending `For You` login request `(id, origin, url)` BEFORE probing so a
                // vanished or replaced request can NEVER silently turn into an untracked Settings
                // browser launch (`T-1965`).
                let expected_login = if focus_if_open {
                    if let (Some(origin), Some(u)) = (target_origin.as_deref(), validated_url.as_deref()) {
                        match self.core.auth.pending_login_for_origin_and_url(origin, u) {
                            Some(expected) => Some(expected),
                            None => {
                                return HostResponse::Error {
                                    code: "login-request-cancelled".to_owned(),
                                    message: "that sign-in request is no longer pending".to_owned(),
                                };
                            }
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };

                let headless = is_headless(&identity.os, env);
                let has_explicit_xvnc = env.path("CF4_XVNC_BIN").is_some_and(|p| p.is_file());
                if !auth_browser_supported(&identity.os, headless) && !has_explicit_xvnc {
                    return HostResponse::Error {
                        code: "browser-unavailable".to_owned(),
                        message: format!(
                            "Manual authenticated browser sign-in requires an interactive desktop session on {}",
                            identity.os
                        ),
                    };
                }

                if let Err(message) = self.persistent_runtime_ready(env) {
                    return HostResponse::Error { code: "browser-unavailable".to_owned(), message };
                }

                let (err_resp, changed) = {
                    // Serialize all host owner lifecycle transitions so Clear/Resume/Stop never
                    // overtake an in-flight ManualOnly launch.
                    let mut transition = self.core.auth_transition();

                    let owner_conn_id = viewer_owner.as_ref().map(|o| o.conn_id);
                    if let Err(message) = self.core.auth.check_auth_open_owner(owner_conn_id) {
                        (Some(HostResponse::Error { code: "browser-auth-busy".to_owned(), message }), false)
                    } else if focus_if_open {
                        // `Show browser` from `For You`: bring an already-running manual browser
                        // for the same sign-in to the front without restarting or discarding
                        // in-progress input, NEVER interrupt an active `AwaitingLogin` handover
                        // for another origin (even if the owner already closed the browser window
                        // and hasn't clicked `Done` yet!), refuse if the bound request vanished or
                        // changed during the probe (`T-1965`), and reopen cleanly if closed.
                        if expected_login.as_ref().is_some_and(|expected| !self.core.auth.has_pending_login(expected)) {
                            (
                                Some(HostResponse::Error {
                                    code: "login-request-cancelled".to_owned(),
                                    message: "sign-in request was cancelled before browser launch".to_owned(),
                                }),
                                false,
                            )
                        } else {
                            let existing_awaiting = self.core.auth.active_awaiting_login_info();
                            let conflict_msg = existing_awaiting.as_ref().and_then(|info| {
                                match (&info.active_handover, &target_origin) {
                                    (Some(ActiveManualHandover::SpecificOrigin(active)), Some(target))
                                        if active != target =>
                                    {
                                        Some(format!(
                                            "Another sign-in is currently open in the CF4 browser ({active}). Finish (Done) or dismiss it first."
                                        ))
                                    }
                                    (Some(ActiveManualHandover::UnspecifiedUrl), Some(_)) => Some(
                                        "A manual CF4 browser session is currently open from Settings. Resume or stop it in Settings first."
                                            .to_owned(),
                                    ),
                                    _ => None,
                                }
                            });
                            if let Some(message) = conflict_msg {
                                (Some(HostResponse::Error { code: "browser-auth-busy".to_owned(), message }), false)
                            } else if let Some(info) = existing_awaiting.filter(|info| info.manual.is_running()) {
                                if let Some(cid) = owner_conn_id {
                                    self.core.auth.bind_awaiting_login_owner_if_unset(cid);
                                }
                                let _ = info.manual.focus_window();
                                if let Some(ref expected) = expected_login {
                                    let _ = self.core.auth.set_login_request_open_error_by_id(
                                        &expected.id,
                                        None,
                                        self.core.now_ms(),
                                    );
                                } else if let Some(origin) = target_origin.as_deref() {
                                    let _ =
                                        self.core.auth.set_login_request_open_error(origin, None, self.core.now_ms());
                                }
                                self.core.auth.touch_updated_at(self.core.now_ms());
                                (None, true)
                            } else {
                                match self.launch_manual_browser_locked(
                                    &mut transition,
                                    &browser_root,
                                    env,
                                    &identity.os,
                                    validated_url,
                                    handover_target,
                                    owner_conn_id,
                                    expected_login.as_ref(),
                                ) {
                                    Ok(()) => {
                                        if let Some(ref expected) = expected_login {
                                            let _ = self.core.auth.set_login_request_open_error_by_id(
                                                &expected.id,
                                                None,
                                                self.core.now_ms(),
                                            );
                                        } else if let Some(origin) = target_origin.as_deref() {
                                            let _ = self.core.auth.set_login_request_open_error(
                                                origin,
                                                None,
                                                self.core.now_ms(),
                                            );
                                        }
                                        (None, true)
                                    }
                                    Err((code, message, ch)) => (Some(HostResponse::Error { code, message }), ch),
                                }
                            }
                        }
                    } else {
                        match self.launch_manual_browser_locked(
                            &mut transition,
                            &browser_root,
                            env,
                            &identity.os,
                            validated_url,
                            handover_target,
                            owner_conn_id,
                            None,
                        ) {
                            Ok(()) => {
                                if let Some(origin) = target_origin.as_deref() {
                                    let _ =
                                        self.core.auth.set_login_request_open_error(origin, None, self.core.now_ms());
                                }
                                (None, true)
                            }
                            Err((code, message, ch)) => (Some(HostResponse::Error { code, message }), ch),
                        }
                    }
                };

                match err_resp {
                    None => {
                        let session = self.publish_auth_changed(&browser_root, env, viewer_avail);
                        HostResponse::BrowserAuth { session }
                    }
                    Some(resp) => {
                        if changed {
                            let _ = self.publish_auth_changed(&browser_root, env, viewer_avail);
                        }
                        resp
                    }
                }
            }
            HostRequest::BrowserAuthResume => {
                let profile_dir = match AuthRegistry::host_profile_dir(&browser_root) {
                    Ok(dir) => dir,
                    Err(msg) => return HostResponse::Error { code: "invalid-profile-path".to_owned(), message: msg },
                };

                let _ = self.core.reap_expired_login_requests();

                let (err_resp, changed, resolved) = {
                    let _auth_guard = self.core.auth_transition();

                    let caller_conn_id = viewer_owner.as_ref().map(|o| o.conn_id);
                    if let Err(message) = self.core.auth.check_active_awaiting_login_owner(caller_conn_id) {
                        (Some(HostResponse::Error { code: "browser-auth-busy".to_owned(), message }), false, Vec::new())
                    } else {
                        // Step 1: Single-click graceful close & positive clean-exit verification on
                        // any active ManualOnly browser (`m-6131`)! Requests graceful close
                        // (`SIGTERM` on Unix / `WM_CLOSE` on Windows — NEVER `SIGKILL` /
                        // `TerminateProcess`) so Chromium flushes cookies/storage cleanly and exits
                        // with status 0 (`CleanZero`). Still refuses `browser-still-open` without
                        // force-killing if the browser ignores graceful close, and NEVER grants
                        // `Authenticated` if OS credential storage failed (`m-5361` E).
                        let mut verified_fresh_clean_zero = false;
                        let mut early_err: Option<(HostResponse, bool)> = None;
                        if let Some((gen, manual)) = self.core.auth.peek_manual_session() {
                            match manual.close_gracefully(MANUAL_CLOSE_DEADLINE_MS) {
                                Ok(CleanExitStatus::StillRunning) => {
                                    early_err = Some((
                                        HostResponse::Error {
                                            code: "browser-still-open".to_owned(),
                                            message: "close the CF4 browser window normally before resuming the agent; forced handover is not permitted".to_owned(),
                                        },
                                        false,
                                    ));
                                }
                                Ok(CleanExitStatus::Interrupted { detail }) => {
                                    early_err = Some((
                                        self.abort_manual_resume(
                                            &browser_root,
                                            gen,
                                            manual.credential_store_failed(),
                                            Some(&detail),
                                        ),
                                        true,
                                    ));
                                }
                                Err(err) => {
                                    let detail = err.to_string();
                                    early_err = Some((
                                        self.abort_manual_resume(
                                            &browser_root,
                                            gen,
                                            manual.credential_store_failed(),
                                            Some(&detail),
                                        ),
                                        true,
                                    ));
                                }
                                Ok(CleanExitStatus::CleanZero) => {
                                    if manual.credential_store_failed() {
                                        early_err =
                                            Some((self.abort_manual_resume(&browser_root, gen, true, None), true));
                                    } else {
                                        let _ = self.core.auth.detach_manual_if_current(gen);
                                        verified_fresh_clean_zero = true;
                                    }
                                }
                            }
                        }

                        if let Some((err_resp, err_changed)) = early_err {
                            (Some(err_resp), err_changed, Vec::new())
                        } else if !verified_fresh_clean_zero && self.core.auth.has_pending_cleanup() {
                            // Step 2a (`T-1963` Blocker #2): NEVER run destructive `close()` /
                            // `SIGKILL` on retained `pending_cleanup` handles during `Resume`!
                            // Refuse immediately and retain ownership for explicit `Stop`/`Clear`/`Open`.
                            (
                                Some(HostResponse::Error {
                                    code: "browser-cleanup-pending".to_owned(),
                                    message: "browser cleanup is still pending; retry Stop or Clear before resuming"
                                        .to_owned(),
                                }),
                                false,
                                Vec::new(),
                            )
                        } else if !verified_fresh_clean_zero && self.core.auth.is_handover_interrupted(&browser_root) {
                            // Step 2b (`T-1963` Blocker #2): Refuse interrupted Resume BEFORE any
                            // destructive `drain_host_auth_with_retention` so a repeated Resume
                            // never force-kills or bypasses fresh clean-exit verification.
                            (
                                Some(HostResponse::Error {
                                    code: "browser-handover-interrupted".to_owned(),
                                    message: "previous sign-in was interrupted; reopen the CF4 browser and close it cleanly before resuming".to_owned(),
                                }),
                                false,
                                Vec::new(),
                            )
                        } else if let Err(detail) =
                            self.drain_host_auth_with_retention(None, CONTROLLED_CLOSE_DEADLINE_MS)
                        {
                            // Step 3: Drain any remaining controlled/pending/viewer/diagnostic sessions (retaining on CleanupPending!).
                            (
                                Some(HostResponse::Error {
                                    code: "browser-cleanup-pending".to_owned(),
                                    message: format!(
                                        "browser cleanup is still pending; retry stop or close cleanly before resuming ({detail})"
                                    ),
                                }),
                                true,
                                Vec::new(),
                            )
                        } else {
                            match AuthRegistry::host_profile_exists_on_disk(&browser_root) {
                                Ok(false) => {
                                    self.core.auth.set_state(BrowserAuthState::Idle, self.core.now_ms());
                                    (
                                        Some(HostResponse::Error {
                                            code: "profile-missing".to_owned(),
                                            message: "no saved CF4 browser profile exists on this host; open the CF4 browser to sign in first".to_owned(),
                                        }),
                                        true,
                                        Vec::new(),
                                    )
                                }
                                Err(msg) => (
                                    Some(HostResponse::Error { code: "invalid-profile-path".to_owned(), message: msg }),
                                    false,
                                    Vec::new(),
                                ),
                                Ok(true) => {
                                    // Fail closed if ANY live or unverified Chromium profile lock remains!
                                    if let Err(msg) = verify_profile_unlocked(&profile_dir) {
                                        (
                                            Some(HostResponse::Error {
                                                code: "profile-locked".to_owned(),
                                                message: msg,
                                            }),
                                            false,
                                            Vec::new(),
                                        )
                                    } else {
                                        // Verify persistent profile storage initialized cleanly and is writable.
                                        let storage_check = if self.core.engine.requires_initialized_profile_storage() {
                                            verify_profile_storage_initialized(&profile_dir)
                                        } else {
                                            verify_profile_storage_writable(&profile_dir)
                                        };
                                        if let Err(msg) = storage_check {
                                            let now_ms = self.core.now_ms();
                                            let _ = self.core.stop_host_viewer_and_display();
                                            self.core.auth.mark_handover_interrupted(&browser_root, now_ms);
                                            self.core.auth.set_state(BrowserAuthState::Stopped, now_ms);
                                            (
                                                Some(HostResponse::Error {
                                                    code: "browser-storage-unavailable".to_owned(),
                                                    message: format!(
                                                        "persistent browser profile storage failed to initialize, so logins could not be persisted ({msg})"
                                                    ),
                                                }),
                                                true,
                                                Vec::new(),
                                            )
                                        } else if let Err(msg) = self
                                            .core
                                            .engine
                                            .verify_profile_binding_available(&browser_root, &profile_dir)
                                        {
                                            // Refuse silently mixing profiles or trusting tampered/missing binding metadata.
                                            let _ = self.core.stop_host_viewer_and_display();
                                            self.core.auth.set_state(BrowserAuthState::Stopped, self.core.now_ms());
                                            (
                                                Some(HostResponse::Error {
                                                    code: "browser-unavailable".to_owned(),
                                                    message: msg,
                                                }),
                                                true,
                                                Vec::new(),
                                            )
                                        } else {
                                            // Clear the pre-launch handover-pending marker ONLY after positive CleanZero + unlock + storage!
                                            if verified_fresh_clean_zero {
                                                self.core.auth.clear_handover_interrupted(&browser_root);
                                            }
                                            let resolved =
                                                self.core.auth.complete_handover_and_resolve(self.core.now_ms());
                                            (None, true, resolved)
                                        }
                                    }
                                }
                            }
                        }
                    }
                };

                match err_resp {
                    None => {
                        let session = self.publish_auth_changed(&browser_root, env, viewer_avail);
                        if !resolved.is_empty() {
                            self.core.notify_login_requests(resolved, LoginResolution::Completed);
                        }
                        HostResponse::BrowserAuth { session }
                    }
                    Some(resp) => {
                        if changed {
                            let _ = self.publish_auth_changed(&browser_root, env, viewer_avail);
                        }
                        resp
                    }
                }
            }
            HostRequest::BrowserAuthStop => {
                let _ = self.core.reap_expired_login_requests();

                let (err_resp, changed) = {
                    let _auth_guard = self.core.auth_transition();

                    let caller_conn_id = viewer_owner.as_ref().map(|o| o.conn_id);
                    if let Err(message) = self.core.auth.check_active_awaiting_login_owner(caller_conn_id) {
                        (Some(HostResponse::Error { code: "browser-auth-busy".to_owned(), message }), false)
                    } else {
                        let drain_res = self
                            .drain_host_auth_with_retention(Some(BrowserAuthState::Stopped), MANUAL_CLOSE_DEADLINE_MS);
                        if let Err(detail) = drain_res {
                            (
                                Some(HostResponse::Error {
                                    code: "browser-cleanup-pending".to_owned(),
                                    message: format!("browser stop cleanup pending: {detail}"),
                                }),
                                true,
                            )
                        } else {
                            (None, true)
                        }
                    }
                };

                match err_resp {
                    None => {
                        let session = self.publish_auth_changed(&browser_root, env, viewer_avail);
                        HostResponse::BrowserAuth { session }
                    }
                    Some(resp) => {
                        if changed {
                            let _ = self.publish_auth_changed(&browser_root, env, viewer_avail);
                        }
                        resp
                    }
                }
            }
            HostRequest::BrowserAuthClear => {
                let _ = self.core.reap_expired_login_requests();

                let (err_resp, changed, cleared) = {
                    let _auth_guard = self.core.auth_transition();

                    let caller_conn_id = viewer_owner.as_ref().map(|o| o.conn_id);
                    if let Err(message) = self.core.auth.check_active_awaiting_login_owner(caller_conn_id) {
                        (Some(HostResponse::Error { code: "browser-auth-busy".to_owned(), message }), false, Vec::new())
                    } else {
                        // Stop and confirm exit of ALL browser/viewer/diagnostic processes FIRST (retaining
                        // any unclosed handle on CleanupPending and refusing deletion!).
                        let drain_res = self
                            .drain_host_auth_with_retention(Some(BrowserAuthState::Stopped), MANUAL_CLOSE_DEADLINE_MS);
                        if let Err(detail) = drain_res {
                            (
                                Some(HostResponse::Error {
                                    code: "browser-cleanup-pending".to_owned(),
                                    message: format!(
                                        "refusing to clear profile while browser processes are still stopping: {detail}"
                                    ),
                                }),
                                true,
                                Vec::new(),
                            )
                        } else {
                            match AuthRegistry::host_profile_dir(&browser_root) {
                                Err(msg) => (
                                    Some(HostResponse::Error { code: "invalid-profile-path".to_owned(), message: msg }),
                                    true,
                                    Vec::new(),
                                ),
                                Ok(profile_dir) => {
                                    // Fail closed if ANY live or unverified lock remains on disk before deleting!
                                    if let Err(msg) = verify_profile_unlocked(&profile_dir) {
                                        (
                                            Some(HostResponse::Error {
                                                code: "profile-locked".to_owned(),
                                                message: msg,
                                            }),
                                            true,
                                            Vec::new(),
                                        )
                                    } else if let Err(msg) = clear_host_profile_dir(&browser_root) {
                                        (
                                            Some(HostResponse::Error {
                                                code: "invalid-profile-path".to_owned(),
                                                message: msg,
                                            }),
                                            true,
                                            Vec::new(),
                                        )
                                    } else {
                                        self.core.auth.clear_handover_interrupted(&browser_root);
                                        let cleared = self.core.auth.clear_profile_and_resolve_all(self.core.now_ms());
                                        (None, true, cleared)
                                    }
                                }
                            }
                        }
                    }
                };

                match err_resp {
                    None => {
                        let session = self.publish_auth_changed(&browser_root, env, viewer_avail);
                        if !cleared.is_empty() {
                            self.core.notify_login_requests(cleared, LoginResolution::Cleared);
                        }
                        HostResponse::BrowserAuth { session }
                    }
                    Some(resp) => {
                        if changed {
                            let _ = self.publish_auth_changed(&browser_root, env, viewer_avail);
                        }
                        resp
                    }
                }
            }
            HostRequest::BrowserLoginDismiss { request_id } => {
                let trimmed = request_id.trim();
                if trimmed.is_empty() {
                    return HostResponse::Error {
                        code: "invalid-request".to_owned(),
                        message: "login request_id must not be empty".to_owned(),
                    };
                }
                let _ = self.core.reap_expired_login_requests();
                let caller_conn_id = viewer_owner.as_ref().map(|o| o.conn_id);
                let (err_resp, dismissed) = {
                    let _auth_guard = self.core.auth_transition();
                    if let Some(origin) = self.core.auth.pending_login_origin(trimmed) {
                        let closes_manual = self.core.auth.should_close_manual_for_login_origin(&origin);
                        if closes_manual {
                            if let Err(message) = self.core.auth.check_active_awaiting_login_owner(caller_conn_id) {
                                (Some(HostResponse::Error { code: "browser-auth-busy".to_owned(), message }), None)
                            } else {
                                let req = self.core.auth.dismiss_login_request(trimmed, self.core.now_ms());
                                let next_state = match AuthRegistry::host_profile_exists_on_disk(&browser_root) {
                                    Ok(true) => BrowserAuthState::Stopped,
                                    _ => BrowserAuthState::Idle,
                                };
                                let drain_err = self
                                    .drain_host_auth_with_retention(Some(next_state), MANUAL_CLOSE_DEADLINE_MS)
                                    .err()
                                    .map(|detail| HostResponse::Error {
                                        code: "browser-cleanup-pending".to_owned(),
                                        message: format!(
                                            "Sign-in request dismissed, but stopping the CF4 browser is still pending: {detail}"
                                        ),
                                    });
                                (drain_err, req)
                            }
                        } else {
                            (None, self.core.auth.dismiss_login_request(trimmed, self.core.now_ms()))
                        }
                    } else {
                        (None, None)
                    }
                };
                if let Some(req) = dismissed {
                    let session = self.publish_auth_changed(&browser_root, env, viewer_avail);
                    self.core.notify_login_requests(vec![req], LoginResolution::Dismissed);
                    if let Some(err) = err_resp {
                        return err;
                    }
                    HostResponse::BrowserAuth { session }
                } else if let Some(err) = err_resp {
                    err
                } else {
                    let viewer_active = self.core.viewer_manager.has_active_viewer();
                    let session = self.auth_status_view(&browser_root, env, viewer_avail, viewer_active);
                    HostResponse::BrowserAuth { session }
                }
            }
            HostRequest::BrowserViewerStart { cols, rows } => {
                #[cfg(all(test, unix))]
                if let Some(owner) = viewer_owner.as_ref() {
                    *self.core.last_viewer_owner.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some(owner.clone());
                }
                let Some(owner) = viewer_owner else {
                    return HostResponse::Error {
                        code: HostErrorCode::NotAllowed.as_str().to_owned(),
                        message: "interactive browser viewer requires an owning client connection".to_owned(),
                    };
                };

                let (resp, started) = {
                    let _auth_guard = self.core.auth_transition();

                    // 1. NEVER allow pre-attaching/spawning Xvnc on Idle/Authenticated/Stopped/Expired,
                    //    and reject foreign connections with `viewer-busy` BEFORE checking OS/Xvnc!
                    if let Err((code, message)) = self.core.auth.check_awaiting_login_for_viewer(owner.conn_id) {
                        (HostResponse::Error { code: code.to_owned(), message }, false)
                    } else {
                        // 2. Remote Xvnc viewer is only used on headless Linux hosts.
                        let headless = is_headless(&identity.os, env);
                        if identity.os != "linux" || !headless {
                            (
                                HostResponse::Error {
                                    code: "viewer-unavailable".to_owned(),
                                    message: format!(
                                        "Interactive remote Xvnc browser viewer is only required on headless Linux hosts (current host OS: {}, headless: {headless}).",
                                        identity.os
                                    ),
                                },
                                false,
                            )
                        } else {
                            self.core.auth.bind_awaiting_login_owner_if_unset(owner.conn_id);

                            match self.core.viewer_manager.start_viewer(cols, rows, &browser_root, env, owner.clone()) {
                                Ok((view, replaced_ids)) => {
                                    for old_id in replaced_ids {
                                        self.unregister_viewer(&old_id);
                                    }
                                    self.register_viewer(view.viewer_id.clone(), owner);
                                    self.core.auth.touch_updated_at(self.core.now_ms());
                                    (HostResponse::BrowserViewer { session: view }, true)
                                }
                                Err((code, message)) => (HostResponse::Error { code, message }, false),
                            }
                        }
                    }
                };
                if started {
                    let _ = self.publish_auth_changed(&browser_root, env, viewer_avail);
                }
                resp
            }
            HostRequest::BrowserViewerInput { viewer_id, event } => {
                #[cfg(all(test, unix))]
                if let Some(owner) = viewer_owner.as_ref() {
                    *self.core.last_viewer_owner.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some(owner.clone());
                }
                let Some(owner) = viewer_owner else {
                    return HostResponse::Error {
                        code: HostErrorCode::NotAllowed.as_str().to_owned(),
                        message: "viewer input requires an owning client connection".to_owned(),
                    };
                };
                match self.core.viewer_manager.handle_input(&viewer_id, owner.conn_id, &event) {
                    Ok(()) => HostResponse::BrowserViewerAck,
                    Err((code, message)) => HostResponse::Error { code, message },
                }
            }
            HostRequest::BrowserViewerStop { viewer_id } => {
                #[cfg(all(test, unix))]
                if let Some(owner) = viewer_owner.as_ref() {
                    *self.core.last_viewer_owner.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some(owner.clone());
                }
                let Some(owner) = viewer_owner else {
                    return HostResponse::Error {
                        code: HostErrorCode::NotAllowed.as_str().to_owned(),
                        message: "viewer stop requires an owning client connection".to_owned(),
                    };
                };
                match self.core.viewer_manager.stop_viewer_for_owner(&viewer_id, owner.conn_id) {
                    Ok(()) => {
                        self.unregister_viewer(&viewer_id);
                        self.core.auth.touch_updated_at(self.core.now_ms());
                        self.reaper.notify();
                        let _ = self.publish_auth_changed(&browser_root, env, viewer_avail);
                        HostResponse::BrowserViewerStopped
                    }
                    Err((code, message)) => HostResponse::Error { code, message },
                }
            }
            _ => HostResponse::Error {
                code: HostErrorCode::InvalidFrame.as_str().to_owned(),
                message: "unexpected request routed to browser service".to_owned(),
            },
        }
    }

    /// Standalone test wrapper for direct `BrowserService` unit tests without a `BoardRuntime`.
    #[cfg(test)]
    pub(crate) fn handle_board_call(
        &self,
        caller: &Caller,
        project: &Project,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        // Reap expired pending login requests BEFORE acquiring any `StartReservation` so
        // `login_notifier` never runs while a reservation is held.
        let _ = self.reap_expired_login_requests();
        let project_incarnation = u64::try_from(project.id.max(1)).unwrap_or(1);
        let scope = Self::start_scope_for_call(&call);
        let (member_id, task_id) = match caller {
            Caller::Person => (None, None),
            Caller::Member(member) => (Some(member.id), member.scope),
        };
        let reservation = self.reserve_start(scope, Some(project_incarnation), member_id, task_id);
        self.handle_board_call_reserved(caller, project, project_incarnation, None, reservation, &|| true, call)
    }

    /// Handles `BoardCall::BrowserRun` and `BoardCall::BrowserDiagnose` delegated from
    /// [`BoardRuntime::handle_browser_call`] off `self.turn` on the shared `BrowserService`,
    /// carrying a pre-acquired [`process::StartReservation`] and live-run ownership check so a
    /// concurrent `Stop` / `ProjectRemove` / `BrowserAuthOpen` during `probe_in_env` never
    /// launches or publishes a browser session.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handle_board_call_reserved(
        &self,
        caller: &Caller,
        project: &Project,
        project_incarnation: u64,
        run_gen: Option<i64>,
        reservation: process::StartReservation,
        live_check: &dyn Fn() -> bool,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        if matches!(caller, Caller::Member(member) if member.role.is_counsel()) {
            return Err(BoardError::NotAllowed("Counsel is read-only and cannot invoke browser tools".to_owned()));
        }

        let _ = self.reap_idle_sessions();
        let (member_id, task_id) = match caller {
            Caller::Person => (None, None),
            Caller::Member(member) => (Some(member.id), member.scope),
        };
        let env = self.effective_env();
        let browser_root = self.browser_root_in(&env);

        match call {
            BoardCall::BrowserRun { target: _, action: BrowserAction::RequestLogin { url, reason } } => self
                .handle_request_login(
                    caller,
                    project,
                    project_incarnation,
                    run_gen,
                    reservation,
                    live_check,
                    &browser_root,
                    &env,
                    url,
                    reason,
                ),
            BoardCall::BrowserRun { target, action } => {
                match &action {
                    BrowserAction::Open { url, .. } => {
                        validate_http_url(url).map_err(BoardError::Refused)?;
                    }
                    BrowserAction::Press { key, element_ref } => {
                        validate_press_action(key, element_ref.as_deref()).map_err(BoardError::Refused)?;
                    }
                    BrowserAction::FillFields { fields } => {
                        if target == BrowserTarget::Authenticated {
                            return Err(BoardError::Refused(
                                "fillFields is only supported on isolated browser sessions; use single-field fill on \
                                 authenticated sessions"
                                    .to_owned(),
                            ));
                        }
                        cf_proto::capabilities::validate_browser_fill_fields(fields).map_err(BoardError::Refused)?;
                    }
                    _ => {}
                }
                match target {
                    BrowserTarget::Isolated => self.run_isolated(
                        project_incarnation,
                        member_id,
                        task_id,
                        run_gen,
                        reservation,
                        live_check,
                        &env,
                        action,
                    ),
                    BrowserTarget::Authenticated => self.run_authenticated(
                        AuthenticatedHolder { project_incarnation, member_id, task_id, run_gen },
                        reservation,
                        live_check,
                        &browser_root,
                        &env,
                        action,
                    ),
                }
            }
            BoardCall::BrowserDiagnose { target, kind, url } => {
                let owner_key = SessionOwnerKey { project_incarnation, member_id, task_id, run_gen };
                let fallback_url = self
                    .core
                    .disposable_sessions
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(&owner_key)
                    .and_then(|slot| slot.last_url.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone());

                let auth = &self.core.auth;
                let root_ref = &browser_root;
                let result = diagnostics::run_diagnostic(
                    self.core.engine.as_ref(),
                    &self.core.diagnostics,
                    reservation,
                    live_check,
                    &env,
                    project_incarnation,
                    || auth.current_state(root_ref),
                    member_id,
                    task_id,
                    target,
                    kind,
                    url.as_deref(),
                    fallback_url.as_deref(),
                )?;
                Ok(BoardReply::BrowserDiagnostic { result })
            }
            _ => Err(BoardError::Refused("unexpected call routed to browser handler".to_owned())),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_request_login(
        &self,
        caller: &Caller,
        project: &Project,
        project_incarnation: u64,
        run_gen: Option<i64>,
        reservation: process::StartReservation,
        live_check: &dyn Fn() -> bool,
        browser_root: &Path,
        env: &Env,
        url: String,
        reason: String,
    ) -> Result<BoardReply, BoardError> {
        let (valid_url, origin) = validate_login_request_url(&url).map_err(BoardError::Refused)?;
        let clean_reason = sanitize_login_reason(&reason).map_err(BoardError::Refused)?;

        let host_os = self.core.effective_host_os();
        check_login_handover_supported(&host_os, env).map_err(BoardError::Refused)?;

        if !reservation.is_valid() || !live_check() {
            return Err(BoardError::Refused("login request was cancelled because the run was stopped".to_owned()));
        }

        let (member_id, member_name, task_id) = match caller {
            Caller::Person => (None, "person".to_owned(), None),
            Caller::Member(member) => (Some(member.id), member.name.clone(), member.scope),
        };
        let holder = AuthenticatedHolder { project_incarnation, member_id, task_id, run_gen };

        // Yield ONLY this requester's own ControlledPersistent session so the host profile is ready
        // for owner sign-in — NEVER close another agent's controlled session and NEVER touch any
        // Isolated disposable session! If yielding fails with `CleanupPending`, STILL register the
        // login request with an actionable `open_error` so the owner sees it in `For You` and can
        // retry `Show browser` or Stop/Clear safely (`T-1961` Blocker #6).
        let mut yield_cleanup_error: Option<String> = None;
        let _close_res = self.core.start_gate.reserve_close(StartScope::HostAuth, Some(project_incarnation));
        if let Some((slot, close_guard)) = self.core.auth.take_controlled_if_held_by(holder) {
            if let Err(detail) = close_and_confirm(slot.session.as_ref(), CONTROLLED_CLOSE_DEADLINE_MS) {
                self.core.auth.retain_pending_cleanup(vec![Arc::clone(&slot.session)], self.core.now_ms());
                yield_cleanup_error = Some(sanitize_error_message(&format!(
                    "authenticated browser session cleanup is still pending ({detail}); retry Show browser or Stop/Clear in Settings"
                )));
            }
            drop(close_guard);
        }
        drop(_close_res);

        // Collect any pending login requests that expired since the pre-reservation reap WITHOUT
        // invoking `login_notifier` while `reservation` is alive; notify ONLY after `drop(reservation)`.
        let expired = self.core.auth.take_expired_login_requests(self.core.now_ms());

        if !reservation.is_valid() || !live_check() {
            drop(reservation);
            if !expired.is_empty() {
                let expired_origins: Vec<String> = expired.iter().map(|req| req.origin.clone()).collect();
                let _ = self.core.cleanup_abandoned_login_manual_sessions(&expired_origins);
                let _ = self.core.publish_auth_changed_current();
                self.core.notify_login_requests(expired, LoginResolution::Expired);
            } else if yield_cleanup_error.is_some() {
                let _ = self.core.publish_auth_changed_current();
            }
            return Err(BoardError::Refused("login request was cancelled because the run was stopped".to_owned()));
        }

        let ttl = *self.core.login_request_ttl.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let requester = PendingLoginRequester {
            project_id: project.id,
            project_incarnation,
            project_slug: project.slug.clone(),
            member_id,
            member_name,
            task_id,
            reason: clean_reason,
            url: valid_url.clone(),
        };
        let register_res =
            self.core.auth.register_login_request(browser_root, self.core.now_ms(), ttl, origin.clone(), requester);

        drop(reservation);

        enum AutoOpenOutcome {
            Opened,
            AlreadyOpenSameOrigin,
            QueuedBehindActiveSignIn,
            DeferredToActiveAgent,
            Failed(String),
        }

        let open_outcome = match register_res {
            Ok(req_id) => {
                self.reaper.ensure_started(&self.core);
                let outcome = if let Some(clean_msg) = yield_cleanup_error {
                    let _ = self.core.auth.set_login_request_open_error_by_id(
                        &req_id,
                        Some(clean_msg.clone()),
                        self.core.now_ms(),
                    );
                    AutoOpenOutcome::Failed(clean_msg)
                } else {
                    let mut transition = self.core.auth_transition();
                    // Atomically claim `AwaitingLogin` ONLY while `controlled == Vacant` AND
                    // `req_id` itself is still pending BEFORE probing readiness or draining, so no
                    // concurrent agent can reserve `ControlledPersistent` during the probe and a
                    // cancelled request can never piggyback on a same-origin replacement (`T-1961`, `T-1965`)!
                    match self.core.auth.try_claim_auto_open_for_login(
                        browser_root,
                        &req_id,
                        &origin,
                        self.core.now_ms(),
                    ) {
                        AutoOpenClaim::NotPending => AutoOpenOutcome::AlreadyOpenSameOrigin,
                        AutoOpenClaim::AlreadyAwaitingLogin { same_origin } => {
                            if same_origin {
                                let _ = self.core.auth.set_login_request_open_error_by_id(
                                    &req_id,
                                    None,
                                    self.core.now_ms(),
                                );
                                AutoOpenOutcome::AlreadyOpenSameOrigin
                            } else {
                                AutoOpenOutcome::QueuedBehindActiveSignIn
                            }
                        }
                        AutoOpenClaim::ControlledBusy => AutoOpenOutcome::DeferredToActiveAgent,
                        AutoOpenClaim::Claimed { prior_state, claim_generation } => {
                            if let Err(msg) = self.persistent_runtime_ready(env) {
                                self.core.auth.rollback_auto_open_claim(
                                    claim_generation,
                                    prior_state,
                                    self.core.now_ms(),
                                );
                                let clean_msg = sanitize_error_message(&msg);
                                let _ = self.core.auth.set_login_request_open_error_by_id(
                                    &req_id,
                                    Some(clean_msg.clone()),
                                    self.core.now_ms(),
                                );
                                AutoOpenOutcome::Failed(clean_msg)
                            } else if let Some(expected) = self.core.auth.pending_login_for_id(&req_id) {
                                // Bound strictly to `req_id` + its CURRENT live URL (`expected.url`),
                                // so same-origin replacement (new ID) or recomputed surviving URL
                                // never launches a dead tenant path (`T-1965`).
                                match self.launch_manual_browser_locked(
                                    &mut transition,
                                    browser_root,
                                    env,
                                    &host_os,
                                    Some(expected.url.clone()),
                                    ActiveManualHandover::SpecificOrigin(expected.origin.clone()),
                                    None,
                                    Some(&expected),
                                ) {
                                    Ok(()) => {
                                        let _ = self.core.auth.set_login_request_open_error_by_id(
                                            &req_id,
                                            None,
                                            self.core.now_ms(),
                                        );
                                        AutoOpenOutcome::Opened
                                    }
                                    Err((code, _msg, _)) if code == "login-request-cancelled" => {
                                        AutoOpenOutcome::AlreadyOpenSameOrigin
                                    }
                                    Err((_code, msg, changed)) => {
                                        if !changed {
                                            self.core.auth.rollback_auto_open_claim(
                                                claim_generation,
                                                prior_state,
                                                self.core.now_ms(),
                                            );
                                        }
                                        let clean_msg = sanitize_error_message(&msg);
                                        let _ = self.core.auth.set_login_request_open_error_by_id(
                                            &req_id,
                                            Some(clean_msg.clone()),
                                            self.core.now_ms(),
                                        );
                                        AutoOpenOutcome::Failed(clean_msg)
                                    }
                                }
                            } else {
                                // `req_id` was cancelled/dismissed/expired while `persistent_runtime_ready`
                                // ran (even if another request registered on the same origin!): unwind
                                // the claim cleanly so the replacement can launch its own URL (`T-1965`).
                                self.core.auth.rollback_auto_open_claim(
                                    claim_generation,
                                    prior_state,
                                    self.core.now_ms(),
                                );
                                AutoOpenOutcome::AlreadyOpenSameOrigin
                            }
                        }
                    }
                };
                if !expired.is_empty() {
                    let expired_origins: Vec<String> = expired.iter().map(|req| req.origin.clone()).collect();
                    let _ = self.core.cleanup_abandoned_login_manual_sessions(&expired_origins);
                }
                let _ = self.core.publish_auth_changed_current();
                if !expired.is_empty() {
                    self.core.notify_login_requests(expired, LoginResolution::Expired);
                }
                outcome
            }
            Err(err) => {
                if !expired.is_empty() {
                    let expired_origins: Vec<String> = expired.iter().map(|req| req.origin.clone()).collect();
                    let _ = self.core.cleanup_abandoned_login_manual_sessions(&expired_origins);
                    let _ = self.core.publish_auth_changed_current();
                    self.core.notify_login_requests(expired, LoginResolution::Expired);
                } else if yield_cleanup_error.is_some() {
                    let _ = self.core.publish_auth_changed_current();
                }
                return Err(BoardError::Refused(err));
            }
        };

        let observation = match open_outcome {
            AutoOpenOutcome::Opened | AutoOpenOutcome::AlreadyOpenSameOrigin => format!(
                "Sign-in requested for {origin} (CF4 browser opened on the host). The host owner has been asked to sign in; you will receive a board note when sign-in completes, is dismissed, or expires (then verify access with open and inspect). You may continue unrelated work in the meantime."
            ),
            AutoOpenOutcome::QueuedBehindActiveSignIn | AutoOpenOutcome::DeferredToActiveAgent => format!(
                "Sign-in requested for {origin} (queued without interrupting the active browser session on this host). The host owner has been notified; you will receive a board note when sign-in completes, is dismissed, or expires. You may continue unrelated work in the meantime."
            ),
            AutoOpenOutcome::Failed(why) => format!(
                "Sign-in requested for {origin}, but opening the CF4 browser on this host failed ({why}). The error is shown to the host owner in For You; you will receive a board note when sign-in completes, is dismissed, or expires."
            ),
        };

        Ok(BoardReply::BrowserAction {
            result: BrowserActionResult {
                ok: true,
                target: BrowserTarget::Authenticated,
                tab_ref: None,
                open_tabs: Vec::new(),
                url: Some(origin),
                title: None,
                observation,
                failure: None,
                completed_count: None,
                failed_index: None,
                failed_ref: None,
                field_results: None,
            },
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn run_isolated(
        &self,
        project_incarnation: u64,
        member_id: Option<i64>,
        task_id: Option<i64>,
        run_gen: Option<i64>,
        reservation: process::StartReservation,
        live_check: &dyn Fn() -> bool,
        env: &Env,
        action: BrowserAction,
    ) -> Result<BoardReply, BoardError> {
        let key = SessionOwnerKey { project_incarnation, member_id, task_id, run_gen };
        if matches!(action, BrowserAction::CloseSession) {
            drop(reservation);
            let _close_res = self.core.start_gate.reserve_close(StartScope::Isolated, Some(project_incarnation));
            let mut errors = Vec::new();
            // Retry any previously pending disposable close handles for this owner key FIRST.
            if let Err(detail) = self.core.drain_pending_disposables_for_key(&key) {
                errors.push(detail);
            }
            let removed =
                self.core.disposable_sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&key);
            if let Some(slot) = removed {
                if let Err(detail) = close_and_confirm(slot.session.as_ref(), DISPOSABLE_CLOSE_DEADLINE_MS) {
                    self.core.retain_pending_disposable(key, Arc::clone(&slot.session));
                    errors.push(detail);
                }
            }
            drop(_close_res);
            if !errors.is_empty() {
                return Err(BoardError::Refused(sanitize_error_message(&format!(
                    "isolated browser session cleanup is pending: {}",
                    errors.join("; ")
                ))));
            }
            return Ok(BoardReply::BrowserAction {
                result: BrowserActionResult {
                    ok: true,
                    target: BrowserTarget::Isolated,
                    tab_ref: None,
                    open_tabs: Vec::new(),
                    url: None,
                    title: None,
                    observation: "Isolated browser session closed.".to_owned(),
                    failure: None,
                    completed_count: None,
                    failed_index: None,
                    failed_ref: None,
                    field_results: None,
                },
            });
        }

        let slot = self.get_or_start_disposable(&key, reservation, live_check, env)?;
        let redacted_inputs: Vec<&str> = match &action {
            BrowserAction::Fill { value, .. } => vec![value.as_str()],
            BrowserAction::FillFields { fields } => fields.iter().map(|f| f.value.as_str()).collect(),
            _ => Vec::new(),
        };

        let perform_res = {
            let _op = slot.op_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            *slot.last_used.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Instant::now();
            slot.session.perform(&action)
        };
        *slot.last_used.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Instant::now();

        match perform_res {
            Ok(result) => {
                let clean = sanitize_action_result(result, BrowserTarget::Isolated, &redacted_inputs);
                if clean.ok {
                    if let Some(url) = &clean.url {
                        if validate_http_url(url).is_ok() {
                            *slot.last_url.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                                Some(url.clone());
                        }
                    }
                }
                Ok(BoardReply::BrowserAction { result: clean })
            }
            Err(err) => {
                if matches!(err, BrowserEngineError::SessionClosed(_) | BrowserEngineError::Cancelled(_)) {
                    let _close_res =
                        self.core.start_gate.reserve_close(StartScope::Isolated, Some(project_incarnation));
                    let removed = {
                        let mut map =
                            self.core.disposable_sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        if map.get(&key).is_some_and(|cur| Arc::ptr_eq(cur, &slot)) {
                            map.remove(&key)
                        } else {
                            None
                        }
                    };
                    if let Some(detached) = removed {
                        if close_and_confirm(detached.session.as_ref(), DISPOSABLE_CLOSE_DEADLINE_MS).is_err() {
                            self.core.retain_pending_disposable(key, Arc::clone(&detached.session));
                        }
                    }
                    drop(_close_res);
                }
                Err(BoardError::Refused(sanitize_error_message(&err.to_string())))
            }
        }
    }

    fn get_or_start_disposable(
        &self,
        key: &SessionOwnerKey,
        reservation: process::StartReservation,
        live_check: &dyn Fn() -> bool,
        env: &Env,
    ) -> Result<Arc<DisposableSlot>, BoardError> {
        if !reservation.is_valid() || !live_check() {
            return Err(BoardError::Refused(
                "isolated browser session start was cancelled because the run was stopped before launch".to_owned(),
            ));
        }
        if let Some(existing) =
            self.core.disposable_sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(key).cloned()
        {
            drop(reservation);
            return Ok(existing);
        }

        // `reservation` is ALREADY held across `probe_in_env` so any `Stop` arriving during the
        // probe bumps the generation fence and waits for drain, preventing late launches (`T-1639` #3).
        let probe = self.core.engine.probe_in_env(env);
        if !reservation.is_valid() || !live_check() {
            return Err(BoardError::Refused(
                "isolated browser session start was cancelled because the run was stopped during probe".to_owned(),
            ));
        }
        if !probe.available {
            let detail =
                probe.detail.unwrap_or_else(|| "CF4 Browser Use adapter is not configured on this host".to_owned());
            return Err(BoardError::Refused(sanitize_error_message(&detail)));
        }

        let launch = BrowserLaunchRequest {
            mode: BrowserLaunchMode::Disposable,
            session_key: format!("iso-p{}-{}", key.project_incarnation, uuid::Uuid::new_v4().simple()),
            profile_dir: None,
            url: None,
        };
        let started: Arc<dyn OwnedBrowserSession> = Arc::from(
            self.core
                .engine
                .start_in_env(launch, env, None)
                .map_err(|err| BoardError::Refused(sanitize_error_message(&err.to_string())))?,
        );

        let fresh = Arc::new(DisposableSlot {
            session: Arc::clone(&started),
            op_lock: Mutex::new(()),
            last_used: Mutex::new(Instant::now()),
            last_url: Mutex::new(None),
        });

        // Hold `reservation` across publish / close / pending-cleanup retention so `stop_member_sessions`
        // and `invalidate_project_incarnation` ALWAYS observe the handle after `wait_*_drained`!
        let inserted = {
            let mut map = self.core.disposable_sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(existing) = map.get(key).cloned() {
                Err(existing)
            } else {
                map.insert(key.clone(), Arc::clone(&fresh));
                Ok(())
            }
        };

        if let Err(existing) = inserted {
            if close_and_confirm(fresh.session.as_ref(), DISPOSABLE_CLOSE_DEADLINE_MS).is_err() {
                self.core.retain_pending_disposable(key.clone(), Arc::clone(&fresh.session));
            }
            drop(reservation);
            return Ok(existing);
        }

        if !reservation.is_valid() || !live_check() {
            let removed = {
                let mut map = self.core.disposable_sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if map.get(key).is_some_and(|cur| Arc::ptr_eq(cur, &fresh)) {
                    map.remove(key)
                } else {
                    None
                }
            };
            if let Some(detached) = removed {
                if close_and_confirm(detached.session.as_ref(), DISPOSABLE_CLOSE_DEADLINE_MS).is_err() {
                    self.core.retain_pending_disposable(key.clone(), Arc::clone(&detached.session));
                }
            }
            drop(reservation);
            return Err(BoardError::Refused(
                "isolated browser session start was cancelled because the run was stopped while starting".to_owned(),
            ));
        }

        drop(reservation);
        self.reaper.ensure_started(&self.core);
        Ok(fresh)
    }

    fn run_authenticated(
        &self,
        holder: AuthenticatedHolder,
        reservation: process::StartReservation,
        live_check: &dyn Fn() -> bool,
        browser_root: &Path,
        env: &Env,
        action: BrowserAction,
    ) -> Result<BoardReply, BoardError> {
        if matches!(action, BrowserAction::CloseSession) {
            drop(reservation);
            // Reserve StartGate close BEFORE detaching so concurrent `AuthOpen`/`Clear`/`ProjectRemove`
            // drains wait until `close_and_confirm` finishes AND any `CleanupPending` handle lands
            // in `pending_cleanup`; hold `ControlledCloseGuard` so NO second holder can launch on
            // `<browser_root>/host-profile` while close is in flight (`T-1660` #1).
            let _close_res = self.core.start_gate.reserve_close(StartScope::HostAuth, Some(holder.project_incarnation));
            if let Some((slot, close_guard)) =
                self.core.auth.take_controlled_for_close(browser_root, holder).map_err(BoardError::Refused)?
            {
                if close_and_confirm(slot.session.as_ref(), CONTROLLED_CLOSE_DEADLINE_MS).is_err() {
                    self.core.auth.retain_pending_cleanup(vec![Arc::clone(&slot.session)], self.core.now_ms());
                    drop(close_guard);
                    drop(_close_res);
                    let _ = self.core.publish_auth_changed_current();
                    return Err(BoardError::Refused(
                        "authenticated browser session cleanup is pending; ask the owner to retry Stop or Clear"
                            .to_owned(),
                    ));
                }
                drop(close_guard);
            }
            drop(_close_res);
            return Ok(BoardReply::BrowserAction {
                result: BrowserActionResult {
                    ok: true,
                    target: BrowserTarget::Authenticated,
                    tab_ref: None,
                    open_tabs: Vec::new(),
                    url: None,
                    title: None,
                    observation: "Authenticated browser session closed (saved login preserved).".to_owned(),
                    failure: None,
                    completed_count: None,
                    failed_index: None,
                    failed_ref: None,
                    field_results: None,
                },
            });
        }

        // Atomically return the caller's existing `Active` slot OR reserve exclusive `Launching`
        // ownership BEFORE `probe_in_env` / `engine.start_in_env` (`T-1660` #1).
        let (generation, slot) =
            match self.core.auth.acquire_or_reserve_controlled(browser_root, holder).map_err(BoardError::Refused)? {
                ControlledAcquire::Existing { generation, slot } => {
                    if !reservation.is_valid() || !live_check() {
                        return Err(BoardError::Refused(
                            "authenticated browser session was stopped before command ran".to_owned(),
                        ));
                    }
                    drop(reservation);
                    (generation, slot)
                }
                ControlledAcquire::ReservedLaunch { generation, guard: launch_guard } => {
                    let profile_dir = AuthRegistry::host_profile_dir(browser_root).map_err(BoardError::Refused)?;
                    if !AuthRegistry::host_profile_exists_on_disk(browser_root).map_err(BoardError::Refused)? {
                        drop(launch_guard);
                        drop(reservation);
                        self.core.auth.set_state(BrowserAuthState::Idle, self.core.now_ms());
                        let _ = self.core.publish_auth_changed_current();
                        return Err(BoardError::Refused(
                            "saved browser profile is missing; ask the owner to reopen the CF4 browser".to_owned(),
                        ));
                    }
                    if !reservation.is_valid() || !live_check() {
                        return Err(BoardError::Refused(
                            "authenticated browser session was stopped or switched before launch".to_owned(),
                        ));
                    }
                    // `reservation` AND `launch_guard` are BOTH held across readiness check and
                    // `start_in_env`: `Stop`/`AuthOpen` invalidates `reservation`, and any competing
                    // agent holder is immediately refused BEFORE touching `<browser_root>/host-profile`.
                    let ready = self.persistent_runtime_ready(env);
                    if !reservation.is_valid() || !live_check() || !self.core.auth.is_generation_current(generation) {
                        return Err(BoardError::Refused(
                            "authenticated browser session was stopped or switched during probe".to_owned(),
                        ));
                    }
                    if let Err(detail) = ready {
                        return Err(BoardError::Refused(sanitize_error_message(&detail)));
                    }

                    let launch = BrowserLaunchRequest {
                        mode: BrowserLaunchMode::ControlledPersistent,
                        session_key: format!(
                            "auth-p{}-{generation}-{}",
                            holder.project_incarnation,
                            uuid::Uuid::new_v4().simple()
                        ),
                        profile_dir: Some(profile_dir),
                        url: None,
                    };
                    let started = self
                        .core
                        .engine
                        .start_in_env(launch, env, None)
                        .map_err(|err| BoardError::Refused(safe_authenticated_engine_error(&err).to_owned()))?;

                    if !reservation.is_valid() || !live_check() || !self.core.auth.is_generation_current(generation) {
                        let sess: Arc<dyn OwnedBrowserSession> = Arc::from(started);
                        let mut changed = false;
                        if close_and_confirm(sess.as_ref(), CONTROLLED_CLOSE_DEADLINE_MS).is_err() {
                            self.core.auth.retain_pending_cleanup(vec![sess], self.core.now_ms());
                            changed = true;
                        }
                        drop(launch_guard);
                        drop(reservation);
                        if changed {
                            let _ = self.core.publish_auth_changed_current();
                        }
                        return Err(BoardError::Refused(
                            "authenticated browser session was stopped or entered manual sign-in while starting"
                                .to_owned(),
                        ));
                    }

                    let candidate = Arc::new(ControlledSessionSlot {
                        session: Arc::from(started),
                        holder,
                        generation,
                        op_lock: Mutex::new(()),
                    });
                    let installed = self.core.auth.install_controlled_session(
                        generation,
                        launch_guard,
                        Arc::clone(&candidate),
                        self.core.now_ms(),
                    );

                    match installed {
                        Ok(installed) => {
                            if !reservation.is_valid() || !live_check() {
                                let mut changed = false;
                                if let Ok(Some((detached, close_guard))) =
                                    self.core.auth.take_controlled_if_owner(generation, holder)
                                {
                                    if close_and_confirm(detached.session.as_ref(), CONTROLLED_CLOSE_DEADLINE_MS)
                                        .is_err()
                                    {
                                        self.core.auth.retain_pending_cleanup(
                                            vec![Arc::clone(&detached.session)],
                                            self.core.now_ms(),
                                        );
                                        changed = true;
                                    }
                                    drop(close_guard);
                                }
                                drop(reservation);
                                if changed {
                                    let _ = self.core.publish_auth_changed_current();
                                }
                                return Err(BoardError::Refused(
                                "authenticated browser session was stopped or entered manual sign-in while starting"
                                    .to_owned(),
                            ));
                            }
                            drop(reservation);
                            (generation, installed)
                        }
                        Err((rejected, rejected_guard, reason)) => {
                            let mut changed = false;
                            if close_and_confirm(rejected.session.as_ref(), CONTROLLED_CLOSE_DEADLINE_MS).is_err() {
                                self.core
                                    .auth
                                    .retain_pending_cleanup(vec![Arc::clone(&rejected.session)], self.core.now_ms());
                                changed = true;
                            }
                            drop(rejected_guard);
                            drop(reservation);
                            if changed {
                                let _ = self.core.publish_auth_changed_current();
                            }
                            return Err(BoardError::Refused(reason));
                        }
                    }
                }
            };

        let redacted_inputs: Vec<&str> = match &action {
            BrowserAction::Fill { value, .. } => vec![value.as_str()],
            BrowserAction::FillFields { fields } => fields.iter().map(|f| f.value.as_str()).collect(),
            _ => Vec::new(),
        };

        let perform_res = {
            let _op = slot.op_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if !self.core.auth.is_generation_current(generation) {
                return Err(BoardError::Refused(
                    "authenticated browser session was stopped or switched before command ran".to_owned(),
                ));
            }
            slot.session.perform(&action)
        };

        // Fence late replies if owner called Stop/Open/Clear or project was removed while action was in flight.
        if !self.core.auth.is_generation_current(generation) {
            return Err(BoardError::Refused(
                "authenticated browser session was stopped while command was in flight".to_owned(),
            ));
        }

        match perform_res {
            Ok(result) => {
                let clean = sanitize_action_result(result, BrowserTarget::Authenticated, &redacted_inputs);
                if is_auth_expired_result(&clean) {
                    let _close_res =
                        self.core.start_gate.reserve_close(StartScope::HostAuth, Some(holder.project_incarnation));
                    let (expired_now, detached_opt) =
                        self.core.auth.mark_expired_if_current(generation, self.core.now_ms());
                    if let Some((detached, close_guard)) = detached_opt {
                        if close_and_confirm(detached.session.as_ref(), CONTROLLED_CLOSE_DEADLINE_MS).is_err() {
                            self.core
                                .auth
                                .retain_pending_cleanup(vec![Arc::clone(&detached.session)], self.core.now_ms());
                        }
                        drop(close_guard);
                    }
                    drop(_close_res);
                    if expired_now {
                        let _ = self.core.publish_auth_changed_current();
                    }
                }
                Ok(BoardReply::BrowserAction { result: clean })
            }
            Err(err) => {
                if is_auth_expired_error(&err) {
                    let _close_res =
                        self.core.start_gate.reserve_close(StartScope::HostAuth, Some(holder.project_incarnation));
                    let (expired_now, detached_opt) =
                        self.core.auth.mark_expired_if_current(generation, self.core.now_ms());
                    if let Some((detached, close_guard)) = detached_opt {
                        if close_and_confirm(detached.session.as_ref(), CONTROLLED_CLOSE_DEADLINE_MS).is_err() {
                            self.core
                                .auth
                                .retain_pending_cleanup(vec![Arc::clone(&detached.session)], self.core.now_ms());
                        }
                        drop(close_guard);
                    }
                    drop(_close_res);
                    if expired_now {
                        let _ = self.core.publish_auth_changed_current();
                    }
                    return Err(BoardError::Refused(
                        "authenticated browser session expired; ask the owner to reopen the CF4 browser to sign in again"
                            .to_owned(),
                    ));
                }
                if matches!(err, BrowserEngineError::SessionClosed(_) | BrowserEngineError::Cancelled(_)) {
                    let _close_res =
                        self.core.start_gate.reserve_close(StartScope::HostAuth, Some(holder.project_incarnation));
                    let mut changed = false;
                    if let Ok(Some((detached, close_guard))) =
                        self.core.auth.take_controlled_if_owner(generation, holder)
                    {
                        if close_and_confirm(detached.session.as_ref(), CONTROLLED_CLOSE_DEADLINE_MS).is_err() {
                            self.core
                                .auth
                                .retain_pending_cleanup(vec![Arc::clone(&detached.session)], self.core.now_ms());
                            changed = true;
                        }
                        drop(close_guard);
                    }
                    drop(_close_res);
                    if changed {
                        let _ = self.core.publish_auth_changed_current();
                    }
                }
                // Fixed safe error messages only in authenticated mode (zero raw vendor error relay).
                Err(BoardError::Refused(safe_authenticated_engine_error(&err).to_owned()))
            }
        }
    }
}

fn check_login_handover_supported(os: &str, env: &Env) -> Result<(), String> {
    let headless = is_headless(os, env);
    if !auth_browser_supported(os, headless) {
        return match os {
            "windows" => Err(
                "Authenticated sign-in handover is unsupported on Windows Session 0 (headless Windows service has no interactive desktop session). ConsensFlow never silently redirects remote authentication to your laptop."
                    .to_owned(),
            ),
            "macos" => Err(
                "Authenticated sign-in handover is unsupported on a headless macOS host without an interactive desktop session. ConsensFlow never silently redirects remote authentication to your laptop."
                    .to_owned(),
            ),
            other => Err(format!(
                "Authenticated sign-in handover requires an interactive desktop session on {other}. ConsensFlow never silently redirects remote authentication to your laptop."
            )),
        };
    }
    if os == "linux" && headless && viewer::find_xvnc(env).is_none() {
        return Err(viewer::XVNC_MISSING_MESSAGE.to_owned());
    }
    Ok(())
}

fn safe_authenticated_engine_error(err: &BrowserEngineError) -> &'static str {
    match err {
        BrowserEngineError::Unavailable(_) => "authenticated browser engine unavailable",
        BrowserEngineError::Unsupported(_) => "authenticated browser action unsupported",
        BrowserEngineError::Refused(_) => "authenticated browser action refused",
        BrowserEngineError::Timeout(_) => "authenticated browser session timed out",
        BrowserEngineError::Cancelled(_) => "authenticated browser session was stopped",
        BrowserEngineError::SessionClosed(_) => "authenticated browser session exited unexpectedly",
        BrowserEngineError::Internal(_) | BrowserEngineError::ManualLaunchUnconfirmed => {
            "authenticated browser action failed"
        }
    }
}

fn validate_press_action(key: &str, element_ref: Option<&str>) -> Result<(), String> {
    cf_proto::capabilities::canonicalize_browser_press_key(key)?;
    if let Some(el_ref) = element_ref {
        cf_proto::capabilities::validate_browser_element_ref(el_ref)?;
    }
    Ok(())
}

fn is_auth_expired_result(result: &BrowserActionResult) -> bool {
    !result.ok
        && result.failure.as_ref().is_some_and(|f| {
            let step = f.failing_step.to_ascii_lowercase();
            step == "auth_expired" || step.starts_with("auth_expired:") || step == "session_expired"
        })
}

fn is_auth_expired_error(err: &BrowserEngineError) -> bool {
    matches!(err, BrowserEngineError::Refused(msg) if {
        let lower = msg.to_ascii_lowercase();
        lower.contains("auth_expired") || lower.contains("session_expired")
    })
}

impl BoardRuntime {
    /// Delegates `BoardCall::BrowserRun` and `BoardCall::BrowserDiagnose` to the host's single
    /// shared [`BrowserService`]. Acquires a [`process::StartReservation`] BEFORE validating the
    /// caller's live run generation, live project incarnation, and effective
    /// `BrowserUse == ConsensFlow` (and BEFORE any `probe_in_env` call) so a concurrent `Stop`,
    /// `ProjectRemove`, or `BrowserAuthOpen` can never let a stopped/deleted caller launch or
    /// publish a browser session (`T-1639` #1, #3, `m-5229`).
    /// Invoked completely outside `self.turn` so slow browser actions never block `Stop` or
    /// concurrent board calls.
    pub(crate) fn handle_browser_call(
        &self,
        caller: &Caller,
        validated_run_gen: Option<i64>,
        project: &Project,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        let Some(project_incarnation) = self.lookup_live_project_incarnation(project) else {
            return Err(BoardError::NotFound(format!("unknown project {:?}", project.slug)));
        };
        // Reap expired pending login requests BEFORE acquiring a `StartReservation` so
        // `BoardLoginNotifier` (which acquires `BoardRuntime.turn`) never runs while a
        // `StartReservation` is held (preventing lock-order inversion with `stop_member_sessions`).
        self.browser().seed_host_env(self.env());
        let _ = self.browser().reap_expired_login_requests();

        let scope = BrowserService::start_scope_for_call(&call);
        let (member_id, task_id) = match caller {
            Caller::Person => (None, None),
            Caller::Member(member) => (Some(member.id), member.scope),
        };
        // Reserve StartGate BEFORE checking live member/run ownership so any concurrent `Stop`
        // (which clears `launched_capabilities` BEFORE calling `stop_member_sessions`) or
        // `ProjectRemove` either fails the check immediately below OR invalidates this
        // reservation and waits for drain!
        let reservation = self.browser().reserve_start(scope, Some(project_incarnation), member_id, task_id);

        let expected_run_gen = match caller {
            Caller::Member(member) => {
                // Bind strictly to the caller's authenticated `grant.run_gen` (never sampling a
                // newer restarted standing member's generation off-lock!) (`T-1660` #3).
                let Some(grant_run_gen) = validated_run_gen else {
                    return Err(BoardError::NotAllowed(
                        "a team member must invoke browser tools with a live terminal run grant".to_owned(),
                    ));
                };
                let effective_and_gen = self.caller_effective_browser_with_run(member.id, member.scope);
                let live_effective = match effective_and_gen {
                    Some((effective, live_gen)) if live_gen == grant_run_gen => Some(effective),
                    Some(_) => {
                        return Err(BoardError::Refused(format!(
                            "{}'s previous terminal run is gone: browser call refused",
                            member.name
                        )));
                    }
                    None => None,
                };
                BrowserService::authorize_member_effective_browser(caller, live_effective)?;
                Some(grant_run_gen)
            }
            Caller::Person => {
                BrowserService::authorize_member_effective_browser(caller, None)?;
                None
            }
        };

        if !self.is_project_incarnation_live(project.id, project_incarnation) {
            return Err(BoardError::NotFound(format!("unknown project {:?}", project.slug)));
        }

        let live_check = || -> bool {
            if !self.is_project_incarnation_live(project.id, project_incarnation) {
                return false;
            }
            match (caller, expected_run_gen) {
                (Caller::Member(member), Some(expected_gen)) => {
                    self.caller_effective_browser_with_run(member.id, member.scope)
                        == Some((HarnessEffectiveIntegration::ConsensFlow, expected_gen))
                }
                (Caller::Member(_), None) => false,
                (Caller::Person, _) => true,
            }
        };

        self.browser().handle_board_call_reserved(
            caller,
            project,
            project_incarnation,
            expected_run_gen,
            reservation,
            &live_check,
            call,
        )
    }
}
