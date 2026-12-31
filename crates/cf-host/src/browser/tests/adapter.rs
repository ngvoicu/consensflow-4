//! The embedded browser adapter, run by Node against `stub_playwright.mjs`: a browser whose pages
//! are made to do, by their address, what real ones only do now and then.

use std::os::unix::fs::PermissionsExt as _;
use std::time::Instant;

use super::super::playwright::{AdapterEvent, OwnerTabChange, PipeBrowserSession, PlaywrightEngineConfig};
use super::*;
use cf_proto::BrowserScrollDirection;

const STUB: &str = include_str!("stub_playwright.mjs");

type Events = std::sync::mpsc::Receiver<AdapterEvent>;

/// The embedded adapter, connected to a Chrome that a stub plays. `chrome` tells the stub how, and
/// starts with its process number: 4242 is the right one.
pub(super) fn connect_adapter(
    engine: &PlaywrightLibraryEngine,
    env: &Env,
    chrome: &str,
) -> Result<(PipeBrowserSession, Events), BrowserEngineError> {
    let start = engine.discovered_adapter(env, engine.discover(env))?;
    let (reports, events) = std::sync::mpsc::channel();
    let session = PipeBrowserSession::spawn(&start, "stub", BrowserTarget::Authenticated, Some(reports))?;
    session.connect(&start, "stub", &format!("ws://127.0.0.1:9/devtools/browser/{chrome}"), 4_242)?;
    Ok((session, events))
}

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
        std::fs::write(&browser, "#!/bin/sh\n").unwrap();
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

    /// An isolated browser.
    fn start(&self) -> Box<dyn OwnedBrowserSession> {
        self.engine.start(isolated_launch("stub")).unwrap()
    }

    /// The owner's Chrome.
    fn connect(&self, chrome: &str) -> (PipeBrowserSession, Events) {
        connect_adapter(&self.engine, &self.env, chrome).unwrap()
    }

    /// What the pages did, in order.
    fn log(&self) -> Vec<String> {
        let log = std::fs::read_to_string(self.home.path().join("stub.log")).unwrap_or_default();
        log.lines().map(str::to_owned).collect()
    }

    /// The files in the browser's folder `name`, and what each one holds.
    fn files_in(&self, name: &str) -> Vec<(String, String)> {
        let dirs = std::fs::read_dir(self.home.path().join("browser").join(name)).unwrap();
        let files = dirs.flat_map(|dir| std::fs::read_dir(dir.unwrap().path()).unwrap());
        let named = files.map(|file| {
            let file = file.unwrap();
            (file.file_name().into_string().unwrap(), std::fs::read_to_string(file.path()).unwrap())
        });
        named.collect()
    }

    /// Where Chrome was told to save files.
    fn folder_changes(&self) -> Vec<String> {
        self.log().into_iter().filter(|line| line.starts_with("downloads")).collect()
    }
}

fn isolated_launch(session_key: &str) -> BrowserLaunchRequest {
    BrowserLaunchRequest { mode: BrowserLaunchMode::Disposable, session_key: session_key.to_owned(), profile_dir: None }
}

fn show_owner_tab(session: &PipeBrowserSession, key: &str, url: &str) {
    session.call_rpc("showOwnerTab", serde_json::json!({ "key": key, "url": url }), SOON).unwrap();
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

    let session = stub.engine.start(isolated_launch("diag-test")).unwrap();
    assert_eq!(stub.log(), ["loaded"]);
    let result =
        session.diagnose(BrowserDiagnosticKind::LighthousePerformanceSeo, Some("https://example.test/")).unwrap();
    assert_eq!(result.performance_score, Some(92));
    assert_eq!(stub.log(), ["loaded", "launched", "closed"]);
    assert_eq!(session.close(5_000).unwrap(), BrowserShutdownState::Closed);
    assert_eq!(stub.log(), ["loaded", "launched", "closed"]);
}

