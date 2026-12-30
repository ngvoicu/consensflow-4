//! Several runs on the one signed-in browser: each keeps to its own tabs, nobody waits for anybody
//! else's page, and only one browser ever runs on the host profile.

use super::*;

/// The tab `who` is on, which must be the only one it can see.
fn tab(host: &MockHost, who: &Caller) -> String {
    only_tab(host.act(who, BrowserAction::Inspect))
}

fn only_tab(outcome: Outcome) -> String {
    let result = outcome.unwrap();
    let tab = result.tab_ref.unwrap();
    assert_eq!(result.open_tabs, std::slice::from_ref(&tab), "a run sees only its own tabs");
    tab
}

fn closed_tabs(host: &MockHost) -> Vec<String> {
    host.state.closed_tabs.lock().unwrap().clone()
}

/// How often the browser was started and closed.
fn starts_and_closes(host: &MockHost) -> (usize, usize) {
    (host.state.browser_starts(), host.state.closes.load(Ordering::SeqCst))
}

#[test]
fn runs_of_every_project_share_one_browser_and_each_sees_only_its_own_tabs() {
    let host = MockHost::connected();
    let (w1, w2, w3) = team();
    let tabs = [&w1, &w2, &w3].map(|who| tab(&host, who));
    assert_eq!(tabs, ["tab-1", "tab-2", "tab-3"]);
    assert_eq!([&w3, &w2, &w1].map(|who| tab(&host, who)), ["tab-3", "tab-2", "tab-1"], "each keeps its tab");

    // Leaving closes that run's tabs only, and a run that comes back starts with none of them.
    host.act(&w2, BrowserAction::CloseSession).unwrap();
    assert_eq!(closed_tabs(&host), ["tab-2"]);
    assert_eq!(tab(&host, &w2), "tab-4");
    assert!(host.act(&test_worker(40, 1, "never-there", Some(400)), BrowserAction::CloseSession).unwrap().ok);

    // Stopping a member, and removing a project, do the same.
    assert_eq!(host.svc.stop_member_sessions(10, Some(100)), 1);
    host.svc.invalidate_project_incarnation(2);
    assert_eq!(closed_tabs(&host), ["tab-2", "tab-1", "tab-3"]);
    assert_eq!(tab(&host, &w2), "tab-4");

    // The browser is its owner's: it stays when the last run leaves.
    host.act(&w2, BrowserAction::CloseSession).unwrap();
    assert_eq!(host.status().state, BrowserAuthState::Ready);
    assert_eq!(tab(&host, &w1), "tab-5");
    assert_eq!(starts_and_closes(&host), (1, 0));
}

#[test]
fn runs_that_arrive_while_the_browser_starts_wait_for_it() {
    let host = MockHost::new();
    let (w1, w2, w3) = team();
    let (gate, starting, open) = Gate::new();
    *host.state.start_hook.lock().unwrap() = Some(gate.hook(BrowserLaunchMode::Standing));
    let first = host.in_background(&w1, BrowserAction::Inspect);
    starting.recv_timeout(SOON).unwrap();
    let second = host.in_background(&w2, BrowserAction::Inspect);
    let third = host.in_background(&w3, BrowserAction::Inspect);
    std::thread::sleep(Duration::from_millis(150));
    assert!(!second.is_finished() && !third.is_finished());

    // One that is stopped while it waits leaves at once, before the browser is up.
    let _ = host.svc.stop_member_sessions(30, Some(300));
    assert!(third.join().unwrap().is_err());

    open.send(()).unwrap();
    let tabs = [first, second].map(|run| only_tab(run.join().unwrap()));
    assert_ne!(tabs[0], tabs[1]);
    assert_eq!(starts_and_closes(&host), (1, 0));
}

#[test]
fn a_waiting_run_starts_the_browser_itself_when_the_first_one_fails_to() {
    let host = MockHost::new();
    let (w1, w2, _) = team();
    let (gate, starting, open) = Gate::new();
    *host.state.start_hook.lock().unwrap() = Some(gate.hook(BrowserLaunchMode::Standing));
    host.state.fail_next_start.store(true, Ordering::SeqCst);
    let first = host.in_background(&w1, BrowserAction::Inspect);
    starting.recv_timeout(SOON).unwrap();
    let second = host.in_background(&w2, BrowserAction::Inspect);
    open.send(()).unwrap();
    assert!(first.join().unwrap().is_err());
    assert!(second.join().unwrap().unwrap().ok);
}

