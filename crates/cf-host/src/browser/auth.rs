//! Who may use the CF4 browser: one Chrome per host on `<browser_root>/host-profile`, which belongs
//! to its owner (`BCU-08`, `m-4532`, `m-4556`, `m-5229`, `m-5235`).
//!
//! - The profile is separate from the user's personal Chrome profile. Symlinks and path escapes are
//!   refused, and legacy `<browser_root>/profiles/<slug>` directories are neither imported nor deleted.
//! - [`BrowserSlot`] is the one place that says what the browser does. Every change to it runs under
//!   `BrowserCore::auth_transition` and, when it comes from the browser's own thread, checks the
//!   generation: a start that was stopped meanwhile changes nothing.
//! - Agents share the browser. Each run, named by its [`AuthenticatedHolder`], sees and controls only
//!   the tabs it opened. A tab without a scope is the owner's.
//! - Only the owner opens the browser again after a refusal, a lost connection or Stop.
//! - A session that did not confirm its exit is kept in `pending_cleanup`, so that `Stop` and `Clear`
//!   try again.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use cf_proto::{
    BrowserAuthSessionView, BrowserAuthState, BrowserLoginRequestView, BrowserLoginRequester, PersistentBrowserKind,
};

use super::process::ensure_private_dir;
use super::sanitize::verify_path_under_root;
use super::{BrowserEngineError, BrowserShutdownState, OwnedBrowserSession, OwnerStep};

/// Single host-shared persistent CF4 browser profile directory directly under `<browser_root>/`.
pub const HOST_PROFILE_DIR: &str = "host-profile";

/// Honest plain-language host-shared + same-user boundary notice surfaced in
/// `BrowserAuthSessionView` (`m-4556`, `m-5229`).
pub const SAME_USER_NOTICE: &str = "The CF4 browser and its saved logins are shared by all projects on this host. ConsensFlow gives agents only the tabs they opened themselves, never yours. This is not operating-system isolation: other programs running as your user could still read the browser's profile or see its window. ConsensFlow asks for access once each time this browser starts, and again when you choose Connect. Refuse any other request.";

/// Bounded shutdown deadline when closing the CF4 browser. Chrome needs most of it to save its
/// newest cookies.
pub const STANDING_CLOSE_DEADLINE_MS: u64 = 5_000;
/// Bounded deadline when closing the tabs of runs that left.
pub const TABS_CLOSE_DEADLINE_MS: u64 = 4_000;
/// How long an agent's call waits for a browser that opens or asks its owner, counted from the
/// browser's start.
const OPENING_WAIT: Duration = Duration::from_secs(25);
/// How often a waiting run checks that it is still wanted.
const OPENING_WAIT_STEP: Duration = Duration::from_millis(100);
/// A person who quits Chrome drops the connection a moment before the process ends. Within this time
/// the end is a normal quit, and the next call opens the browser again.
const QUIT_AFTER_LOSS: Duration = Duration::from_secs(10);
/// Default TTL after which an unresolved agent-requested sign-in expires automatically (`m-5611`).
pub const DEFAULT_LOGIN_REQUEST_TTL: Duration = Duration::from_secs(15 * 60);
/// Maximum number of distinct origins with pending agent login requests per host (`m-5611`).
pub const MAX_PENDING_LOGIN_REQUESTS: usize = 32;
/// What an agent reads whenever only the owner can continue.
pub const WAITS_FOR_OWNER: &str = "The CF4 browser on this host waits for its owner. Call request-login with the page you need and go on with other work. A board note tells you the outcome.";
/// The profile is open in a Chrome that is not ours ("Relaunch to update", or opened by hand).
pub const PROFILE_LOCKED_ERR: &str =
    "The CF4 browser is open outside ConsensFlow. Quit that window once, then try again.";