#[test]
fn the_adapter_connects_as_told_and_says_why_it_could_not() {
    let Some(stub) = Stub::new() else { return };
    let options = r#"{"noDefaults":true,"isLocal":true,"timeout":0,"maxPageAttachTime":10000}"#;
    let (session, _events) = stub.connect("4242");
    let _ = session.close(5_000);
    let connected = format!("connect ws://127.0.0.1:9/devtools/browser/4242 {options}");
    assert_eq!(stub.log(), [connected.as_str(), "let go"]);

    let refusal = |chrome: &str| connect_adapter(&stub.engine, &stub.env, chrome).err().unwrap();
    for chrome in ["is-gone", "listens-nowhere", "4243-is-another-program"] {
        assert!(matches!(refusal(chrome), BrowserEngineError::NotListening(_)), "{chrome}: nobody was asked");
    }
    for chrome in ["refuses", "4242-hangs-up", "4242-breaks-off"] {
        assert!(matches!(refusal(chrome), BrowserEngineError::Refused(_)), "{chrome}: Chrome is still there");
    }
}

#[test]
fn what_the_owner_has_open_is_never_touched() {
    let Some(stub) = Stub::new() else { return };
    let (session, _events) = stub.connect("4242");
    act(&session, 1, BrowserAction::Inspect);
    act(&session, 2, open("https://a.test/while-the-owner-works"));
    eventually("the owner's new tab", || {
        // It has no opener, so it is nobody's.
        let tabs = [1, 2].map(|scope| act(&session, scope, BrowserAction::Inspect).open_tabs.len());
        assert_eq!(tabs, [1, 1]);
        stub.log().contains(&"the owner works".to_owned()).then_some(())
    });
    act(&session, 1, BrowserAction::Inspect);
    session.close_scope(1, 5_000).unwrap();
    let _ = session.close(5_000);

    let log = stub.log();
    assert!(!log.iter().any(|line| line.contains("owner.test") || line.contains("every page")), "{log:?}");
    assert!(!log.iter().any(|line| line == "spare tab"), "the owner's tabs keep Chrome open: {log:?}");
    assert_eq!(log.iter().filter(|line| line.starts_with("closed")).count(), 2, "{log:?}");
}

#[test]
fn a_page_that_an_agents_page_opens_is_the_agents_and_does_not_stay_in_front() {
    let Some(stub) = Stub::new() else { return };
    let (session, _events) = stub.connect("4242");
    let click_link = || {
        let page = act(&session, 1, open("https://a.test/opens-a-page"));
        act(&session, 1, BrowserAction::Click { element_ref: link_in(&page) });
    };
    let tabs_of = |scope| act(&session, scope, BrowserAction::Inspect).open_tabs;
    show_owner_tab(&session, "login-1", "https://sign-in.test/login");
    click_link();
    let tabs = eventually("the new tab", || Some(tabs_of(1)).filter(|tabs| tabs.len() == 2));
    assert_eq!(tabs_of(2).len(), 1);
    assert_eq!(stub.log().last().unwrap(), "script in about:blank");
    let in_front = || stub.log().into_iter().filter(|line| line.starts_with("front")).collect::<Vec<_>>();
    assert_eq!(in_front(), ["front https://sign-in.test/login", "front again https://sign-in.test/login"]);
    assert!(stub.log().contains(&"script in https://a.test/opens-a-page/opened".to_owned()));

    // Going to a tab moves nothing on the owner's screen. Nor does the browser, once they are done.
    act(&session, 1, BrowserAction::SelectTab { tab_ref: tabs[0].clone() });
    session.call_rpc("releaseOwnerTab", serde_json::json!({ "key": "login-1" }), SOON).unwrap();
    click_link();
    eventually("the third tab", || (tabs_of(1).len() == 3).then_some(()));
    assert_eq!(in_front().len(), 2);

    act(&session, 1, open("https://a.test/asks"));
    let answered = "dismissed the question of https://a.test/asks".to_owned();
    eventually("the answer to an agent's page", || stub.log().contains(&answered).then_some(()));
    let _ = session.close(5_000);
    assert!(!stub.log().contains(&"closed https://sign-in.test/login".to_owned()));
}

#[test]
fn an_agent_takes_along_the_page_that_a_page_of_theirs_opened_before_it_closed_itself() {
    let Some(stub) = Stub::new() else { return };
    let (session, _events) = stub.connect("4242-without-tabs");
    let page = act(&session, 1, open("https://a.test/opens-a-page-and-closes-itself"));
    let _ = session.perform_in_scope(1, &BrowserAction::Click { element_ref: link_in(&page) });
    session.close_scope(1, 5_000).unwrap();
    let mut log = stub.log();
    log.retain(|line| line.starts_with("closed") || line == "spare tab");
    let opener = "closed https://a.test/opens-a-page-and-closes-itself";
    // The page would have been the last one of a Chrome that is the owner's.
    assert!(
        log.starts_with(&[opener.to_owned()]) && log.ends_with(&["spare tab".to_owned(), format!("{opener}/opened")]),
        "{log:?}"
    );
    let _ = session.close(5_000);
}

