//! The one CF4 browser of a host: who may open it, what its owner is asked, how long desktop agents
//! wait for that, and how it ends.

use super::auth::Front;
use super::*;

const LOGIN: &str = "https://app.example.test/login";
const MINUTE: Duration = Duration::from_secs(60);

impl MockHost {
    /// A host whose CF4 browser asks its owner for `step`, and goes on only when a test says so.
    fn asking(step: OwnerStep) -> Self {
        let host = Self::new();
        *host.state.owner_step.lock().unwrap() = Some(step);
        host.open();
        host.wait_for(match step {
            OwnerStep::Setup => BrowserAuthState::AwaitingSetup,
            OwnerStep::Allow => BrowserAuthState::AwaitingAllow,
        });
        host.state.take_owner_log();
        host
    }

    /// The owner chooses Show browser, or Connect.
    fn open(&self) -> BrowserAuthSessionView {
        self.owner(HostRequest::BrowserAuthOpen { request_id: None })
    }

    fn report(&self, event: StandingEvent, leads_to: BrowserAuthState) {
        self.state.report(event);
        self.wait_for(leads_to);
    }

    /// The page for the owner was closed, or went on to another address.
    fn report_page(&self, key: &str, closed: bool) {
        self.state.report(StandingEvent::OwnerTab { key: key.to_owned(), closed });
    }

    /// A host whose agent has asked for a sign-in, with that page in front.
    fn with_sign_in_page() -> Self {
        let host = Self::connected();
        host.close_own_page();
        host.ask_for_login(&team().0, LOGIN);
        assert_eq!(host.state.take_owner_log(), [format!("show login-1 {LOGIN}")]);
        host
    }

    fn close_own_page(&self) {
        self.report_page(Front::Own.key(), true);
        wait_until("the owner's page closed", || self.svc.desktop_allowed());
    }

    /// Checks that desktop agents wait for `pause` from now, and no longer.
    #[track_caller]
    fn desktop_waits_for(&self, pause: Duration) {
        let moment = Duration::from_millis(1);
        self.let_pass(pause - moment);
        assert!(!self.svc.desktop_allowed(), "over before {pause:?}");
        self.let_pass(moment);
        wait_until("the end of the desktop pause", || self.svc.desktop_allowed());
    }

    fn let_pass(&self, time: Duration) {
        self.clock.advance(u64::try_from(time.as_millis()).unwrap());
        self.svc.reaper.notify();
    }
}

fn waits_for_owner(outcome: Outcome) -> bool {
    outcome.is_err_and(|why| why.contains("waits for its owner. Call request-login"))
}

#[test]
fn what_the_app_shows_and_an_agent_gets_in_each_state_of_the_browser() {
    let (agent, ..) = team();
    let shown = |host: &MockHost| {
        let status = host.status();
        (status.state, status.browser_running)
    };

    // Nobody has opened it yet: an agent may, and only waits for the owner's Allow.
    let host = MockHost::new();
    assert_eq!(shown(&host), (BrowserAuthState::Idle, false));
    *host.state.owner_step.lock().unwrap() = Some(OwnerStep::Allow);
    let first = host.in_background(&agent, BrowserAction::Inspect);
    host.wait_for(BrowserAuthState::AwaitingAllow);
    std::thread::sleep(Duration::from_millis(150));
    assert!(host.status().browser_running && !first.is_finished());
    host.report(StandingEvent::Connected, BrowserAuthState::Ready);
    assert!(first.join().unwrap().unwrap().ok);

    let lost = host;
    lost.report(StandingEvent::Disconnected, BrowserAuthState::Disconnected);
    let stopped = MockHost::connected();
    stopped.owner(HostRequest::BrowserAuthStop);
    for (host, expected) in [
        (&MockHost::asking(OwnerStep::Setup), (BrowserAuthState::AwaitingSetup, true)),
        (&lost, (BrowserAuthState::Disconnected, true)),
        (&stopped, (BrowserAuthState::Stopped, false)),
    ] {
        assert_eq!(shown(host), expected);
        assert!(waits_for_owner(host.act(&agent, BrowserAction::Inspect)), "{expected:?}");
        assert_eq!(shown(host), expected, "asking changes nothing");
    }

    // A browser that somebody else is just starting.
    let (mock, state) = MockEngine::new();
    let launch =
        BrowserLaunchRequest { mode: BrowserLaunchMode::Standing, session_key: "s".to_owned(), profile_dir: None };
    let slot = AuthRegistry::default();
    slot.begin(Arc::from(mock.start(launch).unwrap()), 1);
    assert_eq!((slot.state(), state.browser_starts()), (BrowserAuthState::Starting, 1));
}

