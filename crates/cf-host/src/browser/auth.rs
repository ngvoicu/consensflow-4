//! Authenticated CF4-managed persistent browser handover & single host-shared profile lifecycle
//! (`BCU-08`, `m-4532`, `m-4556`, `eval-bcu-04b`, `m-5229`, `m-5235`).
//!
//! Guarantees:
//! - One host-shared persistent profile directory `<browser_root>/host-profile` per host, separate
//!   from the user's personal Chrome profile, with symlink/traversal refusal and zero auto-import
//!   or deletion of legacy `<browser_root>/profiles/<slug>` directories.
//! - Plain-language host-shared + same-user boundary notice (`SAME_USER_NOTICE`) without recurring
//!   approvals or false OS-isolation promises (`m-4556`, `m-5229`).
//! - Atomic fence & drain on `BrowserAuthOpen`, suspending ALL agent `BrowserRun(Authenticated)`
//!   and `BrowserDiagnose` calls across the entire host while keeping `BrowserRun(Isolated)`
//!   completely independent.
//! - Fail-closed `verify_profile_unlocked`: NEVER deletes live or unverified Chromium profile locks.
//! - Retains unclosed session handles on `CleanupPending` so subsequent `Stop`/`Clear` retries.
//! - Host-wide single-agent exclusivity via [`AuthenticatedHolder`] (`project_incarnation`,
//!   `member_id`, `task_id`, `run_gen`) so switching projects reuses saved logins in a fresh
//!   browser process/context with zero inherited working tabs, viewer, or in-flight commands.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cf_proto::{
    BrowserAuthSessionView, BrowserAuthState, BrowserLoginRequestView, BrowserLoginRequester, PersistentBrowserKind,
};

use super::process::{ensure_private_dir, write_private_file_atomic, StartGate, StartReservation, StartScope};
use super::sanitize::verify_path_under_root;
use super::{BrowserEngineError, BrowserShutdownState, OwnedBrowserSession};

/// Single host-shared persistent CF4 browser profile directory directly under `<browser_root>/`.
pub const HOST_PROFILE_DIR: &str = "host-profile";

/// Non-secret marker written inside `<browser_root>/host-profile` when a manual sign-in handover
/// was interrupted abnormally so retry or host restart NEVER bypasses positive clean-exit handover
/// (`eval-bcu-04b`).
pub const HANDOVER_INTERRUPTED_MARKER: &str = ".cf4-handover-interrupted";

/// Honest plain-language host-shared + same-user boundary notice surfaced in
/// `BrowserAuthSessionView` (`m-4556`, `m-5229`).
pub const SAME_USER_NOTICE: &str = "Saved logins in the CF4 browser are shared across projects on this host. During manual sign-in, ConsensFlow suspends authenticated browser automation, captures, tracing, and diagnostics on this host (isolated disposable browser sessions remain available). Other processes running under the same OS user account on this host could still observe the browser profile or display.";

/// Bounded graceful shutdown deadline when closing a manual sign-in browser on resume/stop/clear.
pub const MANUAL_CLOSE_DEADLINE_MS: u64 = 5_000;
/// Bounded shutdown deadline when closing a controlled persistent browser session.
pub const CONTROLLED_CLOSE_DEADLINE_MS: u64 = 4_000;
/// Default TTL after which an unresolved agent-requested login handover expires automatically (`m-5611`).
pub const DEFAULT_LOGIN_REQUEST_TTL: Duration = Duration::from_secs(15 * 60);
/// Maximum number of distinct origins with pending agent login requests per host (`m-5611`).
pub const MAX_PENDING_LOGIN_REQUESTS: usize = 32;
/// Error returned when a profile directory still carries a live or unverified lock entry.
pub const PROFILE_LOCKED_ERR: &str =
    "browser profile is still locked by a live or unverified process; close the browser cleanly before resuming or clearing";

/// Outcome of resolving one or more host-scoped pending login requests (`m-5611`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoginResolution {
    Completed,
    Dismissed,
    Expired,
    Cleared,
}

/// Tracks whether an active `AwaitingLogin` manual sign-in handover was opened for a specific
/// canonical origin or explicitly without a URL (`m-5611`), distinguishing an explicit URL-less
/// handover from "no active manual handover" (`None`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveManualHandover {
    SpecificOrigin(String),
    UnspecifiedUrl,
}

/// Internal record of one distinct agent waiting on a host-scoped pending login request (`m-5611`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingLoginRequester {
    pub project_id: i64,
    pub project_incarnation: u64,
    pub project_slug: String,
    pub member_id: Option<i64>,
    pub member_name: String,
    pub task_id: Option<i64>,
    pub reason: String,
    /// Validated login URL supplied by this requester (kept host-internal so wire
    /// `BrowserLoginRequester` stays unchanged while the surfaced request URL tracks a surviving
    /// requester whenever another requester is removed).
    pub url: String,
}

impl PendingLoginRequester {
    fn dedup_key(&self) -> (u64, Option<i64>, Option<i64>) {
        (self.project_incarnation, self.member_id, self.task_id)
    }

    fn to_view(&self) -> BrowserLoginRequester {
        BrowserLoginRequester {
            project_id: self.project_id,
            project_slug: self.project_slug.clone(),
            member: self.member_name.clone(),
            task_id: self.task_id.map(cf_proto::board::task_label),
            reason: self.reason.clone(),
        }
    }
}

/// Internal record of one host-scoped pending login request merged by canonical `origin` (`m-5611`, `m-6131`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingLoginRequest {
    pub id: String,
    pub origin: String,
    pub requesters: Vec<PendingLoginRequester>,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
    pub open_error: Option<String>,
}

impl PendingLoginRequest {
    fn active_url(&self) -> &str {
        self.requesters.first().map(|r| r.url.as_str()).unwrap_or("")
    }

    fn to_view(&self, host_label: &str) -> BrowserLoginRequestView {
        BrowserLoginRequestView {
            id: self.id.clone(),
            host_label: host_label.to_owned(),
            origin: self.origin.clone(),
            url: self.active_url().to_owned(),
            requesters: self.requesters.iter().map(PendingLoginRequester::to_view).collect(),
            created_at_ms: self.created_at_ms,
            expires_at_ms: self.expires_at_ms,
            open_error: self.open_error.clone(),
        }
    }
}

/// Identifies the single active run across this host holding the host-shared
/// `ControlledPersistent` browser session, ensuring host-wide single-agent exclusivity and clean
/// session boundaries across projects, incarnations, members, tasks, and run generations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthenticatedHolder {
    pub project_incarnation: u64,
    pub member_id: Option<i64>,
    pub task_id: Option<i64>,
    pub run_gen: Option<i64>,
}

/// Active controlled persistent session on this host, strictly bound to its owning
/// [`AuthenticatedHolder`] so sibling agents, tasks, or projects never silently inherit open tabs
/// or close another holder's live browser session.
pub struct ControlledSessionSlot {
    pub session: Arc<dyn OwnedBrowserSession>,
    pub holder: AuthenticatedHolder,
    pub generation: u64,
    /// Serializes operations against the host-shared persistent profile without blocking `Stop`
    /// (which fences `generation` and calls `session.close()` out of band).
    pub op_lock: Mutex<()>,
}

impl ControlledSessionSlot {
    pub fn owned_by(&self, holder: AuthenticatedHolder) -> bool {
        self.holder == holder
    }
}

/// Lifecycle state of the single host-wide `ControlledPersistent` browser slot so two holders can
/// NEVER launch concurrently on `<browser_root>/host-profile` and no second holder can start while
/// a detached controlled session is still closing (`T-1660` #1).
enum ControlledSlotState {
    Vacant,
    Launching { holder: AuthenticatedHolder, lease_id: u64 },
    Active(Arc<ControlledSessionSlot>),
    Closing { lease_id: u64 },
}

/// Identity + exact URL of a pending `For You` login request that authorized a `ManualOnly` launch
/// (prevents stale auto-open or `Show browser` launches after cancellation or same-origin replacement).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedLoginRequest {
    pub id: String,
    pub origin: String,
    pub url: String,
}

/// Why `AuthRegistry::install_manual_session` rejected a newly-spawned `ManualOnly` browser.
pub enum InstallManualError {
    /// A concurrent `Stop`/`Clear`/drain bumped `generation` or left `AwaitingLogin` while launching.
    Fenced(Arc<dyn OwnedBrowserSession>),
    /// The auto-opened login request's last requester was cancelled/expired during spawn.
    LoginRequestCancelled(Arc<dyn OwnedBrowserSession>),
}

/// Result of atomically checking or reserving exclusive `ControlledPersistent` ownership before
/// `probe_in_env` / `engine.start_in_env`.
pub enum ControlledAcquire {
    Existing { generation: u64, slot: Arc<ControlledSessionSlot> },
    ReservedLaunch { generation: u64, guard: ControlledLaunchGuard },
}

/// RAII guard holding exclusive `Launching` ownership of `<browser_root>/host-profile` until
/// either promoted to `Active` via [`AuthRegistry::install_controlled_session`] or dropped (after
/// any failed/fenced session is closed and any `CleanupPending` handle retained).
pub struct ControlledLaunchGuard {
    entry: Arc<Mutex<Option<HostAuthEntry>>>,
    lease_id: u64,
    armed: bool,
}