#[test]
fn an_isolated_browser_keeps_no_tab_from_its_agent() {
    let Some(stub) = Stub::new() else { return };
    let session = stub.start();
    let session = session.as_ref();
    let inspect = || act(session, 0, BrowserAction::Inspect);
    act(session, 0, open("https://a.test/opens-by-key"));
    assert_eq!(inspect().open_tabs.len(), 1, "its own tab is one tab");
    act(session, 0, press("ControlOrMeta+Enter"));
    let tabs = eventually("the tab without an opener", || Some(inspect().open_tabs).filter(|tabs| tabs.len() == 2));
    let opened = act(session, 0, BrowserAction::SelectTab { tab_ref: tabs[1].clone() });
    assert_eq!(opened.url.as_deref(), Some("https://a.test/opens-by-key/new"));

    let page = act(session, 0, open("https://a.test/opens-a-page-and-closes-itself"));
    let _ = session.perform_in_scope(0, &BrowserAction::Click { element_ref: link_in(&page) });
    eventually("the tab of a page that is gone", || {
        let last = inspect().open_tabs.pop().unwrap();
        let shown = act(session, 0, BrowserAction::SelectTab { tab_ref: last });
        shown.url.unwrap().ends_with("closes-itself/opened").then_some(())
    });
    let _ = session.close(5_000);
}

#[test]
fn agents_that_leave_together_leave_chrome_one_tab() {
    let Some(stub) = Stub::new() else { return };
    let (session, _events) = stub.connect("4242-without-tabs");
    session.close_scope(9, 5_000).unwrap();
    assert_eq!(stub.log().len(), 1, "nothing to close, nothing opened: {:?}", stub.log());
    for scope in [1, 2] {
        act(&session, scope, open(&format!("https://a.test/{scope}")));
    }
    std::thread::scope(|threads| {
        for scope in [1, 2] {
            let session = &session;
            threads.spawn(move || session.close_scope(scope, 5_000).unwrap());
        }
    });
    let mut left = stub.log().split_off(1);
    left.retain(|line| !line.starts_with("opened") && !line.starts_with("script"));
    left.sort();
    assert_eq!(left, ["closed https://a.test/1", "closed https://a.test/2", "spare tab"]);
    let _ = session.close(5_000);
}

#[test]
fn the_page_for_the_owner_reports_that_it_moved_and_closed_but_not_where() {
    let Some(stub) = Stub::new() else { return };
    let (session, events) = stub.connect("4242");
    let next = |key: &str| match events.recv_timeout(SOON).unwrap() {
        AdapterEvent::OwnerTab { key: of, what } => {
            assert_eq!(of, key);
            what
        }
    };
    show_owner_tab(&session, "login-1", "https://sign-in.test/goes-on?user=1");
    assert!(matches!([next("login-1"), next("login-1")], [OwnerTabChange::Moved, OwnerTabChange::Moved]));
    show_owner_tab(&session, "login-1", "https://sign-in.test/goes-on?user=1");
    let steps = stub.log().split_off(1);
    assert_eq!(
        steps,
        ["opened in front", "front https://sign-in.test/goes-on?user=1", "front https://sign-in.test/goes-on/next"],
        "an open page keeps its address"
    );

    show_owner_tab(&session, "login-2", "https://sign-in.test/closes-soon");
    assert!(matches!([next("login-2"), next("login-2")], [OwnerTabChange::Moved, OwnerTabChange::Closed]));
    let _ = session.close(5_000);
}

#[test]
fn when_chrome_ends_the_adapter_ends_and_says_nothing_about_it_to_agents() {
    let Some(stub) = Stub::new() else { return };
    let (session, events) = stub.connect("4242");
    act(&session, 1, open("https://a.test/dies-soon"));
    let end = events.recv_timeout(SOON);
    assert!(matches!(end, Err(std::sync::mpsc::RecvTimeoutError::Disconnected)), "{end:?}");
    let why = session.perform_in_scope(1, &BrowserAction::Inspect).unwrap_err().to_string();
    assert!(why.ends_with("authenticated browser session exited unexpectedly"), "{why}");
}

