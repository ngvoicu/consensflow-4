//! Authenticated CF4-managed persistent browser handover & per-project profile lifecycle
//! (`BCU-08`, `m-4532`, `m-4556`, `eval-bcu-04b`).
//!
//! Guarantees:
//! - Strictly per-project profile directory `<browser_root>/profiles/<validated_project_slug>`
//!   with zero cross-project sharing and symlink/traversal refusal.
//! - Plain-language same-user boundary notice (`SAME_USER_NOTICE`) without recurring approvals or
//!   false OS-isolation promises (`m-4556`).
//! - Atomic fence & drain on `BrowserAuthOpen`, suspending all agent `BrowserRun(Authenticated)`
//!   and `BrowserDiagnose` calls on that project while keeping `BrowserRun(Isolated)` working.
//! - Fail-closed `verify_profile_unlocked`: NEVER deletes live or unverified Chromium profile locks.
//! - Retains unclosed session handles on `CleanupPending` so subsequent `Stop`/`Clear` retries.
//! - Strict scoped `(member_id, task_id)` ownership on `ControlledPersistent` sessions.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_base::time::{Clock as _, SystemClock};
use cf_proto::{BrowserAuthSessionView, BrowserAuthState};

use super::process::{ensure_private_dir, write_private_file_atomic, StartGate, StartReservation};
use super::sanitize::{validate_project_slug, verify_path_under_root};
use super::{BrowserEngineError, BrowserShutdownState, OwnedBrowserSession};

/// Non-secret marker written inside `<profile_dir>` when a manual sign-in handover was interrupted
/// abnormally so retry or host restart NEVER bypasses positive clean-exit handover (`eval-bcu-04b`).
pub const HANDOVER_INTERRUPTED_MARKER: &str = ".cf4-handover-interrupted";

/// Honest plain-language boundary notice surfaced in `BrowserAuthSessionView` (`m-4556`).
pub const SAME_USER_NOTICE: &str = "During manual sign-in, ConsensFlow suspends all CF4 browser automation, captures, tracing, and diagnostics for this project. However, other processes running under the same OS user account on this host could still observe the browser profile or display.";

/// Bounded graceful shutdown deadline when closing a manual sign-in browser on resume/stop/clear.
pub const MANUAL_CLOSE_DEADLINE_MS: u64 = 5_000;
/// Bounded shutdown deadline when closing a controlled persistent browser session.
pub const CONTROLLED_CLOSE_DEADLINE_MS: u64 = 4_000;
/// Error returned when a profile directory still carries a live or unverified lock entry.
pub const PROFILE_LOCKED_ERR: &str =
    "browser profile is still locked by a live or unverified process; close the browser cleanly before resuming or clearing";