impl ControlledLaunchGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ControlledLaunchGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.as_mut() {
            if matches!(entry.controlled, ControlledSlotState::Launching { lease_id, .. } if lease_id == self.lease_id)
            {
                entry.controlled = ControlledSlotState::Vacant;
            }
        }
    }
}

/// RAII guard holding exclusive `Closing` ownership of `<browser_root>/host-profile` while a
/// detached `ControlledPersistent` session runs `close_and_confirm` (and until any
/// `CleanupPending` handle is published into `pending_cleanup`).
pub struct ControlledCloseGuard {
    entry: Arc<Mutex<Option<HostAuthEntry>>>,
    lease_id: u64,
}

impl Drop for ControlledCloseGuard {
    fn drop(&mut self) {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.as_mut() {
            if matches!(entry.controlled, ControlledSlotState::Closing { lease_id } if lease_id == self.lease_id) {
                entry.controlled = ControlledSlotState::Vacant;
            }
        }
    }
}

/// Host-scoped authentication handover state held in memory by `BrowserService`.
pub struct HostAuthEntry {
    pub state: BrowserAuthState,
    pub updated_at_ms: u64,
    pub generation: u64,
    pub manual_session: Option<Arc<dyn OwnedBrowserSession>>,
    controlled: ControlledSlotState,
    next_lease_id: u64,
    /// Sessions whose `close()` returned `CleanupPending` or `Err`; retained so subsequent
    /// `Stop`/`Clear`/`Resume`/`Open` retries teardown rather than dropping ownership.
    pub pending_cleanup: Vec<Arc<dyn OwnedBrowserSession>>,
    /// Timestamp when `AwaitingLogin` began (used by the unattached-viewer watchdog on headless Linux).
    pub awaiting_login_since: Option<Instant>,
    /// Whether `AwaitingLogin` was opened on a headless display (subject to unattached-viewer expiry).
    pub awaiting_login_headless: bool,
    /// Client connection ID that owns the active `AwaitingLogin` manual browser / remote viewer.
    pub owner_conn_id: Option<u64>,
    /// True after an interrupted/abnormal manual browser handover until a fresh clean exit or clear.
    pub handover_interrupted: bool,
    /// Active manual sign-in handover target, set ONLY while an `AwaitingLogin` manual session is
    /// active and cleared on `Resume`, `Stop`, `Clear`, abort, expiry, or disconnect.
    pub active_handover: Option<ActiveManualHandover>,
    /// True iff the active `AwaitingLogin` manual session was opened for an agent login request
    /// (auto-opened by `requestLogin` or opened via `Show browser`), so `Dismiss` or expiry of
    /// that request cleanly tears down the manual session without interrupting manual Settings
    /// sessions (`m-6131`).
    pub opened_for_login_request: bool,
    /// Host-scoped pending agent login requests merged by canonical origin (`m-5611`).
    pub pending_login_requests: Vec<PendingLoginRequest>,
    next_login_request_id: u64,
}

impl HostAuthEntry {
    pub fn new(initial: BrowserAuthState, now_ms: u64) -> Self {
        Self {
            state: initial,
            updated_at_ms: now_ms,
            generation: 1,
            manual_session: None,
            controlled: ControlledSlotState::Vacant,
            next_lease_id: 1,
            pending_cleanup: Vec::new(),
            awaiting_login_since: None,
            awaiting_login_headless: false,
            owner_conn_id: None,
            handover_interrupted: false,
            active_handover: None,
            opened_for_login_request: false,
            pending_login_requests: Vec::new(),
            next_login_request_id: 1,
        }
    }

    /// Advances `updated_at_ms` strictly monotonically so rapid same-millisecond auth state or
    /// pending-login mutations always produce a newer snapshot timestamp.
    fn touch_updated_at(&mut self, now_ms: u64) {
        self.updated_at_ms = now_ms.max(self.updated_at_ms.saturating_add(1));
    }

    fn alloc_lease_id(&mut self) -> u64 {
        let id = self.next_lease_id;
        self.next_lease_id = self.next_lease_id.saturating_add(1).max(1);
        id
    }

    fn alloc_login_request_id(&mut self) -> u64 {
        let id = self.next_login_request_id;
        self.next_login_request_id = self.next_login_request_id.saturating_add(1).max(1);
        id
    }
}

/// Coordinator holding this host's single authenticated handover state (`BrowserAuthState`) and
/// host-profile path validation.
#[derive(Default)]
pub struct AuthRegistry {
    entry: Arc<Mutex<Option<HostAuthEntry>>>,
}

/// Snapshot of an active `AwaitingLogin` manual session and its handover target (`m-6131`).
pub struct ActiveAwaitingLoginInfo {
    pub manual: Arc<dyn OwnedBrowserSession>,
    pub active_handover: Option<ActiveManualHandover>,
}

/// Atomic claim result for `requestLogin` auto-opening the host CF4 browser (`m-6131`, `T-1961`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoOpenClaim {
    /// Atomically claimed `AwaitingLogin` from `prior_state` while `controlled` was `Vacant`.
    /// No competing agent can reserve `ControlledPersistent` while `state == AwaitingLogin`.
    Claimed { prior_state: BrowserAuthState, claim_generation: u64 },
    /// Pending request was already removed/dismissed.
    NotPending,
    /// Host is already in `AwaitingLogin` (never interrupt!).
    AlreadyAwaitingLogin { same_origin: bool },
    /// Another agent currently holds/launches/closes `ControlledPersistent` (defer without interrupting!).
    ControlledBusy,
}

impl AuthRegistry {
    /// Called only with the host's auth transition lock held. The public Stopped
    /// status cannot distinguish a successful close from an unclosed session.
    pub(super) fn permits_desktop(&self) -> bool {
        self.entry.try_lock().is_ok_and(|entry| Self::cleanup_confirmed(entry.as_ref()))
    }

    /// Only the blocking browser transition may wait for a concurrent status
    /// reader. A transient read must not strand the cross-home interlock.
    pub(super) fn can_release_sign_in(&self) -> bool {
        self.entry.lock().is_ok_and(|entry| Self::cleanup_confirmed(entry.as_ref()))
    }

    fn cleanup_confirmed(entry: Option<&HostAuthEntry>) -> bool {
        entry.is_none_or(|e| {
            e.state != BrowserAuthState::AwaitingLogin && e.manual_session.is_none() && e.pending_cleanup.is_empty()
        })
    }

    /// Returns the validated `<browser_root>/host-profile` path, refusing symlinks or escapes on
    /// either `browser_root` or `host-profile`.
    pub fn host_profile_dir(browser_root: &Path) -> Result<PathBuf, String> {
        let target = browser_root.join(HOST_PROFILE_DIR);
        verify_path_under_root(browser_root, &target)?;
        Ok(target)
    }