#[test]
fn errors_of_the_signed_in_browser_never_carry_what_the_adapter_wrote() {
    let home = tempfile::tempdir().unwrap();
    let env = Env::from_pairs([("HOME", home.path().to_string_lossy().as_ref()), ("PATH", "/usr/bin:/bin")]);
    let script = home.path().join("adapter.sh");
    std::fs::write(
        &script,
        r#"while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"action":"selectTab"'*)
      printf '{"id":%s,"ok":false,"error":{"code":"adapter-error","message":"VENDOR_SECRET"}}\n' "$id" ;;
    *'"action":"inspect"'*) echo STDERR_SECRET >&2; exit 1 ;;
    *) printf '{"id":%s,"ok":true,"result":{}}\n' "$id" ;;
  esac
done
"#,
    )
    .unwrap();
    let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
        env_override: Some(env.clone()),
        browser_root_override: Some(home.path().join("browser")),
        node_override: Some("/bin/sh".into()),
        adapter_script_override: Some(script),
        ..PlaywrightEngineConfig::default()
    });
    let (session, _events) = connect_adapter(&engine, &env, "4242").unwrap();
    for (action, says) in [
        (BrowserAction::SelectTab { tab_ref: "tab-99".to_owned() }, "authenticated browser action failed"),
        (BrowserAction::Inspect, "authenticated browser session exited unexpectedly"),
    ] {
        let why = session.perform(&action).unwrap_err().to_string();
        assert!(why.ends_with(says), "{why}");
    }
}

#[test]
fn an_agent_gets_the_file_its_page_started_and_no_other() {
    let Some(stub) = Stub::new() else { return };
    let (session, _events) = stub.connect("4242");
    for how in [
        "plain",
        "embedded-frame",
        "in-a-new-frame",
        "in-a-new-page",
        "while-the-owner-downloads",
        "beside-a-frame-that-hangs",
        "leaves-for-a-slow-site",
    ] {
        let address = format!("https://a.test/{how}");
        let page = act(&session, 1, open(&address));
        let saved = act(&session, 1, BrowserAction::Download { element_ref: link_in(&page) }).download.unwrap();
        assert_eq!(saved.file_name, "report.csv", "{how}");
        assert_eq!(std::fs::read_to_string(&saved.path).unwrap(), address);
    }

    // Two at once take turns, so each gets its own.
    std::thread::scope(|threads| {
        for scope in [2, 3] {
            let session = &session;
            threads.spawn(move || {
                let address = format!("https://b.test/{scope}");
                let page = act(session, scope, open(&address));
                let saved = act(session, scope, BrowserAction::Download { element_ref: link_in(&page) });
                assert_eq!(std::fs::read_to_string(saved.download.unwrap().path).unwrap(), address);
            });
        }
    });
    let _ = session.close(5_000);
    let folder_changes = stub.folder_changes();
    assert_eq!(folder_changes.len(), 9 * 3);
    // The owner's files go to their own folder again as soon as the agent's has started.
    assert!(folder_changes.chunks(3).all(|turn| turn == ["downloads allow", "downloads default", "downloads default"]));
}

#[test]
fn an_agent_whose_download_would_wait_too_long_clicks_nothing() {
    let Some(stub) = Stub::new() else { return };
    let (session, _events) = stub.connect("4242");
    let [long, short] = [(1, "https://a.test/takes-long"), (2, "https://b.test/")].map(|(scope, address)| {
        let page = act(&session, scope, open(address));
        BrowserAction::Download { element_ref: link_in(&page) }
    });
    std::thread::scope(|threads| {
        let first = threads.spawn(|| act(&session, 1, long));
        eventually("the first download", || (stub.folder_changes().len() == 2).then_some(()));
        let refused = session.perform_in_scope(2, &short).unwrap();
        assert!(!first.is_finished(), "it did not wait for the other one");
        assert!(!refused.ok && refused.observation.contains("Another download is running"), "{refused:?}");
        assert!(first.join().unwrap().download.is_some());
    });
    // Its turn has come and gone.
    act(&session, 2, BrowserAction::Inspect);
    assert_eq!(stub.folder_changes().iter().filter(|line| *line == "downloads allow").count(), 1);
    let page = act(&session, 2, BrowserAction::Inspect);
    assert!(act(&session, 2, BrowserAction::Download { element_ref: link_in(&page) }).download.is_some());
    let _ = session.close(5_000);
}

