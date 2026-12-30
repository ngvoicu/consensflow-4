//! The embedded browser adapter, run by Node against `stub_playwright.mjs`: a browser whose pages
//! are made to do, by their address, what real ones only do now and then.

use std::os::unix::fs::PermissionsExt as _;
use std::time::Instant;

use super::super::playwright::PlaywrightEngineConfig;
use super::*;
use cf_proto::BrowserScrollDirection;

const STUB: &str = include_str!("stub_playwright.mjs");
/// Sets up a profile and exits, cleanly also when it is told to stop before that.
const FAKE_BROWSER: &str = r#"#!/bin/sh
trap 'exit 0' TERM
for a in "$@"; do
  case "$a" in
    --user-data-dir=*) d="${a#--user-data-dir=}"; mkdir -p "$d"; printf '{"os_crypt":{"encrypted_key":"mock"}}' > "$d/new"; mv "$d/new" "$d/Local State" ;;
  esac
done
"#;

struct Stub {
    engine: PlaywrightLibraryEngine,
    env: Env,
    home: tempfile::TempDir,
}

impl Stub {
    /// Nothing on a machine without Node, which has no adapter to test.
    fn new() -> Option<Self> {
        let Some(node) = crate::found::program(&Env::from_process(), "node") else {
            eprintln!("node is not installed: the embedded adapter test is skipped");
            return None;
        };
        let home = tempfile::tempdir().unwrap();
        let playwright = home.path().join("stub_playwright.mjs");
        std::fs::write(&playwright, STUB).unwrap();
        let browser = home.path().join("fake-browser");
        std::fs::write(&browser, FAKE_BROWSER).unwrap();
        std::fs::set_permissions(&browser, std::fs::Permissions::from_mode(0o755)).unwrap();
        let env = Env::from_pairs([
            ("HOME", home.path().to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
            ("TERM_PROGRAM", "iTerm.app"),
        ]);
        let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(home.path().join("browser")),
            node_override: Some(node),
            executable_override: Some(browser),
            playwright_module_override: Some(playwright),
            disable_vendor_discovery: true,
            skip_revision_check_for_tests: true,
            ..PlaywrightEngineConfig::default()
        });
        Some(Self { engine, env, home })
    }

    fn start(&self, mode: BrowserLaunchMode) -> Box<dyn OwnedBrowserSession> {
        let profile_dir = (mode == BrowserLaunchMode::ControlledPersistent).then(|| {
            let dir = self.home.path().join("browser").join("host-profile");
            std::fs::create_dir_all(&dir).unwrap();
            dir
        });
        self.engine
            .start(BrowserLaunchRequest { mode, session_key: "stub".to_owned(), profile_dir, url: None })
            .unwrap()
    }

    /// What the pages did, in order.
    fn log(&self) -> Vec<String> {
        let log = std::fs::read_to_string(self.home.path().join("stub.log")).unwrap_or_default();
        log.lines().map(str::to_owned).collect()
    }
}

fn open(url: &str) -> BrowserAction {
    BrowserAction::Open { url: url.to_owned(), viewport: None, color_scheme: None }
}

fn press(key: &str) -> BrowserAction {
    BrowserAction::Press { key: key.to_owned(), element_ref: None }
}