    /// Returns whether a real (non-symlink) `<browser_root>/host-profile` directory exists on disk.
    pub fn host_profile_exists_on_disk(browser_root: &Path) -> Result<bool, String> {
        let target = Self::host_profile_dir(browser_root)?;
        match std::fs::symlink_metadata(&target) {
            Ok(meta) if meta.file_type().is_symlink() => {
                Err("refusing to access symlinked browser profile directory".to_owned())
            }
            Ok(meta) if meta.is_dir() => Ok(true),
            Ok(_) => Err("browser profile path exists but is not a directory".to_owned()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(format!("failed to inspect browser profile path: {e}")),
        }
    }

    /// Returns the host's current [`BrowserAuthState`], inferring `Stopped` (never implicit
    /// `Authenticated` across host restarts!) if `<browser_root>/host-profile` already exists.
    pub fn current_state(&self, browser_root: &Path) -> BrowserAuthState {
        let guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.as_ref() {
            return entry.state;
        }
        drop(guard);
        match Self::host_profile_exists_on_disk(browser_root) {
            Ok(true) => BrowserAuthState::Stopped,
            _ => BrowserAuthState::Idle,
        }
    }

    /// Builds an owner-facing host-level [`BrowserAuthSessionView`] snapshot.
    #[allow(clippy::too_many_arguments)]
    pub fn status_view(
        &self,
        browser_root: &Path,
        now_ms: u64,
        host_label: &str,
        interactive_viewer_available: bool,
        viewer_token_active: bool,
        persistent_browser_kind: Option<PersistentBrowserKind>,
        persistent_browser_label: Option<String>,
        persistent_browser_notice: Option<String>,
    ) -> BrowserAuthSessionView {
        let (state, updated_at_ms, pending_login_requests, active_login_origin) = {
            let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = guard.get_or_insert_with(|| {
                let initial = match Self::host_profile_exists_on_disk(browser_root) {
                    Ok(true) => BrowserAuthState::Stopped,
                    _ => BrowserAuthState::Idle,
                };
                HostAuthEntry::new(initial, now_ms)
            });
            let pending = entry
                .pending_login_requests
                .iter()
                .filter(|req| req.expires_at_ms > now_ms)
                .map(|req| req.to_view(host_label))
                .collect();
            let active_origin = if entry.state == BrowserAuthState::AwaitingLogin {
                match &entry.active_handover {
                    Some(ActiveManualHandover::SpecificOrigin(origin)) => Some(origin.clone()),
                    _ => None,
                }
            } else {
                None
            };
            (entry.state, entry.updated_at_ms, pending, active_origin)
        };
        BrowserAuthSessionView {
            state,
            same_user_notice: Some(SAME_USER_NOTICE.to_owned()),
            persistent_browser_kind,
            persistent_browser_label,
            persistent_browser_notice,
            interactive_viewer_available,
            viewer_token_active,
            updated_at_ms,
            pending_login_requests,
            active_login_origin,
        }
    }

    /// Advances `updated_at_ms` strictly monotonically when host auth metadata changes outside
    /// state transitions (e.g. interactive viewer start/stop).
    pub fn touch_updated_at(&self, now_ms: u64) {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.as_mut() {
            entry.touch_updated_at(now_ms);
        }
    }

    /// Registers or merges a host-scoped pending login request keyed by canonical `origin`
    /// (`m-5611`), deduplicating repeat requests from the same
    /// `(project_incarnation, member_id, task_id)` while preserving every requester's own validated
    /// URL so removing an earlier requester never retains its URL.
    pub fn register_login_request(
        &self,
        browser_root: &Path,
        now_ms: u64,
        ttl: Duration,
        origin: String,
        requester: PendingLoginRequester,
    ) -> Result<String, String> {
        let ttl_ms = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX).max(1);
        let expires_at_ms = now_ms.saturating_add(ttl_ms);

        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.get_or_insert_with(|| {
            let initial = match Self::host_profile_exists_on_disk(browser_root) {
                Ok(true) => BrowserAuthState::Stopped,
                _ => BrowserAuthState::Idle,
            };
            HostAuthEntry::new(initial, now_ms)
        });

        if let Some(existing) = entry.pending_login_requests.iter_mut().find(|req| req.origin == origin) {
            existing.expires_at_ms = expires_at_ms;
            let key = requester.dedup_key();
            if let Some(prior) = existing.requesters.iter_mut().find(|r| r.dedup_key() == key) {
                prior.project_slug = requester.project_slug;
                prior.member_name = requester.member_name;
                prior.reason = requester.reason;
                prior.url = requester.url;
            } else {
                existing.requesters.push(requester);
            }
            let id = existing.id.clone();
            entry.touch_updated_at(now_ms);
            return Ok(id);
        }

        if entry.pending_login_requests.len() >= MAX_PENDING_LOGIN_REQUESTS {
            return Err(format!(
                "too many pending sign-in requests on this host (maximum {MAX_PENDING_LOGIN_REQUESTS}); wait for existing sign-in requests to complete, be dismissed, or expire"
            ));
        }

        let id = format!("login-{}", entry.alloc_login_request_id());
        entry.pending_login_requests.push(PendingLoginRequest {
            id: id.clone(),
            origin,
            requesters: vec![requester],
            created_at_ms: now_ms,
            expires_at_ms,
            open_error: None,
        });
        entry.touch_updated_at(now_ms);
        Ok(id)
    }

    /// Sets or clears the actionable auto-open error surfaced on a pending login request matched
    /// strictly by request ID (`m-6131`, `T-1965`), so a cancelled/superseded request can never
    /// overwrite a replacement request's `open_error` on the same origin.
    pub fn set_login_request_open_error_by_id(
        &self,
        request_id: &str,
        open_error: Option<String>,
        now_ms: u64,
    ) -> bool {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.as_mut() else {
            return false;
        };
        let Some(req) = entry.pending_login_requests.iter_mut().find(|req| req.id == request_id) else {
            return false;
        };
        if req.open_error == open_error {
            return false;
        }
        req.open_error = open_error;
        entry.touch_updated_at(now_ms);
        true
    }

    /// Sets or clears the actionable auto-open error surfaced on a pending login request (`m-6131`).
    pub fn set_login_request_open_error(&self, origin: &str, open_error: Option<String>, now_ms: u64) -> bool {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.as_mut() else {
            return false;
        };
        let Some(req) = entry.pending_login_requests.iter_mut().find(|req| req.origin == origin) else {
            return false;
        };
        if req.open_error == open_error {
            return false;
        }
        req.open_error = open_error;
        entry.touch_updated_at(now_ms);
        true
    }

    /// Returns the exact pending login request identity + live URL for `request_id`, if present.
    pub fn pending_login_for_id(&self, request_id: &str) -> Option<ExpectedLoginRequest> {
        let guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_ref()?.pending_login_requests.iter().find(|req| req.id == request_id).map(|req| ExpectedLoginRequest {
            id: req.id.clone(),
            origin: req.origin.clone(),
            url: req.active_url().to_owned(),
        })
    }

    /// Returns the exact pending login request matching both `origin` and canonical `url`, if present.
    pub fn pending_login_for_origin_and_url(&self, origin: &str, url: &str) -> Option<ExpectedLoginRequest> {
        let guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_ref()?.pending_login_requests.iter().find(|req| req.origin == origin && req.active_url() == url).map(
            |req| ExpectedLoginRequest {
                id: req.id.clone(),
                origin: req.origin.clone(),
                url: req.active_url().to_owned(),
            },
        )
    }

    /// Returns whether the exact pending login request `(id, origin, url)` still exists.
    pub fn has_pending_login(&self, expected: &ExpectedLoginRequest) -> bool {
        let guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_ref().is_some_and(|entry| {
            entry
                .pending_login_requests
                .iter()
                .any(|req| req.id == expected.id && req.origin == expected.origin && req.active_url() == expected.url)
        })
    }

    /// Returns the canonical origin of pending login request `request_id`, if present.
    pub fn pending_login_origin(&self, request_id: &str) -> Option<String> {
        let guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_ref()?.pending_login_requests.iter().find(|req| req.id == request_id).map(|req| req.origin.clone())
    }

    /// Atomically checks `pending_login_requests` (strictly by `request_id` + `origin`),
    /// `AwaitingLogin`, and `ControlledSlotState::Vacant` under `auth.entry` and transitions
    /// `state -> AwaitingLogin` BEFORE any readiness probe or drain runs so no concurrent agent
    /// can slip in and launch `ControlledPersistent` during the probe (`m-6131`, `T-1961`, `T-1965`).
    pub fn try_claim_auto_open_for_login(
        &self,
        browser_root: &Path,
        request_id: &str,
        origin: &str,
        now_ms: u64,
    ) -> AutoOpenClaim {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.get_or_insert_with(|| {
            let initial = match Self::host_profile_exists_on_disk(browser_root) {
                Ok(true) => BrowserAuthState::Stopped,
                _ => BrowserAuthState::Idle,
            };
            HostAuthEntry::new(initial, now_ms)
        });
        if !entry.pending_login_requests.iter().any(|req| req.id == request_id && req.origin == origin) {
            return AutoOpenClaim::NotPending;
        }
        if entry.state == BrowserAuthState::AwaitingLogin {
            let same_origin = matches!(
                entry.active_handover,
                Some(ActiveManualHandover::SpecificOrigin(ref active)) if active == origin
            );
            return AutoOpenClaim::AlreadyAwaitingLogin { same_origin };
        }
        if !matches!(entry.controlled, ControlledSlotState::Vacant) {
            return AutoOpenClaim::ControlledBusy;
        }
        let prior_state = entry.state;
        entry.state = BrowserAuthState::AwaitingLogin;
        entry.generation = entry.generation.saturating_add(1);
        entry.touch_updated_at(now_ms);
        AutoOpenClaim::Claimed { prior_state, claim_generation: entry.generation }
    }

    /// Restores `prior_state` if a claimed auto-open failed before `launch_manual_browser_locked`
    /// ran (e.g. `persistent_runtime_ready` failed) and no newer transition superseded `claim_generation`.
    pub fn rollback_auto_open_claim(&self, claim_generation: u64, prior_state: BrowserAuthState, now_ms: u64) {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.as_mut() {
            if entry.generation == claim_generation
                && entry.state == BrowserAuthState::AwaitingLogin
                && entry.manual_session.is_none()
            {
                entry.state = prior_state;
                entry.generation = entry.generation.saturating_add(1);
                entry.touch_updated_at(now_ms);
            }
        }
    }

    /// Returns the active `AwaitingLogin` manual session and handover target, if any (`m-6131`).
    pub fn active_awaiting_login_info(&self) -> Option<ActiveAwaitingLoginInfo> {
        let guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.as_ref()?;
        if entry.state != BrowserAuthState::AwaitingLogin {
            return None;
        }
        let manual = entry.manual_session.as_ref().map(Arc::clone)?;
        Some(ActiveAwaitingLoginInfo { manual, active_handover: entry.active_handover.clone() })
    }

    /// Returns `true` iff the active `AwaitingLogin` manual browser was opened for a pending login
    /// request matching `origin` (so `Dismiss` or expiry of that request cleanly ends the manual
    /// session while preserving manual Settings sessions, `m-6131`).
    pub fn should_close_manual_for_login_origin(&self, origin: &str) -> bool {
        let guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_ref().is_some_and(|entry| {
            entry.state == BrowserAuthState::AwaitingLogin
                && entry.opened_for_login_request
                && matches!(&entry.active_handover, Some(ActiveManualHandover::SpecificOrigin(active)) if active == origin)
        })
    }

