//! Opens the CF4 browser and follows it until it ends.
//!
//! There is one way to open it ([`BrowserCore::open_browser`]) for agents and for the owner, and one
//! thread per started Chrome that turns what the browser reports into changes of the slot. Locks are
//! taken in one order: transition, registry entry, publish lock, notifier.

use std::sync::{Arc, TryLockError, Weak};
use std::time::Duration;

use cf_base::env::Env;
use cf_proto::BrowserAuthState;

use super::auth::{
    close_all_and_partition, ensure_host_profile_dir, verify_profile_unlocked, Front, STANDING_CLOSE_DEADLINE_MS,
    WAITS_FOR_OWNER,
};
use super::sanitize::sanitize_error_message;
use super::viewer::{DEFAULT_VIEWER_HEIGHT, DEFAULT_VIEWER_WIDTH};
use super::{
    check_login_handover_supported, AuthTransition, BrowserCore, BrowserEngineError, BrowserLaunchMode,
    BrowserLaunchRequest, OwnedBrowserSession, OwnerStep, StandingEvent, WindowPage,
};
use crate::capabilities::is_headless_for_host;

/// How long desktop agents pause when CF4 itself asks the owner for something.
const PAUSE_FOR_AGENT: Duration = Duration::from_secs(60);
/// How long they pause when the owner is at the screen.
pub(super) const PAUSE_FOR_OWNER: Duration = Duration::from_secs(5 * 60);
const TRANSITION_RETRY: Duration = Duration::from_millis(20);

const PAGE_NOT_OPENED: &str = "The sign-in page could not be opened. Choose Show browser to try again.";
const DESKTOP_IN_USE: &str =
    "An agent is using the desktop, so the sign-in page was not opened. Choose Show browser to try again.";

pub(super) const NO_BROWSER_FOR_AGENTS: &str = "This host has no browser for signed-in pages yet. Its owner sees what to install. Use isolated browsing meanwhile.";

#[derive(Clone, Copy)]
pub(super) enum OpenedBy<'a> {
    Owner,
    /// An agent's call, as long as this says that its run is still wanted.
    Agent(&'a dyn Fn() -> bool),
}

/// Why the CF4 browser did not open.
#[derive(Debug)]
pub(super) enum OpenRefused {
    /// This host can show no browser window to its owner.
    Unsupported(String),
    /// Something has to be installed first.
    NoBrowser(String),
    /// Agents may not open it now.
    WaitsForOwner,
    /// The sign-in request is over.
    RequestGone,
    ProfileInUse(String),
    CleanupPending(String),
    Failed(String),
}

impl OpenRefused {
    pub(super) fn for_owner(self) -> (&'static str, String) {
        match self {
            Self::Unsupported(why) | Self::NoBrowser(why) | Self::Failed(why) => ("browser-unavailable", why),
            Self::WaitsForOwner => ("browser-unavailable", WAITS_FOR_OWNER.to_owned()),
            Self::RequestGone => ("login-request-cancelled", "that sign-in request is no longer pending".to_owned()),
            Self::ProfileInUse(why) => ("profile-locked", why),
            Self::CleanupPending(why) => ("browser-cleanup-pending", why),
        }
    }

    pub(super) fn for_agent(self) -> String {
        match self {
            Self::Unsupported(why) => why,
            Self::NoBrowser(_) => NO_BROWSER_FOR_AGENTS.to_owned(),
            _ => WAITS_FOR_OWNER.to_owned(),
        }
    }
}

