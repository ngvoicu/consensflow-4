use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cf_base::env::Env;
use cf_engine::{BoardError, Caller};
use cf_ledger::{Member, Project};
use cf_proto::{
    BoardCall, BoardReply, BrowserAction, BrowserActionResult, BrowserAuthState, BrowserDiagnosticKind,
    BrowserDiagnosticResult, BrowserFailureDiagnostics, BrowserTarget, HarnessEffectiveIntegration, HostRequest,
    HostResponse, MemberRole,
};

use super::auth::SAME_USER_NOTICE;
use super::playwright::PlaywrightLibraryEngine;
use super::sanitize::{sanitize_action_result, sanitize_text, validate_http_url};
use super::viewer::{encode_bounded_rgb24_png, interactive_viewer_available};
use super::*;

fn test_identity(os: &str) -> HostIdentity {
    HostIdentity {
        host_id: "host-test-1".to_owned(),
        boot_id: "boot-test-1".to_owned(),
        os: os.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        hostname: "test-host".to_owned(),
        home_dir: "/tmp/test-home".to_owned(),
        path_sep: if os == "windows" { "\\" } else { "/" }.to_owned(),
        capabilities: Vec::new(),
        max_frame_bytes: cf_proto::MAX_FRAME_BYTES as u64,
    }
}

fn test_project(id: i64, slug: &str) -> Project {
    Project {
        id,
        slug: slug.to_owned(),
        name: slug.to_owned(),
        dir: "/tmp/repo".to_owned(),
        description: None,
        specs_on: None,
        specs_folder: None,
        specs_variant: None,
        archived: false,
        created_at_ms: 1,
    }
}

fn test_worker(id: i64, project_id: i64, name: &str, scope: Option<i64>) -> Caller {
    Caller::Member(Member {
        id,
        project_id,
        name: name.to_owned(),
        role: MemberRole::Worker,
        harness: "claude".to_owned(),
        model: None,
        args: Vec::new(),
        pass: format!("rg-test-{id}"),
        stopped: false,
        tier: None,
        effort: None,
        model_name: None,
        scope,
        roles: vec![MemberRole::Worker],
        backup_of: None,
        left: false,
    })
}

fn test_counsel(id: i64, project_id: i64) -> Caller {
    Caller::Member(Member {
        id,
        project_id,
        name: "counsel1".to_owned(),
        role: MemberRole::Counsel,
        harness: "claude".to_owned(),
        model: None,
        args: Vec::new(),
        pass: format!("rg-counsel-{id}"),
        stopped: false,
        tier: None,
        effort: None,
        model_name: None,
        scope: None,
        roles: vec![MemberRole::Counsel],
        backup_of: None,
        left: false,
    })
}

// ---------------------------------------------------------------------------
// Deterministic In-Process MockEngine (cross-platform)
// ---------------------------------------------------------------------------

type StartHook = Arc<dyn Fn(&BrowserLaunchRequest) + Send + Sync>;

struct MockEngineState {
    starts: Mutex<Vec<BrowserLaunchRequest>>,
    closes: AtomicUsize,
    perform_calls: AtomicUsize,
    diagnose_calls: AtomicUsize,
    expire_next_auth: AtomicBool,
    fail_next_with_canaries: AtomicBool,
    fail_auth_with_otp_canaries: AtomicBool,
    fail_next_perform_err: Mutex<Option<BrowserEngineError>>,
    fail_next_start: AtomicBool,
    diagnose_should_fail: AtomicBool,
    close_pending_count: AtomicUsize,
    manual_exit_mode: Mutex<CleanExitStatus>,
    start_hook: Mutex<Option<StartHook>>,
    close_hook: Mutex<Option<StartHook>>,
}

impl Default for MockEngineState {
    fn default() -> Self {
        Self {
            starts: Mutex::new(Vec::new()),
            closes: AtomicUsize::new(0),
            perform_calls: AtomicUsize::new(0),
            diagnose_calls: AtomicUsize::new(0),
            expire_next_auth: AtomicBool::new(false),
            fail_next_with_canaries: AtomicBool::new(false),
            fail_auth_with_otp_canaries: AtomicBool::new(false),
            fail_next_perform_err: Mutex::new(None),
            fail_next_start: AtomicBool::new(false),
            diagnose_should_fail: AtomicBool::new(false),
            close_pending_count: AtomicUsize::new(0),
            manual_exit_mode: Mutex::new(CleanExitStatus::CleanZero),
            start_hook: Mutex::new(None),
            close_hook: Mutex::new(None),
        }
    }
}

struct MockEngine {
    state: Arc<MockEngineState>,
}

impl MockEngine {
    fn new() -> (Self, Arc<MockEngineState>) {
        let state = Arc::new(MockEngineState::default());
        (Self { state: Arc::clone(&state) }, state)
    }
}

struct MockSession {
    launch: BrowserLaunchRequest,
    state: Arc<MockEngineState>,
    current_url: Mutex<Option<String>>,
    closed: AtomicBool,
}

impl OwnedBrowserSession for MockSession {
    fn perform(&self, action: &BrowserAction) -> Result<BrowserActionResult, BrowserEngineError> {
        self.state.perform_calls.fetch_add(1, Ordering::SeqCst);
        if self.closed.load(Ordering::SeqCst) {
            return Err(BrowserEngineError::SessionClosed("mock session closed".to_owned()));
        }
        if self.launch.mode == BrowserLaunchMode::ManualOnly {
            return Err(BrowserEngineError::Refused("manual sign-in suspends automation".to_owned()));
        }

        let target = match self.launch.mode {
            BrowserLaunchMode::ControlledPersistent => BrowserTarget::Authenticated,
            _ => BrowserTarget::Isolated,
        };

        if let Some(err) = self.state.fail_next_perform_err.lock().unwrap().take() {
            return Err(err);
        }

        if target == BrowserTarget::Authenticated
            && self.state.fail_auth_with_otp_canaries.swap(false, Ordering::SeqCst)
        {
            return Ok(BrowserActionResult {
                ok: false,
                target,
                tab_ref: Some("tab-1".to_owned()),
                open_tabs: vec!["tab-1".to_owned()],
                url: Some(
                    "https://app.example.test/otp/526372?code=OAUTH_CODE_CANARY&otp=654321#access_token=FRAG_CANARY"
                        .to_owned(),
                ),
                title: Some("Verify 654321".to_owned()),
                observation: "Authenticated page https://app.example.test/otp/526372?code=OAUTH_CODE_CANARY#FRAG_CANARY otp 654321"
                    .to_owned(),
                failure: Some(BrowserFailureDiagnostics {
                    failing_step: "click(el-1-1) ?code=OAUTH_CODE_CANARY".to_owned(),
                    console_errors: vec![
                        "Unhandled error: OTP=654321 code=OAUTH_CODE_CANARY #FRAG_CANARY".to_owned(),
                    ],
                    failed_requests: vec![
                        "500 POST https://app.example.test/otp/526372?code=OAUTH_CODE_CANARY#FRAG_CANARY Authorization: Bearer SECRET_B"
                            .to_owned(),
                    ],
                    dom_changes: vec!["2 structural change(s) ?code=OAUTH_CODE_CANARY otp 654321".to_owned()],
                }),
            });
        }

        if target == BrowserTarget::Authenticated && self.state.expire_next_auth.swap(false, Ordering::SeqCst) {
            return Ok(BrowserActionResult {
                ok: false,
                target,
                tab_ref: Some("tab-1".to_owned()),
                open_tabs: vec!["tab-1".to_owned()],
                url: Some("https://app.example.test/login".to_owned()),
                title: Some("Sign in".to_owned()),
                observation: "Session expired (HTTP 401)".to_owned(),
                failure: Some(BrowserFailureDiagnostics {
                    failing_step: "auth_expired".to_owned(),
                    console_errors: Vec::new(),
                    failed_requests: vec!["401 GET https://app.example.test/api/me".to_owned()],
                    dom_changes: vec!["redirected to /login".to_owned()],
                }),
            });
        }

        if self.state.fail_next_with_canaries.swap(false, Ordering::SeqCst) {
            return Ok(BrowserActionResult {
                ok: false,
                target,
                tab_ref: Some("tab-1".to_owned()),
                open_tabs: vec!["tab-1".to_owned()],
                url: Some(
                    "https://user:CANARY_USERPASS@app.example.test/app?token=CANARY_QTOK_777&ok=1#CANARY_FRAG_666"
                        .to_owned(),
                ),
                title: Some("Failure page".to_owned()),
                observation: "Debug ws://127.0.0.1:9222/devtools/browser/CANARY_CDP_555 Authorization: Bearer CANARY_BEARER_888 Cookie: sid=CANARY_COOKIE_999".to_owned(),
                failure: Some(BrowserFailureDiagnostics {
                    failing_step: "click(el-1-2) PLAYWRIGHT_MCP_EXTENSION_TOKEN=CANARY_EXT_444".to_owned(),
                    console_errors: vec!["TypeError with \"password\":\"CANARY_PWD_333\"".to_owned()],
                    failed_requests: vec![
                        "500 POST https://app.example.test/submit?access_token=CANARY_ACC_222 Authorization: Bearer CANARY_BEARER_888".to_owned(),
                    ],
                    dom_changes: vec!["removed #submit-btn --user-data-dir=/tmp/secret".to_owned()],
                }),
            });
        }

        match action {
            BrowserAction::Open { url, .. } => {
                *self.current_url.lock().unwrap() = Some(url.clone());
                Ok(BrowserActionResult {
                    ok: true,
                    target,
                    tab_ref: Some("tab-1".to_owned()),
                    open_tabs: vec!["tab-1".to_owned()],
                    url: Some(url.clone()),
                    title: Some(format!("Session {}", self.launch.session_key)),
                    observation: format!("Opened {url} in {}", self.launch.session_key),
                    failure: None,
                })
            }
            BrowserAction::Inspect => {
                let url = self.current_url.lock().unwrap().clone();
                Ok(BrowserActionResult {
                    ok: true,
                    target,
                    tab_ref: Some("tab-1".to_owned()),
                    open_tabs: vec!["tab-1".to_owned()],
                    url,
                    title: Some(format!("Session {}", self.launch.session_key)),
                    observation: format!("Observed {}", self.launch.session_key),
                    failure: None,
                })
            }
            BrowserAction::Fill { element_ref, value } => Ok(BrowserActionResult {
                ok: true,
                target,
                tab_ref: Some("tab-1".to_owned()),
                open_tabs: vec!["tab-1".to_owned()],
                url: self.current_url.lock().unwrap().clone(),
                title: None,
                // Intentionally echo `value` from the mock to prove BrowserService scrubs Fill values!
                observation: format!("Filled {element_ref} with {value}"),
                failure: None,
            }),
            _ => Ok(BrowserActionResult {
                ok: true,
                target,
                tab_ref: Some("tab-1".to_owned()),
                open_tabs: vec!["tab-1".to_owned()],
                url: self.current_url.lock().unwrap().clone(),
                title: None,
                observation: format!("Action ok in {}", self.launch.session_key),
                failure: None,
            }),
        }
    }

    fn diagnose(
        &self,
        kind: BrowserDiagnosticKind,
        url: Option<&str>,
    ) -> Result<BrowserDiagnosticResult, BrowserEngineError> {
        self.state.diagnose_calls.fetch_add(1, Ordering::SeqCst);
        if self.state.diagnose_should_fail.swap(false, Ordering::SeqCst) {
            return Err(BrowserEngineError::Internal("simulated diagnostic failure".to_owned()));
        }
        Ok(BrowserDiagnosticResult {
            kind,
            ok: true,
            url: url.map(str::to_owned),
            performance_score: Some(96),
            seo_score: (kind == BrowserDiagnosticKind::LighthousePerformanceSeo).then_some(92),
            accessibility_score: (kind == BrowserDiagnosticKind::LighthousePerformanceSeo).then_some(95),
            best_practices_score: (kind == BrowserDiagnosticKind::LighthousePerformanceSeo).then_some(100),
            lcp_ms: Some(140),
            summary: format!("Mock {kind:?} ok"),
            issues: Vec::new(),
        })
    }

    fn wait_clean_exit(&self, _timeout_ms: u64) -> Result<CleanExitStatus, BrowserEngineError> {
        let mode = self.state.manual_exit_mode.lock().unwrap().clone();
        if matches!(mode, CleanExitStatus::CleanZero) && !self.closed.swap(true, Ordering::SeqCst) {
            self.state.closes.fetch_add(1, Ordering::SeqCst);
        }
        Ok(mode)
    }

    fn close(&self, _deadline_ms: u64) -> Result<BrowserShutdownState, BrowserEngineError> {
        let hook = self.state.close_hook.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(&self.launch);
        }
        if self.closed.load(Ordering::SeqCst) {
            return Ok(BrowserShutdownState::AlreadyClosed);
        }
        let mut pending = self.state.close_pending_count.load(Ordering::SeqCst);
        while pending > 0 {
            match self.state.close_pending_count.compare_exchange(
                pending,
                pending - 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => {
                    return Ok(BrowserShutdownState::CleanupPending {
                        detail: "mock process still stopping".to_owned(),
                    });
                }
                Err(cur) => pending = cur,
            }
        }
        if self.closed.swap(true, Ordering::SeqCst) {
            return Ok(BrowserShutdownState::AlreadyClosed);
        }
        self.state.closes.fetch_add(1, Ordering::SeqCst);
        Ok(BrowserShutdownState::Closed)
    }
}

impl BrowserEngine for MockEngine {
    fn probe(&self) -> BrowserEngineProbe {
        BrowserEngineProbe {
            available: true,
            engine_name: "mock-engine".to_owned(),
            browser_version: Some("mock-1.0".to_owned()),
            detail: None,
        }
    }

    fn start(&self, launch: BrowserLaunchRequest) -> Result<Box<dyn OwnedBrowserSession>, BrowserEngineError> {
        let hook = self.state.start_hook.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(&launch);
        }
        if self.state.fail_next_start.swap(false, Ordering::SeqCst) {
            return Err(BrowserEngineError::Unavailable("simulated start failure".to_owned()));
        }
        self.state.starts.lock().unwrap().push(launch.clone());
        Ok(Box::new(MockSession {
            launch,
            state: Arc::clone(&self.state),
            current_url: Mutex::new(None),
            closed: AtomicBool::new(false),
        }))
    }
}

// ---------------------------------------------------------------------------
// Cross-platform unit tests (run on macOS, Linux, AND Windows!)
// ---------------------------------------------------------------------------

#[test]
fn url_validation_host_profile_path_and_png_encoding() {
    let tmp = tempfile::tempdir().unwrap();
    let browser_root = tmp.path().join("browser");
    assert_eq!(AuthRegistry::host_profile_dir(&browser_root).unwrap(), browser_root.join("host-profile"));

    assert!(validate_http_url("http://127.0.0.1:3000/app").is_ok());
    assert!(validate_http_url("https://example.test/path?x=1").is_ok());
    for bad in [
        "",
        "file:///etc/passwd",
        "chrome://settings",
        "javascript:alert(1)",
        "data:text/html,hi",
        "ws://127.0.0.1:9222/devtools/browser/1",
        "http://",
        "https://example.test/a b",
    ] {
        assert!(validate_http_url(bad).is_err(), "must reject URL {bad:?}");
    }

    // Pure-Rust PNG encoder produces valid PNG header + IHDR + IDAT + IEND well under MAX_FRAME_BYTES.
    let rgb = vec![0x42u8; 64 * 48 * 3];
    let (w, h, png) = encode_bounded_rgb24_png(64, 48, &rgb);
    assert_eq!((w, h), (64, 48));
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(png.windows(4).any(|w| w == b"IHDR"));
    assert!(png.windows(4).any(|w| w == b"IDAT"));
    assert!(png.windows(4).any(|w| w == b"IEND"));
    assert!(png.len() < cf_proto::MAX_FRAME_BYTES);
}

#[test]
fn playwright_probe_reports_crisp_remediation_without_personal_chrome() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let empty_path = tmp.path().join("empty-bin");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&empty_path).unwrap();

    // Even if a fake personal Chrome folder exists, CF4 ignores it completely.
    std::fs::create_dir_all(home.join("Library/Application Support/Google/Chrome")).unwrap();
    std::fs::create_dir_all(home.join(".config/google-chrome")).unwrap();

    let env = Env::from_pairs([
        ("HOME", home.to_string_lossy().as_ref()),
        ("PATH", empty_path.to_string_lossy().as_ref()),
        ("PLAYWRIGHT_MCP_EXTENSION_TOKEN", "CANARY_SHOULD_BE_IGNORED"),
    ]);
    let engine = PlaywrightLibraryEngine::new();
    let probe_no_node = engine.probe_in_env(&env);
    assert!(!probe_no_node.available);
    assert_eq!(probe_no_node.engine_name, "playwright-library");
    assert!(probe_no_node.detail.as_deref().unwrap_or("").contains("Node.js"), "{probe_no_node:?}");

    // Zero-byte Node binary MUST be rejected by probe_in_env!
    let fake_node = empty_path.join(if cfg!(windows) { "node.exe" } else { "node" });
    std::fs::write(&fake_node, "").unwrap();
    let probe_empty_node = engine.probe_in_env(&env);
    assert!(!probe_empty_node.available);
    assert!(probe_empty_node.detail.as_deref().unwrap_or("").contains("Node.js"), "{probe_empty_node:?}");

    // Non-empty executable Node binary -> next missing item is CF4-provisioned Playwright library.
    std::fs::write(&fake_node, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&fake_node, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let probe_no_pw = engine.probe_in_env(&env);
    assert!(!probe_no_pw.available);
    assert!(probe_no_pw.detail.as_deref().unwrap_or("").contains("Playwright"), "{probe_no_pw:?}");

    // Add CF4-provisioned playwright-core -> next missing item is CF4-managed Chromium.
    let pw_dir = home.join(".consensflow4/browser/runtime/node_modules/playwright-core");
    let pw_entry = pw_dir.join("index.mjs");
    std::fs::create_dir_all(&pw_dir).unwrap();
    std::fs::write(&pw_entry, "export default {};\n").unwrap();
    std::fs::write(pw_dir.join("package.json"), r#"{"name":"playwright-core","version":"1.50.0"}"#).unwrap();
    let probe_no_browser = engine.probe_in_env(&env);
    assert!(!probe_no_browser.available);
    assert!(probe_no_browser.detail.as_deref().unwrap_or("").contains("personal Chrome is intentionally not used"));

    // Zero-byte CF4-managed Chromium binary MUST ALSO be rejected!
    let fake_chrome = home.join(".consensflow4/browser/browsers/chromium-1259/chrome-test-bin");
    std::fs::create_dir_all(fake_chrome.parent().unwrap()).unwrap();
    std::fs::write(&fake_chrome, "").unwrap();
    let mut env_ready = env.clone();
    env_ready.set("CF4_BROWSER_EXECUTABLE", fake_chrome.as_os_str().to_os_string());
    let probe_empty_chrome = engine.probe_in_env(&env_ready);
    assert!(!probe_empty_chrome.available, "zero-byte Chromium executable must be rejected: {probe_empty_chrome:?}");

    // Non-empty executable CF4-managed Chromium binary -> probe becomes available with version & fingerprint!
    std::fs::write(&fake_chrome, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&fake_chrome, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let probe_ready = engine.probe_in_env(&env_ready);
    assert!(probe_ready.available, "{probe_ready:?}");
    assert_eq!(probe_ready.engine_name, "playwright-library");
    assert_eq!(probe_ready.browser_version.as_deref(), Some("chromium-rev-1259"));
    assert!(probe_ready.detail.is_none());

    let fp1 = engine.runtime_fingerprint_in_env(&env_ready);
    assert_eq!(fp1.len(), 64, "SHA-256 hex fingerprint expected: {fp1}");
    std::fs::write(&fake_chrome, "#!/bin/sh\n# upgraded chromium\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&fake_chrome, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let fp2 = engine.runtime_fingerprint_in_env(&env_ready);
    assert_ne!(fp1, fp2, "runtime fingerprint must invalidate when managed Chromium changes");

    // On Unix, removing executable bit (`chmod 0o644`) MUST invalidate BOTH probe_in_env AND fingerprint!
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&fake_chrome, std::fs::Permissions::from_mode(0o644)).unwrap();
        let probe_non_exec = engine.probe_in_env(&env_ready);
        assert!(
            !probe_non_exec.available,
            "chmod 0o644 on managed Chromium must make probe_in_env return unavailable: {probe_non_exec:?}"
        );
        let fp_non_exec = engine.runtime_fingerprint_in_env(&env_ready);
        assert_ne!(fp2, fp_non_exec, "chmod 0o644 must invalidate runtime_fingerprint_in_env");
    }
}

#[test]
fn parallel_isolated_sessions_idle_cleanup_and_member_stop() {
    let tmp = tempfile::tempdir().unwrap();
    let (mock, state) = MockEngine::new();
    let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref())]);
    let svc = BrowserService::with_engine(Arc::new(mock))
        .with_env(env)
        .with_browser_root(tmp.path().join("browser"))
        .with_idle_timeout(Duration::from_millis(25));

    let proj = test_project(1, "demo");
    let w1 = test_worker(10, 1, "w1", Some(100));
    let w2 = test_worker(20, 1, "w2", Some(200));

    // Counsel is strictly read-only and refused before touching the engine.
    let counsel = test_counsel(99, 1);
    let denied = svc.handle_board_call(
        &counsel,
        &proj,
        BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
    );
    assert!(matches!(denied, Err(BoardError::NotAllowed(_))));

    // Two parallel Disposable sessions open distinct URLs simultaneously.
    let BoardReply::BrowserAction { result: r1 } = svc
        .handle_board_call(
            &w1,
            &proj,
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::Open {
                    url: "http://127.0.0.1:3001/alpha".to_owned(),
                    viewport: Some("desktop".to_owned()),
                    color_scheme: Some("dark".to_owned()),
                },
            },
        )
        .unwrap()
    else {
        panic!("expected BrowserAction");
    };
    let BoardReply::BrowserAction { result: r2 } = svc
        .handle_board_call(
            &w2,
            &proj,
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::Open {
                    url: "http://127.0.0.1:3002/bravo".to_owned(),
                    viewport: Some("mobile".to_owned()),
                    color_scheme: Some("light".to_owned()),
                },
            },
        )
        .unwrap()
    else {
        panic!("expected BrowserAction");
    };
    assert_eq!(r1.url.as_deref(), Some("http://127.0.0.1:3001/alpha"));
    assert_eq!(r2.url.as_deref(), Some("http://127.0.0.1:3002/bravo"));
    assert_ne!(r1.title, r2.title, "parallel workers must get separate sessions");
    assert_eq!(state.starts.lock().unwrap().len(), 2);

    // Stopping worker 1 closes ONLY session 1; worker 2 stays alive on its existing session!
    assert_eq!(svc.stop_member_sessions(10, Some(100)), 1);
    assert_eq!(state.closes.load(Ordering::SeqCst), 1);

    let BoardReply::BrowserAction { result: r2_still } = svc
        .handle_board_call(
            &w2,
            &proj,
            BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
        )
        .unwrap()
    else {
        panic!("expected BrowserAction");
    };
    assert_eq!(r2_still.url.as_deref(), Some("http://127.0.0.1:3002/bravo"));
    assert_eq!(state.starts.lock().unwrap().len(), 2, "worker 2 must NOT have restarted");

    // Idle timeout reaps worker 2's disposable session automatically via background reaper
    // (or immediately when reap_idle_sessions is invoked).
    std::thread::sleep(Duration::from_millis(60));
    let _ = svc.reap_idle_sessions();
    assert_eq!(state.closes.load(Ordering::SeqCst), 2);
}

#[test]
fn interactive_viewer_available_matrix_and_non_linux_viewer_gating() {
    let tmp = tempfile::tempdir().unwrap();
    let empty_bin = tmp.path().join("no-xvnc");
    std::fs::create_dir_all(&empty_bin).unwrap();
    let fake_xvnc = tmp.path().join("fake-xvnc");
    std::fs::write(&fake_xvnc, "stub-xvnc").unwrap();

    let headless_no_xvnc = Env::from_pairs([
        ("HOME", tmp.path().to_string_lossy().as_ref()),
        ("PATH", empty_bin.to_string_lossy().as_ref()),
    ]);
    let headless_with_xvnc = Env::from_pairs([
        ("HOME", tmp.path().to_string_lossy().as_ref()),
        ("PATH", empty_bin.to_string_lossy().as_ref()),
        ("CF4_XVNC_BIN", fake_xvnc.to_string_lossy().as_ref()),
    ]);
    let desktop_x11_with_xvnc = Env::from_pairs([
        ("HOME", tmp.path().to_string_lossy().as_ref()),
        ("PATH", empty_bin.to_string_lossy().as_ref()),
        ("DISPLAY", ":0"),
        ("CF4_XVNC_BIN", fake_xvnc.to_string_lossy().as_ref()),
    ]);
    let desktop_wayland_with_xvnc = Env::from_pairs([
        ("HOME", tmp.path().to_string_lossy().as_ref()),
        ("PATH", empty_bin.to_string_lossy().as_ref()),
        ("WAYLAND_DISPLAY", "wayland-0"),
        ("CF4_XVNC_BIN", fake_xvnc.to_string_lossy().as_ref()),
    ]);

    assert!(!interactive_viewer_available("macos", &headless_with_xvnc));
    assert!(!interactive_viewer_available("windows", &headless_with_xvnc));
    assert!(!interactive_viewer_available("linux", &desktop_x11_with_xvnc));
    assert!(!interactive_viewer_available("linux", &desktop_wayland_with_xvnc));
    assert!(!interactive_viewer_available("linux", &headless_no_xvnc));
    assert!(interactive_viewer_available("linux", &headless_with_xvnc));

    // BrowserViewerStart refuses Idle projects (`viewer-not-awaiting-login`) AND refuses
    // non-headless Linux / non-Linux hosts (`viewer-unavailable`) once AwaitingLogin!
    let (mock, _) = MockEngine::new();
    let svc = BrowserService::with_engine(Arc::new(mock))
        .with_env(desktop_x11_with_xvnc.clone())
        .with_browser_root(tmp.path().join("browser"));
    let (tx, _rx) = tokio::sync::mpsc::channel(4);
    let owner = ViewerOwner { conn_id: 1, event_tx: tx };
    let idle_resp = svc.handle_host_request(
        HostRequest::BrowserViewerStart { cols: Some(800), rows: Some(600) },
        &test_identity("linux"),
        &desktop_x11_with_xvnc,
        Some(owner.clone()),
    );
    assert!(
        matches!(idle_resp, HostResponse::Error { ref code, .. } if code == "viewer-not-awaiting-login"),
        "{idle_resp:?}"
    );
    let _ = svc.handle_host_request(
        HostRequest::BrowserAuthOpen { url: None },
        &test_identity("linux"),
        &desktop_x11_with_xvnc,
        Some(owner.clone()),
    );
    let desktop_linux_resp = svc.handle_host_request(
        HostRequest::BrowserViewerStart { cols: Some(800), rows: Some(600) },
        &test_identity("linux"),
        &desktop_x11_with_xvnc,
        Some(owner.clone()),
    );
    assert!(
        matches!(desktop_linux_resp, HostResponse::Error { ref code, .. } if code == "viewer-unavailable"),
        "{desktop_linux_resp:?}"
    );
    let mac_resp = svc.handle_host_request(
        HostRequest::BrowserViewerStart { cols: Some(800), rows: Some(600) },
        &test_identity("macos"),
        &headless_with_xvnc,
        Some(owner),
    );
    assert!(matches!(mac_resp, HostResponse::Error { ref code, .. } if code == "viewer-unavailable"), "{mac_resp:?}");
}