/// Detects whether this host currently lacks an interactive graphical desktop session.
pub fn is_headless_host(os: &str, env: &Env) -> bool {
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

/// Whether CF4-managed persistent authenticated browser sign-in is supported on this platform.
pub fn auth_browser_supported(os: &str, headless: bool) -> bool {
    match os {
        "linux" => true,
        "macos" | "windows" => !headless,
        _ => false,
    }
}

/// Active controlled persistent session owned by one project, strictly bound to its owning
/// `(member_id, task_id)` run so sibling agents/tasks never silently reuse or close it.
pub struct ControlledSessionSlot {
    pub session: Arc<dyn OwnedBrowserSession>,
    pub member_id: Option<i64>,
    pub task_id: Option<i64>,
    pub generation: u64,
    /// Serializes operations against this persistent profile without blocking `Stop` (which fences
    /// `generation` and calls `session.close()` out of band).
    pub op_lock: Mutex<()>,
}

impl ControlledSessionSlot {
    pub fn owned_by(&self, member_id: Option<i64>, task_id: Option<i64>) -> bool {
        self.member_id == member_id && self.task_id == task_id
    }
}

/// Per-project authentication handover state held in memory by `BrowserService`.
pub struct ProjectAuthEntry {
    pub state: BrowserAuthState,
    pub updated_at_ms: u64,
    pub generation: u64,
    pub manual_session: Option<Arc<dyn OwnedBrowserSession>>,
    pub controlled_session: Option<Arc<ControlledSessionSlot>>,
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
}

impl ProjectAuthEntry {
    pub fn new(initial: BrowserAuthState) -> Self {
        Self {
            state: initial,
            updated_at_ms: SystemClock.now_ms(),
            generation: 1,
            manual_session: None,
            controlled_session: None,
            pending_cleanup: Vec::new(),
            awaiting_login_since: None,
            awaiting_login_headless: false,
            owner_conn_id: None,
            handover_interrupted: false,
        }
    }
}

/// Coordinator holding per-project authenticated handover state (`BrowserAuthState`) and profile
/// path validation.
#[derive(Default)]
pub struct AuthRegistry {
    projects: Mutex<HashMap<String, ProjectAuthEntry>>,
}

impl AuthRegistry {
    /// Returns the validated `<browser_root>/profiles/<project_slug>` path, refusing traversal or
    /// symlinks anywhere on the `profiles/` root or target path.
    pub fn profile_dir_for(browser_root: &Path, project_slug: &str) -> Result<PathBuf, String> {
        let slug = validate_project_slug(project_slug)?;
        let profiles_root = browser_root.join("profiles");
        let target = profiles_root.join(slug);
        verify_path_under_root(&profiles_root, &target)?;
        Ok(target)
    }

    /// Returns whether a real (non-symlink) profile directory exists on disk for `project_slug`.
    pub fn profile_exists_on_disk(browser_root: &Path, project_slug: &str) -> Result<bool, String> {
        let target = Self::profile_dir_for(browser_root, project_slug)?;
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

    /// Returns the current [`BrowserAuthState`] for `project_slug`, inferring `Stopped` (never
    /// implicit `Authenticated` across host restarts!) if a saved profile already exists on disk.
    pub fn current_state(&self, browser_root: &Path, project_slug: &str) -> BrowserAuthState {
        let guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.get(project_slug) {
            return entry.state;
        }
        drop(guard);
        match Self::profile_exists_on_disk(browser_root, project_slug) {
            Ok(true) => BrowserAuthState::Stopped,
            _ => BrowserAuthState::Idle,
        }
    }

    /// Builds an owner-facing [`BrowserAuthSessionView`] snapshot for `project_slug`.
    pub fn status_view(
        &self,
        browser_root: &Path,
        project_slug: &str,
        interactive_viewer_available: bool,
        viewer_token_active: bool,
    ) -> BrowserAuthSessionView {
        let (state, updated_at_ms) = {
            let mut guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = guard.entry(project_slug.to_owned()).or_insert_with(|| {
                let initial = match Self::profile_exists_on_disk(browser_root, project_slug) {
                    Ok(true) => BrowserAuthState::Stopped,
                    _ => BrowserAuthState::Idle,
                };
                ProjectAuthEntry::new(initial)
            });
            (entry.state, entry.updated_at_ms)
        };
        BrowserAuthSessionView {
            project_slug: project_slug.to_owned(),
            state,
            same_user_notice: Some(SAME_USER_NOTICE.to_owned()),
            interactive_viewer_available,
            viewer_token_active,
            updated_at_ms,
        }
    }

    /// Atomically bumps `project_slug`'s generation and detaches any active `ManualOnly`,
    /// `ControlledPersistent`, and previously retained `pending_cleanup` sessions so the caller
    /// can close all of them off-lock and re-retain any that fail to confirm exit.
    pub fn fence_and_detach_for_cleanup(
        &self,
        project_slug: &str,
        next_state: Option<BrowserAuthState>,
    ) -> (u64, Vec<Arc<dyn OwnedBrowserSession>>) {
        let mut guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry =
            guard.entry(project_slug.to_owned()).or_insert_with(|| ProjectAuthEntry::new(BrowserAuthState::Idle));
        entry.generation = entry.generation.saturating_add(1);
        entry.updated_at_ms = SystemClock.now_ms();
        if let Some(st) = next_state {
            entry.state = st;
            if st != BrowserAuthState::AwaitingLogin {
                entry.awaiting_login_since = None;
                entry.awaiting_login_headless = false;
                entry.owner_conn_id = None;
            }
        }
        let mut sessions = std::mem::take(&mut entry.pending_cleanup);
        if let Some(ctrl) = entry.controlled_session.take() {
            sessions.push(Arc::clone(&ctrl.session));
        }
        if let Some(manual) = entry.manual_session.take() {
            sessions.push(manual);
        }
        (entry.generation, sessions)
    }

    /// Rejects a foreign connection from calling `BrowserAuthOpen` while another `conn_id`
    /// already owns an active `AwaitingLogin` session for `project_slug`.
    pub fn check_auth_open_owner(&self, project_slug: &str, conn_id: Option<u64>) -> Result<(), String> {
        let guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.get(project_slug) else {
            return Ok(());
        };
        if entry.state == BrowserAuthState::AwaitingLogin {
            if let Some(existing) = entry.owner_conn_id {
                if conn_id != Some(existing) {
                    return Err(
                        "another window already holds the active sign-in browser for this project; close or stop it first"
                            .to_owned(),
                    );
                }
            }
        }
        Ok(())
    }

    /// Rejects a foreign client connection (`Some(caller) != Some(bound)`) from invoking
    /// `BrowserAuthResume`, `BrowserAuthClear`, or `BrowserAuthStop` while another window owns an
    /// active `AwaitingLogin` session for `project_slug`.
    pub fn check_active_awaiting_login_owner(&self, project_slug: &str, conn_id: Option<u64>) -> Result<(), String> {
        let guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.get(project_slug) else {
            return Ok(());
        };
        if entry.state == BrowserAuthState::AwaitingLogin {
            if let Some(existing) = entry.owner_conn_id {
                if conn_id.is_some_and(|caller| caller != existing) {
                    return Err("another window owns this active sign-in session".to_owned());
                }
            }
        }
        Ok(())
    }

    /// Persists `<profile_dir>/.cf4-handover-interrupted` and sets `handover_interrupted = true`
    /// BEFORE launching `ManualOnly`, failing closed (`Err`) if the marker cannot be written!
    /// Returns `Ok(was_already_interrupted)` so callers can roll back ONLY if `ManualOnly` was
    /// never launched AND the profile was not already interrupted.
    pub fn mark_handover_pending_for_launch(&self, browser_root: &Path, project_slug: &str) -> Result<bool, String> {
        let was_already = self.is_handover_interrupted(browser_root, project_slug);
        let profile_dir = Self::profile_dir_for(browser_root, project_slug)?;
        match std::fs::symlink_metadata(&profile_dir) {
            Ok(m) if !m.file_type().is_symlink() && m.is_dir() => {}
            Ok(_) => return Err("refusing to write handover marker into non-directory or symlink profile".to_owned()),
            Err(err) => return Err(format!("failed to inspect browser profile before launching sign-in: {err}")),
        }
        let marker = profile_dir.join(HANDOVER_INTERRUPTED_MARKER);
        write_private_file_atomic(&marker, b"interrupted\n")
            .map_err(|err| format!("failed to persist browser handover marker before launch: {err}"))?;
        let mut guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry =
            guard.entry(project_slug.to_owned()).or_insert_with(|| ProjectAuthEntry::new(BrowserAuthState::Stopped));
        entry.handover_interrupted = true;
        entry.updated_at_ms = SystemClock.now_ms();
        Ok(was_already)
    }

    /// Marks `project_slug`'s manual handover as interrupted in memory AND persists the non-secret
    /// `.cf4-handover-interrupted` marker inside `<profile_dir>` so retries and host restarts
    /// cannot bypass positive clean-exit verification.
    pub fn mark_handover_interrupted(&self, browser_root: &Path, project_slug: &str) {
        {
            let mut guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = guard
                .entry(project_slug.to_owned())
                .or_insert_with(|| ProjectAuthEntry::new(BrowserAuthState::Stopped));
            entry.handover_interrupted = true;
            entry.updated_at_ms = SystemClock.now_ms();
        }
        if let Ok(profile_dir) = Self::profile_dir_for(browser_root, project_slug) {
            if matches!(std::fs::symlink_metadata(&profile_dir), Ok(m) if !m.file_type().is_symlink() && m.is_dir()) {
                let marker = profile_dir.join(HANDOVER_INTERRUPTED_MARKER);
                if let Err(err) = write_private_file_atomic(&marker, b"interrupted\n") {
                    tracing::warn!(project = %project_slug, error = %err, "failed to persist browser handover interrupted marker");
                }
            }
        }
    }

    /// Clears `handover_interrupted` in memory AND removes `<profile_dir>/.cf4-handover-interrupted`
    /// (called ONLY after a fresh `CleanExitStatus::CleanZero` or `BrowserAuthClear`).
    pub fn clear_handover_interrupted(&self, browser_root: &Path, project_slug: &str) {
        {
            let mut guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(entry) = guard.get_mut(project_slug) {
                entry.handover_interrupted = false;
            }
        }
        if let Ok(profile_dir) = Self::profile_dir_for(browser_root, project_slug) {
            let marker = profile_dir.join(HANDOVER_INTERRUPTED_MARKER);
            if let Err(err) = std::fs::remove_file(&marker) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(project = %project_slug, error = %err, "failed to remove browser handover interrupted marker");
                }
            }
        }
    }

    /// Returns `true` if the previous manual handover was interrupted (either in memory or via the
    /// persisted `.cf4-handover-interrupted` marker on disk — failing closed on metadata errors).
    pub fn is_handover_interrupted(&self, browser_root: &Path, project_slug: &str) -> bool {
        let in_mem = {
            let guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.get(project_slug).is_some_and(|e| e.handover_interrupted)
        };
        if in_mem {
            return true;
        }
        let Ok(profile_dir) = Self::profile_dir_for(browser_root, project_slug) else {
            return false;
        };
        let marker = profile_dir.join(HANDOVER_INTERRUPTED_MARKER);
        match std::fs::symlink_metadata(&marker) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Ok(_) | Err(_) => true,
        }
    }

    /// Read-only gate requiring `project_slug` to currently be in `BrowserAuthState::AwaitingLogin`
    /// and owned by `conn_id` (or unbound) before starting/attaching a remote viewer.
    /// Rejects non-`AwaitingLogin` projects with `viewer-not-awaiting-login` and foreign
    /// connections with `viewer-busy` without mutating `owner_conn_id`.
    pub fn check_awaiting_login_for_viewer(
        &self,
        project_slug: &str,
        conn_id: u64,
    ) -> Result<u64, (&'static str, String)> {
        let guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.get(project_slug) else {
            return Err((
                "viewer-not-awaiting-login",
                "open the CF4 browser for this project before starting the remote viewer".to_owned(),
            ));
        };
        if entry.state != BrowserAuthState::AwaitingLogin {
            return Err((
                "viewer-not-awaiting-login",
                "open the CF4 browser for this project before starting the remote viewer".to_owned(),
            ));
        }
        match entry.owner_conn_id {
            Some(existing) if existing != conn_id => Err((
                "viewer-busy",
                "another window already holds the active remote viewer for this project; stop it first".to_owned(),
            )),
            _ => Ok(entry.generation),
        }
    }

    /// Binds `owner_conn_id` on an `AwaitingLogin` entry if not already bound at `BrowserAuthOpen`.
    pub fn bind_awaiting_login_owner_if_unset(&self, project_slug: &str, conn_id: u64) {
        let mut guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = guard.get_mut(project_slug) {
            if entry.state == BrowserAuthState::AwaitingLogin && entry.owner_conn_id.is_none() {
                entry.owner_conn_id = Some(conn_id);
            }
        }
    }

    /// Returns all project slugs currently in `AwaitingLogin` owned by `conn_id`.
    pub fn projects_owned_by_conn(&self, conn_id: u64) -> Vec<String> {
        let guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .iter()
            .filter(|(_, entry)| entry.state == BrowserAuthState::AwaitingLogin && entry.owner_conn_id == Some(conn_id))
            .map(|(slug, _)| slug.clone())
            .collect()
    }

    /// Peeks the active `ManualOnly` session handle for `project_slug` WITHOUT detaching or
    /// terminating it (used by `BrowserAuthResume` to check positive clean exit first).
    pub fn peek_manual_session(&self, project_slug: &str) -> Option<(u64, Arc<dyn OwnedBrowserSession>)> {
        let guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.get(project_slug)?;
        entry.manual_session.as_ref().map(|s| (entry.generation, Arc::clone(s)))
    }

    /// Detaches the active `ManualOnly` session handle ONLY if generation still matches.
    pub fn detach_manual_if_current(
        &self,
        project_slug: &str,
        expected_generation: u64,
    ) -> Option<Arc<dyn OwnedBrowserSession>> {
        let mut guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.get_mut(project_slug)?;
        if entry.generation != expected_generation {
            return None;
        }
        entry.awaiting_login_since = None;
        entry.awaiting_login_headless = false;
        entry.owner_conn_id = None;
        entry.manual_session.take()
    }

    /// Returns `true` if `project_slug` currently retains any unclosed `pending_cleanup` handles.
    pub fn has_pending_cleanup(&self, project_slug: &str) -> bool {
        let guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.get(project_slug).is_some_and(|e| !e.pending_cleanup.is_empty())
    }

    /// Re-attaches sessions that failed to confirm exit (`CleanupPending` / error) so ownership is
    /// NEVER dropped and subsequent `Stop`/`Clear` calls retry closing them. Also fences the
    /// project in `BrowserAuthState::Stopped`.
    pub fn retain_pending_cleanup(&self, project_slug: &str, unclosed: Vec<Arc<dyn OwnedBrowserSession>>) {
        if unclosed.is_empty() {
            return;
        }
        let mut guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry =
            guard.entry(project_slug.to_owned()).or_insert_with(|| ProjectAuthEntry::new(BrowserAuthState::Stopped));
        entry.state = BrowserAuthState::Stopped;
        entry.generation = entry.generation.saturating_add(1);
        entry.updated_at_ms = SystemClock.now_ms();
        entry.awaiting_login_since = None;
        entry.awaiting_login_headless = false;
        entry.owner_conn_id = None;
        entry.pending_cleanup.extend(unclosed);
    }

    /// Stores the active manual sign-in session for `project_slug` if generation still matches.
    /// Returns `Err(session)` if a concurrent stop/clear already fenced this generation.
    pub fn install_manual_session(
        &self,
        project_slug: &str,
        expected_generation: u64,
        session: Arc<dyn OwnedBrowserSession>,
        headless: bool,
        owner_conn_id: Option<u64>,
    ) -> Result<(), Arc<dyn OwnedBrowserSession>> {
        let mut guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.get_mut(project_slug) else {
            return Err(session);
        };
        if entry.generation != expected_generation || entry.state != BrowserAuthState::AwaitingLogin {
            return Err(session);
        }
        entry.manual_session = Some(session);
        entry.awaiting_login_since = Some(Instant::now());
        entry.awaiting_login_headless = headless;
        entry.owner_conn_id = owner_conn_id;
        entry.updated_at_ms = SystemClock.now_ms();
        Ok(())
    }

    /// Sets `project_slug`'s state and updates `updated_at_ms`.
    pub fn set_state(&self, project_slug: &str, state: BrowserAuthState) -> u64 {
        let mut guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.entry(project_slug.to_owned()).or_insert_with(|| ProjectAuthEntry::new(state));
        entry.state = state;
        entry.generation = entry.generation.saturating_add(1);
        entry.updated_at_ms = SystemClock.now_ms();
        if state != BrowserAuthState::AwaitingLogin {
            entry.awaiting_login_since = None;
            entry.awaiting_login_headless = false;
            entry.owner_conn_id = None;
        }
        entry.generation
    }

    /// Returns all project slugs currently in headless `AwaitingLogin` whose unattached wait has
    /// reached or exceeded `timeout`.
    pub fn expired_unattached_awaiting_login(&self, timeout: Duration) -> Vec<String> {
        let now = Instant::now();
        let guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .iter()
            .filter(|(_, entry)| {
                entry.state == BrowserAuthState::AwaitingLogin
                    && entry.awaiting_login_headless
                    && entry.awaiting_login_since.is_some_and(|since| now.saturating_duration_since(since) >= timeout)
            })
            .map(|(slug, _)| slug.clone())
            .collect()
    }

    /// Returns the shortest remaining wait before the next UNATTACHED headless `AwaitingLogin` expires.
    pub fn next_awaiting_login_expiry(
        &self,
        timeout: Duration,
        is_attached: impl Fn(&str) -> bool,
    ) -> Option<Duration> {
        let now = Instant::now();
        let guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .iter()
            .filter(|(slug, entry)| {
                entry.state == BrowserAuthState::AwaitingLogin && entry.awaiting_login_headless && !is_attached(slug)
            })
            .filter_map(|(_, entry)| entry.awaiting_login_since)
            .map(|since| timeout.saturating_sub(now.saturating_duration_since(since)))
            .min()
    }

    /// Transitions a project to `Expired` (fencing & detaching its controlled session) only if it
    /// is currently `Authenticated` at `expected_generation`.
    pub fn mark_expired_if_current(
        &self,
        project_slug: &str,
        expected_generation: u64,
    ) -> Option<Arc<ControlledSessionSlot>> {
        let mut guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.get_mut(project_slug)?;
        if entry.generation != expected_generation {
            return None;
        }
        entry.state = BrowserAuthState::Expired;
        entry.generation = entry.generation.saturating_add(1);
        entry.updated_at_ms = SystemClock.now_ms();
        entry.controlled_session.take()
    }

    /// Looks up the active generation and existing `ControlledPersistent` session for an
    /// `Authenticated` project, enforcing strict `(member_id, task_id)` scoped ownership so
    /// another member/task can NEVER silently reuse or close an active holder's session.
    pub fn require_authenticated_slot(
        &self,
        browser_root: &Path,
        project_slug: &str,
        member_id: Option<i64>,
        task_id: Option<i64>,
    ) -> Result<(u64, Option<Arc<ControlledSessionSlot>>), String> {
        let guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = guard.get(project_slug);
        if entry.is_some_and(|e| !e.pending_cleanup.is_empty()) {
            return Err(
                "authenticated browser cleanup is pending for this project; ask the owner to retry Stop or Clear"
                    .to_owned(),
            );
        }
        match entry.map(|e| e.state) {
            Some(BrowserAuthState::Authenticated) => {
                if let Some(entry) = entry {
                    if let Some(slot) = &entry.controlled_session {
                        if !slot.owned_by(member_id, task_id) {
                            return Err(
                                "authenticated browser session for this project is currently held by another active run"
                                    .to_owned(),
                            );
                        }
                    }
                    return Ok((entry.generation, entry.controlled_session.clone()));
                }
                Err("authenticated browser session is not ready".to_owned())
            }
            Some(BrowserAuthState::AwaitingLogin) => {
                Err("authenticated browser access is suspended on this project while the owner signs in manually"
                    .to_owned())
            }
            Some(BrowserAuthState::Expired) => Err(
                "authenticated browser session has expired; ask the owner to reopen the CF4 browser to sign in again"
                    .to_owned(),
            ),
            Some(BrowserAuthState::Stopped) => {
                Err("authenticated browser session is stopped; ask the owner to resume or reopen the CF4 browser"
                    .to_owned())
            }
            Some(BrowserAuthState::Idle) | None => {
                drop(guard);
                if matches!(Self::profile_exists_on_disk(browser_root, project_slug), Ok(true)) {
                    Err("authenticated browser session is stopped after host restart; ask the owner to resume or reopen the CF4 browser".to_owned())
                } else {
                    Err("no authenticated CF4 browser session is active for this project; ask the owner to click 'Open CF4 browser' to sign in".to_owned())
                }
            }
        }
    }

    /// Installs a freshly launched `ControlledPersistent` session if the project is still
    /// `Authenticated` at `expected_generation` and no other owner beat us to it.
    pub fn install_controlled_session(
        &self,
        project_slug: &str,
        expected_generation: u64,
        slot: Arc<ControlledSessionSlot>,
    ) -> Result<Arc<ControlledSessionSlot>, (Arc<ControlledSessionSlot>, String)> {
        let mut guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.get_mut(project_slug) else {
            return Err((slot, "authenticated browser session was stopped before launch completed".to_owned()));
        };
        if entry.state != BrowserAuthState::Authenticated
            || entry.generation != expected_generation
            || !entry.pending_cleanup.is_empty()
        {
            return Err((slot, "authenticated browser session was stopped before launch completed".to_owned()));
        }
        if let Some(existing) = &entry.controlled_session {
            if !existing.owned_by(slot.member_id, slot.task_id) {
                return Err((
                    slot,
                    "authenticated browser session for this project is currently held by another active run".to_owned(),
                ));
            }
            // Same owner raced with itself: return existing and let caller close duplicate.
            return Ok(Arc::clone(existing));
        }
        entry.controlled_session = Some(Arc::clone(&slot));
        entry.updated_at_ms = SystemClock.now_ms();
        Ok(slot)
    }

    /// Removes and returns the `ControlledPersistent` session for `project_slug` ONLY if its
    /// generation AND owning `(member_id, task_id)` match.
    pub fn take_controlled_if_owner(
        &self,
        project_slug: &str,
        expected_generation: u64,
        member_id: Option<i64>,
        task_id: Option<i64>,
    ) -> Result<Option<Arc<ControlledSessionSlot>>, String> {
        let mut guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = guard.get_mut(project_slug) else {
            return Ok(None);
        };
        if entry.generation != expected_generation {
            return Ok(None);
        }
        if let Some(slot) = &entry.controlled_session {
            if !slot.owned_by(member_id, task_id) {
                return Err(
                    "authenticated browser session for this project is currently held by another active run".to_owned()
                );
            }
        }
        Ok(entry.controlled_session.take())
    }

    /// Checks whether `project_slug` is still at `expected_generation` (for late-reply fencing).
    pub fn is_generation_current(&self, project_slug: &str, expected_generation: u64) -> bool {
        let guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.get(project_slug).is_some_and(|e| e.generation == expected_generation)
    }

    /// Detaches any `ControlledPersistent` sessions owned by `(member_id, task_id)` without
    /// deleting saved profiles or changing `BrowserAuthState` on unrelated projects, reserving a
    /// [`StartGate::reserve_close`] slot BEFORE detachment so concurrent `AuthOpen`/`Clear` drains
    /// wait for close + `pending_cleanup` publication.
    pub fn detach_controlled_for_member(
        &self,
        member_id: i64,
        task_id: Option<i64>,
        start_gate: &Arc<StartGate>,
    ) -> Vec<(String, Arc<ControlledSessionSlot>, StartReservation)> {
        let mut detached = Vec::new();
        let mut guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for (slug, entry) in guard.iter_mut() {
            let matches = entry.controlled_session.as_ref().is_some_and(|slot| {
                slot.member_id == Some(member_id) && (task_id.is_none() || slot.task_id == task_id)
            });
            if matches {
                let close_res = start_gate.reserve_close(slug);
                if let Some(slot) = entry.controlled_session.take() {
                    entry.generation = entry.generation.saturating_add(1);
                    detached.push((slug.clone(), slot, close_res));
                }
            }
        }
        detached
    }

    /// Detaches ALL live manual, controlled, and pending-cleanup sessions across every project.
    pub fn detach_all(&self) -> Vec<Arc<dyn OwnedBrowserSession>> {
        let mut sessions = Vec::new();
        let mut guard = self.projects.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for entry in guard.values_mut() {
            entry.generation = entry.generation.saturating_add(1);
            entry.awaiting_login_since = None;
            entry.awaiting_login_headless = false;
            entry.owner_conn_id = None;
            sessions.extend(std::mem::take(&mut entry.pending_cleanup));
            if let Some(manual) = entry.manual_session.take() {
                sessions.push(manual);
            }
            if let Some(ctrl) = entry.controlled_session.take() {
                sessions.push(Arc::clone(&ctrl.session));
            }
            if entry.state == BrowserAuthState::AwaitingLogin || entry.state == BrowserAuthState::Authenticated {
                entry.state = BrowserAuthState::Stopped;
            }
        }
        sessions
    }
}

