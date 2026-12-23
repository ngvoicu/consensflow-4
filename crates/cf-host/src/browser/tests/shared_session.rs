//! Several runs on the one signed-in browser: each keeps to its own tabs, nobody waits for anybody
//! else's page, and only one browser ever runs on the host profile.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread::JoinHandle;

use super::*;

const SOON: Duration = Duration::from_secs(5);

struct Shared {
    svc: Arc<BrowserService>,
    state: Arc<MockEngineState>,
    env: Env,
    _home: tempfile::TempDir,
}

type Outcome = Result<BrowserActionResult, String>;

impl Shared {
    /// A host whose owner has signed in and handed the browser over.
    fn signed_in() -> Self {
        let home = tempfile::tempdir().unwrap();
        let (mock, state) = MockEngine::new();
        let env = Env::from_pairs([("HOME", home.path().to_string_lossy().as_ref()), ("TERM_PROGRAM", "iTerm.app")]);
        let svc = Arc::new(
            BrowserService::with_engine(Arc::new(mock))
                .with_env(env.clone())
                .with_browser_root(home.path().join("browser")),
        );
        let shared = Self { svc, state, env, _home: home };
        shared.owner(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false });
        assert_eq!(shared.owner(HostRequest::BrowserAuthResume), BrowserAuthState::Authenticated);
        shared
    }

    fn owner(&self, request: HostRequest) -> BrowserAuthState {
        match self.svc.handle_host_request(request, &test_identity("macos"), &self.env, None) {
            HostResponse::BrowserAuth { session } => session.state,
            other => panic!("{other:?}"),
        }
    }

    fn act(&self, who: &Caller, action: BrowserAction) -> Outcome {
        act(&self.svc, who, action)
    }

    /// The tab `who` is on, which must be the only one it can see.
    fn tab(&self, who: &Caller) -> String {
        only_tab(self.act(who, BrowserAction::Inspect))
    }

    fn in_background(&self, who: &Caller, action: BrowserAction) -> JoinHandle<Outcome> {
        let (svc, who) = (Arc::clone(&self.svc), who.clone());
        std::thread::spawn(move || act(&svc, &who, action))
    }

    fn browser_starts(&self) -> usize {
        self.state.starts.lock().unwrap().iter().filter(|r| r.mode == BrowserLaunchMode::ControlledPersistent).count()
    }

    fn browser_closes(&self) -> usize {
        // The first close is the owner's own sign-in window.
        self.state.closes.load(Ordering::SeqCst) - 1
    }

    fn closed_tabs(&self) -> Vec<String> {
        self.state.closed_tabs.lock().unwrap().clone()
    }
}

fn act(svc: &BrowserService, who: &Caller, action: BrowserAction) -> Outcome {
    let project = match who {
        Caller::Member(member) => member.project_id,
        Caller::Person => 1,
    };
    let call = BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action };
    match svc.handle_board_call(who, &test_project(project, &format!("project-{project}")), call) {
        Ok(BoardReply::BrowserAction { result }) => Ok(result),
        Ok(other) => panic!("{other:?}"),
        Err(why) => Err(why.to_string()),
    }
}

fn only_tab(outcome: Outcome) -> String {
    let result = outcome.unwrap();
    let tab = result.tab_ref.unwrap();
    assert_eq!(result.open_tabs, std::slice::from_ref(&tab), "a run sees only its own tabs");
    tab
}

/// Lets the first caller of [`Gate::pass`] through only once it is opened.
struct Gate {
    entered: Mutex<Option<Sender<()>>>,
    release: Mutex<Receiver<()>>,
}

impl Gate {
    fn new() -> (Arc<Self>, Receiver<()>, Sender<()>) {
        let (entered, was_entered) = channel();
        let (open, release) = channel();
        (Arc::new(Self { entered: Mutex::new(Some(entered)), release: Mutex::new(release) }), was_entered, open)
    }

    fn pass(&self) {
        let first = self.entered.lock().unwrap().take();
        if let Some(entered) = first {
            let _ = entered.send(());
            let _ = self.release.lock().unwrap().recv_timeout(SOON);
        }
    }

    /// As a mock hook that stops the shared browser at its first start or close.
    fn hook(self: Arc<Self>) -> StartHook {
        Arc::new(move |request: &BrowserLaunchRequest| {
            if request.mode == BrowserLaunchMode::ControlledPersistent {
                self.pass();
            }
        })
    }
}

fn team() -> (Caller, Caller, Caller) {
    (
        test_worker(10, 1, "w1", Some(100)),
        test_worker(20, 1, "w2", Some(200)),
        test_worker(30, 2, "other-project", Some(300)),
    )
}