    /// Removes and returns one pending login request matching `request_id`, if present.
    pub fn dismiss_login_request(&self, request_id: &str, now_ms: u64) -> Option<PendingLoginRequest> {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.as_mut()?;
        let pos = entry.pending_login_requests.iter().position(|req| req.id == request_id)?;
        let removed = entry.pending_login_requests.remove(pos);
        entry.touch_updated_at(now_ms);
        Some(removed)
    }

    /// Drains and returns all pending login requests whose `expires_at_ms <= now_ms`.
    pub fn take_expired_login_requests(&self, now_ms: u64) -> Vec<PendingLoginRequest> {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.as_mut() else {
            return Vec::new();
        };
        let mut expired = Vec::new();
        let mut keep = Vec::with_capacity(entry.pending_login_requests.len());
        for req in entry.pending_login_requests.drain(..) {
            if req.expires_at_ms <= now_ms {
                expired.push(req);
            } else {
                keep.push(req);
            }
        }
        entry.pending_login_requests = keep;
        if !expired.is_empty() {
            entry.touch_updated_at(now_ms);
        }
        expired
    }

    /// Returns the shortest remaining wait until the next pending login request expires.
    pub fn next_login_request_expiry(&self, now_ms: u64) -> Option<Duration> {
        let guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.as_ref()?;
        entry
            .pending_login_requests
            .iter()
            .map(|req| Duration::from_millis(req.expires_at_ms.saturating_sub(now_ms)))
            .min()
    }

    /// Removes matching requesters from all pending login requests, recomputes each surviving
    /// request's active URL from its remaining requesters, and drops any request whose `requesters`
    /// becomes empty. Returns `(changed, removed_origins)` where `removed_origins` names origins
    /// whose LAST requester was removed (`m-6131`, `T-1961`).
    pub fn remove_login_requesters_where(
        &self,
        now_ms: u64,
        pred: impl Fn(&PendingLoginRequester) -> bool,
    ) -> (bool, Vec<String>) {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.as_mut() else {
            return (false, Vec::new());
        };
        let mut changed = false;
        let mut removed_origins = Vec::new();
        let mut keep = Vec::with_capacity(entry.pending_login_requests.len());
        for mut req in entry.pending_login_requests.drain(..) {
            let before = req.requesters.len();
            req.requesters.retain(|r| !pred(r));
            if req.requesters.len() != before {
                changed = true;
            }
            if req.requesters.is_empty() {
                removed_origins.push(req.origin);
            } else {
                keep.push(req);
            }
        }
        entry.pending_login_requests = keep;
        if changed {
            entry.touch_updated_at(now_ms);
        }
        (changed, removed_origins)
    }

    /// Atomically transitions the host auth state to `Authenticated`, resolves pending login
    /// requests ONLY for an active manual handover (`SpecificOrigin` -> matching origin only;
    /// `UnspecifiedUrl` -> all pending requests; `None` -> zero requests), and clears
    /// `active_handover` (`m-5611`).
    pub fn complete_handover_and_resolve(&self, now_ms: u64) -> Vec<PendingLoginRequest> {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.get_or_insert_with(|| HostAuthEntry::new(BrowserAuthState::Authenticated, now_ms));
        entry.state = BrowserAuthState::Authenticated;
        entry.generation = entry.generation.saturating_add(1);
        entry.touch_updated_at(now_ms);
        entry.awaiting_login_since = None;
        entry.awaiting_login_headless = false;
        entry.owner_conn_id = None;
        entry.opened_for_login_request = false;

        match entry.active_handover.take() {
            Some(ActiveManualHandover::SpecificOrigin(origin)) => {
                let mut resolved = Vec::new();
                let mut keep = Vec::with_capacity(entry.pending_login_requests.len());
                for req in entry.pending_login_requests.drain(..) {
                    if req.origin == origin {
                        resolved.push(req);
                    } else {
                        keep.push(req);
                    }
                }
                entry.pending_login_requests = keep;
                resolved
            }
            Some(ActiveManualHandover::UnspecifiedUrl) => std::mem::take(&mut entry.pending_login_requests),
            None => Vec::new(),
        }
    }

    /// Atomically transitions the host auth state to `Idle`, clears `active_handover`, and drains
    /// all pending login requests after a confirmed profile clear (`m-5611`).
    pub fn clear_profile_and_resolve_all(&self, now_ms: u64) -> Vec<PendingLoginRequest> {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.get_or_insert_with(|| HostAuthEntry::new(BrowserAuthState::Idle, now_ms));
        entry.state = BrowserAuthState::Idle;
        entry.generation = entry.generation.saturating_add(1);
        entry.touch_updated_at(now_ms);
        entry.awaiting_login_since = None;
        entry.awaiting_login_headless = false;
        entry.owner_conn_id = None;
        entry.active_handover = None;
        entry.opened_for_login_request = false;
        std::mem::take(&mut entry.pending_login_requests)
    }

    /// Atomically bumps the host generation and detaches any active `ManualOnly`,
    /// `ControlledPersistent`, and previously retained `pending_cleanup` sessions so the caller
    /// can close all of them off-lock and re-retain any that fail to confirm exit.
    pub fn fence_and_detach_for_cleanup(
        &self,
        next_state: Option<BrowserAuthState>,
        now_ms: u64,
    ) -> (u64, Vec<Arc<dyn OwnedBrowserSession>>) {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.get_or_insert_with(|| HostAuthEntry::new(BrowserAuthState::Idle, now_ms));
        entry.generation = entry.generation.saturating_add(1);
        entry.touch_updated_at(now_ms);
        if let Some(st) = next_state {
            entry.state = st;
            entry.active_handover = None;
            if st != BrowserAuthState::AwaitingLogin {
                entry.awaiting_login_since = None;
                entry.awaiting_login_headless = false;
                entry.owner_conn_id = None;
                entry.opened_for_login_request = false;
            }
        }
        let mut sessions = std::mem::take(&mut entry.pending_cleanup);
        if matches!(entry.controlled, ControlledSlotState::Active(_)) {
            if let ControlledSlotState::Active(ctrl) =
                std::mem::replace(&mut entry.controlled, ControlledSlotState::Vacant)
            {
                sessions.push(Arc::clone(&ctrl.session));
            }
        }
        if let Some(manual) = entry.manual_session.take() {
            entry.active_handover = None;
            entry.opened_for_login_request = false;
            sessions.push(manual);
        }
        (entry.generation, sessions)
    }

    /// Rejects a foreign connection from calling `BrowserAuthOpen` while another `conn_id`
    /// already owns an active `AwaitingLogin` session on this host.
    pub fn check_auth_open_owner(&self, conn_id: Option<u64>) -> Result<(), String> {
        let guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.as_ref() else {
            return Ok(());
        };
        if entry.state == BrowserAuthState::AwaitingLogin {
            if let Some(existing) = entry.owner_conn_id {
                if conn_id != Some(existing) {
                    return Err(
                        "another window already holds the active CF4 sign-in browser on this host; close or stop it first"
                            .to_owned(),
                    );
                }
            }
        }
        Ok(())
    }

    /// Rejects a foreign or unidentified client connection (`caller != Some(bound)`) from invoking
    /// `BrowserAuthResume`, `BrowserAuthClear`, `BrowserAuthStop`, or `BrowserLoginDismiss` while
    /// another window owns an active `AwaitingLogin` session on this host.
    pub fn check_active_awaiting_login_owner(&self, conn_id: Option<u64>) -> Result<(), String> {
        let guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.as_ref() else {
            return Ok(());
        };
        if entry.state == BrowserAuthState::AwaitingLogin {
            if let Some(existing) = entry.owner_conn_id {
                if conn_id != Some(existing) {
                    return Err("another window owns this active sign-in session".to_owned());
                }
            }
        }
        Ok(())
    }

    /// Persists `<browser_root>/host-profile/.cf4-handover-interrupted` and sets
    /// `handover_interrupted = true` BEFORE launching `ManualOnly`, failing closed (`Err`) if the
    /// marker cannot be written! Returns `Ok(was_already_interrupted)` so callers can roll back
    /// ONLY if `ManualOnly` was never launched AND the profile was not already interrupted.
    pub fn mark_handover_pending_for_launch(&self, browser_root: &Path, now_ms: u64) -> Result<bool, String> {
        let was_already = self.is_handover_interrupted(browser_root);
        let profile_dir = Self::host_profile_dir(browser_root)?;
        match std::fs::symlink_metadata(&profile_dir) {
            Ok(m) if !m.file_type().is_symlink() && m.is_dir() => {}
            Ok(_) => return Err("refusing to write handover marker into non-directory or symlink profile".to_owned()),
            Err(err) => return Err(format!("failed to inspect browser profile before launching sign-in: {err}")),
        }
        let marker = profile_dir.join(HANDOVER_INTERRUPTED_MARKER);
        write_private_file_atomic(&marker, b"interrupted\n")
            .map_err(|err| format!("failed to persist browser handover marker before launch: {err}"))?;
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.get_or_insert_with(|| HostAuthEntry::new(BrowserAuthState::Stopped, now_ms));
        entry.handover_interrupted = true;
        entry.touch_updated_at(now_ms);
        Ok(was_already)
    }