/// Refused, lost, "not now" and Stop: agents leave the owner alone from then on.
#[test]
fn after_a_no_only_the_owners_press_opens_or_asks_again() {
    let (agent, ..) = team();
    let refused = MockHost::asking(OwnerStep::Allow);
    refused.report(StandingEvent::Disconnected, BrowserAuthState::Disconnected);
    let lost = MockHost::connected();
    lost.report(StandingEvent::Disconnected, BrowserAuthState::Disconnected);
    let not_now = MockHost::asking(OwnerStep::Allow);
    not_now.report(StandingEvent::Ended, BrowserAuthState::Stopped);
    let stopped = MockHost::connected();
    stopped.owner(HostRequest::BrowserAuthStop);

    for (host, is_running) in [(refused, true), (lost, true), (not_now, false), (stopped, false)] {
        assert!(waits_for_owner(host.act(&agent, BrowserAction::Inspect)));
        assert!(host.ask_for_login(&agent, LOGIN).ok);
        assert_eq!(host.state.browser_starts(), 1);
        assert!(host.state.take_owner_log().is_empty(), "nobody was asked");
        let card = host.status().pending_login_requests;
        assert_eq!((card.len(), card[0].open_error.as_deref()), (1, None));

        *host.state.owner_step.lock().unwrap() = Some(OwnerStep::Allow);
        host.owner(HostRequest::BrowserAuthOpen { request_id: Some("login-1".to_owned()) });
        let asked = host.state.take_owner_log();
        if is_running {
            assert_eq!(asked, ["window Some(Blank)", "connect"], "a Chrome without a window refuses everybody");
            assert_eq!(host.state.browser_starts(), 1);
        } else {
            assert!(asked.is_empty(), "the new browser asks by itself: {asked:?}");
            assert_eq!(host.state.browser_starts(), 2);
        }
        host.state.report(StandingEvent::Connected);
        wait_until("the page", || host.state.take_owner_log() == [format!("show login-1 {LOGIN}")]);
    }
}

#[test]
fn closing_a_browser_in_use_lets_agents_open_it_again_but_closing_its_question_does_not() {
    let in_use = MockHost::connected();
    in_use.report(StandingEvent::Ended, BrowserAuthState::Idle);
    // Chrome drops its connections a moment before it ends.
    let quitting = MockHost::connected();
    quitting.report(StandingEvent::Disconnected, BrowserAuthState::Disconnected);
    quitting.report(StandingEvent::Ended, BrowserAuthState::Idle);
    for step in [OwnerStep::Setup, OwnerStep::Allow] {
        MockHost::asking(step).report(StandingEvent::Ended, BrowserAuthState::Stopped);
    }
    let refused = MockHost::asking(OwnerStep::Allow);
    refused.report(StandingEvent::Disconnected, BrowserAuthState::Disconnected);
    refused.report(StandingEvent::Ended, BrowserAuthState::Stopped);
}

#[test]
fn a_lost_connection_ends_every_run_on_it_at_once() {
    let host = MockHost::connected();
    let (w1, w2, _) = team();
    host.act(&w2, BrowserAction::Inspect).unwrap();
    let (gate, acting, open) = Gate::new();
    *host.state.shared_action_hook.lock().unwrap() = Some(Arc::new(move |_: &str| gate.pass()));
    let in_flight = host.in_background(&w1, BrowserAction::Inspect);
    acting.recv_timeout(SOON).unwrap();
    host.report(StandingEvent::Disconnected, BrowserAuthState::Disconnected);
    assert!(waits_for_owner(host.act(&w2, BrowserAction::Inspect)));
    open.send(()).unwrap();
    assert!(in_flight.join().unwrap().unwrap_err().contains("stopped while command was in flight"));

    // Whoever noticed that also notices the end.
    assert!(host.status().browser_running);
    host.report(StandingEvent::Ended, BrowserAuthState::Idle);
    assert!(!host.status().browser_running);
}