/// Outcome of resolving one or more host-scoped pending login requests (`m-5611`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoginResolution {
    Completed,
    Dismissed,
    Expired,
    Cleared,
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
    /// The page to show the owner for this request.
    fn active_url(&self) -> &str {
        self.requesters.first().map(|r| r.url.as_str()).unwrap_or("")
    }

    fn expected(&self) -> ExpectedLoginRequest {
        ExpectedLoginRequest { id: self.id.clone(), origin: self.origin.clone(), url: self.active_url().to_owned() }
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

/// One run using the host's shared signed-in browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthenticatedHolder {
    pub project_incarnation: u64,
    pub member_id: Option<i64>,
    pub task_id: Option<i64>,
    pub run_gen: Option<i64>,
}

/// One holder's use of the shared browser. The engine keeps the tabs opened under `scope` apart
/// from every other holder's. A scope is never used again, so a holder that comes back starts with
/// no tabs.
#[derive(Clone)]
pub struct ControlledAccess {
    pub session: Arc<dyn OwnedBrowserSession>,
    pub scope: u64,
    /// Runs one holder's actions one at a time. Holders do not wait for each other, and `Stop`
    /// closes the session without taking this lock.
    pub op_lock: Arc<Mutex<()>>,
    holder: AuthenticatedHolder,
}

/// What the CF4 browser does.
enum BrowserSlot {
    /// No window. `owner_only`: agents may not open it.
    Closed { owner_only: bool },
    /// The window is open, nobody is connected yet. `needs` is `None` until that is known.
    Connecting { session: Arc<dyn OwnedBrowserSession>, since: Instant, needs: Option<OwnerStep> },
    /// Connected. `holders` may be empty.
    Ready { session: Arc<dyn OwnedBrowserSession>, holders: Vec<ControlledAccess> },
    /// The window is open, nobody is connected: the owner refused, or the connection was lost.
    Unconnected { session: Arc<dyn OwnedBrowserSession>, lost_at: Option<Instant> },
    /// Stop, Clear or the host's shutdown is ending it.
    Closing,
}

impl BrowserSlot {
    fn session(&self) -> Option<&Arc<dyn OwnedBrowserSession>> {
        match self {
            Self::Connecting { session, .. } | Self::Ready { session, .. } | Self::Unconnected { session, .. } => {
                Some(session)
            }
            Self::Closed { .. } | Self::Closing => None,
        }
    }

    fn state(&self) -> BrowserAuthState {
        match self {
            Self::Closed { owner_only: false } => BrowserAuthState::Idle,
            Self::Closed { owner_only: true } | Self::Closing => BrowserAuthState::Stopped,
            Self::Connecting { needs: None, .. } => BrowserAuthState::Starting,
            Self::Connecting { needs: Some(OwnerStep::Setup), .. } => BrowserAuthState::AwaitingSetup,
            Self::Connecting { needs: Some(OwnerStep::Allow), .. } => BrowserAuthState::AwaitingAllow,
            Self::Ready { .. } => BrowserAuthState::Ready,
            Self::Unconnected { .. } => BrowserAuthState::Disconnected,
        }
    }
}

/// Identity + exact URL of a pending `For You` login request. A request that was dismissed or
/// replaced meanwhile opens nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedLoginRequest {
    pub id: String,
    pub origin: String,
    pub url: String,
}

/// The one page CF4 keeps in front for the owner. Only the owner's press changes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Front {
    /// The page of a sign-in request.
    Login(ExpectedLoginRequest),
    /// A tab of the owner's own, without a request.
    Own,
}

impl Front {
    /// Its tab's name in the adapter.
    pub fn key(&self) -> &str {
        match self {
            Self::Login(request) => &request.id,
            Self::Own => "owner",
        }
    }

    pub fn url(&self) -> Option<&str> {
        match self {
            Self::Login(request) => Some(&request.url),
            Self::Own => None,
        }
    }
}