/// The one link that every stub page has, as the last result names it.
fn link_in(result: &BrowserActionResult) -> String {
    let at = result.observation.find("el-").unwrap_or_else(|| panic!("{}", result.observation));
    result.observation[at..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect()
}

fn eventually<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(Instant::now() < deadline, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn act(session: &dyn OwnedBrowserSession, scope: u64, action: BrowserAction) -> BrowserActionResult {
    let result = session.perform_in_scope(scope, &action).unwrap();
    assert!(result.ok, "{action:?}: {result:?}");
    result
}

#[test]
fn diagnostic_init_loads_playwright_but_only_the_lighthouse_check_launches_a_browser() {
    let Some(stub) = Stub::new() else { return };
    std::fs::write(
        stub.home.path().join("stub_playwright.mjs"),
        r#"import fs from "node:fs";
const log = (event) => fs.appendFileSync(new URL("./stub.log", import.meta.url), event + "\n");
log("loaded");
export const chromium = {
  async launch() {
    log("launched");
    return { async close() { log("closed"); } };
  }
};"#,
    )
    .unwrap();
    let lighthouse = stub.home.path().join("browser/lighthouse/node_modules/lighthouse");
    std::fs::create_dir_all(lighthouse.join("core")).unwrap();
    std::fs::write(stub.home.path().join("browser/lighthouse/.cf4-lighthouse-complete"), "12.8.2").unwrap();
    std::fs::write(lighthouse.join("package.json"), r#"{"type":"module","version":"12.8.2"}"#).unwrap();
    std::fs::write(
        lighthouse.join("core/index.js"),
        "export default async () => ({ categories: { performance: { score: 0.92 } } });",
    )
    .unwrap();

    let session = stub
        .engine
        .start(BrowserLaunchRequest {
            mode: BrowserLaunchMode::Disposable,
            session_key: "diag-test".to_owned(),
            profile_dir: None,
            url: None,
        })
        .unwrap();
    assert_eq!(stub.log(), ["loaded"]);
    let result =
        session.diagnose(BrowserDiagnosticKind::LighthousePerformanceSeo, Some("https://example.test/")).unwrap();
    assert_eq!(result.performance_score, Some(92));
    assert_eq!(stub.log(), ["loaded", "launched", "closed"]);
    assert_eq!(session.close(5_000).unwrap(), BrowserShutdownState::Closed);
    assert_eq!(stub.log(), ["loaded", "launched", "closed"]);
}

#[test]
fn when_chromium_dies_every_run_on_it_gets_a_new_one() {
    let Some(stub) = Stub::new() else { return };
    let (env, home) = (stub.env, stub.home);
    let svc = BrowserService::with_engine(Arc::new(stub.engine))
        .with_env(env.clone())
        .with_browser_root(home.path().join("browser"));
    let owner = |request| svc.handle_host_request(request, &test_identity("macos"), &env, None);
    owner(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false });
    eventually("the owner's sign-in window closed", || {
        home.path().join("browser").join("host-profile").join("Local State").exists().then_some(())
    });
    let resumed = owner(HostRequest::BrowserAuthResume);
    assert!(
        matches!(&resumed, HostResponse::BrowserAuth { session } if session.state == BrowserAuthState::Authenticated),
        "{resumed:?}"
    );

    let (w1, w2) = (test_worker(10, 1, "w1", Some(100)), test_worker(20, 1, "w2", Some(200)));
    let run = |who: &Caller, action| {
        let call = BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action };
        match svc.handle_board_call(who, &test_project(1, "one"), call) {
            Ok(BoardReply::BrowserAction { result }) => Ok(result),
            Ok(other) => panic!("{other:?}"),
            Err(why) => Err(why.to_string()),
        }
    };
    assert_eq!(run(&w1, BrowserAction::Inspect).unwrap().open_tabs, ["tab-1"]);
    assert_eq!(run(&w2, open("https://a.test/browser-dies-soon")).unwrap().open_tabs, ["tab-2"]);

    let why = eventually("the browser's end was noticed", || run(&w1, BrowserAction::Inspect).err());
    assert!(why.contains("exited unexpectedly"), "{why}");
    for (who, tab) in [(&w2, "tab-1"), (&w1, "tab-2")] {
        let back = run(who, open("https://a.test/")).unwrap();
        assert!(back.ok, "{back:?}");
        assert_eq!(back.open_tabs, [tab]);
    }
}

#[test]
fn a_tab_opened_by_a_key_belongs_to_the_run_that_pressed_it() {
    let Some(stub) = Stub::new() else { return };
    let session = stub.start(BrowserLaunchMode::ControlledPersistent);
    let session = session.as_ref();
    let tabs_of = |scope| act(session, scope, BrowserAction::Inspect).open_tabs;
    let two_tabs = |scope| eventually("the new tab arrived", || Some(tabs_of(scope)).filter(|tabs| tabs.len() == 2));

    act(session, 1, open("https://a.test/no-new-tab"));
    act(session, 2, open("https://b.test/links"));
    act(session, 2, press("Meta+Enter"));
    let tabs = two_tabs(2);
    assert_eq!(tabs_of(1).len(), 1);

    // What the site answered came before the tab did, and is known all the same.
    let refused = act(session, 2, BrowserAction::SelectTab { tab_ref: tabs[1].clone() });
    assert!(refused.observation.contains("HTTP 403"), "{}", refused.observation);

    // Both have pressed such a key now. The page the tab came from tells them apart.
    act(session, 1, press("Shift+Enter"));
    act(session, 3, open("https://c.test/links"));
    act(session, 3, press("Shift+Enter"));
    two_tabs(3);
    assert_eq!((tabs_of(1).len(), tabs_of(2).len()), (1, 2));

    // Leaving closes these tabs too, also one that arrives after its run has left.
    act(session, 3, press("Meta+Enter"));
    session.close_scope(3, 5_000).unwrap();
    eventually("the late tab closed", || {
        (stub.log().iter().filter(|line| *line == "closed https://c.test/links/new").count() == 2).then_some(())
    });
    assert_eq!((tabs_of(1).len(), tabs_of(2).len()), (1, 2));
    let _ = session.close(5_000);
}

#[test]
fn a_tab_that_two_runs_may_have_opened_is_given_to_neither() {
    let Some(stub) = Stub::new() else { return };
    let session = stub.start(BrowserLaunchMode::ControlledPersistent);
    let session = session.as_ref();
    act(session, 1, open("https://a.test/no-new-tab"));
    act(session, 2, open("https://a.test/links-to-another-site"));
    act(session, 1, press("Shift+Enter"));
    act(session, 2, press("Meta+Enter"));
    let closed = "closed https://a.test/links-to-another-site/new".to_owned();
    eventually("the uncertain tab closed", || stub.log().contains(&closed).then_some(()));
    let _ = session.close(5_000);
}

#[test]
fn a_late_tab_of_a_run_that_has_left_goes_to_nobody_else() {
    let theirs = "https://b.test/late-tab/no-new-tab";
    // The other run is on a page of its own, or on the very same one.
    for own in ["https://a.test/no-new-tab", theirs] {
        let Some(stub) = Stub::new() else { return };
        let session = stub.start(BrowserLaunchMode::ControlledPersistent);
        let session = session.as_ref();
        act(session, 1, open(own));
        let page = act(session, 2, open(theirs));
        act(session, 1, press("Shift+Enter"));
        act(session, 2, BrowserAction::Click { element_ref: link_in(&page) });
        session.close_scope(2, 5_000).unwrap();
        eventually("the late tab closed", || stub.log().contains(&format!("closed {theirs}/new")).then_some(()));
        assert_eq!(act(session, 1, BrowserAction::Inspect).open_tabs.len(), 1);
        let _ = session.close(5_000);
    }
}

#[test]
fn a_site_that_wants_a_sign_in_fails_only_that_tab() {
    let Some(stub) = Stub::new() else { return };
    let session = stub.start(BrowserLaunchMode::ControlledPersistent);
    act(session.as_ref(), 1, open("https://a.test/"));
    for url in ["https://b.test/status/401", "https://b.test/redirects-to-login"] {
        let refused = session.perform_in_scope(2, &open(url)).unwrap();
        assert_eq!(refused.failure.as_ref().unwrap().failing_step, "sign_in_required", "{refused:?}");
        assert_eq!(refused.observation, SIGN_IN_REQUIRED);
        act(session.as_ref(), 1, BrowserAction::Inspect);
    }
    act(session.as_ref(), 2, open("https://b.test/public"));
    let _ = session.close(5_000);
}

#[test]
fn half_an_emoji_does_not_lose_the_answer() {
    let Some(stub) = Stub::new() else { return };
    let session = stub.start(BrowserLaunchMode::Disposable);
    for page in ["title-cut-in-an-emoji", "title-with-half-an-emoji"] {
        let title = act(session.as_ref(), 0, open(&format!("https://a.test/{page}"))).title.unwrap();
        assert!(title.starts_with("Party") && title.contains('\u{fffd}'), "{title}");
    }
    let _ = session.close(5_000);
}

#[test]
fn a_frame_that_is_slow_to_answer_is_covered_whole_in_a_picture() {
    let Some(stub) = Stub::new() else { return };
    let session = stub.start(BrowserLaunchMode::Disposable);
    act(session.as_ref(), 0, open("https://a.test/silent-frame"));
    let started = Instant::now();
    act(session.as_ref(), 0, BrowserAction::Screenshot { full_page: false });
    assert!(started.elapsed() < Duration::from_secs(15), "{:?}", started.elapsed());
    let covered = stub.log().into_iter().find(|line| line.starts_with("picture without")).unwrap();
    assert_eq!(covered, "picture without passwords in main, passwords in answering, element of silent");
    let _ = session.close(5_000);
}

/// The real browser waits for every frame before it takes a picture, so one that hangs prevents it.
#[test]
fn a_frame_that_never_answers_is_named_instead_of_a_picture() {
    let Some(stub) = Stub::new() else { return };
    let session = stub.start(BrowserLaunchMode::ControlledPersistent);
    act(session.as_ref(), 0, open("https://a.test/silent-frame-for-good"));
    let refused = session.perform_in_scope(0, &BrowserAction::Screenshot { full_page: false }).unwrap();
    let refused = sanitize_action_result(refused, BrowserTarget::Authenticated, &[]);
    assert!(!refused.ok && refused.image.is_none(), "{refused:?}");
    assert!(refused.observation.contains("the frame from https://silent.test/ does not respond"), "{refused:?}");
    let _ = session.close(5_000);
}

#[test]
fn a_scroll_inside_a_web_component_counts() {
    let Some(stub) = Stub::new() else { return };
    let session = stub.start(BrowserLaunchMode::Disposable);
    let scroll =
        || BrowserAction::Scroll { direction: BrowserScrollDirection::Down, amount: Some(400), element_ref: None };
    for (page, moves) in [("web-component", true), ("web-component-at-its-end", false), ("closed-section", true)] {
        act(session.as_ref(), 0, open(&format!("https://a.test/{page}")));
        let scrolled = act(session.as_ref(), 0, scroll());
        assert_eq!(!scrolled.observation.contains("Nothing scrolled"), moves, "{page}: {}", scrolled.observation);
    }
    let _ = session.close(5_000);
}

#[test]
fn a_long_download_name_fits_every_disk() {
    let Some(stub) = Stub::new() else { return };
    let session = stub.start(BrowserLaunchMode::Disposable);
    let page = act(session.as_ref(), 0, open("https://a.test/"));
    let result = act(session.as_ref(), 0, BrowserAction::Download { element_ref: link_in(&page) });
    let saved = result.download.unwrap();
    assert!((150..=160).contains(&saved.file_name.len()), "{} bytes", saved.file_name.len());
    assert!(saved.file_name.starts_with("四半期報告") && saved.file_name.ends_with(".csv"), "{}", saved.file_name);
    assert!(!saved.file_name.contains('\u{fffd}') && Path::new(&saved.path).is_file());
    let _ = session.close(5_000);
}