#[test]
fn a_page_that_does_not_answer_keeps_no_download_from_other_agents() {
    let Some(stub) = Stub::new() else { return };
    let (session, _events) = stub.connect("4242");
    let [stuck, other] =
        [(1, "https://a.test/waits-for-a-slow-site"), (2, "https://b.test/")].map(|(scope, address)| {
            let page = act(&session, scope, open(address));
            BrowserAction::Download { element_ref: link_in(&page) }
        });
    std::thread::scope(|threads| {
        let refused = threads.spawn(|| session.perform_in_scope(1, &stuck).unwrap());
        let hangs = "no answer from https://a.test/waits-for-a-slow-site".to_owned();
        eventually("the turn of the first", || stub.log().contains(&hangs).then_some(()));
        assert!(act(&session, 2, other).download.is_some());
        let refused = refused.join().unwrap();
        assert!(!refused.ok && refused.observation.contains("could not be interacted with"), "{refused:?}");
    });
    // Only the second one got the folder.
    assert_eq!(stub.folder_changes().iter().filter(|line| *line == "downloads allow").count(), 1);
    let _ = session.close(5_000);
}

#[test]
fn a_download_without_a_file_of_its_own_gives_the_folder_back_to_the_owner() {
    let Some(stub) = Stub::new() else { return };
    let (session, _events) = stub.connect("4242");
    for (how, says) in [
        ("closes-in-that-moment", "authenticated browser action failed"),
        ("only-owner-downloads", "no download started"),
        ("owner-downloads-the-same-name", "Another file with the same name"),
        ("breaks-off", "did not finish"),
        ("click-fails", "download"),
    ] {
        let page = act(&session, 1, open(&format!("https://a.test/{how}")));
        let refused = session.perform_in_scope(1, &BrowserAction::Download { element_ref: link_in(&page) }).unwrap();
        assert!(!refused.ok && refused.download.is_none(), "{refused:?}");
        assert!(format!("{refused:?}").contains(says), "{how}: {refused:?}");
        assert_eq!(stub.folder_changes().last().map(String::as_str), Some("downloads default"), "{how}");
    }
    let _ = session.close(5_000);
    assert_eq!(stub.files_in("downloads"), []);
}

/// Agents may upload everything in the folder of their downloads, and old files there are removed.
#[test]
fn what_the_owner_downloads_at_that_moment_stays_whole_and_away_from_agents() {
    let Some(stub) = Stub::new() else { return };
    let (session, _events) = stub.connect("4242");
    let shortened = format!("{}.csv", "a".repeat(156));
    let ways = [
        ("owner-downloads", "report.csv", Some("private.csv")),
        ("owner-downloads-a-long-name", &shortened, Some(&shortened)),
        ("owner-downloads-a-name-too-long-for-the-disk", "report.csv", None),
    ];
    for (how, name, of_the_owner) in ways {
        let address = format!("https://a.test/{how}");
        let page = act(&session, 1, open(&address));
        let saved = act(&session, 1, BrowserAction::Download { element_ref: link_in(&page) }).download.unwrap();
        assert_eq!((saved.file_name.as_str(), std::fs::read_to_string(&saved.path).unwrap()), (name, address.clone()));

        assert_eq!(stub.files_in("downloads"), [(name.to_owned(), address)], "{how}");
        let of_the_owner: Vec<_> =
            of_the_owner.map(|name| (name.to_owned(), "the owner's".to_owned())).into_iter().collect();
        assert_eq!(stub.files_in("incoming"), of_the_owner, "{how}");
        for folder in ["downloads", "incoming"] {
            std::fs::remove_dir_all(stub.home.path().join("browser").join(folder)).unwrap();
        }
    }
    let _ = session.close(5_000);
}

