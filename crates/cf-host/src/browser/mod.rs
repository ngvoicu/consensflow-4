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
pub mod playwright;
pub mod process;
pub mod sanitize;
pub mod viewer;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_engine::{BoardError, Caller};
use cf_ledger::Project;
use cf_proto::{
    BoardCall, BoardReply, BrowserAction, BrowserActionResult, BrowserAuthState, BrowserDiagnosticKind,
    BrowserDiagnosticResult, BrowserTarget, HarnessEffectiveIntegration, HostErrorCode, HostEvent, HostRequest,
    HostResponse,
};
use thiserror::Error;
use tokio::sync::mpsc;

pub use playwright::{PlaywrightEngineConfig, PlaywrightLibraryEngine};

use crate::board::BoardRuntime;
use crate::server::HostIdentity;

use auth::{
    auth_browser_supported, clear_profile_dir, close_all_and_partition, close_and_confirm, ensure_profile_dir,
    is_headless_host, verify_profile_unlocked, AuthRegistry, ControlledSessionSlot, CONTROLLED_CLOSE_DEADLINE_MS,
    MANUAL_CLOSE_DEADLINE_MS,
};
use diagnostics::DIAG_CLOSE_DEADLINE_MS;
use process::{resolve_browser_root, ActiveDiagnosticRegistry, StartGate};
use sanitize::{sanitize_action_result, sanitize_error_message, validate_http_url, validate_project_slug};
use viewer::{interactive_viewer_available, ViewerManager, DEFAULT_VIEWER_HEIGHT, DEFAULT_VIEWER_WIDTH};

/// Default idle timeout after which unused disposable browser sessions are automatically reaped.
pub const DEFAULT_DISPOSABLE_IDLE_TIMEOUT: Duration = Duration::from_secs(600);
/// Default watchdog timeout for unattached headless `AwaitingLogin` (`Xvnc` + `ManualOnly`)
/// sessions when the owner disconnects before calling `BrowserViewerStart`.
pub const DEFAULT_AWAITING_LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
/// Bounded wait during `BrowserAuthResume` to observe a manual browser's own clean exit (no SIGKILL).
const MANUAL_CLEAN_EXIT_WAIT_MS: u64 = 500;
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
    pub project_slug: String,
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

    /// Checks whether a manual sign-in session exited cleanly on its own (exit status 0) within
    /// `timeout_ms` WITHOUT sending termination signals. Defaults to `CleanZero` for synthetic
    /// mock sessions; real [`ManualBrowserSession`] inspects `child.try_wait()` non-destructively.
    fn wait_clean_exit(&self, _timeout_ms: u64) -> Result<CleanExitStatus, BrowserEngineError> {
        Ok(CleanExitStatus::CleanZero)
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
    project_id: i64,
    member_id: Option<i64>,
    task_id: Option<i64>,
}

struct DisposableSlot {
    project_slug: String,
    session: Arc<dyn OwnedBrowserSession>,
    op_lock: Mutex<()>,
    last_used: Mutex<Instant>,
    last_url: Mutex<Option<String>>,
}

struct PendingDisposable {
    project_slug: String,
    key: SessionOwnerKey,
    session: Arc<dyn OwnedBrowserSession>,
}

/// Shared inner state held by [`BrowserService`] (and weakly referenced by the background
/// Condvar-driven idle / unattached-`AwaitingLogin` reaper thread so zero ref-cycles occur).
struct BrowserCore {
    engine: Arc<dyn BrowserEngine>,
    host_env: Mutex<Option<Env>>,
    browser_root_override: Mutex<Option<PathBuf>>,
    idle_timeout: Mutex<Duration>,
    awaiting_login_timeout: Mutex<Duration>,
    /// Active owner-scoped viewer registrations keyed by `viewer_id`.
    viewers: Mutex<HashMap<String, ViewerOwner>>,
    /// Live `Xvnc` + RFB 3.8 viewer manager.
    viewer_manager: ViewerManager,
    /// Per-project authenticated handover registry.
    auth: AuthRegistry,
    /// Per-project mutex serializing owner lifecycle transitions (`AuthOpen`, `AuthResume`,
    /// `AuthStop`, `AuthClear`, `ViewerStart`, disconnect/watchdog teardown).
    project_op_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// Parallel isolated disposable sessions keyed by `(project_id, member_id, task_id)`.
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

impl BrowserCore {
    fn project_transition_lock(&self, project_slug: &str) -> Arc<Mutex<()>> {
        let mut map = self.project_op_locks.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(map.entry(project_slug.to_owned()).or_insert_with(|| Arc::new(Mutex::new(()))))
    }

    fn retain_pending_disposable(
        &self,
        project_slug: &str,
        key: SessionOwnerKey,
        session: Arc<dyn OwnedBrowserSession>,
    ) {
        self.pending_disposable_cleanup
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(PendingDisposable { project_slug: project_slug.to_owned(), key, session });
    }

    /// Unified single teardown path for a project's active remote viewer(s), `Xvnc` display,
    /// and any retained `CleanupPending` `Xvnc` child handles. Always unregisters viewer routes
    /// and propagates any viewer `CleanupPending` detail.
    fn stop_project_viewer_and_display(&self, project_slug: &str) -> Option<String> {
        let (removed_ids, pending_detail) = self.viewer_manager.stop_project(project_slug);
        if !removed_ids.is_empty() {
            let mut viewers = self.viewers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            for vid in removed_ids {
                viewers.remove(&vid);
            }
        }
        pending_detail
    }

    fn drain_pending_disposables_for_member(&self, member_id: i64, task_id: Option<i64>) -> usize {
        let matched: Vec<(PendingDisposable, process::StartReservation)> = {
            let mut list = self.pending_disposable_cleanup.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut keep = Vec::new();
            let mut take = Vec::new();
            for item in list.drain(..) {
                let m = item.key.member_id == Some(member_id);
                let t = task_id.is_none() || item.key.task_id == task_id;
                if m && t {
                    let close_res = self.start_gate.reserve_close(&item.project_slug);
                    take.push((item, close_res));
                } else {
                    keep.push(item);
                }
            }
            *list = keep;
            take
        };
        let mut closed = 0;
        for (item, close_res) in matched {
            if close_and_confirm(item.session.as_ref(), DISPOSABLE_CLOSE_DEADLINE_MS).is_ok() {
                closed += 1;
            } else {
                self.pending_disposable_cleanup.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(item);
            }
            drop(close_res);
        }
        closed
    }