    /// Marks the manual handover as interrupted in memory AND persists the non-secret
    /// `.cf4-handover-interrupted` marker inside `<browser_root>/host-profile` so retries and host
    /// restarts cannot bypass positive clean-exit verification.
    pub fn mark_handover_interrupted(&self, browser_root: &Path, now_ms: u64) {
        {
            let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = guard.get_or_insert_with(|| HostAuthEntry::new(BrowserAuthState::Stopped, now_ms));
            entry.handover_interrupted = true;
            entry.touch_updated_at(now_ms);
        }
        if let Ok(profile_dir) = Self::host_profile_dir(browser_root) {
            if matches!(std::fs::symlink_metadata(&profile_dir), Ok(m) if !m.file_type().is_symlink() && m.is_dir()) {
                let marker = profile_dir.join(HANDOVER_INTERRUPTED_MARKER);
                if let Err(err) = write_private_file_atomic(&marker, b"interrupted\n") {
                    tracing::warn!(error = %err, "failed to persist browser handover interrupted marker");
                }
            }
        }
    }

    /// Clears `handover_interrupted` in memory AND removes
    /// `<browser_root>/host-profile/.cf4-handover-interrupted` (called ONLY after a fresh
    /// `CleanExitStatus::CleanZero` or `BrowserAuthClear`).
    pub fn clear_handover_interrupted(&self, browser_root: &Path) {
        {
            let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(entry) = guard.as_mut() {
                entry.handover_interrupted = false;
            }
        }
        if let Ok(profile_dir) = Self::host_profile_dir(browser_root) {
            let marker = profile_dir.join(HANDOVER_INTERRUPTED_MARKER);
            if let Err(err) = std::fs::remove_file(&marker) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(error = %err, "failed to remove browser handover interrupted marker");
                }
            }
        }
    }

    /// Returns `true` if the previous manual handover was interrupted (either in memory or via the
    /// persisted `.cf4-handover-interrupted` marker on disk — failing closed on metadata errors).
    pub fn is_handover_interrupted(&self, browser_root: &Path) -> bool {
        let in_mem = {
            let guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.as_ref().is_some_and(|e| e.handover_interrupted)
        };
        if in_mem {
            return true;
        }
        let Ok(profile_dir) = Self::host_profile_dir(browser_root) else {
            return false;
        };
        let marker = profile_dir.join(HANDOVER_INTERRUPTED_MARKER);
        match std::fs::symlink_metadata(&marker) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Ok(_) | Err(_) => true,
        }
    }

    /// Read-only gate requiring this host to currently be in `BrowserAuthState::AwaitingLogin` and
    /// owned by `conn_id` (or unbound) before starting/attaching a remote viewer. Rejects
    /// non-`AwaitingLogin` states with `viewer-not-awaiting-login` and foreign connections with
    /// `viewer-busy` without mutating `owner_conn_id`.
    pub fn check_awaiting_login_for_viewer(&self, conn_id: u64) -> Result<u64, (&'static str, String)> {
        let guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.as_ref() else {
            return Err((
                "viewer-not-awaiting-login",
                "open the CF4 browser before starting the remote viewer".to_owned(),
            ));
        };
        if entry.state != BrowserAuthState::AwaitingLogin {
            return Err((
                "viewer-not-awaiting-login",
                "open the CF4 browser before starting the remote viewer".to_owned(),
            ));
        }
        match entry.owner_conn_id {
            Some(existing) if existing != conn_id => Err((
                "viewer-busy",
                "another window already holds the active remote viewer on this host; stop it first".to_owned(),
            )),
            _ => Ok(entry.generation),
        }
    }

    /// Binds `owner_conn_id` on an `AwaitingLogin` entry if not already bound at `BrowserAuthOpen`.
    pub fn bind_awaiting_login_owner_if_unset(&self, conn_id: u64) {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.as_mut() {
            if entry.state == BrowserAuthState::AwaitingLogin && entry.owner_conn_id.is_none() {
                entry.owner_conn_id = Some(conn_id);
            }
        }
    }

    /// Returns whether this host currently has an active `AwaitingLogin` session owned by `conn_id`.
    pub fn is_awaiting_login_owned_by_conn(&self, conn_id: u64) -> bool {
        let guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .as_ref()
            .is_some_and(|entry| entry.state == BrowserAuthState::AwaitingLogin && entry.owner_conn_id == Some(conn_id))
    }

    /// Peeks the active `ManualOnly` session handle WITHOUT detaching or terminating it (used by
    /// `BrowserAuthResume` to check positive clean exit first).
    pub fn peek_manual_session(&self) -> Option<(u64, Arc<dyn OwnedBrowserSession>)> {
        let guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.as_ref()?;
        entry.manual_session.as_ref().map(|s| (entry.generation, Arc::clone(s)))
    }

    /// Detaches the active `ManualOnly` session handle ONLY if generation still matches.
    pub fn detach_manual_if_current(&self, expected_generation: u64) -> Option<Arc<dyn OwnedBrowserSession>> {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.as_mut()?;
        if entry.generation != expected_generation {
            return None;
        }
        entry.awaiting_login_since = None;
        entry.awaiting_login_headless = false;
        entry.owner_conn_id = None;
        entry.manual_session.take()
    }

    /// Returns `true` if this host currently retains any unclosed `pending_cleanup` handles.
    pub fn has_pending_cleanup(&self) -> bool {
        let guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_ref().is_some_and(|e| !e.pending_cleanup.is_empty())
    }

    /// Re-attaches sessions that failed to confirm exit (`CleanupPending` / error) so ownership is
    /// NEVER dropped and subsequent `Stop`/`Clear` calls retry closing them. Also fences the host
    /// in `BrowserAuthState::Stopped`.
    pub fn retain_pending_cleanup(&self, unclosed: Vec<Arc<dyn OwnedBrowserSession>>, now_ms: u64) {
        if unclosed.is_empty() {
            return;
        }
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.get_or_insert_with(|| HostAuthEntry::new(BrowserAuthState::Stopped, now_ms));
        entry.state = BrowserAuthState::Stopped;
        entry.generation = entry.generation.saturating_add(1);
        entry.touch_updated_at(now_ms);
        entry.awaiting_login_since = None;
        entry.awaiting_login_headless = false;
        entry.owner_conn_id = None;
        entry.active_handover = None;
        entry.opened_for_login_request = false;
        entry.pending_cleanup.extend(unclosed);
    }

    /// Stores the active manual sign-in session if generation still matches and, when authorized
    /// by a pending `For You` login request (`expected_login`), that exact request `(id, origin, url)`
    /// STILL exists under the lock. Returns `Err(InstallManualError::*)` carrying the unstored
    /// session so the caller closes it immediately.
    #[allow(clippy::too_many_arguments)]
    pub fn install_manual_session(
        &self,
        expected_generation: u64,
        session: Arc<dyn OwnedBrowserSession>,
        headless: bool,
        owner_conn_id: Option<u64>,
        handover: ActiveManualHandover,
        expected_login: Option<&ExpectedLoginRequest>,
        now_ms: u64,
    ) -> Result<(), InstallManualError> {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.as_mut() else {
            return Err(InstallManualError::Fenced(session));
        };
        if entry.generation != expected_generation || entry.state != BrowserAuthState::AwaitingLogin {
            return Err(InstallManualError::Fenced(session));
        }
        // Atomically re-verify the EXACT authorizing pending login request `(id, origin, url)` at
        // install time (`T-1963` #4, `T-1965`): rejects both last-requester cancellation AND
        // same-origin replacement by a different tenant path while `start_in_env` ran!
        if let Some(expected) = expected_login {
            if !entry
                .pending_login_requests
                .iter()
                .any(|req| req.id == expected.id && req.origin == expected.origin && req.active_url() == expected.url)
            {
                return Err(InstallManualError::LoginRequestCancelled(session));
            }
        }
        entry.manual_session = Some(session);
        entry.awaiting_login_since = Some(Instant::now());
        entry.awaiting_login_headless = headless;
        entry.owner_conn_id = owner_conn_id;
        entry.active_handover = Some(handover);
        entry.opened_for_login_request = expected_login.is_some();
        entry.touch_updated_at(now_ms);
        Ok(())
    }

    /// Sets the host auth state and updates `updated_at_ms`.
    pub fn set_state(&self, state: BrowserAuthState, now_ms: u64) -> u64 {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.get_or_insert_with(|| HostAuthEntry::new(state, now_ms));
        entry.state = state;
        entry.generation = entry.generation.saturating_add(1);
        entry.touch_updated_at(now_ms);
        if state != BrowserAuthState::AwaitingLogin {
            entry.awaiting_login_since = None;
            entry.awaiting_login_headless = false;
            entry.owner_conn_id = None;
            entry.active_handover = None;
            entry.opened_for_login_request = false;
        }
        entry.generation
    }

    /// Returns whether this host is currently in headless `AwaitingLogin` whose unattached wait
    /// has reached or exceeded `timeout`.
    pub fn is_expired_unattached_awaiting_login(&self, timeout: Duration) -> bool {
        let now = Instant::now();
        let guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_ref().is_some_and(|entry| {
            entry.state == BrowserAuthState::AwaitingLogin
                && entry.awaiting_login_headless
                && entry.awaiting_login_since.is_some_and(|since| now.saturating_duration_since(since) >= timeout)
        })
    }

    /// Returns the remaining wait before an UNATTACHED headless `AwaitingLogin` expires.
    pub fn next_awaiting_login_expiry(&self, timeout: Duration, is_attached: bool) -> Option<Duration> {
        if is_attached {
            return None;
        }
        let now = Instant::now();
        let guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.as_ref()?;
        if entry.state != BrowserAuthState::AwaitingLogin || !entry.awaiting_login_headless {
            return None;
        }
        let since = entry.awaiting_login_since?;
        Some(timeout.saturating_sub(now.saturating_duration_since(since)))
    }

    /// Transitions the host session to `Expired` (fencing & detaching its controlled session while
    /// holding a [`ControlledCloseGuard`] until confirmed closed) only if it is currently at
    /// `expected_generation`.
    pub fn mark_expired_if_current(
        &self,
        expected_generation: u64,
        now_ms: u64,
    ) -> (bool, Option<(Arc<ControlledSessionSlot>, ControlledCloseGuard)>) {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.as_mut() else {
            return (false, None);
        };
        if entry.generation != expected_generation {
            return (false, None);
        }
        entry.state = BrowserAuthState::Expired;
        entry.generation = entry.generation.saturating_add(1);
        entry.touch_updated_at(now_ms);
        entry.active_handover = None;
        if !matches!(entry.controlled, ControlledSlotState::Active(_)) {
            return (true, None);
        }
        let lease_id = entry.alloc_lease_id();
        let ControlledSlotState::Active(slot) =
            std::mem::replace(&mut entry.controlled, ControlledSlotState::Closing { lease_id })
        else {
            return (true, None);
        };
        (true, Some((slot, ControlledCloseGuard { entry: Arc::clone(&self.entry), lease_id })))
    }

    fn refuse_inactive_auth_state(state: Option<BrowserAuthState>, browser_root: &Path) -> String {
        match state {
            Some(BrowserAuthState::AwaitingLogin) => {
                "authenticated browser access is suspended on this host while the owner signs in manually".to_owned()
            }
            Some(BrowserAuthState::Expired) => {
                "authenticated browser session has expired; ask the owner to reopen the CF4 browser to sign in again"
                    .to_owned()
            }
            Some(BrowserAuthState::Stopped) => {
                "authenticated browser session is stopped; ask the owner to resume or reopen the CF4 browser".to_owned()
            }
            Some(BrowserAuthState::Idle) | None => {
                if matches!(Self::host_profile_exists_on_disk(browser_root), Ok(true)) {
                    "authenticated browser session is stopped after host restart; ask the owner to resume or reopen the CF4 browser".to_owned()
                } else {
                    "no authenticated CF4 browser session is active on this host; ask the owner to click 'Open CF4 browser' to sign in".to_owned()
                }
            }
            Some(BrowserAuthState::Authenticated) => "authenticated browser session is not ready".to_owned(),
        }
    }

    /// Atomically returns the existing `ControlledPersistent` slot owned by `holder` OR reserves
    /// exclusive launch ownership (`ControlledSlotState::Launching`) BEFORE `probe_in_env` /
    /// `engine.start_in_env` so two holders can NEVER launch simultaneously on
    /// `<browser_root>/host-profile` and no second holder can start while a previous controlled
    /// session is still closing (`T-1660` #1).
    pub fn acquire_or_reserve_controlled(
        &self,
        browser_root: &Path,
        holder: AuthenticatedHolder,
    ) -> Result<ControlledAcquire, String> {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.as_ref().is_some_and(|e| !e.pending_cleanup.is_empty()) {
            return Err("authenticated browser cleanup is pending on this host; ask the owner to retry Stop or Clear"
                .to_owned());
        }
        let state = guard.as_ref().map(|e| e.state);
        if state != Some(BrowserAuthState::Authenticated) {
            drop(guard);
            return Err(Self::refuse_inactive_auth_state(state, browser_root));
        }
        let Some(entry) = guard.as_mut() else {
            return Err("authenticated browser session is not ready".to_owned());
        };
        match &entry.controlled {
            ControlledSlotState::Active(slot) => {
                if !slot.owned_by(holder) {
                    return Err(
                        "authenticated browser session on this host is currently held by another active run".to_owned()
                    );
                }
                Ok(ControlledAcquire::Existing { generation: entry.generation, slot: Arc::clone(slot) })
            }
            ControlledSlotState::Launching { holder: current, .. } => {
                if *current != holder {
                    Err("authenticated browser session on this host is currently held by another active run".to_owned())
                } else {
                    Err("authenticated browser session for this run is already starting; retry shortly".to_owned())
                }
            }
            ControlledSlotState::Closing { .. } => {
                Err("authenticated browser session on this host is closing; retry shortly".to_owned())
            }
            ControlledSlotState::Vacant => {
                let lease_id = entry.alloc_lease_id();
                entry.controlled = ControlledSlotState::Launching { holder, lease_id };
                Ok(ControlledAcquire::ReservedLaunch {
                    generation: entry.generation,
                    guard: ControlledLaunchGuard { entry: Arc::clone(&self.entry), lease_id, armed: true },
                })
            }
        }
    }

    /// Promotes a reserved `ControlledSlotState::Launching` lease into `Active(slot)` if the host
    /// is still `Authenticated` at `expected_generation` and owns `launch_guard.lease_id`.
    pub fn install_controlled_session(
        &self,
        expected_generation: u64,
        mut launch_guard: ControlledLaunchGuard,
        slot: Arc<ControlledSessionSlot>,
        now_ms: u64,
    ) -> Result<Arc<ControlledSessionSlot>, (Arc<ControlledSessionSlot>, ControlledLaunchGuard, String)> {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.as_mut() else {
            return Err((
                slot,
                launch_guard,
                "authenticated browser session was stopped before launch completed".to_owned(),
            ));
        };
        if entry.state != BrowserAuthState::Authenticated
            || entry.generation != expected_generation
            || !entry.pending_cleanup.is_empty()
        {
            return Err((
                slot,
                launch_guard,
                "authenticated browser session was stopped before launch completed".to_owned(),
            ));
        }
        let lease_matches = matches!(
            entry.controlled,
            ControlledSlotState::Launching { lease_id, .. } if lease_id == launch_guard.lease_id
        );
        if !lease_matches {
            return Err((
                slot,
                launch_guard,
                "authenticated browser session on this host is currently held by another active run".to_owned(),
            ));
        }
        entry.controlled = ControlledSlotState::Active(Arc::clone(&slot));
        entry.touch_updated_at(now_ms);
        launch_guard.disarm();
        Ok(slot)
    }

    /// Yields and transitions the host's `Active` `ControlledPersistent` session into `Closing`
    /// ONLY if it is currently owned by `holder` (used by `BrowserAction::RequestLogin` so the
    /// requester releases the shared profile without disturbing any other agent's controlled
    /// session).
    pub fn take_controlled_if_held_by(
        &self,
        holder: AuthenticatedHolder,
    ) -> Option<(Arc<ControlledSessionSlot>, ControlledCloseGuard)> {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.as_mut()?;
        let matches = matches!(&entry.controlled, ControlledSlotState::Active(slot) if slot.owned_by(holder));
        if !matches {
            return None;
        }
        let lease_id = entry.alloc_lease_id();
        let ControlledSlotState::Active(slot) =
            std::mem::replace(&mut entry.controlled, ControlledSlotState::Closing { lease_id })
        else {
            return None;
        };
        entry.generation = entry.generation.saturating_add(1);
        Some((slot, ControlledCloseGuard { entry: Arc::clone(&self.entry), lease_id }))
    }

    /// Atomically validates host auth state & holder ownership for `CloseSession` and transitions
    /// `Active(slot)` -> `Closing { lease_id }` with a [`ControlledCloseGuard`] so NO second
    /// holder can launch on `<browser_root>/host-profile` while `close_and_confirm` is in flight.
    pub fn take_controlled_for_close(
        &self,
        browser_root: &Path,
        holder: AuthenticatedHolder,
    ) -> Result<Option<(Arc<ControlledSessionSlot>, ControlledCloseGuard)>, String> {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.as_ref().is_some_and(|e| !e.pending_cleanup.is_empty()) {
            return Err("authenticated browser cleanup is pending on this host; ask the owner to retry Stop or Clear"
                .to_owned());
        }
        let state = guard.as_ref().map(|e| e.state);
        if state != Some(BrowserAuthState::Authenticated) {
            drop(guard);
            return Err(Self::refuse_inactive_auth_state(state, browser_root));
        }
        let Some(entry) = guard.as_mut() else {
            return Err("authenticated browser session is not ready".to_owned());
        };
        match &entry.controlled {
            ControlledSlotState::Active(slot) => {
                if !slot.owned_by(holder) {
                    return Err(
                        "authenticated browser session on this host is currently held by another active run".to_owned()
                    );
                }
                let lease_id = entry.alloc_lease_id();
                let ControlledSlotState::Active(slot) =
                    std::mem::replace(&mut entry.controlled, ControlledSlotState::Closing { lease_id })
                else {
                    return Ok(None);
                };
                Ok(Some((slot, ControlledCloseGuard { entry: Arc::clone(&self.entry), lease_id })))
            }
            ControlledSlotState::Launching { holder: current, .. } => {
                if *current != holder {
                    Err("authenticated browser session on this host is currently held by another active run".to_owned())
                } else {
                    Err("authenticated browser session for this run is still starting; retry CloseSession shortly"
                        .to_owned())
                }
            }
            ControlledSlotState::Closing { .. } => {
                Err("authenticated browser session on this host is closing; retry shortly".to_owned())
            }
            ControlledSlotState::Vacant => Ok(None),
        }
    }

    /// Removes and transitions the host's `Active` `ControlledPersistent` session into `Closing`
    /// ONLY if its generation AND owning [`AuthenticatedHolder`] match (used for post-install
    /// fencing and unexpected session-closed cleanup).
    pub fn take_controlled_if_owner(
        &self,
        expected_generation: u64,
        holder: AuthenticatedHolder,
    ) -> Result<Option<(Arc<ControlledSessionSlot>, ControlledCloseGuard)>, String> {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.as_mut() else {
            return Ok(None);
        };
        if entry.generation != expected_generation {
            return Ok(None);
        }
        let ControlledSlotState::Active(slot) = &entry.controlled else {
            return Ok(None);
        };
        if !slot.owned_by(holder) {
            return Err("authenticated browser session on this host is currently held by another active run".to_owned());
        }
        let lease_id = entry.alloc_lease_id();
        let ControlledSlotState::Active(slot) =
            std::mem::replace(&mut entry.controlled, ControlledSlotState::Closing { lease_id })
        else {
            return Ok(None);
        };
        Ok(Some((slot, ControlledCloseGuard { entry: Arc::clone(&self.entry), lease_id })))
    }

    /// Checks whether the host auth entry is still at `expected_generation` (for late-reply fencing).
    pub fn is_generation_current(&self, expected_generation: u64) -> bool {
        let guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_ref().is_some_and(|e| e.generation == expected_generation)
    }

    /// Detaches the host's `ControlledPersistent` session ONLY if owned by `(member_id, task_id)`,
    /// preserving `<browser_root>/host-profile` and `BrowserAuthState`, reserving a
    /// [`StartGate::reserve_close`] slot AND a [`ControlledCloseGuard`] BEFORE detachment so
    /// neither `AuthOpen`/`Clear` nor another agent holder can race with `close_and_confirm`.
    pub fn detach_controlled_for_member(
        &self,
        member_id: i64,
        task_id: Option<i64>,
        start_gate: &Arc<StartGate>,
    ) -> Option<(Arc<ControlledSessionSlot>, StartReservation, ControlledCloseGuard)> {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.as_mut()?;
        let matches = matches!(
            &entry.controlled,
            ControlledSlotState::Active(slot)
                if slot.holder.member_id == Some(member_id) && (task_id.is_none() || slot.holder.task_id == task_id)
        );
        if !matches {
            return None;
        }
        let lease_id = entry.alloc_lease_id();
        let ControlledSlotState::Active(slot) =
            std::mem::replace(&mut entry.controlled, ControlledSlotState::Closing { lease_id })
        else {
            return None;
        };
        let close_res = start_gate.reserve_close(StartScope::HostAuth, Some(slot.holder.project_incarnation));
        entry.generation = entry.generation.saturating_add(1);
        Some((slot, close_res, ControlledCloseGuard { entry: Arc::clone(&self.entry), lease_id }))
    }

    /// Detaches the host's `ControlledPersistent` session ONLY if owned by removed
    /// `project_incarnation`, leaving another project's holder and any owner `AwaitingLogin`
    /// manual session completely untouched, preserving `<browser_root>/host-profile`, and holding
    /// a [`ControlledCloseGuard`] through confirmed close.
    pub fn detach_controlled_for_project_incarnation(
        &self,
        project_incarnation: u64,
        start_gate: &Arc<StartGate>,
    ) -> Option<(Arc<ControlledSessionSlot>, StartReservation, ControlledCloseGuard)> {
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.as_mut()?;
        let matches = matches!(
            &entry.controlled,
            ControlledSlotState::Active(slot) if slot.holder.project_incarnation == project_incarnation
        );
        if !matches {
            return None;
        }
        let lease_id = entry.alloc_lease_id();
        let ControlledSlotState::Active(slot) =
            std::mem::replace(&mut entry.controlled, ControlledSlotState::Closing { lease_id })
        else {
            return None;
        };
        let close_res = start_gate.reserve_close(StartScope::HostAuth, Some(project_incarnation));
        entry.generation = entry.generation.saturating_add(1);
        Some((slot, close_res, ControlledCloseGuard { entry: Arc::clone(&self.entry), lease_id }))
    }

    /// Detaches ALL live manual, controlled, and pending-cleanup sessions on this host.
    pub fn detach_all(&self) -> Vec<Arc<dyn OwnedBrowserSession>> {
        let mut sessions = Vec::new();
        let mut guard = self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.as_mut() {
            entry.generation = entry.generation.saturating_add(1);
            entry.awaiting_login_since = None;
            entry.awaiting_login_headless = false;
            entry.owner_conn_id = None;
            entry.active_handover = None;
            sessions.extend(std::mem::take(&mut entry.pending_cleanup));
            if let Some(manual) = entry.manual_session.take() {
                sessions.push(manual);
            }
            if matches!(entry.controlled, ControlledSlotState::Active(_)) {
                if let ControlledSlotState::Active(ctrl) =
                    std::mem::replace(&mut entry.controlled, ControlledSlotState::Vacant)
                {
                    sessions.push(Arc::clone(&ctrl.session));
                }
            }
            if entry.state == BrowserAuthState::AwaitingLogin || entry.state == BrowserAuthState::Authenticated {
                entry.state = BrowserAuthState::Stopped;
            }
        }
        sessions
    }
}

