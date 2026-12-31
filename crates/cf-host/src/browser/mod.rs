//! Swappable host-owned `BrowserEngine` / `OwnedBrowserSession` contract and `BrowserService`
//! coordinator (`BCU-08` — Stream A Track 2).
//!
//! `server.rs` shares ONE `Arc<BrowserService>` with `BoardRuntime`, delegates
//! `HostRequest::BrowserAuth*` and `HostRequest::BrowserViewer*` (with owner-scoped
//! [`ViewerOwner`] frame delivery and disconnect cleanup) directly here, and `board/dispatch`
//! delegates `BoardCall::BrowserRun` and `BoardCall::BrowserDiagnose` (completely off `self.turn`)
//! to [`BoardRuntime::handle_browser_call`].

pub mod auth;
pub mod diagnostics;
pub mod discovery;
mod files;
mod lifecycle;
pub mod playwright;
pub mod process;
pub mod provision;
pub mod sanitize;
mod screenshot;
mod standing;
pub mod viewer;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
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
use crate::capabilities::{auth_browser_supported, is_headless_for_host};
use crate::desktop::session_lock::{DesktopSessionLock, SessionLockGuard, BROWSER_SIGN_IN, DESKTOP_WORK};
use crate::server::HostIdentity;

use auth::{
    clear_host_profile_dir, close_all_and_partition, close_and_confirm, verify_profile_unlocked, Access, AuthRegistry,
    AuthenticatedHolder, Front, LoginResolution, PendingLoginRequest, PendingLoginRequester, ReleasedTabs,
    STANDING_CLOSE_DEADLINE_MS, TABS_CLOSE_DEADLINE_MS,
};
use diagnostics::DIAG_CLOSE_DEADLINE_MS;
use lifecycle::{OpenRefused, OpenedBy, PAUSE_FOR_OWNER};
use process::{resolve_browser_root, ActiveDiagnosticRegistry, StartGate, StartScope};
use sanitize::{
    sanitize_action_result, sanitize_error_message, sanitize_login_reason, typed_inputs, validate_http_url,
    validate_login_request_url,
};
use viewer::{interactive_viewer_available, ViewerManager};

/// Callback invoked off-lock whenever pending agent login requests resolve, expire, are dismissed,
/// or are cleared (`m-5611`). Registered via `BoardLoginNotifier` holding a `Weak<Board>` (never
/// `Weak<BoardRuntime>`) to avoid reference cycles.
pub(crate) type LoginNotifyCallback = Arc<dyn Fn(Vec<PendingLoginRequest>, LoginResolution) + Send + Sync>;

/// Default idle timeout after which unused disposable browser sessions are automatically reaped.
pub const DEFAULT_DISPOSABLE_IDLE_TIMEOUT: Duration = Duration::from_secs(600);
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
    /// The host's one CF4 browser, which belongs to its owner.
    Standing,
}

/// What the owner has to do before agents can use the CF4 browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerStep {
    /// Switch on remote debugging in this browser, once.
    Setup,
    /// Answer Chrome's question, once per start.
    Allow,
}

/// What the CF4 browser reports by itself ([`OwnedBrowserSession::next_event`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StandingEvent {
    Needs(OwnerStep),
    Connected,
    /// The owner refused, or the connection was lost. Chrome still runs.
    Disconnected,
    /// The owner closed the tab that CF4 keeps in front, or went on to another address in it.
    OwnerTab {
        key: String,
        closed: bool,
    },
    /// Chrome ended, or the session was closed.
    Ended,
}

/// The page that brings back a window the owner may have closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowPage {
    Setup,
    Blank,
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
}

/// Verified shutdown outcome returned by [`OwnedBrowserSession::close`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserShutdownState {
    Closed,
    AlreadyClosed,
    CleanupPending { detail: String },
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
    #[error("browser does not listen: {0}")]
    NotListening(String),
    #[error("browser engine error: {0}")]
    Internal(String),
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
    repair_only: AtomicBool,
}

impl ProvisionLockGuard {
    /// Creates an inert unlocked guard for mock or non-provisioning engines.
    pub fn unlocked() -> Self {
        Self { provisioning: None, provision_detail: None, repair_only: AtomicBool::new(false) }
    }