#[test]
fn a_run_that_arrives_while_the_owner_stops_the_browser_starts_nothing() {
    let host = MockHost::connected();
    let (w1, _, w3) = team();
    tab(&host, &w1);
    let (gate, closing, open) = Gate::new();
    *host.state.close_hook.lock().unwrap() = Some(gate.hook(BrowserLaunchMode::Standing));
    let (svc, env) = (Arc::clone(&host.svc), host.env.clone());
    let stop = std::thread::spawn(move || {
        svc.handle_host_request(HostRequest::BrowserAuthStop, &test_identity("macos"), &env, None)
    });
    closing.recv_timeout(SOON).unwrap();
    assert!(host.act(&w3, BrowserAction::Inspect).unwrap_err().contains("waits for its owner"));
    open.send(()).unwrap();
    assert!(matches!(stop.join().unwrap(), HostResponse::BrowserAuth { .. }));
    assert!(host.act(&w1, BrowserAction::Inspect).unwrap_err().contains("waits for its owner"));
    assert_eq!(starts_and_closes(&host), (1, 1));
}

#[test]
fn a_slow_page_holds_up_only_its_own_run_and_its_late_reply_is_dropped_after_a_stop() {
    let host = MockHost::connected();
    let (w1, w2, _) = team();
    assert_eq!([&w1, &w2].map(|who| tab(&host, who)), ["tab-1", "tab-2"]);
    let (gate, acting, open) = Gate::new();
    *host.state.shared_action_hook.lock().unwrap() = Some(Arc::new(move |tab: &str| {
        if tab == "tab-1" {
            gate.pass();
        }
    }));
    let slow = host.in_background(&w1, BrowserAction::Inspect);
    acting.recv_timeout(SOON).unwrap();
    assert_eq!(tab(&host, &w2), "tab-2");

    assert_eq!(host.svc.stop_member_sessions(10, Some(100)), 1);
    open.send(()).unwrap();
    assert!(slow.join().unwrap().unwrap_err().contains("stopped while command was in flight"));
    assert_eq!(tab(&host, &w2), "tab-2");
}

#[test]
fn when_the_owner_quits_the_browser_every_run_starts_over_in_a_new_one() {
    let host = MockHost::connected();
    let (w1, w2, _) = team();
    assert_eq!([&w1, &w2].map(|who| tab(&host, who)), ["tab-1", "tab-2"]);
    host.state.report(StandingEvent::Ended);
    host.wait_for(BrowserAuthState::Idle);
    assert_eq!([&w2, &w1].map(|who| tab(&host, who)), ["tab-1", "tab-2"]);
    assert_eq!(host.state.browser_starts(), 2);
}

#[test]
fn a_site_that_wants_a_sign_in_fails_only_that_action() {
    let host = MockHost::connected();
    let (w1, w2, w3) = team();
    assert_eq!([&w1, &w2].map(|who| tab(&host, who)), ["tab-1", "tab-2"]);
    host.state.sign_in_needed_next.store(true, Ordering::SeqCst);
    let refused = host.act(&w1, BrowserAction::Inspect).unwrap();
    assert_eq!(refused.failure.unwrap().failing_step, "sign_in_required");
    assert_eq!(refused.observation, SIGN_IN_REQUIRED, "nothing in it is taken for a secret");

    assert_eq!(host.status().state, BrowserAuthState::Ready);
    assert_eq!([&w1, &w2, &w3].map(|who| tab(&host, who)), ["tab-1", "tab-2", "tab-3"], "all go on, in any project");
    assert_eq!(starts_and_closes(&host), (1, 0));
}

#[test]
fn a_tab_that_fails_to_close_does_not_keep_the_others_open() {
    let host = MockHost::connected();
    let (w1, w2, w3) = team();
    assert_eq!([&w1, &w2, &w3].map(|who| tab(&host, who)), ["tab-1", "tab-2", "tab-3"]);
    host.state.fail_next_tab_close.store(true, Ordering::SeqCst);
    host.svc.invalidate_project_incarnation(1);
    let mut asked = closed_tabs(&host);
    asked.sort();
    assert_eq!(asked, ["tab-1", "tab-2"]);
    assert_eq!(tab(&host, &w3), "tab-3");
}

#[test]
fn asking_for_a_sign_in_and_the_owners_window_interrupt_nobody() {
    let host = MockHost::connected();
    let (w1, w2, _) = team();
    assert_eq!([&w1, &w2].map(|who| tab(&host, who)), ["tab-1", "tab-2"]);
    assert!(host.ask_for_login(&w2, "https://app.example.test/login").ok);
    host.owner(HostRequest::BrowserAuthOpen { request_id: None });
    assert_eq!([&w1, &w2].map(|who| tab(&host, who)), ["tab-1", "tab-2"]);
    assert_eq!((closed_tabs(&host).len(), starts_and_closes(&host)), (0, (1, 0)));
}

#[cfg(unix)]
#[test]
fn clearing_drops_the_sign_in_even_when_the_downloads_must_stay() {
    let host = MockHost::connected();
    let root = host.home.path().join("browser");
    let own = host.home.path().join("own-files");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join("photo.jpg"), b"x").unwrap();
    std::os::unix::fs::symlink(&own, root.join("downloads")).unwrap();

    assert_eq!(host.refused(HostRequest::BrowserAuthClear), "browser-downloads-kept");
    assert_eq!(host.status().state, BrowserAuthState::Idle);
    assert!(own.join("photo.jpg").is_file() && !root.join("host-profile").exists());
}