/// Ensures the host's single persistent profile directory exists as a real `0700` directory
/// strictly at `<browser_root>/host-profile`.
pub fn ensure_host_profile_dir(browser_root: &Path) -> Result<PathBuf, String> {
    let target = AuthRegistry::host_profile_dir(browser_root)?;
    ensure_private_dir(browser_root).map_err(|e| format!("failed to prepare browser root: {e}"))?;
    ensure_private_dir(&target).map_err(|e| format!("failed to prepare host CF4 browser profile: {e}"))?;
    verify_path_under_root(browser_root, &target)?;
    Ok(target)
}

/// Verifies that `profile_dir` is a readable, writable non-symlink directory so persistent
/// credentials/cookies can actually be initialized and flushed on disk (`m-5361` E).
pub fn verify_profile_storage_writable(profile_dir: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(profile_dir) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err("refusing to use symlinked browser profile directory".to_owned());
        }
        Ok(meta) if !meta.is_dir() => {
            return Err("browser profile path is not a directory".to_owned());
        }
        Err(e) => return Err(format!("failed to inspect browser profile storage: {e}")),
        Ok(_) => {}
    }
    std::fs::read_dir(profile_dir).map_err(|e| format!("browser profile directory is not readable: {e}"))?;
    let probe_path = profile_dir.join(format!(".cf4-storage-probe-{}", uuid::Uuid::new_v4().simple()));
    let mut opts = std::fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let file = opts.open(&probe_path).map_err(|e| format!("browser profile directory is not writable: {e}"))?;
    drop(file);
    let _ = std::fs::remove_file(&probe_path);
    Ok(())
}