/// Ensures the project's persistent profile directory exists as a real `0700` directory strictly
/// inside `<browser_root>/profiles/`.
pub fn ensure_profile_dir(browser_root: &Path, project_slug: &str) -> Result<PathBuf, String> {
    let profiles_root = browser_root.join("profiles");
    ensure_private_dir(&profiles_root).map_err(|e| format!("failed to prepare browser profiles root: {e}"))?;
    let target = AuthRegistry::profile_dir_for(browser_root, project_slug)?;
    ensure_private_dir(&target).map_err(|e| format!("failed to prepare project browser profile: {e}"))?;
    verify_path_under_root(&profiles_root, &target)?;
    Ok(target)
}

/// Securely deletes `<browser_root>/profiles/<project_slug>` after verifying it is a real
/// (non-symlink) directory strictly inside `profiles/` with NO live profile lock, then verifies
/// complete absence.
pub fn clear_profile_dir(browser_root: &Path, project_slug: &str) -> Result<(), String> {
    let profiles_root = browser_root.join("profiles");
    let target = AuthRegistry::profile_dir_for(browser_root, project_slug)?;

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
        std::fs::canonicalize(&profiles_root).map_err(|e| format!("failed to canonicalize profiles root: {e}"))?;
    let canon_target =
        std::fs::canonicalize(&target).map_err(|e| format!("failed to canonicalize profile dir: {e}"))?;
    if canon_target.parent() != Some(canon_root.as_path()) {
        return Err("refusing to delete browser profile outside host-owned profiles root".to_owned());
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