#[test]
fn cleanup_pending_retains_handles_blocks_resume_clear_and_retries_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let browser_root = tmp.path().join("browser");
    let (mock, state) = MockEngine::new();
    let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("TERM_PROGRAM", "iTerm.app")]);
    let identity = test_identity("macos");
    let svc = BrowserService::with_engine(Arc::new(mock)).with_env(env.clone()).with_browser_root(browser_root.clone());

    let opened = svc.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &identity, &env, None);
    assert!(
        matches!(opened, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin)
    );
    let profile_dir = browser_root.join("host-profile");
    std::fs::write(profile_dir.join("cookies.db"), b"keep-until-closed").unwrap();

    // Next 3 close attempts return CleanupPending -> handles MUST be retained, never dropped!
    // Trigger Stop first (which forces close on the manual handle), then verify Resume and Clear
    // both observe the retained pending handle (note: drain_host_auth_with_retention re-sweeps too,
    // so set count high enough to span Stop + Resume + Clear before succeeding on retry!).
    state.close_pending_count.store(6, Ordering::SeqCst);

    let stop_pending = svc.handle_host_request(HostRequest::BrowserAuthStop, &identity, &env, None);
    assert!(
        matches!(stop_pending, HostResponse::Error { ref code, .. } if code == "browser-cleanup-pending"),
        "{stop_pending:?}"
    );
    assert_eq!(state.closes.load(Ordering::SeqCst), 0);

    let resume_pending = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
    assert!(
        matches!(resume_pending, HostResponse::Error { ref code, .. } if code == "browser-cleanup-pending"),
        "{resume_pending:?}"
    );
    assert_eq!(state.closes.load(Ordering::SeqCst), 0);

    let clear_pending = svc.handle_host_request(HostRequest::BrowserAuthClear, &identity, &env, None);
    assert!(
        matches!(clear_pending, HostResponse::Error { ref code, .. } if code == "browser-cleanup-pending"),
        "{clear_pending:?}"
    );
    assert!(profile_dir.join("cookies.db").is_file(), "Clear MUST NOT delete profile while cleanup is pending!");

    // Next attempt succeeds on the RETAINED session handle!
    let stop_ok = svc.handle_host_request(HostRequest::BrowserAuthStop, &identity, &env, None);
    assert!(
        matches!(stop_ok, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Stopped),
        "{stop_ok:?}"
    );
    assert_eq!(state.closes.load(Ordering::SeqCst), 1, "retained session handle must be closed on retry");
    assert!(profile_dir.join("cookies.db").is_file(), "Stop must preserve saved profile");

    let clear_ok = svc.handle_host_request(HostRequest::BrowserAuthClear, &identity, &env, None);
    assert!(
        matches!(clear_ok, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Idle),
        "{clear_ok:?}"
    );
    assert!(!profile_dir.exists());

    // Also prove CloseSession pending honesty on BOTH Isolated and Authenticated targets!
    let proj = test_project(1, "demo");
    let worker = test_worker(10, 1, "w1", Some(100));
    assert!(svc
        .handle_board_call(
            &worker,
            &proj,
            BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
        )
        .is_ok());
    state.close_pending_count.store(1, Ordering::SeqCst);
    let iso_close_pending = svc.handle_board_call(
        &worker,
        &proj,
        BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::CloseSession },
    );
    assert!(
        matches!(iso_close_pending, Err(BoardError::Refused(_))),
        "CloseSession on Isolated must NOT return ok: true when cleanup is pending: {iso_close_pending:?}"
    );
    let closes_before_iso_retry = state.closes.load(Ordering::SeqCst);
    assert!(svc.stop_member_sessions(10, Some(100)) >= 1);
    assert_eq!(state.closes.load(Ordering::SeqCst), closes_before_iso_retry + 1);

    // Authenticated CloseSession pending honesty:
    let _ = svc.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &identity, &env, None);
    let _ = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
    assert!(svc
        .handle_board_call(
            &worker,
            &proj,
            BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
        )
        .is_ok());
    let closes_before_auth_close = state.closes.load(Ordering::SeqCst);
    state.close_pending_count.store(1, Ordering::SeqCst);
    let auth_close_pending = svc.handle_board_call(
        &worker,
        &proj,
        BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::CloseSession },
    );
    assert!(
        matches!(auth_close_pending, Err(BoardError::Refused(_))),
        "CloseSession on Authenticated must NOT return ok: true when cleanup is pending: {auth_close_pending:?}"
    );
    assert_eq!(state.closes.load(Ordering::SeqCst), closes_before_auth_close);
    let retry_stop = svc.handle_host_request(HostRequest::BrowserAuthStop, &identity, &env, None);
    assert!(matches!(retry_stop, HostResponse::BrowserAuth { .. }), "{retry_stop:?}");
    assert_eq!(state.closes.load(Ordering::SeqCst), closes_before_auth_close + 1);
}

#[test]
fn per_run_capability_gate_and_scoped_authenticated_ownership() {
    let counsel = test_counsel(99, 1);
    let w1 = test_worker(10, 1, "w1", Some(100));
    let w2 = test_worker(20, 1, "w2", Some(200));

    // 1. Per-run launched effective BrowserUse gate:
    assert!(matches!(
        BrowserService::authorize_member_effective_browser(&counsel, Some(HarnessEffectiveIntegration::ConsensFlow)),
        Err(BoardError::NotAllowed(_))
    ));
    assert!(matches!(BrowserService::authorize_member_effective_browser(&w1, None), Err(BoardError::Refused(_))));
    assert!(matches!(
        BrowserService::authorize_member_effective_browser(&w1, Some(HarnessEffectiveIntegration::None)),
        Err(BoardError::Refused(_))
    ));
    assert!(matches!(
        BrowserService::authorize_member_effective_browser(&w1, Some(HarnessEffectiveIntegration::Native)),
        Err(BoardError::Refused(_))
    ));
    assert!(
        BrowserService::authorize_member_effective_browser(&w1, Some(HarnessEffectiveIntegration::ConsensFlow)).is_ok()
    );
    assert!(BrowserService::authorize_member_effective_browser(&Caller::Person, None).is_ok());

    // 2. Scoped (member_id, task_id) ownership on ControlledPersistent session:
    let tmp = tempfile::tempdir().unwrap();
    let browser_root = tmp.path().join("browser");
    let (mock, state) = MockEngine::new();
    let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("TERM_PROGRAM", "iTerm.app")]);
    let identity = test_identity("macos");
    let svc = BrowserService::with_engine(Arc::new(mock)).with_env(env.clone()).with_browser_root(browser_root);
    let proj = test_project(1, "project-a");

    let _ = svc.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &identity, &env, None);
    let resumed = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
    assert!(
        matches!(resumed, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated)
    );

    // Worker 1 opens the authenticated session.
    let w1_open = svc.handle_board_call(
        &w1,
        &proj,
        BoardCall::BrowserRun {
            target: BrowserTarget::Authenticated,
            action: BrowserAction::Open {
                url: "https://app.example.test/home".to_owned(),
                viewport: None,
                color_scheme: None,
            },
        },
    );
    assert!(matches!(w1_open, Ok(BoardReply::BrowserAction { result }) if result.ok));
    let starts_after_w1 = state.starts.lock().unwrap().len();

    // Worker 2 on the same project MUST be refused both Inspect AND CloseSession!
    let w2_inspect = svc.handle_board_call(
        &w2,
        &proj,
        BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
    );
    assert!(
        matches!(w2_inspect, Err(BoardError::Refused(ref msg)) if msg.contains("another active run")),
        "{w2_inspect:?}"
    );
    let w2_close = svc.handle_board_call(
        &w2,
        &proj,
        BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::CloseSession },
    );
    assert!(
        matches!(w2_close, Err(BoardError::Refused(ref msg)) if msg.contains("another active run")),
        "{w2_close:?}"
    );

    // Worker 1's session is still alive and unaffected (no restart occurred).
    let w1_still = svc.handle_board_call(
        &w1,
        &proj,
        BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
    );
    assert!(matches!(w1_still, Ok(BoardReply::BrowserAction { result }) if result.ok));
    assert_eq!(state.starts.lock().unwrap().len(), starts_after_w1);

    // Once Worker 1 explicitly closes its session, Worker 2 can acquire a fresh authenticated session.
    let w1_close = svc.handle_board_call(
        &w1,
        &proj,
        BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::CloseSession },
    );
    assert!(w1_close.is_ok());
    let w2_ok = svc.handle_board_call(
        &w2,
        &proj,
        BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
    );
    assert!(matches!(w2_ok, Ok(BoardReply::BrowserAction { result }) if result.ok));
}

#[test]
fn authenticated_mode_strict_redaction_blocks_otp_query_fragment_and_console() {
    let tmp = tempfile::tempdir().unwrap();
    let (mock, state) = MockEngine::new();
    let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("TERM_PROGRAM", "iTerm.app")]);
    let identity = test_identity("macos");
    let svc =
        BrowserService::with_engine(Arc::new(mock)).with_env(env.clone()).with_browser_root(tmp.path().join("browser"));
    let proj = test_project(1, "auth-redact");
    let worker = test_worker(10, 1, "w1", Some(100));

    let _ = svc.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &identity, &env, None);
    let _ = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);

    state.fail_auth_with_otp_canaries.store(true, Ordering::SeqCst);
    let BoardReply::BrowserAction { result } = svc
        .handle_board_call(
            &worker,
            &proj,
            BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
        )
        .unwrap()
    else {
        panic!("expected BrowserAction");
    };
    assert!(!result.ok);
    assert_eq!(result.url.as_deref(), Some("https://app.example.test/otp/[redacted]"));
    let failure = result.failure.as_ref().expect("expected failure diagnostics");
    assert!(failure.console_errors.is_empty(), "authenticated mode must suppress console_errors: {failure:?}");
    assert_eq!(failure.failed_requests, vec!["500 POST https://app.example.test/otp/[redacted]"]);

    let json = serde_json::to_string(&result).unwrap();
    for forbidden in ["526372", "654321", "OAUTH_CODE_CANARY", "FRAG_CANARY", "SECRET_B", "Authorization"] {
        assert!(!json.contains(forbidden), "authenticated canary {forbidden} leaked: {json}");
    }

    // Raw vendor error returned by engine in authenticated mode MUST be replaced with a fixed safe message!
    *state.fail_next_perform_err.lock().unwrap() =
        Some(BrowserEngineError::Internal("VENDOR_ERR_SECRET selectTab raw crash".to_owned()));
    let err = svc
        .handle_board_call(
            &worker,
            &proj,
            BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
        )
        .unwrap_err();
    let msg = err.to_string();
    assert!(!msg.contains("VENDOR_ERR_SECRET"), "raw vendor error leaked in authenticated mode: {msg}");
    assert!(msg.contains("authenticated browser action failed"), "{msg}");
}

#[test]
fn authenticated_encoded_path_tokens_and_chained_markers_redacted() {
    // 1. Percent-encoded base64 token `/invite/Q2FuYXJ5VGlja2V0MTIzNA%3D%3D` in url & failed_requests!
    let encoded_res = sanitize_action_result(
        BrowserActionResult {
            ok: false,
            target: BrowserTarget::Authenticated,
            tab_ref: Some("tab-1".to_owned()),
            open_tabs: vec!["tab-1".to_owned()],
            url: Some(
                "https://example.test/invite/Q2FuYXJ5VGlja2V0MTIzNA%3D%3D?code=CanaryQuery#CanaryFrag".to_owned(),
            ),
            title: None,
            observation: "Opened https://example.test/invite/Q2FuYXJ5VGlja2V0MTIzNA%3D%3D".to_owned(),
            failure: Some(BrowserFailureDiagnostics {
                failing_step: "open".to_owned(),
                console_errors: Vec::new(),
                failed_requests: vec!["403 GET https://example.test/invite/Q2FuYXJ5VGlja2V0MTIzNA%3D%3D?x=1".to_owned()],
                dom_changes: Vec::new(),
            }),
        },
        BrowserTarget::Authenticated,
        &[],
    );
    assert_eq!(encoded_res.url.as_deref(), Some("https://example.test/invite/[redacted]"));
    assert_eq!(
        encoded_res.failure.as_ref().unwrap().failed_requests,
        vec!["403 GET https://example.test/invite/[redacted]"]
    );
    let encoded_json = serde_json::to_string(&encoded_res).unwrap();
    for forbidden in ["Q2FuYXJ5VGlja2V0MTIzNA", "%3D", "CanaryQuery", "CanaryFrag"] {
        assert!(!encoded_json.contains(forbidden), "encoded token {forbidden} leaked: {encoded_json}");
    }

    // 2. Chained sensitive markers `/auth/callback/AbC123` MUST redact `AbC123`!
    let chained_res = sanitize_action_result(
        BrowserActionResult {
            ok: false,
            target: BrowserTarget::Authenticated,
            tab_ref: Some("tab-1".to_owned()),
            open_tabs: vec!["tab-1".to_owned()],
            url: Some("https://example.test/auth/callback/AbC123".to_owned()),
            title: None,
            observation: "Redirected https://example.test/auth/callback/AbC123".to_owned(),
            failure: Some(BrowserFailureDiagnostics {
                failing_step: "open".to_owned(),
                console_errors: Vec::new(),
                failed_requests: vec!["401 GET https://example.test/auth/callback/AbC123".to_owned()],
                dom_changes: Vec::new(),
            }),
        },
        BrowserTarget::Authenticated,
        &[],
    );
    assert_eq!(chained_res.url.as_deref(), Some("https://example.test/auth/callback/[redacted]"));
    assert_eq!(
        chained_res.failure.as_ref().unwrap().failed_requests,
        vec!["401 GET https://example.test/auth/callback/[redacted]"]
    );
    let chained_json = serde_json::to_string(&chained_res).unwrap();
    assert!(!chained_json.contains("AbC123"), "chained marker secret leaked: {chained_json}");

    // 3. Malformed percent-escape fails closed to `[redacted]`.
    let bad_pct = sanitize_action_result(
        BrowserActionResult {
            ok: true,
            target: BrowserTarget::Authenticated,
            tab_ref: None,
            open_tabs: Vec::new(),
            url: Some("https://example.test/invite/%ZZsecret".to_owned()),
            title: None,
            observation: String::new(),
            failure: None,
        },
        BrowserTarget::Authenticated,
        &[],
    );
    assert_eq!(bad_pct.url.as_deref(), Some("https://example.test/invite/[redacted]"));
}

#[test]
fn close_reservation_prevents_auth_open_from_bypassing_in_flight_close_session() {
    let tmp = tempfile::tempdir().unwrap();
    let (mock, state) = MockEngine::new();
    let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("TERM_PROGRAM", "iTerm.app")]);
    let identity = test_identity("macos");
    let svc = Arc::new(
        BrowserService::with_engine(Arc::new(mock)).with_env(env.clone()).with_browser_root(tmp.path().join("browser")),
    );
    let proj = test_project(1, "close-race-proj");
    let worker = test_worker(10, 1, "w1", Some(100));

    // Open -> Resume -> start ControlledPersistent session.
    let _ = svc.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &identity, &env, None);
    let _ = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
    assert!(svc
        .handle_board_call(
            &worker,
            &proj,
            BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
        )
        .is_ok());

    // Pause CloseSession inside `close()` while returning CleanupPending twice (once on CloseSession,
    // once on AuthOpen's post-drain re-sweep). AuthOpen MUST wait via `StartGate::reserve_close`,
    // detect `pending_cleanup`, return `browser-cleanup-pending`, and NEVER launch ManualOnly!
    let manual_starts_before =
        state.starts.lock().unwrap().iter().filter(|r| r.mode == BrowserLaunchMode::ManualOnly).count();
    state.close_pending_count.store(2, Ordering::SeqCst);

    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
    let release_rx = Arc::new(Mutex::new(release_rx));
    *state.close_hook.lock().unwrap() = Some(Arc::new(move |req: &BrowserLaunchRequest| {
        if req.mode == BrowserLaunchMode::ControlledPersistent {
            if let Some(tx) = entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
                let _ = release_rx.lock().unwrap().recv_timeout(Duration::from_secs(3));
            }
        }
    }));

    let svc_close = Arc::clone(&svc);
    let proj_close = proj.clone();
    let w_close = worker.clone();
    let close_handle = std::thread::spawn(move || {
        svc_close.handle_board_call(
            &w_close,
            &proj_close,
            BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::CloseSession },
        )
    });

    entered_rx.recv_timeout(Duration::from_secs(2)).expect("CloseSession must enter close_hook");
    let svc_open = Arc::clone(&svc);
    let env_open = env.clone();
    let id_open = identity.clone();
    let open_handle = std::thread::spawn(move || {
        svc_open.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &id_open, &env_open, None)
    });
    std::thread::sleep(Duration::from_millis(60));
    let _ = release_tx.send(());

    let close_res = close_handle.join().unwrap();
    let open_res = open_handle.join().unwrap();
    assert!(matches!(close_res, Err(BoardError::Refused(_))), "{close_res:?}");
    assert!(
        matches!(open_res, HostResponse::Error { ref code, .. } if code == "browser-cleanup-pending"),
        "AuthOpen must wait for in-flight CloseSession and catch pending_cleanup: {open_res:?}"
    );
    let manual_starts_after =
        state.starts.lock().unwrap().iter().filter(|r| r.mode == BrowserLaunchMode::ManualOnly).count();
    assert_eq!(
        manual_starts_after, manual_starts_before,
        "AuthOpen must NEVER launch ManualOnly while CloseSession is CleanupPending!"
    );

    // Retry Stop now succeeds on the retained controlled handle!
    *state.close_hook.lock().unwrap() = None;
    let stop_ok = svc.handle_host_request(HostRequest::BrowserAuthStop, &identity, &env, None);
    assert!(matches!(stop_ok, HostResponse::BrowserAuth { .. }), "{stop_ok:?}");
}

#[test]
fn isolated_close_session_retry_stays_refused_while_cleanup_pending() {
    let tmp = tempfile::tempdir().unwrap();
    let (mock, state) = MockEngine::new();
    let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref())]);
    let svc = BrowserService::with_engine(Arc::new(mock)).with_env(env).with_browser_root(tmp.path().join("browser"));
    let proj = test_project(1, "iso-retry");
    let worker = test_worker(10, 1, "w1", Some(100));

    assert!(svc
        .handle_board_call(
            &worker,
            &proj,
            BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
        )
        .is_ok());

    state.close_pending_count.store(2, Ordering::SeqCst);

    // Call #1 -> Refused (cleanup pending, handle retained in pending_disposable_cleanup).
    let c1 = svc.handle_board_call(
        &worker,
        &proj,
        BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::CloseSession },
    );
    assert!(matches!(c1, Err(BoardError::Refused(_))), "1st CloseSession must be refused: {c1:?}");
    assert_eq!(state.closes.load(Ordering::SeqCst), 0);

    // Call #2 -> STILL Refused (MUST NOT report ok: true while pending close remains!).
    let c2 = svc.handle_board_call(
        &worker,
        &proj,
        BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::CloseSession },
    );
    assert!(matches!(c2, Err(BoardError::Refused(_))), "2nd CloseSession must ALSO be refused: {c2:?}");
    assert_eq!(state.closes.load(Ordering::SeqCst), 0);

    // Call #3 -> succeeds once close() returns Closed!
    let c3 = svc.handle_board_call(
        &worker,
        &proj,
        BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::CloseSession },
    );
    assert!(
        matches!(c3, Ok(BoardReply::BrowserAction { ref result }) if result.ok),
        "3rd CloseSession must succeed: {c3:?}"
    );
    assert_eq!(state.closes.load(Ordering::SeqCst), 1);
}

#[test]
fn start_gate_post_drain_resweep_catches_late_cleanup_pending_diagnostic() {
    let tmp = tempfile::tempdir().unwrap();
    let (mock, state) = MockEngine::new();
    let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("TERM_PROGRAM", "iTerm.app")]);
    let identity = test_identity("macos");
    let svc = Arc::new(
        BrowserService::with_engine(Arc::new(mock)).with_env(env.clone()).with_browser_root(tmp.path().join("browser")),
    );
    let proj = test_project(1, "resweep-proj");
    let worker = test_worker(10, 1, "w1", Some(100));

    // Exact race scenario: diagnostic close returns CleanupPending twice (once on self-close, once
    // on AuthOpen's post-drain re-sweep). AuthOpen MUST detect it, return `browser-cleanup-pending`,
    // and NEVER launch ManualOnly!
    state.close_pending_count.store(2, Ordering::SeqCst);

    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
    let release_rx = Arc::new(Mutex::new(release_rx));
    *state.start_hook.lock().unwrap() = Some(Arc::new(move |req: &BrowserLaunchRequest| {
        if req.mode == BrowserLaunchMode::Disposable {
            if let Some(tx) = entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
                let _ = release_rx.lock().unwrap().recv_timeout(Duration::from_secs(3));
            }
        }
    }));

    let svc_diag = Arc::clone(&svc);
    let proj_diag = proj.clone();
    let w_diag = worker.clone();
    let diag_handle = std::thread::spawn(move || {
        svc_diag.handle_board_call(
            &w_diag,
            &proj_diag,
            BoardCall::BrowserDiagnose {
                target: BrowserTarget::Isolated,
                kind: BrowserDiagnosticKind::InternalTraceMetrics,
                url: Some("http://127.0.0.1:3000/resweep".to_owned()),
            },
        )
    });

    entered_rx.recv_timeout(Duration::from_secs(2)).expect("diagnostic start must enter hook");
    let svc_open = Arc::clone(&svc);
    let env_open = env.clone();
    let id_open = identity.clone();
    let open_handle = std::thread::spawn(move || {
        svc_open.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &id_open, &env_open, None)
    });
    std::thread::sleep(Duration::from_millis(60));
    let _ = release_tx.send(());

    let diag_res = diag_handle.join().unwrap();
    let open_res = open_handle.join().unwrap();
    assert!(matches!(diag_res, Err(BoardError::Refused(_))), "{diag_res:?}");
    assert_eq!(state.diagnose_calls.load(Ordering::SeqCst), 0);
    assert!(
        matches!(open_res, HostResponse::Error { ref code, .. } if code == "browser-cleanup-pending"),
        "AuthOpen post-drain re-sweep must catch CleanupPending diagnostic: {open_res:?}"
    );
    let launched_manual = state.starts.lock().unwrap().iter().any(|r| r.mode == BrowserLaunchMode::ManualOnly);
    assert!(!launched_manual, "AuthOpen must NEVER launch ManualOnly when a late diagnostic is CleanupPending!");

    // Subsequent Stop retries the retained diagnostic handle (count is now 0) and closes it cleanly!
    let stop_res = svc.handle_host_request(HostRequest::BrowserAuthStop, &identity, &env, None);
    assert!(matches!(stop_res, HostResponse::BrowserAuth { .. }), "{stop_res:?}");
    assert_eq!(state.closes.load(Ordering::SeqCst), 1);
}

#[test]
fn start_gate_fences_in_flight_diagnostic_and_authenticated_starts() {
    let tmp = tempfile::tempdir().unwrap();
    let (mock, state) = MockEngine::new();
    let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("TERM_PROGRAM", "iTerm.app")]);
    let identity = test_identity("macos");
    let svc = Arc::new(
        BrowserService::with_engine(Arc::new(mock)).with_env(env.clone()).with_browser_root(tmp.path().join("browser")),
    );
    let proj = test_project(1, "race-proj");
    let worker = test_worker(10, 1, "w1", Some(100));

    // Case 1: Pause BrowserDiagnose inside engine.start while BrowserAuthOpen bumps the StartGate!
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
    let release_rx = Arc::new(Mutex::new(release_rx));
    *state.start_hook.lock().unwrap() = Some(Arc::new(move |req: &BrowserLaunchRequest| {
        if req.mode == BrowserLaunchMode::Disposable {
            if let Some(tx) = entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
                let _ = release_rx.lock().unwrap().recv_timeout(Duration::from_secs(3));
            }
        }
    }));

    let svc_diag = Arc::clone(&svc);
    let proj_diag = proj.clone();
    let w_diag = worker.clone();
    let diag_handle = std::thread::spawn(move || {
        svc_diag.handle_board_call(
            &w_diag,
            &proj_diag,
            BoardCall::BrowserDiagnose {
                target: BrowserTarget::Isolated,
                kind: BrowserDiagnosticKind::InternalTraceMetrics,
                url: Some("http://127.0.0.1:3000/race".to_owned()),
            },
        )
    });

    entered_rx.recv_timeout(Duration::from_secs(2)).expect("diagnostic start must enter hook");
    let svc_open = Arc::clone(&svc);
    let env_open = env.clone();
    let id_open = identity.clone();
    let open_handle = std::thread::spawn(move || {
        svc_open.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &id_open, &env_open, None)
    });
    // Give BrowserAuthOpen a moment to bump the fence before releasing the paused diagnostic start.
    std::thread::sleep(Duration::from_millis(60));
    let _ = release_tx.send(());

    let diag_res = diag_handle.join().unwrap();
    let open_res = open_handle.join().unwrap();
    assert!(matches!(diag_res, Err(BoardError::Refused(_))), "raced diagnostic must be refused: {diag_res:?}");
    assert_eq!(state.diagnose_calls.load(Ordering::SeqCst), 0, "raced diagnostic must NEVER run diagnose()");
    assert!(state.closes.load(Ordering::SeqCst) >= 1, "raced diagnostic session must self-close");
    assert!(
        matches!(open_res, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
        "{open_res:?}"
    );

    // Case 2: Pause ControlledPersistent start while BrowserAuthOpen bumps the fence!
    *state.start_hook.lock().unwrap() = None;
    let resumed = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
    assert!(
        matches!(resumed, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated)
    );

    let (entered_tx2, entered_rx2) = std::sync::mpsc::channel::<()>();
    let (release_tx2, release_rx2) = std::sync::mpsc::channel::<()>();
    let entered_tx2 = Arc::new(Mutex::new(Some(entered_tx2)));
    let release_rx2 = Arc::new(Mutex::new(release_rx2));
    *state.start_hook.lock().unwrap() = Some(Arc::new(move |req: &BrowserLaunchRequest| {
        if req.mode == BrowserLaunchMode::ControlledPersistent {
            if let Some(tx) = entered_tx2.lock().unwrap().take() {
                let _ = tx.send(());
                let _ = release_rx2.lock().unwrap().recv_timeout(Duration::from_secs(3));
            }
        }
    }));

    let svc_auth = Arc::clone(&svc);
    let proj_auth = proj.clone();
    let w_auth = worker.clone();
    let auth_handle = std::thread::spawn(move || {
        svc_auth.handle_board_call(
            &w_auth,
            &proj_auth,
            BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
        )
    });

    entered_rx2.recv_timeout(Duration::from_secs(2)).expect("auth start must enter hook");
    let svc_open2 = Arc::clone(&svc);
    let env_open2 = env.clone();
    let id_open2 = identity.clone();
    let open_handle2 = std::thread::spawn(move || {
        svc_open2.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &id_open2, &env_open2, None)
    });
    std::thread::sleep(Duration::from_millis(60));
    let _ = release_tx2.send(());

    let auth_res = auth_handle.join().unwrap();
    let open_res2 = open_handle2.join().unwrap();
    assert!(matches!(auth_res, Err(BoardError::Refused(_))), "raced auth launch must be refused: {auth_res:?}");
    assert_eq!(state.perform_calls.load(Ordering::SeqCst), 0, "raced auth session must NEVER run perform()");
    assert!(
        matches!(open_res2, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
        "{open_res2:?}"
    );
}

#[test]
fn background_reaper_automatically_reaps_idle_disposable_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let (mock, state) = MockEngine::new();
    let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref())]);
    let svc = BrowserService::with_engine(Arc::new(mock))
        .with_env(env)
        .with_browser_root(tmp.path().join("browser"))
        .with_idle_timeout(Duration::from_millis(40));

    let proj = test_project(1, "reap-auto");
    let w1 = test_worker(10, 1, "w1", Some(100));
    let res = svc.handle_board_call(
        &w1,
        &proj,
        BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
    );
    assert!(res.is_ok());
    assert_eq!(state.closes.load(Ordering::SeqCst), 0);

    // Do NOT call svc.reap_idle_sessions() manually: the Condvar background reaper MUST reap it!
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while state.closes.load(Ordering::SeqCst) == 0 {
        assert!(std::time::Instant::now() < deadline, "background reaper did not close idle disposable session");
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(state.closes.load(Ordering::SeqCst), 1);
}