#[test]
fn desktop_agents_wait_a_minute_for_an_agents_question_and_five_for_the_owners_own_press() {
    let (w1, w2, _) = team();
    let host = MockHost::with_sign_in_page();
    host.desktop_waits_for(MINUTE);

    // Another request does not prolong it, a step in the sign-in does.
    let host = MockHost::with_sign_in_page();
    host.let_pass(MINUTE / 2);
    host.ask_for_login(&w1, LOGIN);
    host.ask_for_login(&w2, "https://other.example.test/login");
    host.desktop_waits_for(MINUTE / 2);
    let host = MockHost::with_sign_in_page();
    host.let_pass(MINUTE / 2);
    host.report_page("login-1", false);
    std::thread::sleep(Duration::from_millis(100));
    host.desktop_waits_for(MINUTE);

    let host = MockHost::connected();
    host.desktop_waits_for(5 * MINUTE);
    host.open();
    host.desktop_waits_for(5 * MINUTE);
    host.report(StandingEvent::Disconnected, BrowserAuthState::Disconnected);
    host.state.take_owner_log();
    host.open();
    wait_until("the page again", || host.state.take_owner_log().contains(&"show owner -".to_owned()));
    host.desktop_waits_for(5 * MINUTE);

    // An agent's first call asks for Allow, without any page.
    let host = MockHost::new();
    *host.state.owner_step.lock().unwrap() = Some(OwnerStep::Allow);
    let call = host.in_background(&w1, BrowserAction::Inspect);
    host.wait_for(BrowserAuthState::AwaitingAllow);
    host.desktop_waits_for(MINUTE);
    host.report(StandingEvent::Disconnected, BrowserAuthState::Disconnected);
    assert!(waits_for_owner(call.join().unwrap()));
}

/// The owner took longer to allow the browser than desktop agents wait, and one in another CF4 home
/// has begun to work.
#[test]
fn a_sign_in_page_never_opens_over_desktop_work_of_another_home() {
    let host = MockHost::new();
    *host.state.owner_step.lock().unwrap() = Some(OwnerStep::Allow);
    host.ask_for_login(&team().0, LOGIN);
    host.wait_for(BrowserAuthState::AwaitingAllow);
    let lock = host.home.path().join("desktop.lock");
    let (peer, _request) = BrowserService::desktop_test_browser_in_session(&host.home.path().join("b"), &lock, || {});
    assert!(peer.try_desktop_worker().is_none());
    host.desktop_waits_for(MINUTE);
    let worker = peer.try_desktop_worker().unwrap();

    host.report(StandingEvent::Connected, BrowserAuthState::Ready);
    let error = || host.status().pending_login_requests[0].open_error.clone();
    wait_until("the reason on the card", || error().is_some_and(|why| why.contains("using the desktop")));
    let show = HostRequest::BrowserAuthOpen { request_id: Some("login-1".to_owned()) };
    assert_eq!(host.refused(show.clone()), "browser-cleanup-pending");
    assert!(host.state.take_owner_log().is_empty(), "nothing came in front of the other home's work");

    drop(worker);
    host.owner(show);
    assert_eq!(host.state.take_owner_log(), [format!("show login-1 {LOGIN}"), "window None".to_owned()]);
    assert_eq!(error(), None);
    assert!(peer.try_desktop_worker().is_none());
}

#[test]
fn desktop_agents_go_on_as_soon_as_nobody_needs_the_page_any_more() {
    type End = fn(&MockHost);
    let ends: [(&str, End); 6] = [
        ("closed", |host| host.report_page("login-1", true)),
        ("done", |host| {
            host.owner(HostRequest::BrowserLoginDone { request_id: "login-1".to_owned() });
        }),
        ("dismissed", |host| {
            host.owner(HostRequest::BrowserLoginDismiss { request_id: "login-1".to_owned() });
        }),
        ("stopped", |host| {
            host.owner(HostRequest::BrowserAuthStop);
        }),
        ("cleared", |host| {
            host.owner(HostRequest::BrowserAuthClear);
        }),
        ("the browser ended", |host| host.state.report(StandingEvent::Ended)),
    ];
    for (how, end) in ends {
        let host = MockHost::with_sign_in_page();
        assert!(!host.svc.desktop_allowed(), "{how}");
        end(&host);
        wait_until(how, || host.svc.desktop_allowed());
    }
    let refused = MockHost::asking(OwnerStep::Allow);
    assert!(!refused.svc.desktop_allowed());
    refused.report(StandingEvent::Disconnected, BrowserAuthState::Disconnected);
    wait_until("refused", || refused.svc.desktop_allowed());
}