impl BrowserCore {
    /// [`Self::auth_transition`] for an agent's call, which Stop waits for while it holds the lock.
    fn auth_transition_while(&self, still_wanted: &dyn Fn() -> bool) -> Option<AuthTransition<'_>> {
        while still_wanted() {
            match self.auth_op_lock.try_lock() {
                Ok(sign_in) => return Some(AuthTransition { core: self, sign_in }),
                Err(TryLockError::Poisoned(poisoned)) => {
                    return Some(AuthTransition { core: self, sign_in: poisoned.into_inner() });
                }
                Err(TryLockError::WouldBlock) => std::thread::sleep(TRANSITION_RETRY),
            }
        }
        None
    }

    /// Opens the CF4 browser, connects to one that is open, or only puts `front` in front.
    ///
    /// For an agent this never disturbs the owner twice: a page that is in front already stays, and
    /// what the owner refused or stopped stays refused.
    pub(super) fn open_browser(
        self: &Arc<Self>,
        by: OpenedBy<'_>,
        front: Option<Front>,
        env: &Env,
    ) -> Result<(), OpenRefused> {
        let host_os = self.effective_host_os();
        check_login_handover_supported(&host_os, env).map_err(OpenRefused::Unsupported)?;
        self.engine
            .persistent_runtime_ready_in_env(&self.env_with_browser_root(env))
            .map_err(|why| OpenRefused::NoBrowser(sanitize_error_message(&why)))?;

        let (before, session) = {
            let mut transition = match by {
                OpenedBy::Owner => self.auth_transition(),
                OpenedBy::Agent(still_wanted) => {
                    self.auth_transition_while(still_wanted).ok_or(OpenRefused::WaitsForOwner)?
                }
            };
            let before = self.auth.state();
            let is_closed = matches!(before, BrowserAuthState::Idle | BrowserAuthState::Stopped);
            if matches!(&front, Some(Front::Login(request)) if !self.auth.has_pending_login(request)) {
                return Err(OpenRefused::RequestGone);
            }
            if matches!(by, OpenedBy::Agent(_)) {
                if self.auth.waits_for_owner() || self.auth.has_pending_cleanup() {
                    return Err(OpenRefused::WaitsForOwner);
                }
                if !is_closed && (front.is_none() || self.auth.front().is_some()) {
                    return Ok(());
                }
            }
            self.retry_pending_cleanup()?;
            if is_closed {
                self.check_profile(env)?;
            }
            // The last check, so that a browser that cannot open interrupts nobody.
            if !self.interrupt_desktop_before_login(&mut transition) {
                return Err(OpenRefused::CleanupPending(
                    "Desktop work is still stopping. Retry sign-in after cleanup.".to_owned(),
                ));
            }
            if is_closed {
                self.start_browser(&host_os, env)?;
            } else if before == BrowserAuthState::Disconnected {
                self.auth.begin_again(self.now_ms());
            }
            if let Some(front) = front {
                // The browser runs now, so why it did not open before no longer matters.
                self.auth.set_login_request_open_error_by_id(front.key(), None, self.now_ms());
                self.auth.set_front(front);
            }
            self.pause_desktop_for(match by {
                OpenedBy::Owner => PAUSE_FOR_OWNER,
                OpenedBy::Agent(_) => PAUSE_FOR_AGENT,
            });
            (before, self.auth.session())
        };
        let _ = self.publish_auth_changed_current();

        let Some(session) = session else { return Ok(()) };
        if before == BrowserAuthState::Ready {
            self.show_front(session.as_ref());
        }
        if matches!(by, OpenedBy::Owner) {
            match before {
                // The browser that was just started shows its window by itself.
                BrowserAuthState::Idle | BrowserAuthState::Stopped => {}
                BrowserAuthState::AwaitingSetup => session.show_window(Some(WindowPage::Setup)),
                // A Chrome without a window refuses every connection.
                BrowserAuthState::Disconnected => session.show_window(Some(WindowPage::Blank)),
                BrowserAuthState::Starting | BrowserAuthState::AwaitingAllow | BrowserAuthState::Ready => {
                    session.show_window(None);
                }
            }
        }
        if before == BrowserAuthState::Disconnected {
            session.connect_again();
        }
        Ok(())
    }

    fn pause_desktop_for(&self, pause: Duration) {
        let pause_ms = u64::try_from(pause.as_millis()).unwrap_or(u64::MAX);
        self.auth.pause_desktop_until(self.now_ms().saturating_add(pause_ms));
    }

    /// Pauses desktop agents for something the owner is doing right now. `false` when one still works,
    /// here or in another CF4 home. That matters before CF4 puts a page in front. It changes nothing
    /// for what the owner sees already.
    pub(super) fn pause_desktop(&self, transition: &mut AuthTransition<'_>, pause: Duration) -> bool {
        self.pause_desktop_for(pause);
        !self.auth.protects(self.now_ms()) || self.interrupt_desktop_before_login(transition)
    }

    fn retry_pending_cleanup(&self) -> Result<(), OpenRefused> {
        let (unclosed, errors) = close_all_and_partition(self.auth.take_pending_cleanup(), STANDING_CLOSE_DEADLINE_MS);
        self.auth.retain_pending_cleanup(unclosed, self.now_ms());
        if errors.is_empty() {
            Ok(())
        } else {
            Err(OpenRefused::CleanupPending(sanitize_error_message(&format!(
                "an earlier CF4 browser is still ending: {}",
                errors.join("; ")
            ))))
        }
    }

    fn check_profile(&self, env: &Env) -> Result<(), OpenRefused> {
        let profile_dir = ensure_host_profile_dir(&self.browser_root_in(env)).map_err(OpenRefused::Failed)?;
        verify_profile_unlocked(&profile_dir).map_err(OpenRefused::ProfileInUse)
    }

    /// Starts Chrome on the host's profile, and the thread that follows it.
    fn start_browser(self: &Arc<Self>, host_os: &str, env: &Env) -> Result<(), OpenRefused> {
        let browser_root = self.browser_root_in(env);
        // On headless Linux the window is on this host's own private display, never on the laptop.
        let display = if host_os == "linux" && is_headless_for_host(host_os, env) {
            let (display, _) = self
                .viewer_manager
                .ensure_display(DEFAULT_VIEWER_WIDTH, DEFAULT_VIEWER_HEIGHT, &browser_root, env)
                .map_err(|(_, why)| OpenRefused::Failed(why))?;
            Some(display)
        } else {
            None
        };
        let launch = BrowserLaunchRequest {
            mode: BrowserLaunchMode::Standing,
            session_key: format!("standing-{}", uuid::Uuid::new_v4().simple()),
            profile_dir: Some(ensure_host_profile_dir(&browser_root).map_err(OpenRefused::Failed)?),
        };
        let started = self.engine.start_in_env(launch, &self.env_with_browser_root(env), display.as_deref());
        let session: Arc<dyn OwnedBrowserSession> = match started {
            Ok(session) => Arc::from(session),
            Err(err) => {
                let _ = self.stop_host_viewer_and_display();
                return Err(OpenRefused::Failed(sanitize_error_message(&err.to_string())));
            }
        };
        let generation = self.auth.begin(Arc::clone(&session), self.now_ms());
        let core = Arc::downgrade(self);
        let followed = Arc::clone(&session);
        let thread = std::thread::Builder::new()
            .name("cf-browser".to_owned())
            .spawn(move || follow_browser(&core, &followed, generation));
        if thread.is_err() {
            self.browser_ended(&session, generation);
            return Err(OpenRefused::Failed("the CF4 browser could not be watched".to_owned()));
        }
        Ok(())
    }

    /// Takes in one report of the browser of `generation`. `false` ends its thread: the browser is
    /// over, or somebody else ends it.
    fn browser_reported(&self, session: &Arc<dyn OwnedBrowserSession>, generation: u64, event: StandingEvent) -> bool {
        // Desktop agents are refused while somebody has the transition, so one that is over takes none.
        if !self.auth.is_current(generation) {
            return false;
        }
        let now_ms = self.now_ms();
        let mut transition = self.auth_transition();
        let is_current = match event {
            StandingEvent::Needs(step) => {
                let was_in_setup = self.auth.state() == BrowserAuthState::AwaitingSetup;
                let waits = self.auth.waits_for(generation, step, now_ms).is_some();
                if waits && was_in_setup && step == OwnerStep::Allow {
                    // The owner has just turned the switch on, and Chrome asks now.
                    self.pause_desktop(&mut transition, PAUSE_FOR_AGENT);
                }
                waits
            }
            StandingEvent::Connected => {
                let connected = self.auth.connected(generation, now_ms).is_some();
                if let Some(front) = self.auth.front().filter(|_| connected) {
                    // The owner may have taken longer to allow this than desktop agents wait.
                    if !self.pause_desktop(&mut transition, PAUSE_FOR_AGENT) {
                        self.give_up_front(&front, DESKTOP_IN_USE);
                    }
                }
                drop(transition);
                if connected {
                    self.show_front(session.as_ref());
                    let _ = self.publish_auth_changed_current();
                }
                return connected;
            }
            StandingEvent::Disconnected => self.auth.disconnected(generation, now_ms).is_some(),
            StandingEvent::OwnerTab { key, closed } => {
                if closed {
                    self.auth.clear_front(&key);
                } else if self.auth.front().is_some_and(|front| front.key() == key) {
                    // The owner is signing in: the page went on to the next step.
                    self.pause_desktop(&mut transition, PAUSE_FOR_AGENT);
                }
                return true;
            }
            StandingEvent::Ended => {
                if self.browser_ended(session, generation) {
                    drop(transition);
                    let _ = self.publish_auth_changed_current();
                }
                return false;
            }
        };
        drop(transition);
        if is_current {
            let _ = self.publish_auth_changed_current();
        }
        is_current
    }

    /// Cleans up after a Chrome that ended by itself. `false` when somebody else is ending it.
    fn browser_ended(&self, session: &Arc<dyn OwnedBrowserSession>, generation: u64) -> bool {
        if self.auth.ended(generation, self.now_ms()).is_none() {
            return false;
        }
        let (unclosed, _) = close_all_and_partition(vec![Arc::clone(session)], STANDING_CLOSE_DEADLINE_MS);
        self.auth.retain_pending_cleanup(unclosed, self.now_ms());
        let _ = self.stop_host_viewer_and_display();
        true
    }

    /// Shows the page in front in the connected browser. One that is open already keeps its address:
    /// the owner may be typing in it. Call it without the transition lock.
    fn show_front(&self, session: &dyn OwnedBrowserSession) {
        let front = match self.auth.front() {
            // A requester that left may have changed the page of its request.
            Some(Front::Login(request)) => self.auth.pending_login_for_id(&request.id).map(Front::Login),
            other => other,
        };
        if let Some(front) = front {
            match session.show_owner_tab(front.key(), front.url()) {
                Ok(()) => self.auth.set_login_request_open_error_by_id(front.key(), None, self.now_ms()),
                // The browser reports its end, or the loss of its connection, by itself.
                Err(BrowserEngineError::SessionClosed(_) | BrowserEngineError::Cancelled(_)) => return,
                Err(_) => {
                    self.give_up_front(&front, PAGE_NOT_OPENED);
                    drop(self.auth_transition());
                }
            }
        }
        self.release_finished_front();
    }

    /// Keeps `front` in front no more, because of `why`. Its sign-in request says so, and waits for
    /// its owner to choose Show browser. Desktop agents go on when the next transition ends.
    fn give_up_front(&self, front: &Front, why: &str) {
        self.auth.clear_front(front.key());
        self.auth.set_login_request_open_error_by_id(front.key(), Some(why.to_owned()), self.now_ms());
    }

    /// Stops keeping a page in front whose sign-in request is over, and lets desktop agents go on.
    /// The page stays open. Call it without the transition lock.
    pub(super) fn release_finished_front(&self) {
        let Some(front) = self.auth.take_finished_front() else { return };
        if self.auth.state() == BrowserAuthState::Ready {
            if let Some(session) = self.auth.session() {
                let _ = session.release_owner_tab(front.key());
            }
        }
        drop(self.auth_transition());
    }
}

fn follow_browser(core: &Weak<BrowserCore>, session: &Arc<dyn OwnedBrowserSession>, generation: u64) {
    loop {
        let event = session.next_event();
        let goes_on = core.upgrade().is_some_and(|core| core.browser_reported(session, generation, event));
        if !goes_on {
            return;
        }
    }
}