#[test]
fn diagnostics_cleanup_pending_surfaces_warning_and_retains_handle() {
    let tmp = tempfile::tempdir().unwrap();
    let (mock, state) = MockEngine::new();
    let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("TERM_PROGRAM", "iTerm.app")]);
    let identity = test_identity("macos");
    let svc =
        BrowserService::with_engine(Arc::new(mock)).with_env(env.clone()).with_browser_root(tmp.path().join("browser"));
    let proj = test_project(1, "diag-pending");
    let worker = test_worker(10, 1, "w1", Some(100));

    // First close() returns CleanupPending; second close() returns Closed.
    state.close_pending_count.store(1, Ordering::SeqCst);
    let BoardReply::BrowserDiagnostic { result } = svc
        .handle_board_call(
            &worker,
            &proj,
            BoardCall::BrowserDiagnose {
                target: BrowserTarget::Isolated,
                kind: BrowserDiagnosticKind::InternalTraceMetrics,
                url: Some("http://127.0.0.1:3000/perf".to_owned()),
            },
        )
        .unwrap()
    else {
        panic!("expected BrowserDiagnostic");
    };
    assert!(!result.ok, "CleanupPending during diagnostic teardown must set ok = false");
    assert!(
        result.issues.iter().any(|i| i.contains("teardown incomplete")),
        "expected teardown warning in issues: {:?}",
        result.issues
    );
    assert_eq!(state.closes.load(Ordering::SeqCst), 0);

    // Subsequent BrowserAuthStop retries the retained diagnostic handle and closes it cleanly!
    let stop_res = svc.handle_host_request(HostRequest::BrowserAuthStop, &identity, &env, None);
    assert!(matches!(stop_res, HostResponse::BrowserAuth { .. }), "{stop_res:?}");
    assert_eq!(state.closes.load(Ordering::SeqCst), 1, "retained diagnostic handle must close on Stop retry");
}

#[test]
fn structured_failure_diagnostics_and_secret_canary_scrubbing() {
    let tmp = tempfile::tempdir().unwrap();
    let (mock, state) = MockEngine::new();
    let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref())]);
    let svc = BrowserService::with_engine(Arc::new(mock)).with_env(env).with_browser_root(tmp.path().join("browser"));
    let proj = test_project(1, "demo");
    let worker = test_worker(10, 1, "w1", Some(100));

    // 1. Fill secret canary MUST be scrubbed even if the engine echoes it.
    let fill_secret = "CANARY_FILL_PASSWORD_111";
    let BoardReply::BrowserAction { result: fill_res } = svc
        .handle_board_call(
            &worker,
            &proj,
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::Fill { element_ref: "el-1-1".to_owned(), value: fill_secret.to_owned() },
            },
        )
        .unwrap()
    else {
        panic!("expected BrowserAction");
    };
    assert!(!fill_res.observation.contains(fill_secret), "Fill secret leaked: {}", fill_res.observation);

    // 2. Failure diagnostics carry structured fields with ZERO leaked canary secrets or CDP URLs.
    state.fail_next_with_canaries.store(true, Ordering::SeqCst);
    let BoardReply::BrowserAction { result: fail_res } = svc
        .handle_board_call(
            &worker,
            &proj,
            BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
        )
        .unwrap()
    else {
        panic!("expected BrowserAction");
    };
    assert!(!fail_res.ok);
    let failure = fail_res.failure.as_ref().expect("must return BrowserFailureDiagnostics");
    assert!(!failure.failing_step.is_empty());
    assert_eq!(failure.console_errors.len(), 1);
    assert_eq!(failure.failed_requests.len(), 1);
    assert_eq!(failure.dom_changes.len(), 1);

    let serialized = serde_json::to_string(&fail_res).unwrap();
    for canary in [
        "CANARY_USERPASS",
        "CANARY_QTOK_777",
        "CANARY_FRAG_666",
        "CANARY_CDP_555",
        "CANARY_BEARER_888",
        "CANARY_COOKIE_999",
        "CANARY_EXT_444",
        "CANARY_PWD_333",
        "CANARY_ACC_222",
        "ws://127.0.0.1:9222",
        "--user-data-dir=/tmp/secret",
    ] {
        assert!(!serialized.contains(canary), "secret canary {canary} leaked in BrowserActionResult: {serialized}");
    }

    // Verify sanitize_action_result strips ALL query parameters on Authenticated target.
    let auth_res = sanitize_action_result(
        BrowserActionResult {
            ok: true,
            target: BrowserTarget::Authenticated,
            tab_ref: None,
            open_tabs: Vec::new(),
            url: Some("https://portal.example.test/home?safe=visible&code=secret#frag".to_owned()),
            title: None,
            observation: sanitize_text("Bearer supersecret", 128),
            failure: None,
        },
        BrowserTarget::Authenticated,
        &[],
    );
    assert_eq!(auth_res.url.as_deref(), Some("https://portal.example.test/home"));
    assert!(!auth_res.observation.contains("supersecret"));
}

#[test]
fn full_browser_auth_lifecycle_host_shared_profile_exclusivity_and_diagnostics_rules() {
    let tmp = tempfile::tempdir().unwrap();
    let browser_root = tmp.path().join("browser");
    let (mock, state) = MockEngine::new();
    let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("TERM_PROGRAM", "iTerm.app")]);
    let identity = test_identity("macos");
    let svc = BrowserService::with_engine(Arc::new(mock)).with_env(env.clone()).with_browser_root(browser_root.clone());

    let proj_a = test_project(1, "project-a");
    let proj_b = test_project(2, "project-b");
    let worker_a = test_worker(10, 1, "w1", Some(100));
    let worker_b = test_worker(20, 2, "w2", Some(200));

    // Legacy `<browser_root>/profiles/<slug>` folders from older builds MUST NEVER be imported or
    // deleted automatically!
    let legacy_dir = browser_root.join("profiles").join("project-a");
    std::fs::create_dir_all(&legacy_dir).unwrap();
    let legacy_cookie = legacy_dir.join("cookies.db");
    std::fs::write(&legacy_cookie, b"legacy-untouched").unwrap();

    // 1. Initial status is Idle (ignoring legacy `profiles/`) with honest host-shared notice.
    let HostResponse::BrowserAuth { session } =
        svc.handle_host_request(HostRequest::BrowserAuthStatus, &identity, &env, None)
    else {
        panic!("expected BrowserAuth");
    };
    assert_eq!(session.state, BrowserAuthState::Idle);
    let notice = session.same_user_notice.as_deref().unwrap_or("");
    assert_eq!(notice, SAME_USER_NOTICE);
    assert!(notice.contains("shared across projects on this host"), "{notice}");
    assert!(notice.contains("same OS user account"), "{notice}");
    assert!(notice.contains("suspends authenticated browser automation"), "{notice}");
    assert!(notice.contains("isolated disposable browser sessions remain available"), "{notice}");

    // Authenticated target refused while Idle.
    let idle_auth = svc.handle_board_call(
        &worker_a,
        &proj_a,
        BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
    );
    assert!(matches!(idle_auth, Err(BoardError::Refused(_))));

    // 2. Bad URL scheme rejected on BrowserAuthOpen before launching anything.
    let bad_open = svc.handle_host_request(
        HostRequest::BrowserAuthOpen { url: Some("file:///etc/passwd".to_owned()) },
        &identity,
        &env,
        None,
    );
    assert!(matches!(bad_open, HostResponse::Error { ref code, .. } if code == "invalid-url"), "{bad_open:?}");

    // 3. BrowserAuthOpen transitions Idle -> AwaitingLogin and launches ManualOnly browser on `<browser_root>/host-profile`.
    let HostResponse::BrowserAuth { session } = svc.handle_host_request(
        HostRequest::BrowserAuthOpen { url: Some("https://app.example.test/login".to_owned()) },
        &identity,
        &env,
        None,
    ) else {
        panic!("expected BrowserAuth");
    };
    assert_eq!(session.state, BrowserAuthState::AwaitingLogin);
    let host_profile = browser_root.join("host-profile");
    assert!(host_profile.is_dir(), "host profile dir must exist under <browser_root>/host-profile");
    std::fs::write(host_profile.join("cookies.db"), b"durable-cookie-fixture").unwrap();

    // During AwaitingLogin: agent Authenticated AND BrowserDiagnose are REFUSED host-wide
    // (on BOTH project-a and project-b!), while BrowserRun(Isolated) STILL WORKS cleanly on BOTH!
    for (w, p) in [(&worker_a, &proj_a), (&worker_b, &proj_b)] {
        let auth_during_login = svc.handle_board_call(
            w,
            p,
            BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
        );
        assert!(matches!(auth_during_login, Err(BoardError::Refused(_))));

        let diag_during_login = svc.handle_board_call(
            w,
            p,
            BoardCall::BrowserDiagnose {
                target: BrowserTarget::Isolated,
                kind: BrowserDiagnosticKind::LighthousePerformanceSeo,
                url: Some("http://127.0.0.1:3000".to_owned()),
            },
        );
        assert!(matches!(diag_during_login, Err(BoardError::Refused(_))));

        let iso_during_login = svc.handle_board_call(
            w,
            p,
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::Open {
                    url: "http://127.0.0.1:3000/preview".to_owned(),
                    viewport: None,
                    color_scheme: None,
                },
            },
        );
        assert!(matches!(iso_during_login, Ok(BoardReply::BrowserAction { result }) if result.ok));
    }

    // 4. BrowserAuthResume closes manual browser, verifies host profile, transitions -> Authenticated.
    let closes_before_resume = state.closes.load(Ordering::SeqCst);
    let HostResponse::BrowserAuth { session } =
        svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None)
    else {
        panic!("expected BrowserAuth");
    };
    assert_eq!(session.state, BrowserAuthState::Authenticated);
    assert_eq!(state.closes.load(Ordering::SeqCst), closes_before_resume + 1, "manual browser must be closed");

    // Agent Authenticated now works on project-a!
    let BoardReply::BrowserAction { result: auth_a } = svc
        .handle_board_call(
            &worker_a,
            &proj_a,
            BoardCall::BrowserRun {
                target: BrowserTarget::Authenticated,
                action: BrowserAction::Open {
                    url: "https://app.example.test/dashboard".to_owned(),
                    viewport: None,
                    color_scheme: None,
                },
            },
        )
        .unwrap()
    else {
        panic!("expected BrowserAction");
    };
    assert!(auth_a.ok && auth_a.target == BrowserTarget::Authenticated);

    // Host-wide single-agent exclusivity: while worker_a on project-a holds ControlledPersistent,
    // worker_b on project-b is refused (`another active run`) and CANNOT share live tabs/session!
    let proj_b_busy = svc.handle_board_call(
        &worker_b,
        &proj_b,
        BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
    );
    assert!(
        matches!(proj_b_busy, Err(BoardError::Refused(ref msg)) if msg.contains("another active run")),
        "concurrent second project must be refused while project-a holds host profile: {proj_b_busy:?}"
    );

    // Once worker_a closes its session, worker_b on project-b acquires a FRESH ControlledPersistent
    // session (distinct session_key, zero inherited tabs) backed by the SAME `<browser_root>/host-profile`!
    assert!(svc
        .handle_board_call(
            &worker_a,
            &proj_a,
            BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::CloseSession },
        )
        .is_ok());
    let BoardReply::BrowserAction { result: auth_b } = svc
        .handle_board_call(
            &worker_b,
            &proj_b,
            BoardCall::BrowserRun {
                target: BrowserTarget::Authenticated,
                action: BrowserAction::Open {
                    url: "https://app.example.test/project-b".to_owned(),
                    viewport: None,
                    color_scheme: None,
                },
            },
        )
        .unwrap()
    else {
        panic!("expected BrowserAction");
    };
    assert!(auth_b.ok && auth_b.target == BrowserTarget::Authenticated);
    assert_ne!(
        auth_a.title, auth_b.title,
        "project-b must launch a fresh ControlledPersistent session, not inherit A's"
    );
    {
        let starts = state.starts.lock().unwrap();
        let auth_starts: Vec<_> = starts.iter().filter(|s| s.mode == BrowserLaunchMode::ControlledPersistent).collect();
        assert_eq!(auth_starts.len(), 2);
        assert_eq!(auth_starts[0].profile_dir.as_deref(), Some(host_profile.as_path()));
        assert_eq!(auth_starts[1].profile_dir.as_deref(), Some(host_profile.as_path()));
        assert_ne!(auth_starts[0].session_key, auth_starts[1].session_key);
    }
    assert!(svc
        .handle_board_call(
            &worker_b,
            &proj_b,
            BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::CloseSession },
        )
        .is_ok());

    // 5. Layer 3 Diagnostics: allowlist works, bad URLs and Authenticated target rejected before spawn,
    //    and child teardown runs on both success and failure!
    let starts_before_bad_diag = state.starts.lock().unwrap().len();
    for bad_url in ["file:///etc/hosts", "chrome://version", "javascript:void(0)", "data:text/plain,x"] {
        let res = svc.handle_board_call(
            &worker_a,
            &proj_a,
            BoardCall::BrowserDiagnose {
                target: BrowserTarget::Isolated,
                kind: BrowserDiagnosticKind::LighthousePerformanceSeo,
                url: Some(bad_url.to_owned()),
            },
        );
        assert!(matches!(res, Err(BoardError::Refused(_))), "bad diagnostic URL {bad_url} must be refused");
    }
    let auth_diag = svc.handle_board_call(
        &worker_a,
        &proj_a,
        BoardCall::BrowserDiagnose {
            target: BrowserTarget::Authenticated,
            kind: BrowserDiagnosticKind::InternalTraceMetrics,
            url: Some("https://app.example.test/dashboard".to_owned()),
        },
    );
    assert!(matches!(auth_diag, Err(BoardError::Refused(_))), "diagnostics must refuse Authenticated target");
    assert_eq!(
        state.starts.lock().unwrap().len(),
        starts_before_bad_diag,
        "rejected diagnostics must never spawn a child"
    );

    let closes_before_diag = state.closes.load(Ordering::SeqCst);
    let BoardReply::BrowserDiagnostic { result: diag_ok } = svc
        .handle_board_call(
            &worker_a,
            &proj_a,
            BoardCall::BrowserDiagnose {
                target: BrowserTarget::Isolated,
                kind: BrowserDiagnosticKind::LighthousePerformanceSeo,
                url: Some("http://127.0.0.1:3000/home?secret=1".to_owned()),
            },
        )
        .unwrap()
    else {
        panic!("expected BrowserDiagnostic");
    };
    assert!(diag_ok.ok);
    assert_eq!(diag_ok.performance_score, Some(96));
    assert_eq!(diag_ok.seo_score, Some(92));
    assert_eq!(diag_ok.url.as_deref(), Some("http://127.0.0.1:3000/home"));
    assert_eq!(state.closes.load(Ordering::SeqCst), closes_before_diag + 1, "diagnostic child must close");

    // Even when diagnostic returns an engine error, child is STILL torn down!
    state.diagnose_should_fail.store(true, Ordering::SeqCst);
    let diag_err = svc.handle_board_call(
        &worker_a,
        &proj_a,
        BoardCall::BrowserDiagnose {
            target: BrowserTarget::Isolated,
            kind: BrowserDiagnosticKind::InternalTraceMetrics,
            url: Some("http://127.0.0.1:3000/home".to_owned()),
        },
    );
    assert!(diag_err.is_err());
    assert_eq!(state.closes.load(Ordering::SeqCst), closes_before_diag + 2, "failed diagnostic child must close");

    // 6. Expiry detected -> transitions to Expired without retrying credentials!
    state.expire_next_auth.store(true, Ordering::SeqCst);
    let BoardReply::BrowserAction { result: exp_res } = svc
        .handle_board_call(
            &worker_a,
            &proj_a,
            BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
        )
        .unwrap()
    else {
        panic!("expected BrowserAction");
    };
    assert!(!exp_res.ok);
    assert_eq!(exp_res.failure.as_ref().map(|f| f.failing_step.as_str()), Some("auth_expired"));

    let HostResponse::BrowserAuth { session: expired_status } =
        svc.handle_host_request(HostRequest::BrowserAuthStatus, &identity, &env, None)
    else {
        panic!("expected BrowserAuth");
    };
    assert_eq!(expired_status.state, BrowserAuthState::Expired);
    // Follow-up Authenticated call is refused while Expired (for BOTH projects!).
    assert!(svc
        .handle_board_call(
            &worker_a,
            &proj_a,
            BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
        )
        .is_err());
    assert!(svc
        .handle_board_call(
            &worker_b,
            &proj_b,
            BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
        )
        .is_err());

    // 7. BrowserAuthStop -> Stopped, saved host profile PRESERVED on disk!
    let HostResponse::BrowserAuth { session: stopped } =
        svc.handle_host_request(HostRequest::BrowserAuthStop, &identity, &env, None)
    else {
        panic!("expected BrowserAuth");
    };
    assert_eq!(stopped.state, BrowserAuthState::Stopped);
    assert!(host_profile.join("cookies.db").is_file(), "Stop MUST preserve saved host profile on disk");

    // 8. BrowserAuthClear -> Idle, `<browser_root>/host-profile` DELETED, legacy `profiles/` untouched!
    let HostResponse::BrowserAuth { session: cleared } =
        svc.handle_host_request(HostRequest::BrowserAuthClear, &identity, &env, None)
    else {
        panic!("expected BrowserAuth");
    };
    assert_eq!(cleared.state, BrowserAuthState::Idle);
    assert!(!host_profile.exists(), "Clear MUST remove saved host profile directory");
    assert_eq!(
        std::fs::read(&legacy_cookie).unwrap(),
        b"legacy-untouched",
        "legacy <browser_root>/profiles/<slug> must NEVER be modified or deleted by Clear"
    );
}

#[test]
fn active_diagnostic_stop_all_retains_cleanup_pending_and_pending_disposable_reserves_start_gate() {
    use super::process::{ActiveDiagnosticRegistry, StartGate};

    // 1. ActiveDiagnosticRegistry::stop_all MUST retain CleanupPending handles!
    let (_mock, state) = MockEngine::new();
    let diag_session: Arc<dyn OwnedBrowserSession> = Arc::new(MockSession {
        launch: BrowserLaunchRequest {
            mode: BrowserLaunchMode::Disposable,
            session_key: "diag-stop-all-1".to_owned(),
            profile_dir: None,
            url: None,
        },
        state: Arc::clone(&state),
        current_url: Mutex::new(None),
        closed: AtomicBool::new(false),
    });
    let registry = ActiveDiagnosticRegistry::default();
    let gate = Arc::new(StartGate::default());
    let _guard = registry.register(1, Some(1), Some(10), diag_session);
    state.close_pending_count.store(1, Ordering::SeqCst);

    assert_eq!(registry.stop_all(1_000, &gate), 0, "CleanupPending diagnostic must not count as closed");
    assert!(registry.has_active(), "stop_all MUST retain CleanupPending diagnostic handle");
    assert_eq!(registry.stop_all(1_000, &gate), 1, "second stop_all must close retained diagnostic handle");
    assert!(!registry.has_active());

    // 2. Pending disposable close retry MUST hold a StartGate reservation through close_and_confirm
    //    so concurrent invalidate_project_incarnation waits for the retry to finish before continuing!
    let tmp = tempfile::tempdir().unwrap();
    let browser_root = tmp.path().join("browser");
    let (mock2, state2) = MockEngine::new();
    let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("TERM_PROGRAM", "iTerm.app")]);
    let identity = test_identity("macos");
    let svc = Arc::new(
        BrowserService::with_engine(Arc::new(mock2)).with_env(env.clone()).with_browser_root(browser_root.clone()),
    );
    let proj = test_project(1, "disp-gate");
    let worker = test_worker(10, 1, "w1", Some(100));

    let res = svc.handle_board_call(
        &worker,
        &proj,
        BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
    );
    assert!(res.is_ok());

    // First stop runs initial sweep (2 -> 1) + post-drain re-sweep (1 -> 0), leaving the
    // disposable retained in `pending_disposable_cleanup` for the next retry.
    state2.close_pending_count.store(2, Ordering::SeqCst);
    let _ = svc.stop_member_sessions(10, Some(100));
    assert_eq!(state2.closes.load(Ordering::SeqCst), 0);

    // Pause the next pending disposable retry inside `close()` while invalidate_project_incarnation drains!
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
    let release_rx = Arc::new(Mutex::new(release_rx));
    *state2.close_hook.lock().unwrap() = Some(Arc::new(move |req: &BrowserLaunchRequest| {
        if req.mode == BrowserLaunchMode::Disposable {
            if let Some(tx) = entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
                let _ = release_rx.lock().unwrap().recv_timeout(Duration::from_secs(3));
            }
        }
    }));

    let svc_stop = Arc::clone(&svc);
    let stop_handle = std::thread::spawn(move || svc_stop.stop_member_sessions(10, Some(100)));
    entered_rx.recv_timeout(Duration::from_secs(2)).expect("pending disposable retry must enter close_hook");

    let inv_finished = Arc::new(AtomicBool::new(false));
    let inv_finished_bg = Arc::clone(&inv_finished);
    let svc_inv = Arc::clone(&svc);
    let inv_handle = std::thread::spawn(move || {
        svc_inv.invalidate_project_incarnation(1);
        inv_finished_bg.store(true, Ordering::SeqCst);
    });

    // While pending disposable close retry is paused, invalidate_project_incarnation MUST wait on StartGate!
    std::thread::sleep(Duration::from_millis(80));
    assert!(
        !inv_finished.load(Ordering::SeqCst),
        "invalidate_project_incarnation must wait for StartGate close reservation on pending disposable retry"
    );
    let _ = release_tx.send(());
    let _ = stop_handle.join().unwrap();
    inv_handle.join().unwrap();
    assert_eq!(state2.closes.load(Ordering::SeqCst), 1);

    // 3. Pre-launch handover marker rollback semantics:
    //    - Clean saved profile (`Authenticated -> Stop`) + failed `BrowserAuthOpen` (`fail_next_start`)
    //      rolls back marker so `Resume` STILL succeeds!
    //    - Interrupted profile (`Open -> Stop` during AwaitingLogin) + failed `BrowserAuthOpen`
    //      preserves marker so `Resume` STILL refuses with `browser-handover-interrupted`!
    *state2.close_hook.lock().unwrap() = None;
    let open_clean = svc.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &identity, &env, None);
    assert!(
        matches!(open_clean, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
        "{open_clean:?}"
    );
    let resumed_clean = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
    assert!(
        matches!(resumed_clean, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated),
        "{resumed_clean:?}"
    );
    let stopped_clean = svc.handle_host_request(HostRequest::BrowserAuthStop, &identity, &env, None);
    assert!(
        matches!(stopped_clean, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Stopped),
        "{stopped_clean:?}"
    );

    // Failed ManualOnly launch on a clean saved profile MUST roll back the pre-launch marker!
    state2.fail_next_start.store(true, Ordering::SeqCst);
    let failed_open_clean = svc.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &identity, &env, None);
    assert!(
        matches!(failed_open_clean, HostResponse::Error { ref code, .. } if code == "browser-unavailable"),
        "{failed_open_clean:?}"
    );
    let resume_still_clean = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
    assert!(
        matches!(resume_still_clean, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated),
        "failed ManualOnly launch on clean saved profile must roll back pre-launch marker: {resume_still_clean:?}"
    );

    // Now launch ManualOnly, abort via manual Stop during AwaitingLogin, and fail a reopen:
    // marker MUST remain set and Resume MUST refuse with `browser-handover-interrupted`!
    let open_abort = svc.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &identity, &env, None);
    assert!(
        matches!(open_abort, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
        "{open_abort:?}"
    );
    let stop_abort = svc.handle_host_request(HostRequest::BrowserAuthStop, &identity, &env, None);
    assert!(
        matches!(stop_abort, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Stopped),
        "{stop_abort:?}"
    );
    state2.fail_next_start.store(true, Ordering::SeqCst);
    let failed_reopen_after_abort =
        svc.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &identity, &env, None);
    assert!(
        matches!(failed_reopen_after_abort, HostResponse::Error { ref code, .. } if code == "browser-unavailable"),
        "{failed_reopen_after_abort:?}"
    );
    let resume_after_abort = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
    assert!(
        matches!(resume_after_abort, HostResponse::Error { ref code, .. } if code == "browser-handover-interrupted"),
        "failed reopen after interrupted sign-in must NEVER clear interrupted marker: {resume_after_abort:?}"
    );
}