/// Sites put them into ordinary pages, whose own controls agents go on using.
#[test]
fn a_bot_check_inside_a_page_is_left_to_the_owner_too() {
    let Some(stub) = Stub::new() else { return };
    let (standing, _events) = stub.connect("4242");
    let isolated = stub.engine.start(isolated_launch("stub")).unwrap();
    for session in [&standing as &dyn OwnedBrowserSession, isolated.as_ref()] {
        let step = |action: &BrowserAction| {
            let result = session.perform_in_scope(0, action).unwrap();
            result.failure.map(|failure| (failure.failing_step, result.observation))
        };
        let page = act(session, 0, open("https://a.test/link-in-the-captcha"));
        assert!(!page.observation.contains("Blocked"), "{}", page.observation);
        let link = link_in(&page);
        for action in [
            BrowserAction::Click { element_ref: link.clone() },
            BrowserAction::Press { key: "Space".to_owned(), element_ref: Some(link.clone()) },
            BrowserAction::Fill { element_ref: link.clone(), value: "x".to_owned() },
            BrowserAction::Upload { element_ref: link.clone(), paths: vec!["/etc/hosts".to_owned()] },
            BrowserAction::Download { element_ref: link },
        ] {
            let (failed, says) = step(&action).unwrap();
            assert_eq!(failed, "bot_check", "{action:?}");
            assert!(says.contains("go to a bot check in this page") && says.contains("request-login"), "{says}");
        }
        assert_eq!(step(&press("Tab")), None, "the focus is outside of it");

        // Its page is not a check: only keys that would go into one are refused there.
        let page = act(session, 0, open("https://a.test/captcha-with-the-focus/downloads-nothing"));
        act(session, 0, BrowserAction::Click { element_ref: link_in(&page) });
        assert_eq!(step(&press("a")).unwrap().0, "bot_check");

        // A link that has one inside it, where the click would go.
        let page = act(session, 0, open("https://a.test/link-around-the-captcha"));
        let link = link_in(&page);
        for action in [
            BrowserAction::Click { element_ref: link.clone() },
            BrowserAction::Upload { element_ref: link.clone(), paths: vec!["/etc/hosts".to_owned()] },
            BrowserAction::Download { element_ref: link },
        ] {
            assert_eq!(step(&action).unwrap().0, "bot_check", "{action:?}");
        }
        // One that something covers, like a cookie notice, gets no click.
        let page = act(session, 0, open("https://a.test/link-around-the-captcha-under-a-cover/downloads-nothing"));
        act(session, 0, BrowserAction::Click { element_ref: link_in(&page) });
        let _ = session.close(5_000);
    }
}

#[test]
fn a_bot_check_is_left_to_the_owner_until_the_site_lets_the_page_through() {
    let Some(stub) = Stub::new() else { return };
    let (standing, _events) = stub.connect("4242");
    let isolated = stub.engine.start(isolated_launch("stub")).unwrap();
    for session in [&standing as &dyn OwnedBrowserSession, isolated.as_ref()] {
        let page = act(session, 0, open("https://a.test/bot-check"));
        assert!(page.observation.contains("bot check in front of"), "{}", page.observation);
        let link = link_in(&page);
        for action in [
            BrowserAction::Click { element_ref: link.clone() },
            BrowserAction::Press { key: "Space".to_owned(), element_ref: None },
            BrowserAction::Fill { element_ref: link.clone(), value: "x".to_owned() },
            BrowserAction::Download { element_ref: link },
        ] {
            let refused = session.perform_in_scope(0, &action).unwrap();
            assert_eq!(refused.failure.unwrap().failing_step, "bot_check", "{action:?}");
            assert!(refused.observation.contains("request-login") && !refused.observation.contains("Chrome"));
        }
        act(session, 0, BrowserAction::Inspect);

        // One that passes by itself, and another page.
        act(session, 0, open("https://a.test/bot-check/goes-on"));
        eventually("the site let the page through", || {
            let page = act(session, 0, BrowserAction::Inspect);
            let press = BrowserAction::Press { key: "Tab".to_owned(), element_ref: None };
            assert!(!page.observation.is_empty());
            session.perform_in_scope(0, &press).unwrap().ok.then_some(())
        });
        act(session, 0, open("https://a.test/bot-check"));
        act(session, 0, open("https://a.test/"));
        act(session, 0, press("Tab"));
        let _ = session.close(5_000);
    }
}