#[test]
fn only_the_owner_changes_the_page_in_front() {
    let host = MockHost::with_sign_in_page();
    let (_, w2, _) = team();
    host.ask_for_login(&w2, "https://other.example.test/login");
    assert!(host.state.take_owner_log().is_empty(), "the owner may be typing a password");
    assert_eq!(host.status().pending_login_requests.len(), 2);
    // A request that is not in front ends without a trace in the browser.
    host.owner(HostRequest::BrowserLoginDismiss { request_id: "login-2".to_owned() });
    assert!(host.state.take_owner_log().is_empty());

    host.ask_for_login(&w2, "https://other.example.test/login");
    host.owner(HostRequest::BrowserAuthOpen { request_id: Some("login-3".to_owned()) });
    assert_eq!(host.state.take_owner_log(), ["show login-3 https://other.example.test/login", "window None"]);
    // Without a name it is whatever is in front.
    host.open();
    assert_eq!(host.state.take_owner_log(), ["show login-3 https://other.example.test/login", "window None"]);
    assert_eq!(
        host.refused(HostRequest::BrowserAuthOpen { request_id: Some("login-2".to_owned()) }),
        "login-request-cancelled"
    );
}

#[test]
fn a_request_dismissed_while_the_browser_starts_opens_no_page() {
    let host = MockHost::new();
    let (w1, ..) = team();
    let (gate, starting, open) = Gate::new();
    *host.state.start_hook.lock().unwrap() = Some(gate.hook(BrowserLaunchMode::Standing));
    let action = BrowserAction::RequestLogin { url: LOGIN.to_owned(), reason: "Billing".to_owned() };
    let request = host.in_background(&w1, action);
    starting.recv_timeout(SOON).unwrap();
    host.owner(HostRequest::BrowserLoginDismiss { request_id: "login-1".to_owned() });
    open.send(()).unwrap();
    assert!(request.join().unwrap().unwrap().ok);
    host.wait_for(BrowserAuthState::Ready);
    wait_until("the end of the desktop pause", || host.svc.desktop_allowed());
    assert!(!host.state.take_owner_log().iter().any(|line| line.starts_with("show")));
}

#[test]
fn a_browser_that_does_not_start_leaves_its_reason_on_the_card_until_it_does() {
    let host = MockHost::new();
    let (w1, ..) = team();
    host.state.fail_next_start.store(true, Ordering::SeqCst);
    let asked = host.ask_for_login(&w1, LOGIN);
    assert!(asked.ok && asked.observation.contains("opening the CF4 browser on this host failed"), "{asked:?}");
    let error = |host: &MockHost| host.status().pending_login_requests[0].open_error.clone();
    assert!(error(&host).unwrap().contains("simulated start failure"));

    host.state.fail_next_start.store(true, Ordering::SeqCst);
    let show = HostRequest::BrowserAuthOpen { request_id: Some("login-1".to_owned()) };
    assert_eq!(host.refused(show.clone()), "browser-unavailable");
    host.owner(show);
    wait_until("the page", || host.state.take_owner_log() == [format!("show login-1 {LOGIN}")]);
    assert_eq!(error(&host), None);
}

#[test]
fn a_browser_that_waits_for_its_owner_says_no_more_why_it_did_not_start_before() {
    for step in [OwnerStep::Setup, OwnerStep::Allow] {
        let host = MockHost::new();
        host.state.fail_next_start.store(true, Ordering::SeqCst);
        host.ask_for_login(&team().0, LOGIN);
        assert!(host.status().pending_login_requests[0].open_error.is_some());
        *host.state.owner_step.lock().unwrap() = Some(step);
        let opened = host.owner(HostRequest::BrowserAuthOpen { request_id: Some("login-1".to_owned()) });
        assert_eq!(opened.pending_login_requests[0].open_error, None, "{step:?}");
    }
}

/// A task or project that ends takes its requests along while it holds the board's turn.
#[test]
fn a_request_ends_with_its_task_at_once_and_its_page_is_let_go_later() {
    let host = MockHost::with_sign_in_page();
    let (Caller::Member(w1), ..) = team() else { unreachable!() };
    let busy = host.svc.core.auth_transition();
    std::thread::scope(|threads| {
        let (ended, end) = std::sync::mpsc::channel();
        let svc = &host.svc;
        threads.spawn(move || {
            svc.remove_login_requesters_for_task(w1.project_id, w1.scope.unwrap());
            ended.send(()).unwrap();
        });
        let in_time = end.recv_timeout(SOON);
        let status = host.status();
        drop(busy);
        in_time.expect("it waits for the browser");
        assert!(status.pending_login_requests.is_empty());
    });
    wait_until("the page let go", || host.state.take_owner_log() == ["release login-1"]);
    wait_until("the end of the desktop pause", || host.svc.desktop_allowed());
}