/// Returns `true` if `rel_parts` inside `profile_dir` resolves with zero symlink components to a
/// non-empty regular file.
fn is_real_nonempty_profile_file(profile_dir: &Path, rel_parts: &[&str]) -> bool {
    let mut cur = profile_dir.to_path_buf();
    for (idx, part) in rel_parts.iter().enumerate() {
        cur.push(part);
        let Ok(meta) = std::fs::symlink_metadata(&cur) else {
            return false;
        };
        if meta.file_type().is_symlink() {
            return false;
        }
        let is_last = idx + 1 == rel_parts.len();
        if is_last {
            return meta.is_file() && meta.len() > 0;
        }
        if !meta.is_dir() {
            return false;
        }
    }
    false
}

/// Returns `true` if `dir` (a real non-symlink directory) contains at least one non-symlink
/// non-empty regular file (checking up to `depth` nested subdirectories so Chromium's
/// `Default/Local Storage/leveldb/*` and `Default/Sessions/*` both qualify while empty stub dirs
/// do not).
fn dir_contains_real_nonempty_file(dir: &Path, depth: usize) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() && meta.len() > 0 {
            return true;
        }
        if meta.is_dir() && depth > 0 && dir_contains_real_nonempty_file(&path, depth - 1) {
            return true;
        }
    }
    false
}

/// Returns `true` if `rel_parts` inside `profile_dir` resolves with zero symlink components to a
/// non-empty directory containing real Chromium storage data.
fn is_real_nonempty_profile_dir(profile_dir: &Path, rel_parts: &[&str]) -> bool {
    let mut cur = profile_dir.to_path_buf();
    for part in rel_parts {
        cur.push(part);
        let Ok(meta) = std::fs::symlink_metadata(&cur) else {
            return false;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return false;
        }
    }
    dir_contains_real_nonempty_file(&cur, 2)
}