    fn drain_pending_disposables_for_project(&self, project_slug: &str) -> Result<(), String> {
        let matched: Vec<(PendingDisposable, process::StartReservation)> = {
            let mut list = self.pending_disposable_cleanup.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut keep = Vec::new();
            let mut take = Vec::new();
            for item in list.drain(..) {
                if item.project_slug == project_slug {
                    let close_res = self.start_gate.reserve_close(&item.project_slug);
                    take.push((item, close_res));
                } else {
                    keep.push(item);
                }
            }
            *list = keep;
            take
        };
        let mut errors = Vec::new();
        for (item, close_res) in matched {
            if let Err(detail) = close_and_confirm(item.session.as_ref(), DISPOSABLE_CLOSE_DEADLINE_MS) {
                errors.push(detail);
                self.pending_disposable_cleanup.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(item);
            }
            drop(close_res);
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    fn drain_pending_disposables_for_key(&self, key: &SessionOwnerKey) -> Result<(), String> {
        let matched: Vec<(PendingDisposable, process::StartReservation)> = {
            let mut list = self.pending_disposable_cleanup.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut keep = Vec::new();
            let mut take = Vec::new();
            for item in list.drain(..) {
                if &item.key == key {
                    let close_res = self.start_gate.reserve_close(&item.project_slug);
                    take.push((item, close_res));
                } else {
                    keep.push(item);
                }
            }
            *list = keep;
            take
        };
        let mut errors = Vec::new();
        for (item, close_res) in matched {
            if let Err(detail) = close_and_confirm(item.session.as_ref(), DISPOSABLE_CLOSE_DEADLINE_MS) {
                errors.push(detail);
                self.pending_disposable_cleanup.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(item);
            }
            drop(close_res);
        }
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
                        let close_res = self.start_gate.reserve_close(&slot.project_slug);
                        (k, slot, close_res)
                    })
                })
                .collect()
        };
        let count = expired.len();
        for (key, slot, close_res) in expired {
            if close_and_confirm(slot.session.as_ref(), DISPOSABLE_CLOSE_DEADLINE_MS).is_err() {
                self.retain_pending_disposable(&slot.project_slug, key, Arc::clone(&slot.session));
            }
            drop(close_res);
        }
        count
    }

    fn reap_expired_awaiting_login(&self) -> usize {
        let timeout = *self.awaiting_login_timeout.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let candidates = self.auth.expired_unattached_awaiting_login(timeout);
        let mut reaped = 0usize;
        for slug in candidates {
            let proj_lock = self.project_transition_lock(&slug);
            let _proj_guard = proj_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.viewer_manager.has_active_viewer_for_project(&slug) {
                continue;
            }
            if !self.auth.expired_unattached_awaiting_login(timeout).iter().any(|s| s == &slug) {
                continue;
            }
            self.start_gate.bump_project(&slug);
            let (_, sessions) = self.auth.fence_and_detach_for_cleanup(&slug, Some(BrowserAuthState::Stopped));
            let (unclosed, _) = close_all_and_partition(sessions, MANUAL_CLOSE_DEADLINE_MS);
            if !unclosed.is_empty() {
                self.auth.retain_pending_cleanup(&slug, unclosed);
            }
            let _ = self.stop_project_viewer_and_display(&slug);
            reaped += 1;
        }
        reaped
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
        let login_min = self
            .auth
            .next_awaiting_login_expiry(login_timeout, |slug| self.viewer_manager.has_active_viewer_for_project(slug));

        match (disp_min, login_min) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    /// Tears down a project's manual sign-in browser, headless `Xvnc` display, and auth state
    /// when its owning client disconnects cleanly or unexpectedly.
    fn teardown_project_on_viewer_disconnect(&self, project_slug: &str) {
        let proj_lock = self.project_transition_lock(project_slug);
        let _proj_guard = proj_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.start_gate.bump_project(project_slug);
        let (_, sessions) = self.auth.fence_and_detach_for_cleanup(project_slug, Some(BrowserAuthState::Stopped));
        let (unclosed, _) = close_all_and_partition(sessions, MANUAL_CLOSE_DEADLINE_MS);
        if !unclosed.is_empty() {
            self.auth.retain_pending_cleanup(project_slug, unclosed);
        }
        let _ = self.stop_project_viewer_and_display(project_slug);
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
        Self {
            core: Arc::new(BrowserCore {
                engine,
                host_env: Mutex::new(None),
                browser_root_override: Mutex::new(None),
                idle_timeout: Mutex::new(DEFAULT_DISPOSABLE_IDLE_TIMEOUT),
                awaiting_login_timeout: Mutex::new(DEFAULT_AWAITING_LOGIN_TIMEOUT),
                viewers: Mutex::new(HashMap::new()),
                viewer_manager: ViewerManager::default(),
                auth: AuthRegistry::default(),
                project_op_locks: Mutex::new(HashMap::new()),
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
        self.core.engine.runtime_fingerprint_in_env(env)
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
        self.core
            .host_env
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_else(Env::from_process)
    }

    fn browser_root_in(&self, env: &Env) -> PathBuf {
        let override_root =
            self.core.browser_root_override.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        resolve_browser_root(env, override_root.as_deref())
    }

    /// Reaps any disposable browser sessions that have exceeded the configured idle timeout.
    pub fn reap_idle_sessions(&self) -> usize {
        self.core.reap_idle_sessions()
    }

    /// Stops and verifies teardown of any active browser sessions owned by `(member_id, task_id)`
    /// (preserving saved persistent profile data on disk). Returns the count of stopped sessions.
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
                        let close_res = self.core.start_gate.reserve_close(&slot.project_slug);
                        (k, slot, close_res)
                    })
                })
                .collect()
        };
        for (key, slot, close_res) in disp {
            if close_and_confirm(slot.session.as_ref(), DISPOSABLE_CLOSE_DEADLINE_MS).is_err() {
                self.core.retain_pending_disposable(&slot.project_slug, key, Arc::clone(&slot.session));
            }
            drop(close_res);
            stopped += 1;
        }

        let ctrl = self.core.auth.detach_controlled_for_member(member_id, task_id, &self.core.start_gate);
        for (slug, slot, close_res) in ctrl {
            if close_and_confirm(slot.session.as_ref(), CONTROLLED_CLOSE_DEADLINE_MS).is_err() {
                self.core.auth.retain_pending_cleanup(&slug, vec![Arc::clone(&slot.session)]);
            }
            drop(close_res);
            stopped += 1;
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

        for session in self.core.auth.detach_all() {
            let _ = session.close(MANUAL_CLOSE_DEADLINE_MS);
            stopped += 1;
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
    /// cleanup) so any interactive viewer owned by `conn_id` AND its bound headless `Xvnc` display
    /// + manual browser session tear down promptly when the owning window/SSH session drops.
    pub fn on_client_disconnect(&self, conn_id: u64) -> Vec<String> {
        #[cfg(all(test, unix))]
        {
            self.core.observed_disconnects.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(conn_id);
        }
        let (stopped_rfb, mut affected_projects) = self.core.viewer_manager.stop_for_conn(conn_id);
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

        // Also tear down any `AwaitingLogin` manual browser / headless `Xvnc` display whose
        // `owner_conn_id == Some(conn_id)` even if `BrowserViewerStart` was never called!
        for slug in self.core.auth.projects_owned_by_conn(conn_id) {
            if !affected_projects.contains(&slug) {
                affected_projects.push(slug);
            }
        }

        for slug in affected_projects {
            self.core.teardown_project_on_viewer_disconnect(&slug);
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
    /// and diagnostic sessions for `project_slug`, waits for all in-flight `StartGate` starts and
    /// closes to drain, and RE-SWEEPS registries + pending cleanup queues before confirming completion.
    /// Always revokes any active viewer & headless display BEFORE returning on error and retains
    /// any unclosed handles on `CleanupPending`.
    fn drain_project_with_retention(
        &self,
        project_slug: &str,
        next_state: Option<BrowserAuthState>,
        close_deadline_ms: u64,
    ) -> Result<u64, String> {
        self.core.start_gate.bump_project(project_slug);
        let (_, sessions) = self.core.auth.fence_and_detach_for_cleanup(project_slug, next_state);
        let (unclosed, mut errors) = close_all_and_partition(sessions, close_deadline_ms);
        if !unclosed.is_empty() {
            self.core.auth.retain_pending_cleanup(project_slug, unclosed);
        }
        // Always revoke/stop any prior active viewer & headless Xvnc display as part of draining
        // so failed reopens / drains can NEVER leave an orphaned display behind!
        if let Some(detail) = self.core.stop_project_viewer_and_display(project_slug) {
            errors.push(detail);
        }
        let (_, diag_pending) = self.core.diagnostics.stop_project(project_slug, DIAG_CLOSE_DEADLINE_MS);
        if let Some(detail) = diag_pending {
            errors.push(detail);
        }
        if let Err(detail) = self.core.drain_pending_disposables_for_project(project_slug) {
            errors.push(detail);
        }

        if !self.core.start_gate.wait_project_drained(project_slug, START_DRAIN_WAIT) {
            errors.push("an in-flight browser session start did not drain within deadline".to_owned());
        }

        // Post-drain re-sweep: catch ANY late-draining diagnostic/controlled/manual/viewer session
        // that published into `diagnostics` or `pending_cleanup` right before dropping its reservation.
        let (generation, late_sessions) = self.core.auth.fence_and_detach_for_cleanup(project_slug, next_state);
        if !late_sessions.is_empty() {
            let (late_unclosed, late_errors) = close_all_and_partition(late_sessions, close_deadline_ms);
            if !late_unclosed.is_empty() {
                self.core.auth.retain_pending_cleanup(project_slug, late_unclosed);
            }
            errors.extend(late_errors);
        }
        if let Some(detail) = self.core.stop_project_viewer_and_display(project_slug) {
            errors.push(detail);
        }
        let (_, post_diag_pending) = self.core.diagnostics.stop_project(project_slug, DIAG_CLOSE_DEADLINE_MS);
        if let Some(detail) = post_diag_pending {
            errors.push(detail);
        }
        if let Err(detail) = self.core.drain_pending_disposables_for_project(project_slug) {
            errors.push(detail);
        }

        if self.core.auth.has_pending_cleanup(project_slug) {
            errors.push("browser cleanup is still pending for this project".to_owned());
        }
        if self.core.diagnostics.has_active_for_project(project_slug) {
            errors.push("diagnostic child cleanup is still pending for this project".to_owned());
        }
        if self.core.viewer_manager.has_pending_cleanup(project_slug) {
            errors.push("remote viewer display cleanup is still pending for this project".to_owned());
        }

        if !errors.is_empty() {
            self.core.auth.set_state(project_slug, BrowserAuthState::Stopped);
            return Err(errors.join("; "));
        }
        Ok(generation)
    }

    /// Handles owner-only `HostRequest::BrowserAuth*` and `HostRequest::BrowserViewer*` requests
    /// delegated from `server.rs`. For `BrowserViewerStart` / `BrowserViewerInput` /
    /// `BrowserViewerStop`, `server.rs` always supplies `viewer_owner = Some(ViewerOwner { conn_id,
    /// event_tx })`.
    pub(crate) fn handle_host_request(
        &self,
        req: HostRequest,
        board: Option<&Arc<BoardRuntime>>,
        identity: &HostIdentity,
        env: &Env,
        viewer_owner: Option<ViewerOwner>,
    ) -> HostResponse {
        self.seed_host_env(env);
        let browser_root = self.browser_root_in(env);
        let viewer_avail = interactive_viewer_available(&identity.os, env);

        match req {
            HostRequest::BrowserAuthStatus { project_slug } => {
                let slug = match validate_and_check_project(&project_slug, board) {
                    Ok(slug) => slug,
                    Err((code, message)) => return HostResponse::Error { code: code.to_owned(), message },
                };
                if let Err(msg) = AuthRegistry::profile_dir_for(&browser_root, slug) {
                    return HostResponse::Error { code: "invalid-profile-path".to_owned(), message: msg };
                }
                let viewer_active = self.core.viewer_manager.has_active_viewer_for_project(slug);
                let session = self.core.auth.status_view(&browser_root, slug, viewer_avail, viewer_active);
                HostResponse::BrowserAuth { session }
            }
            HostRequest::BrowserAuthOpen { project_slug, url } => {
                let slug = match validate_and_check_project(&project_slug, board) {
                    Ok(slug) => slug,
                    Err((code, message)) => return HostResponse::Error { code: code.to_owned(), message },
                };
                let validated_url = match url {
                    Some(raw) => match validate_http_url(&raw) {
                        Ok(u) => Some(u),
                        Err(msg) => return HostResponse::Error { code: "invalid-url".to_owned(), message: msg },
                    },
                    None => None,
                };

                let headless = is_headless_host(&identity.os, env);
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

                let probe = self.core.engine.probe_in_env(env);
                if !probe.available {
                    let message = probe
                        .detail
                        .unwrap_or_else(|| "CF4 managed browser adapter is not configured on this host".to_owned());
                    return HostResponse::Error { code: "browser-unavailable".to_owned(), message };
                }

                // Serialize all owner lifecycle transitions for `slug` so Clear/Resume never
                // overtake an in-flight ManualOnly launch.
                let proj_lock = self.core.project_transition_lock(slug);
                let _proj_guard = proj_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);

                let owner_conn_id = viewer_owner.as_ref().map(|o| o.conn_id);
                if let Err(message) = self.core.auth.check_auth_open_owner(slug, owner_conn_id) {
                    return HostResponse::Error { code: "browser-auth-busy".to_owned(), message };
                }

                // Step 1: Atomically fence & drain all active controlled/manual/pending sessions,
                // diagnostics, and in-flight starts FIRST, then re-sweep. Retain handles if any fail!
                let generation = match self.drain_project_with_retention(
                    slug,
                    Some(BrowserAuthState::AwaitingLogin),
                    MANUAL_CLOSE_DEADLINE_MS,
                ) {
                    Ok(gen) => gen,
                    Err(detail) => {
                        return HostResponse::Error {
                            code: "browser-cleanup-pending".to_owned(),
                            message: format!(
                                "failed to stop active browser/diagnostic processes before sign-in: {detail}"
                            ),
                        };
                    }
                };

                // Step 2: Prepare host-owned per-project persistent profile directory (symlink-checked).
                let profile_dir = match ensure_profile_dir(&browser_root, slug) {
                    Ok(dir) => dir,
                    Err(msg) => {
                        let _ = self.core.stop_project_viewer_and_display(slug);
                        self.core.auth.set_state(slug, BrowserAuthState::Stopped);
                        return HostResponse::Error { code: "invalid-profile-path".to_owned(), message: msg };
                    }
                };

                // Step 2b: Persist the handover-pending marker BEFORE launching `ManualOnly`,
                // failing closed if the marker cannot be written so disconnect, watchdog, manual
                // `Stop`, or host crash mid-login can NEVER later grant `Authenticated` without a
                // positive `CleanZero` exit!
                let was_already_interrupted = match self.core.auth.mark_handover_pending_for_launch(&browser_root, slug)
                {
                    Ok(prev) => prev,
                    Err(msg) => {
                        let _ = self.core.stop_project_viewer_and_display(slug);
                        self.core.auth.set_state(slug, BrowserAuthState::Stopped);
                        return HostResponse::Error { code: "invalid-profile-path".to_owned(), message: msg };
                    }
                };

                // Step 3: On headless Linux, bind manual browser strictly to the project's private
                // Xvnc display (never silently redirect to laptop!).
                let is_headless_linux = identity.os == "linux" && headless;
                let display_for_manual =
                    if let Some(existing) = self.core.viewer_manager.active_display_for_project(slug) {
                        Some(existing)
                    } else if is_headless_linux {
                        match self.core.viewer_manager.ensure_project_display(
                            slug,
                            DEFAULT_VIEWER_WIDTH,
                            DEFAULT_VIEWER_HEIGHT,
                            &browser_root,
                            env,
                        ) {
                            Ok((disp, _sock)) => Some(disp),
                            Err((code, message)) => {
                                if !was_already_interrupted {
                                    self.core.auth.clear_handover_interrupted(&browser_root, slug);
                                }
                                self.core.auth.set_state(slug, BrowserAuthState::Idle);
                                return HostResponse::Error { code, message };
                            }
                        }
                    } else {
                        None
                    };

                // Step 4: Reserve StartGate and launch standalone ManualOnly browser (no driver,
                // no debug pipe/port, no capture).
                let manual_reservation = self.core.start_gate.reserve(slug, None, None);
                let launch = BrowserLaunchRequest {
                    mode: BrowserLaunchMode::ManualOnly,
                    project_slug: slug.to_owned(),
                    session_key: format!("manual-{slug}-{generation}"),
                    profile_dir: Some(profile_dir),
                    url: validated_url,
                };
                let manual_session: Arc<dyn OwnedBrowserSession> =
                    match self.core.engine.start_in_env(launch, env, display_for_manual.as_deref()) {
                        Ok(sess) => Arc::from(sess),
                        Err(err) => {
                            drop(manual_reservation);
                            // ManualOnly never launched -> roll back marker ONLY if it wasn't already interrupted.
                            if !was_already_interrupted {
                                self.core.auth.clear_handover_interrupted(&browser_root, slug);
                            }
                            // ALWAYS tear down any prior active viewer & Xvnc display on failed reopen
                            // so another connection can never inherit an orphaned display!
                            let _ = self.core.stop_project_viewer_and_display(slug);
                            self.core.auth.set_state(slug, BrowserAuthState::Stopped);
                            return HostResponse::Error {
                                code: "browser-unavailable".to_owned(),
                                message: sanitize_error_message(&err.to_string()),
                            };
                        }
                    };

                if !manual_reservation.is_valid() {
                    if close_and_confirm(manual_session.as_ref(), MANUAL_CLOSE_DEADLINE_MS).is_err() {
                        self.core.auth.retain_pending_cleanup(slug, vec![manual_session]);
                    }
                    let _ = self.core.stop_project_viewer_and_display(slug);
                    drop(manual_reservation);
                    return HostResponse::Error {
                        code: "browser-cleanup-pending".to_owned(),
                        message: "manual browser launch was cancelled by a concurrent stop".to_owned(),
                    };
                }

                if let Err(stale) = self.core.auth.install_manual_session(
                    slug,
                    generation,
                    manual_session,
                    is_headless_linux,
                    owner_conn_id,
                ) {
                    if close_and_confirm(stale.as_ref(), MANUAL_CLOSE_DEADLINE_MS).is_err() {
                        self.core.auth.retain_pending_cleanup(slug, vec![stale]);
                    }
                    let _ = self.core.stop_project_viewer_and_display(slug);
                    drop(manual_reservation);
                    return HostResponse::Error {
                        code: "browser-cleanup-pending".to_owned(),
                        message: "manual browser launch was superseded by a concurrent stop".to_owned(),
                    };
                }
                drop(manual_reservation);
                if is_headless_linux {
                    // Start/wake the background watchdog so an unattached headless Xvnc + manual
                    // browser never leaks if the owner disconnects before calling BrowserViewerStart.
                    self.reaper.ensure_started(&self.core);
                }

                let viewer_active = self.core.viewer_manager.has_active_viewer_for_project(slug);
                let session = self.core.auth.status_view(&browser_root, slug, viewer_avail, viewer_active);
                HostResponse::BrowserAuth { session }
            }
            HostRequest::BrowserAuthResume { project_slug } => {
                let slug = match validate_and_check_project(&project_slug, board) {
                    Ok(slug) => slug,
                    Err((code, message)) => return HostResponse::Error { code: code.to_owned(), message },
                };
                let profile_dir = match AuthRegistry::profile_dir_for(&browser_root, slug) {
                    Ok(dir) => dir,
                    Err(msg) => return HostResponse::Error { code: "invalid-profile-path".to_owned(), message: msg },
                };

                let proj_lock = self.core.project_transition_lock(slug);
                let _proj_guard = proj_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);

                let caller_conn_id = viewer_owner.as_ref().map(|o| o.conn_id);
                if let Err(message) = self.core.auth.check_active_awaiting_login_owner(slug, caller_conn_id) {
                    return HostResponse::Error { code: "browser-auth-busy".to_owned(), message };
                }

                // Step 1: Positive clean-exit verification on any active ManualOnly browser!
                // NEVER force-kill an open manual browser on Resume (`eval-bcu-04b` §4).
                // Clear the handover-pending marker ONLY after BOTH `CleanZero` AND `verify_profile_unlocked` succeed!
                let mut verified_fresh_clean_zero = false;
                if let Some((gen, manual)) = self.core.auth.peek_manual_session(slug) {
                    match manual.wait_clean_exit(MANUAL_CLEAN_EXIT_WAIT_MS) {
                        Ok(CleanExitStatus::StillRunning) => {
                            return HostResponse::Error {
                                code: "browser-still-open".to_owned(),
                                message: "close the CF4 browser window normally before resuming the agent; forced handover is not permitted".to_owned(),
                            };
                        }
                        Ok(CleanExitStatus::Interrupted { detail }) => {
                            if let Some(detached) = self.core.auth.detach_manual_if_current(slug, gen) {
                                if close_and_confirm(detached.as_ref(), MANUAL_CLOSE_DEADLINE_MS).is_err() {
                                    self.core.auth.retain_pending_cleanup(slug, vec![detached]);
                                }
                            }
                            let _ = self.core.stop_project_viewer_and_display(slug);
                            self.core.auth.mark_handover_interrupted(&browser_root, slug);
                            self.core.auth.set_state(slug, BrowserAuthState::Stopped);
                            return HostResponse::Error {
                                code: "browser-handover-interrupted".to_owned(),
                                message: format!(
                                    "the manual browser did not exit cleanly; reopen the CF4 browser and close it normally before resuming ({})",
                                    sanitize_error_message(&detail)
                                ),
                            };
                        }
                        Err(err) => {
                            if let Some(detached) = self.core.auth.detach_manual_if_current(slug, gen) {
                                if close_and_confirm(detached.as_ref(), MANUAL_CLOSE_DEADLINE_MS).is_err() {
                                    self.core.auth.retain_pending_cleanup(slug, vec![detached]);
                                }
                            }
                            let _ = self.core.stop_project_viewer_and_display(slug);
                            self.core.auth.mark_handover_interrupted(&browser_root, slug);
                            self.core.auth.set_state(slug, BrowserAuthState::Stopped);
                            return HostResponse::Error {
                                code: "browser-handover-interrupted".to_owned(),
                                message: format!(
                                    "the manual browser did not exit cleanly; reopen the CF4 browser and close it normally before resuming ({})",
                                    sanitize_error_message(&err.to_string())
                                ),
                            };
                        }
                        Ok(CleanExitStatus::CleanZero) => {
                            let _ = self.core.auth.detach_manual_if_current(slug, gen);
                            verified_fresh_clean_zero = true;
                        }
                    }
                }

                // Step 2: Drain any remaining controlled/pending/viewer/diagnostic sessions (retaining on CleanupPending!).
                if let Err(detail) = self.drain_project_with_retention(slug, None, CONTROLLED_CLOSE_DEADLINE_MS) {
                    return HostResponse::Error {
                        code: "browser-cleanup-pending".to_owned(),
                        message: format!(
                            "browser cleanup is still pending; retry stop or close cleanly before resuming ({detail})"
                        ),
                    };
                }

                // Step 3: Refuse Resume if a previous sign-in was interrupted or aborted (disconnect,
                // watchdog, manual Stop, host crash, or non-zero exit) until a fresh sign-in exits cleanly!
                if !verified_fresh_clean_zero && self.core.auth.is_handover_interrupted(&browser_root, slug) {
                    return HostResponse::Error {
                        code: "browser-handover-interrupted".to_owned(),
                        message: "previous sign-in was interrupted; reopen the CF4 browser and close it cleanly before resuming".to_owned(),
                    };
                }

                match AuthRegistry::profile_exists_on_disk(&browser_root, slug) {
                    Ok(true) => {}
                    Ok(false) => {
                        self.core.auth.set_state(slug, BrowserAuthState::Idle);
                        return HostResponse::Error {
                            code: "profile-missing".to_owned(),
                            message: "no saved CF4 browser profile exists for this project; open the CF4 browser to sign in first".to_owned(),
                        };
                    }
                    Err(msg) => {
                        return HostResponse::Error { code: "invalid-profile-path".to_owned(), message: msg };
                    }
                }

                // Fail closed if ANY live or unverified Chromium profile lock remains!
                if let Err(msg) = verify_profile_unlocked(&profile_dir) {
                    return HostResponse::Error { code: "profile-locked".to_owned(), message: msg };
                }

                // Clear the pre-launch handover-pending marker ONLY after positive CleanZero + unlock!
                if verified_fresh_clean_zero {
                    self.core.auth.clear_handover_interrupted(&browser_root, slug);
                }

                self.core.auth.set_state(slug, BrowserAuthState::Authenticated);
                let session = self.core.auth.status_view(&browser_root, slug, viewer_avail, false);
                HostResponse::BrowserAuth { session }
            }
            HostRequest::BrowserAuthStop { project_slug } => {
                let slug = match validate_and_check_project(&project_slug, board) {
                    Ok(slug) => slug,
                    Err((code, message)) => return HostResponse::Error { code: code.to_owned(), message },
                };

                let proj_lock = self.core.project_transition_lock(slug);
                let _proj_guard = proj_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);

                let caller_conn_id = viewer_owner.as_ref().map(|o| o.conn_id);
                if let Err(message) = self.core.auth.check_active_awaiting_login_owner(slug, caller_conn_id) {
                    return HostResponse::Error { code: "browser-auth-busy".to_owned(), message };
                }

                let drain_res =
                    self.drain_project_with_retention(slug, Some(BrowserAuthState::Stopped), MANUAL_CLOSE_DEADLINE_MS);
                if let Err(detail) = drain_res {
                    return HostResponse::Error {
                        code: "browser-cleanup-pending".to_owned(),
                        message: format!("browser stop cleanup pending: {detail}"),
                    };
                }

                let session = self.core.auth.status_view(&browser_root, slug, viewer_avail, false);
                HostResponse::BrowserAuth { session }
            }
            HostRequest::BrowserAuthClear { project_slug } => {
                let slug = match validate_and_check_project(&project_slug, board) {
                    Ok(slug) => slug,
                    Err((code, message)) => return HostResponse::Error { code: code.to_owned(), message },
                };

                let proj_lock = self.core.project_transition_lock(slug);
                let _proj_guard = proj_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);

                let caller_conn_id = viewer_owner.as_ref().map(|o| o.conn_id);
                if let Err(message) = self.core.auth.check_active_awaiting_login_owner(slug, caller_conn_id) {
                    return HostResponse::Error { code: "browser-auth-busy".to_owned(), message };
                }

                // Stop and confirm exit of ALL browser/viewer/diagnostic processes FIRST (retaining
                // any unclosed handle on CleanupPending and refusing deletion!).
                let drain_res =
                    self.drain_project_with_retention(slug, Some(BrowserAuthState::Stopped), MANUAL_CLOSE_DEADLINE_MS);
                if let Err(detail) = drain_res {
                    return HostResponse::Error {
                        code: "browser-cleanup-pending".to_owned(),
                        message: format!(
                            "refusing to clear profile while browser processes are still stopping: {detail}"
                        ),
                    };
                }

                let profile_dir = match AuthRegistry::profile_dir_for(&browser_root, slug) {
                    Ok(dir) => dir,
                    Err(msg) => return HostResponse::Error { code: "invalid-profile-path".to_owned(), message: msg },
                };

                // Fail closed if ANY live or unverified lock remains on disk before deleting!
                if let Err(msg) = verify_profile_unlocked(&profile_dir) {
                    return HostResponse::Error { code: "profile-locked".to_owned(), message: msg };
                }

                if let Err(msg) = clear_profile_dir(&browser_root, slug) {
                    return HostResponse::Error { code: "invalid-profile-path".to_owned(), message: msg };
                }

                self.core.auth.clear_handover_interrupted(&browser_root, slug);
                self.core.auth.set_state(slug, BrowserAuthState::Idle);
                let session = self.core.auth.status_view(&browser_root, slug, viewer_avail, false);
                HostResponse::BrowserAuth { session }
            }
            HostRequest::BrowserViewerStart { project_slug, cols, rows } => {
                #[cfg(all(test, unix))]
                if let Some(owner) = viewer_owner.as_ref() {
                    *self.core.last_viewer_owner.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some(owner.clone());
                }
                let slug = match validate_and_check_project(&project_slug, board) {
                    Ok(slug) => slug,
                    Err((code, message)) => return HostResponse::Error { code: code.to_owned(), message },
                };
                let Some(owner) = viewer_owner else {
                    return HostResponse::Error {
                        code: HostErrorCode::NotAllowed.as_str().to_owned(),
                        message: "interactive browser viewer requires an owning client connection".to_owned(),
                    };
                };

                let proj_lock = self.core.project_transition_lock(slug);
                let _proj_guard = proj_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);

                // 1. NEVER allow pre-attaching/spawning Xvnc on Idle/Authenticated/Stopped/Expired,
                //    and reject foreign connections with `viewer-busy` BEFORE checking OS/Xvnc!
                if let Err((code, message)) = self.core.auth.check_awaiting_login_for_viewer(slug, owner.conn_id) {
                    return HostResponse::Error { code: code.to_owned(), message };
                }

                // 2. Remote Xvnc viewer is only used on headless Linux hosts.
                let headless = is_headless_host(&identity.os, env);
                if identity.os != "linux" || !headless {
                    return HostResponse::Error {
                        code: "viewer-unavailable".to_owned(),
                        message: format!(
                            "Interactive remote Xvnc browser viewer is only required on headless Linux hosts (current host OS: {}, headless: {headless}).",
                            identity.os
                        ),
                    };
                }

                self.core.auth.bind_awaiting_login_owner_if_unset(slug, owner.conn_id);

                match self.core.viewer_manager.start_viewer(slug, cols, rows, &browser_root, env, owner.clone()) {
                    Ok((view, replaced_ids)) => {
                        for old_id in replaced_ids {
                            self.unregister_viewer(&old_id);
                        }
                        self.register_viewer(view.viewer_id.clone(), owner);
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
                        self.reaper.notify();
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

    /// Handles `BoardCall::BrowserRun` and `BoardCall::BrowserDiagnose` delegated from
    /// [`BoardRuntime::handle_browser_call`] off `self.turn` on the shared `BrowserService`.
    pub(crate) fn handle_board_call(
        &self,
        caller: &Caller,
        project: &Project,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        if matches!(caller, Caller::Member(member) if member.role.is_counsel()) {
            return Err(BoardError::NotAllowed("Counsel is read-only and cannot invoke browser tools".to_owned()));
        }

        let _ = self.reap_idle_sessions();
        let slug = validate_project_slug(&project.slug).map_err(BoardError::Refused)?;
        let (member_id, task_id) = match caller {
            Caller::Person => (None, None),
            Caller::Member(member) => (Some(member.id), member.scope),
        };
        let env = self.effective_env();
        let browser_root = self.browser_root_in(&env);

        match call {
            BoardCall::BrowserRun { target, action } => {
                if let BrowserAction::Open { ref url, .. } = action {
                    validate_http_url(url).map_err(BoardError::Refused)?;
                }
                match target {
                    BrowserTarget::Isolated => self.run_isolated(project.id, slug, member_id, task_id, &env, action),
                    BrowserTarget::Authenticated => {
                        self.run_authenticated(slug, member_id, task_id, &browser_root, &env, action)
                    }
                }
            }
            BoardCall::BrowserDiagnose { target, kind, url } => {
                let owner_key = SessionOwnerKey { project_id: project.id, member_id, task_id };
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
                    &self.core.start_gate,
                    &env,
                    slug,
                    || auth.current_state(root_ref, slug),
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

    fn run_isolated(
        &self,
        project_id: i64,
        project_slug: &str,
        member_id: Option<i64>,
        task_id: Option<i64>,
        env: &Env,
        action: BrowserAction,
    ) -> Result<BoardReply, BoardError> {
        let key = SessionOwnerKey { project_id, member_id, task_id };
        if matches!(action, BrowserAction::CloseSession) {
            let _close_res = self.core.start_gate.reserve_close(project_slug);
            let mut errors = Vec::new();
            // Retry any previously pending disposable close handles for this owner key FIRST.
            if let Err(detail) = self.core.drain_pending_disposables_for_key(&key) {
                errors.push(detail);
            }
            let removed =
                self.core.disposable_sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&key);
            if let Some(slot) = removed {
                if let Err(detail) = close_and_confirm(slot.session.as_ref(), DISPOSABLE_CLOSE_DEADLINE_MS) {
                    self.core.retain_pending_disposable(&slot.project_slug, key, Arc::clone(&slot.session));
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
                },
            });
        }

        let slot = self.get_or_start_disposable(&key, project_slug, env)?;
        let redacted_inputs: Vec<&str> = match &action {
            BrowserAction::Fill { value, .. } => vec![value.as_str()],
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
                    let _close_res = self.core.start_gate.reserve_close(project_slug);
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
                            self.core.retain_pending_disposable(
                                &detached.project_slug,
                                key,
                                Arc::clone(&detached.session),
                            );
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
        project_slug: &str,
        env: &Env,
    ) -> Result<Arc<DisposableSlot>, BoardError> {
        if let Some(existing) =
            self.core.disposable_sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(key).cloned()
        {
            return Ok(existing);
        }

        let probe = self.core.engine.probe_in_env(env);
        if !probe.available {
            let detail =
                probe.detail.unwrap_or_else(|| "CF4 Browser Use adapter is not configured on this host".to_owned());
            return Err(BoardError::Refused(sanitize_error_message(&detail)));
        }

        // Reserve a StartGate slot BEFORE launching so `stop_member_sessions` / `stop_all_sessions`
        // never races a concurrent `engine.start_in_env`.
        let reservation = self.core.start_gate.reserve(project_slug, key.member_id, key.task_id);
        let launch = BrowserLaunchRequest {
            mode: BrowserLaunchMode::Disposable,
            project_slug: project_slug.to_owned(),
            session_key: format!("iso-{project_slug}-{}", uuid::Uuid::new_v4().simple()),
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
            project_slug: project_slug.to_owned(),
            session: Arc::clone(&started),
            op_lock: Mutex::new(()),
            last_used: Mutex::new(Instant::now()),
            last_url: Mutex::new(None),
        });

        // Hold `reservation` across publish / close / pending-cleanup retention so `stop_member_sessions`
        // and `drain_project_with_retention` ALWAYS observe the handle after `wait_*_drained`!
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
                self.core.retain_pending_disposable(project_slug, key.clone(), Arc::clone(&fresh.session));
            }
            drop(reservation);
            return Ok(existing);
        }

        if !reservation.is_valid() {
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
                    self.core.retain_pending_disposable(project_slug, key.clone(), Arc::clone(&detached.session));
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
        project_slug: &str,
        member_id: Option<i64>,
        task_id: Option<i64>,
        browser_root: &Path,
        env: &Env,
        action: BrowserAction,
    ) -> Result<BoardReply, BoardError> {
        let (generation, existing_slot) = self
            .core
            .auth
            .require_authenticated_slot(browser_root, project_slug, member_id, task_id)
            .map_err(BoardError::Refused)?;

        if matches!(action, BrowserAction::CloseSession) {
            // Reserve close BEFORE detaching so concurrent `AuthOpen`/`Clear` drains wait until
            // `close_and_confirm` finishes AND any `CleanupPending` handle lands in `pending_cleanup`!
            let _close_res = self.core.start_gate.reserve_close(project_slug);
            if let Some(slot) = self
                .core
                .auth
                .take_controlled_if_owner(project_slug, generation, member_id, task_id)
                .map_err(BoardError::Refused)?
            {
                if close_and_confirm(slot.session.as_ref(), CONTROLLED_CLOSE_DEADLINE_MS).is_err() {
                    self.core.auth.retain_pending_cleanup(project_slug, vec![Arc::clone(&slot.session)]);
                    drop(_close_res);
                    return Err(BoardError::Refused(
                        "authenticated browser session cleanup is pending; ask the owner to retry Stop or Clear"
                            .to_owned(),
                    ));
                }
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
                },
            });
        }

        let slot = match existing_slot {
            Some(s) => s,
            None => {
                let profile_dir =
                    AuthRegistry::profile_dir_for(browser_root, project_slug).map_err(BoardError::Refused)?;
                if !AuthRegistry::profile_exists_on_disk(browser_root, project_slug).map_err(BoardError::Refused)? {
                    self.core.auth.set_state(project_slug, BrowserAuthState::Idle);
                    return Err(BoardError::Refused(
                        "saved browser profile is missing; ask the owner to reopen the CF4 browser".to_owned(),
                    ));
                }
                let probe = self.core.engine.probe_in_env(env);
                if !probe.available {
                    let detail = probe
                        .detail
                        .unwrap_or_else(|| "CF4 Browser Use adapter is not configured on this host".to_owned());
                    return Err(BoardError::Refused(sanitize_error_message(&detail)));
                }

                // Reserve StartGate BEFORE calling `engine.start_in_env` and hold `reservation`
                // until AFTER publish or close+pending-cleanup retention!
                let reservation = self.core.start_gate.reserve(project_slug, member_id, task_id);
                if !self.core.auth.is_generation_current(project_slug, generation) {
                    return Err(BoardError::Refused(
                        "authenticated browser session was stopped or switched before launch".to_owned(),
                    ));
                }

                let launch = BrowserLaunchRequest {
                    mode: BrowserLaunchMode::ControlledPersistent,
                    project_slug: project_slug.to_owned(),
                    session_key: format!("auth-{project_slug}-{generation}"),
                    profile_dir: Some(profile_dir),
                    url: None,
                };
                let started = self
                    .core
                    .engine
                    .start_in_env(launch, env, None)
                    .map_err(|err| BoardError::Refused(safe_authenticated_engine_error(&err).to_owned()))?;

                if !reservation.is_valid() || !self.core.auth.is_generation_current(project_slug, generation) {
                    let sess: Arc<dyn OwnedBrowserSession> = Arc::from(started);
                    if close_and_confirm(sess.as_ref(), CONTROLLED_CLOSE_DEADLINE_MS).is_err() {
                        self.core.auth.retain_pending_cleanup(project_slug, vec![sess]);
                    }
                    drop(reservation);
                    return Err(BoardError::Refused(
                        "authenticated browser session was stopped or entered manual sign-in while starting".to_owned(),
                    ));
                }

                let candidate = Arc::new(ControlledSessionSlot {
                    session: Arc::from(started),
                    member_id,
                    task_id,
                    generation,
                    op_lock: Mutex::new(()),
                });
                let installed =
                    self.core.auth.install_controlled_session(project_slug, generation, Arc::clone(&candidate));

                match installed {
                    Ok(installed) => {
                        if !Arc::ptr_eq(&installed, &candidate)
                            && close_and_confirm(candidate.session.as_ref(), CONTROLLED_CLOSE_DEADLINE_MS).is_err()
                        {
                            self.core.auth.retain_pending_cleanup(project_slug, vec![Arc::clone(&candidate.session)]);
                        }
                        if !reservation.is_valid() {
                            if let Ok(Some(detached)) =
                                self.core.auth.take_controlled_if_owner(project_slug, generation, member_id, task_id)
                            {
                                if close_and_confirm(detached.session.as_ref(), CONTROLLED_CLOSE_DEADLINE_MS).is_err() {
                                    self.core
                                        .auth
                                        .retain_pending_cleanup(project_slug, vec![Arc::clone(&detached.session)]);
                                }
                            }
                            drop(reservation);
                            return Err(BoardError::Refused(
                                "authenticated browser session was stopped or entered manual sign-in while starting"
                                    .to_owned(),
                            ));
                        }
                        drop(reservation);
                        installed
                    }
                    Err((rejected, reason)) => {
                        if close_and_confirm(rejected.session.as_ref(), CONTROLLED_CLOSE_DEADLINE_MS).is_err() {
                            self.core.auth.retain_pending_cleanup(project_slug, vec![Arc::clone(&rejected.session)]);
                        }
                        drop(reservation);
                        return Err(BoardError::Refused(reason));
                    }
                }
            }
        };

        let redacted_inputs: Vec<&str> = match &action {
            BrowserAction::Fill { value, .. } => vec![value.as_str()],
            _ => Vec::new(),
        };

        let perform_res = {
            let _op = slot.op_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if !self.core.auth.is_generation_current(project_slug, generation) {
                return Err(BoardError::Refused(
                    "authenticated browser session was stopped or switched before command ran".to_owned(),
                ));
            }
            slot.session.perform(&action)
        };

        // Fence late replies if owner called Stop/Open/Clear while action was in flight.
        if !self.core.auth.is_generation_current(project_slug, generation) {
            return Err(BoardError::Refused(
                "authenticated browser session was stopped while command was in flight".to_owned(),
            ));
        }

        match perform_res {
            Ok(result) => {
                let clean = sanitize_action_result(result, BrowserTarget::Authenticated, &redacted_inputs);
                if is_auth_expired_result(&clean) {
                    let _close_res = self.core.start_gate.reserve_close(project_slug);
                    if let Some(detached) = self.core.auth.mark_expired_if_current(project_slug, generation) {
                        if close_and_confirm(detached.session.as_ref(), CONTROLLED_CLOSE_DEADLINE_MS).is_err() {
                            self.core.auth.retain_pending_cleanup(project_slug, vec![Arc::clone(&detached.session)]);
                        }
                    }
                    drop(_close_res);
                }
                Ok(BoardReply::BrowserAction { result: clean })
            }
            Err(err) => {
                if is_auth_expired_error(&err) {
                    let _close_res = self.core.start_gate.reserve_close(project_slug);
                    if let Some(detached) = self.core.auth.mark_expired_if_current(project_slug, generation) {
                        if close_and_confirm(detached.session.as_ref(), CONTROLLED_CLOSE_DEADLINE_MS).is_err() {
                            self.core.auth.retain_pending_cleanup(project_slug, vec![Arc::clone(&detached.session)]);
                        }
                    }
                    drop(_close_res);
                    return Err(BoardError::Refused(
                        "authenticated browser session expired; ask the owner to reopen the CF4 browser to sign in again"
                            .to_owned(),
                    ));
                }
                if matches!(err, BrowserEngineError::SessionClosed(_) | BrowserEngineError::Cancelled(_)) {
                    let _close_res = self.core.start_gate.reserve_close(project_slug);
                    if let Ok(Some(detached)) =
                        self.core.auth.take_controlled_if_owner(project_slug, generation, member_id, task_id)
                    {
                        if close_and_confirm(detached.session.as_ref(), CONTROLLED_CLOSE_DEADLINE_MS).is_err() {
                            self.core.auth.retain_pending_cleanup(project_slug, vec![Arc::clone(&detached.session)]);
                        }
                    }
                    drop(_close_res);
                }
                // Fixed safe error messages only in authenticated mode (zero raw vendor error relay).
                Err(BoardError::Refused(safe_authenticated_engine_error(&err).to_owned()))
            }
        }
    }
}

fn safe_authenticated_engine_error(err: &BrowserEngineError) -> &'static str {
    match err {
        BrowserEngineError::Unavailable(_) => "authenticated browser engine unavailable",
        BrowserEngineError::Unsupported(_) => "authenticated browser action unsupported",
        BrowserEngineError::Refused(_) => "authenticated browser action refused",
        BrowserEngineError::Timeout(_) => "authenticated browser session timed out",
        BrowserEngineError::Cancelled(_) => "authenticated browser session was stopped",
        BrowserEngineError::SessionClosed(_) => "authenticated browser session exited unexpectedly",
        BrowserEngineError::Internal(_) => "authenticated browser action failed",
    }
}

fn validate_and_check_project<'a>(
    project_slug: &'a str,
    board: Option<&Arc<BoardRuntime>>,
) -> Result<&'a str, (&'static str, String)> {
    let slug = validate_project_slug(project_slug).map_err(|message| ("invalid-project", message))?;
    if let Some(board) = board {
        let exists = board.all_changed().iter().any(|(known, _, _)| known == slug);
        if !exists {
            return Err(("project-not-found", format!("unknown project {slug:?}")));
        }
    }
    Ok(slug)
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
    /// shared [`BrowserService`]. Enforces Counsel read-only (`NotAllowed`) and per-run launched
    /// effective `BrowserUse == ConsensFlow` (`Refused`) BEFORE invoking any browser engine.
    /// Invoked completely outside `self.turn` so slow browser actions never block `Stop` or
    /// concurrent board calls.
    pub(crate) fn handle_browser_call(
        &self,
        caller: &Caller,
        project: &Project,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        let effective = match caller {
            Caller::Member(member) => self.caller_effective_browser(member.id, member.scope),
            Caller::Person => None,
        };
        BrowserService::authorize_member_effective_browser(caller, effective)?;
        self.browser().seed_host_env(self.env());
        self.browser().handle_board_call(caller, project, call)
    }
}