#[test]
fn done_waits_until_agents_can_use_the_browser() {
    let host = MockHost::asking(OwnerStep::Setup);
    host.ask_for_login(&team().0, LOGIN);
    let done = HostRequest::BrowserLoginDone { request_id: "login-1".to_owned() };
    assert_eq!(host.refused(done.clone()), "browser-not-connected");
    assert_eq!(host.status().pending_login_requests.len(), 1);
    host.report(StandingEvent::Connected, BrowserAuthState::Ready);
    assert!(host.owner(done).pending_login_requests.is_empty());
}

#[test]
fn a_press_shows_the_window_once_and_keeps_nobody_waiting_meanwhile() {
    let lost = MockHost::connected();
    lost.report(StandingEvent::Disconnected, BrowserAuthState::Disconnected);
    *lost.state.owner_step.lock().unwrap() = Some(OwnerStep::Allow);
    for (host, expected) in [
        (MockHost::asking(OwnerStep::Setup), vec!["window Some(Setup)"]),
        (MockHost::asking(OwnerStep::Allow), vec!["window None"]),
        (MockHost::connected(), vec!["show owner -", "window None"]),
        (lost, vec!["window Some(Blank)", "connect"]),
    ] {
        host.state.take_owner_log();
        host.open();
        assert_eq!(host.state.take_owner_log(), expected);
    }

    let host = MockHost::connected();
    let (gate, showing, open) = Gate::new();
    *host.state.window_hook.lock().unwrap() = Some(gate.hook(BrowserLaunchMode::Standing));
    let (svc, env) = (Arc::clone(&host.svc), host.env.clone());
    let press = std::thread::spawn(move || {
        svc.handle_host_request(HostRequest::BrowserAuthOpen { request_id: None }, &test_identity("macos"), &env, None)
    });
    showing.recv_timeout(SOON).unwrap();
    assert!(host.act(&team().0, BrowserAction::Inspect).unwrap().ok);
    host.owner(HostRequest::BrowserAuthStop);
    assert!(!press.is_finished());
    open.send(()).unwrap();
    assert!(matches!(press.join().unwrap(), HostResponse::BrowserAuth { .. }));
}

#[test]
fn stop_clear_and_the_end_of_the_host_leave_no_browser_and_nobody_who_watches_one() {
    let states: [fn() -> MockHost; 4] = [
        || MockHost::asking(OwnerStep::Setup),
        || MockHost::asking(OwnerStep::Allow),
        MockHost::connected,
        || {
            let host = MockHost::connected();
            host.report(StandingEvent::Disconnected, BrowserAuthState::Disconnected);
            host
        },
    ];
    for in_state in states {
        for request in [HostRequest::BrowserAuthStop, HostRequest::BrowserAuthClear] {
            let host = in_state();
            host.owner(request);
            // The test and the engine. Each browser, which its thread holds too, counts as one more.
            wait_until("the end of the thread", || Arc::strong_count(&host.state) == 2);
            assert_eq!(host.state.closes.load(Ordering::SeqCst), 1);
        }
        let MockHost { svc, state, home: _home, .. } = in_state();
        drop(svc);
        wait_until("the end of the thread", || Arc::strong_count(&state) == 1);
        assert_eq!(state.closes.load(Ordering::SeqCst), 1);
    }
}

/// With a program that plays Google Chrome, and the real adapter on a stub of Playwright.
#[cfg(unix)]
mod with_chrome {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;

    use super::super::super::discovery::bind_profile_to_google_chrome;
    use super::super::super::playwright::PlaywrightEngineConfig;
    use super::super::super::process::OWNED_PROCESSES_FILE;
    use super::*;