/// Verifies BOTH that `profile_dir` is writable ([`verify_profile_storage_writable`]) AND that
/// Chromium actually initialized persistent profile storage metadata (at least one real
/// non-symlink, non-empty artifact among `Local State`, `Default/Preferences`,
/// `Default/Secure Preferences`, `Default/Cookies`, `Default/Network/Cookies`, or non-empty
/// `Default/Local Storage` / `Default/Sessions`).
pub fn verify_profile_storage_initialized(profile_dir: &Path) -> Result<(), String> {
    verify_profile_storage_writable(profile_dir)?;

    const FILE_ARTIFACTS: &[&[&str]] = &[
        &["Local State"],
        &["Default", "Preferences"],
        &["Default", "Secure Preferences"],
        &["Default", "Cookies"],
        &["Default", "Network", "Cookies"],
    ];
    const DIR_ARTIFACTS: &[&[&str]] = &[&["Default", "Local Storage"], &["Default", "Sessions"]];

    if FILE_ARTIFACTS.iter().any(|parts| is_real_nonempty_profile_file(profile_dir, parts))
        || DIR_ARTIFACTS.iter().any(|parts| is_real_nonempty_profile_dir(profile_dir, parts))
    {
        return Ok(());
    }

    Err("browser profile directory contains no initialized Chromium profile storage metadata".to_owned())
}

/// Securely deletes `<browser_root>/host-profile` after verifying it is a real (non-symlink)
/// directory directly inside `browser_root`, then verifies complete absence. Never touches any
/// legacy `<browser_root>/profiles/` directory.
pub fn clear_host_profile_dir(browser_root: &Path) -> Result<(), String> {
    let target = AuthRegistry::host_profile_dir(browser_root)?;

    match std::fs::symlink_metadata(&target) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("failed to inspect browser profile before clear: {e}")),
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err("refusing to delete symlinked browser profile path".to_owned());
            }
            if !meta.is_dir() {
                return Err("refusing to delete non-directory browser profile path".to_owned());
            }
        }
    }

    let canon_root =
        std::fs::canonicalize(browser_root).map_err(|e| format!("failed to canonicalize browser root: {e}"))?;
    let canon_target =
        std::fs::canonicalize(&target).map_err(|e| format!("failed to canonicalize profile dir: {e}"))?;
    if canon_target.parent() != Some(canon_root.as_path())
        || canon_target.file_name() != Some(OsStr::new(HOST_PROFILE_DIR))
    {
        return Err("refusing to delete browser profile outside host-owned browser root".to_owned());
    }

    std::fs::remove_dir_all(&target).map_err(|e| format!("failed to remove browser profile directory: {e}"))?;

    match std::fs::symlink_metadata(&target) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err("browser profile directory still exists after clear".to_owned()),
        Err(e) => Err(format!("failed to verify browser profile removal: {e}")),
    }
}

/// Closes a detached session and converts `CleanupPending` or close errors into a concise detail
/// string when teardown could not be confirmed.
pub fn close_and_confirm(session: &dyn OwnedBrowserSession, deadline_ms: u64) -> Result<(), String> {
    match session.close(deadline_ms) {
        Ok(BrowserShutdownState::Closed | BrowserShutdownState::AlreadyClosed) => Ok(()),
        Ok(BrowserShutdownState::CleanupPending { detail }) => Err(detail),
        Err(BrowserEngineError::SessionClosed(_)) => Ok(()),
        Err(err) => Err(err.to_string()),
    }
}

/// Closes every session in `sessions`, returning `(unclosed_sessions, error_messages)` so callers
/// ALWAYS retain ownership of any session whose teardown returned `CleanupPending` or `Err`.
pub fn close_all_and_partition(
    sessions: Vec<Arc<dyn OwnedBrowserSession>>,
    deadline_ms: u64,
) -> (Vec<Arc<dyn OwnedBrowserSession>>, Vec<String>) {
    let mut unclosed = Vec::new();
    let mut errors = Vec::new();
    for session in sessions {
        if let Err(detail) = close_and_confirm(session.as_ref(), deadline_ms) {
            errors.push(detail);
            unclosed.push(session);
        }
    }
    (unclosed, errors)
}

/// Fail-closed verification that `profile_dir` has NO live or unverified Chromium profile locks.
///
/// - NEVER blindly deletes `SingletonLock`, `SingletonSocket`, `SingletonCookie`, or `lockfile`.
/// - On Unix: inspects `SingletonLock` symlink target `<host>-<pid>`. Only removes it (and sibling
///   `SingletonSocket`/`SingletonCookie`) if `<host>` matches this host AND `<pid>` is PROVEN DEAD
///   (`kill(pid, 0) == ESRCH` and `cf_process::identity::of(pid).is_none()`). Any live PID, host
///   mismatch, non-symlink lock, unparseable target, or standalone `SingletonSocket`/
///   `SingletonCookie`/`lockfile` fails closed with [`PROFILE_LOCKED_ERR`].
/// - On Windows: fails closed if any lock entry exists or cannot be exclusively verified free.
#[cfg(unix)]
pub fn verify_profile_unlocked(profile_dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::FileTypeExt as _;

    if !profile_dir.is_dir() {
        return Ok(());
    }

    let local_host = rustix::system::uname().nodename().to_string_lossy().trim().to_owned();
    let lock_path = profile_dir.join("SingletonLock");
    let mut proved_dead_singleton = false;

    match std::fs::symlink_metadata(&lock_path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(PROFILE_LOCKED_ERR.to_owned()),
        Ok(meta) => {
            if !meta.file_type().is_symlink() {
                return Err(PROFILE_LOCKED_ERR.to_owned());
            }
            let target = std::fs::read_link(&lock_path).map_err(|_| PROFILE_LOCKED_ERR.to_owned())?;
            let target_str = target.to_str().ok_or_else(|| PROFILE_LOCKED_ERR.to_owned())?;
            let (lock_host, pid_str) = target_str.rsplit_once('-').ok_or_else(|| PROFILE_LOCKED_ERR.to_owned())?;
            let pid: u32 = pid_str.parse().map_err(|_| PROFILE_LOCKED_ERR.to_owned())?;
            if lock_host.is_empty() || local_host.is_empty() || lock_host != local_host || pid == 0 {
                return Err(PROFILE_LOCKED_ERR.to_owned());
            }
            if is_unix_pid_alive(pid) {
                return Err(PROFILE_LOCKED_ERR.to_owned());
            }
            // Verified: same host AND PID is proven dead -> safe to remove stale symlink only.
            std::fs::remove_file(&lock_path).map_err(|e| format!("failed to remove stale SingletonLock: {e}"))?;
            proved_dead_singleton = true;
        }
    }

    // Check remaining lock artifacts (`SingletonSocket`, `SingletonCookie`, `lockfile`).
    // ONLY `ErrorKind::NotFound` is treated as absent; any other I/O error fails closed!
    // NEVER delete regular files at `SingletonSocket` or `SingletonCookie` even next to a dead lock!
    for name in ["SingletonSocket", "SingletonCookie", "lockfile"] {
        let p = profile_dir.join(name);
        match std::fs::symlink_metadata(&p) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(PROFILE_LOCKED_ERR.to_owned()),
            Ok(meta) => {
                let ft = meta.file_type();
                let removable_stale_sibling = proved_dead_singleton
                    && match name {
                        "SingletonSocket" => ft.is_socket() || ft.is_symlink(),
                        "SingletonCookie" => ft.is_symlink(),
                        _ => false,
                    };
                if removable_stale_sibling {
                    std::fs::remove_file(&p).map_err(|e| format!("failed to remove stale {name}: {e}"))?;
                } else {
                    return Err(PROFILE_LOCKED_ERR.to_owned());
                }
            }
        }
    }

    Ok(())
}

#[cfg(unix)]
fn is_unix_pid_alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    if cf_process::identity::of(pid).is_some() {
        return true;
    }
    let Some(raw) = i32::try_from(pid).ok().and_then(rustix::process::Pid::from_raw) else {
        return true;
    };
    !matches!(rustix::process::test_kill_process(raw), Err(rustix::io::Errno::SRCH))
}

#[cfg(windows)]
pub fn verify_profile_unlocked(profile_dir: &Path) -> Result<(), String> {
    use std::os::windows::fs::OpenOptionsExt as _;

    if !profile_dir.is_dir() {
        return Ok(());
    }
    for name in ["lockfile", "SingletonLock", "SingletonSocket", "SingletonCookie"] {
        let p = profile_dir.join(name);
        match std::fs::symlink_metadata(&p) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(PROFILE_LOCKED_ERR.to_owned()),
            Ok(_) => {
                // Check whether another process holds an exclusive OS lock; fail closed either way
                // because unverified lock artifacts are never blindly deleted.
                let _ = std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&p);
                return Err(PROFILE_LOCKED_ERR.to_owned());
            }
        }
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
pub fn verify_profile_unlocked(profile_dir: &Path) -> Result<(), String> {
    if !profile_dir.is_dir() {
        return Ok(());
    }
    for name in ["SingletonLock", "SingletonSocket", "SingletonCookie", "lockfile"] {
        match std::fs::symlink_metadata(profile_dir.join(name)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Ok(_) | Err(_) => return Err(PROFILE_LOCKED_ERR.to_owned()),
        }
    }
    Ok(())
}