#[test]
fn a_bot_check_in_a_page_that_a_link_opened_is_left_to_the_owner_too() {
    let Some(stub) = Stub::new() else { return };
    let (standing, _events) = stub.connect("4242");
    let isolated = stub.start();
    for session in [&standing as &dyn OwnedBrowserSession, isolated.as_ref()] {
        let page = act(session, 0, open("https://a.test/opens-a-page-that-checks"));
        act(session, 0, BrowserAction::Click { element_ref: link_in(&page) });
        let tabs = eventually("the new tab", || {
            Some(act(session, 0, BrowserAction::Inspect).open_tabs).filter(|tabs| tabs.len() == 2)
        });
        let check = act(session, 0, BrowserAction::SelectTab { tab_ref: tabs[1].clone() });
        assert!(check.observation.contains("bot check in front of"), "{}", check.observation);
        let link = link_in(&check);
        for action in [
            BrowserAction::Click { element_ref: link.clone() },
            BrowserAction::Fill { element_ref: link, value: "x".to_owned() },
            press("Space"),
        ] {
            let refused = session.perform_in_scope(0, &action).unwrap();
            assert_eq!(refused.failure.unwrap().failing_step, "bot_check", "{action:?}");
        }
        act(session, 0, BrowserAction::SelectTab { tab_ref: tabs[0].clone() });
        act(session, 0, press("Tab"));
        let _ = session.close(5_000);
    }
}

#[test]
fn a_page_that_replaces_its_opener_is_acted_on_only_once_its_answer_is_known() {
    let Some(stub) = Stub::new() else { return };
    let session = stub.start();
    let page = act(session.as_ref(), 0, open("https://a.test/opens-a-page-that-checks-and-closes-itself"));
    let _ = session.perform_in_scope(0, &BrowserAction::Click { element_ref: link_in(&page) });
    // The adapter is not asked for the page: it would then have the answer already.
    eventually("the new page", || {
        stub.log().contains(&"opened https://guarded.test/bot-check".to_owned()).then_some(())
    });
    let refused = session.perform_in_scope(0, &press("Space")).unwrap();
    assert_eq!(refused.failure.map(|failure| failure.failing_step).as_deref(), Some("bot_check"), "{:?}", refused.url);
    let _ = session.close(5_000);
}

#[test]
fn a_site_that_wants_a_sign_in_fails_only_that_tab() {
    let Some(stub) = Stub::new() else { return };
    let (session, _events) = stub.connect("4242");
    act(&session, 1, open("https://a.test/"));
    for url in ["https://b.test/status/401", "https://b.test/redirects-to-login"] {
        let refused = session.perform_in_scope(2, &open(url)).unwrap();
        assert_eq!(refused.failure.as_ref().unwrap().failing_step, "sign_in_required", "{refused:?}");
        assert_eq!(refused.observation, SIGN_IN_REQUIRED);
        act(&session, 1, BrowserAction::Inspect);
    }
    act(&session, 2, open("https://b.test/public"));
    let _ = session.close(5_000);
}

#[test]
fn half_an_emoji_does_not_lose_the_answer() {
    let Some(stub) = Stub::new() else { return };
    let session = stub.start();
    for page in ["title-cut-in-an-emoji", "title-with-half-an-emoji"] {
        let title = act(session.as_ref(), 0, open(&format!("https://a.test/{page}"))).title.unwrap();
        assert!(title.starts_with("Party") && title.contains('\u{fffd}'), "{title}");
    }
    let _ = session.close(5_000);
}

#[test]
fn a_frame_that_is_slow_to_answer_is_covered_whole_in_a_picture() {
    let Some(stub) = Stub::new() else { return };
    let session = stub.start();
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
    let (session, _events) = stub.connect("4242");
    act(&session, 0, open("https://a.test/silent-frame-for-good"));
    let refused = session.perform_in_scope(0, &BrowserAction::Screenshot { full_page: false }).unwrap();
    let refused = sanitize_action_result(refused, BrowserTarget::Authenticated, &[]);
    assert!(!refused.ok && refused.image.is_none(), "{refused:?}");
    assert!(refused.observation.contains("the frame from https://silent.test/ does not respond"), "{refused:?}");
    let _ = session.close(5_000);
}

#[test]
fn a_scroll_inside_a_web_component_counts() {
    let Some(stub) = Stub::new() else { return };
    let session = stub.start();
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
    let session = stub.start();
    let page = act(session.as_ref(), 0, open("https://a.test/"));
    let result = act(session.as_ref(), 0, BrowserAction::Download { element_ref: link_in(&page) });
    let saved = result.download.unwrap();
    assert!((150..=160).contains(&saved.file_name.len()), "{} bytes", saved.file_name.len());
    assert!(saved.file_name.starts_with("四半期報告") && saved.file_name.ends_with(".csv"), "{}", saved.file_name);
    assert!(!saved.file_name.contains('\u{fffd}') && Path::new(&saved.path).is_file());
    let _ = session.close(5_000);
}