/// What a run gets when it asks for a place in the CF4 browser.
pub enum Access {
    Given(ControlledAccess),
    /// Nobody has opened the browser, and an agent may.
    OpenIt,
    Refused(&'static str),
}

/// Tabs of runs that left. The browser stays open.
pub struct ReleasedTabs {
    pub session: Arc<dyn OwnedBrowserSession>,
    pub scopes: Vec<u64>,
}

/// The CF4 browser's state on this host, held in memory by `BrowserService`.
struct HostAuthEntry {
    slot: BrowserSlot,
    updated_at_ms: u64,
    /// Counts the browser's starts and ends.
    generation: u64,
    next_scope: u64,
    front: Option<Front>,
    /// Until when desktop agents wait while something is there to protect ([`Self::protects`]).
    pause_until_ms: u64,
    /// Sessions whose `close()` returned `CleanupPending` or `Err`; retained so subsequent
    /// `Stop`/`Clear`/`Open` retries teardown rather than dropping ownership.
    pending_cleanup: Vec<Arc<dyn OwnedBrowserSession>>,
    /// Host-scoped pending agent login requests merged by canonical origin (`m-5611`).
    pending_login_requests: Vec<PendingLoginRequest>,
    next_login_request_id: u64,
}

impl Default for HostAuthEntry {
    fn default() -> Self {
        Self {
            slot: BrowserSlot::Closed { owner_only: false },
            updated_at_ms: 0,
            generation: 1,
            next_scope: 1,
            front: None,
            pause_until_ms: 0,
            pending_cleanup: Vec::new(),
            pending_login_requests: Vec::new(),
            next_login_request_id: 1,
        }
    }
}

impl HostAuthEntry {
    /// Advances `updated_at_ms` strictly monotonically so rapid same-millisecond auth state or
    /// pending-login mutations always produce a newer snapshot timestamp.
    fn touch_updated_at(&mut self, now_ms: u64) {
        self.updated_at_ms = now_ms.max(self.updated_at_ms.saturating_add(1));
    }

    /// Whether a desktop agent could take the keyboard from an owner who allows the browser or types
    /// a password in it. A browser that could not be ended counts as long as it is there.
    fn protects(&self, now_ms: u64) -> bool {
        !self.pending_cleanup.is_empty() || self.owner_page_open() && now_ms < self.pause_until_ms
    }

    fn owner_page_open(&self) -> bool {
        match self.slot {
            BrowserSlot::Connecting { .. } | BrowserSlot::Closing => true,
            BrowserSlot::Ready { .. } | BrowserSlot::Unconnected { .. } => self.front.is_some(),
            BrowserSlot::Closed { .. } => false,
        }
    }

    /// Forgets the pause with the page or question it was for, so that the next one gets its own.
    fn end_unneeded_pause(&mut self) {
        if !self.owner_page_open() {
            self.pause_until_ms = 0;
        }
    }

    fn has_login_request(&self, id: &str) -> bool {
        self.pending_login_requests.iter().any(|req| req.id == id)
    }
}

/// Coordinator holding this host's one CF4 browser and its pending sign-in requests.
#[derive(Default)]
pub struct AuthRegistry {
    entry: Mutex<HostAuthEntry>,
    /// Signalled whenever the slot changes.
    slot_changed: Condvar,
}

impl AuthRegistry {
    fn entry(&self) -> MutexGuard<'_, HostAuthEntry> {
        self.entry.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Changes the slot, if the browser of `generation` is still the one it holds, and tells the
    /// waiting runs.
    fn change<T>(
        &self,
        generation: u64,
        now_ms: u64,
        change: impl FnOnce(&mut HostAuthEntry) -> Option<T>,
    ) -> Option<T> {
        let changed = {
            let mut entry = self.entry();
            if entry.generation != generation {
                return None;
            }
            let changed = change(&mut entry)?;
            entry.end_unneeded_pause();
            entry.touch_updated_at(now_ms);
            changed
        };
        self.slot_changed.notify_all();
        Some(changed)
    }

    /// Called only with the host's auth transition lock held, from the async desktop path: a busy
    /// entry counts as a sign-in.
    pub(super) fn permits_desktop(&self, now_ms: u64) -> bool {
        self.entry.try_lock().is_ok_and(|entry| !entry.protects(now_ms))
    }