    /// Creates an armed guard that resets `provisioning` back to `false` on `Drop`.
    pub(crate) fn new(provisioning: Arc<AtomicBool>) -> Self {
        Self { provisioning: Some(provisioning), provision_detail: None, repair_only: AtomicBool::new(false) }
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

    /// Only optional diagnostics were installed. The returned probe is not a disposable self-test.
    fn mark_repair_only(&self) {
        self.repair_only.store(true, Ordering::SeqCst);
    }

    pub(crate) fn repair_only(&self) -> bool {
        self.repair_only.load(Ordering::SeqCst)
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

    /// [`Self::perform`] on the tabs opened under `scope` only, for a session several runs share.
    fn perform_in_scope(&self, _scope: u64, action: &BrowserAction) -> Result<BrowserActionResult, BrowserEngineError> {
        self.perform(action)
    }

    /// Closes the tabs opened under `scope` for good, stopping whatever runs in them.
    fn close_scope(&self, _scope: u64, _deadline_ms: u64) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// Executes one allowlisted host-private diagnostic operation with verified child teardown.
    fn diagnose(
        &self,
        kind: BrowserDiagnosticKind,
        url: Option<&str>,
    ) -> Result<BrowserDiagnosticResult, BrowserEngineError>;

    /// Waits for the next thing the CF4 browser reports. Only its one thread calls this.
    fn next_event(&self) -> StandingEvent {
        StandingEvent::Ended
    }

    /// Lets a CF4 browser that is not connected ask its owner once more.
    fn connect_again(&self) {}

    /// Puts the owner's tab `key` in front, and opens it at `url` first if it is not there.
    fn show_owner_tab(&self, _key: &str, _url: Option<&str>) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// Stops keeping the owner's tab `key` in front. It stays open.
    fn release_owner_tab(&self, _key: &str) -> Result<(), BrowserEngineError> {
        Ok(())
    }

    /// Brings the CF4 browser's window to the front, with `page` in it when there may be no window.
    fn show_window(&self, _page: Option<WindowPage>) {}

    /// The CF4 browser's process.
    fn pid(&self) -> Option<u32> {
        None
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
                persistent_browser_kind: PersistentBrowserKind::VendorSigned,
                persistent_browser_label: Some(discovery::GOOGLE_CHROME.to_owned()),
                persistent_browser_notice: None,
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

    /// Installs and self-tests the browser while the caller holds `guard`. An already Ready
    /// runtime needs only optional diagnostics and returns its existing availability probe.
    fn provision_in_env_locked(
        &self,
        _env: &Env,
        _guard: &ProvisionLockGuard,
    ) -> Result<BrowserEngineProbe, BrowserProvisionError> {
        Err(BrowserProvisionError::Failed(
            "automatic browser runtime provisioning is not supported by this browser engine".to_owned(),
        ))
    }

    /// Acquires the install lock and installs or repairs the host-private browser runtime.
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

    /// Returns non-secret persistent browser disclosure `(kind, label, notice)` for
    /// [`BrowserAuthSessionView`]. Defaults to `(None, None, None)` for synthetic mock engines so
    /// status reads do not trigger extra `probe_in_env` calls.
    fn persistent_browser_disclosure_in_env(
        &self,
        _env: &Env,
    ) -> (Option<PersistentBrowserKind>, Option<String>, Option<String>) {
        (None, None, None)
    }

    /// Checks whether this engine can open the CF4 browser in `env`. `Err` tells the owner what to do
    /// about it. Defaults to a single [`BrowserEngine::probe_in_env`] call.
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
    /// minimal/mock engines need only implement `start`.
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
/// Condvar-driven reaper thread and the CF4 browser's thread, so zero ref-cycles occur).
struct BrowserCore {
    engine: Arc<dyn BrowserEngine>,
    clock: Mutex<Arc<dyn Clock>>,
    host_env: Mutex<Option<Env>>,
    host_os: Mutex<Option<String>>,
    host_label: Mutex<Option<String>>,
    browser_root_override: Mutex<Option<PathBuf>>,
    idle_timeout: Mutex<Duration>,
    login_request_ttl: Mutex<Duration>,
    /// Active owner-scoped viewer registrations keyed by `viewer_id`.
    viewers: Mutex<HashMap<String, ViewerOwner>>,
    /// Live host-level `Xvnc` + RFB 3.8 viewer manager.
    viewer_manager: ViewerManager,
    /// The CF4 browser's slot and the pending sign-in requests.
    auth: AuthRegistry,
    /// Requesters were taken off sign-in requests, and the reaper has yet to follow that up.
    requesters_left: AtomicBool,
    /// Host-wide broadcast channel for Person-only `HostEvent::BrowserAuthChanged` updates (`m-5611`).
    auth_events: broadcast::Sender<BrowserAuthSessionView>,
    /// Weak-referenced board notification callback invoked off-lock when login requests resolve/expire/dismiss/clear.
    login_notifier: Mutex<Option<LoginNotifyCallback>>,
    /// Host-level mutex serializing every change of the CF4 browser's slot and its viewers. The guard
    /// inside keeps desktop work of every CF4 home away while there is something to protect.
    auth_op_lock: Mutex<Option<SessionLockGuard>>,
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

/// Holds the lock for changing the CF4 browser's slot. At its end desktop work may go on, unless
/// there is still something to protect.
struct AuthTransition<'a> {
    core: &'a BrowserCore,
    sign_in: std::sync::MutexGuard<'a, Option<SessionLockGuard>>,
}

impl Drop for AuthTransition<'_> {
    fn drop(&mut self) {
        if self.sign_in.is_some() && !self.core.auth.protects(self.core.now_ms()) {
            self.sign_in.take();
        }
    }
}

impl BrowserCore {
    fn auth_transition(&self) -> AuthTransition<'_> {
        AuthTransition {
            core: self,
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

    // Only the blocking browser handler waits. Holding auth_op_lock prevents
    // new admissions. A worker retiring during sign-in never needs that lock.
    fn interrupt_desktop_before_login(&self, transition: &mut AuthTransition<'_>) -> bool {
        let _ = self.desktop_interrupt.send(());
        let Ok(count) = self.desktop_workers.lock() else { return false };
        if !self
            .desktop_drained
            .wait_timeout_while(count, START_DRAIN_WAIT, |n| *n != 0)
            .is_ok_and(|(count, _)| *count == 0)
        {
            return false;
        }
        // A worker in a different CF4 home cannot be interrupted through
        // this BrowserCore. Refuse before launch until its OS guard clears.
        if transition.sign_in.is_none() {
            *transition.sign_in = self.session_lock().try_sign_in_interlock(BROWSER_SIGN_IN);
        }
        transition.sign_in.is_some()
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

    fn auth_status_view(&self, env: &Env, viewer_avail: bool, viewer_active: bool) -> BrowserAuthSessionView {
        let effective = self.env_with_browser_root(env);
        let (kind, label, notice) = self.engine.persistent_browser_disclosure_in_env(&effective);
        let host_label = self.effective_host_label();
        self.auth.status_view(self.now_ms(), &host_label, viewer_avail, viewer_active, kind, label, notice)
    }

    fn current_auth_status(&self) -> BrowserAuthSessionView {
        let env = self.effective_env();
        let viewer_avail = interactive_viewer_available(&self.effective_host_os(), &env);
        self.auth_status_view(&env, viewer_avail, self.viewer_manager.has_active_viewer())
    }

    /// Acquires `auth_publish_lock`, computes a fresh [`BrowserAuthSessionView`] snapshot right
    /// then, broadcasts it on `self.auth_events`, and returns that exact fresh snapshot.
    ///
    /// Lock ordering: MUST ONLY be called AFTER `auth_op_lock` and `auth.entry` are dropped.
    fn publish_auth_changed(&self, env: &Env, viewer_avail: bool) -> BrowserAuthSessionView {
        let _publish_guard = self.auth_publish_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let viewer_active = self.viewer_manager.has_active_viewer();
        let view = self.auth_status_view(env, viewer_avail, viewer_active);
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
        let viewer_avail = interactive_viewer_available(&self.effective_host_os(), &env);
        self.publish_auth_changed(&env, viewer_avail)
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

    /// Removes expired pending login requests, publishes a fresh `BrowserAuthChanged`, and notifies
    /// all waiting requesters via board notes. Must NEVER be called while holding `auth_op_lock`,
    /// `auth.entry`, `auth_publish_lock`, or any `StartReservation`.
    fn reap_expired_login_requests(&self) -> usize {
        let expired = self.auth.take_expired_login_requests(self.now_ms());
        let count = expired.len();
        if count > 0 {
            self.release_finished_front();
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
        let now_ms = self.now_ms();
        let login_req_min = self.auth.next_login_request_expiry(now_ms);

        [disp_min, login_req_min, self.auth.pause_left(now_ms)].into_iter().flatten().min()
    }
}

#[derive(Default)]
struct ReaperState {
    shutdown: bool,
    wake_seq: u64,
}

/// What one reaper thread listens to. The next thread gets another one, so that a start while the
/// last thread is being stopped does not keep that one going.
#[derive(Default)]
struct ReaperSignal {
    state: Mutex<ReaperState>,
    changed: Condvar,
}

impl ReaperSignal {
    fn state(&self) -> MutexGuard<'_, ReaperState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn wake(&self) {
        let mut state = self.state();
        state.wake_seq = state.wake_seq.saturating_add(1);
        self.changed.notify_all();
    }

    fn shut_down(&self) {
        self.state().shutdown = true;
        self.changed.notify_all();
    }
}

#[derive(Default)]
struct BackgroundReaper {
    running: Mutex<Option<(Arc<ReaperSignal>, std::thread::JoinHandle<()>)>>,
}

impl BackgroundReaper {
    fn running(&self) -> MutexGuard<'_, Option<(Arc<ReaperSignal>, std::thread::JoinHandle<()>)>> {
        self.running.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn ensure_started(&self, core: &Arc<BrowserCore>) {
        let mut running = self.running();
        if let Some((signal, _)) = &*running {
            signal.wake();
            return;
        }
        let weak: Weak<BrowserCore> = Arc::downgrade(core);
        let signal = Arc::new(ReaperSignal::default());
        let heard = Arc::clone(&signal);
        if let Ok(handle) = std::thread::Builder::new().name("cf-browser-reaper".to_owned()).spawn(move || {
            reaper_loop(&weak, &heard);
        }) {
            *running = Some((signal, handle));
        }
    }

    fn notify(&self) {
        if let Some((signal, _)) = &*self.running() {
            signal.wake();
        }
    }

    /// Ends the thread and waits for that. Others may start the next one meanwhile.
    fn stop(&self) {
        let running = self.running().take();
        if let Some((signal, handle)) = running {
            signal.shut_down();
            let _ = handle.join();
        }
    }
}

fn reaper_loop(weak: &Weak<BrowserCore>, signal: &ReaperSignal) {
    loop {
        let seq_before = {
            let state = signal.state();
            if state.shutdown {
                return;
            }
            state.wake_seq
        };

        let Some(core) = weak.upgrade() else {
            return;
        };
        if core.requesters_left.swap(false, Ordering::SeqCst) {
            core.release_finished_front();
            let _ = core.publish_auth_changed_current();
        }
        let _ = core.reap_idle_sessions();
        let _ = core.reap_expired_login_requests();
        if core.auth.take_ended_pause(core.now_ms()) {
            // Its end lets desktop agents go on.
            drop(core.auth_transition());
        }

        let wait =
            core.next_reap_wait().map_or(MAX_REAPER_SLEEP, |d| d.max(Duration::from_millis(5)).min(MAX_REAPER_SLEEP));
        drop(core);

        let state = signal.state();
        if !state.shutdown && state.wake_seq == seq_before {
            drop(signal.changed.wait_timeout(state, wait).unwrap_or_else(std::sync::PoisonError::into_inner));
        }
    }
}

/// Host-scoped coordinator for isolated browser sessions, the owner's CF4 browser, Layer 3 host-private diagnostics, and owner-scoped headless interactive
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
    interlock: Option<SessionLockGuard>,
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
        // Its thread waits for the browser's end.
        self.stop_standing_browser();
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
                login_request_ttl: Mutex::new(DEFAULT_LOGIN_REQUEST_TTL),
                viewers: Mutex::new(HashMap::new()),
                viewer_manager: ViewerManager::new(),
                auth: AuthRegistry::default(),
                requesters_left: AtomicBool::new(false),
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
            reaper: BackgroundReaper::default(),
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
        self.core.auth.permits_desktop(self.core.now_ms()) && self.core.session_lock().sign_in_clear()
    }

    pub(crate) fn try_desktop_worker(&self) -> Option<(DesktopWorker, broadcast::Receiver<()>)> {
        let _transition = self.core.auth_op_lock.try_lock().ok()?;
        if !self.core.auth.permits_desktop(self.core.now_ms()) {
            return None;
        }
        let interlock = self.core.session_lock().try_sign_in_interlock(DESKTOP_WORK)?;
        *self.core.desktop_workers.try_lock().ok()? += 1;
        let worker = DesktopWorker { core: Arc::clone(&self.core), interlock: Some(interlock) };
        Some((worker, self.core.desktop_interrupt.subscribe()))
    }

    /// The process of the CF4 browser, whose windows desktop agents never see.
    pub(crate) fn browser_pid(&self) -> Option<u32> {
        self.core.auth.browser_pid()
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

    /// Takes requesters that are gone off their sign-in requests, without a note: nobody reads it. The
    /// caller may hold the board's turn, and the browser can take seconds to let go of the page of a
    /// request that ends with them, so the reaper does that and tells the owner.
    fn forget_login_requesters(&self, is_gone: impl Fn(&PendingLoginRequester) -> bool) {
        if self.core.auth.remove_login_requesters_where(self.core.now_ms(), is_gone) {
            self.core.requesters_left.store(true, Ordering::SeqCst);
            self.reaper.ensure_started(&self.core);
        }
    }

    /// Removes pending login requesters belonging to `project_id` without sending wake notes
    /// (called on `ProjectClose`, `ProjectRemove`, and `ProjectArchive`).
    pub(crate) fn remove_login_requesters_for_project(&self, project_id: i64) {
        self.forget_login_requesters(|r| r.project_id == project_id);
    }

    /// Removes pending login requesters belonging to `(project_id, task_id)` without sending wake
    /// notes (called on `TaskCancel`, `TaskAccept`, and `TaskDelete`).
    pub(crate) fn remove_login_requesters_for_task(&self, project_id: i64, task_id: i64) {
        self.forget_login_requesters(|r| r.project_id == project_id && r.task_id == Some(task_id));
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

    /// Returns the disposable self-test after a full install, or the availability probe
    /// for an already Ready runtime when `guard.repair_only()`.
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

    /// Acquires the install lock and installs or repairs the host-private browser runtime.
    pub fn provision_in_env(&self, env: &Env) -> Result<BrowserEngineProbe, BrowserProvisionError> {
        let guard = self.acquire_provision_lock()?;
        self.provision_in_env_locked(env, &guard)
    }

    fn env_with_browser_root(&self, env: &Env) -> Env {
        self.core.env_with_browser_root(env)
    }

    pub(crate) fn seed_host_env(&self, env: &Env) {
        let mut guard = self.core.host_env.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_none() {
            *guard = Some(env.clone());
        }
    }

    /// Authorizes a caller against its launched effective `BrowserUse` integration:
    /// - A `Caller::Member` MUST have launched with `Some(HarnessEffectiveIntegration::ConsensFlow)`;
    ///   otherwise returns `Err(BoardError::Refused(...))`.
    /// - `Caller::Person` is allowed directly.
    pub(crate) fn authorize_member_effective_browser(
        caller: &Caller,
        effective_browser: Option<HarnessEffectiveIntegration>,
    ) -> Result<(), BoardError> {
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
    /// and non-blocking `RequestLogin` calls stay independent of the CF4 browser while
    /// `Authenticated` runs and diagnostics fence and drain cleanly with its Stop.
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
    /// `engine.probe_in_env` so a concurrent `Stop` / `ProjectRemove` / `BrowserAuthStop` always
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
    /// Preserves `<browser_root>/host-profile` on disk, and closes only this project's tabs in the
    /// CF4 browser (`m-5229`).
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

        self.close_tabs_of(|holder| holder.project_incarnation == project_incarnation);
        self.forget_login_requesters(|r| r.project_incarnation == project_incarnation);

        let (_, diag_pending) = self.core.diagnostics.stop_project_incarnation(
            project_incarnation,
            DIAG_CLOSE_DEADLINE_MS,
            &self.core.start_gate,
        );
        if let Some(detail) = diag_pending {
            tracing::warn!(project_incarnation, %detail, "diagnostic teardown still pending while removing project");
        }
    }

    /// Takes the runs that `leaves` off the CF4 browser and closes their tabs. The browser stays open.
    /// Returns whether there were any.
    fn close_tabs_of(&self, leaves: impl Fn(&AuthenticatedHolder) -> bool) -> bool {
        let Some(ReleasedTabs { session, scopes }) = self.core.auth.release(leaves) else {
            return false;
        };
        for scope in scopes {
            // Nobody asks for these tabs again, so one that fails to close must not spare the rest.
            match session.close_scope(scope, TABS_CLOSE_DEADLINE_MS) {
                Ok(()) | Err(BrowserEngineError::SessionClosed(_) | BrowserEngineError::Cancelled(_)) => {}
                Err(detail) => tracing::warn!(%detail, "tabs of a run that left the CF4 browser may still be open"),
            }
        }
        true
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

        let is_same_run = |member: Option<i64>, task: Option<i64>| {
            member == Some(member_id) && (task_id.is_none() || task == task_id)
        };
        if self.close_tabs_of(|holder| is_same_run(holder.member_id, holder.task_id)) {
            stopped += 1;
        }
        self.forget_login_requesters(|r| is_same_run(r.member_id, r.task_id));

        stopped += self.core.diagnostics.stop_member(member_id, task_id, DIAG_CLOSE_DEADLINE_MS, &self.core.start_gate);
        stopped
    }

    /// Stops and verifies teardown of all active browser sessions, the CF4 browser, diagnostic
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

        stopped += self.stop_standing_browser();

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

    /// Ends the CF4 browser, and any whose end was not confirmed before. Returns how many there were.
    fn stop_standing_browser(&self) -> usize {
        let _transition = self.core.auth_transition();
        self.end_standing_browser().0
    }

    /// Ends the CF4 browser under the transition lock of the caller. What does not end is kept, so
    /// that the next Stop or Clear tries again. Returns how many there were, and what went wrong.
    fn end_standing_browser(&self) -> (usize, Vec<String>) {
        let sessions = self.core.auth.take_for_closing(self.core.now_ms());
        let count = sessions.len();
        let (unclosed, errors) = close_all_and_partition(sessions, STANDING_CLOSE_DEADLINE_MS);
        self.core.auth.retain_pending_cleanup(unclosed, self.core.now_ms());
        self.core.auth.closed(self.core.now_ms());
        (count, errors)
    }

    /// Reaps confirmed stale owned browser/viewer processes recorded in `data_dir` from an earlier
    /// crashed host run using PID + start-identity verification (never kills unrelated processes).
    pub fn reconcile_orphans(&self, data_dir: &Path) -> usize {
        let _transition = self.core.auth_transition();
        process::reconcile_orphans(data_dir)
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
    /// cleanup) so any interactive viewer owned by `conn_id` ends. The CF4 browser goes on.
    pub fn on_client_disconnect(&self, conn_id: u64) -> Vec<String> {
        #[cfg(all(test, unix))]
        {
            self.core.observed_disconnects.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(conn_id);
        }
        let stopped_rfb = self.core.viewer_manager.stop_for_conn(conn_id);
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

        if !removed.is_empty() {
            self.core.auth.touch_updated_at(self.core.now_ms());
            let _ = self.core.publish_auth_changed_current();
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

    /// Ends the CF4 browser with its viewers and display, and every page check, and waits for the
    /// calls that were just starting one. Leaves independent `BrowserTarget::Isolated` sessions
    /// alone. The caller holds the transition lock.
    fn drain_host_auth(&self) -> Result<(), String> {
        self.core.start_gate.bump_host_auth();
        let (_, mut errors) = self.end_standing_browser();
        errors.extend(self.core.stop_host_viewer_and_display());
        errors.extend(self.core.diagnostics.stop_host_diagnostics(DIAG_CLOSE_DEADLINE_MS).1);

        if !self.core.start_gate.wait_host_auth_drained(START_DRAIN_WAIT) {
            errors.push("an in-flight browser session start did not drain within deadline".to_owned());
        }
        // A page check that was starting registers right before it gives up its reservation.
        errors.extend(self.core.diagnostics.stop_host_diagnostics(DIAG_CLOSE_DEADLINE_MS).1);
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    /// Handles owner-only host-level `HostRequest::BrowserAuth*`, `HostRequest::BrowserLogin*`,
    /// and `HostRequest::BrowserViewer*` requests delegated from `server.rs`. For
    /// `BrowserViewerStart`, `BrowserViewerInput`, and `BrowserViewerStop`, `server.rs` supplies
    /// `viewer_owner = Some(ViewerOwner { conn_id, event_tx })` so owner-scoped binding and
    /// disconnect cleanup stay enforced.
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
        let current_view =
            || self.core.auth_status_view(env, viewer_avail, self.core.viewer_manager.has_active_viewer());

        match req {
            HostRequest::BrowserAuthStatus => {
                let _ = self.core.reap_expired_login_requests();
                if let Err(msg) = AuthRegistry::host_profile_dir(&browser_root) {
                    return HostResponse::Error { code: "invalid-profile-path".to_owned(), message: msg };
                }
                HostResponse::BrowserAuth { session: current_view() }
            }
            HostRequest::BrowserAuthOpen { request_id } => {
                let _ = self.core.reap_expired_login_requests();
                let front = match request_id {
                    Some(id) => {
                        self.core.auth.pending_login_for_id(id.trim()).map(Front::Login).ok_or(OpenRefused::RequestGone)
                    }
                    None => Ok(self.core.auth.front().unwrap_or(Front::Own)),
                };
                let request_id = front.as_ref().ok().map(|front| front.key().to_owned());
                let opened = front.and_then(|front| self.core.open_browser(OpenedBy::Owner, Some(front), env));
                self.reaper.ensure_started(&self.core);
                match opened {
                    Ok(()) => HostResponse::BrowserAuth { session: self.core.publish_auth_changed(env, viewer_avail) },
                    Err(refused) => {
                        let (code, message) = refused.for_owner();
                        if let Some(id) = request_id {
                            self.core.auth.set_login_request_open_error_by_id(
                                &id,
                                Some(message.clone()),
                                self.core.now_ms(),
                            );
                        }
                        let _ = self.core.publish_auth_changed(env, viewer_avail);
                        HostResponse::Error { code: code.to_owned(), message }
                    }
                }
            }
            HostRequest::BrowserAuthStop => {
                let _ = self.core.reap_expired_login_requests();
                let drained = {
                    let _transition = self.core.auth_transition();
                    self.drain_host_auth()
                };
                let session = self.core.publish_auth_changed(env, viewer_avail);
                match drained {
                    Ok(()) => HostResponse::BrowserAuth { session },
                    Err(detail) => HostResponse::Error {
                        code: "browser-cleanup-pending".to_owned(),
                        message: format!("browser stop cleanup pending: {detail}"),
                    },
                }
            }
            HostRequest::BrowserAuthClear => {
                let _ = self.core.reap_expired_login_requests();
                let cleared = {
                    let _transition = self.core.auth_transition();
                    self.clear_standing_browser(&browser_root)
                };
                let session = self.core.publish_auth_changed(env, viewer_avail);
                let cleared = match cleared {
                    Ok(cleared) => cleared,
                    Err((code, message)) => return HostResponse::Error { code: code.to_owned(), message },
                };
                self.core.notify_login_requests(cleared, LoginResolution::Cleared);
                match files::clear_downloads(&browser_root) {
                    Ok(()) => HostResponse::BrowserAuth { session },
                    Err(why) => HostResponse::Error {
                        code: "browser-downloads-kept".to_owned(),
                        message: format!(
                            "the saved sign-ins were cleared, but files downloaded in the CF4 browser are still there: {why}"
                        ),
                    },
                }
            }
            HostRequest::BrowserLoginDone { request_id } | HostRequest::BrowserLoginDismiss { request_id }
                if request_id.trim().is_empty() =>
            {
                HostResponse::Error {
                    code: "invalid-request".to_owned(),
                    message: "login request_id must not be empty".to_owned(),
                }
            }
            HostRequest::BrowserLoginDone { request_id } => {
                let _ = self.core.reap_expired_login_requests();
                if self.core.auth.state() != BrowserAuthState::Ready {
                    return HostResponse::Error {
                        code: "browser-not-connected".to_owned(),
                        message: "Agents cannot use the CF4 browser yet. Connect it first, then choose Done."
                            .to_owned(),
                    };
                }
                self.finish_login_request(&request_id, LoginResolution::Completed);
                HostResponse::BrowserAuth { session: current_view() }
            }
            HostRequest::BrowserLoginDismiss { request_id } => {
                let _ = self.core.reap_expired_login_requests();
                self.finish_login_request(&request_id, LoginResolution::Dismissed);
                HostResponse::BrowserAuth { session: current_view() }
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

                // The remote viewer shows the private display of a headless Linux host.
                let headless = is_headless_for_host(&identity.os, env);
                if identity.os != "linux" || !headless {
                    return HostResponse::Error {
                        code: "viewer-unavailable".to_owned(),
                        message: format!(
                            "Interactive remote Xvnc browser viewer is only required on headless Linux hosts (current host OS: {}, headless: {headless}).",
                            identity.os
                        ),
                    };
                }
                let started = {
                    let mut transition = self.core.auth_transition();
                    if self.core.auth.session().is_none() {
                        return HostResponse::Error {
                            code: "browser-not-open".to_owned(),
                            message: "Open the CF4 browser on this host first.".to_owned(),
                        };
                    }
                    self.core.pause_desktop(&mut transition, PAUSE_FOR_OWNER);
                    self.core.viewer_manager.start_viewer(cols, rows, &browser_root, env, owner.clone())
                };
                match started {
                    Ok((view, replaced_ids)) => {
                        for old_id in replaced_ids {
                            self.unregister_viewer(&old_id);
                        }
                        self.register_viewer(view.viewer_id.clone(), owner);
                        self.reaper.ensure_started(&self.core);
                        self.core.auth.touch_updated_at(self.core.now_ms());
                        let _ = self.core.publish_auth_changed(env, viewer_avail);
                        HostResponse::BrowserViewer { session: view }
                    }
                    Err((code, message)) => HostResponse::Error { code, message },
                }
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
                        let _ = self.core.publish_auth_changed(env, viewer_avail);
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

    /// Ends the CF4 browser and deletes its saved profile, with every sign-in and Chrome's own
    /// switch. Returns the sign-in requests that are over with it. The caller holds the transition
    /// lock.
    fn clear_standing_browser(&self, browser_root: &Path) -> Result<Vec<PendingLoginRequest>, (&'static str, String)> {
        self.drain_host_auth().map_err(|detail| {
            (
                "browser-cleanup-pending",
                format!("refusing to clear profile while browser processes are still stopping: {detail}"),
            )
        })?;
        let invalid = |why| ("invalid-profile-path", why);
        let profile_dir = AuthRegistry::host_profile_dir(browser_root).map_err(invalid)?;
        verify_profile_unlocked(&profile_dir).map_err(|why| ("profile-locked", why))?;
        clear_host_profile_dir(browser_root).map_err(invalid)?;
        Ok(self.core.auth.cleared(self.core.now_ms()))
    }

    /// The owner is done with one sign-in request. The browser and the page stay open. A request that
    /// is over already changes nothing.
    fn finish_login_request(&self, request_id: &str, resolution: LoginResolution) {
        if let Some(finished) = self.core.auth.take_login_request(request_id.trim(), self.core.now_ms()) {
            self.core.release_finished_front();
            let _ = self.core.publish_auth_changed_current();
            self.core.notify_login_requests(vec![finished], resolution);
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
    /// concurrent `Stop` / `ProjectRemove` / `BrowserAuthStop` during `probe_in_env` never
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
        let _ = self.reap_idle_sessions();
        let (member_id, task_id) = match caller {
            Caller::Person => (None, None),
            Caller::Member(member) => (Some(member.id), member.scope),
        };
        let env = self.effective_env();
        let browser_root = self.browser_root_in(&env);

        match call {
            BoardCall::BrowserRun { target: _, action: BrowserAction::RequestLogin { url, reason } } => self
                .handle_request_login(caller, project, project_incarnation, reservation, live_check, &env, url, reason),
            BoardCall::BrowserRun { target, action } => {
                let action = validated_action(action, target, &browser_root).map_err(BoardError::Refused)?;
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

                let result = diagnostics::run_diagnostic(
                    self.core.engine.as_ref(),
                    &self.core.diagnostics,
                    reservation,
                    live_check,
                    &env,
                    project_incarnation,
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

    /// Asks the owner to sign in for an agent, and answers at once. The agent keeps its tabs.
    #[allow(clippy::too_many_arguments)]
    fn handle_request_login(
        &self,
        caller: &Caller,
        project: &Project,
        project_incarnation: u64,
        reservation: process::StartReservation,
        live_check: &dyn Fn() -> bool,
        env: &Env,
        url: String,
        reason: String,
    ) -> Result<BoardReply, BoardError> {
        let (valid_url, origin) = validate_login_request_url(&url).map_err(BoardError::Refused)?;
        let clean_reason = sanitize_login_reason(&reason).map_err(BoardError::Refused)?;
        check_login_handover_supported(&self.core.effective_host_os(), env).map_err(BoardError::Refused)?;

        if !reservation.is_valid() || !live_check() {
            return Err(BoardError::Refused("login request was cancelled because the run was stopped".to_owned()));
        }

        let (member_id, member_name, task_id) = match caller {
            Caller::Person => (None, "person".to_owned(), None),
            Caller::Member(member) => (Some(member.id), member.name.clone(), member.scope),
        };
        let requester = PendingLoginRequester {
            project_id: project.id,
            project_incarnation,
            project_slug: project.slug.clone(),
            member_id,
            member_name,
            task_id,
            reason: clean_reason,
            url: valid_url,
        };
        let ttl = *self.core.login_request_ttl.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let request_id = self
            .core
            .auth
            .register_login_request(self.core.now_ms(), ttl, origin.clone(), requester)
            .map_err(BoardError::Refused)?;
        // From here on the end of this run takes the request away again.
        drop(reservation);

        let opened = match self.core.auth.pending_login_for_id(&request_id) {
            Some(request) => self.core.open_browser(OpenedBy::Agent(&|| true), Some(Front::Login(request)), env),
            None => Err(OpenRefused::RequestGone),
        };
        self.reaper.ensure_started(&self.core);
        let (observation, open_error) = match opened {
            // The owner has a card, and the page as soon as the browser is connected.
            Ok(()) | Err(OpenRefused::WaitsForOwner | OpenRefused::RequestGone) => (
                format!(
                    "Sign-in requested for {origin}. The owner of this host has been asked; you will receive a board note when sign-in completes, is dismissed, or expires (then verify access with open and inspect). You may continue unrelated work in the meantime."
                ),
                None,
            ),
            Err(refused @ OpenRefused::NoBrowser(_)) => {
                let (_, why) = refused.for_owner();
                (format!("Sign-in requested for {origin}. {}", lifecycle::NO_BROWSER_FOR_AGENTS), Some(why))
            }
            Err(refused) => {
                let (_, why) = refused.for_owner();
                (
                    format!(
                        "Sign-in requested for {origin}, but opening the CF4 browser on this host failed ({why}). The error is shown to the host owner in For You; you will receive a board note when sign-in completes, is dismissed, or expires."
                    ),
                    Some(why),
                )
            }
        };
        if open_error.is_some() {
            self.core.auth.set_login_request_open_error_by_id(&request_id, open_error, self.core.now_ms());
        }
        let _ = self.core.publish_auth_changed_current();

        Ok(BoardReply::BrowserAction {
            result: BrowserActionResult {
                ok: true,
                target: BrowserTarget::Authenticated,
                url: Some(origin),
                observation,
                ..BrowserActionResult::default()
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
                    observation: "Isolated browser session closed.".to_owned(),
                    ..BrowserActionResult::default()
                },
            });
        }

        let slot = self.get_or_start_disposable(&key, reservation, live_check, env)?;
        let perform_res = {
            let _op = slot.op_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            *slot.last_used.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Instant::now();
            slot.session.perform(&action)
        };
        *slot.last_used.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Instant::now();

        match perform_res {
            Ok(result) => {
                let clean = sanitize_action_result(result, BrowserTarget::Isolated, &typed_inputs(&action));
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
        env: &Env,
        action: BrowserAction,
    ) -> Result<BoardReply, BoardError> {
        if matches!(action, BrowserAction::CloseSession) {
            drop(reservation);
            self.close_tabs_of(|current| *current == holder);
            return Ok(BoardReply::BrowserAction {
                result: BrowserActionResult {
                    ok: true,
                    target: BrowserTarget::Authenticated,
                    observation: "Your tabs in the CF4 browser are closed. The saved login stays.".to_owned(),
                    ..BrowserActionResult::default()
                },
            });
        }

        let still_wanted = || reservation.is_valid() && live_check();
        let access = loop {
            match self.core.auth.access(holder, &still_wanted) {
                Access::Given(access) => break access,
                Access::OpenIt => {
                    let opened = self.core.open_browser(OpenedBy::Agent(&still_wanted), None, env);
                    self.reaper.ensure_started(&self.core);
                    opened.map_err(|refused| BoardError::Refused(refused.for_agent()))?;
                }
                Access::Refused(why) => return Err(BoardError::Refused(why.to_owned())),
            }
        };
        // Whoever stops this run waits for the reservation, and then closes the tabs it got.
        drop(reservation);
        let perform_res = {
            let _op = access.op_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if !self.core.auth.is_access_current(&access) {
                return Err(BoardError::Refused(
                    "authenticated browser session was stopped or switched before command ran".to_owned(),
                ));
            }
            access.session.perform_in_scope(access.scope, &action)
        };

        // Fence late replies if the owner stopped the browser or this run was stopped meanwhile.
        if !self.core.auth.is_access_current(&access) {
            return Err(BoardError::Refused(
                "authenticated browser session was stopped while command was in flight".to_owned(),
            ));
        }

        match perform_res {
            Ok(result) => {
                let clean = sanitize_action_result(result, BrowserTarget::Authenticated, &typed_inputs(&action));
                Ok(BoardReply::BrowserAction { result: clean })
            }
            // Fixed safe error messages only in authenticated mode (zero raw vendor error relay).
            Err(err) => Err(BoardError::Refused(safe_authenticated_engine_error(&err).to_owned())),
        }
    }
}

fn check_login_handover_supported(os: &str, env: &Env) -> Result<(), String> {
    let headless = is_headless_for_host(os, env);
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
        BrowserEngineError::Unavailable(_) | BrowserEngineError::NotListening(_) => {
            "authenticated browser engine unavailable"
        }
        BrowserEngineError::Unsupported(_) => "authenticated browser action unsupported",
        BrowserEngineError::Refused(_) => "authenticated browser action refused",
        BrowserEngineError::Timeout(_) => "authenticated browser session timed out",
        BrowserEngineError::Cancelled(_) => "authenticated browser session was stopped",
        BrowserEngineError::SessionClosed(_) => "authenticated browser session exited unexpectedly",
        BrowserEngineError::Internal(_) => "authenticated browser action failed",
    }
}

fn validate_press_action(key: &str, element_ref: Option<&str>) -> Result<(), String> {
    cf_proto::capabilities::canonicalize_browser_press_key(key)?;
    if let Some(el_ref) = element_ref {
        cf_proto::capabilities::validate_browser_element_ref(el_ref)?;
    }
    Ok(())
}

/// Refuses an action this host should not start, and makes upload paths whole.
fn validated_action(
    action: BrowserAction,
    target: BrowserTarget,
    browser_root: &Path,
) -> Result<BrowserAction, String> {
    match &action {
        BrowserAction::Open { url, .. } => {
            validate_http_url(url)?;
        }
        BrowserAction::Press { key, element_ref } => validate_press_action(key, element_ref.as_deref())?,
        BrowserAction::FillFields { fields } => {
            if target == BrowserTarget::Authenticated {
                return Err("fillFields is only supported on isolated browser sessions; use single-field fill on \
                            authenticated sessions"
                    .to_owned());
            }
            cf_proto::capabilities::validate_browser_fill_fields(fields)?;
        }
        BrowserAction::Scroll { amount: Some(amount), .. } => {
            cf_proto::capabilities::validate_browser_scroll_amount(*amount)?;
        }
        BrowserAction::Upload { element_ref, paths } => {
            let paths = files::readable_upload_paths(paths, browser_root)?;
            return Ok(BrowserAction::Upload { element_ref: element_ref.clone(), paths });
        }
        _ => {}
    }
    Ok(action)
}

impl BoardRuntime {
    /// Delegates `BoardCall::BrowserRun` and `BoardCall::BrowserDiagnose` to the host's single
    /// shared [`BrowserService`]. Acquires a [`process::StartReservation`] BEFORE validating the
    /// caller's live run generation, live project incarnation, and effective
    /// `BrowserUse == ConsensFlow` (and BEFORE any `probe_in_env` call) so a concurrent `Stop`,
    /// `ProjectRemove`, or `BrowserAuthStop` can never let a stopped/deleted caller launch or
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