#[test]
fn runs_of_every_project_share_one_browser_and_each_sees_only_its_own_tabs() {
    let shared = Shared::signed_in();
    let (w1, w2, w3) = team();
    let tabs = [&w1, &w2, &w3].map(|who| shared.tab(who));
    assert_eq!(tabs, ["tab-1", "tab-2", "tab-3"]);
    assert_eq!([&w3, &w2, &w1].map(|who| shared.tab(who)), ["tab-3", "tab-2", "tab-1"], "each keeps its tab");
    assert_eq!(shared.browser_starts(), 1);

    // Leaving closes that run's tabs only, and a run that comes back starts with none of them.
    shared.act(&w2, BrowserAction::CloseSession).unwrap();
    assert_eq!((shared.closed_tabs(), shared.browser_closes()), (vec!["tab-2".to_owned()], 0));
    assert_eq!(shared.tab(&w2), "tab-4");
    assert!(shared.act(&test_worker(40, 1, "never-there", Some(400)), BrowserAction::CloseSession).unwrap().ok);

    // Stopping a member, and removing a project, do the same.
    assert_eq!(shared.svc.stop_member_sessions(10, Some(100)), 1);
    shared.svc.invalidate_project_incarnation(2);
    assert_eq!(shared.closed_tabs(), ["tab-2", "tab-1", "tab-3"]);
    assert_eq!((shared.tab(&w2).as_str(), shared.browser_closes()), ("tab-4", 0));

    // The last one out closes the browser. The sign-in is kept for the next run.
    shared.act(&w2, BrowserAction::CloseSession).unwrap();
    assert_eq!((shared.closed_tabs().len(), shared.browser_closes()), (3, 1));
    assert_eq!((shared.tab(&w1).as_str(), shared.browser_starts()), ("tab-1", 2));
}

#[test]
fn a_run_that_arrives_while_the_browser_starts_waits_for_it() {
    let shared = Shared::signed_in();
    let (w1, w2, w3) = team();
    let (gate, starting, open) = Gate::new();
    *shared.state.start_hook.lock().unwrap() = Some(gate.hook());
    let first = shared.in_background(&w1, BrowserAction::Inspect);
    starting.recv_timeout(SOON).unwrap();
    let second = shared.in_background(&w2, BrowserAction::Inspect);
    let third = shared.in_background(&w3, BrowserAction::Inspect);
    std::thread::sleep(Duration::from_millis(150));
    assert!(!second.is_finished() && !third.is_finished());

    // One that is stopped while it waits leaves at once, before the browser is up.
    let _ = shared.svc.stop_member_sessions(30, Some(300));
    assert!(third.join().unwrap().unwrap_err().contains("stopped"));

    open.send(()).unwrap();
    let tabs = [first, second].map(|run| only_tab(run.join().unwrap()));
    assert_ne!(tabs[0], tabs[1]);
    assert_eq!(shared.browser_starts(), 1);
}

#[test]
fn a_waiting_run_starts_the_browser_itself_when_the_first_one_fails_to() {
    let shared = Shared::signed_in();
    let (w1, w2, _) = team();
    let (gate, starting, open) = Gate::new();
    *shared.state.start_hook.lock().unwrap() = Some(gate.hook());
    shared.state.fail_next_start.store(true, Ordering::SeqCst);
    let first = shared.in_background(&w1, BrowserAction::Inspect);
    starting.recv_timeout(SOON).unwrap();
    let second = shared.in_background(&w2, BrowserAction::Inspect);
    open.send(()).unwrap();
    assert!(first.join().unwrap().is_err());
    assert!(second.join().unwrap().unwrap().ok);
}

#[test]
fn a_run_that_arrives_while_the_browser_closes_gets_a_new_one_after_it() {
    let (w1, _, w3) = team();
    for leave in [
        |shared: &Shared, w1: &Caller| shared.in_background(w1, BrowserAction::CloseSession),
        |shared: &Shared, _: &Caller| {
            let svc = Arc::clone(&shared.svc);
            std::thread::spawn(move || {
                svc.invalidate_project_incarnation(1);
                Ok(BrowserActionResult::default())
            })
        },
    ] {
        let shared = Shared::signed_in();
        shared.tab(&w1);
        let (gate, closing, open) = Gate::new();
        *shared.state.close_hook.lock().unwrap() = Some(gate.hook());
        let leaving = leave(&shared, &w1);
        closing.recv_timeout(SOON).unwrap();
        let next = shared.in_background(&w3, BrowserAction::Inspect);
        std::thread::sleep(Duration::from_millis(150));
        assert!(!next.is_finished());
        assert_eq!(shared.browser_starts(), 1, "nothing starts on the profile while a browser is closing");
        open.send(()).unwrap();
        leaving.join().unwrap().unwrap();
        assert!(next.join().unwrap().unwrap().ok);
        assert_eq!(shared.browser_starts(), 2);
    }
}