    pub(super) fn protects(&self, now_ms: u64) -> bool {
        self.entry().protects(now_ms)
    }

    /// Keeps desktop agents away until `until_ms` at least, as long as something is there to protect.
    pub(super) fn pause_desktop_until(&self, until_ms: u64) {
        let mut entry = self.entry();
        entry.pause_until_ms = entry.pause_until_ms.max(until_ms);
    }

    /// How long until somebody has to look whether the desktop pause is over.
    pub(super) fn pause_left(&self, now_ms: u64) -> Option<Duration> {
        let until_ms = self.entry().pause_until_ms;
        (until_ms != 0).then(|| Duration::from_millis(until_ms.saturating_sub(now_ms)))
    }

    /// Whether a desktop pause ran out since the last time.
    pub(super) fn take_ended_pause(&self, now_ms: u64) -> bool {
        let mut entry = self.entry();
        let has_ended = entry.pause_until_ms != 0 && entry.pause_until_ms <= now_ms;
        if has_ended {
            entry.pause_until_ms = 0;
        }
        has_ended
    }

    /// Returns the validated `<browser_root>/host-profile` path, refusing symlinks or escapes on
    /// either `browser_root` or `host-profile`.
    pub fn host_profile_dir(browser_root: &Path) -> Result<PathBuf, String> {
        let target = browser_root.join(HOST_PROFILE_DIR);
        verify_path_under_root(browser_root, &target)?;
        Ok(target)
    }

    pub fn state(&self) -> BrowserAuthState {
        self.entry().slot.state()
    }

    /// Whether agents may not open the browser, or connect to it, by themselves.
    pub fn waits_for_owner(&self) -> bool {
        matches!(self.state(), BrowserAuthState::Stopped | BrowserAuthState::Disconnected)
    }

    /// The running browser, connected or not.
    pub fn session(&self) -> Option<Arc<dyn OwnedBrowserSession>> {
        self.entry().slot.session().cloned()
    }

    /// The process of the running browser, or of one that could not be ended.
    pub fn browser_pid(&self) -> Option<u32> {
        let entry = self.entry();
        entry.slot.session().or(entry.pending_cleanup.first())?.pid()
    }

    /// Builds an owner-facing host-level [`BrowserAuthSessionView`] snapshot.
    #[allow(clippy::too_many_arguments)]
    pub fn status_view(
        &self,
        now_ms: u64,
        host_label: &str,
        interactive_viewer_available: bool,
        viewer_token_active: bool,
        persistent_browser_kind: Option<PersistentBrowserKind>,
        persistent_browser_label: Option<String>,
        persistent_browser_notice: Option<String>,
    ) -> BrowserAuthSessionView {
        let mut entry = self.entry();
        if entry.updated_at_ms == 0 {
            // The first snapshot after a host start is newer than any from before it.
            entry.touch_updated_at(now_ms);
        }
        BrowserAuthSessionView {
            state: entry.slot.state(),
            browser_running: entry.slot.session().is_some() || !entry.pending_cleanup.is_empty(),
            same_user_notice: Some(SAME_USER_NOTICE.to_owned()),
            persistent_browser_kind,
            persistent_browser_label,
            persistent_browser_notice,
            interactive_viewer_available,
            viewer_token_active,
            updated_at_ms: entry.updated_at_ms,
            pending_login_requests: entry
                .pending_login_requests
                .iter()
                .filter(|req| req.expires_at_ms > now_ms)
                .map(|req| req.to_view(host_label))
                .collect(),
        }
    }

    /// Advances `updated_at_ms` strictly monotonically when host auth metadata changes outside
    /// state transitions (e.g. interactive viewer start/stop).
    pub fn touch_updated_at(&self, now_ms: u64) {
        self.entry().touch_updated_at(now_ms);
    }