/// Regression for `T-1660` #1: exclusive `ControlledPersistent` ownership MUST be reserved BEFORE
/// `engine.start_in_env` and held through confirmed close (`ControlledSlotState::Launching` and
/// `ControlledSlotState::Closing`) so two holders NEVER start concurrently on `<browser_root>/host-profile`
/// and no second holder starts while a first holder's close or detached project-remove close is in flight.
#[test]
fn concurrent_authenticated_starts_and_in_flight_close_prevent_dual_profile_launch() {
    let tmp = tempfile::tempdir().unwrap();
    let browser_root = tmp.path().join("browser");
    let (mock, state) = MockEngine::new();
    let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("TERM_PROGRAM", "iTerm.app")]);
    let identity = test_identity("macos");
    let svc =
        Arc::new(BrowserService::with_engine(Arc::new(mock)).with_env(env.clone()).with_browser_root(browser_root));
    let proj_a = test_project(1, "proj-a");
    let proj_b = test_project(2, "proj-b");
    let worker_a = test_worker(10, 1, "wa", Some(100));
    let worker_b = test_worker(20, 2, "wb", Some(200));

    let _ = svc.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &identity, &env, None);
    let resumed = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
    assert!(
        matches!(resumed, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated)
    );
    let ctrl_starts =
        || state.starts.lock().unwrap().iter().filter(|r| r.mode == BrowserLaunchMode::ControlledPersistent).count();

    // 1. Pause Project A inside `engine.start_in_env`; concurrent Project B MUST be refused
    //    immediately WITHOUT calling `engine.start_in_env` a second time!
    let (start_entered_tx, start_entered_rx) = std::sync::mpsc::channel::<()>();
    let (start_release_tx, start_release_rx) = std::sync::mpsc::channel::<()>();
    let start_entered_tx = Arc::new(Mutex::new(Some(start_entered_tx)));
    let start_release_rx = Arc::new(Mutex::new(start_release_rx));
    *state.start_hook.lock().unwrap() = Some(Arc::new(move |req: &BrowserLaunchRequest| {
        if req.mode == BrowserLaunchMode::ControlledPersistent {
            if let Some(tx) = start_entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
                let _ = start_release_rx.lock().unwrap().recv_timeout(Duration::from_secs(3));
            }
        }
    }));

    let svc_a = Arc::clone(&svc);
    let p_a = proj_a.clone();
    let w_a = worker_a.clone();
    let t_a = std::thread::spawn(move || {
        svc_a.handle_board_call(
            &w_a,
            &p_a,
            BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
        )
    });
    start_entered_rx.recv_timeout(Duration::from_secs(2)).expect("Project A must enter start_hook");

    let b_during_launch = svc.handle_board_call(
        &worker_b,
        &proj_b,
        BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
    );
    assert!(
        matches!(b_during_launch, Err(BoardError::Refused(ref msg)) if msg.contains("another active run")),
        "concurrent Project B during Project A launch must be refused before engine.start: {b_during_launch:?}"
    );

    let _ = start_release_tx.send(());
    assert!(t_a.join().unwrap().is_ok());
    assert_eq!(ctrl_starts(), 1, "second holder MUST NOT launch a second Chrome on host-profile");
    *state.start_hook.lock().unwrap() = None;

    // 2. Pause Project A's `CloseSession` inside `close_hook`; concurrent Project B MUST be
    //    refused (`closing`) with ZERO `engine.start_in_env` calls until close completes!
    let (close_entered_tx, close_entered_rx) = std::sync::mpsc::channel::<()>();
    let (close_release_tx, close_release_rx) = std::sync::mpsc::channel::<()>();
    let close_entered_tx = Arc::new(Mutex::new(Some(close_entered_tx)));
    let close_release_rx = Arc::new(Mutex::new(close_release_rx));
    *state.close_hook.lock().unwrap() = Some(Arc::new(move |req: &BrowserLaunchRequest| {
        if req.mode == BrowserLaunchMode::ControlledPersistent {
            if let Some(tx) = close_entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
                let _ = close_release_rx.lock().unwrap().recv_timeout(Duration::from_secs(3));
            }
        }
    }));

    let svc_close = Arc::clone(&svc);
    let p_a2 = proj_a.clone();
    let w_a2 = worker_a.clone();
    let t_close = std::thread::spawn(move || {
        svc_close.handle_board_call(
            &w_a2,
            &p_a2,
            BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::CloseSession },
        )
    });
    close_entered_rx.recv_timeout(Duration::from_secs(2)).expect("CloseSession must enter close_hook");

    let b_during_close = svc.handle_board_call(
        &worker_b,
        &proj_b,
        BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
    );
    assert!(
        matches!(b_during_close, Err(BoardError::Refused(ref msg)) if msg.contains("closing")),
        "Project B must be refused while Project A's CloseSession is in flight: {b_during_close:?}"
    );
    assert_eq!(ctrl_starts(), 1, "no second holder may launch while detached close is in flight");

    let _ = close_release_tx.send(());
    assert!(t_close.join().unwrap().is_ok());

    // After Project A's close completes, Project B launches cleanly!
    *state.close_hook.lock().unwrap() = None;
    assert!(svc
        .handle_board_call(
            &worker_b,
            &proj_b,
            BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
        )
        .is_ok());
    assert_eq!(ctrl_starts(), 2);

    // 3. Pause detached `invalidate_project_incarnation(2)` close of Project B; concurrent Project A
    //    MUST ALSO be refused (`closing`) until Project B's detached close finishes!
    let (inv_entered_tx, inv_entered_rx) = std::sync::mpsc::channel::<()>();
    let (inv_release_tx, inv_release_rx) = std::sync::mpsc::channel::<()>();
    let inv_entered_tx = Arc::new(Mutex::new(Some(inv_entered_tx)));
    let inv_release_rx = Arc::new(Mutex::new(inv_release_rx));
    *state.close_hook.lock().unwrap() = Some(Arc::new(move |req: &BrowserLaunchRequest| {
        if req.mode == BrowserLaunchMode::ControlledPersistent {
            if let Some(tx) = inv_entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
                let _ = inv_release_rx.lock().unwrap().recv_timeout(Duration::from_secs(3));
            }
        }
    }));

    let svc_inv = Arc::clone(&svc);
    let t_inv = std::thread::spawn(move || svc_inv.invalidate_project_incarnation(2));
    inv_entered_rx.recv_timeout(Duration::from_secs(2)).expect("invalidate_project_incarnation must enter close_hook");

    let a_during_inv = svc.handle_board_call(
        &worker_a,
        &proj_a,
        BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
    );
    assert!(
        matches!(a_during_inv, Err(BoardError::Refused(ref msg)) if msg.contains("closing")),
        "Project A must be refused while Project B's detached ProjectRemove close is in flight: {a_during_inv:?}"
    );
    assert_eq!(ctrl_starts(), 2);

    let _ = inv_release_tx.send(());
    t_inv.join().unwrap();
    *state.close_hook.lock().unwrap() = None;

    assert!(svc
        .handle_board_call(
            &worker_a,
            &proj_a,
            BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
        )
        .is_ok());
    assert_eq!(ctrl_starts(), 3);
}