    /// Notes how it was started. The first one stays, and a later one hands its page over to it. Tells
    /// where it listens as the file `answers` says: with its process number (`PID` in there, or nothing
    /// at all), or with what is in there.
    const CHROME: &str = r#"#!/bin/sh
here=$(dirname "$0")
for argument in "$@"; do
  case "$argument" in --user-data-dir=*) profile=${argument#--user-data-dir=} ;; esac
done
if mkdir "$here/running" 2>/dev/null; then
  trap 'rmdir "$here/running"; exit 0' TERM
  echo "$*" >> "$here/starts"
else
  echo "$*" >> "$here/starts"
  [ -e "$here/second-stays" ] && echo $$ > "$here/second" && exec sleep 60
  exit 0
fi
if [ -e "$here/answers" ]; then
  who=$(sed "s/PID/$$/" "$here/answers")
  cp "$profile/DevToolsActivePort" "$here/port-before"
  printf '40123\n/devtools/browser/%s' "${who:-$$}" > "$profile/new" && mv "$profile/new" "$profile/DevToolsActivePort"
fi
while :; do sleep 0.05; done
"#;
    const SWITCHED_ON: &str = r#"{"devtools":{"remote_debugging":{"user-enabled":true}}}"#;

    struct ChromeHost {
        svc: Arc<BrowserService>,
        env: Env,
        home: tempfile::TempDir,
    }

    impl ChromeHost {
        /// Nothing on a machine without Node, which has no adapter to connect with.
        fn new(answers: Option<&str>) -> Option<Self> {
            let Some(node) = crate::found::program(&Env::from_process(), "node") else {
                eprintln!("node is not installed: the test with a played Chrome is skipped");
                return None;
            };
            let home = tempfile::tempdir().unwrap();
            let chrome = home.path().join("chrome");
            std::fs::write(&chrome, CHROME).unwrap();
            std::fs::set_permissions(&chrome, std::fs::Permissions::from_mode(0o755)).unwrap();
            let playwright = home.path().join("stub_playwright.mjs");
            std::fs::write(&playwright, include_str!("stub_playwright.mjs")).unwrap();
            if let Some(answers) = answers {
                std::fs::write(home.path().join("answers"), answers).unwrap();
            }
            let path = |name: &str| home.path().join(name).to_string_lossy().into_owned();
            let env = Env::from_pairs([
                ("HOME", path("").as_str()),
                ("PATH", "/usr/bin:/bin"),
                ("TERM_PROGRAM", "iTerm.app"),
                (crate::desktop::session_lock::DESKTOP_LOCK_PATH_ENV, path("desktop.lock").as_str()),
            ]);
            let root = home.path().join("browser");
            let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
                env_override: Some(env.clone()),
                browser_root_override: Some(root.clone()),
                node_override: Some(node),
                playwright_module_override: Some(playwright),
                vendor_browser_override: Some(chrome),
                trust_vendor_override_for_tests: true,
                ..PlaywrightEngineConfig::default()
            });
            let svc = BrowserService::with_engine(Arc::new(engine))
                .with_env(env.clone())
                .with_browser_root(root)
                .with_host_os("macos");
            Some(Self { svc: Arc::new(svc), env, home })
        }

        /// One whose owner turned the switch on in an earlier run.
        fn set_up(answers: Option<&str>) -> Option<Self> {
            let host = Self::new(answers)?;
            let profile = host.profile();
            std::fs::create_dir_all(&profile).unwrap();
            bind_profile_to_google_chrome(&host.home.path().join("browser"), &profile).unwrap();
            std::fs::write(profile.join("Local State"), SWITCHED_ON).unwrap();
            Some(host)
        }

        fn profile(&self) -> PathBuf {
            self.home.path().join("browser").join("host-profile")
        }

        fn request(&self, request: HostRequest) -> HostResponse {
            self.svc.handle_host_request(request, &test_identity("macos"), &self.env, None)
        }

        fn open(&self) {
            let opened = self.request(HostRequest::BrowserAuthOpen { request_id: None });
            assert!(matches!(opened, HostResponse::BrowserAuth { .. }), "{opened:?}");
        }

        fn wait_for(&self, state: BrowserAuthState) {
            wait_until(&format!("{state:?}"), || self.svc.current_auth_status().state == state);
        }

        fn lines_of(&self, file: &str) -> Vec<String> {
            let text = std::fs::read_to_string(self.home.path().join(file)).unwrap_or_default();
            text.lines().map(str::to_owned).collect()
        }

        fn wait_lines(&self, file: &str, at_least: usize) -> Vec<String> {
            wait_until(&format!("{at_least} line(s) in {file}"), || self.lines_of(file).len() >= at_least);
            self.lines_of(file)
        }

        fn port_file(&self) -> String {
            std::fs::read_to_string(self.profile().join("DevToolsActivePort")).unwrap()
        }

        /// The addresses that the adapter connected to.
        fn connections(&self) -> Vec<String> {
            let connects = self.lines_of("stub.log").into_iter();
            connects.filter_map(|line| Some(line.strip_prefix("connect ")?.to_owned())).collect()
        }
    }

    fn is_running(pid: u32) -> bool {
        cf_process::identity::of(pid).is_some()
    }

    #[test]
    fn chrome_starts_like_a_persons_own_and_its_port_is_kept_from_other_programs() {
        let Some(host) = ChromeHost::set_up(Some("")) else { return };
        let (w1, w2, _) = team();
        // Two agents at once: one Chrome, one question.
        std::thread::scope(|threads| {
            for who in [&w1, &w2] {
                let svc = &host.svc;
                threads.spawn(move || assert!(act(svc, who, BrowserAction::Inspect).unwrap().ok));
            }
        });
        let pid = host.svc.browser_pid().unwrap();
        let options = r#"{"noDefaults":true,"isLocal":true,"timeout":0,"maxPageAttachTime":10000}"#;
        assert_eq!(host.connections(), [format!("ws://127.0.0.1:40123/devtools/browser/{pid} {options}")]);
        let profile = host.profile();
        let own_arguments =
            format!("--user-data-dir={} --no-first-run --no-default-browser-check --disable-sync", profile.display());
        assert_eq!(host.lines_of("starts"), [own_arguments.as_str()], "no debugging switch, and no setup page");
        assert_eq!(host.lines_of("port-before"), ["0"]);
        assert_eq!(host.port_file(), "0");

        // The owner turns the switch off and on: Chrome has another port, which nobody else gets to see.
        let write_port = |port: u16| {
            let written = format!("{port}\n/devtools/browser/{pid}");
            std::fs::write(profile.join("DevToolsActivePort"), written).unwrap();
            wait_until("the port taken", || host.port_file() == "0");
        };
        write_port(40124);
        assert_eq!(host.svc.current_auth_status().state, BrowserAuthState::Ready);
        act(
            &host.svc,
            &w1,
            BrowserAction::Open { url: "https://a.test/dies-soon".to_owned(), viewport: None, color_scheme: None },
        )
        .unwrap();
        host.wait_for(BrowserAuthState::Disconnected);
        write_port(40125);
        assert_eq!(host.svc.current_auth_status().state, BrowserAuthState::Disconnected);
        assert_eq!(host.connections().len(), 1, "only the owner lets CF4 connect again");
        host.open();
        host.wait_for(BrowserAuthState::Ready);
        assert_eq!(host.connections()[1..], [format!("ws://127.0.0.1:40125/devtools/browser/{pid} {options}")]);
        assert_eq!(host.port_file(), "0");
        assert_eq!(host.lines_of("starts")[1..], [format!("{own_arguments} about:blank")], "one window for one press");
        assert_eq!(std::fs::read_to_string(profile.join("Local State")).unwrap(), SWITCHED_ON);
    }

    #[test]
    fn without_the_switch_or_its_port_the_owner_is_shown_the_setup() {
        let Some(host) = ChromeHost::new(None) else { return };
        host.open();
        host.wait_for(BrowserAuthState::AwaitingSetup);
        let start = host.wait_lines("starts", 1).remove(0);
        let page = host.home.path().join("browser").join("setup.html");
        assert!(start.ends_with(&format!("--install-autogenerated-theme=55,48,163 {}", page.display())), "{start}");
        assert!(page.is_file() && !start.contains("remote-debugging"));
        assert!(!host.profile().join("Local State").exists(), "the switch is the owner's");

        // The owner turns it on, and Chrome writes its port.
        let pid = host.svc.browser_pid().unwrap();
        std::fs::write(host.profile().join("DevToolsActivePort"), format!("40123\n/devtools/browser/{pid}")).unwrap();
        host.wait_for(BrowserAuthState::Ready);

        let Some(host) = ChromeHost::set_up(None) else { return };
        host.open();
        assert_eq!(host.svc.current_auth_status().state, BrowserAuthState::Starting);
        host.wait_for(BrowserAuthState::AwaitingSetup);
        assert!(!host.wait_lines("starts", 1)[0].contains("setup.html"));
    }

    #[test]
    fn a_chrome_that_is_there_waits_for_its_owner_and_one_that_is_not_leads_to_the_setup() {
        for (answers, state) in [
            ("refuses", BrowserAuthState::Disconnected),
            ("PID-hangs-up", BrowserAuthState::Disconnected),
            ("PID-breaks-off", BrowserAuthState::Disconnected),
            ("is-gone", BrowserAuthState::AwaitingSetup),
            ("listens-nowhere", BrowserAuthState::AwaitingSetup),
            ("1-is-another-program", BrowserAuthState::AwaitingSetup),
        ] {
            let Some(host) = ChromeHost::set_up(Some(answers)) else { return };
            host.open();
            host.wait_for(state);
            assert_eq!(host.connections().len(), 1, "{answers}: asked once");
        }
    }

    /// Chrome writes its port once per start. A port forgotten too early leaves its owner in a setup
    /// that they have done already.
    #[test]
    fn after_an_interrupted_question_connect_asks_the_same_chrome_again() {
        for answers in ["PID-hangs-up-at-first", "PID-breaks-off-at-first"] {
            let Some(host) = ChromeHost::set_up(Some(answers)) else { return };
            host.open();
            host.wait_for(BrowserAuthState::Disconnected);
            assert_eq!(host.port_file(), "0");
            host.open();
            host.wait_for(BrowserAuthState::Ready);
            let connections = host.connections();
            assert_eq!((connections.len(), &connections[0]), (2, &connections[1]), "{answers}");
        }
    }

    /// The owner turns the switch off, and on again later.
    #[test]
    fn a_port_that_is_gone_is_not_tried_again() {
        let Some(host) = ChromeHost::set_up(Some("listens-nowhere")) else { return };
        host.open();
        host.wait_for(BrowserAuthState::AwaitingSetup);
        host.open();
        assert_eq!(host.connections().len(), 1);
        let pid = host.svc.browser_pid().unwrap();
        std::fs::write(host.profile().join("DevToolsActivePort"), format!("40124\n/devtools/browser/{pid}")).unwrap();
        host.wait_for(BrowserAuthState::Ready);
        assert!(host.connections()[1].starts_with(&format!("ws://127.0.0.1:40124/devtools/browser/{pid} ")));
    }

    #[test]
    fn no_chrome_starts_for_a_browser_that_was_stopped() {
        let Some(host) = ChromeHost::set_up(Some("")) else { return };
        host.open();
        host.wait_for(BrowserAuthState::Ready);
        let session = host.svc.core.auth.session().unwrap();
        session.show_window(Some(WindowPage::Blank));
        assert_eq!(host.lines_of("starts").len(), 2);
        host.request(HostRequest::BrowserAuthStop);
        session.show_window(Some(WindowPage::Blank));
        assert_eq!(host.lines_of("starts").len(), 2);
    }

    #[test]
    fn a_second_chrome_that_stays_is_ended() {
        let Some(host) = ChromeHost::new(None) else { return };
        host.open();
        host.wait_for(BrowserAuthState::AwaitingSetup);
        host.wait_lines("starts", 1);
        std::fs::write(host.home.path().join("second-stays"), "").unwrap();
        let first = host.svc.browser_pid();
        host.open();
        let second = host.wait_lines("second", 1).remove(0).parse().unwrap();
        assert!(!is_running(second));
        assert_eq!(host.svc.browser_pid(), first);
        assert_eq!(host.svc.current_auth_status().state, BrowserAuthState::AwaitingSetup);
    }

    #[test]
    fn stop_ends_chrome_and_the_adapter_in_every_state_and_keeps_the_profile() {
        for (answers, state) in [
            (None, BrowserAuthState::AwaitingSetup),
            (Some("asks"), BrowserAuthState::AwaitingAllow),
            (Some("refuses"), BrowserAuthState::Disconnected),
            (Some(""), BrowserAuthState::Ready),
        ] {
            let Some(host) = ChromeHost::set_up(answers) else { return };
            host.open();
            host.wait_for(state);
            host.wait_lines("starts", 1);
            let pid = host.svc.browser_pid().unwrap();
            let started = Instant::now();
            let stopped = host.request(HostRequest::BrowserAuthStop);
            assert!(matches!(stopped, HostResponse::BrowserAuth { .. }), "{state:?}: {stopped:?}");
            assert!(started.elapsed() < SOON, "{state:?}: {:?}", started.elapsed());
            assert!(!is_running(pid), "{state:?}");
            assert!(!host.home.path().join("running").exists(), "{state:?}: Chrome was asked to quit, not killed");
            let owned = std::fs::read(host.home.path().join("browser").join(OWNED_PROCESSES_FILE)).unwrap();
            let owned: serde_json::Value = serde_json::from_slice(&owned).unwrap();
            assert_eq!(owned["records"], serde_json::json!([]), "{state:?}");
            assert_eq!(std::fs::read_to_string(host.profile().join("Local State")).unwrap(), SWITCHED_ON);
        }
    }
}