    /// Registers or merges a host-scoped pending login request keyed by canonical `origin`
    /// (`m-5611`), deduplicating repeat requests from the same
    /// `(project_incarnation, member_id, task_id)` while preserving every requester's own validated
    /// URL so removing an earlier requester never retains its URL.
    pub fn register_login_request(
        &self,
        now_ms: u64,
        ttl: Duration,
        origin: String,
        requester: PendingLoginRequester,
    ) -> Result<String, String> {
        let ttl_ms = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX).max(1);
        let expires_at_ms = now_ms.saturating_add(ttl_ms);

        let mut entry = self.entry();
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

        let id = format!("login-{}", entry.next_login_request_id);
        entry.next_login_request_id += 1;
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
    pub fn set_login_request_open_error_by_id(&self, request_id: &str, open_error: Option<String>, now_ms: u64) {
        let mut entry = self.entry();
        if let Some(req) = entry.pending_login_requests.iter_mut().find(|req| req.id == request_id) {
            if req.open_error != open_error {
                req.open_error = open_error;
                entry.touch_updated_at(now_ms);
            }
        }
    }

    /// Returns the exact pending login request identity + live URL for `request_id`, if present.
    pub fn pending_login_for_id(&self, request_id: &str) -> Option<ExpectedLoginRequest> {
        self.entry().pending_login_requests.iter().find(|req| req.id == request_id).map(PendingLoginRequest::expected)
    }

    /// Returns whether the exact pending login request `(id, origin, url)` still exists.
    pub fn has_pending_login(&self, expected: &ExpectedLoginRequest) -> bool {
        self.pending_login_for_id(&expected.id).is_some_and(|pending| pending == *expected)
    }

    /// Removes and returns one pending login request matching `request_id`, if present.
    pub fn take_login_request(&self, request_id: &str, now_ms: u64) -> Option<PendingLoginRequest> {
        let mut entry = self.entry();
        let pos = entry.pending_login_requests.iter().position(|req| req.id == request_id)?;
        let removed = entry.pending_login_requests.remove(pos);
        entry.touch_updated_at(now_ms);
        Some(removed)
    }

    /// Drains and returns all pending login requests whose `expires_at_ms <= now_ms`.
    pub fn take_expired_login_requests(&self, now_ms: u64) -> Vec<PendingLoginRequest> {
        let mut entry = self.entry();
        let expired: Vec<_> = entry.pending_login_requests.extract_if(.., |req| req.expires_at_ms <= now_ms).collect();
        if !expired.is_empty() {
            entry.touch_updated_at(now_ms);
        }
        expired
    }

    /// Returns the shortest remaining wait until the next pending login request expires.
    pub fn next_login_request_expiry(&self, now_ms: u64) -> Option<Duration> {
        self.entry()
            .pending_login_requests
            .iter()
            .map(|req| Duration::from_millis(req.expires_at_ms.saturating_sub(now_ms)))
            .min()
    }

    /// Removes matching requesters from all pending login requests, and drops any request whose last
    /// requester that was (`m-6131`, `T-1961`). A surviving request shows the page of a requester it
    /// still has. Returns whether anything changed.
    pub fn remove_login_requesters_where(&self, now_ms: u64, pred: impl Fn(&PendingLoginRequester) -> bool) -> bool {
        let mut entry = self.entry();
        let mut changed = false;
        entry.pending_login_requests.retain_mut(|req| {
            let before = req.requesters.len();
            req.requesters.retain(|r| !pred(r));
            changed |= req.requesters.len() != before;
            !req.requesters.is_empty()
        });
        if changed {
            entry.touch_updated_at(now_ms);
        }
        changed
    }

    /// The page in front, for the owner.
    pub fn front(&self) -> Option<Front> {
        self.entry().front.clone()
    }

    pub fn set_front(&self, front: Front) {
        self.entry().front = Some(front);
    }