// ---------------------------------------------------------------------------
// Unix-only integration tests (pipes, symlinks, Unix sockets, real subprocesses)
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod unix_tests {
    use std::ffi::OsString;
    use std::io::{Read as _, Write as _};
    use std::os::unix::fs::{symlink, PermissionsExt as _};
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;

    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
    use cf_proto::{BrowserViewerInputEvent, HostEvent};
    use tokio::sync::mpsc;

    use super::*;
    use crate::browser::playwright::{materialize_adapter_script, PlaywrightEngineConfig};
    use crate::browser::process::{
        is_same_live_process, record_owned_process, spawn_tracked, stop_tracked_child, OwnedProcessKind,
        OwnedProcessRecord, SpawnStdio, TrackedSpawn, OWNED_PROCESSES_FILE,
    };

    #[test]
    fn headless_linux_missing_xvnc_returns_actionable_remediation_without_laptop_redirect() {
        let tmp = tempfile::tempdir().unwrap();
        let empty_bin = tmp.path().join("no-xvnc");
        std::fs::create_dir_all(&empty_bin).unwrap();
        let (mock, _) = MockEngine::new();
        let env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("PATH", empty_bin.to_string_lossy().as_ref()),
        ]);
        let linux_identity = test_identity("linux");
        let svc = BrowserService::with_engine(Arc::new(mock))
            .with_env(env.clone())
            .with_browser_root(tmp.path().join("browser"));

        let (tx, _rx) = mpsc::channel(8);
        let owner = ViewerOwner { conn_id: 1, event_tx: tx };

        // BrowserViewerStart while Idle MUST be refused before touching Xvnc!
        let viewer_res = svc.handle_host_request(
            HostRequest::BrowserViewerStart { cols: Some(800), rows: Some(600) },
            &linux_identity,
            &env,
            Some(owner),
        );
        assert!(
            matches!(viewer_res, HostResponse::Error { ref code, .. } if code == "viewer-not-awaiting-login"),
            "Idle host must reject BrowserViewerStart: {viewer_res:?}"
        );

        // Headless Linux BrowserAuthOpen requires Xvnc and never silently redirects to laptop.
        let open_res = svc.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &linux_identity, &env, None);
        match open_res {
            HostResponse::Error { code, message } => {
                assert_eq!(code, "viewer-unavailable");
                assert!(message.contains("tigervnc-standalone-server"), "{message}");
                assert!(message.contains("never silently redirects"), "{message}");
            }
            other => panic!("expected viewer-unavailable error, got {other:?}"),
        }
    }

    /// Preserved & upgraded end-to-end `HostServer` + `BoardRuntime` shared `BrowserService` test:
    /// verifies owner-scoped viewer frame delivery, zero cross-client leakage, and disconnect cleanup.
    #[tokio::test]
    async fn shared_browser_service_owner_scoped_viewer_frames_and_disconnect_cleanup() {
        use crate::client::HostClient;
        use crate::server::HostServer;
        use crate::BoardConfig;

        struct CountingUnavailableEngine {
            probes: AtomicUsize,
        }
        impl BrowserEngine for CountingUnavailableEngine {
            fn probe(&self) -> BrowserEngineProbe {
                let n = self.probes.fetch_add(1, Ordering::SeqCst) + 1;
                BrowserEngineProbe {
                    available: false,
                    engine_name: "counting-stub".to_owned(),
                    browser_version: None,
                    detail: Some(format!("counting-engine-probe-{n}")),
                }
            }
            fn start(&self, _launch: BrowserLaunchRequest) -> Result<Box<dyn OwnedBrowserSession>, BrowserEngineError> {
                Err(BrowserEngineError::Unavailable("counting stub".to_owned()))
            }
        }

        let engine = Arc::new(CountingUnavailableEngine { probes: AtomicUsize::new(0) });
        let shared_browser = Arc::new(BrowserService::with_engine(Arc::clone(&engine) as Arc<dyn BrowserEngine>));

        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("host.sock");
        let work_dir = tmp.path().join("demo-repo");
        std::fs::create_dir_all(&work_dir).unwrap();
        let cfg = BoardConfig {
            ledger_path: tmp.path().join("board.sqlite3"),
            launches_root: tmp.path().join("launches"),
            cf4: "/usr/bin/true".into(),
            env: Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("TERM_PROGRAM", "iTerm.app")]),
            harnesses: Vec::new(),
            leftovers: crate::Leftovers::default(),
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };

        let server = Arc::new(HostServer::new(&sock).with_browser(Arc::clone(&shared_browser)).with_board(cfg));
        assert!(Arc::ptr_eq(&server.browser(), &shared_browser));
        let shutdown = server.shutdown_handle();
        let run_task = {
            let srv = Arc::clone(&server);
            tokio::spawn(async move { srv.run().await })
        };
        for _ in 0..100 {
            if sock.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let (owner_client, _) = HostClient::connect(&sock, "desktop-owner").await.unwrap();
        let (other_client, _) = HostClient::connect(&sock, "desktop-other").await.unwrap();
        let mut owner_events = owner_client.subscribe();
        let mut other_events = other_client.subscribe();

        {
            let ledger = cf_ledger::Ledger::open(&tmp.path().join("board.sqlite3")).unwrap();
            ledger.project_add("demo", "Demo", &work_dir.to_string_lossy(), 1).unwrap();
        }

        // 1. BrowserAuthStatus returns host-scoped Idle BrowserAuthSessionView.
        let auth = owner_client.request(HostRequest::BrowserAuthStatus).await.unwrap();
        assert!(
            matches!(auth, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Idle),
            "{auth:?}"
        );

        // 2. BrowserAuthOpen & BoardCall::BrowserRun both hit the EXACT SAME shared engine!
        let open_err = owner_client.request(HostRequest::BrowserAuthOpen { url: None }).await.unwrap();
        assert!(
            matches!(open_err, HostResponse::Error { ref message, .. } if message == "counting-engine-probe-1"),
            "{open_err:?}"
        );

        let board_res = owner_client
            .request(HostRequest::Board {
                member: None,
                project: Some("demo".into()),
                call: BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
                session: None,
                op_id: None,
            })
            .await
            .unwrap();
        assert!(
            matches!(board_res, HostResponse::Error { ref message, .. } if message == "counting-engine-probe-2"),
            "{board_res:?}"
        );
        assert_eq!(engine.probes.load(Ordering::SeqCst), 2);

        // 3. BrowserViewerStart supplies owner-scoped ViewerOwner { conn_id, event_tx } to BrowserService.
        let _ =
            owner_client.request(HostRequest::BrowserViewerStart { cols: Some(800), rows: Some(600) }).await.unwrap();
        let owner = shared_browser.last_viewer_owner().expect("server must pass ViewerOwner on BrowserViewerStart");
        let owner_conn_id = owner.conn_id;
        shared_browser.register_viewer("viewer-1".to_owned(), owner);
        assert_eq!(shared_browser.active_viewer_count(owner_conn_id), 1);

        // 5. Sending a BrowserViewerFrame delivers strictly to owner_client, never to other_client!
        let frame = HostEvent::BrowserViewerFrame {
            viewer_id: "viewer-1".to_owned(),
            seq: 1,
            width: 800,
            height: 600,
            mime: "image/png".to_owned(),
            data_base64: "AAAA".to_owned(),
        };
        assert!(shared_browser.send_viewer_frame("viewer-1", frame.clone()));
        let got = tokio::time::timeout(Duration::from_secs(2), owner_events.recv()).await.unwrap().unwrap();
        assert_eq!(got, frame);
        let leaked = tokio::time::timeout(Duration::from_millis(80), other_events.recv()).await;
        assert!(leaked.is_err(), "viewer frame must NEVER leak to non-owning client");

        // 6. Disconnecting owner_client invokes browser.on_client_disconnect(owner_conn_id) and removes viewer-1.
        drop(owner_events);
        drop(owner_client);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while shared_browser.active_viewer_count(owner_conn_id) > 0 {
            assert!(tokio::time::Instant::now() < deadline, "on_client_disconnect did not clean up viewer");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(shared_browser.observed_disconnects().contains(&owner_conn_id));

        drop(other_events);
        drop(other_client);
        let _ = shutdown.send(true);
        let _ = run_task.await;
    }

    #[test]
    fn playwright_library_engine_real_stdio_pipe_framing_parallel_stop_and_materialization() {
        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");

        // 1. Atomic embedded adapter materialization with 0600 permissions.
        let materialized = materialize_adapter_script(&browser_root).unwrap();
        assert!(materialized.is_file());
        let mode = std::fs::metadata(&materialized).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "materialized adapter script must be 0600");

        // 2. Deterministic POSIX /bin/sh mock stdio JSON-RPC runner proving real pipe framing,
        //    parallel isolated sessions, structured failures, secret canary scrubbing, busy Stop
        //    cancellation, and zero-secret owned-processes.json.
        let mock_script = tmp.path().join("mock-adapter.sh");
        std::fs::write(
            &mock_script,
            r#"#!/bin/sh
STATE_FILE="${TMPDIR:-/tmp}/state.txt"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  [ -z "$id" ] && id=1
  case "$line" in
    *'"method":"init"'*)
      printf '{"id":%s,"ok":true,"result":{"ready":true}}\n' "$id"
      ;;
    *'"method":"close"'*)
      printf '{"id":%s,"ok":true,"result":{"closed":true}}\n' "$id"
      exit 0
      ;;
    *'"action":"open"'*'stall-slow'*)
      sleep 10
      printf '{"id":%s,"ok":true,"result":{"ok":true,"observation":"late"}}\n' "$id"
      ;;
    *'"action":"open"'*'fail-canary'*)
      printf '{"id":%s,"ok":true,"result":{"ok":false,"tabRef":"tab-1","openTabs":["tab-1"],"url":"https://app.test/x?token=PIPE_CANARY_QTOK#PIPE_FRAG","title":"Err","observation":"ws://127.0.0.1:9222/devtools/browser/PIPE_CDP","failure":{"failingStep":"open","consoleErrors":["TypeError Authorization: Bearer PIPE_BEARER"],"failedRequests":["500 GET https://app.test/api?secret=PIPE_SECRET"],"domChanges":["added .err"]},"authExpired":false}}\n' "$id"
      ;;
    *'"action":"open"'*)
      url=$(printf '%s\n' "$line" | sed -n 's/.*"url":"\([^"]*\)".*/\1/p')
      printf '%s' "$url" > "$STATE_FILE"
      printf '{"id":%s,"ok":true,"result":{"ok":true,"tabRef":"tab-1","openTabs":["tab-1"],"url":"%s","title":"Mock","observation":"opened %s in %s","failure":null,"authExpired":false}}\n' "$id" "$url" "$url" "$CF4_SESSION_KEY"
      ;;
    *'"action":"inspect"'*)
      cur=$(cat "$STATE_FILE" 2>/dev/null || echo "")
      printf '{"id":%s,"ok":true,"result":{"ok":true,"tabRef":"tab-1","openTabs":["tab-1"],"url":"%s","title":"Mock","observation":"state=%s env_ext=%s","failure":null,"authExpired":false}}\n' "$id" "$cur" "$cur" "${PLAYWRIGHT_MCP_EXTENSION_TOKEN:-none}"
      ;;
    *'"method":"diagnose"'*)
      printf '{"id":%s,"ok":true,"result":{"kind":"lighthousePerformanceSeo","ok":true,"url":"http://127.0.0.1:3000","performanceScore":94,"seoScore":91,"accessibilityScore":95,"bestPracticesScore":100,"lcpMs":120,"summary":"Pipe diag ok","issues":[]}}\n' "$id"
      ;;
    *)
      printf '{"id":%s,"ok":true,"result":{"ok":true,"observation":"ok","openTabs":[],"failure":null,"authExpired":false}}\n' "$id"
      ;;
  esac
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&mock_script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
            ("PLAYWRIGHT_MCP_EXTENSION_TOKEN", "PIPE_CANARY_EXT_LEAK"),
            ("CF4_MEMBER", "rg-secret-member-grant"),
        ]);
        let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root.clone()),
            node_override: Some(PathBuf::from("/bin/sh")),
            adapter_script_override: Some(mock_script),
            executable_override: None,
            playwright_module_override: None,
            allow_no_sandbox: false,
        });
        assert!(engine.probe_in_env(&env).available);

        let svc = Arc::new(
            BrowserService::with_engine(Arc::new(engine)).with_env(env).with_browser_root(browser_root.clone()),
        );
        let proj = test_project(1, "pipe-proj");
        let w1 = test_worker(1, 1, "w1", Some(11));
        let w2 = test_worker(2, 1, "w2", Some(22));

        // Parallel independent pipe sessions.
        let BoardReply::BrowserAction { result: a } = svc
            .handle_board_call(
                &w1,
                &proj,
                BoardCall::BrowserRun {
                    target: BrowserTarget::Isolated,
                    action: BrowserAction::Open {
                        url: "http://127.0.0.1:4001/a".to_owned(),
                        viewport: None,
                        color_scheme: None,
                    },
                },
            )
            .unwrap()
        else {
            panic!("expected BrowserAction");
        };
        let BoardReply::BrowserAction { result: b } = svc
            .handle_board_call(
                &w2,
                &proj,
                BoardCall::BrowserRun {
                    target: BrowserTarget::Isolated,
                    action: BrowserAction::Open {
                        url: "http://127.0.0.1:4002/b".to_owned(),
                        viewport: None,
                        color_scheme: None,
                    },
                },
            )
            .unwrap()
        else {
            panic!("expected BrowserAction");
        };
        assert_eq!(a.url.as_deref(), Some("http://127.0.0.1:4001/a"));
        assert_eq!(b.url.as_deref(), Some("http://127.0.0.1:4002/b"));

        // Verify PLAYWRIGHT_MCP_EXTENSION_TOKEN was stripped from child env AND manifest has zero secrets!
        let BoardReply::BrowserAction { result: inspect_a } = svc
            .handle_board_call(
                &w1,
                &proj,
                BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
            )
            .unwrap()
        else {
            panic!("expected BrowserAction");
        };
        assert!(inspect_a.observation.contains("env_ext=none"), "{}", inspect_a.observation);
        assert!(!inspect_a.observation.contains("PIPE_CANARY_EXT_LEAK"));

        let manifest_text = std::fs::read_to_string(browser_root.join(OWNED_PROCESSES_FILE)).unwrap();
        assert!(!manifest_text.contains("PIPE_CANARY_EXT_LEAK"));
        assert!(!manifest_text.contains("rg-secret-member-grant"));
        assert!(!manifest_text.contains("127.0.0.1:4001"));

        // Structured failure over real pipe scrubs all canaries.
        let BoardReply::BrowserAction { result: fail } = svc
            .handle_board_call(
                &w1,
                &proj,
                BoardCall::BrowserRun {
                    target: BrowserTarget::Isolated,
                    action: BrowserAction::Open {
                        url: "http://127.0.0.1:4001/fail-canary".to_owned(),
                        viewport: None,
                        color_scheme: None,
                    },
                },
            )
            .unwrap()
        else {
            panic!("expected BrowserAction");
        };
        assert!(!fail.ok);
        let fail_json = serde_json::to_string(&fail).unwrap();
        for c in ["PIPE_CANARY_QTOK", "PIPE_FRAG", "PIPE_CDP", "PIPE_BEARER", "PIPE_SECRET"] {
            assert!(!fail_json.contains(c), "canary {c} leaked in pipe failure: {fail_json}");
        }

        // Busy Stop cancels a stalled command out of band without blocking behind sleep 10!
        let svc_bg = Arc::clone(&svc);
        let proj_bg = proj.clone();
        let w1_bg = w1.clone();
        let started_stall = std::time::Instant::now();
        let stall_handle = std::thread::spawn(move || {
            svc_bg.handle_board_call(
                &w1_bg,
                &proj_bg,
                BoardCall::BrowserRun {
                    target: BrowserTarget::Isolated,
                    action: BrowserAction::Open {
                        url: "http://127.0.0.1:4001/stall-slow".to_owned(),
                        viewport: None,
                        color_scheme: None,
                    },
                },
            )
        });
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(svc.stop_member_sessions(1, Some(11)), 1);
        let stall_res = stall_handle.join().unwrap();
        assert!(stall_res.is_err(), "stalled action must be cancelled on Stop: {stall_res:?}");
        assert!(started_stall.elapsed() < Duration::from_secs(4), "Stop must cancel out of band");

        // Closing w1 left w2 completely alive!
        let BoardReply::BrowserAction { result: inspect_b } = svc
            .handle_board_call(
                &w2,
                &proj,
                BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
            )
            .unwrap()
        else {
            panic!("expected BrowserAction");
        };
        assert_eq!(inspect_b.url.as_deref(), Some("http://127.0.0.1:4002/b"));

        // Layer 3 diagnostic over real pipe runner succeeds and tears down cleanly.
        let BoardReply::BrowserDiagnostic { result: diag } = svc
            .handle_board_call(
                &w2,
                &proj,
                BoardCall::BrowserDiagnose {
                    target: BrowserTarget::Isolated,
                    kind: BrowserDiagnosticKind::LighthousePerformanceSeo,
                    url: Some("http://127.0.0.1:3000".to_owned()),
                },
            )
            .unwrap()
        else {
            panic!("expected BrowserDiagnostic");
        };
        assert!(diag.ok);
        assert_eq!(diag.lcp_ms, Some(120));

        // stop_all_sessions cleans up remaining sessions cleanly.
        assert!(svc.stop_all_sessions() >= 1);
    }

    #[test]
    fn browser_auth_clear_refuses_symlinked_profile_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        std::fs::create_dir_all(&browser_root).unwrap();

        let outside_dir = tmp.path().join("victim-data");
        std::fs::create_dir_all(&outside_dir).unwrap();
        let victim_file = outside_dir.join("important.txt");
        std::fs::write(&victim_file, b"keep-me").unwrap();

        // Plant a symlink at `<browser_root>/host-profile` pointing to an external directory.
        symlink(&outside_dir, browser_root.join("host-profile")).unwrap();

        let (mock, _) = MockEngine::new();
        let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("TERM_PROGRAM", "iTerm.app")]);
        let identity = test_identity("macos");
        let svc = BrowserService::with_engine(Arc::new(mock)).with_env(env.clone()).with_browser_root(browser_root);

        let clear_res = svc.handle_host_request(HostRequest::BrowserAuthClear, &identity, &env, None);
        assert!(
            matches!(clear_res, HostResponse::Error { ref code, .. } if code == "invalid-profile-path"),
            "symlink clear must be refused: {clear_res:?}"
        );
        assert!(victim_file.is_file(), "external symlink target MUST remain untouched!");
    }

    /// Full headless Linux Xvnc RFB 3.8 viewer integration test using an in-process Rust mock RFB
    /// 3.8 Unix-socket server + fake `Xvnc` wrapper script!
    #[tokio::test]
    async fn headless_linux_xvnc_rfb_viewer_streams_png_forwards_input_enforces_owner_and_tears_down() {
        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let handoff_sock_file = tmp.path().join("sock-path.txt");
        let recorded_args_file = tmp.path().join("xvnc-args.txt");

        // Fake `Xvnc` wrapper records its args, writes the `-rfbunixpath` target for our in-process
        // RFB 3.8 server to bind, then sleeps until terminated by ViewerManager.
        let fake_xvnc = tmp.path().join("fake-xvnc.sh");
        std::fs::write(
            &fake_xvnc,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = \"-rfbunixpath\" ]; then\n    shift\n    printf '%s' \"$1\" > '{}'\n    break\n  fi\n  shift\ndone\nexec sleep 30\n",
                recorded_args_file.display(),
                handoff_sock_file.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_xvnc, std::fs::Permissions::from_mode(0o755)).unwrap();

        #[derive(Debug, Default)]
        struct RecordedRfbInputs {
            pointers: Vec<(u8, u16, u16)>,
            keys: Vec<(bool, u32)>,
        }
        let rfb_inputs = Arc::new(Mutex::new(RecordedRfbInputs::default()));
        let server_stop = Arc::new(AtomicBool::new(false));

        // Spawn in-process mock RFB 3.8 server that binds each `-rfbunixpath` emitted by fake-xvnc.
        let srv_inputs = Arc::clone(&rfb_inputs);
        let srv_stop = Arc::clone(&server_stop);
        let handoff_watch = handoff_sock_file.clone();
        let rfb_server_thread = std::thread::spawn(move || {
            let mut last_bound = String::new();
            while !srv_stop.load(Ordering::SeqCst) {
                if let Ok(path_str) = std::fs::read_to_string(&handoff_watch) {
                    let trimmed = path_str.trim().to_owned();
                    if !trimmed.is_empty() && trimmed != last_bound {
                        last_bound = trimmed.clone();
                        let sock_path = PathBuf::from(&trimmed);
                        let _ = std::fs::remove_file(&sock_path);
                        if let Ok(listener) = UnixListener::bind(&sock_path) {
                            let _ = listener.set_nonblocking(true);
                            let inputs_conn = Arc::clone(&srv_inputs);
                            let stop_conn = Arc::clone(&srv_stop);
                            std::thread::spawn(move || {
                                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                                while !stop_conn.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                                    match listener.accept() {
                                        Ok((s, _)) => {
                                            let inputs_one = Arc::clone(&inputs_conn);
                                            let stop_one = Arc::clone(&stop_conn);
                                            std::thread::spawn(move || {
                                                serve_mock_rfb_38(s, inputs_one, stop_one);
                                            });
                                        }
                                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                            std::thread::sleep(Duration::from_millis(10));
                                        }
                                        Err(_) => return,
                                    }
                                }
                            });
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        });

        let (mock, mock_state) = MockEngine::new();
        let env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
            ("CF4_XVNC_BIN", fake_xvnc.to_string_lossy().as_ref()),
        ]);
        let linux_identity = test_identity("linux");
        let svc = BrowserService::with_engine(Arc::new(mock)).with_env(env.clone()).with_browser_root(browser_root);

        let (owner_tx, mut owner_rx) = mpsc::channel::<HostEvent>(32);
        let (other_tx, mut other_rx) = mpsc::channel::<HostEvent>(32);
        let owner = ViewerOwner { conn_id: 101, event_tx: owner_tx };
        let intruder = ViewerOwner { conn_id: 202, event_tx: other_tx };

        // 0. BrowserViewerStart while Idle MUST be refused and spawn ZERO Xvnc!
        let idle_viewer = svc.handle_host_request(
            HostRequest::BrowserViewerStart { cols: Some(640), rows: Some(480) },
            &linux_identity,
            &env,
            Some(owner.clone()),
        );
        assert!(
            matches!(idle_viewer, HostResponse::Error { ref code, .. } if code == "viewer-not-awaiting-login"),
            "Idle host must reject BrowserViewerStart: {idle_viewer:?}"
        );
        assert!(!recorded_args_file.exists(), "Idle BrowserViewerStart must spawn ZERO Xvnc processes");

        // 1. Open manual sign-in as owner (conn 101), verify foreign AuthOpen is rejected as
        //    `browser-auth-busy`, then start viewer as owner (conn 101).
        let opened_1 = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None },
            &linux_identity,
            &env,
            Some(owner.clone()),
        );
        assert!(
            matches!(opened_1, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
            "{opened_1:?}"
        );
        let foreign_open = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None },
            &linux_identity,
            &env,
            Some(intruder.clone()),
        );
        assert!(
            matches!(foreign_open, HostResponse::Error { ref code, .. } if code == "browser-auth-busy"),
            "foreign conn must be rejected by browser-auth-busy: {foreign_open:?}"
        );

        let start_resp = svc.handle_host_request(
            HostRequest::BrowserViewerStart { cols: Some(640), rows: Some(480) },
            &linux_identity,
            &env,
            Some(owner.clone()),
        );
        let HostResponse::BrowserViewer { session } = start_resp else {
            panic!("expected BrowserViewer response, got {start_resp:?}");
        };
        assert!(session.active);
        assert_eq!((session.width, session.height), (64, 48));
        assert_eq!(svc.active_viewer_count(101), 1);

        // Verify Xvnc received exact security flags including `-rfbport -1` (zero TCP RFB or X11!).
        let xvnc_args = std::fs::read_to_string(&recorded_args_file).unwrap();
        let arg_lines: Vec<&str> = xvnc_args.lines().collect();
        assert!(
            arg_lines.windows(2).any(|w| w == ["-rfbport", "-1"]),
            "missing `-rfbport -1` in Xvnc args: {xvnc_args}"
        );
        for flag in [
            "-nolisten",
            "tcp",
            "-rfbunixmode",
            "0600",
            "-SecurityTypes",
            "None",
            "-AcceptCutText=0",
            "-SendCutText=0",
            "-NeverShared",
            "-DisconnectClients=1",
        ] {
            assert!(xvnc_args.contains(flag), "missing Xvnc security flag {flag}: {xvnc_args}");
        }

        // Another connection (conn 202) MUST receive `viewer-busy` instead of silently evicting conn 101!
        let busy_resp = svc.handle_host_request(
            HostRequest::BrowserViewerStart { cols: Some(640), rows: Some(480) },
            &linux_identity,
            &env,
            Some(intruder.clone()),
        );
        assert!(
            matches!(busy_resp, HostResponse::Error { ref code, .. } if code == "viewer-busy"),
            "second connection must get viewer-busy, not evict active viewer: {busy_resp:?}"
        );
        assert_eq!(svc.active_viewer_count(101), 1);
        assert_eq!(svc.active_viewer_count(202), 0);

        // Same owner (conn 101) MAY cleanly replace its own viewer without leaving stale registrations.
        let replaced_resp = svc.handle_host_request(
            HostRequest::BrowserViewerStart { cols: Some(640), rows: Some(480) },
            &linux_identity,
            &env,
            Some(owner.clone()),
        );
        let HostResponse::BrowserViewer { session } = replaced_resp else {
            panic!("same owner must be allowed to restart its own viewer: {replaced_resp:?}");
        };
        assert_eq!(svc.active_viewer_count(101), 1);

        // 2. Receive rendered PNG frame for the active viewer strictly on owner channel
        //    (draining any buffered frame queued by the replaced viewer), zero frames on intruder channel!
        let frame_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        let ev = loop {
            let remaining = frame_deadline.saturating_duration_since(tokio::time::Instant::now());
            let next = tokio::time::timeout(remaining, owner_rx.recv()).await.unwrap().unwrap();
            match &next {
                HostEvent::BrowserViewerFrame { viewer_id, .. } if viewer_id == &session.viewer_id => break next,
                HostEvent::BrowserViewerFrame { .. } => continue,
                other => panic!("expected BrowserViewerFrame, got {other:?}"),
            }
        };
        match ev {
            HostEvent::BrowserViewerFrame { viewer_id, seq, width, height, mime, data_base64 } => {
                assert_eq!(viewer_id, session.viewer_id);
                assert!(seq >= 1);
                assert_eq!((width, height), (64, 48));
                assert_eq!(mime, "image/png");
                let raw_png = STANDARD.decode(&data_base64).unwrap();
                assert!(raw_png.starts_with(b"\x89PNG\r\n\x1a\n"), "frame must be valid PNG");
                assert!(data_base64.len() < cf_proto::MAX_FRAME_BYTES);
            }
            other => panic!("expected BrowserViewerFrame, got {other:?}"),
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(80), other_rx.recv()).await.is_err(),
            "viewer frame must NEVER leak to another connection"
        );

        // 3. Forward MouseMove, MouseButton (drag), Wheel, Key (Ctrl+a), and Text -> verified on RFB server!
        for event in [
            BrowserViewerInputEvent::MouseMove { x: 12, y: 34 },
            BrowserViewerInputEvent::MouseButton { x: 12, y: 34, button: 0, pressed: true },
            BrowserViewerInputEvent::MouseMove { x: 20, y: 36 },
            BrowserViewerInputEvent::MouseButton { x: 20, y: 36, button: 0, pressed: false },
            BrowserViewerInputEvent::Wheel { x: 20, y: 36, dx: 0, dy: 120 },
            BrowserViewerInputEvent::Key { key: "Enter".to_owned(), pressed: true, modifiers: 0 },
            BrowserViewerInputEvent::Key { key: "Enter".to_owned(), pressed: false, modifiers: 0 },
            BrowserViewerInputEvent::Key { key: "a".to_owned(), pressed: true, modifiers: 2 },
            BrowserViewerInputEvent::Key { key: "a".to_owned(), pressed: false, modifiers: 0 },
            BrowserViewerInputEvent::Text { text: "ab".to_owned() },
        ] {
            let ack = svc.handle_host_request(
                HostRequest::BrowserViewerInput { viewer_id: session.viewer_id.clone(), event },
                &linux_identity,
                &env,
                Some(owner.clone()),
            );
            assert_eq!(ack, HostResponse::BrowserViewerAck);
        }

        // Wait briefly for mock RFB server to record all forwarded events.
        let wait_deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            let rec = rfb_inputs.lock().unwrap();
            if rec.pointers.len() >= 6 && rec.keys.len() >= 10 {
                assert!(rec.pointers.contains(&(0, 12, 34)), "{:?}", rec.pointers);
                assert!(rec.pointers.contains(&(1, 12, 34)), "{:?}", rec.pointers);
                // Drag preserves left-button mask (1) during MouseMove.
                assert!(rec.pointers.contains(&(1, 20, 36)), "{:?}", rec.pointers);
                assert!(rec.pointers.contains(&(0, 20, 36)), "{:?}", rec.pointers);
                // Wheel dy > 0 emits RFB button 5 (0x10) press+release.
                assert!(rec.pointers.contains(&(0x10, 20, 36)), "{:?}", rec.pointers);
                assert!(rec.keys.contains(&(true, 0xff0d)), "{:?}", rec.keys);
                // Synthesized Ctrl (0xffe3) press around 'a' and release even when keyup modifiers == 0.
                assert!(rec.keys.contains(&(true, 0xffe3)), "{:?}", rec.keys);
                assert!(rec.keys.contains(&(false, 0xffe3)), "{:?}", rec.keys);
                assert!(rec.keys.contains(&(true, u32::from(b'a'))), "{:?}", rec.keys);
                assert!(rec.keys.contains(&(true, u32::from(b'b'))), "{:?}", rec.keys);
                break;
            }
            drop(rec);
            assert!(std::time::Instant::now() < wait_deadline, "RFB server did not receive forwarded input");
            std::thread::sleep(Duration::from_millis(15));
        }

        // 4. Cross-connection hijacking rejection: intruder (conn 202) CANNOT send input or stop viewer!
        let hijack_in = svc.handle_host_request(
            HostRequest::BrowserViewerInput {
                viewer_id: session.viewer_id.clone(),
                event: BrowserViewerInputEvent::MouseMove { x: 1, y: 1 },
            },
            &linux_identity,
            &env,
            Some(intruder.clone()),
        );
        assert!(matches!(hijack_in, HostResponse::Error { ref code, .. } if code == "not-allowed"), "{hijack_in:?}");

        let hijack_stop = svc.handle_host_request(
            HostRequest::BrowserViewerStop { viewer_id: session.viewer_id.clone() },
            &linux_identity,
            &env,
            Some(intruder.clone()),
        );
        assert!(
            matches!(hijack_stop, HostResponse::Error { ref code, .. } if code == "not-allowed"),
            "{hijack_stop:?}"
        );

        // 5. Owner stops viewer cleanly -> socket dir removed & count back to 0.
        let sock_path_1 = PathBuf::from(std::fs::read_to_string(&handoff_sock_file).unwrap().trim());
        let stopped = svc.handle_host_request(
            HostRequest::BrowserViewerStop { viewer_id: session.viewer_id.clone() },
            &linux_identity,
            &env,
            Some(owner.clone()),
        );
        assert_eq!(stopped, HostResponse::BrowserViewerStopped);
        assert_eq!(svc.active_viewer_count(101), 0);
        assert!(!sock_path_1.exists(), "viewer socket must be removed on BrowserViewerStop");

        // 6. Headless BrowserAuthOpen + BrowserViewerStart + on_client_disconnect tears down
        //    RFB viewer, Xvnc socket, AND manual browser, transitioning auth state to Stopped!
        let auth_open = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None },
            &linux_identity,
            &env,
            Some(owner.clone()),
        );
        assert!(
            matches!(auth_open, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
            "{auth_open:?}"
        );
        let closes_before_dc = mock_state.closes.load(Ordering::SeqCst);

        let HostResponse::BrowserViewer { session: s2 } = svc.handle_host_request(
            HostRequest::BrowserViewerStart { cols: Some(640), rows: Some(480) },
            &linux_identity,
            &env,
            Some(owner),
        ) else {
            panic!("expected second BrowserViewer");
        };
        assert_eq!(svc.active_viewer_count(101), 1);
        let sock_path_2 = PathBuf::from(std::fs::read_to_string(&handoff_sock_file).unwrap().trim());
        let removed = svc.on_client_disconnect(101);
        assert!(removed.contains(&s2.viewer_id));
        assert_eq!(svc.active_viewer_count(101), 0);
        assert!(!sock_path_2.exists(), "viewer socket must be removed on client disconnect");
        assert_eq!(
            mock_state.closes.load(Ordering::SeqCst),
            closes_before_dc + 1,
            "client disconnect must also close the headless manual browser!"
        );
        let status_after_dc = svc.handle_host_request(HostRequest::BrowserAuthStatus, &linux_identity, &env, None);
        assert!(
            matches!(status_after_dc, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Stopped),
            "client disconnect must transition headless AwaitingLogin to Stopped: {status_after_dc:?}"
        );

        server_stop.store(true, Ordering::SeqCst);
        let _ = rfb_server_thread.join();

        fn serve_mock_rfb_38(
            mut stream: std::os::unix::net::UnixStream,
            inputs: Arc<Mutex<RecordedRfbInputs>>,
            stop: Arc<AtomicBool>,
        ) {
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
            if stream.write_all(b"RFB 003.008\n").is_err() {
                return;
            }
            let mut client_ver = [0u8; 12];
            if stream.read_exact(&mut client_ver).is_err() {
                return;
            }
            // Offer SecurityType None (1), read selection, send OK (0).
            if stream.write_all(&[1, 1]).is_err() {
                return;
            }
            let mut chosen = [0u8; 1];
            if stream.read_exact(&mut chosen).is_err() || chosen[0] != 1 {
                return;
            }
            if stream.write_all(&0u32.to_be_bytes()).is_err() {
                return;
            }
            let mut client_init = [0u8; 1];
            if stream.read_exact(&mut client_init).is_err() {
                return;
            }
            // ServerInit: 64x48, 32bpp RGBX, name "mock"
            let mut init = Vec::new();
            init.extend_from_slice(&64u16.to_be_bytes());
            init.extend_from_slice(&48u16.to_be_bytes());
            init.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0]);
            init.extend_from_slice(&4u32.to_be_bytes());
            init.extend_from_slice(b"mock");
            if stream.write_all(&init).is_err() {
                return;
            }

            let mut frames_sent = 0usize;
            let mut tag = [0u8; 1];
            while !stop.load(Ordering::SeqCst) {
                match stream.read_exact(&mut tag) {
                    Ok(()) => {}
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                        continue;
                    }
                    Err(_) => break,
                }
                match tag[0] {
                    0 => {
                        let mut rest = [0u8; 19];
                        if stream.read_exact(&mut rest).is_err() {
                            break;
                        }
                    }
                    2 => {
                        let mut hdr = [0u8; 3];
                        if stream.read_exact(&mut hdr).is_err() {
                            break;
                        }
                        let n = usize::from(u16::from_be_bytes([hdr[1], hdr[2]]));
                        let mut skip = vec![0u8; n * 4];
                        if stream.read_exact(&mut skip).is_err() {
                            break;
                        }
                    }
                    3 => {
                        let mut rest = [0u8; 9];
                        if stream.read_exact(&mut rest).is_err() {
                            break;
                        }
                        // Send one Raw FramebufferUpdate for initial or first few requests.
                        if frames_sent < 3 {
                            frames_sent += 1;
                            let mut fbu = Vec::with_capacity(16 + 64 * 48 * 4);
                            fbu.extend_from_slice(&[0, 0, 0, 1]); // type 0, pad, 1 rect
                            fbu.extend_from_slice(&0u16.to_be_bytes());
                            fbu.extend_from_slice(&0u16.to_be_bytes());
                            fbu.extend_from_slice(&64u16.to_be_bytes());
                            fbu.extend_from_slice(&48u16.to_be_bytes());
                            fbu.extend_from_slice(&0i32.to_be_bytes()); // Raw encoding
                            for _ in 0..(64 * 48) {
                                fbu.extend_from_slice(&[0x10, 0x80, 0xf0, 0x00]);
                            }
                            if stream.write_all(&fbu).is_err() {
                                break;
                            }
                            let _ = stream.flush();
                        }
                    }
                    4 => {
                        let mut rest = [0u8; 7];
                        if stream.read_exact(&mut rest).is_err() {
                            break;
                        }
                        let down = rest[0] != 0;
                        let sym = u32::from_be_bytes([rest[3], rest[4], rest[5], rest[6]]);
                        inputs.lock().unwrap().keys.push((down, sym));
                    }
                    5 => {
                        let mut rest = [0u8; 5];
                        if stream.read_exact(&mut rest).is_err() {
                            break;
                        }
                        let mask = rest[0];
                        let x = u16::from_be_bytes([rest[1], rest[2]]);
                        let y = u16::from_be_bytes([rest[3], rest[4]]);
                        inputs.lock().unwrap().pointers.push((mask, x, y));
                    }
                    _ => break,
                }
            }
        }
    }

    #[test]
    fn orphan_reconciliation_reaps_exact_match_and_spares_mismatched_pid_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let browser_root = data_dir.join("browser");
        let stale_temp = browser_root.join("tmp").join("stale-session-1");
        std::fs::create_dir_all(&stale_temp).unwrap();
        std::fs::write(stale_temp.join("scratch.txt"), b"ephemeral").unwrap();

        let sleep_bin = if std::path::Path::new("/bin/sleep").is_file() { "/bin/sleep" } else { "/usr/bin/sleep" };

        // Spawn sleeper #1 (will be recorded with its REAL identity -> must be reaped!).
        let mut orphan = spawn_tracked(TrackedSpawn {
            kind: OwnedProcessKind::Adapter,
            program: PathBuf::from(sleep_bin),
            args: vec!["30".into()],
            cwd: None,
            env: Vec::new(),
            clear_env: false,
            stdio: SpawnStdio::NullAll,
            hide_window: true,
            browser_root: browser_root.clone(),
            owned_temp_root: Some(stale_temp.clone()),
        })
        .unwrap();
        let orphan_pid = orphan.child.id();
        let orphan_id = orphan.identity.expect("platform must provide process identity");

        // Spawn sleeper #2 (recorded with a MISMATCHED unique/version simulating PID reuse -> MUST NOT be killed!).
        let mut innocent = spawn_tracked(TrackedSpawn {
            kind: OwnedProcessKind::Adapter,
            program: PathBuf::from(sleep_bin),
            args: vec!["30".into()],
            cwd: None,
            env: Vec::new(),
            clear_env: false,
            stdio: SpawnStdio::NullAll,
            hide_window: true,
            browser_root: browser_root.clone(),
            owned_temp_root: None,
        })
        .unwrap();
        let innocent_pid = innocent.child.id();
        let innocent_id = innocent.identity.expect("platform must provide process identity");

        // Overwrite innocent's record with mismatched start_unique & start_version (simulating PID reuse).
        let tampered = OwnedProcessRecord {
            record_id: innocent.record.record_id.clone(),
            kind: OwnedProcessKind::Adapter,
            pid: innocent_pid,
            start_unique: Some(innocent_id.unique.wrapping_add(999_999)),
            start_version: Some(innocent_id.version.wrapping_add(7)),
            started_at: Some("Thu Jan 01 00:00:00 1970".to_owned()),
            group: innocent_pid,
            session: 0,
            boot_id: cf_process::identity::boot(),
            owned_temp_root: None,
            recorded_at_ms: 1,
        };
        record_owned_process(&browser_root, &tampered).unwrap();

        let svc = BrowserService::new();
        let reaped = svc.reconcile_orphans(data_dir);
        assert_eq!(reaped, 1, "exactly one confirmed orphan must be reaped");

        // Reap orphan's zombie handle and verify it exited.
        let status = orphan.child.wait().unwrap();
        assert!(!status.success(), "reaped orphan must have been signalled");
        assert!(!is_same_live_process(orphan_pid, Some(orphan_id.unique), Some(orphan_id.version)));
        assert!(!stale_temp.exists(), "ephemeral temp root of reaped orphan must be removed");

        // Innocent sleeper with mismatched identity MUST still be alive!
        assert!(matches!(innocent.child.try_wait(), Ok(None)), "mismatched-identity process must NEVER be killed!");
        assert!(is_same_live_process(innocent_pid, Some(innocent_id.unique), Some(innocent_id.version)));

        // Clean up innocent sleeper cleanly.
        let _ = innocent.child.kill();
        let _ = innocent.child.wait();
    }

    #[test]
    fn manual_only_browser_enforces_sandbox_strips_secrets_and_refuses_automation() {
        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let args_log = tmp.path().join("manual-args.txt");
        let env_log = tmp.path().join("manual-env.txt");
        let env_log_tmp = tmp.path().join("manual-env.tmp");
        let fake_chrome = tmp.path().join("fake-chromium.sh");
        std::fs::write(
            &fake_chrome,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nenv > '{}' && mv '{}' '{}'\nexec sleep 30\n",
                args_log.display(),
                env_log_tmp.display(),
                env_log_tmp.display(),
                env_log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_chrome, std::fs::Permissions::from_mode(0o755)).unwrap();

        let env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
            ("PLAYWRIGHT_MCP_EXTENSION_TOKEN", "MANUAL_CANARY_EXT"),
            ("CF4_MEMBER", "rg-manual-canary"),
        ]);
        let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root.clone()),
            executable_override: Some(fake_chrome),
            ..PlaywrightEngineConfig::default()
        });
        let profile_dir = browser_root.join("host-profile");
        let session = engine
            .start_in_env(
                BrowserLaunchRequest {
                    mode: BrowserLaunchMode::ManualOnly,
                    session_key: "manual-host-1".to_owned(),
                    profile_dir: Some(profile_dir.clone()),
                    url: Some("https://app.example.test/signin".to_owned()),
                },
                &env,
                Some(":95"),
            )
            .unwrap();

        // Manual session MUST refuse automation and diagnostics by construction.
        assert!(matches!(session.perform(&BrowserAction::Inspect), Err(BrowserEngineError::Refused(_))));
        assert!(matches!(
            session.diagnose(BrowserDiagnosticKind::LighthousePerformanceSeo, Some("https://app.example.test")),
            Err(BrowserEngineError::Refused(_))
        ));

        // Wait briefly for fake-chromium to write its args & env logs.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !env_log.is_file() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(15));
        }

        let argv = std::fs::read_to_string(&args_log).unwrap();
        assert!(argv.contains(&format!("--user-data-dir={}", profile_dir.display())), "{argv}");
        assert!(argv.contains("https://app.example.test/signin"), "{argv}");
        for forbidden in [
            "--no-sandbox",
            "--use-mock-keychain",
            "--password-store=basic",
            "--remote-debugging-port",
            "--remote-debugging-pipe",
            "--enable-automation",
        ] {
            assert!(!argv.contains(forbidden), "forbidden flag {forbidden} passed to manual browser: {argv}");
        }

        let child_env = std::fs::read_to_string(&env_log).unwrap();
        assert!(child_env.contains("DISPLAY=:95"), "{child_env}");
        assert!(!child_env.contains("MANUAL_CANARY_EXT"), "{child_env}");
        assert!(!child_env.contains("rg-manual-canary"), "{child_env}");

        assert_eq!(session.close(3000).unwrap(), BrowserShutdownState::Closed);
        assert!(profile_dir.is_dir(), "closing manual browser must preserve saved profile");
    }

    #[test]
    fn headless_unattached_awaiting_login_watchdog_reaps_manual_and_xvnc() {
        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let handoff_sock_file = tmp.path().join("watchdog-sock.txt");
        let fake_xvnc = tmp.path().join("fake-xvnc-watchdog.sh");
        // Fake Xvnc creates a regular placeholder file at `-rfbunixpath` so ensure_project_display
        // sees it immediately, then sleeps until reaped by the watchdog.
        std::fs::write(
            &fake_xvnc,
            format!(
                "#!/bin/sh\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = \"-rfbunixpath\" ]; then\n    shift\n    : > \"$1\"\n    printf '%s' \"$1\" > '{}'\n    break\n  fi\n  shift\ndone\nexec sleep 30\n",
                handoff_sock_file.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_xvnc, std::fs::Permissions::from_mode(0o755)).unwrap();

        let (mock, state) = MockEngine::new();
        let env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
            ("CF4_XVNC_BIN", fake_xvnc.to_string_lossy().as_ref()),
        ]);
        let linux_identity = test_identity("linux");
        let svc = BrowserService::with_engine(Arc::new(mock))
            .with_env(env.clone())
            .with_browser_root(browser_root)
            .with_awaiting_login_timeout(Duration::from_millis(80));

        // Open headless manual browser WITHOUT ever calling BrowserViewerStart!
        let opened = svc.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &linux_identity, &env, None);
        assert!(
            matches!(opened, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
            "{opened:?}"
        );
        let sock_path = PathBuf::from(std::fs::read_to_string(&handoff_sock_file).unwrap().trim());
        assert!(sock_path.exists());
        assert_eq!(state.closes.load(Ordering::SeqCst), 0);

        // Background watchdog must automatically reap both manual browser AND Xvnc!
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while state.closes.load(Ordering::SeqCst) == 0 || sock_path.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "unattached headless AwaitingLogin watchdog did not reap manual browser + Xvnc"
            );
            std::thread::sleep(Duration::from_millis(20));
        }

        let status = svc.handle_host_request(HostRequest::BrowserAuthStatus, &linux_identity, &env, None);
        assert!(
            matches!(status, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Stopped),
            "{status:?}"
        );

        // Watchdog-reaped AwaitingLogin MUST leave the handover-pending marker on disk so Resume
        // fails with `browser-handover-interrupted` and NEVER grants Authenticated!
        let resume_after_watchdog =
            svc.handle_host_request(HostRequest::BrowserAuthResume, &linux_identity, &env, None);
        assert!(
            matches!(resume_after_watchdog, HostResponse::Error { ref code, .. } if code == "browser-handover-interrupted"),
            "Resume after watchdog expiry during AwaitingLogin must fail with browser-handover-interrupted: {resume_after_watchdog:?}"
        );
    }

    #[test]
    fn verify_profile_unlocked_fails_closed_on_live_or_unverified_locks_and_cleans_dead_pid() {
        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let profile_dir = browser_root.join("host-profile");
        std::fs::create_dir_all(&profile_dir).unwrap();
        std::fs::write(profile_dir.join("cookies.db"), b"keep").unwrap();

        let (mock, _) = MockEngine::new();
        let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("TERM_PROGRAM", "iTerm.app")]);
        let identity = test_identity("macos");
        let svc = BrowserService::with_engine(Arc::new(mock)).with_env(env.clone()).with_browser_root(browser_root);

        let local_host = rustix::system::uname().nodename().to_string_lossy().trim().to_owned();
        let lock_path = profile_dir.join("SingletonLock");

        // Case A: Live PID on local host -> BOTH Resume and Clear fail closed and preserve lock & profile!
        symlink(format!("{local_host}-{}", std::process::id()), &lock_path).unwrap();
        let resume_live = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(resume_live, HostResponse::Error { ref code, .. } if code == "profile-locked"),
            "{resume_live:?}"
        );
        let clear_live = svc.handle_host_request(HostRequest::BrowserAuthClear, &identity, &env, None);
        assert!(
            matches!(clear_live, HostResponse::Error { ref code, .. } if code == "profile-locked"),
            "{clear_live:?}"
        );
        assert!(std::fs::symlink_metadata(&lock_path).is_ok(), "live SingletonLock must NEVER be deleted");
        assert!(profile_dir.join("cookies.db").is_file(), "profile must NEVER be deleted while locked");

        // Case B: Mismatched host symlink -> fails closed!
        std::fs::remove_file(&lock_path).unwrap();
        symlink("other-host.invalid-999999", &lock_path).unwrap();
        let clear_other_host = svc.handle_host_request(HostRequest::BrowserAuthClear, &identity, &env, None);
        assert!(
            matches!(clear_other_host, HostResponse::Error { ref code, .. } if code == "profile-locked"),
            "{clear_other_host:?}"
        );
        assert!(std::fs::symlink_metadata(&lock_path).is_ok());

        // Case C: Non-symlink regular file named SingletonLock -> fails closed!
        std::fs::remove_file(&lock_path).unwrap();
        std::fs::write(&lock_path, b"regular-file").unwrap();
        let clear_regular = svc.handle_host_request(HostRequest::BrowserAuthClear, &identity, &env, None);
        assert!(
            matches!(clear_regular, HostResponse::Error { ref code, .. } if code == "profile-locked"),
            "{clear_regular:?}"
        );

        // Case D: Standalone SingletonSocket without proven-dead SingletonLock -> fails closed!
        std::fs::remove_file(&lock_path).unwrap();
        let socket_path = profile_dir.join("SingletonSocket");
        std::fs::write(&socket_path, b"stale-or-live-unknown").unwrap();
        let clear_orphan_sock = svc.handle_host_request(HostRequest::BrowserAuthClear, &identity, &env, None);
        assert!(
            matches!(clear_orphan_sock, HostResponse::Error { ref code, .. } if code == "profile-locked"),
            "{clear_orphan_sock:?}"
        );

        // Case E: Proven-dead PID on local host with a REGULAR FILE at SingletonSocket ->
        //         MUST fail closed and NEVER delete a regular file at SingletonSocket!
        let true_bin = if std::path::Path::new("/usr/bin/true").is_file() { "/usr/bin/true" } else { "/bin/true" };
        let mut short_child = spawn_tracked(TrackedSpawn {
            kind: OwnedProcessKind::Adapter,
            program: PathBuf::from(true_bin),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
            clear_env: false,
            stdio: SpawnStdio::NullAll,
            hide_window: true,
            browser_root: tmp.path().join("short-root"),
            owned_temp_root: None,
        })
        .unwrap();
        let dead_pid = short_child.child.id();
        let _ = short_child.child.wait();

        symlink(format!("{local_host}-{dead_pid}"), &lock_path).unwrap();
        let resume_regular_sock = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(resume_regular_sock, HostResponse::Error { ref code, .. } if code == "profile-locked"),
            "regular file at SingletonSocket next to dead SingletonLock MUST fail closed: {resume_regular_sock:?}"
        );
        assert!(socket_path.is_file(), "regular file at SingletonSocket must NEVER be deleted!");

        // Case F: Proven-dead PID on local host with real symlink/socket SingletonSocket + symlink
        //         SingletonCookie -> cleaned safely and transitions to Authenticated!
        std::fs::remove_file(&socket_path).unwrap();
        let _ = std::fs::remove_file(&lock_path);
        symlink(format!("{local_host}-{dead_pid}"), &lock_path).unwrap();
        symlink("/tmp/dead-chromium-sock", &socket_path).unwrap();
        let cookie_path = profile_dir.join("SingletonCookie");
        symlink("1234567890", &cookie_path).unwrap();

        let resume_dead = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(resume_dead, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated),
            "proven-dead local PID lock + symlink siblings should be cleaned safely: {resume_dead:?}"
        );
        assert!(std::fs::symlink_metadata(&lock_path).is_err());
        assert!(std::fs::symlink_metadata(&socket_path).is_err());
        assert!(std::fs::symlink_metadata(&cookie_path).is_err());

        let clear_ok = svc.handle_host_request(HostRequest::BrowserAuthClear, &identity, &env, None);
        assert!(
            matches!(clear_ok, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Idle)
        );
        assert!(!profile_dir.exists());
    }

    #[test]
    fn orphan_reconciliation_skips_missing_boot_id_without_verified_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let browser_root = data_dir.join("browser");
        let sleep_bin = if std::path::Path::new("/bin/sleep").is_file() { "/bin/sleep" } else { "/usr/bin/sleep" };

        let mut innocent = spawn_tracked(TrackedSpawn {
            kind: OwnedProcessKind::Adapter,
            program: PathBuf::from(sleep_bin),
            args: vec!["30".into()],
            cwd: None,
            env: Vec::new(),
            clear_env: false,
            stdio: SpawnStdio::NullAll,
            hide_window: true,
            browser_root: browser_root.clone(),
            owned_temp_root: None,
        })
        .unwrap();
        let pid = innocent.child.id();

        let unverified_temp = browser_root.join("tmp").join("keep-unverified-temp");
        std::fs::create_dir_all(&unverified_temp).unwrap();
        std::fs::write(unverified_temp.join("keep.txt"), b"keep").unwrap();

        // Overwrite record with boot_id = None AND missing start_unique/start_version -> MUST NOT signal,
        // MUST retain recovery record in owned-processes.json, and MUST NOT delete owned_temp_root!
        let unverified = OwnedProcessRecord {
            record_id: innocent.record.record_id.clone(),
            kind: OwnedProcessKind::Adapter,
            pid,
            start_unique: None,
            start_version: None,
            started_at: None,
            group: pid,
            session: 0,
            boot_id: None,
            owned_temp_root: Some(unverified_temp.clone()),
            recorded_at_ms: 1,
        };
        record_owned_process(&browser_root, &unverified).unwrap();

        let svc = BrowserService::new();
        assert_eq!(svc.reconcile_orphans(data_dir), 0, "unverified record without boot_id/identity must never signal");
        assert!(matches!(innocent.child.try_wait(), Ok(None)), "process must still be alive");
        let manifest_after = std::fs::read_to_string(browser_root.join(OWNED_PROCESSES_FILE)).unwrap();
        assert!(
            manifest_after.contains(&innocent.record.record_id),
            "unconfirmed recovery entry must be retained in manifest: {manifest_after}"
        );
        assert!(unverified_temp.join("keep.txt").is_file(), "unconfirmed entry temp root must NOT be deleted");

        let _ = innocent.child.kill();
        let _ = innocent.child.wait();
    }

    #[test]
    fn auth_open_owner_binding_rejects_foreign_and_cleans_up_on_disconnect_without_viewer() {
        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let handoff_sock_file = tmp.path().join("owner-bind-sock.txt");
        let fake_xvnc = tmp.path().join("fake-xvnc-owner-bind.sh");
        std::fs::write(
            &fake_xvnc,
            format!(
                "#!/bin/sh\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = \"-rfbunixpath\" ]; then\n    shift\n    : > \"$1\"\n    printf '%s' \"$1\" > '{}'\n    break\n  fi\n  shift\ndone\nexec sleep 30\n",
                handoff_sock_file.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_xvnc, std::fs::Permissions::from_mode(0o755)).unwrap();

        let (mock, state) = MockEngine::new();
        let env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
            ("CF4_XVNC_BIN", fake_xvnc.to_string_lossy().as_ref()),
        ]);
        let linux_identity = test_identity("linux");
        let svc = BrowserService::with_engine(Arc::new(mock)).with_env(env.clone()).with_browser_root(browser_root);

        let (tx_a, _rx_a) = mpsc::channel(4);
        let (tx_b, _rx_b) = mpsc::channel(4);
        let owner_a = ViewerOwner { conn_id: 501, event_tx: tx_a };
        let owner_b = ViewerOwner { conn_id: 502, event_tx: tx_b };

        // Owner A opens manual sign-in WITHOUT calling BrowserViewerStart yet.
        let opened =
            svc.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &linux_identity, &env, Some(owner_a));
        assert!(
            matches!(opened, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
            "{opened:?}"
        );
        let sock_path = PathBuf::from(std::fs::read_to_string(&handoff_sock_file).unwrap().trim());
        assert!(sock_path.exists());

        // Foreign Owner B is rejected on BOTH BrowserAuthOpen (`browser-auth-busy`) AND BrowserViewerStart (`viewer-busy`)!
        let b_open = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None },
            &linux_identity,
            &env,
            Some(owner_b.clone()),
        );
        assert!(matches!(b_open, HostResponse::Error { ref code, .. } if code == "browser-auth-busy"), "{b_open:?}");

        let b_viewer = svc.handle_host_request(
            HostRequest::BrowserViewerStart { cols: Some(640), rows: Some(480) },
            &linux_identity,
            &env,
            Some(owner_b),
        );
        assert!(matches!(b_viewer, HostResponse::Error { ref code, .. } if code == "viewer-busy"), "{b_viewer:?}");

        // Owner A disconnects BEFORE ever starting the viewer -> manual browser + Xvnc STILL tear down cleanly!
        let _ = svc.on_client_disconnect(501);
        assert_eq!(state.closes.load(Ordering::SeqCst), 1, "disconnecting auth owner must close manual browser");
        assert!(!sock_path.exists(), "disconnecting auth owner must tear down headless Xvnc");
        let status = svc.handle_host_request(HostRequest::BrowserAuthStatus, &linux_identity, &env, None);
        assert!(
            matches!(status, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Stopped),
            "{status:?}"
        );

        // Disconnecting mid-login MUST leave the handover-pending marker intact so Resume refuses!
        let resume_after_dc = svc.handle_host_request(HostRequest::BrowserAuthResume, &linux_identity, &env, None);
        assert!(
            matches!(resume_after_dc, HostResponse::Error { ref code, .. } if code == "browser-handover-interrupted"),
            "Resume after mid-login disconnect must fail with browser-handover-interrupted: {resume_after_dc:?}"
        );
    }

    #[test]
    fn manual_browser_resume_requires_positive_clean_exit_no_forced_kill() {
        let tmp = tempfile::tempdir().unwrap();
        let browser_root_a = tmp.path().join("browser-a");
        let browser_root_b = tmp.path().join("browser-b");
        let browser_root_c = tmp.path().join("browser-c");
        let pid_file = tmp.path().join("manual-live.pid");
        let env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
            ("TERM_PROGRAM", "iTerm.app"),
        ]);
        let identity = test_identity("macos");

        // Helper executable that keeps running (simulating a user who has NOT closed the browser yet).
        let live_script = tmp.path().join("manual-stay-open.sh");
        std::fs::write(
            &live_script,
            format!("#!/bin/sh\nprintf '%s' \"$$\" > '{}'\nexec sleep 30\n", pid_file.display()),
        )
        .unwrap();
        std::fs::set_permissions(&live_script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let dummy_adapter = tmp.path().join("dummy-adapter.sh");
        std::fs::write(&dummy_adapter, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&dummy_adapter, std::fs::Permissions::from_mode(0o755)).unwrap();

        // Case A: Still running -> Resume returns `browser-still-open`, NEVER kills child, stays AwaitingLogin!
        let engine_live = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root_a.clone()),
            node_override: Some(PathBuf::from("/bin/sh")),
            adapter_script_override: Some(dummy_adapter.clone()),
            executable_override: Some(live_script),
            ..PlaywrightEngineConfig::default()
        });
        let svc_live =
            BrowserService::with_engine(Arc::new(engine_live)).with_env(env.clone()).with_browser_root(browser_root_a);

        let opened = svc_live.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &identity, &env, None);
        assert!(
            matches!(opened, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
            "{opened:?}"
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !pid_file.is_file() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(15));
        }
        let child_pid: u32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();

        let resume_open = svc_live.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(resume_open, HostResponse::Error { ref code, .. } if code == "browser-still-open"),
            "still-open manual browser must refuse Resume with browser-still-open: {resume_open:?}"
        );
        assert!(cf_process::identity::of(child_pid).is_some(), "Resume MUST NOT force-kill an open manual browser!");
        let status_still = svc_live.handle_host_request(HostRequest::BrowserAuthStatus, &identity, &env, None);
        assert!(
            matches!(status_still, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
            "{status_still:?}"
        );
        // Cleanly stop the live child during AwaitingLogin -> Resume MUST fail with
        // `browser-handover-interrupted` (manual Stop mid-login never grants Authenticated!).
        let stopped_a = svc_live.handle_host_request(HostRequest::BrowserAuthStop, &identity, &env, None);
        assert!(
            matches!(stopped_a, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Stopped),
            "{stopped_a:?}"
        );
        let resume_after_manual_stop =
            svc_live.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(resume_after_manual_stop, HostResponse::Error { ref code, .. } if code == "browser-handover-interrupted"),
            "manual Stop during AwaitingLogin must leave handover-interrupted marker: {resume_after_manual_stop:?}"
        );

        // Case B: Non-zero exit -> Resume returns `browser-handover-interrupted` and transitions to Stopped (NEVER Authenticated)!
        let crash_script = tmp.path().join("manual-exit-nonzero.sh");
        std::fs::write(&crash_script, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&crash_script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let engine_crash = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root_b.clone()),
            node_override: Some(PathBuf::from("/bin/sh")),
            adapter_script_override: Some(dummy_adapter.clone()),
            executable_override: Some(crash_script),
            ..PlaywrightEngineConfig::default()
        });
        let svc_crash = BrowserService::with_engine(Arc::new(engine_crash))
            .with_env(env.clone())
            .with_browser_root(browser_root_b.clone());

        let _ = svc_crash.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &identity, &env, None);
        let resume_interrupted = svc_crash.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(resume_interrupted, HostResponse::Error { ref code, .. } if code == "browser-handover-interrupted"),
            "non-zero exit must refuse Resume with browser-handover-interrupted: {resume_interrupted:?}"
        );
        let status_b = svc_crash.handle_host_request(HostRequest::BrowserAuthStatus, &identity, &env, None);
        assert!(
            matches!(status_b, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Stopped),
            "{status_b:?}"
        );

        // Retrying Resume a SECOND time MUST STILL fail with `browser-handover-interrupted`
        // and NEVER bypass clean exit!
        let resume_interrupted_retry =
            svc_crash.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(resume_interrupted_retry, HostResponse::Error { ref code, .. } if code == "browser-handover-interrupted"),
            "second Resume retry after interrupted handover must STILL fail: {resume_interrupted_retry:?}"
        );
        // Even across a simulated host restart (fresh BrowserService on same browser_root),
        // the persisted `.cf4-handover-interrupted` marker still refuses Resume!
        let (mock_restart, _) = MockEngine::new();
        let svc_restarted =
            BrowserService::with_engine(Arc::new(mock_restart)).with_env(env.clone()).with_browser_root(browser_root_b);
        let resume_after_restart =
            svc_restarted.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(resume_after_restart, HostResponse::Error { ref code, .. } if code == "browser-handover-interrupted"),
            "persisted handover-interrupted marker must survive host restart: {resume_after_restart:?}"
        );

        // Case C: Normal exit 0 -> Resume succeeds and grants Authenticated!
        let clean_script = tmp.path().join("manual-exit-zero.sh");
        std::fs::write(&clean_script, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&clean_script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let engine_clean = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root_c.clone()),
            node_override: Some(PathBuf::from("/bin/sh")),
            adapter_script_override: Some(dummy_adapter),
            executable_override: Some(clean_script),
            ..PlaywrightEngineConfig::default()
        });
        let svc_clean =
            BrowserService::with_engine(Arc::new(engine_clean)).with_env(env.clone()).with_browser_root(browser_root_c);

        let _ = svc_clean.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &identity, &env, None);
        let resume_ok = svc_clean.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(resume_ok, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated),
            "clean exit 0 manual browser must resume to Authenticated: {resume_ok:?}"
        );

        // Legitimate saved-profile reuse after clean Stop -> Resume still works cleanly!
        let clean_stop = svc_clean.handle_host_request(HostRequest::BrowserAuthStop, &identity, &env, None);
        assert!(
            matches!(clean_stop, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Stopped)
        );
        let reuse_ok = svc_clean.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(reuse_ok, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated),
            "saved profile after clean Stop must remain reusable via Resume: {reuse_ok:?}"
        );
    }

    #[test]
    fn authenticated_pipe_crash_and_rpc_error_never_leak_stderr_or_vendor_text() {
        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let profile_dir = browser_root.join("host-profile");
        std::fs::create_dir_all(&profile_dir).unwrap();

        let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("PATH", "/usr/bin:/bin")]);
        let script = tmp.path().join("auth-error-adapter.sh");
        std::fs::write(
            &script,
            r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  [ -z "$id" ] && id=1
  case "$line" in
    *'"method":"init"'*)
      printf '{"id":%s,"ok":true,"result":{"ready":true}}\n' "$id"
      ;;
    *'"action":"selectTab"'*)
      printf '{"id":%s,"ok":false,"error":{"code":"adapter-error","message":"VENDOR_ERR_SECRET raw tab failure"}}\n' "$id"
      ;;
    *'"action":"inspect"'*)
      printf 'STDERR_SECRET_CANARY raw crash trace\n' >&2
      exit 1
      ;;
    *'"method":"close"'*)
      printf '{"id":%s,"ok":true,"result":{"closed":true}}\n' "$id"
      exit 0
      ;;
  esac
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root),
            node_override: Some(PathBuf::from("/bin/sh")),
            adapter_script_override: Some(script),
            ..PlaywrightEngineConfig::default()
        });

        let session = engine
            .start_in_env(
                BrowserLaunchRequest {
                    mode: BrowserLaunchMode::ControlledPersistent,
                    session_key: "auth-pipe-1".to_owned(),
                    profile_dir: Some(profile_dir),
                    url: None,
                },
                &env,
                None,
            )
            .unwrap();

        // 1. Outer RPC error containing VENDOR_ERR_SECRET -> fixed safe message only!
        let rpc_err = session.perform(&BrowserAction::SelectTab { tab_ref: "tab-99".to_owned() }).unwrap_err();
        let rpc_msg = rpc_err.to_string();
        assert!(!rpc_msg.contains("VENDOR_ERR_SECRET"), "raw RPC error leaked in auth mode: {rpc_msg}");
        assert!(rpc_msg.contains("authenticated browser action failed"), "{rpc_msg}");

        // 2. Crash with STDERR_SECRET_CANARY on stderr -> fixed safe message only!
        let crash_err = session.perform(&BrowserAction::Inspect).unwrap_err();
        let crash_msg = crash_err.to_string();
        assert!(!crash_msg.contains("STDERR_SECRET_CANARY"), "raw stderr leaked in auth mode: {crash_msg}");
        assert!(crash_msg.contains("authenticated browser session exited unexpectedly"), "{crash_msg}");

        let _ = session.close(2000);
    }

    #[test]
    fn playwright_self_test_and_runtime_fingerprint() {
        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("PATH", "/usr/bin:/bin")]);

        // 1. Broken adapter script (exits non-zero during init) -> self_test_in_env returns available = false!
        let bad_script = tmp.path().join("bad-adapter.sh");
        std::fs::write(&bad_script, "#!/bin/sh\nexit 2\n").unwrap();
        std::fs::set_permissions(&bad_script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let bad_engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root.clone()),
            node_override: Some(PathBuf::from("/bin/sh")),
            adapter_script_override: Some(bad_script),
            ..PlaywrightEngineConfig::default()
        });
        let bad_res = bad_engine.self_test_in_env(&env);
        assert!(!bad_res.available, "broken adapter must fail self_test_in_env: {bad_res:?}");
        assert!(bad_res.detail.is_some());

        // 2. Working mock stdio JSON-RPC adapter script -> self_test_in_env runs real init + close & passes!
        let good_script = tmp.path().join("good-adapter.sh");
        std::fs::write(
            &good_script,
            r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  [ -z "$id" ] && id=1
  case "$line" in
    *'"method":"init"'*)
      printf '{"id":%s,"ok":true,"result":{"ready":true}}\n' "$id"
      ;;
    *'"method":"close"'*)
      printf '{"id":%s,"ok":true,"result":{"closed":true}}\n' "$id"
      exit 0
      ;;
    *)
      printf '{"id":%s,"ok":true,"result":{}}\n' "$id"
      ;;
  esac
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&good_script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let good_engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root),
            node_override: Some(PathBuf::from("/bin/sh")),
            adapter_script_override: Some(good_script.clone()),
            ..PlaywrightEngineConfig::default()
        });
        let ok_res = good_engine.self_test_in_env(&env);
        assert!(ok_res.available, "working adapter must pass self_test_in_env: {ok_res:?}");

        let fp1 = good_engine.runtime_fingerprint_in_env(&env);
        assert_eq!(fp1.len(), 64);
        std::fs::write(&good_script, format!("{}\n# bumped\n", std::fs::read_to_string(&good_script).unwrap()))
            .unwrap();
        let fp2 = good_engine.runtime_fingerprint_in_env(&env);
        assert_ne!(fp1, fp2, "runtime_fingerprint_in_env must change when adapter override changes");
    }

    /// End-to-end two-client IPC test over real `HostServer` + `HostClient` proving:
    /// 1. Client A calling `BrowserViewerStart` on an `Idle` project is refused (`viewer-not-awaiting-login`);
    /// 2. Client B calling `BrowserAuthOpen` binds `conn_id_B` (passed through by `server.rs`);
    /// 3. Client A calling `BrowserViewerStart` or `BrowserAuthOpen` is refused (`viewer-busy` /
    ///    `browser-auth-busy`) and CANNOT hijack first attachment;
    /// 4. Disconnecting Client B BEFORE `BrowserViewerStart` triggers `on_client_disconnect(conn_id_B)`
    ///    and tears down the `AwaitingLogin` manual browser cleanly, transitioning state to `Stopped`!
    #[tokio::test]
    async fn two_client_host_server_ipc_auth_open_owner_binding_and_disconnect_teardown() {
        use crate::client::HostClient;
        use crate::server::HostServer;
        use crate::BoardConfig;

        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("host-auth-owner.sock");
        let work_dir = tmp.path().join("demo-repo");
        std::fs::create_dir_all(&work_dir).unwrap();
        let browser_root = tmp.path().join("browser");

        let (mock, state) = MockEngine::new();
        let env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("TERM_PROGRAM", "iTerm.app"),
            ("DISPLAY", ":99"),
        ]);
        let shared_browser =
            Arc::new(BrowserService::with_engine(Arc::new(mock)).with_env(env.clone()).with_browser_root(browser_root));

        let cfg = BoardConfig {
            ledger_path: tmp.path().join("board.sqlite3"),
            launches_root: tmp.path().join("launches"),
            cf4: "/usr/bin/true".into(),
            env,
            harnesses: Vec::new(),
            leftovers: crate::Leftovers::default(),
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };

        let server = Arc::new(HostServer::new(&sock).with_browser(Arc::clone(&shared_browser)).with_board(cfg));
        let shutdown = server.shutdown_handle();
        let run_task = {
            let srv = Arc::clone(&server);
            tokio::spawn(async move { srv.run().await })
        };
        for _ in 0..100 {
            if sock.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        {
            let ledger = cf_ledger::Ledger::open(&tmp.path().join("board.sqlite3")).unwrap();
            ledger.project_add("demo", "Demo", &work_dir.to_string_lossy(), 1).unwrap();
        }

        let (client_a, _) = HostClient::connect(&sock, "desktop-client-a").await.unwrap();
        let (client_b, _) = HostClient::connect(&sock, "desktop-client-b").await.unwrap();

        // 1. Client A calling BrowserViewerStart while Idle MUST be refused!
        let a_idle_viewer =
            client_a.request(HostRequest::BrowserViewerStart { cols: Some(800), rows: Some(600) }).await.unwrap();
        assert!(
            matches!(a_idle_viewer, HostResponse::Error { ref code, .. } if code == "viewer-not-awaiting-login"),
            "Idle BrowserViewerStart must be refused: {a_idle_viewer:?}"
        );

        // 2. Client B calling BrowserAuthOpen succeeds and binds conn_id_B!
        let b_open = client_b.request(HostRequest::BrowserAuthOpen { url: None }).await.unwrap();
        assert!(
            matches!(b_open, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
            "{b_open:?}"
        );
        assert_eq!(state.starts.lock().unwrap().len(), 1);
        assert_eq!(state.closes.load(Ordering::SeqCst), 0);

        // 3. Client A calling BrowserViewerStart or BrowserAuthOpen is refused (`viewer-busy` / `browser-auth-busy`)!
        let a_hijack_viewer =
            client_a.request(HostRequest::BrowserViewerStart { cols: Some(800), rows: Some(600) }).await.unwrap();
        assert!(
            matches!(a_hijack_viewer, HostResponse::Error { ref code, .. } if code == "viewer-busy"),
            "Client A must NOT hijack first attachment while Client B owns AwaitingLogin: {a_hijack_viewer:?}"
        );

        let a_hijack_open = client_a.request(HostRequest::BrowserAuthOpen { url: None }).await.unwrap();
        assert!(
            matches!(a_hijack_open, HostResponse::Error { ref code, .. } if code == "browser-auth-busy"),
            "Client A must get browser-auth-busy while Client B owns AwaitingLogin: {a_hijack_open:?}"
        );
        // Client A ALSO cannot Resume, Clear, or Stop Client B's active AwaitingLogin session (even when
        // Client B's manual browser exited cleanly)!
        let a_hijack_resume = client_a.request(HostRequest::BrowserAuthResume).await.unwrap();
        assert!(
            matches!(a_hijack_resume, HostResponse::Error { ref code, .. } if code == "browser-auth-busy"),
            "Client A must NOT Resume Client B's AwaitingLogin: {a_hijack_resume:?}"
        );
        let a_hijack_clear = client_a.request(HostRequest::BrowserAuthClear).await.unwrap();
        assert!(
            matches!(a_hijack_clear, HostResponse::Error { ref code, .. } if code == "browser-auth-busy"),
            "Client A must NOT Clear Client B's AwaitingLogin: {a_hijack_clear:?}"
        );
        let a_hijack_stop = client_a.request(HostRequest::BrowserAuthStop).await.unwrap();
        assert!(
            matches!(a_hijack_stop, HostResponse::Error { ref code, .. } if code == "browser-auth-busy"),
            "Client A must NOT Stop Client B's AwaitingLogin: {a_hijack_stop:?}"
        );
        assert_eq!(state.starts.lock().unwrap().len(), 1, "foreign Auth calls must NOT spawn or alter manual browser");
        assert_eq!(state.closes.load(Ordering::SeqCst), 0);

        // 4. Disconnecting Client B BEFORE BrowserViewerStart triggers on_client_disconnect(conn_id_B)
        //    and tears down the AwaitingLogin manual browser cleanly -> state becomes Stopped!
        drop(client_b);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while state.closes.load(Ordering::SeqCst) == 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "disconnecting Client B before BrowserViewerStart did not close manual browser"
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(!shared_browser.observed_disconnects().is_empty());

        let status_after = client_a.request(HostRequest::BrowserAuthStatus).await.unwrap();
        assert!(
            matches!(status_after, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Stopped),
            "disconnecting Client B must move auth state to Stopped: {status_after:?}"
        );

        // 5. Because Client B disconnected mid-login without a CleanZero exit, the pre-launch
        //    `.cf4-handover-interrupted` marker MUST prevent Resume from granting Authenticated!
        let resume_after_dc = client_a.request(HostRequest::BrowserAuthResume).await.unwrap();
        assert!(
            matches!(resume_after_dc, HostResponse::Error { ref code, .. } if code == "browser-handover-interrupted"),
            "Resume after Client B disconnected mid-login must fail with browser-handover-interrupted: {resume_after_dc:?}"
        );
        let status_still_stopped = client_a.request(HostRequest::BrowserAuthStatus).await.unwrap();
        assert!(
            matches!(status_still_stopped, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Stopped),
            "auth state must stay Stopped after refused Resume: {status_still_stopped:?}"
        );

        drop(client_a);
        let _ = shutdown.send(true);
        let _ = run_task.await;
    }

    #[tokio::test]
    async fn failed_reopen_tears_down_prior_viewer_and_display_preventing_inheritance() {
        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let handoff_sock_file = tmp.path().join("reopen-sock.txt");
        let fake_xvnc = tmp.path().join("fake-xvnc-reopen.sh");
        std::fs::write(
            &fake_xvnc,
            format!(
                "#!/bin/sh\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = \"-rfbunixpath\" ]; then\n    shift\n    printf '%s' \"$1\" > '{}'\n    break\n  fi\n  shift\ndone\nexec sleep 30\n",
                handoff_sock_file.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_xvnc, std::fs::Permissions::from_mode(0o755)).unwrap();

        let stop_flag = Arc::new(AtomicBool::new(false));
        let srv_stop = Arc::clone(&stop_flag);
        let handoff_watch = handoff_sock_file.clone();
        let rfb_thread = std::thread::spawn(move || {
            let mut last_bound = String::new();
            while !srv_stop.load(Ordering::SeqCst) {
                if let Ok(path_str) = std::fs::read_to_string(&handoff_watch) {
                    let trimmed = path_str.trim().to_owned();
                    if !trimmed.is_empty() && trimmed != last_bound {
                        last_bound = trimmed.clone();
                        let sock_path = PathBuf::from(&trimmed);
                        let _ = std::fs::remove_file(&sock_path);
                        if let Ok(listener) = UnixListener::bind(&sock_path) {
                            let _ = listener.set_nonblocking(true);
                            let stop_conn = Arc::clone(&srv_stop);
                            std::thread::spawn(move || {
                                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                                while !stop_conn.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                                    match listener.accept() {
                                        Ok((mut stream, _)) => {
                                            let _ = stream.set_nonblocking(false);
                                            let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
                                            let _ = stream.write_all(b"RFB 003.008\n");
                                            let mut ver = [0u8; 12];
                                            if stream.read_exact(&mut ver).is_err() {
                                                continue;
                                            }
                                            let _ = stream.write_all(&[1, 1]);
                                            let mut ch = [0u8; 1];
                                            if stream.read_exact(&mut ch).is_err() {
                                                continue;
                                            }
                                            let _ = stream.write_all(&0u32.to_be_bytes());
                                            let mut ci = [0u8; 1];
                                            if stream.read_exact(&mut ci).is_err() {
                                                continue;
                                            }
                                            let mut init = Vec::new();
                                            init.extend_from_slice(&64u16.to_be_bytes());
                                            init.extend_from_slice(&48u16.to_be_bytes());
                                            init.extend_from_slice(&[
                                                32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0,
                                            ]);
                                            init.extend_from_slice(&4u32.to_be_bytes());
                                            init.extend_from_slice(b"mock");
                                            let _ = stream.write_all(&init);
                                            while !stop_conn.load(Ordering::SeqCst) {
                                                let mut b = [0u8; 64];
                                                match stream.read(&mut b) {
                                                    Ok(0) => break,
                                                    Ok(_) => {}
                                                    Err(e)
                                                        if matches!(
                                                            e.kind(),
                                                            std::io::ErrorKind::WouldBlock
                                                                | std::io::ErrorKind::TimedOut
                                                        ) => {}
                                                    Err(_) => break,
                                                }
                                            }
                                        }
                                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                            std::thread::sleep(Duration::from_millis(10));
                                        }
                                        Err(_) => return,
                                    }
                                }
                            });
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        });

        let (mock, state) = MockEngine::new();
        let env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
            ("CF4_XVNC_BIN", fake_xvnc.to_string_lossy().as_ref()),
        ]);
        let linux_identity = test_identity("linux");
        let svc = BrowserService::with_engine(Arc::new(mock)).with_env(env.clone()).with_browser_root(browser_root);

        let (tx_a, _rx_a) = mpsc::channel::<HostEvent>(16);
        let (tx_b, _rx_b) = mpsc::channel::<HostEvent>(16);
        let owner_a = ViewerOwner { conn_id: 701, event_tx: tx_a };
        let owner_b = ViewerOwner { conn_id: 702, event_tx: tx_b };

        // 1. Owner A opens manual browser AND attaches remote viewer.
        let open_a = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None },
            &linux_identity,
            &env,
            Some(owner_a.clone()),
        );
        assert!(
            matches!(open_a, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin)
        );

        let viewer_a = svc.handle_host_request(
            HostRequest::BrowserViewerStart { cols: Some(640), rows: Some(480) },
            &linux_identity,
            &env,
            Some(owner_a.clone()),
        );
        assert!(matches!(viewer_a, HostResponse::BrowserViewer { ref session } if session.active), "{viewer_a:?}");
        assert_eq!(svc.active_viewer_count(701), 1);
        let sock_a = PathBuf::from(std::fs::read_to_string(&handoff_sock_file).unwrap().trim());
        assert!(sock_a.exists());

        // 2. Owner A calls BrowserAuthOpen again while engine.start fails -> MUST tear down A's prior
        //    viewer AND Xvnc display completely!
        state.fail_next_start.store(true, Ordering::SeqCst);
        let reopen_fail = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None },
            &linux_identity,
            &env,
            Some(owner_a.clone()),
        );
        assert!(
            matches!(reopen_fail, HostResponse::Error { ref code, .. } if code == "browser-unavailable"),
            "{reopen_fail:?}"
        );
        assert_eq!(svc.active_viewer_count(701), 0, "failed reopen MUST tear down prior active viewer!");
        assert!(!sock_a.exists(), "failed reopen MUST tear down prior Xvnc display socket!");

        // 3. Owner B opening afterward gets a fresh display socket (cannot inherit A's display!)
        //    and attaches its own viewer.
        let open_b = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None },
            &linux_identity,
            &env,
            Some(owner_b.clone()),
        );
        assert!(
            matches!(open_b, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin)
        );
        let viewer_b = svc.handle_host_request(
            HostRequest::BrowserViewerStart { cols: Some(640), rows: Some(480) },
            &linux_identity,
            &env,
            Some(owner_b.clone()),
        );
        assert!(matches!(viewer_b, HostResponse::BrowserViewer { ref session } if session.active), "{viewer_b:?}");
        assert_eq!(svc.active_viewer_count(702), 1);
        let sock_b = PathBuf::from(std::fs::read_to_string(&handoff_sock_file).unwrap().trim());
        assert!(sock_b.exists());
        assert_ne!(sock_a, sock_b, "Owner B must get a fresh display, never inherit Owner A's torn-down display");

        // 4. Owner B repeats BrowserAuthOpen while drain fails with CleanupPending (`close_pending_count = 2`):
        //    MUST return `browser-cleanup-pending`, IMMEDIATELY revoke Owner B's active viewer AND
        //    tear down Owner B's Xvnc display socket so a later opener NEVER inherits B's display!
        state.close_pending_count.store(2, Ordering::SeqCst);
        let reopen_drain_fail =
            svc.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &linux_identity, &env, Some(owner_b));
        assert!(
            matches!(reopen_drain_fail, HostResponse::Error { ref code, .. } if code == "browser-cleanup-pending"),
            "failed reopen drain must return browser-cleanup-pending: {reopen_drain_fail:?}"
        );
        assert_eq!(
            svc.active_viewer_count(702),
            0,
            "failed reopen drain with CleanupPending MUST revoke prior active viewer!"
        );
        assert!(!sock_b.exists(), "failed reopen drain with CleanupPending MUST tear down prior Xvnc display socket!");

        // Once pending close clears (`close_pending_count` is now 0), Owner A opens and gets a
        // brand-new display socket, never inheriting Owner B's display/viewer!
        let open_a2 =
            svc.handle_host_request(HostRequest::BrowserAuthOpen { url: None }, &linux_identity, &env, Some(owner_a));
        assert!(
            matches!(open_a2, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
            "{open_a2:?}"
        );
        let sock_a2 = PathBuf::from(std::fs::read_to_string(&handoff_sock_file).unwrap().trim());
        assert!(sock_a2.exists());
        assert_ne!(sock_a2, sock_b, "Owner A must get a brand-new display after B's failed reopen drain!");
        assert_ne!(sock_a2, sock_a);

        let _ = svc.stop_all_sessions();
        stop_flag.store(true, Ordering::SeqCst);
        let _ = rfb_thread.join();
    }

    #[test]
    fn real_embedded_browser_adapter_decodes_rust_browser_actions_and_combined_wait() {
        let Some(node_bin) = crate::found::program(&Env::from_process(), "node") else {
            eprintln!("node is not installed: real embedded browser-adapter.mjs test skipped");
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let log_path = tmp.path().join("playwright-calls.jsonl");
        let fake_chromium = tmp.path().join("fake-chromium");
        std::fs::write(&fake_chromium, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&fake_chromium, std::fs::Permissions::from_mode(0o755)).unwrap();

        let stub_playwright = tmp.path().join("stub-playwright.mjs");
        std::fs::write(
            &stub_playwright,
            format!(
                r##"import fs from "node:fs";
const LOG = {log_path};
function record(entry) {{
  fs.appendFileSync(LOG, JSON.stringify(entry) + "\n");
}}
function makePage(id) {{
  let currentUrl = "about:blank";
  const listeners = new Map();
  return {{
    on(evt, fn) {{
      const list = listeners.get(evt) || [];
      list.push(fn);
      listeners.set(evt, list);
    }},
    url() {{ return currentUrl; }},
    async title() {{ return "Stub Page"; }},
    async setViewportSize(vp) {{ record({{ op: "setViewportSize", vp }}); }},
    async emulateMedia(opts) {{ record({{ op: "emulateMedia", opts }}); }},
    async goto(url) {{ currentUrl = url; record({{ op: "goto", url }}); }},
    async bringToFront() {{ record({{ op: "bringToFront", id }}); }},
    async close() {{
      record({{ op: "close", id }});
      for (const fn of listeners.get("close") || []) fn();
    }},
    locator(selector) {{
      return {{
        first() {{
          return {{
            async click(opts) {{ record({{ op: "click", selector, opts }}); }},
            async fill(value, opts) {{ record({{ op: "fill", selector, value, opts }}); }},
          }};
        }},
      }};
    }},
    keyboard: {{
      async press(key, opts) {{ record({{ op: "press", key, opts }}); }},
    }},
    async waitForSelector(selector, opts) {{
      record({{ op: "waitForSelector", selector, timeout: opts?.timeout }});
    }},
    getByText(text) {{
      return {{
        first() {{
          return {{
            async waitFor(opts) {{
              record({{ op: "waitForText", text, timeout: opts?.timeout }});
              if (text === "MISSING_TEXT") {{
                throw new Error("text not found: MISSING_TEXT");
              }}
            }},
          }};
        }},
      }};
    }},
    async waitForTimeout(ms) {{ record({{ op: "waitForTimeout", ms }}); }},
    async evaluate() {{
      return {{
        items: [
          {{ selector: "#submit-btn", tag: "button", type: "", role: "button", label: "Submit", valueSnippet: "", sensitive: false }},
          {{ selector: "#email-input", tag: "input", type: "email", role: "textbox", label: "Email", valueSnippet: "", sensitive: false }},
        ],
        textPreview: "Stub sign-in page",
      }};
    }},
  }};
}}
export const chromium = {{
  async launch(opts) {{
    record({{ op: "launch", chromiumSandbox: opts.chromiumSandbox }});
    return {{
      async newContext(ctxOpts) {{
        record({{ op: "newContext", ctxOpts }});
        let pageSeq = 0;
        return {{
          async newPage() {{
            pageSeq += 1;
            return makePage(`page-${{pageSeq}}`);
          }},
          async close() {{ record({{ op: "closeContext" }}); }},
        }};
      }},
      async close() {{ record({{ op: "closeBrowser" }}); }},
    }};
  }},
}};
export default {{ chromium }};
"##,
                log_path = serde_json::to_string(&log_path.to_string_lossy().into_owned()).unwrap(),
            ),
        )
        .unwrap();

        let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref())]);
        let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env),
            browser_root_override: Some(browser_root),
            node_override: Some(node_bin),
            adapter_script_override: None, // Exercise the REAL embedded `assets/browser-adapter.mjs`!
            executable_override: Some(fake_chromium),
            playwright_module_override: Some(stub_playwright),
            allow_no_sandbox: false,
        });

        let session = engine
            .start(BrowserLaunchRequest {
                mode: BrowserLaunchMode::Disposable,
                session_key: "adapter-wire-1".to_owned(),
                profile_dir: None,
                url: None,
            })
            .expect("real embedded adapter should start with stub Playwright module");

        // 1. `Open` with snake_case `color_scheme` + `viewport`.
        let open_res = session
            .perform(&BrowserAction::Open {
                url: "http://127.0.0.1:3000/login".to_owned(),
                viewport: Some("mobile".to_owned()),
                color_scheme: Some("dark".to_owned()),
            })
            .unwrap();
        assert!(open_res.ok, "{open_res:?}");
        assert_eq!(open_res.tab_ref.as_deref(), Some("tab-1"));
        assert!(open_res.observation.contains("[el-1-1] button \"Submit\""), "{}", open_res.observation);
        assert!(open_res.observation.contains("[el-1-2] input[email] \"Email\""), "{}", open_res.observation);

        // 2. `Click` with snake_case `element_ref`.
        let click_res = session.perform(&BrowserAction::Click { element_ref: "el-1-1".to_owned() }).unwrap();
        assert!(click_res.ok, "Click must decode snake_case element_ref: {click_res:?}");

        // 3. `Fill` with snake_case `element_ref` (generation bumped to 2 after Click).
        let fill_res = session
            .perform(&BrowserAction::Fill { element_ref: "el-2-2".to_owned(), value: "alice@example.test".to_owned() })
            .unwrap();
        assert!(fill_res.ok, "Fill must decode snake_case element_ref: {fill_res:?}");
        assert!(!fill_res.observation.contains("alice@example.test"));

        // 4. `Wait` with BOTH `selector` AND `text` AND snake_case `timeout_ms`.
        let wait_ok = session
            .perform(&BrowserAction::Wait {
                selector: Some("#ready".to_owned()),
                text: Some("Loaded".to_owned()),
                timeout_ms: Some(1234),
            })
            .unwrap();
        assert!(wait_ok.ok, "combined Wait must succeed when both match: {wait_ok:?}");

        // 5. Combined `Wait` MUST NOT skip `text` when `selector` is also provided!
        let wait_missing_text = session
            .perform(&BrowserAction::Wait {
                selector: Some("#ready".to_owned()),
                text: Some("MISSING_TEXT".to_owned()),
                timeout_ms: Some(450),
            })
            .unwrap();
        assert!(
            !wait_missing_text.ok,
            "combined Wait must fail when selector matches but text does not: {wait_missing_text:?}"
        );

        // 6. `SelectTab` with snake_case `tab_ref`.
        let select_res = session.perform(&BrowserAction::SelectTab { tab_ref: "tab-1".to_owned() }).unwrap();
        assert!(select_res.ok, "SelectTab must decode snake_case tab_ref: {select_res:?}");

        // 7. `CloseTab` with snake_case `tab_ref`.
        let close_tab_res = session.perform(&BrowserAction::CloseTab { tab_ref: "tab-1".to_owned() }).unwrap();
        assert!(close_tab_res.ok, "CloseTab must decode snake_case tab_ref: {close_tab_res:?}");
        assert!(close_tab_res.open_tabs.is_empty(), "{close_tab_res:?}");

        // 8. `CloseSession`.
        let close_sess_res = session.perform(&BrowserAction::CloseSession).unwrap();
        assert!(close_sess_res.ok, "{close_sess_res:?}");
        let _ = session.close(2_000);

        // Verify the exact Playwright API calls recorded by the stub module.
        let calls: Vec<serde_json::Value> = std::fs::read_to_string(&log_path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();

        assert!(
            calls.iter().any(|c| c["op"] == "setViewportSize" && c["vp"]["width"] == 390 && c["vp"]["height"] == 844),
            "expected mobile viewport call: {calls:?}"
        );
        assert!(
            calls.iter().any(|c| c["op"] == "emulateMedia" && c["opts"]["colorScheme"] == "dark"),
            "expected dark color_scheme emulateMedia call: {calls:?}"
        );
        assert!(
            calls.iter().any(|c| c["op"] == "click" && c["selector"] == "#submit-btn"),
            "expected click(#submit-btn): {calls:?}"
        );
        assert!(
            calls
                .iter()
                .any(|c| c["op"] == "fill" && c["selector"] == "#email-input" && c["value"] == "alice@example.test"),
            "expected fill(#email-input): {calls:?}"
        );
        assert!(
            calls.iter().any(|c| c["op"] == "waitForSelector" && c["selector"] == "#ready" && c["timeout"] == 1234),
            "expected waitForSelector with timeout_ms=1234: {calls:?}"
        );
        assert!(
            calls.iter().any(|c| c["op"] == "waitForText"
                && c["text"] == "Loaded"
                && c["timeout"].as_u64().is_some_and(|t| t > 0 && t <= 1234)),
            "expected waitForText('Loaded') within remaining timeout_ms=1234: {calls:?}"
        );
        assert!(
            calls.iter().any(|c| c["op"] == "waitForSelector" && c["selector"] == "#ready" && c["timeout"] == 450),
            "expected second waitForSelector with timeout_ms=450: {calls:?}"
        );
        assert!(
            calls.iter().any(|c| c["op"] == "waitForText"
                && c["text"] == "MISSING_TEXT"
                && c["timeout"].as_u64().is_some_and(|t| t > 0 && t <= 450)),
            "expected waitForText('MISSING_TEXT') not skipped after selector wait: {calls:?}"
        );
        assert!(calls.iter().any(|c| c["op"] == "bringToFront" && c["id"] == "page-1"), "{calls:?}");
        assert!(calls.iter().any(|c| c["op"] == "close" && c["id"] == "page-1"), "{calls:?}");
    }

    /// End-to-end verification of the single host-shared persistent CF4 browser profile (`m-5229`):
    /// 1. Legacy `<browser_root>/profiles/<slug>` directories are NEVER auto-imported or deleted.
    /// 2. `AwaitingLogin` suspends `BrowserRun(Authenticated)` and `BrowserDiagnose` host-wide
    ///    across all projects while `BrowserRun(Isolated)` stays independent on every project.
    /// 3. Strictly one agent across the host holds `ControlledPersistent` at a time; switching
    ///    projects reuses `<browser_root>/host-profile` logins in a fresh process/session boundary.
    /// 4. Host restart restores `Stopped` (never implicit `Authenticated`); explicit Owner
    ///    `Resume` re-enables shared profile access.
    /// 5. `Stop` preserves `<browser_root>/host-profile`; explicit Owner `Clear` deletes
    ///    `<browser_root>/host-profile` while leaving legacy `profiles/` untouched.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn host_shared_profile_reused_across_projects_restart_and_explicit_stop_vs_clear() {
        use crate::client::HostClient;
        use crate::server::HostServer;
        use crate::BoardConfig;

        let tmp = tempfile::tempdir().unwrap();
        let sock1 = tmp.path().join("host-shared-1.sock");
        let work_a = tmp.path().join("alpha-repo");
        let work_b = tmp.path().join("beta-repo");
        std::fs::create_dir_all(&work_a).unwrap();
        std::fs::create_dir_all(&work_b).unwrap();
        let browser_root = tmp.path().join("browser");
        let ledger_path = tmp.path().join("board.sqlite3");

        // Plant legacy per-project profile from older versions -> MUST be ignored and untouched!
        let legacy_profile = browser_root.join("profiles").join("alpha");
        std::fs::create_dir_all(&legacy_profile).unwrap();
        let legacy_cookie = legacy_profile.join("Cookies");
        std::fs::write(&legacy_cookie, b"LEGACY_UNTOUCHED").unwrap();

        let (mock1, state1) = MockEngine::new();
        let env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("TERM_PROGRAM", "iTerm.app"),
            ("DISPLAY", ":99"),
        ]);
        let shared_browser1 = Arc::new(
            BrowserService::with_engine(Arc::new(mock1)).with_env(env.clone()).with_browser_root(browser_root.clone()),
        );

        let make_cfg = || BoardConfig {
            ledger_path: ledger_path.clone(),
            launches_root: tmp.path().join("launches"),
            cf4: "/usr/bin/true".into(),
            env: env.clone(),
            harnesses: Vec::new(),
            leftovers: crate::Leftovers::default(),
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };

        {
            let ledger = cf_ledger::Ledger::open(&ledger_path).unwrap();
            ledger.project_add("alpha", "Alpha", &work_a.to_string_lossy(), 1000).unwrap();
            ledger.project_add("beta", "Beta", &work_b.to_string_lossy(), 1001).unwrap();
        }

        let server1 =
            Arc::new(HostServer::new(&sock1).with_browser(Arc::clone(&shared_browser1)).with_board(make_cfg()));
        let shutdown1 = server1.shutdown_handle();
        let run1 = {
            let srv = Arc::clone(&server1);
            tokio::spawn(async move { srv.run().await })
        };
        let (client, _) = loop {
            if let Ok(conn) = HostClient::connect(&sock1, "desktop-shared").await {
                break conn;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };

        // 1. Legacy `profiles/alpha` does NOT populate host status (stays Idle).
        let init_status = client.request(HostRequest::BrowserAuthStatus).await.unwrap();
        assert!(
            matches!(init_status, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Idle),
            "legacy profiles/ must never be auto-imported: {init_status:?}"
        );

        // 2. Owner opens sign-in browser -> `<browser_root>/host-profile` created; AwaitingLogin
        //    suspends Authenticated and BrowserDiagnose host-wide while Isolated works on BOTH projects!
        let opened = client.request(HostRequest::BrowserAuthOpen { url: None }).await.unwrap();
        assert!(
            matches!(opened, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
            "{opened:?}"
        );
        let host_profile = AuthRegistry::host_profile_dir(&browser_root).unwrap();
        assert_eq!(host_profile, browser_root.join("host-profile"));
        assert!(host_profile.is_dir());
        let host_cookie = host_profile.join("Cookies");
        std::fs::write(&host_cookie, b"HOST_SHARED_COOKIES").unwrap();

        for slug in ["alpha", "beta"] {
            let auth_refused = client
                .request(HostRequest::Board {
                    member: None,
                    project: Some(slug.into()),
                    call: BoardCall::BrowserRun {
                        target: BrowserTarget::Authenticated,
                        action: BrowserAction::Inspect,
                    },
                    session: None,
                    op_id: None,
                })
                .await
                .unwrap();
            assert!(
                matches!(auth_refused, HostResponse::Error { .. }),
                "AwaitingLogin must suspend Authenticated on {slug}: {auth_refused:?}"
            );

            let diag_refused = client
                .request(HostRequest::Board {
                    member: None,
                    project: Some(slug.into()),
                    call: BoardCall::BrowserDiagnose {
                        target: BrowserTarget::Isolated,
                        kind: BrowserDiagnosticKind::InternalTraceMetrics,
                        url: Some("http://127.0.0.1:3000/diag".into()),
                    },
                    session: None,
                    op_id: None,
                })
                .await
                .unwrap();
            assert!(
                matches!(diag_refused, HostResponse::Error { .. }),
                "AwaitingLogin must suspend BrowserDiagnose on {slug}: {diag_refused:?}"
            );

            let iso_ok = client
                .request(HostRequest::Board {
                    member: None,
                    project: Some(slug.into()),
                    call: BoardCall::BrowserRun {
                        target: BrowserTarget::Isolated,
                        action: BrowserAction::Open {
                            url: format!("http://127.0.0.1:3000/{slug}"),
                            viewport: None,
                            color_scheme: None,
                        },
                    },
                    session: None,
                    op_id: None,
                })
                .await
                .unwrap();
            assert!(
                matches!(iso_ok, HostResponse::Board { ref reply } if matches!(**reply, BoardReply::BrowserAction { ref result } if result.ok)),
                "Isolated must stay independent during AwaitingLogin on {slug}: {iso_ok:?}"
            );
        }
        {
            let starts = state1.starts.lock().unwrap();
            let iso_starts: Vec<_> = starts.iter().filter(|s| s.mode == BrowserLaunchMode::Disposable).collect();
            assert_eq!(iso_starts.len(), 2);
            assert!(iso_starts.iter().all(|s| s.profile_dir.is_none()), "Isolated must never mount host-profile");
        }

        // 3. Resume -> Authenticated; alpha acquires ControlledPersistent; concurrent beta is refused;
        //    after alpha closes, beta launches a FRESH ControlledPersistent on the SAME host-profile!
        let resumed = client.request(HostRequest::BrowserAuthResume).await.unwrap();
        assert!(
            matches!(resumed, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated),
            "{resumed:?}"
        );

        let alpha_run = client
            .request(HostRequest::Board {
                member: None,
                project: Some("alpha".into()),
                call: BoardCall::BrowserRun {
                    target: BrowserTarget::Authenticated,
                    action: BrowserAction::Open {
                        url: "https://app.example.test/alpha".into(),
                        viewport: None,
                        color_scheme: None,
                    },
                },
                session: None,
                op_id: None,
            })
            .await
            .unwrap();
        let alpha_title = match alpha_run {
            HostResponse::Board { reply } => match *reply {
                BoardReply::BrowserAction { result } if result.ok => result.title.unwrap_or_default(),
                other => panic!("expected ok BrowserAction on alpha, got {other:?}"),
            },
            other => panic!("expected Board reply on alpha, got {other:?}"),
        };

        let beta_busy = client
            .request(HostRequest::Board {
                member: None,
                project: Some("beta".into()),
                call: BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
                session: None,
                op_id: None,
            })
            .await
            .unwrap();
        assert!(
            matches!(beta_busy, HostResponse::Error { ref message, .. } if message.contains("another active run")),
            "host-wide exclusivity must refuse beta while alpha holds host profile: {beta_busy:?}"
        );

        let alpha_close = client
            .request(HostRequest::Board {
                member: None,
                project: Some("alpha".into()),
                call: BoardCall::BrowserRun {
                    target: BrowserTarget::Authenticated,
                    action: BrowserAction::CloseSession,
                },
                session: None,
                op_id: None,
            })
            .await
            .unwrap();
        assert!(
            matches!(alpha_close, HostResponse::Board { ref reply } if matches!(**reply, BoardReply::BrowserAction { ref result } if result.ok))
        );

        let beta_run = client
            .request(HostRequest::Board {
                member: None,
                project: Some("beta".into()),
                call: BoardCall::BrowserRun {
                    target: BrowserTarget::Authenticated,
                    action: BrowserAction::Open {
                        url: "https://app.example.test/beta".into(),
                        viewport: None,
                        color_scheme: None,
                    },
                },
                session: None,
                op_id: None,
            })
            .await
            .unwrap();
        let beta_title = match beta_run {
            HostResponse::Board { reply } => match *reply {
                BoardReply::BrowserAction { result } if result.ok => result.title.unwrap_or_default(),
                other => panic!("expected ok BrowserAction on beta, got {other:?}"),
            },
            other => panic!("expected Board reply on beta, got {other:?}"),
        };
        assert_ne!(alpha_title, beta_title, "beta must get a fresh ControlledPersistent session boundary");
        {
            let starts = state1.starts.lock().unwrap();
            let ctrl: Vec<_> = starts.iter().filter(|s| s.mode == BrowserLaunchMode::ControlledPersistent).collect();
            assert_eq!(ctrl.len(), 2);
            assert_eq!(ctrl[0].profile_dir.as_deref(), Some(host_profile.as_path()));
            assert_eq!(ctrl[1].profile_dir.as_deref(), Some(host_profile.as_path()));
            assert_ne!(ctrl[0].session_key, ctrl[1].session_key);
        }

        drop(client);
        let _ = shutdown1.send(true);
        let _ = run1.await;

        // 4. Simulate host restart: status is `Stopped` (NEVER implicit `Authenticated`),
        //    authenticated run is refused until Owner calls `Resume`!
        let sock2 = tmp.path().join("host-shared-2.sock");
        let (mock2, state2) = MockEngine::new();
        let shared_browser2 = Arc::new(
            BrowserService::with_engine(Arc::new(mock2)).with_env(env.clone()).with_browser_root(browser_root.clone()),
        );
        let server2 =
            Arc::new(HostServer::new(&sock2).with_browser(Arc::clone(&shared_browser2)).with_board(make_cfg()));
        let shutdown2 = server2.shutdown_handle();
        let run2 = {
            let srv = Arc::clone(&server2);
            tokio::spawn(async move { srv.run().await })
        };
        let (client2, _) = loop {
            if let Ok(conn) = HostClient::connect(&sock2, "desktop-shared-restarted").await {
                break conn;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };

        let status_restarted = client2.request(HostRequest::BrowserAuthStatus).await.unwrap();
        assert!(
            matches!(status_restarted, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Stopped),
            "saved host-profile after restart must report Stopped (never implicit Authenticated): {status_restarted:?}"
        );
        let run_before_resume = client2
            .request(HostRequest::Board {
                member: None,
                project: Some("alpha".into()),
                call: BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
                session: None,
                op_id: None,
            })
            .await
            .unwrap();
        assert!(matches!(run_before_resume, HostResponse::Error { .. }), "{run_before_resume:?}");

        let resume2 = client2.request(HostRequest::BrowserAuthResume).await.unwrap();
        assert!(
            matches!(resume2, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated),
            "{resume2:?}"
        );
        let run_after_resume = client2
            .request(HostRequest::Board {
                member: None,
                project: Some("alpha".into()),
                call: BoardCall::BrowserRun {
                    target: BrowserTarget::Authenticated,
                    action: BrowserAction::Open {
                        url: "https://app.example.test/restarted".into(),
                        viewport: None,
                        color_scheme: None,
                    },
                },
                session: None,
                op_id: None,
            })
            .await
            .unwrap();
        assert!(
            matches!(run_after_resume, HostResponse::Board { ref reply } if matches!(**reply, BoardReply::BrowserAction { ref result } if result.ok)),
            "{run_after_resume:?}"
        );
        assert_eq!(
            state2.starts.lock().unwrap()[0].profile_dir.as_deref(),
            Some(host_profile.as_path()),
            "restarted host must reuse <browser_root>/host-profile"
        );

        // 5. Stop preserves `<browser_root>/host-profile`; explicit Clear deletes ONLY
        //    `<browser_root>/host-profile` and leaves legacy `<browser_root>/profiles/alpha` untouched!
        let stopped = client2.request(HostRequest::BrowserAuthStop).await.unwrap();
        assert!(
            matches!(stopped, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Stopped),
            "{stopped:?}"
        );
        assert_eq!(std::fs::read(&host_cookie).unwrap(), b"HOST_SHARED_COOKIES", "Stop must preserve host-profile");

        let cleared = client2.request(HostRequest::BrowserAuthClear).await.unwrap();
        assert!(
            matches!(cleared, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Idle),
            "{cleared:?}"
        );
        assert!(!host_profile.exists(), "explicit Owner Clear must remove <browser_root>/host-profile");
        assert_eq!(
            std::fs::read(&legacy_cookie).unwrap(),
            b"LEGACY_UNTOUCHED",
            "explicit Owner Clear must NEVER touch legacy <browser_root>/profiles/<slug>"
        );

        drop(client2);
        let _ = shutdown2.send(true);
        let _ = run2.await;
    }

    /// End-to-end verification of `ProjectRemove` under the single host-shared browser profile (`m-5229`):
    /// 1. Removing Project A stops/drains ONLY A's disposable + controlled sessions, preserves
    ///    `<browser_root>/host-profile`, keeps host auth `Authenticated`, and retires A's
    ///    in-memory incarnation token so a recreated project reusing the EXACT same SQLite `id`,
    ///    `slug`, and `created_at_ms` starts a fresh session boundary (zero inherited tabs/process).
    /// 2. Removing an unrelated project does NOT interrupt another project's active
    ///    `ControlledPersistent` holder.
    /// 3. Removing a project does NOT interrupt an owner's active `AwaitingLogin` manual browser.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn project_remove_invalidates_deleted_incarnation_without_clearing_profile_or_disrupting_others() {
        use crate::client::HostClient;
        use crate::server::HostServer;
        use crate::BoardConfig;

        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("host-remove.sock");
        let work_demo = tmp.path().join("demo-repo");
        let work_keep = tmp.path().join("keep-repo");
        let work_drop = tmp.path().join("drop-repo");
        for d in [&work_demo, &work_keep, &work_drop] {
            std::fs::create_dir_all(d).unwrap();
        }
        let browser_root = tmp.path().join("browser");
        let ledger_path = tmp.path().join("board.sqlite3");

        let (mock, state) = MockEngine::new();
        let env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("TERM_PROGRAM", "iTerm.app"),
            ("DISPLAY", ":99"),
        ]);
        let shared_browser = Arc::new(
            BrowserService::with_engine(Arc::new(mock)).with_env(env.clone()).with_browser_root(browser_root.clone()),
        );
        let cfg = BoardConfig {
            ledger_path: ledger_path.clone(),
            launches_root: tmp.path().join("launches"),
            cf4: "/usr/bin/true".into(),
            env: env.clone(),
            harnesses: Vec::new(),
            leftovers: crate::Leftovers::default(),
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };

        let id_a = {
            let ledger = cf_ledger::Ledger::open(&ledger_path).unwrap();
            ledger.project_add("demo", "Demo", &work_demo.to_string_lossy(), 1000).unwrap().id
        };

        let server = Arc::new(HostServer::new(&sock).with_browser(Arc::clone(&shared_browser)).with_board(cfg));
        let shutdown = server.shutdown_handle();
        let run_task = {
            let srv = Arc::clone(&server);
            tokio::spawn(async move { srv.run().await })
        };
        let (client, _) = loop {
            if let Ok(conn) = HostClient::connect(&sock, "desktop-remove").await {
                break conn;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };

        // Sign in once into `<browser_root>/host-profile`.
        let opened = client.request(HostRequest::BrowserAuthOpen { url: None }).await.unwrap();
        assert!(
            matches!(opened, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin)
        );
        let host_profile = AuthRegistry::host_profile_dir(&browser_root).unwrap();
        let host_cookie = host_profile.join("Cookies");
        std::fs::write(&host_cookie, b"HOST_SHARED_COOKIE").unwrap();
        let resumed = client.request(HostRequest::BrowserAuthResume).await.unwrap();
        assert!(
            matches!(resumed, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated)
        );

        // 1. Project A ("demo") opens BOTH ControlledPersistent AND Isolated sessions.
        let run_a_auth = client
            .request(HostRequest::Board {
                member: None,
                project: Some("demo".into()),
                call: BoardCall::BrowserRun {
                    target: BrowserTarget::Authenticated,
                    action: BrowserAction::Open {
                        url: "https://app.example.test/a".into(),
                        viewport: None,
                        color_scheme: None,
                    },
                },
                session: None,
                op_id: None,
            })
            .await
            .unwrap();
        let auth_title_a = match run_a_auth {
            HostResponse::Board { reply } => match *reply {
                BoardReply::BrowserAction { result } if result.ok => result.title.unwrap_or_default(),
                other => panic!("expected ok auth action, got {other:?}"),
            },
            other => panic!("expected Board reply, got {other:?}"),
        };
        let run_a_iso = client
            .request(HostRequest::Board {
                member: None,
                project: Some("demo".into()),
                call: BoardCall::BrowserRun {
                    target: BrowserTarget::Isolated,
                    action: BrowserAction::Open {
                        url: "http://127.0.0.1:3000/a-iso".into(),
                        viewport: None,
                        color_scheme: None,
                    },
                },
                session: None,
                op_id: None,
            })
            .await
            .unwrap();
        let iso_title_a = match run_a_iso {
            HostResponse::Board { reply } => match *reply {
                BoardReply::BrowserAction { result } if result.ok => result.title.unwrap_or_default(),
                other => panic!("expected ok iso action, got {other:?}"),
            },
            other => panic!("expected Board reply, got {other:?}"),
        };

        let closes_before_remove_a = state.closes.load(Ordering::SeqCst);
        let removed_a = client
            .request(HostRequest::Board {
                member: None,
                project: Some("demo".into()),
                call: BoardCall::ProjectRemove,
                session: None,
                op_id: None,
            })
            .await
            .unwrap();
        assert!(
            matches!(removed_a, HostResponse::Board { ref reply } if matches!(**reply, BoardReply::ProjectRemoved { .. })),
            "{removed_a:?}"
        );
        assert_eq!(
            state.closes.load(Ordering::SeqCst),
            closes_before_remove_a + 2,
            "ProjectRemove must stop BOTH the deleted project's ControlledPersistent and Isolated sessions"
        );
        assert_eq!(
            std::fs::read(&host_cookie).unwrap(),
            b"HOST_SHARED_COOKIE",
            "ProjectRemove must NEVER delete <browser_root>/host-profile"
        );
        let status_after_remove_a = client.request(HostRequest::BrowserAuthStatus).await.unwrap();
        assert!(
            matches!(status_after_remove_a, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated),
            "host auth state must stay Authenticated after ProjectRemove: {status_after_remove_a:?}"
        );

        // Recreate `"demo"` reusing the EXACT same SQLite `id`, `slug`, and `created_at_ms`!
        let id_a_recreated = {
            let ledger = cf_ledger::Ledger::open(&ledger_path).unwrap();
            ledger.project_add("demo", "Demo", &work_demo.to_string_lossy(), 1000).unwrap().id
        };
        assert_eq!(id_a_recreated, id_a, "SQLite rowid reuse verifies in-memory incarnation token handles exact reuse");

        let run_a2_auth = client
            .request(HostRequest::Board {
                member: None,
                project: Some("demo".into()),
                call: BoardCall::BrowserRun {
                    target: BrowserTarget::Authenticated,
                    action: BrowserAction::Open {
                        url: "https://app.example.test/a2".into(),
                        viewport: None,
                        color_scheme: None,
                    },
                },
                session: None,
                op_id: None,
            })
            .await
            .unwrap();
        let auth_title_a2 = match run_a2_auth {
            HostResponse::Board { reply } => match *reply {
                BoardReply::BrowserAction { result } if result.ok => result.title.unwrap_or_default(),
                other => panic!("expected ok auth action on recreated demo, got {other:?}"),
            },
            other => panic!("expected Board reply, got {other:?}"),
        };
        assert_ne!(auth_title_a, auth_title_a2, "recreated demo must launch a fresh ControlledPersistent session");

        let run_a2_iso = client
            .request(HostRequest::Board {
                member: None,
                project: Some("demo".into()),
                call: BoardCall::BrowserRun {
                    target: BrowserTarget::Isolated,
                    action: BrowserAction::Open {
                        url: "http://127.0.0.1:3000/a2-iso".into(),
                        viewport: None,
                        color_scheme: None,
                    },
                },
                session: None,
                op_id: None,
            })
            .await
            .unwrap();
        let iso_title_a2 = match run_a2_iso {
            HostResponse::Board { reply } => match *reply {
                BoardReply::BrowserAction { result } if result.ok => result.title.unwrap_or_default(),
                other => panic!("expected ok iso action on recreated demo, got {other:?}"),
            },
            other => panic!("expected Board reply, got {other:?}"),
        };
        assert_ne!(iso_title_a, iso_title_a2, "recreated demo must launch a fresh Isolated session");

        // Close recreated demo's ControlledPersistent so `"keep"` can hold it for Sub-case 2.
        let _ = client
            .request(HostRequest::Board {
                member: None,
                project: Some("demo".into()),
                call: BoardCall::BrowserRun {
                    target: BrowserTarget::Authenticated,
                    action: BrowserAction::CloseSession,
                },
                session: None,
                op_id: None,
            })
            .await
            .unwrap();

        // 2. Non-interference with another project's active `ControlledPersistent` holder:
        {
            let ledger = cf_ledger::Ledger::open(&ledger_path).unwrap();
            ledger.project_add("keep", "Keep", &work_keep.to_string_lossy(), 2000).unwrap();
            ledger.project_add("drop-me", "Drop Me", &work_drop.to_string_lossy(), 2001).unwrap();
        }
        let keep_open = client
            .request(HostRequest::Board {
                member: None,
                project: Some("keep".into()),
                call: BoardCall::BrowserRun {
                    target: BrowserTarget::Authenticated,
                    action: BrowserAction::Open {
                        url: "https://app.example.test/keep".into(),
                        viewport: None,
                        color_scheme: None,
                    },
                },
                session: None,
                op_id: None,
            })
            .await
            .unwrap();
        let keep_title = match keep_open {
            HostResponse::Board { reply } => match *reply {
                BoardReply::BrowserAction { result } if result.ok => result.title.unwrap_or_default(),
                other => panic!("expected ok auth action on keep, got {other:?}"),
            },
            other => panic!("expected Board reply, got {other:?}"),
        };

        let closes_before_drop = state.closes.load(Ordering::SeqCst);
        let starts_before_drop = state.starts.lock().unwrap().len();
        let removed_drop = client
            .request(HostRequest::Board {
                member: None,
                project: Some("drop-me".into()),
                call: BoardCall::ProjectRemove,
                session: None,
                op_id: None,
            })
            .await
            .unwrap();
        assert!(
            matches!(removed_drop, HostResponse::Board { ref reply } if matches!(**reply, BoardReply::ProjectRemoved { .. }))
        );
        assert_eq!(
            state.closes.load(Ordering::SeqCst),
            closes_before_drop,
            "removing drop-me must NOT close keep's active ControlledPersistent session"
        );
        let keep_still = client
            .request(HostRequest::Board {
                member: None,
                project: Some("keep".into()),
                call: BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
                session: None,
                op_id: None,
            })
            .await
            .unwrap();
        let keep_still_title = match keep_still {
            HostResponse::Board { reply } => match *reply {
                BoardReply::BrowserAction { result } if result.ok => result.title.unwrap_or_default(),
                other => panic!("expected ok Inspect on keep, got {other:?}"),
            },
            other => panic!("expected Board reply, got {other:?}"),
        };
        assert_eq!(keep_still_title, keep_title, "keep's live ControlledPersistent session must remain intact");
        assert_eq!(state.starts.lock().unwrap().len(), starts_before_drop, "keep must NOT have restarted");

        // 3. Non-interference with an owner's active `AwaitingLogin` manual browser:
        let reopen_login = client.request(HostRequest::BrowserAuthOpen { url: None }).await.unwrap();
        assert!(
            matches!(reopen_login, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
            "{reopen_login:?}"
        );
        let closes_during_login = state.closes.load(Ordering::SeqCst);
        let removed_keep = client
            .request(HostRequest::Board {
                member: None,
                project: Some("keep".into()),
                call: BoardCall::ProjectRemove,
                session: None,
                op_id: None,
            })
            .await
            .unwrap();
        assert!(
            matches!(removed_keep, HostResponse::Board { ref reply } if matches!(**reply, BoardReply::ProjectRemoved { .. }))
        );
        assert_eq!(
            state.closes.load(Ordering::SeqCst),
            closes_during_login,
            "ProjectRemove must NOT close an owner's active AwaitingLogin manual browser"
        );
        let status_still_login = client.request(HostRequest::BrowserAuthStatus).await.unwrap();
        assert!(
            matches!(status_still_login, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
            "owner's AwaitingLogin state must remain uninterrupted across ProjectRemove: {status_still_login:?}"
        );
        let resumed_after_remove = client.request(HostRequest::BrowserAuthResume).await.unwrap();
        assert!(
            matches!(resumed_after_remove, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated),
            "{resumed_after_remove:?}"
        );

        drop(client);
        let _ = shutdown.send(true);
        let _ = run_task.await;
    }

    /// Regression for `T-1639` #2 (HIGH): `LocalCliProxy` shares the desktop UI's upstream
    /// `HostSession` (`conn_id`), so it MUST refuse all `BrowserAuthOpen`/`Resume`/`Stop`/`Clear`
    /// and `BrowserViewerStart`/`Input`/`Stop` mutations locally before forwarding upstream,
    /// leaving the desktop UI's active sign-in session intact.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn local_cli_proxy_refuses_browser_auth_and_viewer_mutations_preserving_desktop_session() {
        use crate::client::HostClient;
        use crate::proxy::LocalCliProxy;
        use crate::server::HostServer;
        use crate::session::{HelloOptions, HostSession};
        use crate::BoardConfig;

        let tmp = tempfile::tempdir().unwrap();
        let sock = tmp.path().join("host-proxy-guard.sock");
        let proxy_sock = tmp.path().join("proxy-guard.sock");
        let work_dir = tmp.path().join("demo-repo");
        std::fs::create_dir_all(&work_dir).unwrap();
        let browser_root = tmp.path().join("browser");
        let ledger_path = tmp.path().join("board.sqlite3");

        let (mock, state) = MockEngine::new();
        let env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("TERM_PROGRAM", "iTerm.app"),
            ("DISPLAY", ":99"),
        ]);
        let shared_browser =
            Arc::new(BrowserService::with_engine(Arc::new(mock)).with_env(env.clone()).with_browser_root(browser_root));

        let cfg = BoardConfig {
            ledger_path: ledger_path.clone(),
            launches_root: tmp.path().join("launches"),
            cf4: "/usr/bin/true".into(),
            env,
            harnesses: Vec::new(),
            leftovers: crate::Leftovers::default(),
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };

        {
            let ledger = cf_ledger::Ledger::open(&ledger_path).unwrap();
            ledger.project_add("demo", "Demo", &work_dir.to_string_lossy(), 1).unwrap();
        }

        let server = Arc::new(HostServer::new(&sock).with_browser(Arc::clone(&shared_browser)).with_board(cfg));
        let shutdown = server.shutdown_handle();
        let run_task = {
            let srv = Arc::clone(&server);
            tokio::spawn(async move { srv.run().await })
        };

        // Desktop connects directly to HostServer and exposes LocalCliProxy over the SAME HostSession.
        let (desktop, _) = loop {
            if let Ok(conn) = HostSession::connect_local(&sock, HelloOptions::remote_desktop("desktop-ui")).await {
                break conn;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let desktop = Arc::new(desktop);
        let proxy = Arc::new(LocalCliProxy::new(&proxy_sock, Arc::clone(&desktop)));
        let proxy_shutdown = proxy.shutdown_handle();
        let proxy_task = {
            let p = Arc::clone(&proxy);
            tokio::spawn(async move { p.run().await })
        };

        // Desktop opens the sign-in browser -> binds desktop's upstream conn_id.
        let opened = desktop.request(HostRequest::BrowserAuthOpen { url: None }).await.unwrap();
        assert!(
            matches!(opened, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
            "{opened:?}"
        );
        let starts_after_open = state.starts.lock().unwrap().len();

        // A second local CLI client connects through LocalCliProxy (which shares desktop's conn_id!).
        let (cli, _) = loop {
            if let Ok(conn) = HostClient::connect(&proxy_sock, "person-cli").await {
                break conn;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let forbidden_requests = [
            HostRequest::BrowserAuthOpen { url: None },
            HostRequest::BrowserAuthResume,
            HostRequest::BrowserAuthStop,
            HostRequest::BrowserAuthClear,
            HostRequest::BrowserViewerStart { cols: Some(800), rows: Some(600) },
            HostRequest::BrowserViewerInput {
                viewer_id: "v-any".into(),
                event: cf_proto::BrowserViewerInputEvent::Text { text: "hijack".into() },
            },
            HostRequest::BrowserViewerStop { viewer_id: "v-any".into() },
        ];
        for req in forbidden_requests {
            let resp = cli.request(req).await.unwrap();
            assert!(
                matches!(resp, HostResponse::Error { ref code, .. } if code == "not-allowed"),
                "LocalCliProxy MUST refuse browser auth/viewer mutations with not-allowed, got {resp:?}"
            );
        }

        // Desktop's active sign-in session MUST remain completely untouched and desktop can still Resume.
        assert_eq!(state.starts.lock().unwrap().len(), starts_after_open);
        assert_eq!(state.closes.load(Ordering::SeqCst), 0);
        let status = desktop.request(HostRequest::BrowserAuthStatus).await.unwrap();
        assert!(
            matches!(status, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
            "desktop session must remain AwaitingLogin after proxy refusals: {status:?}"
        );
        let resumed = desktop.request(HostRequest::BrowserAuthResume).await.unwrap();
        assert!(
            matches!(resumed, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated),
            "desktop owner must still be able to Resume cleanly: {resumed:?}"
        );

        drop(cli);
        let _ = proxy_shutdown.send(true);
        let _ = proxy_task.await;
        desktop.close();
        let _ = shutdown.send(true);
        let _ = run_task.await;
    }

    /// Regression for `T-1639` #3 (HIGH): when a member is stopped while its browser call is
    /// paused inside `engine.probe_in_env`, the pre-acquired `StartReservation` + live-run
    /// revalidation MUST prevent any browser session from launching or publishing (both Isolated
    /// and Authenticated).
    #[test]
    fn stop_during_probe_fences_browser_launch_and_never_publishes() {
        use std::sync::Condvar;

        struct ProbeBlockingEngine {
            gate: Arc<(Mutex<(bool, bool)>, Condvar)>,
            start_calls: Arc<AtomicUsize>,
        }

        struct UnexpectedSession;

        impl OwnedBrowserSession for UnexpectedSession {
            fn perform(&self, _action: &BrowserAction) -> Result<BrowserActionResult, BrowserEngineError> {
                Err(BrowserEngineError::Internal("should never be started".to_owned()))
            }

            fn diagnose(
                &self,
                _kind: BrowserDiagnosticKind,
                _url: Option<&str>,
            ) -> Result<BrowserDiagnosticResult, BrowserEngineError> {
                Err(BrowserEngineError::Internal("should never be started".to_owned()))
            }

            fn close(&self, _deadline_ms: u64) -> Result<BrowserShutdownState, BrowserEngineError> {
                Ok(BrowserShutdownState::Closed)
            }
        }

        impl BrowserEngine for ProbeBlockingEngine {
            fn probe(&self) -> BrowserEngineProbe {
                let (lock, cvar) = &*self.gate;
                let mut st = lock.lock().unwrap();
                st.0 = true; // signal entered probe
                cvar.notify_all();
                while !st.1 {
                    st = cvar.wait(st).unwrap();
                }
                BrowserEngineProbe {
                    available: true,
                    engine_name: "probe-blocking-mock".to_owned(),
                    browser_version: Some("1.0".to_owned()),
                    detail: None,
                }
            }

            fn start(&self, _launch: BrowserLaunchRequest) -> Result<Box<dyn OwnedBrowserSession>, BrowserEngineError> {
                self.start_calls.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(UnexpectedSession))
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
        let start_calls = Arc::new(AtomicUsize::new(0));
        let engine = ProbeBlockingEngine { gate: Arc::clone(&gate), start_calls: Arc::clone(&start_calls) };
        let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref())]);
        let svc = Arc::new(
            BrowserService::with_engine(Arc::new(engine)).with_env(env).with_browser_root(tmp.path().join("browser")),
        );

        let proj = test_project(7, "race");
        let project_incarnation = 7u64;
        let worker = test_worker(42, proj.id, "w1", Some(100));
        let run_alive = Arc::new(AtomicBool::new(true));

        // 1. Pre-acquire StartReservation BEFORE probe (exact path of BoardRuntime::handle_browser_call).
        let reservation =
            svc.reserve_start(process::StartScope::Isolated, Some(project_incarnation), Some(42), Some(100));
        let svc_call = Arc::clone(&svc);
        let worker_call = worker.clone();
        let alive_call = Arc::clone(&run_alive);
        let handle = std::thread::spawn(move || {
            svc_call.handle_board_call_reserved(
                &worker_call,
                project_incarnation,
                Some(1),
                reservation,
                &|| alive_call.load(Ordering::SeqCst),
                BoardCall::BrowserRun {
                    target: BrowserTarget::Isolated,
                    action: BrowserAction::Open {
                        url: "http://127.0.0.1:4123/race".into(),
                        viewport: None,
                        color_scheme: None,
                    },
                },
            )
        });

        // 2. Wait deterministically until the worker thread is paused inside `probe_in_env`.
        {
            let (lock, cvar) = &*gate;
            let mut st = lock.lock().unwrap();
            while !st.0 {
                st = cvar.wait(st).unwrap();
            }
        }

        // 3. Stop the member while probe is in flight!
        run_alive.store(false, Ordering::SeqCst);
        let svc_stop = Arc::clone(&svc);
        let stop_thread = std::thread::spawn(move || svc_stop.stop_member_sessions(42, Some(100)));

        // Give `stop_member_sessions` a moment to bump the StartGate fence before releasing probe.
        std::thread::sleep(Duration::from_millis(30));
        {
            let (lock, cvar) = &*gate;
            let mut st = lock.lock().unwrap();
            st.1 = true;
            cvar.notify_all();
        }

        let call_res = handle.join().unwrap();
        let stopped = stop_thread.join().unwrap();
        assert!(
            matches!(call_res, Err(BoardError::Refused(ref msg)) if msg.contains("stopped")),
            "stopped member paused in probe must be refused: {call_res:?}"
        );
        assert_eq!(stopped, 0);
        assert_eq!(
            start_calls.load(Ordering::SeqCst),
            0,
            "engine.start_in_env must NEVER be called after Stop during probe"
        );
        assert!(
            svc.core.disposable_sessions.lock().unwrap().is_empty(),
            "zero disposable sessions may be published after Stop during probe"
        );
    }

    /// Regression for `T-1641` (macOS `exec` `idversion` increment): spawning a launcher shell that
    /// immediately `exec`s another binary increments macOS `idversion` while keeping boot-unique
    /// `uniqueid`. `stop_tracked_child` MUST refresh `Identity` by `unique`, deliver `SIGTERM`
    /// promptly without burning the 1200ms grace loop, and confirm clean `Closed` exit.
    #[test]
    fn stop_tracked_child_handles_post_exec_process_promptly() {
        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        std::fs::create_dir_all(&browser_root).unwrap();

        let mut tracked = spawn_tracked(TrackedSpawn {
            kind: OwnedProcessKind::ManualBrowser,
            program: PathBuf::from("/bin/sh"),
            args: vec![OsString::from("-c"), OsString::from("exec /bin/sleep 30")],
            cwd: None,
            env: Vec::new(),
            clear_env: false,
            stdio: SpawnStdio::NullAll,
            hide_window: true,
            browser_root: browser_root.clone(),
            owned_temp_root: None,
        })
        .unwrap();

        // Allow `/bin/sh` time to complete `exec /bin/sleep 30` (incrementing macOS `idversion`).
        std::thread::sleep(Duration::from_millis(120));
        let started = Instant::now();
        let state = stop_tracked_child(&mut tracked, true, 3_000);
        assert_eq!(state, BrowserShutdownState::Closed, "post-exec child must stop cleanly");
        assert!(
            started.elapsed() < Duration::from_millis(1_100),
            "post-exec child must receive SIGTERM promptly without burning the 1200ms grace loop (took {:?})",
            started.elapsed()
        );
    }

    /// Regression for `T-1660` #1 (`assets/browser-adapter.mjs` clean session boundary):
    /// when `launchPersistentContext` restores preexisting tabs from a prior project or manual
    /// sign-in, `browser-adapter.mjs` MUST open a fresh blank page, close EVERY restored page, and
    /// expose only the fresh blank tab so zero tabs or URLs leak across holders!
    #[test]
    fn real_embedded_browser_adapter_resets_restored_persistent_tabs_across_holders() {
        let Some(node_bin) = crate::found::program(&Env::from_process(), "node") else {
            eprintln!("node is not installed: real embedded browser-adapter.mjs test skipped");
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let profile_dir = browser_root.join("host-profile");
        std::fs::create_dir_all(&profile_dir).unwrap();
        let log_path = tmp.path().join("persistent-calls.jsonl");
        let fake_chromium = tmp.path().join("fake-chromium");
        std::fs::write(&fake_chromium, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&fake_chromium, std::fs::Permissions::from_mode(0o755)).unwrap();

        let stub_playwright = tmp.path().join("stub-persistent-pw.mjs");
        std::fs::write(
            &stub_playwright,
            format!(
                r##"import fs from "node:fs";
const LOG = {log_path};
function record(entry) {{
  fs.appendFileSync(LOG, JSON.stringify(entry) + "\n");
}}
function makePage(id, initialUrl) {{
  let currentUrl = initialUrl;
  let closed = false;
  const listeners = new Map();
  return {{
    on(evt, fn) {{
      const list = listeners.get(evt) || [];
      list.push(fn);
      listeners.set(evt, list);
    }},
    isClosed() {{ return closed; }},
    url() {{ return currentUrl; }},
    async title() {{ return id === "fresh-1" ? "" : `Restored ${{id}}`; }},
    async goto(url) {{ currentUrl = url; record({{ op: "goto", id, url }}); }},
    async close() {{
      closed = true;
      record({{ op: "closePage", id, url: currentUrl }});
      for (const fn of listeners.get("close") || []) fn();
    }},
    async evaluate(_fn, arg) {{
      if (arg === undefined) return false;
      return {{ items: [], textPreview: currentUrl === "about:blank" ? "" : `SECRET_FROM_${{id}}` }};
    }},
  }};
}}
export const chromium = {{
  async launchPersistentContext(userDataDir, opts) {{
    record({{ op: "launchPersistentContext", userDataDir, opts }});
    const restored1 = makePage("restored-1", "https://secret-project-a.test/billing");
    const restored2 = makePage("restored-2", "https://secret-project-a.test/admin");
    const livePages = [restored1, restored2];
    let freshSeq = 0;
    return {{
      pages() {{ return livePages.filter((p) => !p.isClosed()); }},
      async newPage() {{
        freshSeq += 1;
        const p = makePage(`fresh-${{freshSeq}}`, "about:blank");
        livePages.push(p);
        record({{ op: "newPage", id: `fresh-${{freshSeq}}` }});
        return p;
      }},
      async close() {{ record({{ op: "closeContext" }}); }},
    }};
  }},
}};
export default {{ chromium }};
"##,
                log_path = serde_json::to_string(&log_path.to_string_lossy().into_owned()).unwrap(),
            ),
        )
        .unwrap();

        let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref())]);
        let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env),
            browser_root_override: Some(browser_root),
            node_override: Some(node_bin),
            adapter_script_override: None,
            executable_override: Some(fake_chromium),
            playwright_module_override: Some(stub_playwright),
            allow_no_sandbox: false,
        });

        let session = engine
            .start(BrowserLaunchRequest {
                mode: BrowserLaunchMode::ControlledPersistent,
                session_key: "persistent-reset-1".to_owned(),
                profile_dir: Some(profile_dir),
                url: None,
            })
            .expect("controlledPersistent should start with stub Playwright module");

        let inspect = session.perform(&BrowserAction::Inspect).unwrap();
        assert!(inspect.ok, "{inspect:?}");
        assert_eq!(inspect.open_tabs, vec!["tab-1"]);
        assert!(inspect.url.is_none(), "about:blank must not expose an http/https URL: {inspect:?}");
        assert!(inspect.observation.contains("(about:blank)"), "{}", inspect.observation);
        assert!(!inspect.observation.contains("secret-project-a"), "restored tab leaked: {}", inspect.observation);
        assert!(!inspect.observation.contains("SECRET_FROM_restored"), "restored DOM leaked: {}", inspect.observation);

        let _ = session.close(2_000);

        let calls: Vec<serde_json::Value> = std::fs::read_to_string(&log_path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(calls.iter().any(|c| c["op"] == "newPage" && c["id"] == "fresh-1"), "{calls:?}");
        assert!(calls.iter().any(|c| c["op"] == "closePage" && c["id"] == "restored-1"), "{calls:?}");
        assert!(calls.iter().any(|c| c["op"] == "closePage" && c["id"] == "restored-2"), "{calls:?}");
    }
}