#[test]
fn a_slow_page_holds_up_only_its_own_run_and_its_late_reply_is_dropped_after_a_stop() {
    let shared = Shared::signed_in();
    let (w1, w2, _) = team();
    assert_eq!([&w1, &w2].map(|who| shared.tab(who)), ["tab-1", "tab-2"]);
    let (gate, acting, open) = Gate::new();
    *shared.state.shared_action_hook.lock().unwrap() = Some(Arc::new(move |tab: &str| {
        if tab == "tab-1" {
            gate.pass();
        }
    }));
    let slow = shared.in_background(&w1, BrowserAction::Inspect);
    acting.recv_timeout(SOON).unwrap();
    assert_eq!(shared.tab(&w2), "tab-2");

    assert_eq!(shared.svc.stop_member_sessions(10, Some(100)), 1);
    open.send(()).unwrap();
    assert!(slow.join().unwrap().unwrap_err().contains("stopped while command was in flight"));
    assert_eq!((shared.tab(&w2).as_str(), shared.browser_closes()), ("tab-2", 0));
}

#[test]
fn when_the_browser_ends_by_itself_every_run_starts_over_in_a_new_one() {
    let shared = Shared::signed_in();
    let (w1, w2, _) = team();
    assert_eq!([&w1, &w2].map(|who| shared.tab(who)), ["tab-1", "tab-2"]);
    *shared.state.fail_next_perform_err.lock().unwrap() = Some(BrowserEngineError::SessionClosed("gone".to_owned()));
    assert!(shared.act(&w1, BrowserAction::Inspect).unwrap_err().contains("exited unexpectedly"));
    assert_eq!([&w2, &w1].map(|who| shared.tab(who)), ["tab-1", "tab-2"]);
    assert_eq!(shared.browser_starts(), 2);
}

#[test]
fn a_site_that_wants_a_sign_in_fails_only_that_action() {
    let shared = Shared::signed_in();
    let (w1, w2, w3) = team();
    assert_eq!([&w1, &w2].map(|who| shared.tab(who)), ["tab-1", "tab-2"]);
    shared.state.sign_in_needed_next.store(true, Ordering::SeqCst);
    let refused = shared.act(&w1, BrowserAction::Inspect).unwrap();
    assert_eq!(refused.failure.unwrap().failing_step, "sign_in_required");
    assert_eq!(refused.observation, SIGN_IN_REQUIRED, "nothing in it is taken for a secret");

    assert_eq!(shared.owner(HostRequest::BrowserAuthStatus), BrowserAuthState::Authenticated);
    assert_eq!([&w1, &w2, &w3].map(|who| shared.tab(who)), ["tab-1", "tab-2", "tab-3"], "all go on, in any project");
    assert_eq!((shared.browser_starts(), shared.browser_closes()), (1, 0));
}

#[test]
fn a_tab_that_fails_to_close_does_not_keep_the_others_open() {
    let shared = Shared::signed_in();
    let (w1, w2, w3) = team();
    assert_eq!([&w1, &w2, &w3].map(|who| shared.tab(who)), ["tab-1", "tab-2", "tab-3"]);
    shared.state.fail_next_tab_close.store(true, Ordering::SeqCst);
    shared.svc.invalidate_project_incarnation(1);
    let mut asked = shared.closed_tabs();
    asked.sort();
    assert_eq!(asked, ["tab-1", "tab-2"]);
    assert_eq!((shared.tab(&w3).as_str(), shared.browser_closes()), ("tab-3", 0));
}

#[test]
fn asking_for_a_sign_in_gives_up_only_the_askers_tabs_and_the_owners_window_closes_the_browser() {
    let shared = Shared::signed_in();
    let (w1, w2, _) = team();
    assert_eq!([&w1, &w2].map(|who| shared.tab(who)), ["tab-1", "tab-2"]);
    let ask = BrowserAction::RequestLogin {
        url: "https://app.example.test/login".to_owned(),
        reason: "Check the billing page".to_owned(),
    };
    assert!(shared.act(&w2, ask).unwrap().ok);
    assert_eq!((shared.closed_tabs(), shared.browser_closes()), (vec!["tab-2".to_owned()], 0));
    assert_eq!(shared.tab(&w1), "tab-1", "the other run is not interrupted");

    let opened = shared.owner(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false });
    assert_eq!((opened, shared.browser_closes()), (BrowserAuthState::AwaitingLogin, 1));
    assert!(shared.act(&w1, BrowserAction::Inspect).unwrap_err().contains("suspended"));
}

#[cfg(unix)]
#[test]
fn clearing_drops_the_sign_in_even_when_the_downloads_must_stay() {
    let shared = Shared::signed_in();
    let root = shared._home.path().join("browser");
    let own = shared._home.path().join("own-files");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join("photo.jpg"), b"x").unwrap();
    std::fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(&own, root.join("downloads")).unwrap();

    let cleared =
        shared.svc.handle_host_request(HostRequest::BrowserAuthClear, &test_identity("macos"), &shared.env, None);
    assert!(matches!(&cleared, HostResponse::Error { code, .. } if code == "browser-downloads-kept"), "{cleared:?}");
    assert_eq!(shared.owner(HostRequest::BrowserAuthStatus), BrowserAuthState::Idle);
    assert!(own.join("photo.jpg").is_file() && !root.join("host-profile").exists());
}