    /// Nothing is in front any more, if `key` was. Its tab was closed, or could not be shown.
    pub fn clear_front(&self, key: &str) {
        let mut entry = self.entry();
        entry.front.take_if(|front| front.key() == key);
        entry.end_unneeded_pause();
    }

    /// Takes the front away when its sign-in request is over. Its tab stays open: it is the owner's.
    pub fn take_finished_front(&self) -> Option<Front> {
        let mut entry = self.entry();
        let finished = matches!(&entry.front, Some(Front::Login(request)) if !entry.has_login_request(&request.id));
        let front = finished.then(|| entry.front.take()).flatten();
        entry.end_unneeded_pause();
        front
    }

    /// Puts a Chrome that was just started into the empty slot. Returns its generation.
    pub fn begin(&self, session: Arc<dyn OwnedBrowserSession>, now_ms: u64) -> u64 {
        let generation = {
            let mut entry = self.entry();
            entry.slot = BrowserSlot::Connecting { session, since: Instant::now(), needs: None };
            entry.generation += 1;
            entry.touch_updated_at(now_ms);
            entry.generation
        };
        self.slot_changed.notify_all();
        generation
    }

    /// The owner lets CF4 connect to the running browser once more.
    pub fn begin_again(&self, now_ms: u64) {
        let generation = self.entry().generation;
        self.change(generation, now_ms, |entry| {
            let session = entry.slot.session().cloned()?;
            entry.slot = BrowserSlot::Connecting { session, since: Instant::now(), needs: None };
            Some(())
        });
    }

    /// Whether the slot still holds the browser of `generation`, and nobody is ending it.
    pub(super) fn is_current(&self, generation: u64) -> bool {
        self.entry().generation == generation
    }

    /// The browser of `generation` waits for its owner.
    pub fn waits_for(&self, generation: u64, step: OwnerStep, now_ms: u64) -> Option<()> {
        self.change(generation, now_ms, |entry| match &mut entry.slot {
            BrowserSlot::Connecting { needs, .. } => {
                *needs = Some(step);
                Some(())
            }
            _ => None,
        })
    }

    /// The browser of `generation` is connected.
    pub fn connected(&self, generation: u64, now_ms: u64) -> Option<()> {
        self.change(generation, now_ms, |entry| {
            let session = entry.slot.session().cloned()?;
            entry.slot = BrowserSlot::Ready { session, holders: Vec::new() };
            Some(())
        })
    }

    /// Nobody is connected to the browser of `generation` any more, or yet. Every run loses its place.
    pub fn disconnected(&self, generation: u64, now_ms: u64) -> Option<()> {
        self.change(generation, now_ms, |entry| {
            let was_connected = matches!(entry.slot, BrowserSlot::Ready { .. });
            let session = entry.slot.session().cloned()?;
            entry.slot = BrowserSlot::Unconnected { session, lost_at: was_connected.then(Instant::now) };
            if !was_connected {
                // Refused: the question is gone and no page came to the front.
                entry.pause_until_ms = 0;
            }
            Some(())
        })
    }

    /// The Chrome of `generation` ended by itself. A normal quit lets the next call open it again. An
    /// owner who quits it instead of allowing the connection means "not now".
    pub fn ended(&self, generation: u64, now_ms: u64) -> Option<Arc<dyn OwnedBrowserSession>> {
        self.change(generation, now_ms, |entry| {
            let quit_in_use = match &entry.slot {
                BrowserSlot::Ready { .. } => true,
                BrowserSlot::Unconnected { lost_at, .. } => lost_at.is_some_and(|at| at.elapsed() < QUIT_AFTER_LOSS),
                _ => false,
            };
            let session = entry.slot.session().cloned()?;
            entry.slot = BrowserSlot::Closed { owner_only: !quit_in_use };
            entry.generation += 1;
            entry.front = None;
            Some(session)
        })
    }

    /// Takes the browser away from everybody, and with it every session whose end is not confirmed.
    /// The caller closes them all and then calls [`Self::closed`].
    pub fn take_for_closing(&self, now_ms: u64) -> Vec<Arc<dyn OwnedBrowserSession>> {
        let sessions = {
            let mut entry = self.entry();
            let mut sessions = std::mem::take(&mut entry.pending_cleanup);
            sessions.extend(entry.slot.session().cloned());
            entry.slot = BrowserSlot::Closing;
            entry.generation += 1;
            entry.front = None;
            entry.touch_updated_at(now_ms);
            sessions
        };
        self.slot_changed.notify_all();
        sessions
    }

    /// The end of [`Self::take_for_closing`]. Only the owner opens the browser again.
    pub fn closed(&self, now_ms: u64) {
        let mut entry = self.entry();
        entry.slot = BrowserSlot::Closed { owner_only: true };
        entry.end_unneeded_pause();
        entry.touch_updated_at(now_ms);
    }

    /// The saved profile is gone, and with it every sign-in that was asked for.
    pub fn cleared(&self, now_ms: u64) -> Vec<PendingLoginRequest> {
        let mut entry = self.entry();
        entry.slot = BrowserSlot::Closed { owner_only: false };
        entry.touch_updated_at(now_ms);
        std::mem::take(&mut entry.pending_login_requests)
    }

    /// Returns `true` if this host currently retains any unclosed `pending_cleanup` handles.
    pub fn has_pending_cleanup(&self) -> bool {
        !self.entry().pending_cleanup.is_empty()
    }

    pub fn take_pending_cleanup(&self) -> Vec<Arc<dyn OwnedBrowserSession>> {
        std::mem::take(&mut self.entry().pending_cleanup)
    }

    /// Keeps sessions that failed to confirm their exit, so that ownership is NEVER dropped and
    /// `Stop` and `Clear` try again.
    pub fn retain_pending_cleanup(&self, unclosed: Vec<Arc<dyn OwnedBrowserSession>>, now_ms: u64) {
        if unclosed.is_empty() {
            return;
        }
        let mut entry = self.entry();
        entry.pending_cleanup.extend(unclosed);
        entry.touch_updated_at(now_ms);
    }

    /// Gives `holder` its place in the connected browser. While the browser opens, or waits for the
    /// owner's Allow, this waits up to [`OPENING_WAIT`] from its start, as long as `still_wanted`,
    /// which is called with no lock held.
    pub fn access(&self, holder: AuthenticatedHolder, still_wanted: &dyn Fn() -> bool) -> Access {
        loop {
            if !still_wanted() {
                return Access::Refused("authenticated browser session was stopped before command ran");
            }
            let mut entry = self.entry();
            if !entry.pending_cleanup.is_empty() {
                return Access::Refused(WAITS_FOR_OWNER);
            }
            let scope = entry.next_scope;
            match &mut entry.slot {
                BrowserSlot::Ready { session, holders } => {
                    if let Some(access) = holders.iter().find(|access| access.holder == holder) {
                        return Access::Given(access.clone());
                    }
                    let access =
                        ControlledAccess { session: Arc::clone(session), scope, op_lock: Arc::default(), holder };
                    holders.push(access.clone());
                    entry.next_scope += 1;
                    return Access::Given(access);
                }
                BrowserSlot::Closed { owner_only: false } => return Access::OpenIt,
                BrowserSlot::Connecting { since, needs: None | Some(OwnerStep::Allow), .. }
                    if since.elapsed() < OPENING_WAIT => {}
                BrowserSlot::Connecting { .. }
                | BrowserSlot::Unconnected { .. }
                | BrowserSlot::Closed { .. }
                | BrowserSlot::Closing => return Access::Refused(WAITS_FOR_OWNER),
            }
            drop(self.slot_changed.wait_timeout(entry, OPENING_WAIT_STEP));
        }
    }

    /// Takes every holder that `leaves` off the browser, which stays open.
    pub fn release(&self, leaves: impl Fn(&AuthenticatedHolder) -> bool) -> Option<ReleasedTabs> {
        let mut entry = self.entry();
        let BrowserSlot::Ready { session, holders } = &mut entry.slot else {
            return None;
        };
        let scopes: Vec<u64> =
            holders.extract_if(.., |access| leaves(&access.holder)).map(|access| access.scope).collect();
        (!scopes.is_empty()).then(|| ReleasedTabs { session: Arc::clone(session), scopes })
    }

    /// Whether `access` still stands, so that a reply that comes after its run was stopped is
    /// dropped.
    pub fn is_access_current(&self, access: &ControlledAccess) -> bool {
        matches!(&self.entry().slot, BrowserSlot::Ready { holders, .. }
            if holders.iter().any(|current| current.scope == access.scope))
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

/// Makes sure that no browser has `profile_dir` open, and removes what a crashed one left behind.
///
/// `SingletonLock` names a computer and a process. The computer does not count: a Mac changes its
/// name with the network, a container with every start, and the host's own lock already allows one
/// host per home. The lock is in use only while that process runs a browser: after a restart of the
/// computer its number may belong to anything.
#[cfg(unix)]
pub fn verify_profile_unlocked(profile_dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::FileTypeExt as _;

    let in_use = std::fs::read_link(profile_dir.join("SingletonLock")).is_ok_and(|named| {
        let pid = named.to_str().and_then(|named| named.rsplit_once('-')).and_then(|(_, pid)| pid.parse().ok());
        pid.is_some_and(runs_a_browser)
    });
    if in_use {
        return Err(PROFILE_LOCKED_ERR.to_owned());
    }
    for name in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
        let path = profile_dir.join(name);
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Ok(meta) if meta.file_type().is_symlink() || meta.file_type().is_socket() => {
                std::fs::remove_file(&path).map_err(|e| format!("failed to remove stale {name}: {e}"))?;
            }
            Ok(_) => {
                return Err(format!("{name} in the CF4 browser's profile is not a browser's lock; remove it by hand"))
            }
            Err(e) => return Err(format!("failed to inspect {name} in the CF4 browser's profile: {e}")),
        }
    }
    Ok(())
}

/// The programs that can have a browser's profile open, as macOS and then as Linux names them.
#[cfg(unix)]
const BROWSER_PROGRAMS: [&str; 18] = [
    "google chrome",
    "google chrome beta",
    "google chrome dev",
    "google chrome canary",
    "google chrome for testing",
    "chromium",
    "microsoft edge",
    "microsoft edge beta",
    "microsoft edge dev",
    "microsoft edge canary",
    "brave browser",
    "brave browser beta",
    "brave browser nightly",
    "chrome",
    "chromium-browser",
    "msedge",
    "brave",
    "brave-browser",
];

#[cfg(unix)]
fn runs_a_browser(pid: u32) -> bool {
    crate::desktop::process::live_executable_path(pid).is_some_and(|program| is_browser_program(&program))
}

#[cfg(unix)]
pub(super) fn is_browser_program(program: &Path) -> bool {
    let name = program.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    // Linux says this of a program that was updated while it runs.
    BROWSER_PROGRAMS.contains(&name.strip_suffix(" (deleted)").unwrap_or(&name))
}

/// Makes sure that no browser has `profile_dir` open. Chrome holds `lockfile` open without sharing
/// it, and Windows deletes it when Chrome ends: one that opens is left over.
#[cfg(windows)]
pub fn verify_profile_unlocked(profile_dir: &Path) -> Result<(), String> {
    use std::os::windows::fs::OpenOptionsExt as _;
    const ERROR_SHARING_VIOLATION: i32 = 32;

    let path = profile_dir.join("lockfile");
    match std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&path) {
        Ok(leftover) => {
            drop(leftover);
            std::fs::remove_file(&path).map_err(|e| format!("failed to remove stale lockfile: {e}"))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => Err(PROFILE_LOCKED_ERR.to_owned()),
        Err(e) => Err(format!("failed to check lockfile in the CF4 browser's profile: {e}")),
    }
}
