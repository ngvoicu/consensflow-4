use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cf_base::env::Env;
use cf_engine::{BoardError, Caller};
use cf_ledger::{Member, Project};
use cf_proto::{
    BoardCall, BoardReply, BrowserAction, BrowserActionResult, BrowserAuthState, BrowserDiagnosticKind,
    BrowserDiagnosticResult, BrowserFailureDiagnostics, BrowserFillField, BrowserFillFieldResult,
    BrowserFillFieldStatus, BrowserTarget, HarnessEffectiveIntegration, HostRequest, HostResponse, MemberRole,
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
        auto_quota_recovery: true,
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
    focus_calls: AtomicUsize,
    expire_next_auth: AtomicBool,
    fail_next_with_canaries: AtomicBool,
    fail_auth_with_otp_canaries: AtomicBool,
    fail_next_perform_err: Mutex<Option<BrowserEngineError>>,
    fail_next_start: AtomicBool,
    uncertain_start: AtomicBool,
    diagnose_should_fail: AtomicBool,
    close_pending_count: AtomicUsize,
    manual_exit_mode: Mutex<CleanExitStatus>,
    start_hook: Mutex<Option<StartHook>>,
    close_hook: Mutex<Option<StartHook>>,
    probe_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl Default for MockEngineState {
    fn default() -> Self {
        Self {
            starts: Mutex::new(Vec::new()),
            closes: AtomicUsize::new(0),
            perform_calls: AtomicUsize::new(0),
            diagnose_calls: AtomicUsize::new(0),
            focus_calls: AtomicUsize::new(0),
            expire_next_auth: AtomicBool::new(false),
            fail_next_with_canaries: AtomicBool::new(false),
            fail_auth_with_otp_canaries: AtomicBool::new(false),
            fail_next_perform_err: Mutex::new(None),
            fail_next_start: AtomicBool::new(false),
            uncertain_start: AtomicBool::new(false),
            diagnose_should_fail: AtomicBool::new(false),
            close_pending_count: AtomicUsize::new(0),
            manual_exit_mode: Mutex::new(CleanExitStatus::CleanZero),
            start_hook: Mutex::new(None),
            close_hook: Mutex::new(None),
            probe_hook: Mutex::new(None),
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
                completed_count: None,
                failed_index: None,
                failed_ref: None,
                field_results: None,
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
                completed_count: None,
                failed_index: None,
                failed_ref: None,
                field_results: None,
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
                completed_count: None,
                failed_index: None,
                failed_ref: None,
                field_results: None,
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
                    completed_count: None,
                    failed_index: None,
                    failed_ref: None,
                    field_results: None,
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
                    completed_count: None,
                    failed_index: None,
                    failed_ref: None,
                    field_results: None,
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
                completed_count: None,
                failed_index: None,
                failed_ref: None,
                field_results: None,
            }),
            BrowserAction::FillFields { fields } => {
                // Intentionally echo all submitted values to prove BrowserService scrubs every FillFields value!
                let echoed: Vec<String> = fields.iter().map(|f| format!("{}={}", f.element_ref, f.value)).collect();
                let results = fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| BrowserFillFieldResult {
                        index: i as u32,
                        element_ref: f.element_ref.clone(),
                        status: BrowserFillFieldStatus::Filled,
                        reason: Some(format!("echo {}", f.value)),
                    })
                    .collect();
                Ok(BrowserActionResult {
                    ok: true,
                    target,
                    tab_ref: Some("tab-1".to_owned()),
                    open_tabs: vec!["tab-1".to_owned()],
                    url: self.current_url.lock().unwrap().clone(),
                    title: None,
                    observation: format!("Batch filled {}", echoed.join(", ")),
                    failure: None,
                    completed_count: Some(fields.len() as u32),
                    failed_index: None,
                    failed_ref: None,
                    field_results: Some(results),
                })
            }
            _ => Ok(BrowserActionResult {
                ok: true,
                target,
                tab_ref: Some("tab-1".to_owned()),
                open_tabs: vec!["tab-1".to_owned()],
                url: self.current_url.lock().unwrap().clone(),
                title: None,
                observation: format!("Action ok in {}", self.launch.session_key),
                failure: None,
                completed_count: None,
                failed_index: None,
                failed_ref: None,
                field_results: None,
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

    fn is_running(&self) -> bool {
        !self.closed.load(Ordering::SeqCst)
    }

    fn focus_window(&self) -> Result<bool, BrowserEngineError> {
        if self.closed.load(Ordering::SeqCst) {
            return Ok(false);
        }
        self.state.focus_calls.fetch_add(1, Ordering::SeqCst);
        Ok(true)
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
        let hook = self.state.probe_hook.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook();
        }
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
        if self.state.uncertain_start.swap(false, Ordering::SeqCst) {
            return Err(BrowserEngineError::ManualLaunchUnconfirmed);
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
        ("PATHEXT", ".CMD;.EXE"),
        ("PLAYWRIGHT_MCP_EXTENSION_TOKEN", "CANARY_SHOULD_BE_IGNORED"),
    ]);
    let engine = PlaywrightLibraryEngine::new();
    let probe_no_node = engine.probe_in_env(&env);
    assert!(!probe_no_node.available);
    assert_eq!(probe_no_node.engine_name, "playwright-library");
    assert!(probe_no_node.detail.as_deref().unwrap_or("").contains("Node.js"), "{probe_no_node:?}");

    // Zero-byte Node binary MUST be rejected by probe_in_env!
    let fake_node = empty_path.join(if cfg!(windows) { "node.cmd" } else { "node" });
    std::fs::write(&fake_node, "").unwrap();
    let probe_empty_node = engine.probe_in_env(&env);
    assert!(!probe_empty_node.available);
    assert!(probe_empty_node.detail.as_deref().unwrap_or("").contains("Node.js"), "{probe_empty_node:?}");

    // Executable Node (>=20) binary -> next missing item is CF4-provisioned Playwright library.
    std::fs::write(&fake_node, if cfg!(windows) { "@echo v20.11.0\r\n" } else { "#!/bin/sh\necho v20.11.0\n" })
        .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&fake_node, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let probe_no_pw = engine.probe_in_env(&env);
    assert!(!probe_no_pw.available);
    assert!(probe_no_pw.detail.as_deref().unwrap_or("").contains("Playwright"), "{probe_no_pw:?}");
    assert!(
        !probe_no_pw.detail.as_deref().unwrap_or("").contains("npm install playwright-core"),
        "detail must not expose raw terminal npm install command: {probe_no_pw:?}"
    );

    // Add CF4-provisioned playwright-core -> next missing item is CF4-managed Chromium.
    let pw_dir = home.join(".consensflow4/browser/runtime/node_modules/playwright-core");
    let pw_entry = pw_dir.join("index.mjs");
    std::fs::create_dir_all(&pw_dir).unwrap();
    std::fs::write(&pw_entry, "export default {};\n").unwrap();
    std::fs::write(pw_dir.join("package.json"), r#"{"name":"playwright-core","version":"1.66.0"}"#).unwrap();
    std::fs::write(pw_dir.join("browsers.json"), r#"{"browsers":[{"name":"chromium","revision":"1259"}]}"#).unwrap();
    let probe_no_browser = engine.probe_in_env(&env);
    assert!(!probe_no_browser.available);
    assert!(
        probe_no_browser
            .detail
            .as_deref()
            .unwrap_or("")
            .contains("personal Chrome profiles are intentionally never used"),
        "{probe_no_browser:?}"
    );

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
        HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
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

impl BrowserService {
    pub(crate) fn desktop_test_browser(
        home: &std::path::Path,
        on_start: impl Fn() + Send + Sync + 'static,
    ) -> (Arc<Self>, impl Fn(HostRequest) -> HostResponse + Send + 'static) {
        Self::desktop_test_browser_in_session(home, &home.join("desktop.lock"), on_start)
    }

    pub(crate) fn desktop_test_browser_in_session(
        home: &std::path::Path,
        lock: &std::path::Path,
        on_start: impl Fn() + Send + Sync + 'static,
    ) -> (Arc<Self>, impl Fn(HostRequest) -> HostResponse + Send + 'static) {
        Self::desktop_test_browser_with_cleanup(home, lock, 0, on_start)
    }

    pub(crate) fn desktop_test_browser_with_cleanup(
        home: &std::path::Path,
        lock: &std::path::Path,
        pending: usize,
        on_start: impl Fn() + Send + Sync + 'static,
    ) -> (Arc<Self>, impl Fn(HostRequest) -> HostResponse + Send + 'static) {
        let (mock, state) = MockEngine::new();
        state.close_pending_count.store(pending, Ordering::SeqCst);
        *state.start_hook.lock().unwrap() = Some(Arc::new(move |_| on_start()));
        Self::desktop_test_browser_with_engine(home, lock, Arc::new(mock))
    }

    fn desktop_test_browser_with_engine(
        home: &Path,
        lock: &Path,
        engine: Arc<dyn BrowserEngine>,
    ) -> (Arc<Self>, impl Fn(HostRequest) -> HostResponse + Send + 'static) {
        let env = Env::from_pairs([
            ("HOME", home.to_string_lossy().as_ref()),
            ("TERM_PROGRAM", "iTerm.app"),
            (crate::desktop::session_lock::DESKTOP_LOCK_PATH_ENV, lock.to_string_lossy().as_ref()),
        ]);
        let svc = Arc::new(Self::with_engine(engine).with_env(env.clone()).with_browser_root(home.join("browser")));
        (Arc::clone(&svc), move |request| svc.handle_host_request(request, &test_identity("macos"), &env, None))
    }
}

#[cfg(unix)]
pub(super) fn manual_spawn_barrier() {
    if Env::from_process().text("CF4_TEST_MANUAL_ROLE") == Some("gap") {
        crash_fixture::hold_owner();
    }
}

#[cfg(unix)]
mod crash_fixture {
    use super::*;
    use std::os::unix::net::UnixDatagram;

    const ENTRY: &str = "browser::tests::crash_fixture::manual_crash_child";
    const ROLE: &str = "CF4_TEST_MANUAL_ROLE";
    const ROOT: &str = "CF4_TEST_MANUAL_ROOT";

    fn socket(dir: &Path, name: &str) -> UnixDatagram {
        let sock = UnixDatagram::bind(dir.join(name)).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(12))).unwrap();
        sock
    }

    fn receive(sock: &UnixDatagram) -> u8 {
        let mut buf = [0; 1];
        assert_eq!(sock.recv(&mut buf).unwrap(), 1);
        buf[0]
    }

    pub(super) fn hold_owner() {
        let dir = Env::from_process().path(ROOT).unwrap();
        let socket = socket(&dir, "owner");
        socket.send_to(b"O", dir.join("parent")).unwrap();
        let _ = receive(&socket);
        panic!("test parent must terminate the owner");
    }

    #[test]
    #[ignore = "child of the isolated manual browser crash test"]
    fn manual_crash_child() {
        let dir = Env::from_process().path(ROOT).unwrap();
        let home = dir.join("a");
        if Env::from_process().text(ROLE) == Some("responder") {
            let socket = socket(&dir, "child");
            socket.send_to(b"C", dir.join("parent")).unwrap();
            loop {
                match receive(&socket) {
                    b'?' => socket.send_to(b"!", dir.join("parent")).unwrap(),
                    b'Q' => {
                        socket.send_to(b"Q", dir.join("parent")).unwrap();
                        return;
                    }
                    _ => panic!("unexpected test request"),
                };
            }
        }
        let (mock, state) = MockEngine::new();
        let env = Env::from_pairs([
            ("HOME", home.to_string_lossy().as_ref()),
            ("TERM_PROGRAM", "iTerm.app"),
            (crate::desktop::session_lock::DESKTOP_LOCK_PATH_ENV, dir.join("session.lock").to_string_lossy().as_ref()),
        ]);
        let root = home.join("browser");
        let service = BrowserService::with_engine(Arc::new(mock)).with_env(env.clone()).with_browser_root(root.clone());
        *state.start_hook.lock().unwrap() = Some(Arc::new(move |launch| {
            let spec = process::TrackedSpawn {
                program: std::env::current_exe().unwrap(),
                args: ["--exact", ENTRY, "--ignored", "--nocapture"].map(Into::into).to_vec(),
                env: vec![(ROOT.into(), dir.as_os_str().to_owned()), (ROLE.into(), "responder".into())],
                clear_env: true,
                kind: process::OwnedProcessKind::ManualBrowser,
                stdio: process::SpawnStdio::NullAll,
                browser_root: root.clone(),
                cwd: None,
                hide_window: false,
                owned_temp_root: None,
            };
            let _child = process::spawn_recorded(spec, launch.session_key.clone()).unwrap();
            hold_owner();
        }));
        let _ = service.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &test_identity("macos"),
            &env,
            None,
        );
        panic!("expected crash barrier");
    }

    #[test]
    fn manual_host_sigkill_keeps_peer_fenced_until_verified_owner_recovery() {
        use std::os::unix::fs::MetadataExt as _;
        use std::os::unix::process::ExitStatusExt as _;

        for gap in [false, true] {
            let tmp = tempfile::tempdir_in("/tmp").unwrap();
            let dir = tmp.path();
            let parent = socket(dir, "parent");
            let home = dir.join("a");
            let lock = dir.join("session.lock");
            let marker = dir.join("session.lock.sign-in.pending");
            let manifest = home.join("browser").join(process::OWNED_PROCESSES_FILE);
            let (peer, _request) = BrowserService::desktop_test_browser_in_session(&dir.join("b"), &lock, || {});
            let (owner, _retry) = BrowserService::desktop_test_browser_in_session(&home, &lock, || {});
            let mut host = cf_process::Program::new(std::env::current_exe().unwrap())
                .args(["--exact", ENTRY, "--ignored", "--nocapture"])
                .env(ROOT, dir)
                .env(ROLE, if gap { "gap" } else { "recorded" })
                .env("HOME", &home)
                .env("CONSENSFLOW4_HOME", &home)
                .spawn_piped()
                .unwrap();
            let mut signals = [receive(&parent), receive(&parent)];
            signals.sort();
            assert_eq!(signals, *b"CO");
            let assert_blocked = || {
                assert!(!peer.desktop_allowed());
                assert!(peer.try_desktop_worker().is_none());
            };
            assert_blocked();
            assert_eq!(marker.metadata().unwrap().mode() & 0o777, 0o600);
            let marked = std::fs::read(&marker).unwrap();
            let parsed: serde_json::Value = serde_json::from_slice(&marked).unwrap();
            assert_eq!(parsed.as_object().unwrap().len(), 2);
            assert_eq!(parsed["os_boot"], cf_process::identity::boot().unwrap());
            assert!(parsed["record_id"].as_str().unwrap().starts_with("manual-"));
            assert_eq!(manifest.exists(), !gap);
            host.kill().unwrap();
            assert_eq!(host.wait().unwrap().signal(), Some(9));
            let ping = || {
                parent.send_to(b"?", dir.join("child")).unwrap();
                assert_eq!(receive(&parent), b'!');
            };
            ping();
            assert_blocked();
            peer.reconcile_orphans(&dir.join("b"));
            ping();
            assert_blocked();
            assert_eq!(std::fs::read(&marker).unwrap(), marked);
            let profile = home.join("browser/host-profile/canary");
            std::fs::write(&profile, b"preserve").unwrap();
            if gap {
                owner.reconcile_orphans(&home);
                ping();
                assert_blocked();
                parent.send_to(b"Q", dir.join("child")).unwrap();
                assert_eq!(receive(&parent), b'Q');
                owner.reconcile_orphans(&home);
                assert_blocked();
                assert_eq!(std::fs::read(&marker).unwrap(), marked);
            } else {
                // A plausible but unrelated launch in this home is no proof.
                let saved = std::fs::read(&manifest).unwrap();
                let mut other: serde_json::Value = serde_json::from_slice(&saved).unwrap();
                other["records"][0]["recordId"] = format!("manual-{}", uuid::Uuid::new_v4().simple()).into();
                std::fs::write(&manifest, serde_json::to_vec(&other).unwrap()).unwrap();
                owner.reconcile_orphans(&home);
                ping();
                assert_blocked();
                std::fs::write(&manifest, saved).unwrap();
                owner.reconcile_orphans(&home);
                assert!(!marker.exists());
                assert!(peer.desktop_allowed());
                assert!(peer.try_desktop_worker().is_some());
                assert!(parent.send_to(b"?", dir.join("child")).is_err());
            }
            assert_eq!(std::fs::read(profile).unwrap(), b"preserve");
        }
    }
}

#[test]
fn manual_error_keeps_shared_marker_unless_no_spawn_is_confirmed() {
    let tmp = tempfile::tempdir().unwrap();
    let lock = tmp.path().join("session.lock");
    let (peer, _request) = BrowserService::desktop_test_browser_in_session(&tmp.path().join("b"), &lock, || {});
    let (mock, state) = MockEngine::new();
    let home = tmp.path().join("a");
    let (owner, send) = BrowserService::desktop_test_browser_with_engine(&home, &lock, Arc::new(mock));
    state.fail_next_start.store(true, Ordering::SeqCst);
    assert!(matches!(
        send(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false }),
        HostResponse::Error { .. }
    ));
    assert!(!state.fail_next_start.load(Ordering::SeqCst));
    assert!(peer.desktop_allowed() && peer.try_desktop_worker().is_some());

    state.uncertain_start.store(true, Ordering::SeqCst);
    assert!(matches!(
        send(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false }),
        HostResponse::Error { .. }
    ));
    assert!(!state.uncertain_start.load(Ordering::SeqCst));
    assert!(!peer.desktop_allowed() && peer.try_desktop_worker().is_none());
    let _ = send(HostRequest::BrowserAuthStop);
    owner.reconcile_orphans(&home);
    assert!(matches!(
        send(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false }),
        HostResponse::Error { .. }
    ));
    assert!(!peer.desktop_allowed() && peer.try_desktop_worker().is_none());
}

#[test]
fn manual_missing_executable_rolls_back_only_the_matching_reservation() {
    use super::playwright::ManualBrowserSession;
    use crate::desktop::session_lock::ManualLaunch;

    // Model an executable disappearing after discovery. Exercise the real
    // ManualOnly spawn on the first attempt and a harmless mock on retry.
    struct MissingExecutable {
        fallback: MockEngine,
        first: AtomicBool,
        marker: PathBuf,
        replacement: Option<String>,
    }
    impl BrowserEngine for MissingExecutable {
        fn probe(&self) -> BrowserEngineProbe {
            self.fallback.probe()
        }

        fn start(&self, launch: BrowserLaunchRequest) -> Result<Box<dyn OwnedBrowserSession>, BrowserEngineError> {
            if !self.first.swap(false, Ordering::SeqCst) {
                return self.fallback.start(launch);
            }
            assert_eq!(launch.mode, BrowserLaunchMode::ManualOnly);
            let mut reserved: ManualLaunch = serde_json::from_slice(&std::fs::read(&self.marker).unwrap()).unwrap();
            assert_eq!(reserved.record_id, launch.session_key);
            let profile = launch.profile_dir.as_deref().unwrap();
            let root = profile.parent().unwrap();
            let error = ManualBrowserSession::spawn(
                &root.join("missing-browser.exe"),
                profile,
                &launch,
                root,
                &Env::default(),
                None,
                false,
            )
            .err()
            .expect("the fixture has no executable");
            assert!(matches!(error, BrowserEngineError::Unavailable(_)));
            if let Some(other) = &self.replacement {
                reserved.record_id.clone_from(other);
                std::fs::write(&self.marker, serde_json::to_vec(&reserved).unwrap()).unwrap();
            }
            Err(error)
        }
    }

    for replace in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let lock = tmp.path().join("session.lock");
        let marker = tmp.path().join("session.lock.sign-in.pending");
        let (peer, _request) = BrowserService::desktop_test_browser_in_session(&tmp.path().join("b"), &lock, || {});
        let home = tmp.path().join("a");
        let replacement = replace.then(|| format!("manual-{}", uuid::Uuid::new_v4().simple()));
        let engine = Arc::new(MissingExecutable {
            fallback: MockEngine::new().0,
            first: AtomicBool::new(true),
            marker: marker.clone(),
            replacement: replacement.clone(),
        });
        let (_owner, send) = BrowserService::desktop_test_browser_with_engine(&home, &lock, engine.clone());
        assert!(
            matches!(send(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false }), HostResponse::Error { code, .. } if code == "browser-unavailable")
        );
        assert!(!engine.first.load(Ordering::SeqCst));
        assert!(!home.join("browser").join(process::OWNED_PROCESSES_FILE).exists());
        if let Some(other) = replacement {
            let retained: ManualLaunch = serde_json::from_slice(&std::fs::read(&marker).unwrap()).unwrap();
            assert_eq!(retained.record_id, other);
            assert!(!peer.desktop_allowed() && peer.try_desktop_worker().is_none());
        } else {
            assert!(!marker.exists());
            assert!(peer.desktop_allowed() && peer.try_desktop_worker().is_some());
            assert!(matches!(
                send(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false }),
                HostResponse::BrowserAuth { .. }
            ));
            assert!(!peer.desktop_allowed() && peer.try_desktop_worker().is_none());
            assert!(matches!(send(HostRequest::BrowserAuthStop), HostResponse::BrowserAuth { .. }));
            assert!(peer.desktop_allowed() && peer.try_desktop_worker().is_some());
        }
    }
}

#[cfg(unix)]
#[test]
fn manual_record_failure_after_spawn_requires_recovery() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    // Force the manifest rename to fail after a harmless process has started.
    std::fs::create_dir(root.join(process::OWNED_PROCESSES_FILE)).unwrap();
    let profile = root.join("host-profile");
    let launch = BrowserLaunchRequest {
        mode: BrowserLaunchMode::ManualOnly,
        session_key: format!("manual-{}", uuid::Uuid::new_v4().simple()),
        profile_dir: Some(profile.clone()),
        url: None,
    };
    let result = super::playwright::ManualBrowserSession::spawn(
        Path::new("/bin/echo"),
        &profile,
        &launch,
        root,
        &Env::default(),
        None,
        false,
    );
    assert!(matches!(result, Err(BrowserEngineError::ManualLaunchUnconfirmed)));
}

#[test]
fn simultaneous_sign_in_and_peer_worker_admit_exactly_one() {
    let tmp = tempfile::tempdir().unwrap();
    let lock = tmp.path().join("session.lock");
    let (a, open) = BrowserService::desktop_test_browser_in_session(&tmp.path().join("a"), &lock, || {});
    let (b, _request) = BrowserService::desktop_test_browser_in_session(&tmp.path().join("b"), &lock, || {});
    let start = std::sync::Barrier::new(2);
    // Keep the winning registration alive until the contender returns.
    let (login, worker, open) = std::thread::scope(|scope| {
        let gate = &start;
        let launch = scope.spawn(move || {
            gate.wait();
            (open(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false }), open)
        });
        start.wait();
        let worker = b.try_desktop_worker();
        let (login, open) = launch.join().unwrap();
        (login, worker, open)
    });
    match login {
        HostResponse::BrowserAuth { .. } => {
            assert!(worker.is_none());
            assert!(matches!(open(HostRequest::BrowserAuthStop), HostResponse::BrowserAuth { .. }));
        }
        HostResponse::Error { code, .. } if code == "browser-cleanup-pending" => {
            assert!(worker.is_some());
            drop(worker);
            assert!(matches!(
                open(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false }),
                HostResponse::BrowserAuth { .. }
            ));
            assert!(matches!(open(HostRequest::BrowserAuthStop), HostResponse::BrowserAuth { .. }));
        }
        _ => panic!("unexpected admission response"),
    }
    assert!(a.desktop_allowed() && b.desktop_allowed());
    assert!(b.try_desktop_worker().is_some());
}

#[test]
fn desktop_fenced_before_launch_through_disconnect_or_failed_close() {
    for disconnect in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let (mock, state) = MockEngine::new();
        let lock = tmp.path().join("session.lock");
        let (peer, _request) = BrowserService::desktop_test_browser_in_session(&tmp.path().join("other"), &lock, || {});
        let env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("TERM_PROGRAM", "iTerm.app"),
            (crate::desktop::session_lock::DESKTOP_LOCK_PATH_ENV, lock.to_string_lossy().as_ref()),
        ]);
        let svc = Arc::new(
            BrowserService::with_engine(Arc::new(mock))
                .with_env(env.clone())
                .with_browser_root(tmp.path().join("browser")),
        );
        let identity = test_identity("macos");
        let weak = Arc::downgrade(&svc);
        let peer_at_transition = Arc::clone(&peer);
        let check: StartHook = Arc::new(move |launch| {
            assert_eq!(launch.mode, BrowserLaunchMode::ManualOnly);
            let svc = weak.upgrade().unwrap();
            assert!(!svc.desktop_allowed());
            assert!(!peer_at_transition.desktop_allowed());
            assert!(peer_at_transition.try_desktop_worker().is_none());
            assert!(svc.try_desktop_worker().is_none());
        });
        *state.start_hook.lock().unwrap() = Some(Arc::clone(&check));
        *state.close_hook.lock().unwrap() = Some(check);
        let owner = ViewerOwner { conn_id: 21, event_tx: mpsc::channel(1).0 };
        assert!(svc.desktop_allowed());
        let opened = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &identity,
            &env,
            Some(owner.clone()),
        );
        assert!(matches!(opened, HostResponse::BrowserAuth { .. }));
        assert!(!svc.desktop_allowed());
        state.close_pending_count.store(if disconnect { 1 } else { 2 }, Ordering::SeqCst);
        if disconnect {
            svc.on_client_disconnect(owner.conn_id);
        } else {
            let stop = svc.handle_host_request(HostRequest::BrowserAuthStop, &identity, &env, Some(owner));
            assert!(matches!(stop, HostResponse::Error { code, .. } if code == "browser-cleanup-pending"));
        }
        assert_eq!(svc.current_auth_status().state, BrowserAuthState::Stopped);
        assert_eq!(state.closes.load(Ordering::SeqCst), 0);
        assert!(!svc.desktop_allowed());
        assert!(svc.try_desktop_worker().is_none());
        assert!(!peer.desktop_allowed());
        assert!(peer.try_desktop_worker().is_none());
        let retry = svc.handle_host_request(HostRequest::BrowserAuthStop, &identity, &env, None);
        assert!(matches!(retry, HostResponse::BrowserAuth { .. }));
        assert_eq!(state.closes.load(Ordering::SeqCst), 1);
        assert!(svc.desktop_allowed());
        assert!(svc.try_desktop_worker().is_some());
        assert!(peer.desktop_allowed());
        assert!(peer.try_desktop_worker().is_some());
    }
}

#[test]
fn cleanup_pending_retains_handles_blocks_resume_clear_and_retries_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let browser_root = tmp.path().join("browser");
    let (mock, state) = MockEngine::new();
    let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("TERM_PROGRAM", "iTerm.app")]);
    let identity = test_identity("macos");
    let svc = BrowserService::with_engine(Arc::new(mock)).with_env(env.clone()).with_browser_root(browser_root.clone());

    let opened = svc.handle_host_request(
        HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
        &identity,
        &env,
        None,
    );
    assert!(
        matches!(opened, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin)
    );
    let profile_dir = browser_root.join("host-profile");
    std::fs::write(profile_dir.join("cookies.db"), b"keep-until-closed").unwrap();

    // Next 2 drain cycles (Stop = 2 sweeps, Clear = 2 sweeps; Resume never destructively drains
    // retained pending_cleanup!) return CleanupPending -> handles MUST be retained, never dropped!
    state.close_pending_count.store(4, Ordering::SeqCst);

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
    let _ = svc.handle_host_request(
        HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
        &identity,
        &env,
        None,
    );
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

    let _ = svc.handle_host_request(
        HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
        &identity,
        &env,
        None,
    );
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

    let _ = svc.handle_host_request(
        HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
        &identity,
        &env,
        None,
    );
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
            completed_count: None,
            failed_index: None,
            failed_ref: None,
            field_results: None,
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
            completed_count: None,
            failed_index: None,
            failed_ref: None,
            field_results: None,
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
            completed_count: None,
            failed_index: None,
            failed_ref: None,
            field_results: None,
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
    let _ = svc.handle_host_request(
        HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
        &identity,
        &env,
        None,
    );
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
        svc_open.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &id_open,
            &env_open,
            None,
        )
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
        svc_open.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &id_open,
            &env_open,
            None,
        )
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
    let gen_before = svc.core.start_gate.host_auth_gen();
    let svc_open = Arc::clone(&svc);
    let env_open = env.clone();
    let id_open = identity.clone();
    let open_handle = std::thread::spawn(move || {
        svc_open.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &id_open,
            &env_open,
            None,
        )
    });
    // Wait until BrowserAuthOpen actually bumps the fence before releasing the paused diagnostic start.
    let deadline = Instant::now() + Duration::from_secs(2);
    while svc.core.start_gate.host_auth_gen() == gen_before && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(svc.core.start_gate.host_auth_gen() > gen_before, "BrowserAuthOpen must bump host_auth_gen");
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
    let gen_before2 = svc.core.start_gate.host_auth_gen();
    let svc_open2 = Arc::clone(&svc);
    let env_open2 = env.clone();
    let id_open2 = identity.clone();
    let open_handle2 = std::thread::spawn(move || {
        svc_open2.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &id_open2,
            &env_open2,
            None,
        )
    });
    let deadline2 = Instant::now() + Duration::from_secs(2);
    while svc.core.start_gate.host_auth_gen() == gen_before2 && Instant::now() < deadline2 {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(svc.core.start_gate.host_auth_gen() > gen_before2, "BrowserAuthOpen must bump host_auth_gen");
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
            completed_count: None,
            failed_index: None,
            failed_ref: None,
            field_results: None,
        },
        BrowserTarget::Authenticated,
        &[],
    );
    assert_eq!(auth_res.url.as_deref(), Some("https://portal.example.test/home"));
    assert!(!auth_res.observation.contains("supersecret"));
}

#[test]
fn host_fill_fields_validation_isolated_only_and_secret_scrubbing() {
    let tmp = tempfile::tempdir().unwrap();
    let (mock, state) = MockEngine::new();
    let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref())]);
    let svc = BrowserService::with_engine(Arc::new(mock)).with_env(env).with_browser_root(tmp.path().join("browser"));
    let proj = test_project(1, "ff-proj");
    let worker = test_worker(10, 1, "w1", Some(100));

    // Authenticated target MUST be refused BEFORE touching or launching any session!
    let auth_err = svc
        .handle_board_call(
            &worker,
            &proj,
            BoardCall::BrowserRun {
                target: BrowserTarget::Authenticated,
                action: BrowserAction::FillFields {
                    fields: vec![BrowserFillField {
                        element_ref: "el-1-1".to_owned(),
                        value: "AUTH_SECRET_CANARY_1".to_owned(),
                    }],
                },
            },
        )
        .unwrap_err();
    let auth_msg = auth_err.to_string();
    assert!(
        auth_msg.contains("isolated")
            && auth_msg.contains("single-field fill")
            && !auth_msg.contains("AUTH_SECRET_CANARY_1"),
        "{auth_msg}"
    );
    assert_eq!(state.starts.lock().unwrap().len(), 0, "refused authenticated fillFields must not launch any browser");

    // Empty, >16, >16 KiB, duplicate ref, and blank ref MUST be refused BEFORE launching any session!
    let too_many: Vec<BrowserFillField> =
        (0..17).map(|i| BrowserFillField { element_ref: format!("el-1-{i}"), value: "x".to_owned() }).collect();
    for bad_fields in [
        Vec::new(),
        too_many,
        vec![
            BrowserFillField { element_ref: "el-1-1".to_owned(), value: "a".repeat(16 * 1024) },
            BrowserFillField { element_ref: "el-1-2".to_owned(), value: "b".to_owned() },
        ],
        vec![
            BrowserFillField { element_ref: "el-1-1".to_owned(), value: "CANARY_DUP".to_owned() },
            BrowserFillField { element_ref: "el-1-1".to_owned(), value: "other".to_owned() },
        ],
        vec![BrowserFillField { element_ref: " ".to_owned(), value: "CANARY_WS".to_owned() }],
    ] {
        let err = svc
            .handle_board_call(
                &worker,
                &proj,
                BoardCall::BrowserRun {
                    target: BrowserTarget::Isolated,
                    action: BrowserAction::FillFields { fields: bad_fields },
                },
            )
            .unwrap_err()
            .to_string();
        assert!(!err.contains("CANARY_DUP") && !err.contains("CANARY_WS"), "{err}");
    }
    assert_eq!(state.starts.lock().unwrap().len(), 0, "invalid fillFields must not launch any browser");

    // Isolated happy path scrubs ALL submitted batch values from observation AND field_results!
    let reply = svc
        .handle_board_call(
            &worker,
            &proj,
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::FillFields {
                    fields: vec![
                        BrowserFillField { element_ref: "el-1-1".to_owned(), value: "BATCH_SECRET_ALPHA".to_owned() },
                        BrowserFillField { element_ref: "el-1-2".to_owned(), value: "BATCH_SECRET_BETA".to_owned() },
                    ],
                },
            },
        )
        .unwrap();
    let BoardReply::BrowserAction { result } = reply else {
        panic!("expected BrowserAction reply");
    };
    assert!(result.ok);
    assert_eq!(result.completed_count, Some(2));
    let wire = serde_json::to_string(&result).unwrap();
    assert!(!wire.contains("BATCH_SECRET_ALPHA") && !wire.contains("BATCH_SECRET_BETA"), "{wire}");
}

#[test]
fn sanitize_action_result_scrubs_clipped_short_and_overlapping_fill_fields_inputs() {
    let long_secret = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let clipped_37 = format!("{}...", &long_secret[..37]);

    // 1. Clipped 37-char + "..." prefix AND long secret straddling MAX_META_FIELD_BYTES in title.
    let raw_long = BrowserActionResult {
        ok: false,
        target: BrowserTarget::Isolated,
        tab_ref: Some("tab-1".to_owned()),
        open_tabs: vec!["tab-1".to_owned()],
        url: Some("http://127.0.0.1:57620/form".to_owned()),
        title: Some(format!("{} {}", "x".repeat(495), long_secret)),
        observation: format!(
            "Page: Form (http://127.0.0.1:57620/form) [gen 2]\n[el-2-2] input[text] \"B\" value=\"{clipped_37}\"\n---\n{long_secret}"
        ),
        failure: Some(BrowserFailureDiagnostics {
            failing_step: "fillFields[2]: element_disabled".to_owned(),
            console_errors: vec![format!("leaked {clipped_37}")],
            failed_requests: Vec::new(),
            dom_changes: vec![format!("val={long_secret}")],
        }),
        completed_count: Some(2),
        failed_index: Some(2),
        failed_ref: Some("el-1-3".to_owned()),
        field_results: None,
    };
    let clean_long = sanitize_action_result(raw_long, BrowserTarget::Isolated, &["first", long_secret]);
    let wire_long = serde_json::to_string(&clean_long).unwrap();
    assert!(!wire_long.contains("ABCDEFGHIJKLMNOP"), "clipped/straddling long secret leaked: {wire_long}");
    assert!(!wire_long.contains("abcdefghijk"), "clipped suffix leaked: {wire_long}");

    // 2. Three-digit value ("762") scrubbed everywhere WITHOUT corrupting el-1-762, tab-762, or port 57620!
    let raw_short = BrowserActionResult {
        ok: false,
        target: BrowserTarget::Isolated,
        tab_ref: Some("tab-762".to_owned()),
        open_tabs: vec!["tab-762".to_owned()],
        url: Some("http://127.0.0.1:57620/form".to_owned()),
        title: Some("Code 762".to_owned()),
        observation: "Page: Code 762 (http://127.0.0.1:57620/form) [gen 2]\n[el-1-762] input[text] \"B\" value=\"762\"\n---\necho 762 end".to_owned(),
        failure: Some(BrowserFailureDiagnostics {
            failing_step: "fillFields[2]: element_disabled".to_owned(),
            console_errors: vec!["err 762!".to_owned()],
            failed_requests: Vec::new(),
            dom_changes: Vec::new(),
        }),
        completed_count: Some(2),
        failed_index: Some(2),
        failed_ref: Some("el-1-762".to_owned()),
        field_results: None,
    };
    let clean_short = sanitize_action_result(raw_short, BrowserTarget::Isolated, &["first", "762"]);
    assert!(!clean_short.title.as_deref().unwrap_or("").contains("762"), "{clean_short:?}");
    assert!(!clean_short.observation.contains("value=\"762\""), "{clean_short:?}");
    assert!(!clean_short.observation.contains("echo 762"), "{clean_short:?}");
    assert!(!clean_short.failure.as_ref().unwrap().console_errors[0].contains("762"), "{clean_short:?}");
    assert!(
        clean_short.observation.contains("[el-1-762]"),
        "hyphenated ref must stay intact: {}",
        clean_short.observation
    );
    assert!(
        clean_short.observation.contains("127.0.0.1:57620"),
        "port number must stay intact: {}",
        clean_short.observation
    );
    assert_eq!(clean_short.tab_ref.as_deref(), Some("tab-762"));
    assert_eq!(clean_short.failed_ref.as_deref(), Some("el-1-762"));

    // 3. Overlapping inputs ["first", "firstCANARYsuffix"] in input order -> longest-first scrubs completely!
    let raw_overlap = BrowserActionResult {
        ok: false,
        target: BrowserTarget::Isolated,
        tab_ref: Some("tab-1".to_owned()),
        open_tabs: vec!["tab-1".to_owned()],
        url: Some("http://127.0.0.1:57620/form".to_owned()),
        title: Some("firstCANARYsuffix".to_owned()),
        observation:
            "[el-2-1] input[text] \"A\" value=\"first\"\n[el-2-2] input[text] \"B\" value=\"firstCANARYsuffix\""
                .to_owned(),
        failure: None,
        completed_count: Some(2),
        failed_index: Some(2),
        failed_ref: Some("el-1-3".to_owned()),
        field_results: None,
    };
    let clean_overlap = sanitize_action_result(raw_overlap, BrowserTarget::Isolated, &["first", "firstCANARYsuffix"]);
    let wire_overlap = serde_json::to_string(&clean_overlap).unwrap();
    assert!(!wire_overlap.contains("CANARYsuffix"), "overlapping suffix leaked: {wire_overlap}");
    assert!(!wire_overlap.contains("first"), "overlapping prefix leaked: {wire_overlap}");

    // 4. `m-5920` P0 #2: (a) 20-char bare truncated prefix WITHOUT "..." (e.g. maxLength=20 echo in
    //    title & body) scrubbed; (b) hyphenated page text "Code-762" and path "/Code-762" scrubbed
    //    while actual CF4 refs (`el-1-762`, `tab-762`, `[gen 762]`) and URL ports (`:762`, `:57620`)
    //    remain intact!
    let bare_20 = &long_secret[..20];
    let raw_bare = BrowserActionResult {
        ok: false,
        target: BrowserTarget::Isolated,
        tab_ref: Some("tab-1".to_owned()),
        open_tabs: vec!["tab-1".to_owned()],
        url: Some("http://127.0.0.1:57620/form".to_owned()),
        title: Some(bare_20.to_owned()),
        observation: format!("Page: {bare_20} (http://127.0.0.1:57620/form) [gen 2]\n---\n{bare_20}"),
        failure: None,
        completed_count: Some(1),
        failed_index: Some(1),
        failed_ref: Some("el-1-2".to_owned()),
        field_results: None,
    };
    let clean_bare = sanitize_action_result(raw_bare, BrowserTarget::Isolated, &["first", long_secret]);
    let wire_bare = serde_json::to_string(&clean_bare).unwrap();
    assert!(!wire_bare.contains("ABCDEFGHIJKL"), "bare 20-char prefix leaked: {wire_bare}");
    assert!(!wire_bare.contains("MNOPQRST"), "bare 20-char tail leaked: {wire_bare}");

    let raw_hyphen = BrowserActionResult {
        ok: false,
        target: BrowserTarget::Isolated,
        tab_ref: Some("tab-762".to_owned()),
        open_tabs: vec!["tab-762".to_owned()],
        url: Some("http://127.0.0.1:762/Code-762".to_owned()),
        title: Some("Code-762".to_owned()),
        observation: "Page: Code-762 (http://127.0.0.1:762/Code-762) [gen 762]\n[el-1-762] input[text] \"B\"\n---\nCode-762 Code_762 el-foo-762".to_owned(),
        failure: Some(BrowserFailureDiagnostics {
            failing_step: "fillFields[2]: element_disabled".to_owned(),
            console_errors: vec!["Code-762".to_owned()],
            failed_requests: Vec::new(),
            dom_changes: Vec::new(),
        }),
        completed_count: Some(2),
        failed_index: Some(2),
        failed_ref: Some("el-1-762".to_owned()),
        field_results: None,
    };
    let clean_hyphen = sanitize_action_result(raw_hyphen, BrowserTarget::Isolated, &["first", "762"]);
    assert!(!clean_hyphen.title.as_deref().unwrap_or("").contains("762"), "{clean_hyphen:?}");
    assert!(!clean_hyphen.observation.contains("Code-762"), "{clean_hyphen:?}");
    assert!(!clean_hyphen.observation.contains("Code_762"), "{clean_hyphen:?}");
    assert!(!clean_hyphen.observation.contains("el-foo-762"), "{clean_hyphen:?}");
    assert!(!clean_hyphen.url.as_deref().unwrap_or("").contains("Code-762"), "{clean_hyphen:?}");
    assert!(!clean_hyphen.failure.as_ref().unwrap().console_errors[0].contains("762"), "{clean_hyphen:?}");
    assert!(clean_hyphen.observation.contains("[el-1-762]"), "{}", clean_hyphen.observation);
    assert!(clean_hyphen.observation.contains("[gen 762]"), "{}", clean_hyphen.observation);
    assert!(clean_hyphen.url.as_deref().unwrap_or("").starts_with("http://127.0.0.1:762/"), "{clean_hyphen:?}");
    assert_eq!(clean_hyphen.tab_ref.as_deref(), Some("tab-762"));
    assert_eq!(clean_hyphen.failed_ref.as_deref(), Some("el-1-762"));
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
        HostRequest::BrowserAuthOpen { url: Some("file:///etc/passwd".to_owned()), focus_if_open: false },
        &identity,
        &env,
        None,
    );
    assert!(matches!(bad_open, HostResponse::Error { ref code, .. } if code == "invalid-url"), "{bad_open:?}");

    // 3. BrowserAuthOpen transitions Idle -> AwaitingLogin and launches ManualOnly browser on `<browser_root>/host-profile`.
    let HostResponse::BrowserAuth { session } = svc.handle_host_request(
        HostRequest::BrowserAuthOpen { url: Some("https://app.example.test/login".to_owned()), focus_if_open: false },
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
    let open_clean = svc.handle_host_request(
        HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
        &identity,
        &env,
        None,
    );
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
    let failed_open_clean = svc.handle_host_request(
        HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
        &identity,
        &env,
        None,
    );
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
    let open_abort = svc.handle_host_request(
        HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
        &identity,
        &env,
        None,
    );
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
    let failed_reopen_after_abort = svc.handle_host_request(
        HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
        &identity,
        &env,
        None,
    );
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

    let _ = svc.handle_host_request(
        HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
        &identity,
        &env,
        None,
    );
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

#[test]
fn windows_npm_discovery_prefers_npm_cli_js_falls_back_to_npm_cmd_and_never_picks_ps1() {
    use std::ffi::OsString;

    use super::playwright::{build_npm_invocation, find_npm_runner_for_platform, DiscoveredNpm};

    let tmp = tempfile::tempdir().unwrap();
    let ps1_only_dir = tmp.path().join("ps1-first");
    let node_dir = tmp.path().join("nodejs");
    std::fs::create_dir_all(&ps1_only_dir).unwrap();
    std::fs::create_dir_all(&node_dir).unwrap();

    let node_exe = node_dir.join("node.exe");
    std::fs::write(&node_exe, "fake-node-exe").unwrap();

    // 1. Only `npm.ps1` and bare POSIX `npm` exist (even with PATHEXT prioritizing .PS1 and
    //    even if CF4_BROWSER_NPM points to npm.ps1) -> MUST return None (NEVER pick npm.ps1!).
    let ps1_first = ps1_only_dir.join("npm.ps1");
    std::fs::write(&ps1_first, "Write-Output 'ps1'").unwrap();
    let ps1_sibling = node_dir.join("npm.ps1");
    std::fs::write(&ps1_sibling, "Write-Output 'ps1'").unwrap();
    let posix_npm = node_dir.join("npm");
    std::fs::write(&posix_npm, "#!/bin/sh\nexit 0\n").unwrap();

    let path_joined = std::env::join_paths([&ps1_only_dir, &node_dir]).unwrap();
    let env_ps1_only = Env::from_pairs([
        ("PATH", path_joined.to_string_lossy().as_ref()),
        ("PATHEXT", ".PS1;.CMD;.BAT;.EXE"),
        ("CF4_BROWSER_NPM", ps1_first.to_string_lossy().as_ref()),
    ]);
    assert_eq!(
        find_npm_runner_for_platform(Some(&ps1_sibling), Some(&node_exe), &env_ps1_only, true),
        None,
        "Windows npm discovery must NEVER select npm.ps1 or bare POSIX npm"
    );

    // 2. Add `npm.cmd` alongside `npm.ps1` -> selects WindowsCmd(npm.cmd), ignoring `npm.ps1`,
    //    and builds a CreateProcess-safe `cmd.exe /D /C <npm.cmd> ...` invocation.
    let npm_cmd = node_dir.join("npm.cmd");
    std::fs::write(&npm_cmd, "@echo off\r\n").unwrap();
    let env_with_cmd = Env::from_pairs([
        ("PATH", path_joined.to_string_lossy().as_ref()),
        ("PATHEXT", ".PS1;.CMD;.BAT;.EXE"),
        ("ComSpec", r"C:\Windows\System32\cmd.exe"),
    ]);
    let found_cmd = find_npm_runner_for_platform(None, Some(&node_exe), &env_with_cmd, true);
    assert_eq!(found_cmd, Some(DiscoveredNpm::WindowsCmd(npm_cmd.clone())));
    let (cmd_prog, cmd_args) = build_npm_invocation(
        &node_exe,
        found_cmd.as_ref().unwrap(),
        vec![OsString::from("install"), OsString::from("playwright-core@1.66.0")],
        &env_with_cmd,
    );
    assert_eq!(cmd_prog, PathBuf::from(r"C:\Windows\System32\cmd.exe"));
    assert_eq!(
        cmd_args,
        vec![
            OsString::from("/D"),
            OsString::from("/C"),
            npm_cmd.as_os_str().to_os_string(),
            OsString::from("install"),
            OsString::from("playwright-core@1.66.0"),
        ]
    );

    // 3. Add `<node_dir>/node_modules/npm/bin/npm-cli.js` -> PREFERS NodeCliScript(npm-cli.js)
    //    over `npm.cmd` and invokes `<node.exe> <npm-cli.js> ...` directly (zero cmd.exe / PowerShell!).
    let npm_cli_js = node_dir.join("node_modules").join("npm").join("bin").join("npm-cli.js");
    std::fs::create_dir_all(npm_cli_js.parent().unwrap()).unwrap();
    std::fs::write(&npm_cli_js, "console.log('npm-cli');\n").unwrap();
    let found_cli = find_npm_runner_for_platform(None, Some(&node_exe), &env_with_cmd, true);
    assert_eq!(found_cli, Some(DiscoveredNpm::NodeCliScript(npm_cli_js.clone())));
    let (cli_prog, cli_args) = build_npm_invocation(
        &node_exe,
        found_cli.as_ref().unwrap(),
        vec![OsString::from("install"), OsString::from("playwright-core@1.66.0")],
        &env_with_cmd,
    );
    assert_eq!(cli_prog, node_exe);
    assert_eq!(
        cli_args,
        vec![
            npm_cli_js.as_os_str().to_os_string(),
            OsString::from("install"),
            OsString::from("playwright-core@1.66.0"),
        ]
    );

    // 4. Even when `node_bin` has no adjacent npm-cli.js, a `PATH` dir with `npm-cli.js` behind a
    //    `ps1-first` dir still skips `npm.ps1` and prefers `npm-cli.js`.
    let other_node = tmp.path().join("other").join("node.exe");
    std::fs::create_dir_all(other_node.parent().unwrap()).unwrap();
    std::fs::write(&other_node, "fake-node").unwrap();
    let found_via_path = find_npm_runner_for_platform(None, Some(&other_node), &env_with_cmd, true);
    assert_eq!(found_via_path, Some(DiscoveredNpm::NodeCliScript(npm_cli_js)));
}

#[test]
fn vendor_provenance_parsers_and_profile_state_detection() {
    use super::auth::HANDOVER_INTERRUPTED_MARKER;
    use super::playwright::{
        classify_linux_vendor_elf_path, has_existing_profile_state, parse_macos_codesign_output,
        parse_windows_authenticode_output, verify_vendor_signed_browser, VerifiedVendorBrowser, BROWSER_BINDING_FILE,
    };

    // 1. macOS codesign provenance parser: requires exact paired (TeamIdentifier, Identifier).
    for (team, ident, expected_label) in [
        ("EQHXZ8M8AV", "com.google.Chrome", "Google Chrome"),
        ("UBF8T346G9", "com.microsoft.edgemac", "Microsoft Edge"),
        ("KL8N8XSYF4", "com.brave.Browser", "Brave Browser"),
    ] {
        let valid_cs = format!(
            "Identifier={ident}\nAuthority=Developer ID Application: Vendor ({team})\nAuthority=Developer ID Certification Authority\nAuthority=Apple Root CA\nTeamIdentifier={team}\n"
        );
        assert_eq!(
            parse_macos_codesign_output(&valid_cs),
            Some(VerifiedVendorBrowser { label: expected_label }),
            "valid ({team}, {ident}) must return exact browser label"
        );
    }
    // Signed Microsoft Teams MUST be rejected (never VendorSigned / "Google Chrome")!
    assert_eq!(
        parse_macos_codesign_output(
            "Identifier=com.microsoft.teams2\nAuthority=Developer ID Application: Microsoft Corporation (UBF8T346G9)\nAuthority=Developer ID Certification Authority\nAuthority=Apple Root CA\nTeamIdentifier=UBF8T346G9\n"
        ),
        None,
        "signed Microsoft Teams must be rejected"
    );
    // Missing Identifier, cross-paired team/identifier, adhoc, wrong team, or missing root CA must fail!
    assert_eq!(
        parse_macos_codesign_output(
            "Authority=Developer ID Certification Authority\nAuthority=Apple Root CA\nTeamIdentifier=EQHXZ8M8AV\n"
        ),
        None
    );
    assert_eq!(
        parse_macos_codesign_output(
            "Identifier=com.microsoft.edgemac\nAuthority=Developer ID Certification Authority\nAuthority=Apple Root CA\nTeamIdentifier=EQHXZ8M8AV\n"
        ),
        None
    );
    assert_eq!(
        parse_macos_codesign_output(
            "Identifier=com.google.Chrome\nSignature=adhoc\nAuthority=Developer ID Certification Authority\nAuthority=Apple Root CA\nTeamIdentifier=EQHXZ8M8AV\n"
        ),
        None
    );
    assert_eq!(
        parse_macos_codesign_output(
            "Identifier=com.google.Chrome\nAuthority=Developer ID Certification Authority\nAuthority=Apple Root CA\nTeamIdentifier=WRONGTEAM1\n"
        ),
        None
    );
    assert_eq!(
        parse_macos_codesign_output(
            "Identifier=com.google.Chrome\nAuthority=Developer ID Certification Authority\nTeamIdentifier=EQHXZ8M8AV\n"
        ),
        None
    );

    // 2. Windows Authenticode + VersionInfo parser: requires Valid + exact allowlisted (CN, OriginalFilename, ProductName).
    assert_eq!(
        parse_windows_authenticode_output(
            "Status=Valid\nSubject=CN=Google LLC, O=Google LLC, L=Mountain View, C=US\nOriginalFilename=chrome.exe\nProductName=Google Chrome\n"
        ),
        Some(VerifiedVendorBrowser { label: "Google Chrome" })
    );
    assert_eq!(
        parse_windows_authenticode_output(
            "Status=Valid\nSubject=CN=Microsoft Corporation, O=Microsoft Corporation, C=US\nOriginalFilename=msedge.exe\nProductName=Microsoft Edge\n"
        ),
        Some(VerifiedVendorBrowser { label: "Microsoft Edge" })
    );
    assert_eq!(
        parse_windows_authenticode_output(
            "Status=Valid\nSubject=CN=\"Brave Software, Inc.\", O=\"Brave Software, Inc.\"\nOriginalFilename=brave.exe\nProductName=Brave\n"
        ),
        Some(VerifiedVendorBrowser { label: "Brave Browser" })
    );
    // Signed non-browsers, CfT, WebView2 Runtime, spoofed CN substrings, and renamed binaries MUST be rejected!
    for rejected_win in [
        "Status=Valid\nSubject=CN=Microsoft Corporation, O=Microsoft Corporation, C=US\nOriginalFilename=ms-teams.exe\nProductName=Microsoft Teams\n",
        "Status=Valid\nSubject=CN=Microsoft Corporation, O=Microsoft Corporation, C=US\nOriginalFilename=msedge.exe\nProductName=Microsoft Teams\n",
        "Status=Valid\nSubject=CN=Google LLC, O=Google LLC, L=Mountain View, C=US\nOriginalFilename=chrome.exe\nProductName=Google Chrome for Testing\n",
        "Status=Valid\nSubject=CN=Microsoft Corporation, O=Microsoft Corporation, C=US\nOriginalFilename=msedge.exe\nProductName=Microsoft Edge WebView2 Runtime\n",
        "Status=Valid\nSubject=CN=Fake Org, O=Google LLC\nOriginalFilename=chrome.exe\nProductName=Google Chrome\n",
        "Status=NotSigned\nSubject=CN=Google LLC, O=Google LLC\nOriginalFilename=chrome.exe\nProductName=Google Chrome\n",
        "Status=Valid\nSubject=CN=Untrusted Local Cert, O=Nobody\nOriginalFilename=chrome.exe\nProductName=Google Chrome\n",
    ] {
        assert_eq!(
            parse_windows_authenticode_output(rejected_win),
            None,
            "Windows non-browser/CfT/WebView2/spoofed metadata must be rejected: {rejected_win}"
        );
    }

    // 3. Linux ELF verification: binds and launches ONLY the three exact canonical vendor ELFs
    //    (rejects arbitrary `/usr/bin/*` ELFs, `/opt/...` helpers, and shell wrapper scripts).
    assert_eq!(
        classify_linux_vendor_elf_path(Path::new("/opt/google/chrome/chrome")),
        Some(VerifiedVendorBrowser { label: "Google Chrome" })
    );
    assert_eq!(
        classify_linux_vendor_elf_path(Path::new("/opt/microsoft/msedge/msedge")),
        Some(VerifiedVendorBrowser { label: "Microsoft Edge" })
    );
    assert_eq!(
        classify_linux_vendor_elf_path(Path::new("/opt/brave.com/brave/brave")),
        Some(VerifiedVendorBrowser { label: "Brave Browser" })
    );
    for rejected in [
        "/usr/bin/env",
        "/usr/bin/python3",
        "/usr/bin/chromium",
        "/usr/bin/teams",
        "/usr/bin/google-chrome",
        "/usr/bin/google-chrome-stable",
        "/usr/bin/microsoft-edge-stable",
        "/usr/bin/brave-browser",
        "/opt/google/chrome/google-chrome",
        "/opt/google/chrome/chrome_crashpad_handler",
        "/opt/google/chrome/nacl_helper",
        "/opt/microsoft/msedge/msedge_crashpad_handler",
        "/opt/brave.com/brave/chrome_sandbox",
        "/tmp/chrome",
    ] {
        assert_eq!(
            classify_linux_vendor_elf_path(Path::new(rejected)),
            None,
            "Linux non-ELF/helper/wrapper path {rejected} must be rejected"
        );
    }

    // 4. Fail-closed verification on missing or zero-byte binaries (no OS subprocesses spawned).
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(verify_vendor_signed_browser(&tmp.path().join("missing-browser")), None);
    let zero_byte = tmp.path().join("empty-browser");
    std::fs::write(&zero_byte, "").unwrap();
    assert_eq!(verify_vendor_signed_browser(&zero_byte), None);

    // 5. `has_existing_profile_state` ignores CF4 markers and detects real browser profile state.
    let profile_dir = tmp.path().join("host-profile");
    assert!(!has_existing_profile_state(&profile_dir));
    std::fs::create_dir_all(&profile_dir).unwrap();
    assert!(!has_existing_profile_state(&profile_dir));
    std::fs::write(profile_dir.join(BROWSER_BINDING_FILE), "{}").unwrap();
    std::fs::write(profile_dir.join(HANDOVER_INTERRUPTED_MARKER), "1").unwrap();
    std::fs::write(profile_dir.join(".cf4-storage-probe-1"), "1").unwrap();
    assert!(!has_existing_profile_state(&profile_dir), "CF4 markers alone must not count as profile state");
    std::fs::write(profile_dir.join("Local State"), r#"{"os_crypt":{}}"#).unwrap();
    assert!(has_existing_profile_state(&profile_dir), "Local State counts as existing profile state");
}

#[test]
fn stderr_credential_store_failure_pattern_matcher_precision() {
    use super::playwright::stderr_line_indicates_credential_store_failure;

    // Pattern matcher precision: catches known Chromium credential-store failures, spares benign lines.
    for bad in [
        "[123:456:ERROR:os_crypt_mac.mm(100)] Encryption is not available.",
        "ERROR: Keychain Not Found while opening login keychain",
        "Failed to connect to Secret Service (org.freedesktop.secrets)",
        "gnome-keyring error: unable to unlock default keyring",
        "KWallet error: could not open wallet",
        "password-store failed to initialize",
        "DPAPI CryptProtectData failed with error 5",
    ] {
        assert!(stderr_line_indicates_credential_store_failure(bad), "expected failure match: {bad}");
    }
    for benign in [
        "DevTools listening on ws://127.0.0.1:9222",
        "INFO: Using kwallet5 backend",
        "INFO: os_crypt initialized successfully",
    ] {
        assert!(!stderr_line_indicates_credential_store_failure(benign), "unexpected false positive: {benign}");
    }
}

#[test]
fn manual_stderr_stream_catches_os_crypt_after_overlong_lines_and_fails_closed_on_incomplete_scan() {
    use super::playwright::{scan_manual_stderr_stream, ManualBrowserSession};

    // 1. Overlong line followed by failure on the next line.
    for prefix_len in [4095usize, 4096, 4200] {
        let mut payload = vec![b'x'; prefix_len];
        payload.push(b'\n');
        payload.extend_from_slice(b"[1:2:ERROR:os_crypt_mac.mm(100)] Encryption is not available.\n");
        let failed = AtomicBool::new(false);
        let reached_eof = scan_manual_stderr_stream(payload.as_slice(), &failed);
        assert!(reached_eof, "prefix_len={prefix_len}: clean stream should reach EOF");
        assert!(
            failed.load(Ordering::SeqCst),
            "prefix_len={prefix_len}: must catch Encryption is not available after overlong line"
        );
    }

    // 2. Failure phrase on the SAME overlong line at offsets 4075, 4095, 4096, and 4200
    //    (including split right across the 4096-byte chunk boundary!).
    for offset in [4075usize, 4095, 4096, 4200] {
        let mut payload = vec![b'a'; offset];
        payload.extend_from_slice(b"Encryption is not available.");
        payload.extend_from_slice(&[b'b'; 200]);
        payload.push(b'\n');
        let failed = AtomicBool::new(false);
        let reached_eof = scan_manual_stderr_stream(payload.as_slice(), &failed);
        assert!(reached_eof, "same-line offset={offset}: clean stream should reach EOF");
        assert!(
            failed.load(Ordering::SeqCst),
            "same-line offset={offset}: must catch Encryption is not available on the same line"
        );
    }

    // 3. Phrase split across arbitrary small reads (13-byte chunks).
    struct SmallChunkReader<'a> {
        data: &'a [u8],
        pos: usize,
        step: usize,
    }
    impl std::io::Read for SmallChunkReader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.pos >= self.data.len() {
                return Ok(0);
            }
            let take = (self.data.len() - self.pos).min(self.step).min(buf.len());
            buf[..take].copy_from_slice(&self.data[self.pos..self.pos + take]);
            self.pos += take;
            Ok(take)
        }
    }
    let mut split_payload = vec![b'z'; 4090];
    split_payload.extend_from_slice(b"Encryption is not available\n");
    let failed_split = AtomicBool::new(false);
    assert!(scan_manual_stderr_stream(SmallChunkReader { data: &split_payload, pos: 0, step: 13 }, &failed_split));
    assert!(failed_split.load(Ordering::SeqCst), "small-chunk boundary split must still match");

    // 4. Subsystem at byte 10 + failure word at byte 5000 on the SAME line -> caught!
    let mut same_line_pair = vec![b' '; 10];
    same_line_pair.extend_from_slice(b"os_crypt");
    same_line_pair.resize(5000, b'x');
    same_line_pair.extend_from_slice(b" failed\n");
    let failed_pair = AtomicBool::new(false);
    assert!(scan_manual_stderr_stream(same_line_pair.as_slice(), &failed_pair));
    assert!(
        failed_pair.load(Ordering::SeqCst),
        "subsystem at byte 10 + failure word at byte 5000 on same line must match"
    );

    // 5. Subsystem on line 1 + unrelated failure word on line 2 -> per-line flags reset on '\n'.
    let cross_line = b"initialized os_crypt ok\nnetwork request failed\n";
    let failed_cross = AtomicBool::new(false);
    assert!(scan_manual_stderr_stream(cross_line.as_slice(), &failed_cross));
    assert!(!failed_cross.load(Ordering::SeqCst), "per-line flags must reset at newline");

    // 6. I/O error mid-stream must report reached_eof = false so ManualBrowserSession fails closed.
    struct FailingReader;
    impl std::io::Read for FailingReader {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("simulated broken stderr pipe"))
        }
    }
    let failed_io = AtomicBool::new(false);
    assert!(!scan_manual_stderr_stream(FailingReader, &failed_io));

    // 7. Fail-closed contract on ManualBrowserSession::credential_store_failed().
    assert!(!ManualBrowserSession::for_scan_state_test(false, false, true).credential_store_failed());
    assert!(ManualBrowserSession::for_scan_state_test(true, false, true).credential_store_failed());
    assert!(ManualBrowserSession::for_scan_state_test(false, true, true).credential_store_failed());
    assert!(ManualBrowserSession::for_scan_state_test(false, false, false).credential_store_failed());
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
        is_same_live_process, record_owned_process, spawn_tracked, stop_tracked_child, stop_tracked_child_until,
        OwnedProcessKind, OwnedProcessRecord, SpawnStdio, TrackedSpawn, OWNED_PROCESSES_FILE,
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
        let open_res = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &linux_identity,
            &env,
            None,
        );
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
        let open_err =
            owner_client.request(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false }).await.unwrap();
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
            ..PlaywrightEngineConfig::default()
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
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &linux_identity,
            &env,
            Some(owner.clone()),
        );
        assert!(
            matches!(opened_1, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
            "{opened_1:?}"
        );
        let foreign_open = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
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
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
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
    fn manual_prelaunch_binding_and_exec_failures_allow_peer_work_and_repaired_login() {
        use crate::browser::auth::HANDOVER_INTERRUPTED_MARKER;
        use crate::browser::playwright::BROWSER_BINDING_FILE;

        // A short absolute shebang keeps the missing interpreter deterministic.
        let tmp = tempfile::tempdir_in("/tmp").unwrap();
        let lock = tmp.path().join("session.lock");
        let marker = tmp.path().join("session.lock.sign-in.pending");
        let home = tmp.path().join("a");
        let root = home.join("browser");
        let profile = root.join("host-profile");
        let binding = profile.join(BROWSER_BINDING_FILE);
        let fake = tmp.path().join("fake-browser");
        std::fs::write(&fake, format!("#!{}/missing-interpreter\n", tmp.path().display())).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(root.join("obstruction")).unwrap();
        let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            browser_root_override: Some(root.clone()),
            node_override: Some(PathBuf::from("/bin/sh")),
            adapter_script_override: Some(fake.clone()),
            executable_override: Some(fake.clone()),
            disable_vendor_discovery: true,
            before_profile_binding_write: Some(|profile| {
                // Refuse the first atomic rename, after the absence check passed.
                let obstruction = profile.parent().unwrap().join("obstruction");
                if obstruction.is_dir() {
                    std::fs::rename(obstruction, profile.join(BROWSER_BINDING_FILE)).unwrap();
                }
            }),
            ..PlaywrightEngineConfig::default()
        });
        let (owner, send) = BrowserService::desktop_test_browser_with_engine(&home, &lock, Arc::new(engine));
        let (peer, _request) = BrowserService::desktop_test_browser_in_session(&tmp.path().join("b"), &lock, || {});
        let expect_no_launch = |detail: &str| {
            let response = send(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false });
            assert!(
                matches!(&response, HostResponse::Error { code, message }
                if code == "browser-unavailable" && message.contains(detail)),
                "{response:?}"
            );
            assert!(!root.join(OWNED_PROCESSES_FILE).exists());
            assert!(!marker.exists());
            assert!(!profile.join(HANDOVER_INTERRUPTED_MARKER).exists());
            assert!(peer.desktop_allowed() && peer.try_desktop_worker().is_some());
        };

        expect_no_launch("failed to persist browser profile binding metadata");
        std::fs::remove_dir(&binding).unwrap();
        expect_no_launch("failed to launch CF4 manual browser");
        assert!(binding.is_file());
        assert!(matches!(send(HostRequest::BrowserAuthStop), HostResponse::BrowserAuth { .. }));
        assert_eq!(owner.reconcile_orphans(&home), 0);
        assert!(peer.desktop_allowed() && peer.try_desktop_worker().is_some());

        std::fs::write(&fake, "#!/bin/sh\nexec /bin/sleep 30\n").unwrap();
        assert!(matches!(send(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false }),
            HostResponse::BrowserAuth { session } if session.state == BrowserAuthState::AwaitingLogin));
        assert!(root.join(OWNED_PROCESSES_FILE).is_file() && marker.is_file());
        assert!(!peer.desktop_allowed() && peer.try_desktop_worker().is_none());
        assert!(matches!(send(HostRequest::BrowserAuthStop), HostResponse::BrowserAuth { .. }));
        assert!(!marker.exists());
        assert!(peer.desktop_allowed() && peer.try_desktop_worker().is_some());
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
        let opened = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &linux_identity,
            &env,
            None,
        );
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
        let opened = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &linux_identity,
            &env,
            Some(owner_a),
        );
        assert!(
            matches!(opened, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
            "{opened:?}"
        );
        let sock_path = PathBuf::from(std::fs::read_to_string(&handoff_sock_file).unwrap().trim());
        assert!(sock_path.exists());

        // Foreign Owner B is rejected on BOTH BrowserAuthOpen (`browser-auth-busy`) AND BrowserViewerStart (`viewer-busy`)!
        let b_open = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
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

        // Helper executable that IGNORES graceful SIGTERM (simulating a stubborn browser with an
        // open prompt that does not close on graceful request): Resume MUST NOT SIGKILL it!
        let live_script = tmp.path().join("manual-stay-open.sh");
        std::fs::write(
            &live_script,
            format!(
                "#!/bin/sh\ntrap '' TERM\nprintf '%s' \"$$\" > '{}'\nwhile true; do sleep 1; done\n",
                pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&live_script, std::fs::Permissions::from_mode(0o755)).unwrap();

        // Helper executable that obeys graceful SIGTERM cleanly (simulating real Chrome flushing
        // cookies/storage and exiting 0 when owner clicks single-click `Done`).
        let graceful_pid_file = tmp.path().join("manual-graceful.pid");
        let graceful_script = tmp.path().join("manual-graceful-term.sh");
        std::fs::write(
            &graceful_script,
            format!(
                "#!/bin/sh\nmkdir -p \"$1\" 2>/dev/null || true\ntrap 'exit 0' TERM\nprintf '%s' \"$$\" > '{}'\nwhile true; do sleep 1; done\n",
                graceful_pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&graceful_script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let dummy_adapter = tmp.path().join("dummy-adapter.sh");
        std::fs::write(&dummy_adapter, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&dummy_adapter, std::fs::Permissions::from_mode(0o755)).unwrap();

        // Case A0 (`m-6131` single-click Done): Chrome-like browser that obeys graceful SIGTERM
        // exits 0 on `BrowserAuthResume` in ONE click, confirms zero orphans, and grants Authenticated!
        let browser_root_graceful = tmp.path().join("browser-graceful");
        let engine_graceful = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root_graceful.clone()),
            node_override: Some(PathBuf::from("/bin/sh")),
            adapter_script_override: Some(dummy_adapter.clone()),
            executable_override: Some(graceful_script),
            ..PlaywrightEngineConfig::default()
        });
        let svc_graceful = BrowserService::with_engine(Arc::new(engine_graceful))
            .with_env(env.clone())
            .with_browser_root(browser_root_graceful.clone());
        let opened_g = svc_graceful.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &identity,
            &env,
            None,
        );
        assert!(
            matches!(opened_g, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin)
        );
        fn wait_for_pid_file(path: &std::path::Path, timeout: Duration) -> u32 {
            let deadline = std::time::Instant::now() + timeout;
            loop {
                if let Ok(raw) = std::fs::read_to_string(path) {
                    if let Ok(pid) = raw.trim().parse::<u32>() {
                        return pid;
                    }
                }
                assert!(std::time::Instant::now() < deadline, "timed out waiting for pid in {}", path.display());
                std::thread::sleep(Duration::from_millis(15));
            }
        }

        let g_pid = wait_for_pid_file(&graceful_pid_file, Duration::from_secs(2));
        // Seed initialized profile metadata as Chrome writes before graceful exit.
        let g_profile = browser_root_graceful.join("host-profile");
        std::fs::create_dir_all(g_profile.join("Default")).unwrap();
        std::fs::write(g_profile.join("Local State"), b"{}").unwrap();
        let resumed_g = svc_graceful.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(resumed_g, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated),
            "single-click Done/Resume must gracefully close Chrome-like process and grant Authenticated: {resumed_g:?}"
        );
        assert!(cf_process::identity::of(g_pid).is_none(), "gracefully closed manual browser must have zero survivors");

        // Case A0b (`T-1961` Blocker #2): root exits 0 immediately while a background helper
        // descendant still lingers -> Resume MUST NOT escalate to SIGKILL! It must return
        // `browser-still-open`, keep the helper alive, retain ownership in AwaitingLogin, and
        // succeed cleanly once the helper exits on its own.
        let helper_pid_file = tmp.path().join("manual-helper.pid");
        let helper_stop_file = tmp.path().join("manual-helper.stop");
        let helper_script = tmp.path().join("manual-lingering-helper.sh");
        std::fs::write(
            &helper_script,
            format!(
                "#!/bin/sh\n/bin/sh -c 'while [ ! -f \"{stop}\" ]; do sleep 0.05; done; exit 0' </dev/null >/dev/null 2>&1 &\nprintf '%s' \"$!\" > '{pid}'\nexit 0\n",
                pid = helper_pid_file.display(),
                stop = helper_stop_file.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&helper_script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let browser_root_helper = tmp.path().join("browser-helper");
        let engine_helper = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root_helper.clone()),
            node_override: Some(PathBuf::from("/bin/sh")),
            adapter_script_override: Some(dummy_adapter.clone()),
            executable_override: Some(helper_script),
            ..PlaywrightEngineConfig::default()
        });
        let svc_helper = BrowserService::with_engine(Arc::new(engine_helper))
            .with_env(env.clone())
            .with_browser_root(browser_root_helper.clone());
        let opened_h = svc_helper.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &identity,
            &env,
            None,
        );
        assert!(
            matches!(opened_h, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin)
        );
        let helper_pid = wait_for_pid_file(&helper_pid_file, Duration::from_secs(2));
        let h_profile = browser_root_helper.join("host-profile");
        std::fs::create_dir_all(h_profile.join("Default")).unwrap();
        std::fs::write(h_profile.join("Local State"), b"{}").unwrap();

        // Root exited 0 while helper still lives -> Resume MUST refuse with `browser-still-open`,
        // NEVER SIGKILL the helper, and stay in `AwaitingLogin` retaining ownership!
        let resume_lingering = svc_helper.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(resume_lingering, HostResponse::Error { ref code, .. } if code == "browser-still-open"),
            "root exit 0 with lingering helper must refuse Resume with browser-still-open (never SIGKILL!): {resume_lingering:?}"
        );
        assert!(
            cf_process::identity::of(helper_pid).is_some(),
            "Resume MUST NEVER force-kill lingering helper descendants!"
        );
        assert_eq!(svc_helper.current_auth_status().state, BrowserAuthState::AwaitingLogin);

        // Once the helper exits cleanly on its own, retrying Resume succeeds with Authenticated!
        std::fs::write(&helper_stop_file, b"done").unwrap();
        let wait_helper_gone = std::time::Instant::now() + Duration::from_secs(2);
        while cf_process::identity::of(helper_pid).is_some() && std::time::Instant::now() < wait_helper_gone {
            std::thread::sleep(Duration::from_millis(20));
        }
        let resume_after_helper = svc_helper.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(resume_after_helper, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated),
            "retrying Resume after lingering helper exits cleanly must succeed: {resume_after_helper:?}"
        );

        // Case A0c (`T-1963` High #2): abnormal non-zero root exit WITH a TERM-ignoring lingering
        // helper -> FIRST Resume retains the handle without force-killing, SECOND Resume refuses
        // `browser-handover-interrupted` BEFORE any destructive drain so the helper STILL lives,
        // and explicit `BrowserAuthStop` then tears it down cleanly!
        let abn_pid_file = tmp.path().join("manual-abn-helper.pid");
        let abn_script = tmp.path().join("manual-abnormal-term-ignoring-helper.sh");
        std::fs::write(
            &abn_script,
            format!(
                "#!/bin/sh\n/bin/sh -c 'trap \"\" TERM; while true; do sleep 1; done' </dev/null >/dev/null 2>&1 &\nprintf '%s' \"$!\" > '{pid}'\nexit 1\n",
                pid = abn_pid_file.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&abn_script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let browser_root_abn = tmp.path().join("browser-abn-helper");
        let engine_abn = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root_abn.clone()),
            node_override: Some(PathBuf::from("/bin/sh")),
            adapter_script_override: Some(dummy_adapter.clone()),
            executable_override: Some(abn_script),
            ..PlaywrightEngineConfig::default()
        });
        let svc_abn = BrowserService::with_engine(Arc::new(engine_abn))
            .with_env(env.clone())
            .with_browser_root(browser_root_abn.clone());
        let opened_abn = svc_abn.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &identity,
            &env,
            None,
        );
        assert!(
            matches!(opened_abn, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin)
        );
        let abn_helper_pid = wait_for_pid_file(&abn_pid_file, Duration::from_secs(2));

        // First Resume: abnormal root exit -> `browser-handover-interrupted`, helper STILL alive!
        let r1 = svc_abn.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(r1, HostResponse::Error { ref code, .. } if code == "browser-handover-interrupted"),
            "first Resume on abnormal root must report browser-handover-interrupted: {r1:?}"
        );
        assert!(cf_process::identity::of(abn_helper_pid).is_some(), "first Resume must NOT kill lingering helper");

        // Second Resume: MUST refuse BEFORE any destructive drain so the retained TERM-ignoring
        // helper is STILL NOT force-killed by Resume!
        let r2 = svc_abn.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(r2, HostResponse::Error { ref code, .. } if code == "browser-cleanup-pending" || code == "browser-handover-interrupted"),
            "second Resume must refuse without destructively draining retained helper: {r2:?}"
        );
        assert!(
            cf_process::identity::of(abn_helper_pid).is_some(),
            "second Resume MUST NOT destructively drain/SIGKILL retained helper!"
        );

        // Explicit Stop DOES terminate the retained helper cleanly with zero orphans.
        let stop_abn = svc_abn.handle_host_request(HostRequest::BrowserAuthStop, &identity, &env, None);
        assert!(
            matches!(stop_abn, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Stopped)
        );
        assert!(cf_process::identity::of(abn_helper_pid).is_none(), "explicit Stop must clean up retained helper");

        // Case A: Still running & ignoring graceful SIGTERM -> Resume returns `browser-still-open`,
        // NEVER SIGKILLs child, stays AwaitingLogin!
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

        let opened = svc_live.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &identity,
            &env,
            None,
        );
        assert!(
            matches!(opened, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
            "{opened:?}"
        );
        let child_pid = wait_for_pid_file(&pid_file, Duration::from_secs(2));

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

        let _ = svc_crash.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &identity,
            &env,
            None,
        );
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

        // Case C: Normal exit 0 with initialized Chromium profile metadata -> Resume succeeds and grants Authenticated!
        let clean_done = tmp.path().join("manual-exit-zero.done");
        let clean_script = tmp.path().join("manual-exit-zero.sh");
        std::fs::write(
            &clean_script,
            format!(
                "#!/bin/sh\ntrap 'exit 0' TERM\nfor a in \"$@\"; do\n  case \"$a\" in\n    --user-data-dir=*) d=\"${{a#--user-data-dir=}}\"; mkdir -p \"$d\"; printf '{{\"os_crypt\":{{\"encrypted_key\":\"mock\"}}}}\\n' > \"$d/Local State.tmp\"; mv \"$d/Local State.tmp\" \"$d/Local State\" ;;\n  esac\ndone\n: > '{}'\nexit 0\n",
                clean_done.display()
            ),
        )
        .unwrap();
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

        let _ = svc_clean.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &identity,
            &env,
            None,
        );
        let clean_deadline = Instant::now() + Duration::from_secs(5);
        while !clean_done.exists() && Instant::now() < clean_deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(clean_done.exists(), "clean manual browser must finish initializing profile");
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
        let b_open = client_b.request(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false }).await.unwrap();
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

        let a_hijack_open =
            client_a.request(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false }).await.unwrap();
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
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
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
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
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
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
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
        let reopen_drain_fail = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &linux_identity,
            &env,
            Some(owner_b),
        );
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
        let open_a2 = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &linux_identity,
            &env,
            Some(owner_a),
        );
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
  let focusedRef = null;
  const listeners = new Map();
  const controls = {{
    e1: {{
      nodeType: 1, isConnected: true, tagName: "BUTTON", id: "submit-btn",
      attrs: {{}}, innerText: "Submit", textContent: "Submit", childNodes: [],
      getAttribute(k) {{ return k === "id" ? this.id : (this.attrs[k] ?? null); }},
      hasAttribute(k) {{ return k === "id" || Object.prototype.hasOwnProperty.call(this.attrs, k); }},
      getBoundingClientRect() {{ return {{ left: 0, top: 0, right: 80, bottom: 30, width: 80, height: 30 }}; }},
      closest() {{ return null; }},
      ownerDocument: {{ baseURI: "http://127.0.0.1:3000/login", elementFromPoint() {{ return controls.e1; }} }},
    }},
    e2: {{
      nodeType: 1, isConnected: true, tagName: "INPUT", id: "email-input",
      attrs: {{ type: "email", "aria-label": "Email" }}, value: "", childNodes: [],
      getAttribute(k) {{ return k === "id" ? this.id : (this.attrs[k] ?? null); }},
      hasAttribute(k) {{ return k === "id" || Object.prototype.hasOwnProperty.call(this.attrs, k); }},
      getBoundingClientRect() {{ return {{ left: 0, top: 40, right: 200, bottom: 70, width: 200, height: 30 }}; }},
      closest() {{ return null; }},
      ownerDocument: {{ baseURI: "http://127.0.0.1:3000/login", elementFromPoint() {{ return controls.e2; }} }},
    }},
  }};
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
    async ariaSnapshotJSON(opts) {{
      record({{ op: "ariaSnapshotJSON", mode: opts?.mode }});
      return [
        {{ role: "button", name: "Submit", ref: "e1", active: focusedRef === "e1" }},
        {{ role: "textbox", name: "Email", ref: "e2", text: controls.e2.value, active: focusedRef === "e2" }},
      ];
    }},
    getByRef(pwRef) {{
      const el = controls[pwRef];
      const selector = pwRef === "e1" ? "#submit-btn" : pwRef === "e2" ? "#email-input" : pwRef;
      return {{
        async evaluate(fn, arg) {{ return fn(el, arg); }},
        async scrollIntoViewIfNeeded() {{}},
        async focus() {{ focusedRef = pwRef; record({{ op: "focus", pwRef, selector }}); }},
        async click(opts) {{ focusedRef = pwRef; record({{ op: "click", pwRef, selector, opts }}); }},
        async fill(value, opts) {{ el.value = value; focusedRef = pwRef; record({{ op: "fill", pwRef, selector, value, opts }}); }},
      }};
    }},
    keyboard: {{
      async down(key) {{ record({{ op: "keyDown", key }}); }},
      async up(key) {{ record({{ op: "keyUp", key }}); }},
      async press(key, opts) {{ record({{ op: "press", key, opts }}); }},
    }},
    async waitForSelector(selector, opts) {{
      record({{ op: "waitForSelector", selector, timeout: opts?.timeout }});
      return {{ async dispose() {{ record({{ op: "disposeWaitHandle", selector }}); }} }};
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
    async evaluate() {{ return "Stub sign-in page"; }},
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
          async addInitScript() {{}},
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
            skip_revision_check_for_tests: true,
            ..PlaywrightEngineConfig::default()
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
        assert!(fill_res.observation.contains("[el-3-2] input[email] \"Email\""), "{}", fill_res.observation);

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
        let opened = client.request(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false }).await.unwrap();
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
        let opened = client.request(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false }).await.unwrap();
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
        let reopen_login =
            client.request(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false }).await.unwrap();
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
        let opened = desktop.request(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false }).await.unwrap();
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
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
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
        let proj_call = proj.clone();
        let alive_call = Arc::clone(&run_alive);
        let handle = std::thread::spawn(move || {
            svc_call.handle_board_call_reserved(
                &worker_call,
                &proj_call,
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
            skip_revision_check_for_tests: true,
            ..PlaywrightEngineConfig::default()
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

    fn platform_cft_rel_parts() -> &'static [&'static str] {
        if cfg!(target_os = "macos") {
            &["chrome-mac-arm64", "Google Chrome for Testing.app", "Contents", "MacOS", "Google Chrome for Testing"]
        } else if cfg!(target_os = "linux") {
            &["chrome-linux64", "chrome"]
        } else {
            &["chrome-win64", "chrome.exe"]
        }
    }

    fn create_fake_cft_revision(browsers_dir: &Path, rev: &str) -> PathBuf {
        let mut path = browsers_dir.join(format!("chromium-{rev}"));
        for part in platform_cft_rel_parts() {
            path = path.join(part);
        }
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            "#!/bin/sh\ntrap 'exit 0' TERM\nfor a in \"$@\"; do\n  case \"$a\" in\n    --user-data-dir=*) d=\"${a#--user-data-dir=}\"; mkdir -p \"$d\"; printf '{\"os_crypt\":{\"encrypted_key\":\"mock\"}}\\n' > \"$d/Local State.tmp\"; mv \"$d/Local State.tmp\" \"$d/Local State\" ;;\n  esac\ndone\nexit 0\n",
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn controlled_persistent_safe_labels_distinguish_save_vs_delete_both_dom_orders_with_zero_secret_leak() {
        let Some(node_bin) = crate::found::program(&Env::from_process(), "node") else {
            eprintln!("node is not installed: controlledPersistent safe labels test skipped");
            return;
        };

        for reversed_order in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let browser_root = tmp.path().join("browser");
            let log_path = tmp.path().join("calls.jsonl");
            let manual_done = tmp.path().join("manual.done");
            let fake_manual = tmp.path().join("fake-manual-browser.sh");
            std::fs::write(
                &fake_manual,
                format!(
                    "#!/bin/sh\ntrap 'exit 0' TERM\nfor a in \"$@\"; do\n  case \"$a\" in\n    --user-data-dir=*) d=\"${{a#--user-data-dir=}}\"; mkdir -p \"$d\"; printf '{{\"os_crypt\":{{\"encrypted_key\":\"mock\"}}}}\\n' > \"$d/Local State.tmp\"; mv \"$d/Local State.tmp\" \"$d/Local State\" ;;\n  esac\ndone\n: > '{}'\nexit 0\n",
                    manual_done.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&fake_manual, std::fs::Permissions::from_mode(0o755)).unwrap();

            // Stub Playwright module that ACTUALLY executes browser-adapter.mjs's `page.evaluate`
            // callback against a realistic mock DOM (zero live Chromium launched!) in both normal
            // (`Save` before `Delete`) and reversed (`Delete` before `Save`) DOM order, alongside
            // filled text/password/OTP/API-token inputs and leaky button labels.
            let stub_playwright = tmp.path().join("stub-playwright-dom.mjs");
            std::fs::write(
                &stub_playwright,
                format!(
                    r##"import fs from "node:fs";
const LOG = {log_path};
const REVERSED = {reversed};
function record(entry) {{
  fs.appendFileSync(LOG, JSON.stringify(entry) + "\n");
}}
function mkTextNode(v) {{ return {{ nodeType: 3, nodeValue: v }}; }}
function mkEl(spec) {{
  const attrs = spec.attrs || {{}};
  const childNodes = spec.childNodes || (spec.innerText ? [mkTextNode(spec.innerText)] : []);
  const el = {{
    nodeType: 1,
    isConnected: true,
    tagName: spec.tag.toUpperCase(),
    id: spec.id || "",
    value: spec.value || "",
    innerText: spec.innerText || "",
    textContent: spec.textContent ?? spec.innerText ?? "",
    isContentEditable: Boolean(spec.isContentEditable),
    childNodes,
    labels: spec.labels || [],
    parentElement: null,
    previousElementSibling: null,
    ownerDocument: null,
    getAttribute(k) {{
      if (k === "id") return this.id || null;
      return Object.prototype.hasOwnProperty.call(attrs, k) ? attrs[k] : null;
    }},
    hasAttribute(k) {{
      if (k === "id") return Boolean(this.id);
      return Object.prototype.hasOwnProperty.call(attrs, k);
    }},
    getBoundingClientRect() {{ return {{ left: 0, top: 0, right: 100, bottom: 30, width: 100, height: 30 }}; }},
    closest() {{ return null; }},
  }};
  for (const ch of childNodes) {{
    if (ch && typeof ch === "object") {{
      ch.parentElement = el;
      ch.parentNode = el;
    }}
  }}
  return el;
}}
function buildMockDocument() {{
  const displayNameLabel = mkEl({{ tag: "label", attrs: {{ for: "display-name" }}, innerText: "Display Name" }});
  const saveBtn = mkEl({{ tag: "button", id: "save-btn", innerText: "  Save  " }});
  const deleteBtn = mkEl({{ tag: "button", id: "delete-btn", innerText: "Delete" }});
  const applySubmit = mkEl({{ tag: "input", id: "apply-submit", attrs: {{ type: "submit", value: "Apply" }} }});
  const settingsLink = mkEl({{ tag: "a", id: "settings-link", attrs: {{ href: "/settings" }}, innerText: "Settings" }});
  const continueRole = mkEl({{ tag: "div", id: "continue-role", attrs: {{ role: "button" }}, innerText: "Continue" }});
  const displayNameInput = mkEl({{
    tag: "input",
    id: "display-name",
    attrs: {{ type: "text", name: "display_name" }},
    value: "CANARY_TEXT_VAL_ALICE",
    labels: [displayNameLabel],
  }});
  const bioTextarea = mkEl({{
    tag: "textarea",
    id: "bio-field",
    attrs: {{ name: "bio", placeholder: "Bio" }},
    value: "CANARY_BIO_TEXT",
    innerText: "CANARY_BIO_TEXT",
  }});
  const passwordInput = mkEl({{
    tag: "input",
    id: "pwd-field",
    attrs: {{ type: "password", name: "password", placeholder: "Password" }},
    value: "CANARY_PASS_HUNTER2",
  }});
  const otpInput = mkEl({{
    tag: "input",
    id: "otp-field",
    attrs: {{ type: "text", name: "otp", placeholder: "6-digit code", autocomplete: "one-time-code" }},
    value: "847291",
  }});
  const apiTokenInput = mkEl({{
    tag: "input",
    id: "api-token-field",
    attrs: {{ type: "text", name: "api_token", "aria-label": "API Token" }},
    value: "sk-live-CANARYTOKEN999999999",
  }});
  const emailLeakBtn = mkEl({{ tag: "button", id: "email-btn", innerText: "Continue as bob@example.com" }});
  const jwtLeakBtn = mkEl({{
    tag: "button",
    id: "jwt-btn",
    innerText: "Copy Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdef123456",
  }});
  const otpLabelBtn = mkEl({{ tag: "button", id: "otp-label-btn", innerText: "Code 654321" }});
  const plainSpacedOtpBtn = mkEl({{ tag: "button", id: "plain-spaced-otp-btn", innerText: "123 456" }});
  const plainHyphenOtpBtn = mkEl({{ tag: "button", id: "plain-hyphen-otp-btn", innerText: "789-012" }});
  const sixDigitSpanOtpBtn = mkEl({{
    tag: "button",
    id: "six-span-otp-btn",
    childNodes: ["1", "2", "3", "4", "5", "6"].map((d) => mkEl({{ tag: "span", innerText: d }})),
  }});
  const pwdKvBtn = mkEl({{ tag: "button", id: "pwd-kv-btn", innerText: "pwd=CANARY_KV_PWD_SECRET" }});
  const plainTokenBtn = mkEl({{ tag: "button", id: "plain-token-btn", innerText: "ghp_1234567890abcdef1234567890" }});
  const contentEditableDraft = mkEl({{
    tag: "div",
    id: "ce-draft",
    isContentEditable: true,
    attrs: {{ contenteditable: "true", role: "textbox" }},
    innerText: "CANARY_CE_DRAFT_MESSAGE",
  }});
  const draftLabelledBtn = mkEl({{
    tag: "button",
    id: "draft-labelled-btn",
    attrs: {{ "aria-labelledby": "ce-draft" }},
  }});
  const queryUrlBtn = mkEl({{ tag: "button", id: "query-btn", innerText: "Open ?token=SECRET_QVAL" }});
  const ghpTokenBtn = mkEl({{ tag: "button", id: "ghp-btn", innerText: "Key ghp_1234567890abcdef1234567890" }});
  const hexSecretBtn = mkEl({{ tag: "button", id: "hex-btn", innerText: "Hash 0123456789abcdef0123456789abcdef" }});
  const revealKeyBtn = mkEl({{ tag: "button", id: "reveal-key-btn", innerText: "Reveal API Key" }});
  const spacedDashOtpBtn = mkEl({{ tag: "button", id: "spaced-dash-otp-btn", innerText: "123 - 456" }});
  const threeSpanDashOtpBtn = mkEl({{
    tag: "button",
    id: "three-span-dash-otp-btn",
    childNodes: [
      mkEl({{ tag: "span", innerText: "123" }}),
      mkEl({{ tag: "span", innerText: "-" }}),
      mkEl({{ tag: "span", innerText: "456" }}),
    ],
  }});
  const threeSpanSpacedDashOtpBtn = mkEl({{
    tag: "button",
    id: "three-span-spaced-dash-otp-btn",
    childNodes: [
      mkEl({{ tag: "span", innerText: "123" }}),
      mkTextNode(" "),
      mkEl({{ tag: "span", innerText: "-" }}),
      mkTextNode(" "),
      mkEl({{ tag: "span", innerText: "456" }}),
    ],
  }});
  const spacedQuadOtpBtn = mkEl({{ tag: "button", id: "spaced-quad-otp-btn", innerText: "1 2 - 3 4" }});
  const splitSkTokenBtn = mkEl({{
    tag: "button",
    id: "split-sk-token-btn",
    childNodes: [
      mkEl({{ tag: "span", innerText: "sk-" }}),
      mkEl({{ tag: "span", innerText: "live-99887766aabbccddeeff1122" }}),
    ],
  }});
  const spacedSkTokenBtn = mkEl({{
    tag: "button",
    id: "spaced-sk-token-btn",
    childNodes: [
      mkEl({{ tag: "span", innerText: "sk-" }}),
      mkTextNode(" "),
      mkEl({{ tag: "span", innerText: "live-11223344556677889900aabb" }}),
    ],
  }});
  const copyGroupedGhpBtn = mkEl({{
    tag: "button",
    id: "copy-grouped-ghp-btn",
    childNodes: [
      mkEl({{ tag: "span", innerText: "Copy " }}),
      mkEl({{ tag: "span", innerText: "ghp_ABCD " }}),
      mkEl({{ tag: "span", innerText: "EFGH " }}),
      mkEl({{ tag: "span", innerText: "IJKL " }}),
      mkEl({{ tag: "span", innerText: "MNOP " }}),
      mkEl({{ tag: "span", innerText: "QRST " }}),
      mkEl({{ tag: "span", innerText: "UVWX " }}),
      mkEl({{ tag: "span", innerText: "YZab " }}),
      mkEl({{ tag: "span", innerText: "cdef " }}),
      mkEl({{ tag: "span", innerText: "ghij" }}),
    ],
  }});
  const multiRoleTextboxSpan = mkEl({{
    tag: "span",
    id: "multi-role-textbox-span",
    innerText: "CANARY_MULTI_ROLE_DRAFT",
  }});
  const _multiRoleTextboxHost = mkEl({{
    tag: "div",
    id: "multi-role-textbox-host",
    attrs: {{ role: "textbox searchbox" }},
    childNodes: [multiRoleTextboxSpan],
  }});
  const multiRoleLabelledBtn = mkEl({{
    tag: "button",
    id: "multi-role-labelled-btn",
    attrs: {{ "aria-labelledby": "multi-role-textbox-span" }},
  }});
  const nestedTextboxSpan = mkEl({{
    tag: "span",
    id: "nested-textbox-span",
    innerText: "CANARY_NESTED_TEXTBOX_DRAFT",
  }});
  const _roleTextboxHost = mkEl({{
    tag: "div",
    id: "role-textbox-host",
    attrs: {{ role: "textbox" }},
    childNodes: [nestedTextboxSpan],
  }});
  const nestedTextboxLabelledBtn = mkEl({{
    tag: "button",
    id: "nested-textbox-labelled-btn",
    attrs: {{ "aria-labelledby": "nested-textbox-span" }},
  }});
  const nestedCeSpan = mkEl({{
    tag: "span",
    id: "nested-ce-span",
    innerText: "CANARY_NESTED_CE_DRAFT",
  }});
  const _ceDivHost = mkEl({{
    tag: "div",
    id: "ce-div-host",
    attrs: {{ contenteditable: "true" }},
    childNodes: [nestedCeSpan],
  }});
  const nestedCeLabelledBtn = mkEl({{
    tag: "button",
    id: "nested-ce-labelled-btn",
    attrs: {{ "aria-labelledby": "nested-ce-span" }},
  }});
  const updateProfileBtn = mkEl({{
    tag: "button",
    id: "update-profile-btn",
    innerText: "Update profile settings",
  }});
  const skipTutorialBtn = mkEl({{
    tag: "button",
    id: "skip-tutorial-btn",
    innerText: "Skip tutorial",
  }});

  const actionPair = REVERSED ? [deleteBtn, saveBtn] : [saveBtn, deleteBtn];
  const allNodes = [
    ...actionPair,
    applySubmit,
    settingsLink,
    continueRole,
    displayNameInput,
    bioTextarea,
    passwordInput,
    otpInput,
    apiTokenInput,
    emailLeakBtn,
    jwtLeakBtn,
    otpLabelBtn,
    plainSpacedOtpBtn,
    plainHyphenOtpBtn,
    sixDigitSpanOtpBtn,
    pwdKvBtn,
    plainTokenBtn,
    draftLabelledBtn,
    queryUrlBtn,
    ghpTokenBtn,
    hexSecretBtn,
    revealKeyBtn,
    spacedDashOtpBtn,
    threeSpanDashOtpBtn,
    threeSpanSpacedDashOtpBtn,
    spacedQuadOtpBtn,
    splitSkTokenBtn,
    spacedSkTokenBtn,
    copyGroupedGhpBtn,
    multiRoleLabelledBtn,
    nestedTextboxLabelledBtn,
    nestedCeLabelledBtn,
    updateProfileBtn,
    skipTutorialBtn,
  ];
  const doc = {{
    title: "Account Settings",
    baseURI: "https://app.example.test/account",
    body: {{ innerText: "CANARY_BODY_PRIVATE_BALANCE_99999" }},
    allNodes,
    querySelectorAll() {{ return allNodes; }},
    querySelector(sel) {{
      if (sel === 'label[for="display-name"]') return displayNameLabel;
      return null;
    }},
    getElementById(id) {{
      if (id === "ce-draft") return contentEditableDraft;
      if (id === "nested-textbox-span") return nestedTextboxSpan;
      if (id === "nested-ce-span") return nestedCeSpan;
      if (id === "multi-role-textbox-span") return multiRoleTextboxSpan;
      return null;
    }},
    elementFromPoint() {{ return currentHitTarget; }},
  }};
  let currentHitTarget = null;
  for (const node of allNodes) {{
    node.ownerDocument = doc;
  }}
  doc.setHitTarget = (n) => {{ currentHitTarget = n; }};
  return doc;
}}
function ariaRoleForMock(el) {{
  const explicit = el.getAttribute("role");
  if (explicit) return explicit.split(/\s+/)[0];
  const t = el.tagName.toLowerCase();
  if (t === "a") return "link";
  if (t === "textarea") return "textbox";
  if (t === "input") {{
    const ty = (el.getAttribute("type") || "text").toLowerCase();
    return (ty === "submit" || ty === "button" || ty === "reset") ? "button" : "textbox";
  }}
  return "button";
}}
function makePage() {{
  let currentUrl = "about:blank";
  let closed = false;
  const listeners = new Map();
  const doc = buildMockDocument();
  const refMap = new Map();
  doc.allNodes.forEach((el, idx) => {{
    refMap.set(`e${{idx + 1}}`, el);
  }});
  return {{
    on(evt, fn) {{
      const list = listeners.get(evt) || [];
      list.push(fn);
      listeners.set(evt, list);
    }},
    isClosed() {{ return closed; }},
    url() {{ return currentUrl; }},
    async title() {{ return "Account Settings"; }},
    async goto(url) {{ currentUrl = url; record({{ op: "goto", url }}); }},
    async close() {{
      closed = true;
      for (const fn of listeners.get("close") || []) fn();
    }},
    async ariaSnapshotJSON() {{
      return doc.allNodes.map((el, idx) => ({{
        role: ariaRoleForMock(el),
        name: el.getAttribute("aria-label") || el.innerText || el.getAttribute("value") || "",
        ref: `e${{idx + 1}}`,
        text: el.value || "",
        url: el.getAttribute("href") || "",
      }}));
    }},
    getByRef(pwRef) {{
      const el = refMap.get(pwRef);
      return {{
        async evaluate(fn, arg) {{
          const prevDoc = globalThis.document;
          const prevCss = globalThis.CSS;
          globalThis.document = doc;
          globalThis.CSS = {{ escape: (s) => String(s) }};
          doc.setHitTarget(el);
          try {{
            return fn(el, arg);
          }} finally {{
            globalThis.document = prevDoc;
            globalThis.CSS = prevCss;
          }}
        }},
        async scrollIntoViewIfNeeded() {{}},
        async click() {{ record({{ op: "click", pwRef, selector: `#${{el.id}}` }}); }},
      }};
    }},
    async evaluate(fn, arg) {{
      const prevDoc = globalThis.document;
      const prevCss = globalThis.CSS;
      globalThis.document = doc;
      globalThis.CSS = {{ escape: (s) => String(s) }};
      try {{
        return fn(arg);
      }} finally {{
        globalThis.document = prevDoc;
        globalThis.CSS = prevCss;
      }}
    }},
  }};
}}
export const chromium = {{
  async launchPersistentContext(userDataDir, opts) {{
    record({{ op: "launchPersistentContext", userDataDir, opts }});
    const pages = [];
    return {{
      async addInitScript() {{}},
      pages() {{ return pages.filter((p) => !p.isClosed()); }},
      async newPage() {{
        const p = makePage();
        pages.push(p);
        return p;
      }},
      async close() {{ record({{ op: "closeContext" }}); }},
    }};
  }},
}};
export default {{ chromium }};
"##,
                    log_path = serde_json::to_string(&log_path.to_string_lossy().into_owned()).unwrap(),
                    reversed = if reversed_order { "true" } else { "false" },
                ),
            )
            .unwrap();

            let env = Env::from_pairs([
                ("HOME", tmp.path().to_string_lossy().as_ref()),
                ("PATH", "/usr/bin:/bin"),
                ("TERM_PROGRAM", "iTerm.app"),
            ]);
            let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
                env_override: Some(env.clone()),
                browser_root_override: Some(browser_root.clone()),
                node_override: Some(node_bin.clone()),
                executable_override: Some(fake_manual),
                playwright_module_override: Some(stub_playwright),
                disable_vendor_discovery: true,
                skip_revision_check_for_tests: true,
                ..PlaywrightEngineConfig::default()
            });
            let svc =
                BrowserService::with_engine(Arc::new(engine)).with_env(env.clone()).with_browser_root(browser_root);
            let identity = test_identity("macos");
            let proj = test_project(1, "safe-labels");
            let worker = test_worker(10, 1, "w1", Some(1));

            // 1. Open manual sign-in (`AwaitingLogin`) -> agent Authenticated call MUST be suspended.
            let opened = svc.handle_host_request(
                HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
                &identity,
                &env,
                None,
            );
            assert!(
                matches!(opened, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
                "{opened:?}"
            );
            let suspended = svc.handle_board_call(
                &worker,
                &proj,
                BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
            );
            assert!(suspended.is_err(), "Authenticated automation must stay suspended during AwaitingLogin");

            // 2. Wait for fake manual browser to finish initializing Local State before Resume grants Authenticated.
            let done_deadline = Instant::now() + Duration::from_secs(5);
            while !manual_done.exists() && Instant::now() < done_deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(manual_done.exists(), "fake manual browser must finish initializing profile");
            let resumed = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
            assert!(
                matches!(resumed, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated),
                "{resumed:?}"
            );

            // 3. Agent opens account page and inspects safe control labels.
            let BoardReply::BrowserAction { result: open_res } = svc
                .handle_board_call(
                    &worker,
                    &proj,
                    BoardCall::BrowserRun {
                        target: BrowserTarget::Authenticated,
                        action: BrowserAction::Open {
                            url: "https://app.example.test/account".to_owned(),
                            viewport: None,
                            color_scheme: None,
                        },
                    },
                )
                .unwrap()
            else {
                panic!("expected BrowserAction");
            };
            assert!(open_res.ok, "{open_res:?}");
            let obs = &open_res.observation;

            // Safe labels present on non-sensitive interactive controls & structural form fields:
            assert!(obs.contains("button \"Save\""), "reversed={reversed_order}: {obs}");
            assert!(obs.contains("button \"Delete\""), "reversed={reversed_order}: {obs}");
            assert!(obs.contains("input[submit] \"Apply\""), "reversed={reversed_order}: {obs}");
            assert!(obs.contains("a \"Settings\""), "reversed={reversed_order}: {obs}");
            assert!(obs.contains("div role=button \"Continue\""), "reversed={reversed_order}: {obs}");
            assert!(obs.contains("input[text] \"Display Name\""), "reversed={reversed_order}: {obs}");
            assert!(obs.contains("textarea \"Bio\""), "reversed={reversed_order}: {obs}");
            assert!(obs.contains("button \"Update profile settings\""), "reversed={reversed_order}: {obs}");
            assert!(obs.contains("button \"Skip tutorial\""), "reversed={reversed_order}: {obs}");

            // Sensitive controls stay `[sensitive-redacted]` with empty label, INCLUDING plain OTP/token/KV labels,
            // spaced-dash OTPs, 3-span OTPs, and split `sk-` tokens across spans:
            assert!(obs.contains("input[password] [sensitive-redacted]"), "{obs}");
            assert!(obs.contains("input[text] [sensitive-redacted]"), "{obs}");
            assert!(obs.contains("button [sensitive-redacted]"), "{obs}");
            assert!(!obs.contains("Reveal API Key"), "sensitive-looking button label must be redacted: {obs}");
            // Indexes in allNodes (1-based):
            // 14=plainSpacedOtpBtn, 15=plainHyphenOtpBtn, 16=sixDigitSpanOtpBtn, 17=pwdKvBtn, 18=plainTokenBtn,
            // 24=spacedDashOtpBtn, 25=threeSpanDashOtpBtn, 26=threeSpanSpacedDashOtpBtn, 27=spacedQuadOtpBtn,
            // 28=splitSkTokenBtn, 29=spacedSkTokenBtn, 30=copyGroupedGhpBtn.
            for idx in [14, 15, 16, 17, 18, 24, 25, 26, 27, 28, 29, 30] {
                let prefix = format!("[el-1-{idx}] button [sensitive-redacted]");
                assert!(obs.contains(&prefix), "expected {prefix:?} in observation:\n{obs}");
            }

            // Hard privacy invariants: ZERO leakage of form values, passwords, OTPs, grouped/span OTPs,
            // split `sk-`/`ghp_` tokens (neutral canaries without `SECRET`), multi-role/nested textbox
            // drafts, tokens, emails, query URLs, or body text!
            for forbidden in [
                "CANARY_TEXT_VAL_ALICE",
                "CANARY_PASS_HUNTER2",
                "847291",
                "sk-live-CANARYTOKEN999999999",
                "CANARY_BIO_TEXT",
                "bob@example.com",
                "eyJhbGci",
                "654321",
                "123 456",
                "789-012",
                "1 2 3 4 5 6",
                "123 - 456",
                "123-456",
                "1 2 - 3 4",
                "99887766aabbccddeeff1122",
                "11223344556677889900aabb",
                "ghp_ABCD",
                "MNOP",
                "CANARY_MULTI_ROLE_DRAFT",
                "CANARY_KV_PWD_SECRET",
                "CANARY_CE_DRAFT_MESSAGE",
                "CANARY_NESTED_TEXTBOX_DRAFT",
                "CANARY_NESTED_CE_DRAFT",
                "SECRET_QVAL",
                "ghp_1234567890",
                "0123456789abcdef",
                "CANARY_BODY_PRIVATE_BALANCE",
            ] {
                assert!(
                    !obs.contains(forbidden),
                    "reversed={reversed_order}: forbidden canary {forbidden:?} leaked into observation:\n{obs}"
                );
            }

            // 4. Agent locates the ref for `button "Save"` strictly from the label (NOT index!)
            //    and clicks it; verify `#save-btn` was clicked and NEVER `#delete-btn`!
            let save_ref = obs
                .lines()
                .find(|line| line.contains("button \"Save\""))
                .and_then(|line| line.strip_prefix('['))
                .and_then(|rest| rest.split(']').next())
                .expect("observation must include ref for button \"Save\"")
                .to_owned();
            if reversed_order {
                assert!(
                    save_ref.ends_with("-2"),
                    "in reversed DOM order Save must be second element (ref={save_ref}):\n{obs}"
                );
            } else {
                assert!(
                    save_ref.ends_with("-1"),
                    "in normal DOM order Save must be first element (ref={save_ref}):\n{obs}"
                );
            }

            let BoardReply::BrowserAction { result: click_res } = svc
                .handle_board_call(
                    &worker,
                    &proj,
                    BoardCall::BrowserRun {
                        target: BrowserTarget::Authenticated,
                        action: BrowserAction::Click { element_ref: save_ref },
                    },
                )
                .unwrap()
            else {
                panic!("expected BrowserAction");
            };
            assert!(click_res.ok, "{click_res:?}");

            let _ = svc.stop_all_sessions();

            let calls: Vec<serde_json::Value> = std::fs::read_to_string(&log_path)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            let clicks: Vec<&str> =
                calls.iter().filter(|c| c["op"] == "click").filter_map(|c| c["selector"].as_str()).collect();
            assert_eq!(
                clicks,
                vec!["#save-btn"],
                "reversed={reversed_order}: agent must click #save-btn and never #delete-btn: {calls:?}"
            );
        }
    }

    #[test]
    fn host_press_validation_enforces_strict_modifier_only_chords_and_element_ref() {
        for ok_key in [
            "Enter",
            " ",
            "+",
            "Space",
            "NumpadEnter",
            "Escape",
            "Shift+Enter",
            "Shift+ ",
            "Control++",
            "Control+Shift+Enter",
            "ControlOrMeta+Enter",
            "shift+enter",
        ] {
            assert!(
                validate_press_action(ok_key, None).is_ok(),
                "expected valid press key {ok_key:?} to pass host validation"
            );
            assert!(
                validate_press_action(ok_key, Some("el-1-2")).is_ok(),
                "expected valid press key {ok_key:?} with element_ref to pass host validation"
            );
        }

        for bad_key in [
            "",
            "  ",
            "Enter+Tab",
            "Space+Escape",
            "Shift+Enter+Tab",
            "Shift+",
            "+Enter",
            "++",
            "Shift+Shift",
            "Shift+Shift+Enter",
            "Control+control",
            "Control+control+a",
            "Shift + Enter",
            "Enter ",
            "Enter\n",
            &"a".repeat(65),
        ] {
            let err = validate_press_action(bad_key, None)
                .expect_err(&format!("expected invalid press key {bad_key:?} to be rejected"));
            assert!(
                !err.contains("Enter+Tab") && !err.contains("Space+Escape"),
                "host press error must not echo raw rejected payload: {err}"
            );
        }

        for bad_ref in ["", " ", "el 1", "el\n1", &"x".repeat(129)] {
            assert!(
                validate_press_action("Enter", Some(bad_ref)).is_err(),
                "expected invalid element_ref {bad_ref:?} to be rejected"
            );
        }
    }

    #[test]
    fn embedded_adapter_public_aria_refs_enclosing_records_fill_semantics_and_focus_guards_both_modes() {
        let Some(node_bin) = crate::found::program(&Env::from_process(), "node") else {
            eprintln!("node is not installed: embedded adapter P0 safety test skipped");
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let fake_chromium = tmp.path().join("fake-chromium");
        std::fs::write(&fake_chromium, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&fake_chromium, std::fs::Permissions::from_mode(0o755)).unwrap();

        for launch_mode in [BrowserLaunchMode::Disposable, BrowserLaunchMode::ControlledPersistent] {
            let mode_name = match launch_mode {
                BrowserLaunchMode::Disposable => "disposable",
                BrowserLaunchMode::ControlledPersistent => "controlled",
                BrowserLaunchMode::ManualOnly => unreachable!(),
            };
            let log_path = tmp.path().join(format!("p0-calls-{mode_name}.jsonl"));
            let mutate_flag = tmp.path().join(format!("p0-mutate-{mode_name}.flag"));
            let stub_playwright = tmp.path().join(format!("p0-stub-{mode_name}.mjs"));

            // Stateful fake Playwright implementing ONLY public 1.66.0 APIs (`ariaSnapshotJSON`,
            // `getByRef`, `context.addInitScript`, `keyboard.down/up/press`), switching test
            // scenarios by URL pathname and reading an out-of-band flag file for live mutations
            // without advancing observation generations.
            std::fs::write(
                &stub_playwright,
                format!(
                    r##"import fs from "node:fs";
const LOG = {log_path};
const MUTATE_FLAG = {mutate_flag};
function isMutated() {{
  return fs.existsSync(MUTATE_FLAG);
}}
function record(entry) {{
  fs.appendFileSync(LOG, JSON.stringify(entry) + "\n");
}}

function makeEl(spec, doc) {{
  const attrs = {{ ...(spec.attrs || {{}}) }};
  const el = {{
    nodeType: 1,
    isConnected: true,
    tagName: (spec.tag || "button").toUpperCase(),
    id: spec.id || "",
    value: spec.value || "",
    innerText: spec.innerText || "",
    textContent: spec.textContent ?? spec.innerText ?? "",
    disabled: Boolean(spec.disabled),
    readOnly: Boolean(spec.readOnly),
    inert: Boolean(spec.inert),
    isContentEditable: Boolean(spec.isContentEditable),
    childNodes: [],
    labels: [],
    form: spec.form || null,
    parentElement: null,
    ownerDocument: doc,
    attrs,
    getAttribute(k) {{
      if (k === "id") return this.id || null;
      return Object.prototype.hasOwnProperty.call(this.attrs, k) ? this.attrs[k] : null;
    }},
    hasAttribute(k) {{
      if (k === "id") return Boolean(this.id);
      return Object.prototype.hasOwnProperty.call(this.attrs, k);
    }},
    getBoundingClientRect() {{ return {{ left: 0, top: 0, right: 100, bottom: 30, width: 100, height: 30 }}; }},
    closest(sel) {{ return sel === "form" ? this.form : null; }},
  }};
  return el;
}}

function makePage() {{
  let currentUrl = "about:blank";
  let closed = false;
  let focusedRef = null;
  let lastTargetRef = null;
  let lastMouse = {{ x: 0, y: 0 }};
  let scenario = "none";
  let hitEl = null;
  let closedShadowFn = null;
  const listeners = new Map();
  const doc = {{
    baseURI: "http://127.0.0.1:4100/",
    elementFromPoint() {{ return hitEl; }},
    getElementById() {{ return null; }},
    querySelector() {{ return null; }},
  }};
  let state = {{ tree: [], els: new Map() }};

  function setupScenario(url) {{
    currentUrl = url;
    doc.baseURI = url;
    focusedRef = null;
    const p = new URL(url).pathname;
    scenario = p;
    const els = new Map();

    if (p === "/reorder") {{
      const save = makeEl({{ tag: "button", id: "save", innerText: "Save" }}, doc);
      const del = makeEl({{ tag: "button", id: "del", innerText: "Delete" }}, doc);
      els.set("e1", save);
      els.set("e2", del);
      state = {{
        els,
        getTree: () => {{
          const s = {{ role: "button", name: "Save", ref: "e1", active: focusedRef === "e1" }};
          const d = {{ role: "button", name: "Delete", ref: "e2", active: focusedRef === "e2" }};
          return isMutated() ? [d, s] : [s, d];
        }},
      }};
    }} else if (p === "/record") {{
      const save = makeEl({{ tag: "button", id: "save", innerText: "Save" }}, doc);
      els.set("e1", save);
      state = {{
        els,
        getTree: () => [{{
          role: "generic",
          children: [{{ role: "paragraph", text: isMutated() ? "Two" : "One" }}, {{ role: "button", name: "Save", ref: "e1", active: focusedRef === "e1" }}],
        }}],
      }};
    }} else if (p === "/identities") {{
      const frm = {{
        nodeType: 1, tagName: "FORM", id: "frm",
        getAttribute(k) {{
          if (k === "action") return isMutated() ? "/submit?id=Joe" : "/submit?id=Jane";
          if (k === "method") return "post";
          return null;
        }},
        hasAttribute(k) {{ return k === "action" || k === "method"; }},
        elements: [],
      }};
      const lnk = makeEl({{ tag: "a", id: "lnk", innerText: "Remove", attrs: {{ href: "/remove?id=Jane" }} }}, doc);
      const sub = makeEl({{ tag: "button", id: "sub", innerText: "Apply", form: frm, attrs: {{ type: "submit" }} }}, doc);
      frm.elements.push(sub);
      const rowDel = makeEl({{ tag: "button", id: "row-del", innerText: "Delete" }}, doc);
      const ico = makeEl({{ tag: "button", id: "ico", attrs: {{ "aria-label": "Action" }} }}, doc);
      const cardsFrm = {{
        nodeType: 1, tagName: "FORM", id: "cards-frm",
        getAttribute(k) {{
          if (k === "action") return "/cards";
          if (k === "method") return "post";
          return null;
        }},
        hasAttribute(k) {{ return k === "action" || k === "method"; }},
        elements: [],
      }};
      const cardDel = makeEl({{ tag: "button", id: "card-del", innerText: "Drop", form: cardsFrm, attrs: {{ type: "button" }} }}, doc);
      els.set("e1", lnk);
      els.set("e2", sub);
      els.set("e3", rowDel);
      els.set("e4", ico);
      els.set("e5", cardDel);
      state = {{
        els,
        getTree: () => {{
          const m = isMutated();
          return [
            {{ role: "link", name: "Remove", ref: "e1", url: m ? "/remove?id=Joe" : "/remove?id=Jane" }},
            {{ role: "button", name: "Apply", ref: "e2" }},
            {{
              role: "row", ref: "r1",
              children: [
                {{ role: "cell", children: [{{ role: "link", name: m ? "Joe" : "Jane", url: m ? "/u/joe" : "/u/jane" }}] }},
                {{ role: "cell", children: [{{ role: "button", name: "Delete", ref: "e3" }}] }},
              ],
            }},
            {{ role: "button", name: "Action", ref: "e4", children: [{{ role: "img", name: m ? "Delete Icon" : "Save Icon" }}] }},
            {{
              role: "form",
              children: m
                ? [
                    {{ role: "generic", children: ["Alice"] }},
                    {{ role: "generic", children: ["Bob", {{ role: "button", name: "Drop", ref: "e5" }}] }},
                  ]
                : [
                    {{ role: "generic", children: ["Alice", {{ role: "button", name: "Drop", ref: "e5" }}] }},
                    {{ role: "generic", children: ["Bob"] }},
                  ],
            }},
          ];
        }},
      }};
    }} else if (p === "/fill") {{
      const stealA = makeEl({{ tag: "input", id: "steal-a", attrs: {{ type: "text", "aria-label": "First" }} }}, doc);
      const stealB = makeEl({{ tag: "input", id: "steal-b", value: "keep", attrs: {{ type: "text", "aria-label": "Second" }} }}, doc);
      const qty = makeEl({{ tag: "input", id: "qty", value: "42", attrs: {{ type: "number", "aria-label": "Quantity" }} }}, doc);
      const pfx = makeEl({{ tag: "input", id: "pfx", value: "", attrs: {{ type: "text", maxlength: "3", "aria-label": "Prefix" }} }}, doc);
      const dt = makeEl({{ tag: "input", id: "dt", value: "2026-01-15", attrs: {{ type: "date", "aria-label": "DueDate" }} }}, doc);
      els.set("e1", stealA);
      els.set("e2", stealB);
      els.set("e3", qty);
      els.set("e4", pfx);
      els.set("e5", dt);
      state = {{
        els,
        onFocus(pwRef) {{
          focusedRef = pwRef === "e1" ? "e2" : pwRef;
        }},
        getTree: () => [
          {{ role: "textbox", name: "First", ref: "e1", text: stealA.value, active: focusedRef === "e1" }},
          {{ role: "textbox", name: "Second", ref: "e2", text: stealB.value, active: focusedRef === "e2" }},
          {{ role: "spinbutton", name: "Quantity", ref: "e3", text: qty.value, active: focusedRef === "e3" }},
          {{ role: "textbox", name: "Prefix", ref: "e4", text: pfx.value, active: focusedRef === "e4" }},
          {{ role: "textbox", name: "DueDate", ref: "e5", text: dt.value, active: focusedRef === "e5" }},
        ],
      }};
    }} else if (p === "/focus-guards") {{
      const frm = {{
        nodeType: 1, tagName: "FORM", id: "f1",
        attrs: {{ action: "/submit", method: "post" }},
        getAttribute(k) {{ return this.attrs[k] ?? null; }},
        hasAttribute(k) {{ return Object.prototype.hasOwnProperty.call(this.attrs, k); }},
        elements: [],
      }};
      const q = makeEl({{ tag: "input", id: "q", form: frm, attrs: {{ type: "text", "aria-label": "Query" }} }}, doc);
      const sub = makeEl({{ tag: "button", id: "sub", innerText: "Apply", form: frm, attrs: {{ type: "submit", formaction: "/submit?op=save" }} }}, doc);
      const origSubGetAttr = sub.getAttribute.bind(sub);
      sub.getAttribute = (k) => (k === "formaction" ? (isMutated() ? "/submit?op=delete" : "/submit?op=save") : origSubGetAttr(k));
      Object.defineProperty(sub, "innerText", {{ get() {{ return isMutated() ? "Destroy" : "Apply"; }} }});
      Object.defineProperty(sub, "textContent", {{ get() {{ return isMutated() ? "Destroy" : "Apply"; }} }});
      frm.elements.push(q, sub);
      const toggle = makeEl({{ tag: "button", id: "toggle", innerText: "Save" }}, doc);
      const del = makeEl({{ tag: "button", id: "del", innerText: "Delete" }}, doc);
      const shadowHost = makeEl({{ tag: "div", id: "shadow-host", attrs: {{ role: "button", "aria-label": "Widget" }} }}, doc);
      shadowHost.__cf4ClosedShadow = true;
      els.set("e1", q);
      els.set("e2", sub);
      els.set("e3", toggle);
      els.set("e4", del);
      els.set("e5", shadowHost);
      state = {{
        els,
        onClick(pwRef) {{
          focusedRef = pwRef;
          if (pwRef === "e3") {{
            toggle.innerText = "Erase";
            toggle.textContent = "Erase";
          }}
        }},
        onKeyDown(key) {{
          if (key === "Shift" && focusedRef === "e2") {{
            focusedRef = "e4";
          }}
        }},
        getTree: () => [
          {{ role: "textbox", name: "Query", ref: "e1", text: q.value, active: focusedRef === "e1" }},
          {{ role: "button", name: sub.innerText, ref: "e2", active: focusedRef === "e2" }},
          {{ role: "button", name: toggle.innerText, ref: "e3", active: focusedRef === "e3" }},
          {{ role: "button", name: "Delete", ref: "e4", active: focusedRef === "e4" }},
          {{ role: "button", name: "Widget", ref: "e5", active: focusedRef === "e5" }},
        ],
      }};
    }} else if (p === "/scaled-iframe") {{
      // Exact m-5833 geometry: 360x160 borderless iframe at left:20, top:0 scaled by 0.75
      // (rendered width 270, height 120), Save centered at local (200, 60) -> top-level (170, 45).
      let overlayVisible = false;
      const delOverlay = {{ nodeType: 1, tagName: "BUTTON", id: "parent-del" }};
      const parentWin = {{ innerWidth: 1280, innerHeight: 800 }};
      parentWin.parent = parentWin;
      const frameEl = {{
        nodeType: 1,
        tagName: "IFRAME",
        offsetWidth: 360,
        offsetHeight: 160,
        parentElement: null,
        getBoundingClientRect() {{ return {{ left: 20, top: 0, right: 290, bottom: 120, width: 270, height: 120 }}; }},
      }};
      parentWin.getComputedStyle = (node) =>
        node === frameEl
          ? {{ transform: "matrix(0.75, 0, 0, 0.75, 0, 0)", zoom: "1", borderLeftWidth: "0px", borderRightWidth: "0px", borderTopWidth: "0px", borderBottomWidth: "0px", paddingLeft: "0px", paddingRight: "0px", paddingTop: "0px", paddingBottom: "0px" }}
          : {{ transform: "none", zoom: "1" }};
      const parentDoc = {{
        defaultView: parentWin,
        elementFromPoint(x, y) {{
          // Delete covers the visible scaled Save around (170, 45), NOT the unscaled (220, 60)!
          if (overlayVisible && x >= 134 && x <= 206 && y >= 27 && y <= 63) return delOverlay;
          return frameEl;
        }},
      }};
      frameEl.ownerDocument = parentDoc;
      const childWin = {{ innerWidth: 360, innerHeight: 160, parent: parentWin, frameElement: frameEl }};
      const childDoc = {{
        baseURI: "http://127.0.0.1:4100/scaled-iframe",
        defaultView: childWin,
        elementFromPoint() {{ return saveInFrame; }},
        getElementById() {{ return null; }},
        querySelector() {{ return null; }},
      }};
      const saveInFrame = makeEl({{ tag: "button", id: "frame-save", innerText: "Save" }}, childDoc);
      saveInFrame.getBoundingClientRect = () => ({{ left: 160, top: 40, right: 240, bottom: 80, width: 80, height: 40 }});
      els.set("f1e1", saveInFrame);
      state = {{
        els,
        boundingBox: () => ({{ x: 140, y: 30, width: 60, height: 30 }}),
        onMouseMove(x, y) {{
          if (isMutated() && Math.abs(x - 170) <= 2 && Math.abs(y - 45) <= 2) overlayVisible = true;
        }},
        getTree: () => [{{ role: "button", name: "Save", ref: "f1e1", active: focusedRef === "f1e1" }}],
      }};
    }} else if (p === "/scaled-multiline-iframe") {{
      // Exact m-5843 geometry: borderless 360x160 iframe at (20, 80) scaled by 0.75 (270x120),
      // containing a 3-line inline <a> at (100, 20), 172x36 per line. Line 1 center (186, 38) maps
      // to top-level (159.5, 108.5); bounding-box center (line 2: 186, 74) maps to (159.5, 135.5).
      // On mouseMove over line 1, parent Delete (72x20) covers ONLY line 1, leaving line 2 clear!
      let overlayVisible = false;
      const delOverlay = {{ nodeType: 1, tagName: "BUTTON", id: "parent-del" }};
      const parentWin = {{ innerWidth: 1280, innerHeight: 800 }};
      parentWin.parent = parentWin;
      const frameEl = {{
        nodeType: 1,
        tagName: "IFRAME",
        offsetWidth: 360,
        offsetHeight: 160,
        parentElement: null,
        getBoundingClientRect() {{ return {{ left: 20, top: 80, right: 290, bottom: 200, width: 270, height: 120 }}; }},
      }};
      parentWin.getComputedStyle = (node) =>
        node === frameEl
          ? {{ transform: "matrix(0.75, 0, 0, 0.75, 0, 0)", zoom: "1", rotate: "none", scale: "none", borderLeftWidth: "0px", borderRightWidth: "0px", borderTopWidth: "0px", borderBottomWidth: "0px", paddingLeft: "0px", paddingRight: "0px", paddingTop: "0px", paddingBottom: "0px" }}
          : {{ transform: "none", zoom: "1", rotate: "none", scale: "none" }};
      const parentDoc = {{
        defaultView: parentWin,
        elementFromPoint(x, y) {{
          // Covers line 1 centered at (159.5, 108.5), NOT line 2 bounding-box center (159.5, 135.5)!
          if (overlayVisible && x >= 123.5 && x <= 195.5 && y >= 98.5 && y <= 118.5) return delOverlay;
          return frameEl;
        }},
      }};
      frameEl.ownerDocument = parentDoc;
      const childWin = {{ innerWidth: 360, innerHeight: 160, parent: parentWin, frameElement: frameEl }};
      const childDoc = {{
        baseURI: "http://127.0.0.1:4100/scaled-multiline-iframe",
        defaultView: childWin,
        elementFromPoint() {{ return linkInFrame; }},
        getElementById() {{ return null; }},
        querySelector() {{ return null; }},
      }};
      const linkInFrame = makeEl({{
        tag: "a",
        id: "frame-ml-link",
        innerText: "Confirm Save account data for customer",
        attrs: {{ href: "/save" }},
      }}, childDoc);
      linkInFrame.getClientRects = () => [
        {{ left: 100, top: 20, right: 272, bottom: 56, width: 172, height: 36 }},
        {{ left: 100, top: 56, right: 272, bottom: 92, width: 172, height: 36 }},
        {{ left: 100, top: 92, right: 272, bottom: 128, width: 172, height: 36 }},
      ];
      linkInFrame.getBoundingClientRect = () => ({{ left: 100, top: 20, right: 272, bottom: 128, width: 172, height: 108 }});
      els.set("f2e1", linkInFrame);
      state = {{
        els,
        boundingBox: () => ({{ x: 95, y: 95, width: 129, height: 81 }}),
        onMouseMove(x, y) {{
          if (isMutated() && Math.abs(x - 159.5) <= 2 && Math.abs(y - 108.5) <= 2) overlayVisible = true;
        }},
        getTree: () => [{{ role: "link", name: "Confirm Save account data for customer", url: "/save", ref: "f2e1", active: focusedRef === "f2e1" }}],
      }};
    }} else if (p === "/auth-privacy") {{
      const straddle = makeEl({{
        tag: "button", id: "straddle",
        attrs: {{ "aria-label": "Confirm workspace settings update for billing account user alice@example.com" }},
      }}, doc);
      const draftTa = makeEl({{ tag: "textarea", id: "draft-ta", innerText: "Private draft secret" }}, doc);
      const wrapLabel = makeEl({{ tag: "label", id: "wrap-lbl", innerText: "Private draft secret" }}, doc);
      wrapLabel.childNodes = [draftTa];
      draftTa.labels = [wrapLabel];
      const hiddenSpan = makeEl({{ tag: "span", id: "hid-span", attrs: {{ hidden: "" }}, innerText: "HiddenSecretCopy" }}, doc);
      const hiddenBtn = makeEl({{ tag: "button", id: "hid-btn", innerText: "HiddenSecretCopy" }}, doc);
      hiddenBtn.childNodes = [hiddenSpan];
      const safe = makeEl({{ tag: "button", id: "safe", innerText: "Save" }}, doc);
      els.set("e1", straddle);
      els.set("e2", draftTa);
      els.set("e3", hiddenBtn);
      els.set("e4", safe);
      state = {{
        els,
        getTree: () => [{{
          role: "form",
          name: "Private billing form alice@example.com 482910",
          children: [
            "Private copy $99,999",
            {{ role: "button", name: straddle.attrs["aria-label"], ref: "e1" }},
            {{ role: "textbox", name: "", ref: "e2", text: "Private draft secret" }},
            {{ role: "button", name: "", ref: "e3" }},
            {{ role: "button", name: "Save", ref: "e4" }},
          ],
        }}],
      }};
    }}
  }}

  const pageObj = {{
    on(evt, fn) {{
      const list = listeners.get(evt) || [];
      list.push(fn);
      listeners.set(evt, list);
    }},
    isClosed() {{ return closed; }},
    url() {{ return currentUrl; }},
    async title() {{ return "P0 Test"; }},
    async goto(url) {{ setupScenario(url); record({{ op: "goto", url }}); }},
    async close() {{
      closed = true;
      for (const fn of listeners.get("close") || []) fn();
    }},
    async waitForTimeout() {{}},
    async ariaSnapshotJSON() {{
      return typeof state.getTree === "function" ? state.getTree() : [];
    }},
    getActiveEl() {{ return focusedRef ? state.els.get(focusedRef) : null; }},
    getByRef(pwRef) {{
      const el = state.els.get(pwRef);
      return {{
        async evaluate(fn, arg) {{
          hitEl = el;
          lastTargetRef = pwRef;
          const prevDoc = globalThis.document;
          globalThis.document = doc;
          try {{
            return fn(el, arg);
          }} finally {{
            globalThis.document = prevDoc;
          }}
        }},
        async scrollIntoViewIfNeeded() {{}},
        async boundingBox() {{
          if (typeof state.boundingBox === "function") return state.boundingBox(pwRef);
          const r = el && typeof el.getBoundingClientRect === "function" ? el.getBoundingClientRect() : null;
          return r ? {{ x: r.left, y: r.top, width: r.width, height: r.height }} : null;
        }},
        async hover() {{
          record({{ op: "hover", scenario, pwRef, id: el?.id }});
          if (typeof state.onHover === "function") state.onHover(pwRef);
        }},
        async focus() {{
          record({{ op: "focus", scenario, pwRef, id: el?.id }});
          if (typeof state.onFocus === "function") state.onFocus(pwRef);
          else focusedRef = pwRef;
        }},
        async click() {{
          record({{ op: "click", scenario, pwRef, id: el?.id }});
          if (typeof state.onClick === "function") state.onClick(pwRef);
          else focusedRef = pwRef;
        }},
        async fill(value) {{
          record({{ op: "fill", scenario, pwRef, id: el?.id, value }});
          if (el) el.value = value;
          focusedRef = pwRef;
        }},
      }};
    }},
    mouse: {{
      async move(x, y) {{
        lastMouse = {{ x, y }};
        record({{ op: "mouseMove", scenario, x, y }});
        if (typeof state.onMouseMove === "function") state.onMouseMove(x, y);
      }},
      async down() {{
        const target = lastTargetRef ? state.els.get(lastTargetRef) : null;
        record({{ op: "mouseDown", scenario, x: lastMouse.x, y: lastMouse.y, id: target?.id }});
        if (lastTargetRef) {{
          if (typeof state.onClick === "function") state.onClick(lastTargetRef);
          else focusedRef = lastTargetRef;
        }}
      }},
      async up() {{ record({{ op: "mouseUp", scenario, x: lastMouse.x, y: lastMouse.y }}); }},
    }},
    keyboard: {{
      async down(key) {{
        record({{ op: "keyDown", scenario, key, focusedRef }});
        if (typeof state.onKeyDown === "function") state.onKeyDown(key);
      }},
      async up(key) {{
        record({{ op: "keyUp", scenario, key, focusedRef }});
      }},
      async press(key) {{
        record({{ op: "keyPress", scenario, key, focusedRef }});
        if (key === "InvalidKeyName") throw new Error("Unknown key: InvalidKeyName");
      }},
    }},
    async evaluate() {{ return ""; }},
  }};
  return pageObj;
}}

function makeCdpSession(page) {{
  return {{
    async send(method, params) {{
      if (method === "Runtime.evaluate") {{
        const active = page.getActiveEl();
        return active ? {{ result: {{ objectId: active.id }} }} : {{ result: {{ type: "object", subtype: "null" }} }};
      }}
      if (method === "DOM.describeNode") {{
        const active = page.getActiveEl();
        const isClosed = Boolean(active && active.__cf4ClosedShadow && params?.objectId === active.id);
        return {{ node: {{ shadowRoots: isClosed ? [{{ shadowRootType: "closed" }}] : [] }} }};
      }}
      return {{}};
    }},
    async detach() {{}},
  }};
}}

export const chromium = {{
  async launch() {{
    return {{
      async newContext() {{
        return {{
          async newCDPSession(page) {{ return makeCdpSession(page); }},
          async newPage() {{ return makePage(); }},
          async close() {{}},
        }};
      }},
      async close() {{}},
    }};
  }},
  async launchPersistentContext() {{
    const pages = [];
    return {{
      async newCDPSession(page) {{ return makeCdpSession(page); }},
      pages() {{ return pages.filter((p) => !p.isClosed()); }},
      async newPage() {{
        const p = makePage();
        pages.push(p);
        return p;
      }},
      async close() {{}},
    }};
  }},
}};
export default {{ chromium }};
"##,
                    log_path = serde_json::to_string(&log_path.to_string_lossy().into_owned()).unwrap(),
                    mutate_flag = serde_json::to_string(&mutate_flag.to_string_lossy().into_owned()).unwrap(),
                ),
            )
            .unwrap();

            let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref())]);
            let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
                env_override: Some(env),
                browser_root_override: Some(browser_root.clone()),
                node_override: Some(node_bin.clone()),
                adapter_script_override: None,
                executable_override: Some(fake_chromium.clone()),
                playwright_module_override: Some(stub_playwright),
                skip_revision_check_for_tests: true,
                ..PlaywrightEngineConfig::default()
            });

            let profile_dir = (launch_mode == BrowserLaunchMode::ControlledPersistent).then(|| {
                let p = browser_root.join(format!("p0-profile-{mode_name}"));
                std::fs::create_dir_all(&p).unwrap();
                p
            });
            let session = engine
                .start(BrowserLaunchRequest {
                    mode: launch_mode,
                    session_key: format!("p0-session-{mode_name}"),
                    profile_dir,
                    url: None,
                })
                .unwrap();

            let ref_for = |obs: &str, needle: &str| -> String {
                obs.lines()
                    .find(|l| l.contains(needle))
                    .and_then(|l| l.strip_prefix('['))
                    .and_then(|r| r.split(']').next())
                    .unwrap_or_else(|| panic!("missing {needle:?} in:\n{obs}"))
                    .to_owned()
            };

            let set_mutated = |on: bool| {
                if on {
                    std::fs::write(&mutate_flag, "1").unwrap();
                } else {
                    let _ = std::fs::remove_file(&mutate_flag);
                }
            };

            // 1. Live ref follows in-place DOM reorder (clicks #save, never #del).
            set_mutated(false);
            let o1 = session
                .perform(&BrowserAction::Open {
                    url: "http://127.0.0.1:4100/reorder".to_owned(),
                    viewport: None,
                    color_scheme: None,
                })
                .unwrap();
            assert!(o1.ok);
            let save_ref = ref_for(&o1.observation, "\"Save\"");
            set_mutated(true);
            let reorder_click = session.perform(&BrowserAction::Click { element_ref: save_ref }).unwrap();
            assert!(reorder_click.ok, "live ref must follow reordered Save: {reorder_click:?}");

            // 2. Enclosing record "One" -> "Two" on the exact same Save button refuses (`container_context_changed`).
            set_mutated(false);
            let o2 = session
                .perform(&BrowserAction::Open {
                    url: "http://127.0.0.1:4100/record".to_owned(),
                    viewport: None,
                    color_scheme: None,
                })
                .unwrap();
            let save_rec = ref_for(&o2.observation, "\"Save\"");
            set_mutated(true);
            let rec_res = session.perform(&BrowserAction::Click { element_ref: save_rec }).unwrap();
            assert!(!rec_res.ok, "One->Two enclosing record change must refuse: {rec_res:?}");
            assert!(
                rec_res.failure.as_ref().is_some_and(|f| f.failing_step.contains("container_context_changed")),
                "{rec_res:?}"
            );

            // 2b. Identity mutations: link `?query`, POST form `?query`, linked table row `Jane -> Joe`,
            //     button `<img alt>` change, and `<div>` card move inside `<form>` ALL refuse!
            set_mutated(false);
            let oi = session
                .perform(&BrowserAction::Open {
                    url: "http://127.0.0.1:4100/identities".to_owned(),
                    viewport: None,
                    color_scheme: None,
                })
                .unwrap();
            let lnk_ref = ref_for(&oi.observation, "\"Remove\"");
            let sub_ref = ref_for(&oi.observation, "\"Apply\"");
            let row_ref = ref_for(&oi.observation, "\"Delete\"");
            let ico_ref = ref_for(&oi.observation, "\"Action\"");
            let card_ref = ref_for(&oi.observation, "\"Drop\"");
            set_mutated(true);
            for (r, expected_reason) in [
                (lnk_ref, "href_changed"),
                (sub_ref, "form_changed"),
                (row_ref, "container_context_changed"),
                (ico_ref, "label_changed"),
                (card_ref, "container_context_changed"),
            ] {
                let res = session.perform(&BrowserAction::Click { element_ref: r }).unwrap();
                assert!(!res.ok, "expected {expected_reason} refusal, got {res:?}");
                assert!(
                    res.failure.as_ref().is_some_and(|f| f.failing_step.contains(expected_reason)),
                    "expected {expected_reason}, got {res:?}"
                );
            }
            set_mutated(false);

            // 3. Fill onfocus steal (A -> B), `<input type="number" value="42">` pre-validation, and maxlength native fill.
            let o3 = session
                .perform(&BrowserAction::Open {
                    url: "http://127.0.0.1:4100/fill".to_owned(),
                    viewport: None,
                    color_scheme: None,
                })
                .unwrap();
            let first_ref = ref_for(&o3.observation, "\"First\"");
            let qty_ref = ref_for(&o3.observation, "\"Quantity\"");
            let pfx_ref = ref_for(&o3.observation, "\"Prefix\"");

            // onfocus A -> B MUST fail closed with focus_drifted and ZERO fills on B!
            let steal_res =
                session.perform(&BrowserAction::Fill { element_ref: first_ref, value: "PWNED".to_owned() }).unwrap();
            assert!(!steal_res.ok, "{steal_res:?}");
            assert!(
                steal_res.failure.as_ref().is_some_and(|f| f.failing_step.contains("focus_drifted")),
                "{steal_res:?}"
            );

            // `<input type="number" value="42">` & `<input type="date">` invalid values refuse pre-focus with `invalid_fill_value`!
            for bad in ["1.", "1,5", "oops", " "] {
                let bad_res = session
                    .perform(&BrowserAction::Fill { element_ref: qty_ref.clone(), value: bad.to_owned() })
                    .unwrap();
                assert!(!bad_res.ok, "bad number {bad:?} must fail: {bad_res:?}");
                assert!(
                    bad_res.failure.as_ref().is_some_and(|f| f.failing_step.contains("invalid_fill_value")),
                    "{bad_res:?}"
                );
            }
            let dt_ref = ref_for(&o3.observation, "\"DueDate\"");
            for bad_dt in ["oops", "2026-02-30"] {
                let bad_dt_res = session
                    .perform(&BrowserAction::Fill { element_ref: dt_ref.clone(), value: bad_dt.to_owned() })
                    .unwrap();
                assert!(!bad_dt_res.ok, "bad date {bad_dt:?} must fail: {bad_dt_res:?}");
                assert!(
                    bad_dt_res.failure.as_ref().is_some_and(|f| f.failing_step.contains("invalid_fill_value")),
                    "{bad_dt_res:?}"
                );
            }
            // Valid number `"37"` and empty `""` succeed via native `loc.fill`.
            let ok_num =
                session.perform(&BrowserAction::Fill { element_ref: qty_ref, value: "37".to_owned() }).unwrap();
            assert!(ok_num.ok, "{ok_num:?}");
            let qty_ref2 = ref_for(&ok_num.observation, "\"Quantity\"");
            let ok_clear =
                session.perform(&BrowserAction::Fill { element_ref: qty_ref2, value: String::new() }).unwrap();
            assert!(ok_clear.ok, "{ok_clear:?}");
            let pfx_ref2 = ref_for(&ok_clear.observation, "\"Prefix\"");
            let ok_pfx =
                session.perform(&BrowserAction::Fill { element_ref: pfx_ref2, value: "excess".to_owned() }).unwrap();
            assert!(ok_pfx.ok, "{ok_pfx:?}");
            let _ = pfx_ref;

            // 4. Focus guards: unfocused activating keys refused, Escape works, post-click Save->Erase
            //    blocks bare Enter, closed shadow host refuses as ambiguous_focus, Shift+Enter keydown
            //    focus-steal refuses & releases Shift, repurposed default submitter blocks bare Enter.
            let o4 = session
                .perform(&BrowserAction::Open {
                    url: "http://127.0.0.1:4100/focus-guards".to_owned(),
                    viewport: None,
                    color_scheme: None,
                })
                .unwrap();
            assert!(o4.ok);
            // Unfocused activating keys refused; Escape succeeds.
            for act_key in ["Enter", "Space", " ", "NumpadEnter"] {
                let r = session.perform(&BrowserAction::Press { key: act_key.to_owned(), element_ref: None }).unwrap();
                assert!(!r.ok, "unfocused {act_key:?} must refuse");
            }
            assert!(session.perform(&BrowserAction::Press { key: "Escape".to_owned(), element_ref: None }).unwrap().ok);

            // Post-click Save -> Erase rename keeping focus blocks next bare Enter!
            let i4 = session.perform(&BrowserAction::Inspect).unwrap();
            let toggle_ref = ref_for(&i4.observation, "button \"Save\"");
            let clicked_toggle = session.perform(&BrowserAction::Click { element_ref: toggle_ref }).unwrap();
            assert!(clicked_toggle.ok);
            let bare_enter_after_rename =
                session.perform(&BrowserAction::Press { key: "Enter".to_owned(), element_ref: None }).unwrap();
            assert!(!bare_enter_after_rename.ok);
            assert!(
                bare_enter_after_rename.failure.as_ref().is_some_and(|f| f.failing_step.contains("focus_drifted")),
                "{bare_enter_after_rename:?}"
            );

            // Closed shadow host explicit element_ref activating press refuses as `ambiguous_focus`!
            let shadow_ref = ref_for(&clicked_toggle.observation, "\"Widget\"");
            let shadow_res = session
                .perform(&BrowserAction::Press { key: "Enter".to_owned(), element_ref: Some(shadow_ref) })
                .unwrap();
            assert!(!shadow_res.ok);
            assert!(
                shadow_res.failure.as_ref().is_some_and(|f| f.failing_step.contains("ambiguous_focus")),
                "{shadow_res:?}"
            );

            // Shift+Enter where Shift keydown moves focus from Apply(e2) to Delete(e4) refuses & releases Shift!
            let apply_ref = ref_for(&clicked_toggle.observation, "\"Apply\"");
            let shift_res = session
                .perform(&BrowserAction::Press { key: "Shift+Enter".to_owned(), element_ref: Some(apply_ref) })
                .unwrap();
            assert!(!shift_res.ok, "{shift_res:?}");
            assert!(
                shift_res.failure.as_ref().is_some_and(|f| f.failing_step.contains("focus_drifted")),
                "{shift_res:?}"
            );

            // Repurposed form default submitter blocks bare Enter in unchanged focused `<input>` (`form_changed`)!
            let q_ref = ref_for(&clicked_toggle.observation, "\"Query\"");
            let filled_q =
                session.perform(&BrowserAction::Fill { element_ref: q_ref, value: "hello".to_owned() }).unwrap();
            assert!(filled_q.ok, "{filled_q:?}");
            set_mutated(true);
            let repurposed_enter =
                session.perform(&BrowserAction::Press { key: "Enter".to_owned(), element_ref: None }).unwrap();
            assert!(!repurposed_enter.ok, "{repurposed_enter:?}");
            assert!(
                repurposed_enter.failure.as_ref().is_some_and(|f| f.failing_step.contains("form_changed")),
                "{repurposed_enter:?}"
            );
            set_mutated(false);

            // Untargeted Shift+InvalidKeyName fails and MUST still release Shift (`keyUp`)!
            let bad_untargeted = session
                .perform(&BrowserAction::Press { key: "Shift+InvalidKeyName".to_owned(), element_ref: None })
                .unwrap();
            assert!(!bad_untargeted.ok, "{bad_untargeted:?}");

            // 4b. Scaled iframe overlay regression (`m-5833`): hover reveals parent Delete over
            //     visible scaled Save at (170, 45) while unscaled (220, 60) stays uncovered -> MUST
            //     refuse `pre_dispatch_failed` with 0 mouseDown; stable scaled Save succeeds!
            set_mutated(true);
            let osc = session
                .perform(&BrowserAction::Open {
                    url: "http://127.0.0.1:4100/scaled-iframe".to_owned(),
                    viewport: None,
                    color_scheme: None,
                })
                .unwrap();
            assert!(osc.ok);
            let sc_ref = ref_for(&osc.observation, "\"Save\"");
            let sc_blocked = session.perform(&BrowserAction::Click { element_ref: sc_ref }).unwrap();
            assert!(!sc_blocked.ok, "scaled iframe parent overlay MUST refuse: {sc_blocked:?}");
            assert!(
                sc_blocked.failure.as_ref().is_some_and(|f| f.failing_step.contains("pre_dispatch_failed")),
                "{sc_blocked:?}"
            );
            set_mutated(false);
            let osc_ok = session
                .perform(&BrowserAction::Open {
                    url: "http://127.0.0.1:4100/scaled-iframe".to_owned(),
                    viewport: None,
                    color_scheme: None,
                })
                .unwrap();
            let sc_ref2 = ref_for(&osc_ok.observation, "\"Save\"");
            let sc_clicked = session.perform(&BrowserAction::Click { element_ref: sc_ref2 }).unwrap();
            assert!(sc_clicked.ok, "stable scaled iframe Save must click cleanly: {sc_clicked:?}");

            // 4c. Scaled multi-line inline link overlay regression (`m-5843`): pointer moves to
            //     verified line-1 center (159.5, 108.5), revealing parent Delete ONLY over line 1
            //     while bounding-box center (line 2: 159.5, 135.5) stays clear -> MUST refuse
            //     `pre_dispatch_failed` with 0 mouseDown; stable run clicks line 1 at (159.5, 108.5)!
            set_mutated(true);
            let oml = session
                .perform(&BrowserAction::Open {
                    url: "http://127.0.0.1:4100/scaled-multiline-iframe".to_owned(),
                    viewport: None,
                    color_scheme: None,
                })
                .unwrap();
            assert!(oml.ok);
            let ml_ref = ref_for(&oml.observation, "\"Confirm Save account data for customer\"");
            let ml_blocked = session.perform(&BrowserAction::Click { element_ref: ml_ref }).unwrap();
            assert!(!ml_blocked.ok, "scaled multi-line iframe line-1 overlay MUST refuse: {ml_blocked:?}");
            assert!(
                ml_blocked.failure.as_ref().is_some_and(|f| f.failing_step.contains("pre_dispatch_failed")),
                "{ml_blocked:?}"
            );
            set_mutated(false);
            let oml_ok = session
                .perform(&BrowserAction::Open {
                    url: "http://127.0.0.1:4100/scaled-multiline-iframe".to_owned(),
                    viewport: None,
                    color_scheme: None,
                })
                .unwrap();
            let ml_ref2 = ref_for(&oml_ok.observation, "\"Confirm Save account data for customer\"");
            let ml_clicked = session.perform(&BrowserAction::Click { element_ref: ml_ref2 }).unwrap();
            assert!(ml_clicked.ok, "stable scaled multi-line link must click cleanly: {ml_clicked:?}");

            // 5. Authenticated privacy: char-64 straddling email, form container text,
            //    `<label><textarea>`, and hidden child spans NEVER leak!
            if launch_mode == BrowserLaunchMode::ControlledPersistent {
                let o5 = session
                    .perform(&BrowserAction::Open {
                        url: "http://127.0.0.1:4100/auth-privacy".to_owned(),
                        viewport: None,
                        color_scheme: None,
                    })
                    .unwrap();
                assert!(o5.ok);
                assert!(o5.observation.contains("button \"Save\""), "{}", o5.observation);
                for forbidden in [
                    "alice@example.com",
                    "alice",
                    "482910",
                    "99,999",
                    "Private billing form",
                    "Confirm workspace settings",
                    "Private draft secret",
                    "HiddenSecretCopy",
                ] {
                    assert!(
                        !o5.observation.contains(forbidden),
                        "controlledPersistent leaked {forbidden:?} in:\n{}",
                        o5.observation
                    );
                }
            }

            let _ = session.close(2_000);

            let calls: Vec<serde_json::Value> = std::fs::read_to_string(&log_path)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            // Reorder clicked ONLY `#save` (never `#del`), and ZERO clicks/mouseDown ever ran on `/record` or `/identities`!
            let reorder_clicks: Vec<&str> = calls
                .iter()
                .filter(|c| (c["op"] == "click" || c["op"] == "mouseDown") && c["scenario"] == "/reorder")
                .filter_map(|c| c["id"].as_str())
                .collect();
            assert_eq!(reorder_clicks, vec!["save"], "{calls:?}");
            assert!(
                !calls.iter().any(|c| {
                    (c["op"] == "click" || c["op"] == "mouseDown")
                        && (c["scenario"] == "/record" || c["scenario"] == "/identities")
                }),
                "refused record/identity mutations must never dispatch click/mouseDown: {calls:?}"
            );
            // Zero fills ever dispatched to steal-a, steal-b, or invalid number values!
            assert!(
                !calls.iter().any(|c| c["op"] == "fill" && (c["id"] == "steal-a" || c["id"] == "steal-b")),
                "onfocus steal must never dispatch fill: {calls:?}"
            );
            assert!(
                !calls
                    .iter()
                    .any(|c| c["op"] == "fill" && (c["value"] == "1." || c["value"] == "1,5" || c["value"] == "oops")),
                "invalid constrained input fill must never dispatch fill: {calls:?}"
            );
            // Every Shift keyDown (both targeted focus-drift refusal & untargeted Shift+InvalidKeyName)
            // MUST have a matching Shift keyUp release!
            let shift_downs = calls.iter().filter(|c| c["op"] == "keyDown" && c["key"] == "Shift").count();
            let shift_ups = calls.iter().filter(|c| c["op"] == "keyUp" && c["key"] == "Shift").count();
            assert!(shift_downs >= 2, "expected >=2 Shift keyDown calls: {calls:?}");
            assert_eq!(shift_downs, shift_ups, "every Shift keyDown must be paired with Shift keyUp: {calls:?}");
            assert!(
                !calls.iter().any(|c| c["op"] == "keyPress" && c["scenario"] == "/focus-guards" && c["key"] == "Enter"),
                "no blocked Enter must ever be dispatched in /focus-guards: {calls:?}"
            );
            // Scaled iframe: exactly 1 mouseDown (the stable run), ZERO mouseDown on the overlay-blocked run!
            let scaled_downs =
                calls.iter().filter(|c| c["op"] == "mouseDown" && c["scenario"] == "/scaled-iframe").count();
            assert_eq!(scaled_downs, 1, "scaled iframe must only dispatch mouseDown on stable run: {calls:?}");
            // Scaled multi-line inline link iframe (`m-5843`): exactly 1 mouseDown at line-1 center (159.5, 108.5),
            // ZERO mouseDown on the line-1 overlay-blocked run!
            let ml_downs: Vec<&serde_json::Value> = calls
                .iter()
                .filter(|c| c["op"] == "mouseDown" && c["scenario"] == "/scaled-multiline-iframe")
                .collect();
            assert_eq!(
                ml_downs.len(),
                1,
                "multi-line scaled iframe must only dispatch mouseDown on stable run: {calls:?}"
            );
            assert!(
                (ml_downs[0]["x"].as_f64().unwrap_or_default() - 159.5).abs() <= 0.5
                    && (ml_downs[0]["y"].as_f64().unwrap_or_default() - 108.5).abs() <= 0.5,
                "stable multi-line click must dispatch at verified line-1 top point (159.5, 108.5): {ml_downs:?}"
            );
        }
    }

    #[test]
    fn embedded_adapter_fill_fields_prevalidation_execution_and_stop_on_first_failure() {
        let Some(node_bin) = crate::found::program(&Env::from_process(), "node") else {
            eprintln!("node is not installed: embedded fillFields adapter test skipped");
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let runtime_dir = tmp.path().join("runtime");
        let pw_dir = runtime_dir.join("node_modules/playwright-core");
        std::fs::create_dir_all(&pw_dir).unwrap();
        let log_path = tmp.path().join("ff-calls.jsonl");
        let state_flag = tmp.path().join("ff-mode.txt");
        let set_mode = |m: &str| std::fs::write(&state_flag, m).unwrap();
        set_mode("clean");

        std::fs::write(
            pw_dir.join("package.json"),
            r#"{"name":"playwright-core","version":"1.66.0","type":"module","exports":"./index.mjs"}"#,
        )
        .unwrap();
        std::fs::write(
            pw_dir.join("index.mjs"),
            format!(
                r#"import fs from "node:fs";
const LOG = {log:?};
const MODE_FILE = {mode_file:?};
const record = (ev) => fs.appendFileSync(LOG, JSON.stringify(ev) + "\n");
const getMode = () => fs.readFileSync(MODE_FILE, "utf8").trim();

function makeEl(cfg, doc) {{
  const attrs = {{ ...(cfg.attrs || {{}}) }};
  return {{
    nodeType: 1,
    tagName: (cfg.tag || "input").toUpperCase(),
    id: cfg.id || "",
    value: cfg.value ?? "",
    isConnected: true,
    disabled: Boolean(cfg.disabled),
    readOnly: Boolean(cfg.readOnly),
    maxLength: typeof cfg.maxLength === "number" ? cfg.maxLength : -1,
    inert: false,
    ownerDocument: doc,
    parentElement: null,
    form: cfg.form || null,
    getAttribute(k) {{
      if (k === "id") return this.id || null;
      return Object.prototype.hasOwnProperty.call(attrs, k) ? attrs[k] : null;
    }},
    hasAttribute(k) {{
      if (k === "id") return Boolean(this.id);
      return Object.prototype.hasOwnProperty.call(attrs, k);
    }},
    setAttr(k, v) {{ attrs[k] = v; }},
    getBoundingClientRect() {{ return cfg.rect || {{ left: 10, top: 10, right: 210, bottom: 40, width: 200, height: 30 }}; }},
    closest(sel) {{ return sel === "form" ? this.form : null; }},
  }};
}}

function makePage() {{
  let currentUrl = "about:blank";
  let closed = false;
  let focusedRef = null;
  let hitEl = null;
  let hoverOverlayOn3 = false;
  let focusOverlayOn2 = false;
  let overlayOnRange = false;
  let disable2After1 = false;
  const listeners = new Map();
  const topWin = {{ innerWidth: 1280, innerHeight: 800 }};
  topWin.parent = topWin;
  topWin.top = topWin;
  const overlayBtn = {{ nodeType: 1, tagName: "BUTTON", id: "hover-ov" }};
  const doc = {{
    baseURI: "http://127.0.0.1:4200/form",
    defaultView: topWin,
    get activeElement() {{ return focusedRef ? (els.get(focusedRef) || null) : null; }},
    elementFromPoint(x, y) {{
      if (hoverOverlayOn3 && x >= 10 && x <= 210 && y >= 110 && y <= 140) return overlayBtn;
      if (focusOverlayOn2 && x >= 10 && x <= 210 && y >= 60 && y <= 90) return overlayBtn;
      if (overlayOnRange && x >= 10 && x <= 210 && y >= 260 && y <= 290) return overlayBtn;
      return hitEl;
    }},
    getElementById() {{ return null; }},
    querySelector() {{ return null; }},
  }};
  const frameEl = {{ nodeType: 1, tagName: "IFRAME", ownerDocument: doc }};
  const iframeWin = {{ innerWidth: 300, innerHeight: 200, parent: topWin, top: topWin, frameElement: frameEl }};
  const iframeDoc = {{ baseURI: "http://127.0.0.1:4200/inner", defaultView: iframeWin, elementFromPoint() {{ return hitEl; }} }};

  let els = new Map();
  function setupForm(url) {{
    currentUrl = url;
    doc.baseURI = url;
    focusedRef = null;
    hoverOverlayOn3 = false;
    focusOverlayOn2 = false;
    overlayOnRange = false;
    const initMode = getMode();
    disable2After1 = initMode === "disable-on-f1";
    els = new Map();
    const f1 = makeEl({{ tag: "input", id: "f1", attrs: {{ type: "text", "aria-label": "First" }}, rect: {{ left: 10, top: 10, right: 210, bottom: 40, width: 200, height: 30 }} }}, doc);
    const f2 = makeEl({{ tag: "input", id: "f2", attrs: {{ type: "number", "aria-label": "Qty" }}, rect: {{ left: 10, top: 60, right: 210, bottom: 90, width: 200, height: 30 }} }}, doc);
    const f3 = makeEl({{ tag: "input", id: "f3", maxLength: 4, attrs: {{ type: "text", maxlength: "4", "aria-label": "Code" }}, rect: {{ left: 10, top: 110, right: 210, bottom: 140, width: 200, height: 30 }} }}, doc);
    const fFile = makeEl({{ tag: "input", id: "f-file", attrs: {{ type: "file", "aria-label": "Upload" }}, rect: {{ left: 10, top: 160, right: 210, bottom: 190, width: 200, height: 30 }} }}, doc);
    const fIframe = makeEl({{ tag: "input", id: "f-iframe", attrs: {{ type: "text", "aria-label": "FrameField" }}, rect: {{ left: 10, top: 10, right: 150, bottom: 40, width: 140, height: 30 }} }}, iframeDoc);
    const delBtn = makeEl({{ tag: "button", id: "del-btn", attrs: {{ type: "button", "aria-label": "Delete" }}, rect: {{ left: 10, top: 210, right: 120, bottom: 240, width: 110, height: 30 }} }}, doc);
    const rangeStep = (initMode === "hover-range-step2-and-overlay" || initMode === "focus-range-step2-and-overlay" || initMode === "f1-range-step2-and-overlay") ? "1" : "2";
    const fRange = makeEl({{ tag: "input", id: "f-range", attrs: {{ type: "range", min: "0", max: "10", step: rangeStep, "aria-label": "Rating" }}, rect: {{ left: 10, top: 260, right: 210, bottom: 290, width: 200, height: 30 }} }}, doc);
    const fDate = makeEl({{ tag: "input", id: "f-date", attrs: {{ type: "date", "aria-label": "When" }}, rect: {{ left: 10, top: 310, right: 210, bottom: 340, width: 200, height: 30 }} }}, doc);
    const fText2 = makeEl({{ tag: "input", id: "f-text2", attrs: {{ type: "text", "aria-label": "SecondText" }}, rect: {{ left: 10, top: 360, right: 210, bottom: 390, width: 200, height: 30 }} }}, doc);
    const fRangeNoMin = makeEl({{ tag: "input", id: "f-range-nomin", attrs: {{ type: "range", step: "2", value: "3", "aria-label": "OddStep" }}, rect: {{ left: 10, top: 410, right: 210, bottom: 440, width: 200, height: 30 }} }}, doc);
    els.set("e1", f1);
    els.set("e2", f2);
    els.set("e3", f3);
    els.set("e4", fFile);
    els.set("e5", fIframe);
    els.set("e6", delBtn);
    els.set("e7", fRange);
    els.set("e8", fDate);
    els.set("e9", fText2);
    els.set("e10", fRangeNoMin);
  }}

  let dynamicTitle = "Batch Form";
  let dynamicBodyText = "";

  return {{
    on(evt, fn) {{
      const list = listeners.get(evt) || [];
      list.push(fn);
      listeners.set(evt, list);
    }},
    isClosed() {{ return closed; }},
    url() {{ return currentUrl; }},
    async title() {{ return dynamicTitle; }},
    async goto(url) {{ dynamicTitle = "Batch Form"; dynamicBodyText = ""; setupForm(url); }},
    async close() {{ closed = true; for (const fn of listeners.get("close") || []) fn(); }},
    async waitForTimeout() {{}},
    async ariaSnapshotJSON() {{
      return [
        {{ role: "textbox", name: "First", ref: "e1", text: els.get("e1")?.value || "", active: focusedRef === "e1" }},
        {{ role: "spinbutton", name: "Qty", ref: "e2", text: els.get("e2")?.value || "", disabled: Boolean(els.get("e2")?.disabled), active: focusedRef === "e2" }},
        {{ role: "textbox", name: "Code", ref: "e3", text: els.get("e3")?.value || "", disabled: Boolean(els.get("e3")?.disabled), active: focusedRef === "e3" }},
        {{ role: "button", name: "Upload", ref: "e4", active: focusedRef === "e4" }},
        {{ role: "textbox", name: "FrameField", ref: "e5", text: els.get("e5")?.value || "", active: focusedRef === "e5" }},
        {{ role: "button", name: "Delete", ref: "e6", active: focusedRef === "e6" }},
        {{ role: "slider", name: "Rating", ref: "e7", text: els.get("e7")?.value || "", active: focusedRef === "e7" }},
        {{ role: "textbox", name: "When", ref: "e8", text: els.get("e8")?.value || "", active: focusedRef === "e8" }},
        {{ role: "textbox", name: "SecondText", ref: "e9", text: els.get("e9")?.value || "", disabled: Boolean(els.get("e9")?.disabled), active: focusedRef === "e9" }},
        {{ role: "slider", name: "OddStep", ref: "e10", text: els.get("e10")?.value || "", active: focusedRef === "e10" }},
      ];
    }},
    getByRef(pwRef) {{
      const el = els.get(pwRef);
      return {{
        async count() {{ return el ? 1 : 0; }},
        async evaluate(fn, arg) {{
          hitEl = el;
          const prevDoc = globalThis.document;
          globalThis.document = el?.ownerDocument || doc;
          try {{ return fn(el, arg); }} finally {{ globalThis.document = prevDoc; }}
        }},
        async scrollIntoViewIfNeeded() {{
          const m = getMode();
          if (m === "ro-maxlen-and-overlay-f3" && pwRef === "e3") {{
            hoverOverlayOn3 = true;
            els.get("e3").maxLength = 2;
          }}
          if (m === "ro-probe-and-overlay-range" && pwRef === "e7") {{
            overlayOnRange = true;
          }}
        }},
        async boundingBox() {{
          const r = el?.getBoundingClientRect();
          return r ? {{ x: r.left, y: r.top, width: r.width, height: r.height }} : null;
        }},
        async focus() {{
          const m = getMode();
          if (m === "focus-steal-delete-on-f2" && pwRef === "e2") {{
            focusedRef = "e6";
            return;
          }}
          if (m === "overlay-on-focus-f2" && pwRef === "e2") {{
            focusedRef = pwRef;
            focusOverlayOn2 = true;
            return;
          }}
          if (m === "focus-maxlen-and-overlay-f3" && pwRef === "e3") {{
            focusedRef = pwRef;
            hoverOverlayOn3 = true;
            els.get("e3").maxLength = 2;
            return;
          }}
          if (m === "focus-range-step2-and-overlay" && pwRef === "e7") {{
            focusedRef = pwRef;
            overlayOnRange = true;
            els.get("e7").setAttr("step", "2");
            return;
          }}
          focusedRef = pwRef;
        }},
        async fill(value) {{
          const m = getMode();
          record({{ op: "fill", id: el?.id, value }});
          if (m === "cancel-beforeinput-f9" && el?.id === "f-text2") {{
            return; // simulated beforeinput preventDefault(): value stays ""
          }}
          if (m === "truncate-beforeinput-f9" && el?.id === "f-text2") {{
            if (el) el.value = String(value).slice(0, 1);
            return;
          }}
          if (m === "truncate-6-echo-f9" && el?.id === "f-text2") {{
            const trunc = String(value).slice(0, 6);
            if (el) el.value = trunc;
            dynamicTitle = trunc;
            dynamicBodyText = trunc;
            return;
          }}
          if (m === "truncate-20-echo-f9" && el?.id === "f-text2") {{
            const trunc = String(value).slice(0, 20);
            if (el) el.value = trunc;
            dynamicTitle = trunc;
            dynamicBodyText = trunc;
            return;
          }}
          if (el) el.value = value;
          if (el?.id === "f1" && disable2After1) {{
            els.get("e2").disabled = true;
          }}
          if (el?.id === "f1" && m === "shrink-maxlen-f3-on-f1") {{
            els.get("e3").maxLength = 1;
          }}
          if (el?.id === "f1" && m === "f1-maxlen-and-overlay-f3") {{
            hoverOverlayOn3 = true;
            els.get("e3").maxLength = 2;
          }}
          if (el?.id === "f1" && m === "f1-range-step2-and-overlay") {{
            overlayOnRange = true;
            els.get("e7").setAttr("step", "2");
          }}
          if (el?.id === "f-text2" && m === "disable-f3-on-f9") {{
            els.get("e3").disabled = true;
            dynamicTitle = "Code-" + value;
            dynamicBodyText = "Code-" + value;
          }}
        }},
      }};
    }},
    mouse: {{
      async move(x, y) {{
        const m = getMode();
        if (m === "hover-overlay-f3" && y >= 110 && y <= 140) {{
          hoverOverlayOn3 = true;
        }}
        if (m === "hover-f3-disables-f2" && y >= 110 && y <= 140) {{
          els.get("e2").disabled = true;
        }}
        if (m === "hover-maxlen-and-overlay-f3" && y >= 110 && y <= 140) {{
          hoverOverlayOn3 = true;
          els.get("e3").maxLength = 2;
        }}
        if (m === "hover-range-step2-and-overlay" && y >= 260 && y <= 290) {{
          overlayOnRange = true;
          els.get("e7").setAttr("step", "2");
        }}
      }},
      async down() {{}},
      async up() {{}},
    }},
    keyboard: {{
      async down() {{}},
      async up() {{}},
      async press(key) {{
        record({{ op: "keyPress", key, focused: focusedRef }});
      }},
    }},
    async evaluate() {{ return dynamicBodyText; }},
  }};
}}

export const chromium = {{
  async launch() {{
    return {{
      async newContext() {{
        const pages = [];
        return {{
          async addInitScript() {{}},
          pages() {{ return pages; }},
          async newPage() {{ const p = makePage(); pages.push(p); return p; }},
          async close() {{}},
        }};
      }},
      async close() {{}},
    }};
  }},
}};
export default {{ chromium }};
"#,
                log = log_path.to_string_lossy(),
                mode_file = state_flag.to_string_lossy(),
            ),
        )
        .unwrap();

        let browser_root = tmp.path().join("browser");
        std::fs::create_dir_all(&browser_root).unwrap();
        let fake_chrome = tmp.path().join("fake-chrome");
        std::fs::write(&fake_chrome, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&fake_chrome, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref())]);
        let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env),
            browser_root_override: Some(browser_root),
            node_override: Some(node_bin),
            adapter_script_override: None,
            executable_override: Some(fake_chrome),
            playwright_module_override: Some(pw_dir.join("index.mjs")),
            skip_revision_check_for_tests: true,
            ..PlaywrightEngineConfig::default()
        });
        let session = engine
            .start(BrowserLaunchRequest {
                mode: BrowserLaunchMode::Disposable,
                session_key: "ff-test".to_owned(),
                profile_dir: None,
                url: None,
            })
            .unwrap();

        let ref_for = |obs: &str, needle: &str| -> String {
            obs.lines()
                .find(|l| l.contains(needle))
                .and_then(|l| l.split('[').nth(1)?.split(']').next())
                .unwrap_or_else(|| panic!("missing {needle} in:\n{obs}"))
                .to_owned()
        };
        let fill_count = || -> usize {
            std::fs::read_to_string(&log_path).unwrap_or_default().lines().filter(|l| !l.trim().is_empty()).count()
        };

        // 1. All-or-nothing pre-validation: field #3 invalid -> 0 mutations for EVERY failure class!
        let open_res = session
            .perform(&BrowserAction::Open {
                url: "http://127.0.0.1:4200/form".to_owned(),
                viewport: None,
                color_scheme: None,
            })
            .unwrap();
        let r1 = ref_for(&open_res.observation, "\"First\"");
        let r2 = ref_for(&open_res.observation, "\"Qty\"");
        let r3 = ref_for(&open_res.observation, "\"Code\"");
        let r_file = ref_for(&open_res.observation, "\"Upload\"");
        let r_iframe = ref_for(&open_res.observation, "\"FrameField\"");

        // 1a. Missing ref at field[2]
        let miss = session
            .perform(&BrowserAction::FillFields {
                fields: vec![
                    BrowserFillField { element_ref: r1.clone(), value: "Alice".to_owned() },
                    BrowserFillField { element_ref: r2.clone(), value: "42".to_owned() },
                    BrowserFillField { element_ref: "el-999-999".to_owned(), value: "ABCD".to_owned() },
                ],
            })
            .unwrap();
        assert!(!miss.ok && miss.completed_count == Some(0) && miss.failed_index == Some(2));
        assert_eq!(miss.failed_ref.as_deref(), Some("el-999-999"));
        assert_eq!(fill_count(), 0, "missing ref must mutate 0 fields");

        // 1b. Invalid HTML5 number at field[1]
        let bad_num = session
            .perform(&BrowserAction::FillFields {
                fields: vec![
                    BrowserFillField { element_ref: r1.clone(), value: "Alice".to_owned() },
                    BrowserFillField { element_ref: r2.clone(), value: "1.".to_owned() },
                    BrowserFillField { element_ref: r3.clone(), value: "ABCD".to_owned() },
                ],
            })
            .unwrap();
        assert!(!bad_num.ok && bad_num.completed_count == Some(0) && bad_num.failed_index == Some(1));
        assert!(bad_num.failure.as_ref().unwrap().failing_step.contains("invalid_fill_value"));
        assert_eq!(fill_count(), 0, "invalid number must mutate 0 fields");

        // 1c. Exceeded maxlength="4" at field[2]
        let bad_len = session
            .perform(&BrowserAction::FillFields {
                fields: vec![
                    BrowserFillField { element_ref: r1.clone(), value: "Alice".to_owned() },
                    BrowserFillField { element_ref: r2.clone(), value: "42".to_owned() },
                    BrowserFillField { element_ref: r3.clone(), value: "TOOLONG".to_owned() },
                ],
            })
            .unwrap();
        assert!(!bad_len.ok && bad_len.completed_count == Some(0) && bad_len.failed_index == Some(2));
        assert!(bad_len.failure.as_ref().unwrap().failing_step.contains("maxlength_exceeded"));
        assert_eq!(fill_count(), 0, "maxlength violation must mutate 0 fields");

        // 1d. <input type="file"> at field[2]
        let bad_file = session
            .perform(&BrowserAction::FillFields {
                fields: vec![
                    BrowserFillField { element_ref: r1.clone(), value: "Alice".to_owned() },
                    BrowserFillField { element_ref: r2.clone(), value: "42".to_owned() },
                    BrowserFillField { element_ref: r_file, value: "/etc/passwd".to_owned() },
                ],
            })
            .unwrap();
        assert!(!bad_file.ok && bad_file.completed_count == Some(0) && bad_file.failed_index == Some(2));
        assert!(bad_file.failure.as_ref().unwrap().failing_step.contains("file_input_not_allowed"));
        assert_eq!(fill_count(), 0, "file input must mutate 0 fields");

        // 1e. Iframe input at field[2]
        let bad_iframe = session
            .perform(&BrowserAction::FillFields {
                fields: vec![
                    BrowserFillField { element_ref: r1.clone(), value: "Alice".to_owned() },
                    BrowserFillField { element_ref: r2.clone(), value: "42".to_owned() },
                    BrowserFillField { element_ref: r_iframe, value: "nope".to_owned() },
                ],
            })
            .unwrap();
        assert!(!bad_iframe.ok && bad_iframe.completed_count == Some(0) && bad_iframe.failed_index == Some(2));
        assert!(bad_iframe.failure.as_ref().unwrap().failing_step.contains("iframe_not_allowed"));
        assert_eq!(fill_count(), 0, "iframe field must mutate 0 fields");

        // 1f. Hover overlay revealed on field[2] during pre-validation -> 0 mutations!
        set_mode("hover-overlay-f3");
        let bad_ov = session
            .perform(&BrowserAction::FillFields {
                fields: vec![
                    BrowserFillField { element_ref: r1.clone(), value: "Alice".to_owned() },
                    BrowserFillField { element_ref: r2.clone(), value: "42".to_owned() },
                    BrowserFillField { element_ref: r3.clone(), value: "ABCD".to_owned() },
                ],
            })
            .unwrap();
        assert!(!bad_ov.ok && bad_ov.completed_count == Some(0) && bad_ov.failed_index == Some(2));
        assert!(bad_ov.failure.as_ref().unwrap().failing_step.contains("overlay_occluded"));
        assert_eq!(fill_count(), 0, "hover-overlay at field[2] must mutate 0 fields");

        // 2. Clean 3-field happy path in 1 batch call!
        set_mode("clean");
        let open2 = session
            .perform(&BrowserAction::Open {
                url: "http://127.0.0.1:4200/form".to_owned(),
                viewport: None,
                color_scheme: None,
            })
            .unwrap();
        let r1 = ref_for(&open2.observation, "\"First\"");
        let r2 = ref_for(&open2.observation, "\"Qty\"");
        let r3 = ref_for(&open2.observation, "\"Code\"");
        let ok_res = session
            .perform(&BrowserAction::FillFields {
                fields: vec![
                    BrowserFillField { element_ref: r1, value: "Alice".to_owned() },
                    BrowserFillField { element_ref: r2, value: "42".to_owned() },
                    BrowserFillField { element_ref: r3, value: "ABCD".to_owned() },
                ],
            })
            .unwrap();
        assert!(ok_res.ok, "{ok_res:?}");
        assert_eq!(ok_res.completed_count, Some(3));
        assert_eq!(ok_res.failed_index, None);
        assert_eq!(ok_res.field_results.as_ref().unwrap().len(), 3);
        assert!(ok_res.field_results.as_ref().unwrap().iter().all(|f| f.status == BrowserFillFieldStatus::Filled));
        assert_eq!(fill_count(), 3);

        // 3. Dynamic DOM stop-on-first-failure: filling f1 disables f2 -> stops at field[1], skips field[2]!
        set_mode("disable-on-f1");
        let _ = std::fs::write(&log_path, "");
        let open3 = session
            .perform(&BrowserAction::Open {
                url: "http://127.0.0.1:4200/form".to_owned(),
                viewport: None,
                color_scheme: None,
            })
            .unwrap();
        let r1 = ref_for(&open3.observation, "\"First\"");
        let r2 = ref_for(&open3.observation, "\"Qty\"");
        let r3 = ref_for(&open3.observation, "\"Code\"");
        let stop_res = session
            .perform(&BrowserAction::FillFields {
                fields: vec![
                    BrowserFillField { element_ref: r1, value: "Bob".to_owned() },
                    BrowserFillField { element_ref: r2.clone(), value: "99".to_owned() },
                    BrowserFillField { element_ref: r3, value: "WXYZ".to_owned() },
                ],
            })
            .unwrap();
        assert!(!stop_res.ok, "{stop_res:?}");
        assert_eq!(stop_res.completed_count, Some(1));
        assert_eq!(stop_res.failed_index, Some(1));
        assert_eq!(stop_res.failed_ref.as_deref(), Some(r2.as_str()));
        let fr = stop_res.field_results.as_ref().unwrap();
        assert_eq!(fr[0].status, BrowserFillFieldStatus::Filled);
        assert_eq!(fr[1].status, BrowserFillFieldStatus::Failed);
        assert_eq!(fr[1].reason.as_deref(), Some("element_disabled"));
        assert_eq!(fr[2].status, BrowserFillFieldStatus::Skipped);
        assert!(
            stop_res.observation.contains("Batch Form") || stop_res.observation.contains("[el-"),
            "expected fresh snapshot in:\n{}",
            stop_res.observation
        );
        assert_eq!(fill_count(), 1, "must stop after field[0] and never attempt field[1] or field[2]");

        // 4. `m-5903` P0 #1 (wrong activation): focus-steal onto Delete during fillFields MUST keep
        //    focusDrifted=true on the failure snapshot so bare `press Enter` (even after `wait`)
        //    NEVER activates Delete!
        set_mode("focus-steal-delete-on-f2");
        let _ = std::fs::write(&log_path, "");
        let open4 = session
            .perform(&BrowserAction::Open {
                url: "http://127.0.0.1:4200/form".to_owned(),
                viewport: None,
                color_scheme: None,
            })
            .unwrap();
        let r1 = ref_for(&open4.observation, "\"First\"");
        let r2 = ref_for(&open4.observation, "\"Qty\"");
        let r3 = ref_for(&open4.observation, "\"Code\"");
        let drift_res = session
            .perform(&BrowserAction::FillFields {
                fields: vec![
                    BrowserFillField { element_ref: r1, value: "first".to_owned() },
                    BrowserFillField { element_ref: r2, value: "42".to_owned() },
                    BrowserFillField { element_ref: r3, value: "ABCD".to_owned() },
                ],
            })
            .unwrap();
        assert!(!drift_res.ok && drift_res.completed_count == Some(1) && drift_res.failed_index == Some(1));
        assert_eq!(drift_res.field_results.as_ref().unwrap()[1].reason.as_deref(), Some("focus_drifted"));
        assert!(
            !drift_res.observation.contains("[focused]"),
            "failure snapshot must not authorize focus: {}",
            drift_res.observation
        );
        let bare_enter = session.perform(&BrowserAction::Press { key: "Enter".to_owned(), element_ref: None }).unwrap();
        assert!(!bare_enter.ok, "bare press Enter after focus-drifted fillFields MUST refuse: {bare_enter:?}");
        assert!(bare_enter.failure.as_ref().unwrap().failing_step.contains("focus_drifted"), "{bare_enter:?}");
        let _ = session.perform(&BrowserAction::Wait { selector: None, text: None, timeout_ms: Some(100) }).unwrap();
        let bare_enter_after_wait =
            session.perform(&BrowserAction::Press { key: "Enter".to_owned(), element_ref: None }).unwrap();
        assert!(!bare_enter_after_wait.ok, "bare press Enter after wait MUST STILL refuse: {bare_enter_after_wait:?}");
        let log_after_enter = std::fs::read_to_string(&log_path).unwrap_or_default();
        assert!(!log_after_enter.contains("keyPress"), "Delete button must NEVER receive Enter: {log_after_enter}");

        // 5. `m-5903` P0 #2 (no-echo): long 62-char value, 3-digit "762", and overlapping
        //    "first"+"firstCANARYsuffix" MUST NOT echo anywhere on failure snapshot!
        set_mode("disable-f3-on-f9");
        let long_62 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
        for (v1, v2) in [("first", long_62), ("first", "762"), ("first", "firstCANARYsuffix")] {
            let open5 = session
                .perform(&BrowserAction::Open {
                    url: "http://127.0.0.1:4200/form".to_owned(),
                    viewport: None,
                    color_scheme: None,
                })
                .unwrap();
            let ra = ref_for(&open5.observation, "\"First\"");
            let rb = ref_for(&open5.observation, "\"SecondText\"");
            let rc = ref_for(&open5.observation, "\"Code\"");
            let res = session
                .perform(&BrowserAction::FillFields {
                    fields: vec![
                        BrowserFillField { element_ref: ra, value: v1.to_owned() },
                        BrowserFillField { element_ref: rb, value: v2.to_owned() },
                        BrowserFillField { element_ref: rc, value: "ABCD".to_owned() },
                    ],
                })
                .unwrap();
            assert!(!res.ok && res.completed_count == Some(2) && res.failed_index == Some(2), "{res:?}");
            let wire = serde_json::to_string(&res).unwrap();
            assert!(!wire.contains("ABCDEFGHIJKLMNOP"), "62-char prefix leaked: {wire}");
            assert!(!wire.contains("762"), "3-digit value leaked: {wire}");
            assert!(!wire.contains("CANARYsuffix"), "overlapping suffix leaked: {wire}");
            assert!(
                !res.observation.contains("value="),
                "batch controls must suppress value snippet: {}",
                res.observation
            );
        }

        // 6. `m-5903` P1 #3 (false success): cancelled or truncated beforeinput MUST fail with
        //    `fill_not_applied` at field[1] and skip field[2]!
        for cancel_mode in ["cancel-beforeinput-f9", "truncate-beforeinput-f9"] {
            set_mode(cancel_mode);
            let _ = std::fs::write(&log_path, "");
            let open6 = session
                .perform(&BrowserAction::Open {
                    url: "http://127.0.0.1:4200/form".to_owned(),
                    viewport: None,
                    color_scheme: None,
                })
                .unwrap();
            let ra = ref_for(&open6.observation, "\"First\"");
            let rb = ref_for(&open6.observation, "\"SecondText\"");
            let rc = ref_for(&open6.observation, "\"Code\"");
            let res = session
                .perform(&BrowserAction::FillFields {
                    fields: vec![
                        BrowserFillField { element_ref: ra, value: "first".to_owned() },
                        BrowserFillField { element_ref: rb, value: "second".to_owned() },
                        BrowserFillField { element_ref: rc, value: "ABCD".to_owned() },
                    ],
                })
                .unwrap();
            assert!(!res.ok && res.completed_count == Some(1) && res.failed_index == Some(1), "{cancel_mode}: {res:?}");
            let fr = res.field_results.as_ref().unwrap();
            assert_eq!(fr[0].status, BrowserFillFieldStatus::Filled);
            assert_eq!(fr[1].status, BrowserFillFieldStatus::Failed);
            assert_eq!(fr[1].reason.as_deref(), Some("fill_not_applied"), "{cancel_mode}: {fr:?}");
            assert_eq!(fr[2].status, BrowserFillFieldStatus::Skipped);
            let calls = std::fs::read_to_string(&log_path).unwrap_or_default();
            assert!(!calls.contains("\"f3\""), "field[2] must not be filled after fill_not_applied: {calls}");
        }

        // 7. `m-5903` P1 #4 (preflight): (a) hover on f3 disables f2 -> 0 writes;
        //    (b) range min=0 max=10 step=2 rejects "7"/"12" (0 writes) and accepts "8";
        //    (c) date rejects "999999-01-01" (0 writes) and accepts "2026-06-15".
        set_mode("hover-f3-disables-f2");
        let _ = std::fs::write(&log_path, "");
        let open7 = session
            .perform(&BrowserAction::Open {
                url: "http://127.0.0.1:4200/form".to_owned(),
                viewport: None,
                color_scheme: None,
            })
            .unwrap();
        let ra = ref_for(&open7.observation, "\"First\"");
        let rb = ref_for(&open7.observation, "\"Qty\"");
        let rc = ref_for(&open7.observation, "\"Code\"");
        let hover_dis = session
            .perform(&BrowserAction::FillFields {
                fields: vec![
                    BrowserFillField { element_ref: ra, value: "first".to_owned() },
                    BrowserFillField { element_ref: rb, value: "42".to_owned() },
                    BrowserFillField { element_ref: rc, value: "ABCD".to_owned() },
                ],
            })
            .unwrap();
        assert!(
            !hover_dis.ok && hover_dis.completed_count == Some(0) && hover_dis.failed_index == Some(1),
            "{hover_dis:?}"
        );
        assert_eq!(hover_dis.field_results.as_ref().unwrap()[1].reason.as_deref(), Some("element_disabled"));
        assert_eq!(fill_count(), 0, "C.onmouseenter disabling B must fail in Phase 1C with 0 writes");

        set_mode("clean");
        let _ = std::fs::write(&log_path, "");
        let open7b = session
            .perform(&BrowserAction::Open {
                url: "http://127.0.0.1:4200/form".to_owned(),
                viewport: None,
                color_scheme: None,
            })
            .unwrap();
        let ra = ref_for(&open7b.observation, "\"First\"");
        let r_range = ref_for(&open7b.observation, "\"Rating\"");
        let r_date = ref_for(&open7b.observation, "\"When\"");
        for bad_range in ["7", "12"] {
            let r = session
                .perform(&BrowserAction::FillFields {
                    fields: vec![
                        BrowserFillField { element_ref: ra.clone(), value: "first".to_owned() },
                        BrowserFillField { element_ref: r_range.clone(), value: bad_range.to_owned() },
                    ],
                })
                .unwrap();
            assert!(!r.ok && r.completed_count == Some(0) && r.failed_index == Some(1), "range={bad_range}: {r:?}");
            assert_eq!(r.field_results.as_ref().unwrap()[1].reason.as_deref(), Some("invalid_fill_value"));
            assert_eq!(fill_count(), 0, "invalid range {bad_range} must mutate 0 fields");
        }
        let bad_year = session
            .perform(&BrowserAction::FillFields {
                fields: vec![
                    BrowserFillField { element_ref: ra.clone(), value: "first".to_owned() },
                    BrowserFillField { element_ref: r_date.clone(), value: "999999-01-01".to_owned() },
                ],
            })
            .unwrap();
        assert!(
            !bad_year.ok && bad_year.completed_count == Some(0) && bad_year.failed_index == Some(1),
            "{bad_year:?}"
        );
        assert_eq!(bad_year.field_results.as_ref().unwrap()[1].reason.as_deref(), Some("invalid_fill_value"));
        assert_eq!(fill_count(), 0, "out-of-range year 999999-01-01 must mutate 0 fields");
        let ok_constrained = session
            .perform(&BrowserAction::FillFields {
                fields: vec![
                    BrowserFillField { element_ref: ra, value: "first".to_owned() },
                    BrowserFillField { element_ref: r_range, value: "8".to_owned() },
                    BrowserFillField { element_ref: r_date, value: "2026-06-15".to_owned() },
                ],
            })
            .unwrap();
        assert!(ok_constrained.ok && ok_constrained.completed_count == Some(3), "{ok_constrained:?}");

        // 7b. `m-5920` P1 #4: `<input type="range" step="2" value="3">` without `min` sets step base
        //     from `value` attribute -> rejects "8" in preflight (0 writes) and accepts "7"!
        let _ = std::fs::write(&log_path, "");
        let open7c = session
            .perform(&BrowserAction::Open {
                url: "http://127.0.0.1:4200/form".to_owned(),
                viewport: None,
                color_scheme: None,
            })
            .unwrap();
        let ra = ref_for(&open7c.observation, "\"First\"");
        let r_odd = ref_for(&open7c.observation, "\"OddStep\"");
        let bad_even = session
            .perform(&BrowserAction::FillFields {
                fields: vec![
                    BrowserFillField { element_ref: ra.clone(), value: "first".to_owned() },
                    BrowserFillField { element_ref: r_odd.clone(), value: "8".to_owned() },
                ],
            })
            .unwrap();
        assert!(
            !bad_even.ok && bad_even.completed_count == Some(0) && bad_even.failed_index == Some(1),
            "{bad_even:?}"
        );
        assert_eq!(bad_even.field_results.as_ref().unwrap()[1].reason.as_deref(), Some("invalid_fill_value"));
        assert_eq!(fill_count(), 0, "range step=2 value=3 without min must reject 8 in preflight with 0 writes");
        let ok_odd = session
            .perform(&BrowserAction::FillFields {
                fields: vec![
                    BrowserFillField { element_ref: ra, value: "first".to_owned() },
                    BrowserFillField { element_ref: r_odd, value: "7".to_owned() },
                ],
            })
            .unwrap();
        assert!(ok_odd.ok && ok_odd.completed_count == Some(2), "{ok_odd:?}");

        // 7c. `m-5920` P0 #2: truncated edit echoes (maxLength=20 and maxLength=6) into title & body
        //     MUST be scrubbed via observedSlice + bare prefix without returning raw values over RPC!
        for (trunc_mode, banned) in [("truncate-20-echo-f9", "ABCDEFGHIJKL"), ("truncate-6-echo-f9", "ABCDEF")] {
            set_mode(trunc_mode);
            let open_t = session
                .perform(&BrowserAction::Open {
                    url: "http://127.0.0.1:4200/form".to_owned(),
                    viewport: None,
                    color_scheme: None,
                })
                .unwrap();
            let ra = ref_for(&open_t.observation, "\"First\"");
            let rb = ref_for(&open_t.observation, "\"SecondText\"");
            let rc = ref_for(&open_t.observation, "\"Code\"");
            let res = session
                .perform(&BrowserAction::FillFields {
                    fields: vec![
                        BrowserFillField { element_ref: ra, value: "first".to_owned() },
                        BrowserFillField { element_ref: rb, value: long_62.to_owned() },
                        BrowserFillField { element_ref: rc, value: "ABCD".to_owned() },
                    ],
                })
                .unwrap();
            assert!(!res.ok && res.completed_count == Some(1) && res.failed_index == Some(1), "{trunc_mode}: {res:?}");
            assert_eq!(res.field_results.as_ref().unwrap()[1].reason.as_deref(), Some("fill_not_applied"));
            let wire = serde_json::to_string(&res).unwrap();
            assert!(!wire.contains(banned), "{trunc_mode} leaked {banned}: {wire}");
        }

        // 8. `m-5903` P1 #5: (a) overlay injected on B.focus() stops at B (`overlay_occluded`)
        //    before filling B or C; (b) dynamic maxlength failure after A filled MUST NOT say
        //    "no fields were modified".
        set_mode("overlay-on-focus-f2");
        let _ = std::fs::write(&log_path, "");
        let open8a = session
            .perform(&BrowserAction::Open {
                url: "http://127.0.0.1:4200/form".to_owned(),
                viewport: None,
                color_scheme: None,
            })
            .unwrap();
        let ra = ref_for(&open8a.observation, "\"First\"");
        let rb = ref_for(&open8a.observation, "\"Qty\"");
        let rc = ref_for(&open8a.observation, "\"Code\"");
        let focus_ov = session
            .perform(&BrowserAction::FillFields {
                fields: vec![
                    BrowserFillField { element_ref: ra, value: "first".to_owned() },
                    BrowserFillField { element_ref: rb, value: "42".to_owned() },
                    BrowserFillField { element_ref: rc, value: "ABCD".to_owned() },
                ],
            })
            .unwrap();
        assert!(
            !focus_ov.ok && focus_ov.completed_count == Some(1) && focus_ov.failed_index == Some(1),
            "{focus_ov:?}"
        );
        assert_eq!(focus_ov.field_results.as_ref().unwrap()[1].reason.as_deref(), Some("overlay_occluded"));
        assert_eq!(focus_ov.field_results.as_ref().unwrap()[2].status, BrowserFillFieldStatus::Skipped);
        assert_eq!(fill_count(), 1, "overlay injected on B.focus() must stop BEFORE filling B or C");

        set_mode("shrink-maxlen-f3-on-f1");
        let _ = std::fs::write(&log_path, "");
        let open8b = session
            .perform(&BrowserAction::Open {
                url: "http://127.0.0.1:4200/form".to_owned(),
                viewport: None,
                color_scheme: None,
            })
            .unwrap();
        let ra = ref_for(&open8b.observation, "\"First\"");
        let rc = ref_for(&open8b.observation, "\"Code\"");
        let dyn_ml = session
            .perform(&BrowserAction::FillFields {
                fields: vec![
                    BrowserFillField { element_ref: ra, value: "first".to_owned() },
                    BrowserFillField { element_ref: rc, value: "ABCD".to_owned() },
                ],
            })
            .unwrap();
        assert!(!dyn_ml.ok && dyn_ml.completed_count == Some(1) && dyn_ml.failed_index == Some(1), "{dyn_ml:?}");
        assert_eq!(dyn_ml.field_results.as_ref().unwrap()[1].reason.as_deref(), Some("maxlength_exceeded"));
        assert!(
            !dyn_ml.observation.to_ascii_lowercase().contains("no fields were modified"),
            "dynamic mid-batch maxlength error must NOT claim no fields were modified: {}",
            dyn_ml.observation
        );

        // 9. `T-1890`: Combined concurrent-failure precedence across all 3 phases:
        //    - read-only preflight: probe -> maxLength -> occlusion
        //    - post-hover stability: probe -> occlusion -> maxLength
        //    - execution (pre-focus v1 & post-focus vAfterFocus): occlusion -> probe -> maxLength
        let combined_cases: &[(&str, bool, &str, &str, usize, usize, &str)] = &[
            ("ro-maxlen-and-overlay-f3", false, "\"Code\"", "ABCD", 0, 0, "maxlength_exceeded"),
            ("ro-probe-and-overlay-range", false, "\"Rating\"", "7", 0, 0, "invalid_fill_value"),
            ("hover-maxlen-and-overlay-f3", false, "\"Code\"", "ABCD", 0, 0, "overlay_occluded"),
            ("hover-range-step2-and-overlay", false, "\"Rating\"", "3", 0, 0, "invalid_fill_value"),
            ("focus-maxlen-and-overlay-f3", false, "\"Code\"", "ABCD", 0, 0, "overlay_occluded"),
            ("focus-range-step2-and-overlay", false, "\"Rating\"", "3", 0, 0, "overlay_occluded"),
            ("f1-maxlen-and-overlay-f3", true, "\"Code\"", "ABCD", 1, 1, "overlay_occluded"),
            ("f1-range-step2-and-overlay", true, "\"Rating\"", "3", 1, 1, "overlay_occluded"),
        ];
        for &(mode, with_first, label, val, expected_completed, expected_failed_idx, expected_reason) in combined_cases
        {
            set_mode(mode);
            let _ = std::fs::write(&log_path, "");
            let open9 = session
                .perform(&BrowserAction::Open {
                    url: "http://127.0.0.1:4200/form".to_owned(),
                    viewport: None,
                    color_scheme: None,
                })
                .unwrap();
            let mut fields = Vec::new();
            if with_first {
                fields.push(BrowserFillField {
                    element_ref: ref_for(&open9.observation, "\"First\""),
                    value: "first".to_owned(),
                });
            }
            fields.push(BrowserFillField { element_ref: ref_for(&open9.observation, label), value: val.to_owned() });
            let res = session.perform(&BrowserAction::FillFields { fields }).unwrap();
            assert!(
                !res.ok
                    && res.completed_count == Some(expected_completed as u32)
                    && res.failed_index == Some(expected_failed_idx as u32),
                "{mode}: {res:?}"
            );
            assert_eq!(
                res.field_results.as_ref().unwrap()[expected_failed_idx].reason.as_deref(),
                Some(expected_reason),
                "{mode}: unexpected field_results reason: {res:?}"
            );
            assert_eq!(
                res.failure.as_ref().map(|f| f.failing_step.as_str()),
                Some(format!("fillFields[{expected_failed_idx}]: {expected_reason}").as_str()),
                "{mode}: unexpected failing_step: {res:?}"
            );
            assert_eq!(fill_count(), expected_completed, "{mode}: unexpected write count");
        }

        let _ = session.close(2_000);
    }

    #[test]
    fn disposable_only_mock_keychain_flag_enforced_across_all_three_launch_modes() {
        let Some(node_bin) = crate::found::program(&Env::from_process(), "node") else {
            eprintln!("node is not installed: disposable mock keychain test skipped");
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let profile_dir = browser_root.join("host-profile");
        let log_path = tmp.path().join("launch-opts.jsonl");
        let manual_args_log = tmp.path().join("manual-args.txt");
        let fake_chromium = tmp.path().join("fake-chromium.sh");
        std::fs::write(
            &fake_chromium,
            format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 0\n", manual_args_log.display()),
        )
        .unwrap();
        std::fs::set_permissions(&fake_chromium, std::fs::Permissions::from_mode(0o755)).unwrap();

        let stub_playwright = tmp.path().join("stub-pw-flags.mjs");
        std::fs::write(
            &stub_playwright,
            format!(
                r##"import fs from "node:fs";
const LOG = {log_path};
function record(entry) {{
  fs.appendFileSync(LOG, JSON.stringify(entry) + "\n");
}}
function makePage() {{
  return {{
    on() {{}},
    isClosed() {{ return false; }},
    url() {{ return "about:blank"; }},
    async title() {{ return ""; }},
    async close() {{}},
    async evaluate() {{ return {{ items: [], textPreview: "" }}; }},
  }};
}}
export const chromium = {{
  async launch(opts) {{
    record({{ op: "launch", opts }});
    return {{
      async newContext() {{
        return {{
          async newPage() {{ return makePage(); }},
          async close() {{}},
        }};
      }},
      async close() {{}},
    }};
  }},
  async launchPersistentContext(userDataDir, opts) {{
    record({{ op: "launchPersistentContext", userDataDir, opts }});
    return {{
      pages() {{ return []; }},
      async newPage() {{ return makePage(); }},
      async close() {{}},
    }};
  }},
}};
export default {{ chromium }};
"##,
                log_path = serde_json::to_string(&log_path.to_string_lossy().into_owned()).unwrap(),
            ),
        )
        .unwrap();

        let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("PATH", "/usr/bin:/bin")]);
        let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root),
            node_override: Some(node_bin),
            executable_override: Some(fake_chromium),
            playwright_module_override: Some(stub_playwright),
            disable_vendor_discovery: true,
            skip_revision_check_for_tests: true,
            ..PlaywrightEngineConfig::default()
        });

        // 1. Disposable session MUST pass `--use-mock-keychain`, keep sandbox ON, and strip `--no-sandbox` & `--password-store=basic`.
        let disp = engine
            .start_in_env(
                BrowserLaunchRequest {
                    mode: BrowserLaunchMode::Disposable,
                    session_key: "disp-keychain-1".to_owned(),
                    profile_dir: None,
                    url: None,
                },
                &env,
                None,
            )
            .unwrap();
        let _ = disp.close(2_000);

        // 2. ControlledPersistent session MUST strip `--use-mock-keychain`, `--password-store=basic`, and `--no-sandbox`.
        let ctrl = engine
            .start_in_env(
                BrowserLaunchRequest {
                    mode: BrowserLaunchMode::ControlledPersistent,
                    session_key: "ctrl-keychain-1".to_owned(),
                    profile_dir: Some(profile_dir.clone()),
                    url: None,
                },
                &env,
                None,
            )
            .unwrap();
        let _ = ctrl.close(2_000);

        // 3. ManualOnly session MUST NEVER pass `--use-mock-keychain`, `--password-store=basic`, or `--no-sandbox`.
        let manual = engine
            .start_in_env(
                BrowserLaunchRequest {
                    mode: BrowserLaunchMode::ManualOnly,
                    session_key: "manual-keychain-1".to_owned(),
                    profile_dir: Some(profile_dir),
                    url: Some("https://example.test/login".to_owned()),
                },
                &env,
                None,
            )
            .unwrap();
        assert_eq!(manual.wait_clean_exit(2_000).unwrap(), CleanExitStatus::CleanZero);
        let _ = manual.close(2_000);

        let calls: Vec<serde_json::Value> = std::fs::read_to_string(&log_path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let disp_opts = calls.iter().find(|c| c["op"] == "launch").expect("disposable launch recorded");
        assert_eq!(disp_opts["opts"]["chromiumSandbox"], true);
        assert_eq!(disp_opts["opts"]["handleSIGINT"], false);
        assert_eq!(disp_opts["opts"]["handleSIGTERM"], false);
        assert_eq!(disp_opts["opts"]["handleSIGHUP"], false);
        let disp_args: Vec<&str> =
            disp_opts["opts"]["args"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
        let disp_ignore: Vec<&str> =
            disp_opts["opts"]["ignoreDefaultArgs"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
        assert!(disp_args.contains(&"--use-mock-keychain"), "disposable must pass --use-mock-keychain: {disp_args:?}");
        assert!(!disp_args.contains(&"--no-sandbox"), "disposable must keep sandbox ON: {disp_args:?}");
        assert!(!disp_args.contains(&"--password-store=basic"), "{disp_args:?}");
        assert!(
            !disp_ignore.contains(&"--use-mock-keychain"),
            "disposable must allow --use-mock-keychain: {disp_ignore:?}"
        );
        assert!(disp_ignore.contains(&"--password-store=basic"), "{disp_ignore:?}");
        assert!(disp_ignore.contains(&"--no-sandbox"), "{disp_ignore:?}");

        let ctrl_opts =
            calls.iter().find(|c| c["op"] == "launchPersistentContext").expect("controlledPersistent launch recorded");
        assert_eq!(ctrl_opts["opts"]["chromiumSandbox"], true);
        assert_eq!(ctrl_opts["opts"]["handleSIGINT"], false);
        assert_eq!(ctrl_opts["opts"]["handleSIGTERM"], false);
        assert_eq!(ctrl_opts["opts"]["handleSIGHUP"], false);
        let ctrl_args: Vec<&str> =
            ctrl_opts["opts"]["args"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
        let ctrl_ignore: Vec<&str> =
            ctrl_opts["opts"]["ignoreDefaultArgs"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
        for forbidden in ["--use-mock-keychain", "--password-store=basic", "--no-sandbox"] {
            assert!(!ctrl_args.contains(&forbidden), "controlledPersistent args leaked {forbidden}: {ctrl_args:?}");
            assert!(ctrl_ignore.contains(&forbidden), "controlledPersistent must strip {forbidden}: {ctrl_ignore:?}");
        }

        let manual_argv = std::fs::read_to_string(&manual_args_log).unwrap();
        for forbidden in ["--use-mock-keychain", "--password-store=basic", "--no-sandbox"] {
            assert!(!manual_argv.contains(forbidden), "ManualOnly argv leaked {forbidden}: {manual_argv}");
        }
    }

    #[test]
    fn node_version_ge_20_npm_discovery_and_exact_browsers_json_revision_matching() {
        use cf_proto::{BrowserRuntimeState, PersistentBrowserKind};

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let bin_dir = tmp.path().join("bin");
        let node_only_dir = tmp.path().join("node-only");
        let browser_root = home.join(".consensflow4/browser");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&node_only_dir).unwrap();

        let fake_node = node_only_dir.join("node");
        std::fs::write(&fake_node, "#!/bin/sh\necho v18.19.0\n").unwrap();
        std::fs::set_permissions(&fake_node, std::fs::Permissions::from_mode(0o755)).unwrap();

        let env = Env::from_pairs([
            ("HOME", home.to_string_lossy().as_ref()),
            ("PATH", bin_dir.to_string_lossy().as_ref()),
            ("CF4_BROWSER_NODE", fake_node.to_string_lossy().as_ref()),
            ("CF4_BROWSER_DISABLE_VENDOR_DISCOVERY", "1"),
        ]);
        let engine = PlaywrightLibraryEngine::new();

        // 1. Node < 20 MUST be rejected!
        let probe_old = engine.probe_in_env(&env);
        assert!(!probe_old.available, "Node 18 must be rejected: {probe_old:?}");
        let st_old = engine.runtime_status_in_env(&env, false);
        assert_eq!(st_old.state, BrowserRuntimeState::MissingNode, "{st_old:?}");
        assert!(!st_old.can_auto_provision);
        assert_eq!(st_old.pinned_playwright_version, PINNED_PLAYWRIGHT_VERSION);
        assert!(st_old.manual_prerequisite.as_deref().unwrap_or("").contains("20"), "{st_old:?}");
        assert!(
            !st_old.detail.as_deref().unwrap_or("").contains("npm install playwright-core")
                && !st_old.manual_prerequisite.as_deref().unwrap_or("").contains("npm install playwright-core"),
            "must never emit raw npm install playwright-core command: {st_old:?}"
        );

        // 2. Upgrade fake node to v20.11.0 (different byte length -> cache refreshes!) without npm -> MissingNpm.
        std::fs::write(&fake_node, "#!/bin/sh\n# upgraded to Node 20\necho v20.11.0\n").unwrap();
        std::fs::set_permissions(&fake_node, std::fs::Permissions::from_mode(0o755)).unwrap();
        let st_no_npm = engine.runtime_status_in_env(&env, false);
        assert_eq!(st_no_npm.state, BrowserRuntimeState::MissingNpm, "{st_no_npm:?}");
        assert!(!st_no_npm.can_auto_provision);
        assert!(st_no_npm.manual_prerequisite.as_deref().unwrap_or("").contains("npm"), "{st_no_npm:?}");
        assert!(!st_no_npm.manual_prerequisite.as_deref().unwrap_or("").contains("npm install playwright-core"));

        // 3. Add `npm` as sibling of `node` (not on PATH!) -> discovered -> MissingRuntime with can_auto_provision = true.
        let sibling_npm = node_only_dir.join("npm");
        std::fs::write(&sibling_npm, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&sibling_npm, std::fs::Permissions::from_mode(0o755)).unwrap();
        let st_missing_rt = engine.runtime_status_in_env(&env, false);
        assert_eq!(st_missing_rt.state, BrowserRuntimeState::MissingRuntime, "{st_missing_rt:?}");
        assert!(st_missing_rt.can_auto_provision);
        assert!(st_missing_rt.manual_prerequisite.is_none());

        // 4. Add `playwright-core` with `package.json` 1.66.0 & `browsers.json` requiring chromium rev 1259.
        let pw_dir = browser_root.join("runtime/node_modules/playwright-core");
        std::fs::create_dir_all(&pw_dir).unwrap();
        std::fs::write(pw_dir.join("index.mjs"), "export default {};\n").unwrap();
        std::fs::write(pw_dir.join("package.json"), r#"{"name":"playwright-core","version":"1.66.0"}"#).unwrap();
        std::fs::write(
            pw_dir.join("browsers.json"),
            r#"{"browsers":[{"name":"chromium","revision":"1259"},{"name":"chromium-headless-shell","revision":"1259"}]}"#,
        )
        .unwrap();
        let st_missing_browser = engine.runtime_status_in_env(&env, false);
        assert_eq!(st_missing_browser.state, BrowserRuntimeState::MissingBrowser, "{st_missing_browser:?}");
        assert!(st_missing_browser.can_auto_provision);
        assert_eq!(st_missing_browser.installed_playwright_version.as_deref(), Some("1.66.0"));
        assert_eq!(st_missing_browser.expected_chromium_revision.as_deref(), Some("1259"));
        assert_eq!(st_missing_browser.installed_chromium_revision, None);
        assert_eq!(st_missing_browser.persistent_browser_kind, PersistentBrowserKind::Unavailable);

        // 5. Install ONLY an incompatible newer revision `chromium-1300` -> RevisionMismatch (MUST NOT accept!).
        let _incompatible = create_fake_cft_revision(&browser_root.join("browsers"), "1300");
        let probe_mismatch = engine.probe_in_env(&env);
        assert!(!probe_mismatch.available, "incompatible revision must fail probe: {probe_mismatch:?}");
        let st_mismatch = engine.runtime_status_in_env(&env, false);
        assert_eq!(st_mismatch.state, BrowserRuntimeState::RevisionMismatch, "{st_mismatch:?}");
        assert!(st_mismatch.can_auto_provision);
        assert_eq!(st_mismatch.expected_chromium_revision.as_deref(), Some("1259"));
        assert_eq!(st_mismatch.installed_chromium_revision.as_deref(), Some("1300"));

        // 6. Add exact matching revision `chromium-1259` alongside `chromium-1300` -> matches 1259 (NOT 1300)!
        let _exact = create_fake_cft_revision(&browser_root.join("browsers"), "1259");
        let probe_exact = engine.probe_in_env(&env);
        assert!(probe_exact.available, "{probe_exact:?}");
        assert_eq!(probe_exact.browser_version.as_deref(), Some("chromium-rev-1259"));
        let st_ready = engine.runtime_status_in_env(&env, true);
        assert_eq!(st_ready.state, BrowserRuntimeState::Ready, "{st_ready:?}");
        assert!(!st_ready.can_auto_provision);
        assert!(st_ready.disposable_verified);
        assert_eq!(st_ready.installed_playwright_version.as_deref(), Some("1.66.0"));
        assert_eq!(st_ready.expected_chromium_revision.as_deref(), Some("1259"));
        assert_eq!(st_ready.installed_chromium_revision.as_deref(), Some("1259"));
        assert_eq!(st_ready.persistent_browser_kind, PersistentBrowserKind::CftTrustedOnly);
    }

    #[test]
    fn g1_vendor_signed_selection_binding_pairing_and_missing_bound_binary_refusal() {
        use cf_proto::PersistentBrowserKind;

        let Some(node_bin) = crate::found::program(&Env::from_process(), "node") else {
            eprintln!("node is not installed: G1 vendor-signed selection test skipped");
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let pw_dir = browser_root.join("runtime/node_modules/playwright-core");
        std::fs::create_dir_all(&pw_dir).unwrap();
        let log_path = tmp.path().join("g1-pw-calls.jsonl");
        let vendor_args_log = tmp.path().join("vendor-manual-args.txt");

        // Install stub playwright-core (recording exact executablePath on Disposable & ControlledPersistent).
        std::fs::write(pw_dir.join("package.json"), r#"{"name":"playwright-core","version":"1.66.0"}"#).unwrap();
        std::fs::write(pw_dir.join("browsers.json"), r#"{"browsers":[{"name":"chromium","revision":"1259"}]}"#)
            .unwrap();
        std::fs::write(
            pw_dir.join("index.mjs"),
            format!(
                r##"import fs from "node:fs";
const LOG = {log_path};
function record(entry) {{ fs.appendFileSync(LOG, JSON.stringify(entry) + "\n"); }}
function makePage() {{
  return {{
    on() {{}}, isClosed() {{ return false; }}, url() {{ return "about:blank"; }},
    async title() {{ return ""; }}, async close() {{}},
    async evaluate() {{ return {{ items: [], textPreview: "" }}; }},
  }};
}}
export const chromium = {{
  async launch(opts) {{
    record({{ op: "launch", executablePath: opts.executablePath }});
    return {{
      async newContext() {{ return {{ async newPage() {{ return makePage(); }}, async close() {{}} }}; }},
      async close() {{}},
    }};
  }},
  async launchPersistentContext(userDataDir, opts) {{
    record({{ op: "launchPersistentContext", userDataDir, executablePath: opts.executablePath }});
    return {{
      pages() {{ return []; }},
      async newPage() {{ return makePage(); }},
      async close() {{}},
    }};
  }},
}};
export default {{ chromium }};
"##,
                log_path = serde_json::to_string(&log_path.to_string_lossy().into_owned()).unwrap(),
            ),
        )
        .unwrap();

        let cft_bin = create_fake_cft_revision(&browser_root.join("browsers"), "1259");
        let vendor_bin = tmp.path().join("mock-google-chrome");
        let vendor_args_tmp = tmp.path().join("vendor-args.tmp");
        let vendor_done = tmp.path().join("vendor-manual.done");
        std::fs::write(
            &vendor_bin,
            format!(
                "#!/bin/sh\ntrap 'exit 0' TERM\nprintf '%s\\n' \"$@\" > '{}'\nmv '{}' '{}'\nfor a in \"$@\"; do\n  case \"$a\" in\n    --user-data-dir=*) d=\"${{a#--user-data-dir=}}\"; mkdir -p \"$d\"; printf '{{\"os_crypt\":{{\"encrypted_key\":\"mock\"}}}}\\n' > \"$d/Local State.tmp\"; mv \"$d/Local State.tmp\" \"$d/Local State\" ;;\n  esac\ndone\n: > '{}'\nexit 0\n",
                vendor_args_tmp.display(),
                vendor_args_tmp.display(),
                vendor_args_log.display(),
                vendor_done.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&vendor_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
            ("TERM_PROGRAM", "iTerm.app"),
        ]);
        let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root.clone()),
            node_override: Some(node_bin),
            vendor_browser_override: Some(vendor_bin.clone()),
            trust_vendor_override_for_tests: true,
            ..PlaywrightEngineConfig::default()
        });
        let svc =
            BrowserService::with_engine(Arc::new(engine)).with_env(env.clone()).with_browser_root(browser_root.clone());
        let identity = test_identity("macos");
        let proj = test_project(1, "g1-vendor");
        let worker = test_worker(11, 1, "w1", Some(1));

        // 1. Both BrowserRuntimeStatusView and BrowserAuthSessionView surface VendorSigned + Google Chrome + isolated profile notice!
        let rt_status = svc.runtime_status_in_env(&env, false);
        assert_eq!(rt_status.persistent_browser_kind, PersistentBrowserKind::VendorSigned, "{rt_status:?}");
        assert_eq!(rt_status.persistent_browser_label.as_deref(), Some("Google Chrome"));
        assert!(
            rt_status.persistent_browser_notice.as_deref().unwrap_or("").contains("isolated host profile"),
            "{rt_status:?}"
        );
        let HostResponse::BrowserAuth { session: auth_status } =
            svc.handle_host_request(HostRequest::BrowserAuthStatus, &identity, &env, None)
        else {
            panic!("expected BrowserAuth");
        };
        assert_eq!(auth_status.persistent_browser_kind, Some(PersistentBrowserKind::VendorSigned));
        assert_eq!(auth_status.persistent_browser_label.as_deref(), Some("Google Chrome"));
        assert!(auth_status.persistent_browser_notice.as_deref().unwrap_or("").contains("isolated host profile"));

        // 2. Disposable (`Isolated`) MUST STILL use CF4-managed CfT (NOT vendor Chrome!).
        let _ = svc
            .handle_board_call(
                &worker,
                &proj,
                BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
            )
            .unwrap();

        // 3. ManualOnly -> Resume -> ControlledPersistent MUST pair strictly on `vendor_bin` via `.cf4-browser-binding.json`!
        let opened = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &identity,
            &env,
            None,
        );
        assert!(
            matches!(opened, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
            "{opened:?}"
        );
        let vendor_deadline = Instant::now() + Duration::from_secs(5);
        while !vendor_done.exists() && Instant::now() < vendor_deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(vendor_done.exists(), "mock vendor browser must finish initializing profile");
        let resumed = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(resumed, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated),
            "{resumed:?}"
        );

        let binding_path = browser_root.join("host-profile/.cf4-browser-binding.json");
        assert!(binding_path.is_file(), "binding metadata file must exist after ManualOnly");
        let binding_json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&binding_path).unwrap()).unwrap();
        assert_eq!(binding_json["kind"], "vendorSigned");
        assert_eq!(binding_json["executablePath"], vendor_bin.to_string_lossy().as_ref());
        assert_eq!(binding_json["productLabel"], "Google Chrome");

        let vendor_manual_argv = std::fs::read_to_string(&vendor_args_log).unwrap();
        assert!(
            vendor_manual_argv.contains(&format!("--user-data-dir={}", browser_root.join("host-profile").display())),
            "{vendor_manual_argv}"
        );

        let _ = svc
            .handle_board_call(
                &worker,
                &proj,
                BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
            )
            .unwrap();
        let _ = svc.stop_all_sessions();

        let calls: Vec<serde_json::Value> =
            std::fs::read_to_string(&log_path).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let disp_call = calls.iter().find(|c| c["op"] == "launch").expect("disposable launch");
        assert_eq!(
            disp_call["executablePath"].as_str(),
            Some(cft_bin.to_string_lossy().as_ref()),
            "Disposable must always use CfT: {disp_call:?}"
        );
        let ctrl_call = calls.iter().find(|c| c["op"] == "launchPersistentContext").expect("controlled launch");
        assert_eq!(
            ctrl_call["executablePath"].as_str(),
            Some(vendor_bin.to_string_lossy().as_ref()),
            "ControlledPersistent must reuse the exact ManualOnly vendor binary: {ctrl_call:?}"
        );

        // 4. Delete the previously bound vendor binary -> MUST refuse without silently mixing incompatible CfT profile!
        std::fs::remove_file(&vendor_bin).unwrap();
        let HostResponse::BrowserAuth { session: missing_bin_status } =
            svc.handle_host_request(HostRequest::BrowserAuthStatus, &identity, &env, None)
        else {
            panic!("expected BrowserAuth");
        };
        assert_eq!(missing_bin_status.persistent_browser_kind, Some(PersistentBrowserKind::Unavailable));
        let resume_missing_bin = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(resume_missing_bin, HostResponse::Error { ref code, .. } if code == "browser-unavailable"),
            "missing bound binary must refuse Resume cleanly: {resume_missing_bin:?}"
        );

        // 5. BrowserAuthClear cleans up host-profile + `.cf4-browser-binding.json` -> recovers cleanly to CftTrustedOnly!
        let cleared = svc.handle_host_request(HostRequest::BrowserAuthClear, &identity, &env, None);
        assert!(
            matches!(cleared, HostResponse::BrowserAuth { ref session }
                if session.state == BrowserAuthState::Idle
                && session.persistent_browser_kind == Some(PersistentBrowserKind::CftTrustedOnly)
                && session.persistent_browser_label.as_deref() == Some("Chrome for Testing")
            ),
            "after Clear without vendor binary, status must cleanly fall back to CftTrustedOnly: {cleared:?}"
        );
        assert!(!binding_path.exists());
    }

    #[test]
    fn g1_host_without_vendor_browser_falls_back_to_cft_trusted_only_with_disclosure() {
        use cf_proto::PersistentBrowserKind;

        let Some(node_bin) = crate::found::program(&Env::from_process(), "node") else {
            eprintln!("node is not installed: G1 CftTrustedOnly fallback test skipped");
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let pw_dir = browser_root.join("runtime/node_modules/playwright-core");
        std::fs::create_dir_all(&pw_dir).unwrap();
        let log_path = tmp.path().join("cft-fallback-calls.jsonl");
        std::fs::write(pw_dir.join("package.json"), r#"{"name":"playwright-core","version":"1.66.0"}"#).unwrap();
        std::fs::write(pw_dir.join("browsers.json"), r#"{"browsers":[{"name":"chromium","revision":"1259"}]}"#)
            .unwrap();
        std::fs::write(
            pw_dir.join("index.mjs"),
            format!(
                r##"import fs from "node:fs";
const LOG = {log_path};
function makePage() {{
  return {{
    on() {{}}, isClosed() {{ return false; }}, url() {{ return "about:blank"; }},
    async title() {{ return ""; }}, async close() {{}},
    async evaluate() {{ return {{ items: [], textPreview: "" }}; }},
  }};
}}
export const chromium = {{
  async launchPersistentContext(userDataDir, opts) {{
    fs.appendFileSync(LOG, JSON.stringify({{ op: "launchPersistentContext", userDataDir, executablePath: opts.executablePath }}) + "\n");
    return {{ pages() {{ return []; }}, async newPage() {{ return makePage(); }}, async close() {{}} }};
  }},
}};
export default {{ chromium }};
"##,
                log_path = serde_json::to_string(&log_path.to_string_lossy().into_owned()).unwrap(),
            ),
        )
        .unwrap();

        let cft_bin = create_fake_cft_revision(&browser_root.join("browsers"), "1259");
        let env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
            ("TERM_PROGRAM", "iTerm.app"),
            ("CF4_BROWSER_DISABLE_VENDOR_DISCOVERY", "1"),
        ]);
        let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root.clone()),
            node_override: Some(node_bin),
            ..PlaywrightEngineConfig::default()
        });
        let svc =
            BrowserService::with_engine(Arc::new(engine)).with_env(env.clone()).with_browser_root(browser_root.clone());
        let identity = test_identity("macos");
        let proj = test_project(1, "cft-fallback");
        let worker = test_worker(12, 1, "w1", Some(1));

        let expected_notice = "Using Chrome for Testing (trusted content only; no vendor auto-updates). Install a signed production browser (Chrome, Edge, or Brave) on this host for general real-account browsing.";
        let rt_status = svc.runtime_status_in_env(&env, false);
        assert_eq!(rt_status.persistent_browser_kind, PersistentBrowserKind::CftTrustedOnly);
        assert_eq!(rt_status.persistent_browser_label.as_deref(), Some("Chrome for Testing"));
        assert_eq!(rt_status.persistent_browser_notice.as_deref(), Some(expected_notice));

        let HostResponse::BrowserAuth { session: auth_status } =
            svc.handle_host_request(HostRequest::BrowserAuthStatus, &identity, &env, None)
        else {
            panic!("expected BrowserAuth");
        };
        assert_eq!(auth_status.persistent_browser_kind, Some(PersistentBrowserKind::CftTrustedOnly));
        assert_eq!(auth_status.persistent_browser_label.as_deref(), Some("Chrome for Testing"));
        assert_eq!(auth_status.persistent_browser_notice.as_deref(), Some(expected_notice));

        let _ = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &identity,
            &env,
            None,
        );
        let cft_state = browser_root.join("host-profile").join("Local State");
        let cft_deadline = Instant::now() + Duration::from_secs(5);
        while !cft_state.exists() && Instant::now() < cft_deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(cft_state.exists(), "fake CfT manual browser must finish initializing Local State");
        let resumed = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(resumed, HostResponse::BrowserAuth { ref session }
                if session.state == BrowserAuthState::Authenticated
                && session.persistent_browser_kind == Some(PersistentBrowserKind::CftTrustedOnly)
            ),
            "{resumed:?}"
        );
        let _ = svc
            .handle_board_call(
                &worker,
                &proj,
                BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
            )
            .unwrap();
        let _ = svc.stop_all_sessions();

        let binding: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(browser_root.join("host-profile/.cf4-browser-binding.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(binding["kind"], "cftTrustedOnly");
        assert_eq!(binding["executablePath"], cft_bin.to_string_lossy().as_ref());

        let call: serde_json::Value =
            serde_json::from_str(std::fs::read_to_string(&log_path).unwrap().lines().next().unwrap()).unwrap();
        assert_eq!(call["executablePath"].as_str(), Some(cft_bin.to_string_lossy().as_ref()));
    }

    #[test]
    fn manual_browser_stderr_credential_store_failure_refuses_resume_with_browser_storage_unavailable() {
        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let identity = test_identity("macos");
        let env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
            ("TERM_PROGRAM", "iTerm.app"),
        ]);

        // Fake manual browser prints an OSCrypt failure line containing a secret URL canary and exits 0!
        let fake_manual = tmp.path().join("manual-oscrypt-fail.sh");
        std::fs::write(
            &fake_manual,
            "#!/bin/sh\necho '[1:2:ERROR:os_crypt_mac.mm(88)] Encryption is not available (CANARY_STDERR_SECRET https://vault.test/?token=CANARY999)' >&2\nexit 0\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake_manual, std::fs::Permissions::from_mode(0o755)).unwrap();
        let dummy_adapter = tmp.path().join("dummy-adapter.sh");
        std::fs::write(&dummy_adapter, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&dummy_adapter, std::fs::Permissions::from_mode(0o755)).unwrap();

        let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root.clone()),
            node_override: Some(PathBuf::from("/bin/sh")),
            adapter_script_override: Some(dummy_adapter.clone()),
            executable_override: Some(fake_manual),
            disable_vendor_discovery: true,
            ..PlaywrightEngineConfig::default()
        });
        let svc =
            BrowserService::with_engine(Arc::new(engine)).with_env(env.clone()).with_browser_root(browser_root.clone());

        let opened = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &identity,
            &env,
            None,
        );
        assert!(
            matches!(opened, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
            "{opened:?}"
        );

        let resume = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        match &resume {
            HostResponse::Error { code, message } => {
                assert_eq!(code, "browser-storage-unavailable", "{resume:?}");
                assert!(!message.contains("CANARY_STDERR_SECRET"), "raw stderr leaked: {message}");
                assert!(!message.contains("CANARY999"), "raw stderr token leaked: {message}");
            }
            other => panic!("expected browser-storage-unavailable error, got {other:?}"),
        }

        // State MUST be Stopped (NEVER Authenticated!), and retrying Resume MUST STILL fail!
        let status = svc.handle_host_request(HostRequest::BrowserAuthStatus, &identity, &env, None);
        assert!(
            matches!(status, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Stopped),
            "{status:?}"
        );
        let retry_resume = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(retry_resume, HostResponse::Error { ref code, .. } if code == "browser-handover-interrupted"),
            "retry after credential-store failure must stay refused: {retry_resume:?}"
        );

        // Also prove unwritable persistent profile directory fails Resume with `browser-storage-unavailable`!
        let browser_root_ro = tmp.path().join("browser-ro");
        let clean_ro_done = tmp.path().join("manual-clean.done");
        let clean_manual = tmp.path().join("manual-clean.sh");
        std::fs::write(
            &clean_manual,
            format!(
                "#!/bin/sh\ntrap 'exit 0' TERM\nfor a in \"$@\"; do\n  case \"$a\" in\n    --user-data-dir=*) d=\"${{a#--user-data-dir=}}\"; mkdir -p \"$d\"; printf '{{\"os_crypt\":{{\"encrypted_key\":\"mock\"}}}}\\n' > \"$d/Local State.tmp\"; mv \"$d/Local State.tmp\" \"$d/Local State\" ;;\n  esac\ndone\n: > '{}'\nexit 0\n",
                clean_ro_done.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&clean_manual, std::fs::Permissions::from_mode(0o755)).unwrap();
        let engine_ro = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root_ro.clone()),
            node_override: Some(PathBuf::from("/bin/sh")),
            adapter_script_override: Some(dummy_adapter),
            executable_override: Some(clean_manual),
            disable_vendor_discovery: true,
            ..PlaywrightEngineConfig::default()
        });
        let svc_ro = BrowserService::with_engine(Arc::new(engine_ro))
            .with_env(env.clone())
            .with_browser_root(browser_root_ro.clone());
        let _ = svc_ro.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &identity,
            &env,
            None,
        );
        // Wait for clean_manual to initialize Local State, then make host-profile read-only (`0500`) to simulate storage failure.
        let ro_deadline = Instant::now() + Duration::from_secs(5);
        while !clean_ro_done.exists() && Instant::now() < ro_deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(clean_ro_done.exists(), "clean_manual must finish initializing profile");
        let profile_ro = browser_root_ro.join("host-profile");
        std::fs::set_permissions(&profile_ro, std::fs::Permissions::from_mode(0o500)).unwrap();
        let ro_resume = svc_ro.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        std::fs::set_permissions(&profile_ro, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            matches!(ro_resume, HostResponse::Error { ref code, .. } if code == "browser-storage-unavailable"),
            "read-only profile storage must refuse Resume with browser-storage-unavailable: {ro_resume:?}"
        );
        let ro_status = svc_ro.handle_host_request(HostRequest::BrowserAuthStatus, &identity, &env, None);
        assert!(
            matches!(ro_status, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Stopped),
            "{ro_status:?}"
        );
    }

    #[test]
    fn choice_b_offline_provisioning_success_busy_refusal_prerequisite_refusal_and_failure_state() {
        use cf_proto::BrowserRuntimeState;

        let Some(real_node) = crate::found::program(&Env::from_process(), "node") else {
            eprintln!("node is not installed: Choice B provisioning test skipped");
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let empty_bin = tmp.path().join("empty-bin");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&empty_bin).unwrap();

        // 1. Prerequisite refusal: missing Node / Node < 20, and missing npm.
        let env_no_node = Env::from_pairs([
            ("HOME", home.to_string_lossy().as_ref()),
            ("PATH", empty_bin.to_string_lossy().as_ref()),
            ("CF4_BROWSER_DISABLE_VENDOR_DISCOVERY", "1"),
        ]);
        let svc_prereq =
            BrowserService::with_engine(Arc::new(PlaywrightLibraryEngine::new())).with_env(env_no_node.clone());
        let err_no_node = svc_prereq.provision_in_env(&env_no_node).unwrap_err();
        assert!(
            matches!(err_no_node, BrowserProvisionError::PrerequisiteMissing(ref m) if m.contains("Node.js 20") && !m.contains("npm install playwright-core")),
            "{err_no_node:?}"
        );

        let node_only_dir = tmp.path().join("node-only");
        std::fs::create_dir_all(&node_only_dir).unwrap();
        let node_wrapper = node_only_dir.join("node");
        std::fs::write(&node_wrapper, format!("#!/bin/sh\nexec '{}' \"$@\"\n", real_node.display())).unwrap();
        std::fs::set_permissions(&node_wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();

        let env_no_npm = Env::from_pairs([
            ("HOME", home.to_string_lossy().as_ref()),
            ("PATH", empty_bin.to_string_lossy().as_ref()),
            ("CF4_BROWSER_NODE", node_wrapper.to_string_lossy().as_ref()),
            ("CF4_BROWSER_DISABLE_VENDOR_DISCOVERY", "1"),
        ]);
        let err_no_npm = svc_prereq.provision_in_env(&env_no_npm).unwrap_err();
        assert!(
            matches!(err_no_npm, BrowserProvisionError::PrerequisiteMissing(ref m) if m.contains("npm") && !m.contains("npm install playwright-core")),
            "{err_no_npm:?}"
        );

        // 2. Full offline Choice B provisioning success via fake `npm` + real `node` + stub `playwright-core`:
        let browser_root = tmp.path().join("prov-success-root");
        let npm_args_log = tmp.path().join("fake-npm-args.txt");
        let cli_args_log = tmp.path().join("fake-cli-args.txt");
        let cft_rel = platform_cft_rel_parts().join("/");
        let fake_npm = tmp.path().join("fake-npm-ok.sh");
        std::fs::write(
            &fake_npm,
            format!(
                r##"#!/bin/sh
set -eu
printf '%s\n' "$@" > '{npm_args_log}'
prefix=""
prev=""
for a in "$@"; do
  if [ "$prev" = "--prefix" ]; then
    prefix="$a"
  fi
  prev="$a"
done
pw_dir="$prefix/node_modules/playwright-core"
mkdir -p "$pw_dir"
cat > "$pw_dir/package.json" <<'EOF'
{{"name":"playwright-core","version":"1.66.0"}}
EOF
cat > "$pw_dir/browsers.json" <<'EOF'
{{"browsers":[{{"name":"chromium","revision":"1259"}}]}}
EOF
cat > "$pw_dir/index.mjs" <<'EOF'
function makePage() {{
  return {{
    on() {{}}, isClosed() {{ return false; }}, url() {{ return "about:blank"; }},
    async title() {{ return ""; }}, async close() {{}},
    async evaluate() {{ return {{ items: [], textPreview: "" }}; }},
  }};
}}
export const chromium = {{
  async launch() {{
    return {{
      async newContext() {{ return {{ async newPage() {{ return makePage(); }}, async close() {{}} }}; }},
      async close() {{}},
    }};
  }},
}};
export default {{ chromium }};
EOF
cat > "$pw_dir/cli.js" <<'EOF'
const fs = require("node:fs");
const path = require("node:path");
fs.writeFileSync({cli_args_log}, JSON.stringify({{ argv: process.argv.slice(2), browsersPath: process.env.PLAYWRIGHT_BROWSERS_PATH }}) + "\n");
console.log("Downloading Chrome for Testing from https://example.invalid/private");
console.log("|■■■■      | 40% of 162.3 MiB");
const deadline = Date.now() + 10000;
while (!fs.existsSync({cli_args_log} + ".release")) {{
  if (Date.now() > deadline) throw new Error("test did not release download");
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20);
}}
const target = path.join(process.env.PLAYWRIGHT_BROWSERS_PATH, "chromium-1259", {cft_rel});
fs.mkdirSync(path.dirname(target), {{ recursive: true }});
fs.writeFileSync(target, "#!/bin/sh\nexit 0\n");
fs.chmodSync(target, 0o755);
EOF
"##,
                npm_args_log = npm_args_log.display(),
                cli_args_log = serde_json::to_string(&cli_args_log.to_string_lossy().into_owned()).unwrap(),
                cft_rel = serde_json::to_string(&cft_rel).unwrap(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_npm, std::fs::Permissions::from_mode(0o755)).unwrap();

        let env_ok = Env::from_pairs([
            ("HOME", home.to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
            ("CF4_BROWSER_DISABLE_VENDOR_DISCOVERY", "1"),
        ]);
        let engine_ok = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env_ok.clone()),
            browser_root_override: Some(browser_root.clone()),
            node_override: Some(real_node.clone()),
            npm_override: Some(fake_npm),
            disable_vendor_discovery: true,
            ..PlaywrightEngineConfig::default()
        });
        let svc_ok = BrowserService::with_engine(Arc::new(engine_ok))
            .with_env(env_ok.clone())
            .with_browser_root(browser_root.clone());

        let pre = svc_ok.runtime_status_in_env(&env_ok, false);
        assert_eq!(pre.state, BrowserRuntimeState::MissingRuntime, "{pre:?}");
        assert!(pre.can_auto_provision);

        let prov_probe = std::thread::scope(|scope| {
            let install = scope.spawn(|| svc_ok.provision_in_env(&env_ok));
            let deadline = Instant::now() + Duration::from_secs(8);
            let progress = loop {
                let status = svc_ok.runtime_status_in_env(&env_ok, false);
                if status.detail.as_deref().is_some_and(|s| s.contains("40%"))
                    || install.is_finished()
                    || Instant::now() >= deadline
                {
                    break status;
                }
                std::thread::sleep(Duration::from_millis(20));
            };
            std::fs::write(cli_args_log.with_extension("txt.release"), "").unwrap();
            let probe = install.join().unwrap().expect("offline provisioning must succeed");
            assert_eq!(progress.state, BrowserRuntimeState::Provisioning, "{progress:?}");
            assert_eq!(progress.detail.as_deref(), Some("Step 2 of 3: Downloading Chrome for Testing (40%)…"));
            probe
        });
        assert!(prov_probe.available, "{prov_probe:?}");
        assert_eq!(prov_probe.browser_version.as_deref(), Some("chromium-rev-1259"));

        let npm_args: Vec<String> =
            std::fs::read_to_string(&npm_args_log).unwrap().lines().map(str::to_owned).collect();
        assert_eq!(
            npm_args,
            vec![
                "install".to_owned(),
                "--prefix".to_owned(),
                browser_root.join("runtime").to_string_lossy().into_owned(),
                "--no-audit".to_owned(),
                "--no-fund".to_owned(),
                "--no-save".to_owned(),
                "--ignore-scripts".to_owned(),
                format!("playwright-core@{PINNED_PLAYWRIGHT_VERSION}"),
            ]
        );
        let cli_log: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&cli_args_log).unwrap()).unwrap();
        assert_eq!(cli_log["argv"], serde_json::json!(["install", "chromium", "--no-shell"]));
        assert_eq!(cli_log["browsersPath"].as_str(), Some(browser_root.join("browsers").to_string_lossy().as_ref()));

        // Recovery manifest MUST be clean after tracked provisioning children exit!
        let manifest_path = browser_root.join(super::process::OWNED_PROCESSES_FILE);
        if manifest_path.is_file() {
            let manifest: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
            assert_eq!(
                manifest["records"].as_array().map(Vec::len),
                Some(0),
                "leftover provisioner records: {manifest}"
            );
        }

        let post = svc_ok.runtime_status_in_env(&env_ok, true);
        assert_eq!(post.state, BrowserRuntimeState::Ready, "{post:?}");
        assert_eq!(post.detail, None);
        assert!(!post.can_auto_provision);
        assert!(post.disposable_verified);
        assert_eq!(post.installed_playwright_version.as_deref(), Some("1.66.0"));
        assert_eq!(post.expected_chromium_revision.as_deref(), Some("1259"));
        assert_eq!(post.installed_chromium_revision.as_deref(), Some("1259"));

        // 3. Concurrent busy refusal + live `Provisioning` state + failure state on exit 1!
        let busy_root = tmp.path().join("prov-busy-root");
        let ready_flag = tmp.path().join("npm-started.flag");
        let release_flag = tmp.path().join("npm-release.flag");
        let fake_npm_blocking = tmp.path().join("fake-npm-blocking.sh");
        std::fs::write(
            &fake_npm_blocking,
            format!(
                "#!/bin/sh\n: > '{}'\nwhile [ ! -f '{}' ]; do sleep 0.02; done\necho 'offline file:///private/npm-cache' >&2\nexit 1\n",
                ready_flag.display(),
                release_flag.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_npm_blocking, std::fs::Permissions::from_mode(0o755)).unwrap();

        let engine_busy = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env_ok.clone()),
            browser_root_override: Some(busy_root.clone()),
            node_override: Some(real_node),
            npm_override: Some(fake_npm_blocking),
            disable_vendor_discovery: true,
            ..PlaywrightEngineConfig::default()
        });
        let svc_busy = Arc::new(
            BrowserService::with_engine(Arc::new(engine_busy)).with_env(env_ok.clone()).with_browser_root(busy_root),
        );

        let svc_t1 = Arc::clone(&svc_busy);
        let env_t1 = env_ok.clone();
        let t1 = std::thread::spawn(move || svc_t1.provision_in_env(&env_t1));

        let wait_deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !ready_flag.is_file() {
            assert!(std::time::Instant::now() < wait_deadline, "blocking fake npm did not start");
            std::thread::sleep(Duration::from_millis(15));
        }

        // While active: status reports `Provisioning` (`can_auto_provision = false`) and concurrent call returns `Busy`!
        let mid_status = svc_busy.runtime_status_in_env(&env_ok, false);
        assert_eq!(mid_status.state, BrowserRuntimeState::Provisioning, "{mid_status:?}");
        assert_eq!(
            mid_status.detail.as_deref(),
            Some("Step 1 of 3: Installing browser runtime (playwright-core 1.66.0)…")
        );
        assert!(!mid_status.can_auto_provision);
        let busy_err = svc_busy.provision_in_env(&env_ok).unwrap_err();
        assert!(matches!(busy_err, BrowserProvisionError::Busy(_)), "{busy_err:?}");

        // Release -> exits 1 -> returns `Failed` and `runtime_status_in_env` reports `BrowserRuntimeState::Failed`!
        std::fs::write(&release_flag, "go\n").unwrap();
        let fail_err = t1.join().unwrap().unwrap_err();
        let BrowserProvisionError::Failed(message) = fail_err else { panic!("{fail_err:?}") };
        assert!(message.ends_with("offline [redacted-url]"), "{message}");

        let fail_status = svc_busy.runtime_status_in_env(&env_ok, false);
        assert_eq!(fail_status.state, BrowserRuntimeState::Failed, "{fail_status:?}");
        assert!(fail_status.can_auto_provision, "Failed with Node+npm present should allow retry: {fail_status:?}");
        assert_eq!(fail_status.detail.as_deref(), Some(message.as_str()));
        assert!(!message.contains("npm install playwright-core"));
        assert!(!message.contains("Step 1"));
        let _retry = svc_busy.acquire_provision_lock().unwrap();
        assert_eq!(
            svc_busy.runtime_status_in_env(&env_ok, false).detail.as_deref(),
            Some("Browser runtime installation is currently in progress.")
        );
    }

    #[test]
    fn windows_headless_session0_allows_disposable_verify_isolated_and_npm_cli_js_provisioning() {
        use cf_proto::BrowserRuntimeState;

        let Some(real_node) = crate::found::program(&Env::from_process(), "node") else {
            eprintln!("node is not installed: Windows Session 0 disposable test skipped");
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("win-session0-browser");
        let cft_rel = platform_cft_rel_parts().join("/");

        // Fake `npm-cli.js` executed directly via `<real_node> <npm-cli.js> install ...` (identical
        // to Windows `DiscoveredNpm::NodeCliScript`, zero cmd.exe / PowerShell!).
        let fake_npm_cli_js = tmp.path().join("npm-cli.js");
        std::fs::write(
            &fake_npm_cli_js,
            format!(
                r##"const fs = require("node:fs");
const path = require("node:path");
const argv = process.argv.slice(2);
const prefixIdx = argv.indexOf("--prefix");
if (prefixIdx < 0 || !argv[prefixIdx + 1]) process.exit(2);
const pwDir = path.join(argv[prefixIdx + 1], "node_modules", "playwright-core");
fs.mkdirSync(pwDir, {{ recursive: true }});
fs.writeFileSync(path.join(pwDir, "package.json"), JSON.stringify({{ name: "playwright-core", version: "1.66.0" }}));
fs.writeFileSync(path.join(pwDir, "browsers.json"), JSON.stringify({{ browsers: [{{ name: "chromium", revision: "1259" }}] }}));
fs.writeFileSync(
  path.join(pwDir, "index.mjs"),
  `function makePage() {{
    return {{
      on() {{}}, isClosed() {{ return false; }}, url() {{ return "about:blank"; }},
      async title() {{ return "Session 0 OK"; }}, async close() {{}},
      async evaluate() {{ return {{ items: [], textPreview: "" }}; }},
    }};
  }}
  export const chromium = {{
    async launch() {{
      return {{
        async newContext() {{ return {{ async newPage() {{ return makePage(); }}, async close() {{}} }}; }},
        async close() {{}},
      }};
    }},
  }};
  export default {{ chromium }};`
);
fs.writeFileSync(
  path.join(pwDir, "cli.js"),
  `const fs = require("node:fs");
   const path = require("node:path");
   const target = path.join(process.env.PLAYWRIGHT_BROWSERS_PATH, "chromium-1259", {cft_rel});
   fs.mkdirSync(path.dirname(target), {{ recursive: true }});
   fs.writeFileSync(target, "#!/bin/sh\\nexit 0\\n");
   fs.chmodSync(target, 0o755);`
);
"##,
                cft_rel = serde_json::to_string(&cft_rel).unwrap(),
            ),
        )
        .unwrap();

        // Simulate headless Windows Session 0 (`CF4_RUN_MODE=boot`, no `SESSIONNAME`).
        let win_session0_env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("USERPROFILE", tmp.path().to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
            ("CF4_RUN_MODE", "boot"),
            ("CF4_BROWSER_DISABLE_VENDOR_DISCOVERY", "1"),
        ]);
        assert!(crate::capabilities::is_headless("windows", &win_session0_env));
        assert!(!crate::capabilities::auth_browser_supported("windows", true));

        let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(win_session0_env.clone()),
            browser_root_override: Some(browser_root.clone()),
            node_override: Some(real_node),
            npm_override: Some(fake_npm_cli_js),
            disable_vendor_discovery: true,
            ..PlaywrightEngineConfig::default()
        });
        let svc = BrowserService::with_engine(Arc::new(engine))
            .with_env(win_session0_env.clone())
            .with_browser_root(browser_root);
        let win_identity = test_identity("windows");

        // 1. Choice B provisioning via `npm-cli.js` + disposable self-test works in headless Session 0!
        let prov = svc.provision_in_env(&win_session0_env).expect("Session 0 provisioning via npm-cli.js must succeed");
        assert!(prov.available, "{prov:?}");
        let self_test = svc.self_test_in_env(&win_session0_env);
        assert!(self_test.available, "Session 0 disposable self-test must succeed: {self_test:?}");
        let status = svc.runtime_status_in_env(&win_session0_env, true);
        assert_eq!(status.state, BrowserRuntimeState::Ready, "{status:?}");
        assert!(status.disposable_verified);

        // 2. Disposable `Isolated` browser automation succeeds cleanly in Windows Session 0!
        let proj = test_project(1, "win-s0");
        let worker = test_worker(20, 1, "w1", Some(1));
        let BoardReply::BrowserAction { result: iso } = svc
            .handle_board_call(
                &worker,
                &proj,
                BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
            )
            .expect("Disposable Isolated session must work on headless Windows Session 0")
        else {
            panic!("expected BrowserAction");
        };
        assert!(iso.ok, "{iso:?}");
        let _ = svc.stop_all_sessions();

        // 3. Interactive manual sign-in (`BrowserAuthOpen`) stays properly gated on headless Windows Session 0.
        let manual_open = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &win_identity,
            &win_session0_env,
            None,
        );
        assert!(
            matches!(manual_open, HostResponse::Error { ref code, .. } if code == "browser-unavailable"),
            "Manual interactive sign-in must still require an interactive desktop on Windows: {manual_open:?}"
        );
    }

    #[test]
    fn real_engine_manual_signin_empty_profile_refuses_resume_and_retry_stays_stopped() {
        use std::os::unix::fs::symlink;

        use crate::browser::auth::verify_profile_storage_initialized;

        let tmp = tempfile::tempdir().unwrap();

        // Direct checks on `verify_profile_storage_initialized`: empty, zero-byte, and symlinked artifacts fail.
        let p_empty = tmp.path().join("p-empty");
        std::fs::create_dir_all(&p_empty).unwrap();
        assert!(verify_profile_storage_initialized(&p_empty).is_err());

        std::fs::write(p_empty.join("Local State"), "").unwrap();
        assert!(verify_profile_storage_initialized(&p_empty).is_err(), "zero-byte Local State must fail");
        std::fs::remove_file(p_empty.join("Local State")).unwrap();

        let outside = tmp.path().join("outside-local-state");
        std::fs::write(&outside, r#"{"os_crypt":{}}"#).unwrap();
        symlink(&outside, p_empty.join("Local State")).unwrap();
        assert!(verify_profile_storage_initialized(&p_empty).is_err(), "symlinked Local State must fail");
        std::fs::remove_file(p_empty.join("Local State")).unwrap();

        // Non-empty `Default/Local Storage/leveldb/CURRENT` qualifies.
        std::fs::create_dir_all(p_empty.join("Default/Local Storage/leveldb")).unwrap();
        std::fs::write(p_empty.join("Default/Local Storage/leveldb/CURRENT"), "MANIFEST-000001\n").unwrap();
        assert!(verify_profile_storage_initialized(&p_empty).is_ok());

        // End-to-end: real PlaywrightLibraryEngine manual sign-in exiting 0 with an empty profile!
        let browser_root = tmp.path().join("browser");
        let empty_manual = tmp.path().join("manual-empty-exit-zero.sh");
        std::fs::write(&empty_manual, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&empty_manual, std::fs::Permissions::from_mode(0o755)).unwrap();
        let dummy_adapter = tmp.path().join("dummy-adapter.sh");
        std::fs::write(&dummy_adapter, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&dummy_adapter, std::fs::Permissions::from_mode(0o755)).unwrap();

        let env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
            ("TERM_PROGRAM", "iTerm.app"),
        ]);
        let identity = test_identity("macos");
        let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root.clone()),
            node_override: Some(PathBuf::from("/bin/sh")),
            adapter_script_override: Some(dummy_adapter),
            executable_override: Some(empty_manual),
            disable_vendor_discovery: true,
            ..PlaywrightEngineConfig::default()
        });
        let svc = BrowserService::with_engine(Arc::new(engine)).with_env(env.clone()).with_browser_root(browser_root);

        let opened = svc.handle_host_request(
            HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
            &identity,
            &env,
            None,
        );
        assert!(
            matches!(opened, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
            "{opened:?}"
        );

        let resumed = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(resumed, HostResponse::Error { ref code, .. } if code == "browser-storage-unavailable"),
            "empty profile on real engine must refuse Resume with browser-storage-unavailable: {resumed:?}"
        );
        let status1 = svc.handle_host_request(HostRequest::BrowserAuthStatus, &identity, &env, None);
        assert!(
            matches!(status1, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Stopped),
            "{status1:?}"
        );

        // Retrying Resume MUST stay Stopped (NEVER Authenticated)!
        let retry = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(retry, HostResponse::Error { ref code, .. } if code == "browser-handover-interrupted"),
            "retry Resume after empty-profile failure must stay refused: {retry:?}"
        );
        let status2 = svc.handle_host_request(HostRequest::BrowserAuthStatus, &identity, &env, None);
        assert!(
            matches!(status2, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Stopped),
            "{status2:?}"
        );
    }

    #[test]
    fn missing_or_corrupt_browsers_json_and_mismatched_executable_override_report_revision_mismatch() {
        use cf_proto::BrowserRuntimeState;

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let bin_dir = tmp.path().join("bin");
        let browser_root = home.join(".consensflow4/browser");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();

        let fake_node = bin_dir.join("node");
        std::fs::write(&fake_node, "#!/bin/sh\necho v20.11.0\n").unwrap();
        std::fs::set_permissions(&fake_node, std::fs::Permissions::from_mode(0o755)).unwrap();
        let fake_npm = bin_dir.join("npm");
        std::fs::write(&fake_npm, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&fake_npm, std::fs::Permissions::from_mode(0o755)).unwrap();

        let pw_dir = browser_root.join("runtime/node_modules/playwright-core");
        std::fs::create_dir_all(&pw_dir).unwrap();
        std::fs::write(pw_dir.join("index.mjs"), "export default {};\n").unwrap();
        std::fs::write(pw_dir.join("package.json"), r#"{"name":"playwright-core","version":"1.66.0"}"#).unwrap();

        // Install chromium-1300 WITHOUT browsers.json!
        let rev_1300 = create_fake_cft_revision(&browser_root.join("browsers"), "1300");

        let env = Env::from_pairs([
            ("HOME", home.to_string_lossy().as_ref()),
            ("PATH", bin_dir.to_string_lossy().as_ref()),
            ("CF4_BROWSER_NODE", fake_node.to_string_lossy().as_ref()),
            ("CF4_BROWSER_DISABLE_VENDOR_DISCOVERY", "1"),
        ]);
        let engine = PlaywrightLibraryEngine::new();

        // 1. Missing browsers.json -> MUST NOT fall back to chromium-1300 or report Ready!
        let probe_missing_json = engine.probe_in_env(&env);
        assert!(!probe_missing_json.available, "missing browsers.json must fail probe: {probe_missing_json:?}");
        let st_missing_json = engine.runtime_status_in_env(&env, false);
        assert_eq!(st_missing_json.state, BrowserRuntimeState::RevisionMismatch, "{st_missing_json:?}");
        assert!(st_missing_json.can_auto_provision, "should offer Repair runtime with node+npm: {st_missing_json:?}");
        assert_eq!(st_missing_json.expected_chromium_revision, None);
        assert_eq!(st_missing_json.installed_chromium_revision.as_deref(), Some("1300"));
        assert!(
            st_missing_json.detail.as_deref().unwrap_or("").contains("Repair runtime"),
            "missing browsers.json must offer Repair runtime: {st_missing_json:?}"
        );

        // 2. Corrupt browsers.json -> STILL RevisionMismatch (NOT Ready)!
        std::fs::write(pw_dir.join("browsers.json"), "{corrupt json").unwrap();
        let probe_corrupt = engine.probe_in_env(&env);
        assert!(!probe_corrupt.available, "corrupt browsers.json must fail probe: {probe_corrupt:?}");
        let st_corrupt = engine.runtime_status_in_env(&env, false);
        assert_eq!(st_corrupt.state, BrowserRuntimeState::RevisionMismatch, "{st_corrupt:?}");
        assert!(st_corrupt.can_auto_provision);
        assert!(st_corrupt.detail.as_deref().unwrap_or("").contains("Repair runtime"));

        // 3. Valid browsers.json requiring rev 1259 + CF4_BROWSER_EXECUTABLE pointing at chromium-1300 -> RevisionMismatch!
        std::fs::write(pw_dir.join("browsers.json"), r#"{"browsers":[{"name":"chromium","revision":"1259"}]}"#)
            .unwrap();
        let mut env_override_1300 = env.clone();
        env_override_1300.set("CF4_BROWSER_EXECUTABLE", rev_1300.as_os_str().to_os_string());
        let probe_override_mismatch = engine.probe_in_env(&env_override_1300);
        assert!(
            !probe_override_mismatch.available,
            "mismatched CF4_BROWSER_EXECUTABLE must fail probe: {probe_override_mismatch:?}"
        );
        let st_override_mismatch = engine.runtime_status_in_env(&env_override_1300, false);
        assert_eq!(st_override_mismatch.state, BrowserRuntimeState::RevisionMismatch, "{st_override_mismatch:?}");
        assert!(st_override_mismatch.can_auto_provision);
        assert_eq!(st_override_mismatch.expected_chromium_revision.as_deref(), Some("1259"));
        assert_eq!(st_override_mismatch.installed_chromium_revision.as_deref(), Some("1300"));
        assert!(st_override_mismatch.detail.as_deref().unwrap_or("").contains("Repair runtime"));

        // 4. Without npm, RevisionMismatch still reports RevisionMismatch with can_auto_provision = false.
        std::fs::remove_file(&fake_npm).unwrap();
        let st_no_npm_mismatch = engine.runtime_status_in_env(&env_override_1300, false);
        assert_eq!(st_no_npm_mismatch.state, BrowserRuntimeState::RevisionMismatch, "{st_no_npm_mismatch:?}");
        assert!(!st_no_npm_mismatch.can_auto_provision);
    }

    #[test]
    fn unverified_vendor_bin_falls_back_to_cft_tampered_binding_and_lost_binding_refused() {
        use cf_proto::PersistentBrowserKind;

        use crate::browser::playwright::{
            has_existing_profile_state, verify_profile_binding_available, verify_vendor_signed_browser,
            BROWSER_BINDING_FILE, CFT_PERSISTENT_LABEL, CFT_PERSISTENT_NOTICE,
        };

        // Real non-browser system binary (`/bin/sh`) must NEVER verify as a vendor browser.
        assert_eq!(verify_vendor_signed_browser(Path::new("/bin/sh")), None);

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let bin_dir = tmp.path().join("bin");
        let browser_root = home.join(".consensflow4/browser");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();

        let fake_node = bin_dir.join("node");
        std::fs::write(&fake_node, "#!/bin/sh\necho v20.11.0\n").unwrap();
        std::fs::set_permissions(&fake_node, std::fs::Permissions::from_mode(0o755)).unwrap();

        let pw_dir = browser_root.join("runtime/node_modules/playwright-core");
        std::fs::create_dir_all(&pw_dir).unwrap();
        std::fs::write(pw_dir.join("index.mjs"), "export default {};\n").unwrap();
        std::fs::write(pw_dir.join("package.json"), r#"{"name":"playwright-core","version":"1.66.0"}"#).unwrap();
        std::fs::write(pw_dir.join("browsers.json"), r#"{"browsers":[{"name":"chromium","revision":"1259"}]}"#)
            .unwrap();
        let _cft_bin = create_fake_cft_revision(&browser_root.join("browsers"), "1259");

        // Unsigned script passed via production `CF4_BROWSER_VENDOR_BIN` -> MUST fail provenance
        // verification and fall back cleanly to `CftTrustedOnly` (NEVER claim `VendorSigned`!).
        let unsigned_vendor = tmp.path().join("unsigned-google-chrome.sh");
        std::fs::write(&unsigned_vendor, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&unsigned_vendor, std::fs::Permissions::from_mode(0o755)).unwrap();

        let env = Env::from_pairs([
            ("HOME", home.to_string_lossy().as_ref()),
            ("PATH", bin_dir.to_string_lossy().as_ref()),
            ("TERM_PROGRAM", "iTerm.app"),
            ("CF4_BROWSER_NODE", fake_node.to_string_lossy().as_ref()),
            ("CF4_BROWSER_VENDOR_BIN", unsigned_vendor.to_string_lossy().as_ref()),
            ("CF4_BROWSER_DISABLE_VENDOR_DISCOVERY", "1"),
        ]);
        let engine = Arc::new(PlaywrightLibraryEngine::new());
        let svc = BrowserService::with_engine(Arc::clone(&engine) as Arc<dyn BrowserEngine>)
            .with_env(env.clone())
            .with_browser_root(browser_root.clone());
        let identity = test_identity("macos");

        let rt_status = svc.runtime_status_in_env(&env, false);
        assert_eq!(
            rt_status.persistent_browser_kind,
            PersistentBrowserKind::CftTrustedOnly,
            "unsigned CF4_BROWSER_VENDOR_BIN must fall back to CftTrustedOnly: {rt_status:?}"
        );
        assert_eq!(rt_status.persistent_browser_label.as_deref(), Some(CFT_PERSISTENT_LABEL));
        assert_eq!(rt_status.persistent_browser_notice.as_deref(), Some(CFT_PERSISTENT_NOTICE));

        let HostResponse::BrowserAuth { session: auth_status } =
            svc.handle_host_request(HostRequest::BrowserAuthStatus, &identity, &env, None)
        else {
            panic!("expected BrowserAuth");
        };
        assert_eq!(auth_status.persistent_browser_kind, Some(PersistentBrowserKind::CftTrustedOnly));

        // Part B: Tampered saved `VendorSigned` binding pointing to an unsigned binary -> REFUSED!
        let profile_dir = browser_root.join("host-profile");
        std::fs::create_dir_all(&profile_dir).unwrap();
        std::fs::write(profile_dir.join("Local State"), r#"{"os_crypt":{"encrypted_key":"mock"}}"#).unwrap();
        let binding_path = profile_dir.join(BROWSER_BINDING_FILE);
        std::fs::write(
            &binding_path,
            serde_json::json!({
                "version": 1,
                "kind": "vendorSigned",
                "executablePath": unsigned_vendor.to_string_lossy(),
                "productLabel": "Google Chrome",
            })
            .to_string(),
        )
        .unwrap();

        assert!(
            verify_profile_binding_available(&browser_root, &profile_dir).is_err(),
            "tampered VendorSigned binding must be rejected"
        );
        let tampered_status = svc.runtime_status_in_env(&env, false);
        assert_eq!(tampered_status.persistent_browser_kind, PersistentBrowserKind::Unavailable, "{tampered_status:?}");
        assert!(
            tampered_status
                .persistent_browser_notice
                .as_deref()
                .unwrap_or("")
                .contains("Clear the saved CF4 browser profile"),
            "{tampered_status:?}"
        );
        let tampered_resume = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(tampered_resume, HostResponse::Error { ref code, .. } if code == "browser-unavailable"),
            "tampered VendorSigned binding must refuse Resume: {tampered_resume:?}"
        );
        let tampered_launch = engine.start_in_env(
            BrowserLaunchRequest {
                mode: BrowserLaunchMode::ControlledPersistent,
                session_key: "tampered-1".to_owned(),
                profile_dir: Some(profile_dir.clone()),
                url: None,
            },
            &env,
            None,
        );
        assert!(
            matches!(tampered_launch, Err(BrowserEngineError::Unavailable(_))),
            "tampered VendorSigned binding must refuse launch reuse"
        );

        // Part C: Lost `.cf4-browser-binding.json` on an existing profile -> REFUSED (NEVER silently rebound)!
        std::fs::remove_file(&binding_path).unwrap();
        assert!(has_existing_profile_state(&profile_dir), "Local State counts as existing profile state");
        let missing_binding_err = verify_profile_binding_available(&browser_root, &profile_dir).unwrap_err();
        assert!(missing_binding_err.contains("missing its browser binding metadata"), "{missing_binding_err}");

        let lost_status = svc.runtime_status_in_env(&env, false);
        assert_eq!(lost_status.persistent_browser_kind, PersistentBrowserKind::Unavailable, "{lost_status:?}");
        assert!(
            lost_status
                .persistent_browser_notice
                .as_deref()
                .unwrap_or("")
                .contains("missing its browser binding metadata"),
            "{lost_status:?}"
        );
        let lost_resume = svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(lost_resume, HostResponse::Error { ref code, .. } if code == "browser-unavailable"),
            "lost binding metadata must refuse Resume: {lost_resume:?}"
        );
        let lost_launch = engine.start_in_env(
            BrowserLaunchRequest {
                mode: BrowserLaunchMode::ManualOnly,
                session_key: "lost-binding-1".to_owned(),
                profile_dir: Some(profile_dir.clone()),
                url: None,
            },
            &env,
            None,
        );
        assert!(
            matches!(lost_launch, Err(BrowserEngineError::Unavailable(ref msg)) if msg.contains("missing its browser binding metadata")),
            "lost binding metadata must refuse ManualOnly launch without silently rebinding"
        );
        assert!(!binding_path.exists(), "refused launch must NEVER silently re-create .cf4-browser-binding.json");

        // Part D: Saved VendorSigned binding whose productLabel mismatches the verified browser identity
        // (e.g. verified Google Chrome binary paired with a tampered "Microsoft Edge" binding label) -> REFUSED!
        let trusted_chrome = tmp.path().join("mock-google-chrome");
        std::fs::write(&trusted_chrome, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&trusted_chrome, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            &binding_path,
            serde_json::json!({
                "version": 1,
                "kind": "vendorSigned",
                "executablePath": trusted_chrome.to_string_lossy(),
                "productLabel": "Microsoft Edge",
            })
            .to_string(),
        )
        .unwrap();
        let mismatch_engine = Arc::new(PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root.clone()),
            node_override: Some(fake_node),
            vendor_browser_override: Some(trusted_chrome),
            trust_vendor_override_for_tests: true,
            ..PlaywrightEngineConfig::default()
        }));
        let mismatch_svc = BrowserService::with_engine(Arc::clone(&mismatch_engine) as Arc<dyn BrowserEngine>)
            .with_env(env.clone())
            .with_browser_root(browser_root);
        let mismatch_status = mismatch_svc.runtime_status_in_env(&env, false);
        assert_eq!(mismatch_status.persistent_browser_kind, PersistentBrowserKind::Unavailable, "{mismatch_status:?}");
        let mismatch_resume = mismatch_svc.handle_host_request(HostRequest::BrowserAuthResume, &identity, &env, None);
        assert!(
            matches!(mismatch_resume, HostResponse::Error { ref code, .. } if code == "browser-unavailable"),
            "mismatched productLabel in saved VendorSigned binding must refuse Resume: {mismatch_resume:?}"
        );
        let mismatch_launch = mismatch_engine.start_in_env(
            BrowserLaunchRequest {
                mode: BrowserLaunchMode::ControlledPersistent,
                session_key: "mismatched-label-1".to_owned(),
                profile_dir: Some(profile_dir),
                url: None,
            },
            &env,
            None,
        );
        assert!(
            matches!(mismatch_launch, Err(BrowserEngineError::Unavailable(_))),
            "mismatched productLabel in saved VendorSigned binding must refuse launch reuse"
        );
    }

    #[test]
    fn provision_lock_guard_serializes_beyond_install_and_cleanup_pending_fails_provisioning_step() {
        use cf_proto::BrowserRuntimeState;

        let Some(real_node) = crate::found::program(&Env::from_process(), "node") else {
            eprintln!("node is not installed: provision lock guard test skipped");
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let browser_root = tmp.path().join("prov-lock-root");
        let cft_rel = platform_cft_rel_parts().join("/");

        let fake_npm = tmp.path().join("fake-npm-lock.sh");
        std::fs::write(
            &fake_npm,
            format!(
                r##"#!/bin/sh
set -eu
prefix=""
prev=""
for a in "$@"; do
  if [ "$prev" = "--prefix" ]; then prefix="$a"; fi
  prev="$a"
done
pw_dir="$prefix/node_modules/playwright-core"
mkdir -p "$pw_dir"
printf '{{"name":"playwright-core","version":"1.66.0"}}\n' > "$pw_dir/package.json"
printf '{{"browsers":[{{"name":"chromium","revision":"1259"}}]}}\n' > "$pw_dir/browsers.json"
cat > "$pw_dir/index.mjs" <<'EOF'
export const chromium = {{
  async launch() {{
    return {{
      async newContext() {{ return {{ async newPage() {{ return {{ on() {{}}, isClosed() {{ return false; }}, url() {{ return "about:blank"; }}, async title() {{ return ""; }}, async close() {{}}, async evaluate() {{ return {{ items: [], textPreview: "" }}; }} }}; }}, async close() {{}} }}; }},
      async close() {{}},
    }};
  }},
}};
export default {{ chromium }};
EOF
cat > "$pw_dir/cli.js" <<'EOF'
const fs = require("node:fs");
const path = require("node:path");
const target = path.join(process.env.PLAYWRIGHT_BROWSERS_PATH, "chromium-1259", {cft_rel});
fs.mkdirSync(path.dirname(target), {{ recursive: true }});
fs.writeFileSync(target, "#!/bin/sh\nexit 0\n");
fs.chmodSync(target, 0o755);
EOF
"##,
                cft_rel = serde_json::to_string(&cft_rel).unwrap(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_npm, std::fs::Permissions::from_mode(0o755)).unwrap();

        let env = Env::from_pairs([
            ("HOME", home.to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
            ("CF4_BROWSER_DISABLE_VENDOR_DISCOVERY", "1"),
        ]);
        let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root.clone()),
            node_override: Some(real_node.clone()),
            npm_override: Some(fake_npm),
            disable_vendor_discovery: true,
            ..PlaywrightEngineConfig::default()
        });
        let svc = BrowserService::with_engine(Arc::new(engine)).with_env(env.clone()).with_browser_root(browser_root);

        // 1. Acquire RAII ProvisionLockGuard and prove lock stays held AFTER provision_in_env_locked returns.
        let guard = svc.acquire_provision_lock().expect("first provision lock must succeed");
        let initial = svc.runtime_status_in_env(&env, false);
        assert_eq!(initial.state, BrowserRuntimeState::Provisioning);
        assert_eq!(initial.detail.as_deref(), Some("Browser runtime installation is currently in progress."));
        assert!(matches!(svc.acquire_provision_lock(), Err(BrowserProvisionError::Busy(_))));
        assert!(matches!(svc.provision_in_env(&env), Err(BrowserProvisionError::Busy(_))));

        let probe = svc.provision_in_env_locked(&env, &guard).expect("locked provision must succeed");
        assert!(probe.available, "{probe:?}");

        // While guard is still held (e.g. before capabilities.rs finishes cache publish):
        // external observers still see Provisioning and concurrent calls get Busy, while the lock
        // holder can inspect settled Ready status via runtime_status_after_provision!
        let active = svc.runtime_status_in_env(&env, false);
        assert_eq!(active.state, BrowserRuntimeState::Provisioning);
        assert_eq!(active.detail.as_deref(), Some("Step 3 of 3: Running browser self-test…"));
        assert!(matches!(svc.acquire_provision_lock(), Err(BrowserProvisionError::Busy(_))));
        let settled = svc.runtime_status_after_provision(&env, true, &guard);
        assert_eq!(settled.state, BrowserRuntimeState::Ready, "{settled:?}");
        assert!(settled.disposable_verified);

        // Dropping guard immediately releases the provisioning lock.
        drop(guard);
        let after_drop = svc.runtime_status_in_env(&env, true);
        assert_eq!(after_drop.state, BrowserRuntimeState::Ready, "{after_drop:?}");
        assert_eq!(after_drop.detail, None);
        let guard2 = svc.acquire_provision_lock().expect("lock must be re-acquirable after drop");
        assert_eq!(svc.runtime_status_in_env(&env, false).detail, initial.detail);
        drop(guard2);

        // 2. CleanupPending on a provisioning step that exited 0 MUST return Err("...cleanup is still pending...")!
        if rustix::process::geteuid().as_raw() != 0 {
            let cleanup_root = tmp.path().join("prov-cleanup-pending");
            let fake_npm_stuck_temp = tmp.path().join("fake-npm-cleanup-pending.sh");
            std::fs::write(
                &fake_npm_stuck_temp,
                "#!/bin/sh\nmkdir -p locked-sub\nprintf 'hold\\n' > locked-sub/file\nchmod 0500 locked-sub\nexit 0\n",
            )
            .unwrap();
            std::fs::set_permissions(&fake_npm_stuck_temp, std::fs::Permissions::from_mode(0o755)).unwrap();

            let engine_cp = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
                env_override: Some(env.clone()),
                browser_root_override: Some(cleanup_root.clone()),
                node_override: Some(real_node),
                npm_override: Some(fake_npm_stuck_temp),
                disable_vendor_discovery: true,
                ..PlaywrightEngineConfig::default()
            });
            let svc_cp = BrowserService::with_engine(Arc::new(engine_cp))
                .with_env(env.clone())
                .with_browser_root(cleanup_root.clone());

            let cp_err = svc_cp
                .provision_in_env(&env)
                .expect_err("exit-0 provisioning step with CleanupPending must fail instead of returning Ok");
            assert!(
                matches!(cp_err, BrowserProvisionError::Failed(ref msg) if msg.contains("cleanup is still pending")),
                "expected cleanup-pending error, got {cp_err:?}"
            );

            // Restore permissions so TempDir removes the test fixture cleanly.
            if let Ok(entries) = std::fs::read_dir(cleanup_root.join("tmp")) {
                for entry in entries.flatten() {
                    let locked = entry.path().join("locked-sub");
                    if locked.exists() {
                        let _ = std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700));
                    }
                }
            }
        }
    }

    fn read_single_manifest_record(browser_root: &Path) -> (u32, Option<u64>, Option<u32>, PathBuf) {
        let raw = std::fs::read_to_string(browser_root.join(OWNED_PROCESSES_FILE)).unwrap();
        let manifest: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let records = manifest["records"].as_array().unwrap();
        assert_eq!(records.len(), 1, "expected 1 tracked record in manifest: {manifest}");
        let rec = &records[0];
        let pid = u32::try_from(rec["pid"].as_u64().unwrap()).unwrap();
        let start_unique = rec["startUnique"].as_u64();
        let start_version = rec["startVersion"].as_u64().map(|v| u32::try_from(v).unwrap());
        let owned_temp_root = PathBuf::from(rec["ownedTempRoot"].as_str().unwrap());
        (pid, start_unique, start_version, owned_temp_root)
    }

    fn assert_manifest_empty(browser_root: &Path) {
        let raw = std::fs::read_to_string(browser_root.join(OWNED_PROCESSES_FILE)).unwrap();
        let manifest: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert!(
            manifest["records"].as_array().is_some_and(Vec::is_empty),
            "owned-processes.json must be empty after clean shutdown: {manifest}"
        );
    }

    #[test]
    fn pipe_browser_session_close_waits_for_orderly_eof_flush_without_sigterm_or_orphans() {
        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let sigterm_marker = tmp.path().join("sigterm.marker");
        let flushed_marker = tmp.path().join("flushed.marker");
        let adapter = tmp.path().join("orderly-eof-adapter.sh");

        std::fs::write(
            &adapter,
            format!(
                r#"#!/bin/sh
trap 'printf "SIGTERM\n" > "{sigterm}"; exit 143' TERM
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  [ -z "$id" ] && id=1
  case "$line" in
    *'"method":"init"'*)
      printf '{{"id":%s,"ok":true,"result":{{"ready":true}}}}\n' "$id"
      ;;
  esac
done
# Simulate ~150 ms Chromium cookie flush on stdin EOF before exiting 0.
sleep 0.15 &
wait $!
printf 'flushed\n' > "{flushed}"
exit 0
"#,
                sigterm = sigterm_marker.display(),
                flushed = flushed_marker.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&adapter, std::fs::Permissions::from_mode(0o755)).unwrap();

        let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("PATH", "/usr/bin:/bin")]);
        let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(browser_root.clone()),
            node_override: Some(PathBuf::from("/bin/sh")),
            adapter_script_override: Some(adapter),
            ..PlaywrightEngineConfig::default()
        });

        let session = engine
            .start_in_env(
                BrowserLaunchRequest {
                    mode: BrowserLaunchMode::Disposable,
                    session_key: "eof-orderly-1".to_owned(),
                    profile_dir: None,
                    url: None,
                },
                &env,
                None,
            )
            .unwrap();

        let (pid, start_unique, start_version, owned_temp_root) = read_single_manifest_record(&browser_root);
        assert!(owned_temp_root.is_dir(), "session temp dir must exist before close");

        let state = session.close(4_000).unwrap();
        assert_eq!(state, BrowserShutdownState::Closed);
        assert!(flushed_marker.is_file(), "adapter must finish its ~150 ms EOF flush before exit");
        assert!(!sigterm_marker.exists(), "orderly EOF close must NOT send SIGTERM during EOF grace window");
        assert!(!is_same_live_process(pid, start_unique, start_version), "closed adapter must leave zero orphans");
        assert!(!owned_temp_root.exists(), "ephemeral session temp root must be cleaned up");
        assert_manifest_empty(&browser_root);
    }

    #[test]
    fn pipe_browser_session_close_escalates_when_adapter_ignores_stdin_eof() {
        let tmp = tempfile::tempdir().unwrap();
        let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("PATH", "/usr/bin:/bin")]);

        // 1. Adapter ignores stdin EOF but obeys SIGTERM -> escalates via SIGTERM and exits cleanly within deadline_ms.
        let root_term = tmp.path().join("browser-term");
        let term_marker = tmp.path().join("escalated-sigterm.marker");
        let ignore_eof_adapter = tmp.path().join("ignore-eof-adapter.sh");
        std::fs::write(
            &ignore_eof_adapter,
            format!(
                r#"#!/bin/sh
trap 'printf "SIGTERM\n" > "{marker}"; exit 0' TERM
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  [ -z "$id" ] && id=1
  case "$line" in
    *'"method":"init"'*)
      printf '{{"id":%s,"ok":true,"result":{{"ready":true}}}}\n' "$id"
      ;;
  esac
done
# Ignore stdin EOF completely until signalled.
sleep 30 &
wait $!
"#,
                marker = term_marker.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&ignore_eof_adapter, std::fs::Permissions::from_mode(0o755)).unwrap();

        let engine_term = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(root_term.clone()),
            node_override: Some(PathBuf::from("/bin/sh")),
            adapter_script_override: Some(ignore_eof_adapter),
            ..PlaywrightEngineConfig::default()
        });
        let sess_term = engine_term
            .start_in_env(
                BrowserLaunchRequest {
                    mode: BrowserLaunchMode::Disposable,
                    session_key: "eof-ignore-term-1".to_owned(),
                    profile_dir: None,
                    url: None,
                },
                &env,
                None,
            )
            .unwrap();
        let (pid1, uniq1, ver1, temp1) = read_single_manifest_record(&root_term);
        let t0 = std::time::Instant::now();
        let state1 = sess_term.close(2_000).unwrap();
        let elapsed1 = t0.elapsed();
        assert_eq!(state1, BrowserShutdownState::Closed);
        assert!(term_marker.is_file(), "stuck adapter ignoring stdin EOF must be escalated via SIGTERM");
        assert!(
            elapsed1 < Duration::from_millis(2_000),
            "SIGTERM escalation must complete within deadline_ms (took {elapsed1:?})"
        );
        assert!(!is_same_live_process(pid1, uniq1, ver1));
        assert!(!temp1.exists());
        assert_manifest_empty(&root_term);

        // 2. Adapter ignores BOTH stdin EOF and SIGTERM -> escalates all the way through tree::end + SIGKILL.
        let root_kill = tmp.path().join("browser-kill");
        let ignore_both_adapter = tmp.path().join("ignore-eof-and-term-adapter.sh");
        std::fs::write(
            &ignore_both_adapter,
            r#"#!/bin/sh
trap '' TERM
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  [ -z "$id" ] && id=1
  case "$line" in
    *'"method":"init"'*)
      printf '{"id":%s,"ok":true,"result":{"ready":true}}\n' "$id"
      ;;
  esac
done
while true; do sleep 0.2; done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&ignore_both_adapter, std::fs::Permissions::from_mode(0o755)).unwrap();

        let engine_kill = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(root_kill.clone()),
            node_override: Some(PathBuf::from("/bin/sh")),
            adapter_script_override: Some(ignore_both_adapter),
            ..PlaywrightEngineConfig::default()
        });
        let sess_kill = engine_kill
            .start_in_env(
                BrowserLaunchRequest {
                    mode: BrowserLaunchMode::Disposable,
                    session_key: "eof-ignore-kill-1".to_owned(),
                    profile_dir: None,
                    url: None,
                },
                &env,
                None,
            )
            .unwrap();
        let (pid2, uniq2, ver2, temp2) = read_single_manifest_record(&root_kill);
        let t1 = std::time::Instant::now();
        let state2 = sess_kill.close(4_000).unwrap();
        let elapsed2 = t1.elapsed();
        assert_eq!(state2, BrowserShutdownState::Closed);
        assert!(
            elapsed2 <= Duration::from_millis(4_500),
            "SIGKILL escalation must complete promptly within bounded deadline (took {elapsed2:?})"
        );
        assert!(!is_same_live_process(pid2, uniq2, ver2));
        assert!(!temp2.exists());
        assert_manifest_empty(&root_kill);
    }

    /// Regression for `T-1722` #1 / `T-1725`:
    /// Because `browser-adapter.mjs` passes `handleSIGHUP: false` to Playwright, it MUST register
    /// its own `process.on("SIGHUP", ...)` handler invoking `shutdownAndExit(0)` so both `SIGHUP`
    /// alone (while stdin is open) and `SIGHUP` arriving mid-flight during a delayed EOF
    /// `context.close()` complete `context.close()` + `browser.close()` cleanly exactly once with
    /// exit status 0 (zero abrupt SIGHUP termination).
    #[test]
    fn real_embedded_browser_adapter_handles_sighup_alone_and_during_delayed_eof_close() {
        use std::io::BufRead as _;

        let Some(node_bin) = crate::found::program(&Env::from_process(), "node") else {
            eprintln!("node is not installed: real embedded browser-adapter.mjs SIGHUP test skipped");
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let adapter_script = materialize_adapter_script(&browser_root).unwrap();

        let write_stub = |log_path: &Path| {
            let stub_path = log_path.with_extension("pw.mjs");
            std::fs::write(
                &stub_path,
                format!(
                    r##"import fs from "node:fs";
const LOG = {log_path};
function record(op) {{
  fs.appendFileSync(LOG, JSON.stringify({{ op }}) + "\n");
}}
export const chromium = {{
  async launch() {{
    return {{
      async newContext() {{
        return {{
          async close() {{
            record("closeContextStart");
            await new Promise((r) => setTimeout(r, 250));
            record("closeContextDone");
          }},
        }};
      }},
      async close() {{
        record("closeBrowserStart");
        record("closeBrowserDone");
      }},
    }};
  }},
}};
export default {{ chromium }};
"##,
                    log_path = serde_json::to_string(&log_path.to_string_lossy().into_owned()).unwrap(),
                ),
            )
            .unwrap();
            stub_path
        };

        let read_ops = |log_path: &Path| -> Vec<String> {
            let Ok(raw) = std::fs::read_to_string(log_path) else {
                return Vec::new();
            };
            raw.lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .filter_map(|v| v["op"].as_str().map(str::to_owned))
                .collect()
        };

        let spawn_and_init = |stub_path: &Path| {
            let mut tracked = spawn_tracked(TrackedSpawn {
                kind: OwnedProcessKind::Adapter,
                program: node_bin.clone(),
                args: vec![adapter_script.as_os_str().to_os_string()],
                cwd: None,
                env: Vec::new(),
                clear_env: false,
                stdio: SpawnStdio::PipedAll,
                hide_window: true,
                browser_root: browser_root.clone(),
                owned_temp_root: None,
            })
            .unwrap();
            let mut stdin = tracked.child.stdin.take().unwrap();
            let stdout = tracked.child.stdout.take().unwrap();
            let mut reader = std::io::BufReader::new(stdout);
            let init = serde_json::json!({
                "id": 1,
                "method": "init",
                "params": {
                    "mode": "disposable",
                    "playwrightModule": stub_path.to_string_lossy(),
                }
            });
            writeln!(stdin, "{init}").unwrap();
            stdin.flush().unwrap();
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let reply: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
            assert_eq!(reply["ok"], true, "adapter init failed: {reply}");
            (tracked, stdin, reader)
        };

        let wait_exit = |tracked: &mut crate::browser::process::TrackedChild| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(status) = tracked.child.try_wait().unwrap() {
                    return status;
                }
                assert!(Instant::now() < deadline, "adapter did not exit cleanly after SIGHUP");
                std::thread::sleep(Duration::from_millis(20));
            }
        };

        // 1. SIGHUP alone (stdin still open) -> runs close() cleanly once and exits 0.
        let log1 = tmp.path().join("sighup-alone.jsonl");
        let stub1 = write_stub(&log1);
        let (mut tracked1, _stdin1_held_open, _reader1) = spawn_and_init(&stub1);
        let pid1 = rustix::process::Pid::from_raw(i32::try_from(tracked1.child.id()).unwrap()).unwrap();
        rustix::process::kill_process(pid1, rustix::process::Signal::HUP).unwrap();
        let status1 = wait_exit(&mut tracked1);
        assert!(status1.success(), "SIGHUP alone must exit 0 cleanly (not abrupt signal death): {status1:?}");
        assert_eq!(stop_tracked_child(&mut tracked1, false, 1_000), BrowserShutdownState::Closed);
        let ops1 = read_ops(&log1);
        assert_eq!(
            ops1,
            vec!["closeContextStart", "closeContextDone", "closeBrowserStart", "closeBrowserDone"],
            "SIGHUP alone must finish context.close() and browser.close() cleanly once: {ops1:?}"
        );

        // 2. SIGHUP arriving mid-flight during delayed EOF close -> idempotent single clean close, exit 0.
        let log2 = tmp.path().join("sighup-during-eof.jsonl");
        let stub2 = write_stub(&log2);
        let (mut tracked2, stdin2, _reader2) = spawn_and_init(&stub2);
        let pid2 = rustix::process::Pid::from_raw(i32::try_from(tracked2.child.id()).unwrap()).unwrap();
        drop(stdin2); // Trigger stdin EOF -> rl.on("close") -> shutdownAndExit(0) -> delayed context.close().

        let wait_start = Instant::now() + Duration::from_secs(3);
        loop {
            let ops = read_ops(&log2);
            if ops.iter().any(|op| op == "closeContextStart") {
                assert!(
                    !ops.iter().any(|op| op == "closeContextDone"),
                    "expected to deliver SIGHUP while delayed context.close() is still in flight: {ops:?}"
                );
                break;
            }
            assert!(Instant::now() < wait_start, "EOF close did not begin context.close() in time");
            std::thread::sleep(Duration::from_millis(10));
        }
        rustix::process::kill_process(pid2, rustix::process::Signal::HUP).unwrap();
        let status2 = wait_exit(&mut tracked2);
        assert!(
            status2.success(),
            "SIGHUP during delayed EOF close must exit 0 cleanly (not abrupt signal death): {status2:?}"
        );
        assert_eq!(stop_tracked_child(&mut tracked2, false, 1_000), BrowserShutdownState::Closed);
        let ops2 = read_ops(&log2);
        assert_eq!(
            ops2,
            vec!["closeContextStart", "closeContextDone", "closeBrowserStart", "closeBrowserDone"],
            "SIGHUP during EOF close must finish context.close() and browser.close() cleanly exactly once: {ops2:?}"
        );
    }

    /// Regression for `T-1722` #3 / `T-1725`:
    /// `stop_tracked_child_until` and `PipeBrowserSession::close` share a single absolute
    /// `deadline` without re-clamping remaining time to `200 ms`, while retaining unconfirmed
    /// handles/records/temp dirs until a follow-up close confirms exit.
    #[test]
    fn single_absolute_deadline_does_not_reclamp_tight_budgets_and_retains_pending_cleanup() {
        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let temp_dir = browser_root.join("tmp").join("tight-deadline-1");
        std::fs::create_dir_all(&temp_dir).unwrap();
        std::fs::write(temp_dir.join("keep.txt"), b"keep").unwrap();

        let mut tracked = spawn_tracked(TrackedSpawn {
            kind: OwnedProcessKind::Adapter,
            program: PathBuf::from("/bin/sh"),
            args: vec![OsString::from("-c"), OsString::from("trap '' TERM; while true; do sleep 0.2; done")],
            cwd: None,
            env: Vec::new(),
            clear_env: false,
            stdio: SpawnStdio::NullAll,
            hide_window: true,
            browser_root: browser_root.clone(),
            owned_temp_root: Some(temp_dir.clone()),
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(50));

        // Passing a 25 ms absolute deadline MUST NOT re-clamp to 200 ms.
        let tight_deadline = Instant::now() + Duration::from_millis(25);
        let state = stop_tracked_child_until(&mut tracked, true, tight_deadline);
        assert!(
            matches!(state, BrowserShutdownState::CleanupPending { .. }),
            "SIGTERM-ignoring child with 25 ms remaining budget must report CleanupPending: {state:?}"
        );
        assert!(temp_dir.join("keep.txt").is_file(), "CleanupPending must retain ephemeral temp dir");

        // Follow-up close with full budget cleans up everything with zero orphans.
        let final_state = stop_tracked_child_until(&mut tracked, false, Instant::now() + Duration::from_secs(4));
        assert_eq!(final_state, BrowserShutdownState::Closed);
        assert!(!temp_dir.exists());
        assert_manifest_empty(&browser_root);

        // Also exercise `PipeBrowserSession::close(200)` end-to-end on an EOF+SIGTERM-ignoring
        // adapter: returns `CleanupPending` while retaining the handle/temp/record, then a
        // follow-up `close(4_000)` finishes teardown with zero orphans.
        let root_pipe = tmp.path().join("browser-pipe-tight");
        let stuck_adapter = tmp.path().join("stuck-tight-adapter.sh");
        std::fs::write(
            &stuck_adapter,
            r#"#!/bin/sh
trap '' TERM
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  [ -z "$id" ] && id=1
  case "$line" in
    *'"method":"init"'*)
      printf '{"id":%s,"ok":true,"result":{"ready":true}}\n' "$id"
      ;;
  esac
done
while true; do sleep 0.2; done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&stuck_adapter, std::fs::Permissions::from_mode(0o755)).unwrap();

        let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("PATH", "/usr/bin:/bin")]);
        let engine = PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
            env_override: Some(env.clone()),
            browser_root_override: Some(root_pipe.clone()),
            node_override: Some(PathBuf::from("/bin/sh")),
            adapter_script_override: Some(stuck_adapter),
            ..PlaywrightEngineConfig::default()
        });
        let sess = engine
            .start_in_env(
                BrowserLaunchRequest {
                    mode: BrowserLaunchMode::Disposable,
                    session_key: "tight-pipe-1".to_owned(),
                    profile_dir: None,
                    url: None,
                },
                &env,
                None,
            )
            .unwrap();
        let (pid, uniq, ver, pipe_temp) = read_single_manifest_record(&root_pipe);
        let first_close = sess.close(200).unwrap();
        assert!(
            matches!(first_close, BrowserShutdownState::CleanupPending { .. }),
            "tight 200 ms close on SIGTERM-ignoring adapter must report CleanupPending: {first_close:?}"
        );
        assert!(pipe_temp.is_dir(), "CleanupPending must retain ephemeral temp dir");
        assert_eq!(sess.close(4_000).unwrap(), BrowserShutdownState::Closed);
        assert!(!is_same_live_process(pid, uniq, ver));
        assert!(!pipe_temp.exists());
        assert_manifest_empty(&root_pipe);
    }

    /// Regression for `T-1722` #2 / `T-1725` (Linux):
    /// When a recorded Linux leader has already become a zombie (`Z`) while a live helper child
    /// still runs in its recorded process group (`rec.group == rec.pid`), `reconcile_orphans`
    /// MUST terminate the live helper group, clean the ephemeral temp dir, and remove the manifest
    /// record — while NEVER touching a reused/mismatched PID (whether live or zombie with its own
    /// live child).
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_reconcile_orphans_cleans_zombie_leader_live_helper_and_never_touches_reused_pid() {
        use std::io::BufRead as _;

        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let browser_root = data_dir.join("browser");
        let zombie_temp = browser_root.join("tmp").join("zombie-leader-orphan");
        std::fs::create_dir_all(&zombie_temp).unwrap();
        std::fs::write(zombie_temp.join("scratch.txt"), b"orphan").unwrap();

        let sleep_bin = if Path::new("/bin/sleep").is_file() { "/bin/sleep" } else { "/usr/bin/sleep" };
        // Keep `/bin/sh` alive waiting on stdin EOF until `spawn_tracked` records its real Linux
        // identity and we read the helper PID from stdout, then close stdin so `/bin/sh` exits 0
        // and becomes an unreaped zombie (`Z`) while its helper remains alive in its process group.
        let spawn_zombie_with_helper = |owned_temp: Option<PathBuf>| {
            let mut tracked = spawn_tracked(TrackedSpawn {
                kind: OwnedProcessKind::Adapter,
                program: PathBuf::from("/bin/sh"),
                args: vec![
                    OsString::from("-c"),
                    OsString::from(format!(
                        "{sleep_bin} 30 </dev/null >/dev/null 2>&1 & printf '%s\\n' \"$!\"; read _go; exit 0"
                    )),
                ],
                cwd: None,
                env: Vec::new(),
                clear_env: false,
                stdio: SpawnStdio::PipedAll,
                hide_window: true,
                browser_root: browser_root.clone(),
                owned_temp_root: owned_temp,
            })
            .unwrap();
            let stdout = tracked.child.stdout.take().unwrap();
            let mut reader = std::io::BufReader::new(stdout);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let helper_pid: u32 = line.trim().parse().expect("helper pid line");
            // Drop stdin so the leader shell exits immediately and becomes a zombie (`Z`).
            drop(tracked.child.stdin.take());
            let leader_pid = tracked.child.id();
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let is_zombie = std::fs::read_to_string(format!("/proc/{leader_pid}/stat"))
                    .ok()
                    .and_then(|s| s.rsplit_once(')').map(|(_, rest)| rest.split_whitespace().next() == Some("Z")))
                    .unwrap_or(false);
                if is_zombie && cf_process::identity::of(helper_pid).is_some() {
                    break;
                }
                assert!(Instant::now() < deadline, "timed out waiting for zombie leader {leader_pid} + live helper");
                std::thread::sleep(Duration::from_millis(20));
            }
            (tracked, helper_pid)
        };

        // 1. Confirmed zombie leader (unreaped Child handle) + live helper in its recorded group.
        let (mut zombie_leader, helper_pid) = spawn_zombie_with_helper(Some(zombie_temp.clone()));
        let zombie_pid = zombie_leader.child.id();
        assert!(zombie_leader.identity.is_some(), "leader identity must have been captured while alive");
        assert!(
            cf_process::identity::of(zombie_pid).is_none(),
            "cf_process::identity::of() must continue rejecting Linux zombies"
        );

        // 2. Reused-PID safeguard (live innocent process with mismatched identity).
        let mut innocent_live = spawn_tracked(TrackedSpawn {
            kind: OwnedProcessKind::Adapter,
            program: PathBuf::from(sleep_bin),
            args: vec![OsString::from("30")],
            cwd: None,
            env: Vec::new(),
            clear_env: false,
            stdio: SpawnStdio::NullAll,
            hide_window: true,
            browser_root: browser_root.clone(),
            owned_temp_root: None,
        })
        .unwrap();
        let innocent_live_pid = innocent_live.child.id();
        let innocent_live_id = innocent_live.identity.expect("Linux identity");
        let innocent_live_start = innocent_live_id.unique >> 22;
        let fake_live_start = innocent_live_start.checked_sub(50).unwrap_or(innocent_live_start + 50);
        record_owned_process(
            &browser_root,
            &OwnedProcessRecord {
                record_id: innocent_live.record.record_id.clone(),
                kind: OwnedProcessKind::Adapter,
                pid: innocent_live_pid,
                start_unique: Some(
                    ((fake_live_start & 0x03ff_ffff_ffff) << 22) | (u64::from(innocent_live_pid) & 0x003f_ffff),
                ),
                start_version: Some((fake_live_start as u32) ^ innocent_live_pid),
                started_at: Some("Thu Jan 01 00:00:00 1970".to_owned()),
                group: innocent_live_pid,
                session: 0,
                boot_id: cf_process::identity::boot(),
                owned_temp_root: None,
                recorded_at_ms: 1,
            },
        )
        .unwrap();

        // 3. Reused-PID safeguard (mismatched zombie leader + its own live helper in its group).
        let (mut innocent_zombie, innocent_helper_pid) = spawn_zombie_with_helper(None);
        let innocent_zombie_pid = innocent_zombie.child.id();
        let innocent_zombie_id = innocent_zombie.identity.expect("Linux identity");
        let innocent_zombie_start = innocent_zombie_id.unique >> 22;
        let fake_zombie_start = innocent_zombie_start.checked_sub(50).unwrap_or(innocent_zombie_start + 50);
        record_owned_process(
            &browser_root,
            &OwnedProcessRecord {
                record_id: innocent_zombie.record.record_id.clone(),
                kind: OwnedProcessKind::Adapter,
                pid: innocent_zombie_pid,
                start_unique: Some(
                    ((fake_zombie_start & 0x03ff_ffff_ffff) << 22) | (u64::from(innocent_zombie_pid) & 0x003f_ffff),
                ),
                start_version: Some((fake_zombie_start as u32) ^ innocent_zombie_pid),
                started_at: Some("Thu Jan 01 00:00:00 1970".to_owned()),
                group: innocent_zombie_pid,
                session: 0,
                boot_id: cf_process::identity::boot(),
                owned_temp_root: None,
                recorded_at_ms: 1,
            },
        )
        .unwrap();

        let svc = BrowserService::new();
        let reaped = svc.reconcile_orphans(data_dir);
        assert_eq!(reaped, 1, "only the confirmed zombie leader's live helper group must be reaped");
        assert!(
            cf_process::identity::of(helper_pid).is_none(),
            "live helper of matching Linux zombie leader must be terminated"
        );
        assert!(!zombie_temp.exists(), "ephemeral temp root must be removed once helper group is confirmed exited");
        assert_manifest_empty(&browser_root);

        // Neither innocent reused-PID process may be touched!
        assert!(matches!(innocent_live.child.try_wait(), Ok(None)), "mismatched live process must never be killed");
        assert!(
            cf_process::identity::of(innocent_helper_pid).is_some(),
            "live helper of mismatched zombie PID must never be killed"
        );

        // Clean up test handles and innocent helper processes cleanly.
        let _ = zombie_leader.child.wait();
        let _ = innocent_live.child.kill();
        let _ = innocent_live.child.wait();
        if let Some(root) = &innocent_zombie.tree_root {
            if let cf_process::tree::Ending::Under(handle) = cf_process::tree::end(root) {
                let _ = handle.join();
            }
        }
        let _ = innocent_zombie.child.wait();
    }

    struct ReapedPgidHelperGuard {
        pid: u32,
        unique: u64,
    }

    impl ReapedPgidHelperGuard {
        fn terminate_and_wait(self) {
            let (pid, unique) = (self.pid, self.unique);
            drop(self);
            let deadline = Instant::now() + Duration::from_secs(3);
            while cf_process::identity::of(pid).is_some_and(|id| id.unique == unique) {
                assert!(Instant::now() < deadline, "timed out waiting for helper {pid} to exit");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    impl Drop for ReapedPgidHelperGuard {
        fn drop(&mut self) {
            if let Some(now) = cf_process::identity::of(self.pid).filter(|id| id.unique == self.unique) {
                let _ = cf_process::identity::end_now(&now);
            }
        }
    }

    fn spawn_reaped_leader_with_helper(
        browser_root: &Path,
        owned_temp: &Path,
    ) -> (String, u32, cf_process::identity::Identity, ReapedPgidHelperGuard) {
        use std::io::BufRead as _;

        let sleep_bin = if Path::new("/bin/sleep").is_file() { "/bin/sleep" } else { "/usr/bin/sleep" };
        std::fs::create_dir_all(owned_temp).unwrap();
        std::fs::write(owned_temp.join("keep.txt"), b"retain-while-unconfirmed").unwrap();

        let mut tracked = spawn_tracked(TrackedSpawn {
            kind: OwnedProcessKind::Adapter,
            program: PathBuf::from("/bin/sh"),
            args: vec![
                OsString::from("-c"),
                OsString::from(format!(
                    "{sleep_bin} 30 </dev/null >/dev/null 2>&1 & printf '%s\\n' \"$!\"; read _go; exit 0"
                )),
            ],
            cwd: None,
            env: Vec::new(),
            clear_env: false,
            stdio: SpawnStdio::PipedAll,
            hide_window: true,
            browser_root: browser_root.to_path_buf(),
            owned_temp_root: Some(owned_temp.to_path_buf()),
        })
        .unwrap();
        let leader_id = tracked.identity.expect("Unix leader identity");
        let stdout = tracked.child.stdout.take().unwrap();
        let mut reader = std::io::BufReader::new(stdout);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let helper_pid: u32 = line.trim().parse().expect("helper pid line");
        let leader_pid = tracked.child.id();

        // Close stdin and reap the leader so `of(leader_pid)` is `None` (and Linux `/proc/<pid>/stat`
        // is absent) while `helper_pid` stays alive in `pgrp == leader_pid`.
        drop(tracked.child.stdin.take());
        let status = tracked.child.wait().unwrap();
        assert!(status.success(), "leader shell should exit 0: {status:?}");

        let deadline = Instant::now() + Duration::from_secs(3);
        let helper_unique = loop {
            #[cfg(target_os = "linux")]
            let leader_gone = !Path::new(&format!("/proc/{leader_pid}/stat")).exists();
            #[cfg(not(target_os = "linux"))]
            let leader_gone = cf_process::identity::of(leader_pid).is_none();
            if leader_gone {
                if let Some(helper_id) = cf_process::identity::of(helper_pid) {
                    break helper_id.unique;
                }
            }
            assert!(Instant::now() < deadline, "timed out waiting for reaped leader + live helper");
            std::thread::sleep(Duration::from_millis(20));
        };
        (
            tracked.record.record_id,
            leader_pid,
            leader_id,
            ReapedPgidHelperGuard { pid: helper_pid, unique: helper_unique },
        )
    }

    /// Regression for `T-1726` / `T-1728`:
    /// When a recorded Linux leader's `/proc/<pid>/stat` is absent (`ReapedWithUnconfirmedGroupMembers`),
    /// `reconcile_orphans` MUST NEVER call `cf_process::tree::end` or signal the leaderless PGID
    /// (which could belong to a reused-then-reaped unrelated group on the same boot). It must spare
    /// the live helper and retain the manifest record + ephemeral temp dir safely, while still
    /// cleaning up confirmed `ZombieMatching { has_live_group_members: true }` groups and clearing
    /// unconfirmed records once the group empties (`GoneOrReused`) or after a host reboot.
    #[test]
    fn reconcile_orphans_spares_reused_then_reaped_linux_pgid_and_cleans_after_exit_or_reboot() {
        use cf_process::identity::LinuxRecordedLeaderState;

        use crate::browser::process::reconcile_orphans_with_linux_inspector;

        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let browser_root = data_dir.join("browser");
        let current_boot = cf_process::identity::boot();
        assert!(current_boot.is_some(), "Unix test host must expose a boot_id");

        // 1. Reused-then-reaped PGID on the same boot -> MUST spare live helper and retain record + temp!
        let unconfirmed_temp = browser_root.join("tmp").join("reused-reaped-pgid");
        let (record_id, leader_pid, _, helper) = spawn_reaped_leader_with_helper(&browser_root, &unconfirmed_temp);
        let recorded_start = 100_u64;
        let recorded_unique = ((recorded_start & 0x03ff_ffff_ffff) << 22) | (u64::from(leader_pid) & 0x003f_ffff);
        let recorded_version = (recorded_start as u32) ^ leader_pid;
        record_owned_process(
            &browser_root,
            &OwnedProcessRecord {
                record_id: record_id.clone(),
                kind: OwnedProcessKind::Adapter,
                pid: leader_pid,
                start_unique: Some(recorded_unique),
                start_version: Some(recorded_version),
                started_at: Some("Thu Jan 01 00:00:00 1970".to_owned()),
                group: leader_pid,
                session: 0,
                boot_id: current_boot.clone(),
                owned_temp_root: Some(unconfirmed_temp.clone()),
                recorded_at_ms: 1,
            },
        )
        .unwrap();

        let mut inspected = 0usize;
        let reaped = reconcile_orphans_with_linux_inspector(data_dir, |pid, group, unique, version, same_boot| {
            inspected += 1;
            assert_eq!(
                (pid, group, unique, version, same_boot),
                (leader_pid, leader_pid, recorded_unique, recorded_version, true)
            );
            LinuxRecordedLeaderState::ReapedWithUnconfirmedGroupMembers
        });
        assert_eq!(inspected, 1);
        assert_eq!(reaped, 0, "unconfirmed leaderless Linux PGID must NEVER be signalled or counted as reaped");
        assert!(
            cf_process::identity::of(helper.pid).is_some_and(|id| id.unique == helper.unique),
            "live helper in reused-then-reaped PGID must NEVER be killed"
        );
        let manifest_after = std::fs::read_to_string(browser_root.join(OWNED_PROCESSES_FILE)).unwrap();
        assert!(
            manifest_after.contains(&record_id),
            "unconfirmed leaderless PGID record must be retained in manifest: {manifest_after}"
        );
        assert!(
            unconfirmed_temp.join("keep.txt").is_file(),
            "ephemeral temp dir must be retained while leaderless PGID remains unconfirmed"
        );

        // 2. Once the live helper exits (group empties -> GoneOrReused), stale record + temp clean up safely.
        helper.terminate_and_wait();
        let reaped_after_exit =
            reconcile_orphans_with_linux_inspector(data_dir, |_, _, _, _, _| LinuxRecordedLeaderState::GoneOrReused);
        assert_eq!(reaped_after_exit, 0);
        assert!(!unconfirmed_temp.exists(), "stale temp dir must clean up once unconfirmed group empties");
        assert_manifest_empty(&browser_root);

        // 3. Contrast check: confirmed `ZombieMatching { has_live_group_members: true }` STILL
        //    terminates the live helper in `pgrp == leader_pid` and cleans record + temp!
        let zombie_temp = browser_root.join("tmp").join("confirmed-zombie-pgid");
        let (zombie_record_id, zombie_leader_pid, _, zombie_helper) =
            spawn_reaped_leader_with_helper(&browser_root, &zombie_temp);
        record_owned_process(
            &browser_root,
            &OwnedProcessRecord {
                record_id: zombie_record_id,
                kind: OwnedProcessKind::Adapter,
                pid: zombie_leader_pid,
                start_unique: Some(recorded_unique),
                start_version: Some(recorded_version),
                started_at: Some("Thu Jan 01 00:00:00 1970".to_owned()),
                group: zombie_leader_pid,
                session: 0,
                boot_id: current_boot.clone(),
                owned_temp_root: Some(zombie_temp.clone()),
                recorded_at_ms: 1,
            },
        )
        .unwrap();

        let zombie_helper_pid = zombie_helper.pid;
        let zombie_helper_unique = zombie_helper.unique;
        let reaped_zombie = reconcile_orphans_with_linux_inspector(data_dir, |_, _, _, _, _| {
            let live = cf_process::identity::of(zombie_helper_pid).is_some_and(|id| id.unique == zombie_helper_unique);
            LinuxRecordedLeaderState::ZombieMatching { has_live_group_members: live }
        });
        assert_eq!(reaped_zombie, 1, "confirmed matching zombie leader's live helper group must still be reaped");
        assert!(
            cf_process::identity::of(zombie_helper_pid).is_none_or(|id| id.unique != zombie_helper_unique),
            "confirmed matching zombie leader's live helper must be terminated"
        );
        assert!(!zombie_temp.exists(), "ephemeral temp dir must clean up after confirmed zombie teardown");
        assert_manifest_empty(&browser_root);
        drop(zombie_helper);

        // 4. After a host reboot (`recorded_boot != now_boot`), stale record + temp clean up without
        //    inspecting or signalling any live process.
        let reboot_temp = browser_root.join("tmp").join("reused-reaped-post-reboot");
        let (reboot_record_id, reboot_leader_pid, _, reboot_helper) =
            spawn_reaped_leader_with_helper(&browser_root, &reboot_temp);
        let previous_boot = format!("{}-previous-boot", current_boot.unwrap());
        record_owned_process(
            &browser_root,
            &OwnedProcessRecord {
                record_id: reboot_record_id,
                kind: OwnedProcessKind::Adapter,
                pid: reboot_leader_pid,
                start_unique: Some(recorded_unique),
                start_version: Some(recorded_version),
                started_at: Some("Thu Jan 01 00:00:00 1970".to_owned()),
                group: reboot_leader_pid,
                session: 0,
                boot_id: Some(previous_boot),
                owned_temp_root: Some(reboot_temp.clone()),
                recorded_at_ms: 1,
            },
        )
        .unwrap();

        let reaped_after_reboot = reconcile_orphans_with_linux_inspector(data_dir, |_, _, _, _, _| {
            panic!("post-reboot stale record must clean up without inspecting or signalling live processes");
        });
        assert_eq!(reaped_after_reboot, 0);
        assert!(
            cf_process::identity::of(reboot_helper.pid).is_some_and(|id| id.unique == reboot_helper.unique),
            "live helper must never be signalled during post-reboot cleanup"
        );
        assert!(!reboot_temp.exists(), "post-reboot ephemeral temp dir must be cleaned up");
        assert_manifest_empty(&browser_root);
        drop(reboot_helper);
    }

    /// Real-kernel Linux regression for `T-1726` / `T-1728`:
    /// Verifies end-to-end against live `/proc` that when a recorded Linux leader has already been
    /// reaped (`/proc/<pid>/stat` absent) while a live process runs in PGID `rec.pid` on the same
    /// boot (as happens if PGID `rec.pid` was reused and its new leader was also reaped),
    /// `reconcile_orphans` spares the live process and retains the manifest record + temp dir,
    /// then cleans up once the group empties or after a reboot.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_reconcile_orphans_spares_reaped_leaderless_pgid_until_group_exits_or_reboots() {
        use cf_process::identity::LinuxRecordedLeaderState;

        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let browser_root = data_dir.join("browser");
        let current_boot = cf_process::identity::boot();
        assert!(current_boot.is_some(), "Linux test host must expose /proc/sys/kernel/random/boot_id");

        // 1. Same-boot reused-then-reaped PGID -> inspect returns ReapedWithUnconfirmedGroupMembers,
        //    reconcile_orphans spares the live helper and retains record + temp dir.
        let reaped_temp = browser_root.join("tmp").join("linux-reaped-pgid");
        let (record_id, leader_pid, leader_id, helper) = spawn_reaped_leader_with_helper(&browser_root, &reaped_temp);
        let actual_start = leader_id.unique >> 22;
        let older_recorded_start = actual_start.saturating_sub(500);
        let older_unique = ((older_recorded_start & 0x03ff_ffff_ffff) << 22) | (u64::from(leader_pid) & 0x003f_ffff);
        let older_version = (older_recorded_start as u32) ^ leader_pid;

        record_owned_process(
            &browser_root,
            &OwnedProcessRecord {
                record_id: record_id.clone(),
                kind: OwnedProcessKind::Adapter,
                pid: leader_pid,
                start_unique: Some(older_unique),
                start_version: Some(older_version),
                started_at: Some("Thu Jan 01 00:00:00 1970".to_owned()),
                group: leader_pid,
                session: 0,
                boot_id: current_boot.clone(),
                owned_temp_root: Some(reaped_temp.clone()),
                recorded_at_ms: 1,
            },
        )
        .unwrap();

        assert_eq!(
            cf_process::identity::inspect_linux_recorded_leader(
                leader_pid,
                leader_pid,
                older_unique,
                older_version,
                true,
            ),
            LinuxRecordedLeaderState::ReapedWithUnconfirmedGroupMembers
        );

        let svc = BrowserService::new();
        assert_eq!(svc.reconcile_orphans(data_dir), 0);
        assert!(
            cf_process::identity::of(helper.pid).is_some_and(|id| id.unique == helper.unique),
            "reconcile_orphans must spare live helper in reaped leaderless PGID"
        );
        let manifest_after = std::fs::read_to_string(browser_root.join(OWNED_PROCESSES_FILE)).unwrap();
        assert!(manifest_after.contains(&record_id), "unconfirmed record must be retained: {manifest_after}");
        assert!(reaped_temp.join("keep.txt").is_file(), "unconfirmed temp dir must be retained");

        // 2. Once helper exits -> real `/proc` reports GoneOrReused and stale record + temp clean up!
        helper.terminate_and_wait();
        assert_eq!(svc.reconcile_orphans(data_dir), 0);
        assert!(!reaped_temp.exists(), "stale temp dir must clean up once leaderless group exits");
        assert_manifest_empty(&browser_root);

        // 3. Post-reboot (`boot_id` mismatch) -> spares live process and cleans stale record + temp.
        let reboot_temp = browser_root.join("tmp").join("linux-reaped-pgid-reboot");
        let (reboot_record_id, reboot_leader_pid, _, reboot_helper) =
            spawn_reaped_leader_with_helper(&browser_root, &reboot_temp);
        let previous_boot = format!("{}-previous-boot", current_boot.unwrap());
        record_owned_process(
            &browser_root,
            &OwnedProcessRecord {
                record_id: reboot_record_id,
                kind: OwnedProcessKind::Adapter,
                pid: reboot_leader_pid,
                start_unique: Some(older_unique),
                start_version: Some(older_version),
                started_at: Some("Thu Jan 01 00:00:00 1970".to_owned()),
                group: reboot_leader_pid,
                session: 0,
                boot_id: Some(previous_boot),
                owned_temp_root: Some(reboot_temp.clone()),
                recorded_at_ms: 1,
            },
        )
        .unwrap();

        assert_eq!(svc.reconcile_orphans(data_dir), 0);
        assert!(
            cf_process::identity::of(reboot_helper.pid).is_some_and(|id| id.unique == reboot_helper.unique),
            "post-reboot cleanup must never signal live process"
        );
        assert!(!reboot_temp.exists(), "post-reboot stale temp dir must be cleaned up");
        assert_manifest_empty(&browser_root);
        drop(reboot_helper);
    }
}

mod login_handover_tests {
    use super::*;
    use crate::browser::sanitize::{
        sanitize_login_reason, validate_login_request_url, MAX_LOGIN_REASON_CHARS, MAX_LOGIN_URL_BYTES,
    };

    #[test]
    fn login_request_url_validation_and_reason_sanitization() {
        // Valid URLs and origin canonicalization (uppercase scheme/host, default :80/:443 dropped,
        // non-default ports preserved, IPv4, bracketed IPv6).
        for (raw, expected_origin) in [
            ("HTTPS://APP.Example.COM:443/login?next=/home", "https://app.example.com"),
            ("http://LOCALHOST:80/signin", "http://localhost"),
            ("https://example.com:80/login", "https://example.com:80"),
            ("http://example.com:443/login", "http://example.com:443"),
            ("http://127.0.0.1:8080/auth", "http://127.0.0.1:8080"),
            ("http://127.0.0.1:80/auth", "http://127.0.0.1"),
            ("http://[::1]:3000/login", "http://[::1]:3000"),
            ("https://[2001:DB8::1]:443/sso", "https://[2001:db8::1]"),
            ("https://sub-1.staging.example.org/login#frag", "https://sub-1.staging.example.org"),
        ] {
            let (valid_url, origin) = validate_login_request_url(raw).unwrap_or_else(|e| panic!("{raw:?}: {e}"));
            assert_eq!(valid_url, raw);
            assert_eq!(origin, expected_origin, "origin mismatch for {raw:?}");
        }

        // Exact 2048-byte URL accepted; 2049-byte URL rejected.
        let prefix = "https://example.com/";
        let exact_2048 = format!("{prefix}{}", "a".repeat(MAX_LOGIN_URL_BYTES - prefix.len()));
        assert_eq!(exact_2048.len(), MAX_LOGIN_URL_BYTES);
        assert!(validate_login_request_url(&exact_2048).is_ok());
        let over_2048 = format!("{exact_2048}a");
        assert_eq!(over_2048.len(), MAX_LOGIN_URL_BYTES + 1);
        assert!(validate_login_request_url(&over_2048).is_err());

        // Strict rejections: non-http(s) schemes, userinfo, backslashes, control chars, whitespace,
        // invalid ports, invalid/empty hosts.
        for bad in [
            "",
            "   ",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "chrome://settings",
            "ftp://example.com/login",
            "data:text/html,hi",
            "https://user:pass@example.com/login",
            "https://user@example.com/login",
            "https://@example.com/login",
            "https://evil.com\\@example.com/login",
            "https://evil.com\\path",
            "https://example.com/login\n",
            "https://example.com/lo\rgin",
            "https://example.com/lo\0gin",
            "https://example.com/lo\x1bgin",
            "https://example.com/a b",
            " https://example.com/login",
            "https://example.com:0/login",
            "https://example.com:65536/login",
            "https://example.com:/login",
            "https://example.com:abc/login",
            "https://",
            "https:///login",
            "https://.example.com/login",
            "https://example.com./login",
            "https://example..com/login",
            "https://-example.com/login",
            "https://example-.com/login",
            "https://999.999.999.999/login",
            "https://::1/login",
            "https://[::1/login",
            "https://[not-ipv6]/login",
        ] {
            assert!(validate_login_request_url(bad).is_err(), "must reject login URL {bad:?}");
        }

        // Reason sanitization: strips control chars, collapses newlines/whitespace, rejects empty,
        // caps at <= 200 UTF-8 characters safely.
        assert_eq!(
            sanitize_login_reason("  Need\tsign-in\nfor\r\nstaging\x00\x1b  app  ").unwrap(),
            "Need sign-in for staging app"
        );
        for empty in ["", "   ", "\n\t\r", "\x00\x07\x1b"] {
            assert!(sanitize_login_reason(empty).is_err(), "must reject empty reason {empty:?}");
        }
        let long_utf8 = "🔒 ".repeat(150);
        let capped = sanitize_login_reason(&long_utf8).unwrap();
        assert!(capped.chars().count() <= MAX_LOGIN_REASON_CHARS, "capped len={}", capped.chars().count());
        assert!(capped.ends_with("..."));
    }

    #[test]
    fn login_request_url_handles_non_ascii_without_panic_echo_or_host_canonicalization_mismatch() {
        // Non-ASCII strings where byte offset 7 or 8 falls inside a multi-byte UTF-8 character must
        // never panic and must never echo untrusted input in errors.
        for bad in [
            "abcdefé",
            "abcdefg\u{00e9}",
            "é",
            "abcdefé://example.com/login",
            "http://abcdefé/login",
            "https://é/",
            "canarysecret123://example.com/login",
            "javascript:canary_js_payload",
            "file:///canary/secret",
        ] {
            let err = validate_login_request_url(bad).expect_err(&format!("must reject {bad:?}"));
            for canary in ["abcdefé", "canarysecret123", "canary_js_payload", "canary", "javascript"] {
                assert!(!err.contains(canary), "error for {bad:?} must not echo untrusted input {canary:?}: {err}");
            }
        }

        // Non-canonical numeric/hex/octal/shorthand/trailing-dot IPv4 forms that JS `new URL()`
        // rewrites into IPv4 addresses must be strictly rejected with static errors.
        for bad_ip in [
            "https://0x7f000001/",
            "https://0X7F000001/login",
            "https://0x7f.0.0.1/",
            "https://0x/",
            "https://example.0x12/",
            "https://0177.0.0.1/",
            "https://127.0.0.01/",
            "https://2130706433/",
            "https://127.1/",
            "https://127.0.0.1./",
        ] {
            let err =
                validate_login_request_url(bad_ip).expect_err(&format!("must reject non-canonical IP {bad_ip:?}"));
            assert!(!err.contains("0x7f"), "must not echo host in error: {err}");
        }

        // Bracketed IPv6 WHATWG RFC 5952 compressed lowercase canonicalization + valid IPv4/hostnames.
        for (valid, expected_origin) in [
            ("https://[0:0::1]:443/x", "https://[::1]"),
            ("http://[0:0:0:0:0:0:0:0]:80/x", "http://[::]"),
            ("https://[2001:0DB8:0000:0000::1]:443/x", "https://[2001:db8::1]"),
            ("https://[::ffff:127.0.0.1]:443/x", "https://[::ffff:7f00:1]"),
            ("https://[2001:db8:0:1:1:1:1:1]/x", "https://[2001:db8:0:1:1:1:1:1]"),
            ("http://127.0.0.1:8080/auth", "http://127.0.0.1:8080"),
            ("https://0.0.0.0:443/login", "https://0.0.0.0"),
            ("https://192.168.1.25/login", "https://192.168.1.25"),
            ("https://Sub-1.Example.COM:443/login", "https://sub-1.example.com"),
        ] {
            let (returned_url, origin) = validate_login_request_url(valid).unwrap_or_else(|e| panic!("{valid:?}: {e}"));
            assert_eq!(returned_url, valid);
            assert_eq!(origin, expected_origin, "canonical origin mismatch for {valid:?}");
        }
    }

    #[test]
    fn login_expiry_notifier_never_runs_while_holding_start_reservation() {
        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let clock = Arc::new(cf_base::time::ManualClock::at(10_000));
        let (mock, _) = MockEngine::new();
        let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("TERM_PROGRAM", "Terminal")]);
        let svc = Arc::new(
            BrowserService::with_engine(Arc::new(mock))
                .with_env(env)
                .with_browser_root(browser_root)
                .with_clock(Arc::clone(&clock) as Arc<dyn cf_base::time::Clock>)
                .with_login_request_ttl(Duration::from_secs(60))
                .with_host_os("macos")
                .with_host_label("probe-host"),
        );

        let proj = test_project(1, "demo");
        let worker_id = 10i64;
        let worker = test_worker(worker_id, proj.id, "w1", Some(1));

        let observed_drained = Arc::new(Mutex::new(Vec::<(LoginResolution, bool)>::new()));
        let start_gate = Arc::clone(&svc.core.start_gate);
        let observed_probe = Arc::clone(&observed_drained);
        svc.set_login_notifier(Arc::new(move |_reqs, resolution| {
            let drained = start_gate.wait_member_drained(worker_id, Duration::ZERO);
            observed_probe.lock().unwrap().push((resolution, drained));
        }));

        // 1. Seed a pending request, expire it, then trigger expiry via `handle_board_call`.
        svc.handle_board_call(
            &worker,
            &proj,
            BoardCall::BrowserRun {
                target: BrowserTarget::Authenticated,
                action: BrowserAction::RequestLogin {
                    url: "https://first.example.test/login".to_owned(),
                    reason: "First login request".to_owned(),
                },
            },
        )
        .unwrap();

        svc.reaper.stop();
        clock.advance(60_000);
        svc.handle_board_call(
            &worker,
            &proj,
            BoardCall::BrowserRun {
                target: BrowserTarget::Authenticated,
                action: BrowserAction::RequestLogin {
                    url: "https://second.example.test/login".to_owned(),
                    reason: "Second login request triggers pre-reservation reap".to_owned(),
                },
            },
        )
        .unwrap();

        {
            let log = observed_drained.lock().unwrap();
            assert_eq!(log.len(), 1, "expiry notifier must have run once: {log:?}");
            assert_eq!(
                log[0],
                (LoginResolution::Expired, true),
                "no StartReservation may be held when login_notifier runs via handle_board_call"
            );
        }

        // 2. Also verify the direct `handle_board_call_reserved` path when expiry occurs AFTER the
        //    reservation was already acquired: `handle_request_login` must drop `reservation`
        //    BEFORE invoking `login_notifier`.
        svc.reaper.stop();
        clock.advance(60_000);
        let reservation = svc.reserve_start(StartScope::Isolated, Some(1), Some(worker_id), Some(1));
        svc.handle_board_call_reserved(
            &worker,
            &proj,
            1,
            None,
            reservation,
            &|| true,
            BoardCall::BrowserRun {
                target: BrowserTarget::Authenticated,
                action: BrowserAction::RequestLogin {
                    url: "https://third.example.test/login".to_owned(),
                    reason: "Third login request expires second inside reserved path".to_owned(),
                },
            },
        )
        .unwrap();

        let log = observed_drained.lock().unwrap();
        assert_eq!(log.len(), 2, "expiry notifier must have run again on reserved path: {log:?}");
        assert_eq!(
            log[1],
            (LoginResolution::Expired, true),
            "handle_request_login must drop StartReservation before invoking login_notifier"
        );
    }

    #[test]
    fn auth_snapshots_have_strictly_monotonic_updated_at_and_serialized_concurrent_open_dismiss() {
        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let clock = Arc::new(cf_base::time::ManualClock::at(500_000));
        let (mock, mock_state) = MockEngine::new();
        let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("TERM_PROGRAM", "Terminal")]);
        let identity = test_identity("macos");
        let svc = Arc::new(
            BrowserService::with_engine(Arc::new(mock))
                .with_env(env.clone())
                .with_browser_root(browser_root)
                .with_clock(Arc::clone(&clock) as Arc<dyn cf_base::time::Clock>)
                .with_login_request_ttl(Duration::from_secs(900))
                .with_host_os("macos")
                .with_host_label("mono-host"),
        );
        let proj = test_project(1, "demo");
        let worker = test_worker(10, proj.id, "w1", Some(1));
        let mut auth_rx = svc.subscribe_auth();

        // Part A: Rapid same-millisecond mutations with ManualClock held completely constant must
        // yield strictly increasing `updated_at_ms` across every mutation and broadcast!
        let mut prev_ts = svc.current_auth_status().updated_at_ms;
        for (url, reason) in [
            ("https://alpha.example.test/a", "First"),
            ("https://alpha.example.test/a2", "Update"),
            ("https://beta.example.test/b", "Second"),
        ] {
            svc.handle_board_call(
                &worker,
                &proj,
                BoardCall::BrowserRun {
                    target: BrowserTarget::Authenticated,
                    action: BrowserAction::RequestLogin { url: url.to_owned(), reason: reason.to_owned() },
                },
            )
            .unwrap();
            let ev = auth_rx.try_recv().expect("RequestLogin must broadcast");
            assert!(ev.updated_at_ms > prev_ts, "expected strictly monotonic ts: {} > {}", ev.updated_at_ms, prev_ts);
            prev_ts = ev.updated_at_ms;
        }

        let alpha_id = svc
            .current_auth_status()
            .pending_login_requests
            .iter()
            .find(|r| r.origin == "https://alpha.example.test")
            .unwrap()
            .id
            .clone();
        for req in [
            HostRequest::BrowserLoginDismiss { request_id: alpha_id },
            HostRequest::BrowserAuthOpen { url: Some("https://beta.example.test/b".to_owned()), focus_if_open: false },
            HostRequest::BrowserAuthResume,
            HostRequest::BrowserAuthStop,
            HostRequest::BrowserAuthClear,
        ] {
            let resp = svc.handle_host_request(req, &identity, &env, None);
            let HostResponse::BrowserAuth { session } = resp else {
                panic!("expected BrowserAuth response, got {resp:?}");
            };
            let ev = auth_rx.try_recv().expect("auth mutation must broadcast");
            assert_eq!(session.updated_at_ms, ev.updated_at_ms);
            assert!(
                ev.updated_at_ms > prev_ts,
                "same-ms auth mutation must strictly advance updated_at_ms: {} > {}",
                ev.updated_at_ms,
                prev_ts
            );
            prev_ts = ev.updated_at_ms;
        }

        // Part B: Deterministic concurrent BrowserAuthOpen + BrowserLoginDismiss interleaving:
        // pause Open right after `install_manual_session` drops `auth_op_lock` (before publishing),
        // run Dismiss to empty `pending_login_requests`, then release publication and verify BOTH
        // responses and ALL broadcasts serialize in non-decreasing `updated_at_ms` order with the
        // fresh empty pending list (never resurrecting the dismissed request).
        svc.handle_board_call(
            &worker,
            &proj,
            BoardCall::BrowserRun {
                target: BrowserTarget::Authenticated,
                action: BrowserAction::RequestLogin {
                    url: "https://race.example.test/login".to_owned(),
                    reason: "Race test".to_owned(),
                },
            },
        )
        .unwrap();
        while auth_rx.try_recv().is_ok() {}
        let race_req_id = svc.current_auth_status().pending_login_requests[0].id.clone();

        let (entered_start_tx, entered_start_rx) = std::sync::mpsc::channel::<()>();
        let (release_start_tx, release_start_rx) = std::sync::mpsc::channel::<()>();
        let release_start_rx = Arc::new(Mutex::new(release_start_rx));
        *mock_state.start_hook.lock().unwrap() = Some(Arc::new(move |launch| {
            if launch.mode == BrowserLaunchMode::ManualOnly {
                let _ = entered_start_tx.send(());
                let _ = release_start_rx.lock().unwrap().recv();
            }
        }));

        let svc_open = Arc::clone(&svc);
        let id_open = identity.clone();
        let env_open = env.clone();
        let open_handle = std::thread::spawn(move || {
            svc_open.handle_host_request(
                HostRequest::BrowserAuthOpen {
                    url: Some("https://race.example.test/login".to_owned()),
                    focus_if_open: false,
                },
                &id_open,
                &env_open,
                None,
            )
        });

        entered_start_rx.recv_timeout(Duration::from_secs(5)).expect("BrowserAuthOpen must reach start_in_env");
        *mock_state.start_hook.lock().unwrap() = None;

        // Hold `auth_publish_lock` before releasing `start_in_env` so Open completes
        // `install_manual_session`, drops `auth_op_lock`, and pauses right before publishing!
        let publish_guard = svc.core.auth_publish_lock.lock().unwrap();
        release_start_tx.send(()).unwrap();
        // Acquiring & dropping `auth_op_lock` deterministically proves Open finished installing
        // the manual session and exited `_auth_guard`.
        drop(svc.core.auth_op_lock.lock().unwrap());

        let svc_dismiss = Arc::clone(&svc);
        let id_dismiss = identity.clone();
        let env_dismiss = env.clone();
        let dismiss_handle = std::thread::spawn(move || {
            svc_dismiss.handle_host_request(
                HostRequest::BrowserLoginDismiss { request_id: race_req_id },
                &id_dismiss,
                &env_dismiss,
                None,
            )
        });

        // Wait until Dismiss has mutated `auth.entry` (removing the pending request) and reached
        // `publish_auth_changed`.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !svc.current_auth_status().pending_login_requests.is_empty() {
            assert!(std::time::Instant::now() < deadline, "Dismiss must remove pending request without blocking");
            std::thread::yield_now();
        }

        // Release publication so both Open and Dismiss serialize fresh snapshots on `auth_events`.
        drop(publish_guard);

        let open_resp = open_handle.join().unwrap();
        let dismiss_resp = dismiss_handle.join().unwrap();
        let HostResponse::BrowserAuth { session: open_session } = open_resp else {
            panic!("expected BrowserAuth from Open, got {open_resp:?}");
        };
        let HostResponse::BrowserAuth { session: dismiss_session } = dismiss_resp else {
            panic!("expected BrowserAuth from Dismiss, got {dismiss_resp:?}");
        };

        assert_eq!(open_session.state, BrowserAuthState::AwaitingLogin);
        assert!(
            open_session.pending_login_requests.is_empty(),
            "Open response must return fresh post-dismiss snapshot: {open_session:?}"
        );
        assert_eq!(dismiss_session.state, BrowserAuthState::AwaitingLogin);
        assert!(dismiss_session.pending_login_requests.is_empty());

        let mut events = Vec::new();
        while let Ok(ev) = auth_rx.try_recv() {
            events.push(ev);
        }
        assert_eq!(events.len(), 2, "both Open and Dismiss must publish serialized snapshots: {events:?}");
        assert!(
            events[0].updated_at_ms <= events[1].updated_at_ms,
            "broadcast snapshots must be ordered monotonically: {} <= {}",
            events[0].updated_at_ms,
            events[1].updated_at_ms
        );
        for ev in &events {
            assert_eq!(ev.state, BrowserAuthState::AwaitingLogin);
            assert!(
                ev.pending_login_requests.is_empty(),
                "stale pre-dismiss pending request must NEVER overwrite empty list: {ev:?}"
            );
        }
    }

    #[test]
    fn windows_session0_and_headless_macos_honestly_refuse_request_login_without_redirect() {
        let tmp = tempfile::tempdir().unwrap();
        let browser_root = tmp.path().join("browser");
        let (mock, _) = MockEngine::new();
        let proj = test_project(1, "demo");
        let worker = test_worker(10, proj.id, "w1", Some(1));

        // 1. Windows Session 0 (headless Windows service, no interactive SESSIONNAME) -> refused.
        let win_env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("CF4_RUN_MODE", "boot")]);
        let win_svc = BrowserService::with_engine(Arc::new(mock))
            .with_env(win_env)
            .with_browser_root(browser_root.clone())
            .with_host_os("windows")
            .with_host_label("win-svc-01");
        let err = win_svc
            .handle_board_call(
                &worker,
                &proj,
                BoardCall::BrowserRun {
                    target: BrowserTarget::Authenticated,
                    action: BrowserAction::RequestLogin {
                        url: "https://portal.example.test/login".to_owned(),
                        reason: "Need sign-in on Windows host".to_owned(),
                    },
                },
            )
            .expect_err("Windows Session 0 must refuse RequestLogin");
        assert!(
            matches!(err, BoardError::Refused(ref msg) if msg.contains("Session 0") && msg.contains("never silently redirects")),
            "unexpected Windows Session 0 error: {err:?}"
        );
        assert!(
            win_svc.current_auth_status().pending_login_requests.is_empty(),
            "refused Windows Session 0 RequestLogin must not register a pending request"
        );

        // 2. Headless macOS (boot daemon, no DISPLAY/TERM_PROGRAM) -> refused.
        let (mock2, _) = MockEngine::new();
        let mac_env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("CF4_RUN_MODE", "boot")]);
        let mac_svc = BrowserService::with_engine(Arc::new(mock2))
            .with_env(mac_env)
            .with_browser_root(browser_root.clone())
            .with_host_os("macos")
            .with_host_label("mac-daemon");
        let mac_err = mac_svc
            .handle_board_call(
                &worker,
                &proj,
                BoardCall::BrowserRun {
                    target: BrowserTarget::Isolated,
                    action: BrowserAction::RequestLogin {
                        url: "https://portal.example.test/login".to_owned(),
                        reason: "Need sign-in on headless macOS".to_owned(),
                    },
                },
            )
            .expect_err("headless macOS must refuse RequestLogin");
        assert!(
            matches!(mac_err, BoardError::Refused(ref msg) if msg.contains("headless macOS") && msg.contains("never silently redirects")),
            "unexpected headless macOS error: {mac_err:?}"
        );
        assert!(mac_svc.current_auth_status().pending_login_requests.is_empty());

        // 3. Headless Linux without Xvnc -> refuses naming Xvnc with zero silent laptop redirect!
        let (mock3, _) = MockEngine::new();
        let empty_bin = tmp.path().join("empty-bin");
        std::fs::create_dir_all(&empty_bin).unwrap();
        let linux_no_xvnc_env = Env::from_pairs([
            ("HOME", tmp.path().to_string_lossy().as_ref()),
            ("PATH", empty_bin.to_string_lossy().as_ref()),
        ]);
        let linux_svc = BrowserService::with_engine(Arc::new(mock3))
            .with_env(linux_no_xvnc_env)
            .with_browser_root(browser_root)
            .with_host_os("linux")
            .with_host_label("linux-box");
        let linux_err = linux_svc
            .handle_board_call(
                &worker,
                &proj,
                BoardCall::BrowserRun {
                    target: BrowserTarget::Authenticated,
                    action: BrowserAction::RequestLogin {
                        url: "https://portal.example.test/login".to_owned(),
                        reason: "Need remote sign-in".to_owned(),
                    },
                },
            )
            .expect_err("headless Linux without Xvnc must refuse RequestLogin");
        assert!(
            matches!(linux_err, BoardError::Refused(ref msg) if msg.contains("Xvnc") && msg.contains("never silently redirects")),
            "unexpected headless Linux error: {linux_err:?}"
        );
        assert!(linux_svc.current_auth_status().pending_login_requests.is_empty());
    }

    #[cfg(unix)]
    mod board_integration {
        use super::*;
        use cf_base::time::ManualClock;
        use cf_harness::{
            DeliveryDoor, Flag, Harness, HarnessCapabilities, HarnessMeta, InstallPaths, LaunchSpec, MemberLaunch,
            Named, StatusSource,
        };
        use cf_proto::CapabilityMode;

        use crate::board::{BoardConfig, BoardRuntime, Leftovers};
        use crate::registry::PaneRegistry;

        struct LoginSleepHarness;

        impl Harness for LoginSleepHarness {
            fn id(&self) -> &'static str {
                "claude"
            }
            fn meta(&self) -> HarnessMeta {
                HarnessMeta {
                    id: "claude",
                    display_name: "Claude Code",
                    program: "",
                    capabilities: HarnessCapabilities { supports_mcp: true },
                    install: InstallPaths::default(),
                    asks_folder_trust: false,
                    login_args: &[],
                }
            }
            fn flags(&self) -> &'static [Flag] {
                &[]
            }
            fn launch(&self, _: &MemberLaunch<'_>) -> LaunchSpec {
                LaunchSpec {
                    program: "/bin/sh".to_owned(),
                    args: vec!["-c".to_owned(), "exec /bin/sleep 60".to_owned()],
                    env: Vec::new(),
                    files: Vec::new(),
                    door: DeliveryDoor::TypedLine { enter_after_ms: 250 },
                    status: StatusSource { settle_ms: 400, first_turn_within_ms: 0, passive_permission_block: None },
                    briefed: true,
                    conversation: Named::NotKept,
                }
            }
        }

        struct HandoverBoardFixture {
            _tmp: tempfile::TempDir,
            ledger_path: PathBuf,
            rt: Arc<BoardRuntime>,
            browser: Arc<BrowserService>,
            mock_state: Arc<MockEngineState>,
            env: Env,
            identity: HostIdentity,
            proj_a: Project,
            proj_b: Project,
            w1_a: Member,
            w2_b: Member,
            w3_a: Member,
            w4_iso: Member,
            counsel_a: Member,
            t1_a: cf_ledger::Task,
            t2_b: cf_ledger::Task,
            t3_a: cf_ledger::Task,
            t4_iso: cf_ledger::Task,
        }

        impl HandoverBoardFixture {
            fn new_with(
                clock: Arc<dyn cf_base::time::Clock>,
                ttl: Duration,
                host_os: &str,
                extra_env: Vec<(&str, String)>,
            ) -> Self {
                let tmp = tempfile::tempdir().unwrap();
                let repo_a = tmp.path().join("repo-a");
                let repo_b = tmp.path().join("repo-b");
                std::fs::create_dir_all(&repo_a).unwrap();
                std::fs::create_dir_all(&repo_b).unwrap();
                let ledger_path = tmp.path().join("board.sqlite3");
                let ledger = cf_ledger::Ledger::open(&ledger_path).unwrap();

                let proj_a = ledger.project_add("proj-a", "Project A", &repo_a.to_string_lossy(), 1000).unwrap();
                let proj_b = ledger.project_add("proj-b", "Project B", &repo_b.to_string_lossy(), 1000).unwrap();

                let add_member = |project_id: i64, name: &str, role: MemberRole| {
                    ledger
                        .member_add(
                            &cf_ledger::NewMember {
                                project_id,
                                name,
                                role,
                                harness: "claude",
                                model: None,
                                effort: None,
                                model_name: None,
                                args: &[],
                                pass: &format!("legacy-{project_id}-{name}"),
                                tier: (role == MemberRole::Worker).then_some(cf_proto::Tier::Standard),
                                roles: &[],
                            },
                            1000,
                        )
                        .unwrap()
                };
                let _chief_a = add_member(proj_a.id, "chief", MemberRole::Chief);
                let _chief_b = add_member(proj_b.id, "chief", MemberRole::Chief);
                let w1_a = add_member(proj_a.id, "w1", MemberRole::Worker);
                let w3_a = add_member(proj_a.id, "w3", MemberRole::Worker);
                let w4_iso = add_member(proj_a.id, "w4", MemberRole::Worker);
                let counsel_a = add_member(proj_a.id, "counsel1", MemberRole::Counsel);
                let w2_b = add_member(proj_b.id, "w2", MemberRole::Worker);

                let add_task = |project_id: i64, title: &str, member_id: i64| {
                    let t = ledger.task_add(project_id, title, "Do work", 1000).unwrap();
                    ledger.task_set_assignee(t.id, Some(member_id), 1000).unwrap();
                    ledger.task_set_state(t.id, cf_proto::TaskState::Working, 1000).unwrap();
                    ledger.task(t.id).unwrap().unwrap()
                };
                let t1_a = add_task(proj_a.id, "Task 1", w1_a.id);
                let t3_a = add_task(proj_a.id, "Task 3", w3_a.id);
                let t4_iso = add_task(proj_a.id, "Task 4", w4_iso.id);
                let t2_b = add_task(proj_b.id, "Task 2", w2_b.id);

                let mut env_pairs: Vec<(String, String)> = vec![
                    ("HOME".to_owned(), tmp.path().to_string_lossy().into_owned()),
                    ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
                ];
                for (k, v) in extra_env {
                    env_pairs.push((k.to_owned(), v));
                }
                let env_refs: Vec<(&str, &str)> = env_pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                let env = Env::from_pairs(env_refs);
                let browser_root = tmp.path().join("browser");
                let (mock, mock_state) = MockEngine::new();
                let browser = Arc::new(
                    BrowserService::with_engine(Arc::new(mock))
                        .with_env(env.clone())
                        .with_browser_root(browser_root)
                        .with_clock(Arc::clone(&clock))
                        .with_login_request_ttl(ttl)
                        .with_host_os(host_os)
                        .with_host_label("TestHost"),
                );
                let cfg = BoardConfig {
                    ledger_path: ledger_path.clone(),
                    launches_root: tmp.path().join("launches"),
                    cf4: PathBuf::from("/usr/bin/true"),
                    env: env.clone(),
                    harnesses: vec![Arc::new(LoginSleepHarness)],
                    leftovers: Leftovers::End,
                    #[cfg(feature = "fault-inject")]
                    crash_at: None,
                };
                let rt = BoardRuntime::open_with_browser(
                    ledger,
                    clock,
                    cfg,
                    &tmp.path().join("host.sock"),
                    Arc::new(PaneRegistry::new()),
                    Arc::clone(&browser),
                    tokio::runtime::Handle::current(),
                )
                .unwrap();
                rt.host_capabilities_set(Some(CapabilityMode::ConsensFlow), None).unwrap();

                // Resume projects and start member terminals so every agent holds a real run grant
                // with `effective_browser == ConsensFlow`.
                rt.handle(None, Some(&proj_a.slug), None, None, BoardCall::ProjectResume).unwrap();
                rt.handle(None, Some(&proj_b.slug), None, None, BoardCall::ProjectResume).unwrap();
                for (slug, name) in [
                    (&proj_a.slug, "w1"),
                    (&proj_a.slug, "w3"),
                    (&proj_a.slug, "w4"),
                    (&proj_a.slug, "counsel1"),
                    (&proj_b.slug, "w2"),
                ] {
                    rt.handle(None, Some(slug), None, None, BoardCall::MemberStart { name: name.to_owned() }).unwrap();
                }

                let mut identity = test_identity(host_os);
                identity.hostname = "TestHost".to_owned();

                Self {
                    _tmp: tmp,
                    ledger_path,
                    rt,
                    browser,
                    mock_state,
                    env,
                    identity,
                    proj_a,
                    proj_b,
                    w1_a,
                    w2_b,
                    w3_a,
                    w4_iso,
                    counsel_a,
                    t1_a,
                    t2_b,
                    t3_a,
                    t4_iso,
                }
            }

            fn active_grant(&self, member_id: i64, task_id: Option<i64>) -> String {
                let conn = rusqlite::Connection::open(&self.ledger_path).unwrap();
                match task_id {
                    Some(tid) => conn
                        .query_row(
                            "SELECT token FROM run_grants WHERE member_id = ?1 AND task_id = ?2 AND revoked_at_ms IS NULL ORDER BY run_gen DESC LIMIT 1",
                            rusqlite::params![member_id, tid],
                            |r| r.get(0),
                        )
                        .unwrap(),
                    None => conn
                        .query_row(
                            "SELECT token FROM run_grants WHERE member_id = ?1 AND task_id IS NULL AND revoked_at_ms IS NULL ORDER BY run_gen DESC LIMIT 1",
                            rusqlite::params![member_id],
                            |r| r.get(0),
                        )
                        .unwrap(),
                }
            }

            fn board_notes_for(&self, project_id: i64, member_id: i64, task_id: Option<i64>) -> Vec<String> {
                let conn = rusqlite::Connection::open(&self.ledger_path).unwrap();
                let mut stmt = conn
                    .prepare(
                        "SELECT body FROM messages WHERE project_id = ?1 AND from_board = 1 AND to_member = ?2 AND kind = 'note' AND (?3 IS NULL OR task_id = ?3) ORDER BY id ASC",
                    )
                    .unwrap();
                stmt.query_map(rusqlite::params![project_id, member_id, task_id], |r| r.get(0))
                    .unwrap()
                    .map(Result::unwrap)
                    .collect()
            }
        }

        impl Drop for HandoverBoardFixture {
            fn drop(&mut self) {
                self.rt.closing();
                self.rt.closed();
                let _ = self.browser.stop_all_sessions();
            }
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn login_handover_merges_cross_project_wakes_all_keeps_distinct_origins_and_isolated_moving() {
            let clock = Arc::new(ManualClock::at(100_000));
            let fx = HandoverBoardFixture::new_with(
                Arc::clone(&clock) as Arc<dyn cf_base::time::Clock>,
                Duration::from_secs(900),
                "macos",
                Vec::new(),
            );
            let mut auth_rx = fx.browser.subscribe_auth();

            let g_w1 = fx.active_grant(fx.w1_a.id, Some(fx.t1_a.id));
            let g_w2 = fx.active_grant(fx.w2_b.id, Some(fx.t2_b.id));
            let g_w3 = fx.active_grant(fx.w3_a.id, Some(fx.t3_a.id));
            let g_w4 = fx.active_grant(fx.w4_iso.id, Some(fx.t4_iso.id));

            // 1. Seed an authenticated profile and have w1 hold ControlledPersistent while w4 holds
            //    an independent Isolated disposable session.
            assert!(matches!(
                fx.browser.handle_host_request(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false }, &fx.identity, &fx.env, None),
                HostResponse::BrowserAuth { session } if session.state == BrowserAuthState::AwaitingLogin
            ));
            assert!(matches!(
                fx.browser.handle_host_request(HostRequest::BrowserAuthResume, &fx.identity, &fx.env, None),
                HostResponse::BrowserAuth { session } if session.state == BrowserAuthState::Authenticated
            ));
            while auth_rx.try_recv().is_ok() {}

            let w4_open = fx
                .rt
                .handle(
                    Some(&g_w4),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun {
                        target: BrowserTarget::Isolated,
                        action: BrowserAction::Open {
                            url: "http://127.0.0.1:4100/work".to_owned(),
                            viewport: None,
                            color_scheme: None,
                        },
                    },
                )
                .unwrap();
            let BoardReply::BrowserAction { result: w4_res } = w4_open else { panic!("expected BrowserAction") };
            let iso_title_before = w4_res.title.clone();

            // Saved session reuse works seamlessly for w1.
            let w1_auth = fx
                .rt
                .handle(
                    Some(&g_w1),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
                )
                .unwrap();
            assert!(matches!(w1_auth, BoardReply::BrowserAction { result } if result.ok));
            let closes_before = fx.mock_state.closes.load(Ordering::SeqCst);

            // 2. w1 calls RequestLogin -> cleanly yields ONLY w1's ControlledPersistent session,
            //    keeps w4's Isolated session untouched, registers pending request, broadcasts!
            let req1 = fx
                .rt
                .handle(
                    Some(&g_w1),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun {
                        target: BrowserTarget::Authenticated,
                        action: BrowserAction::RequestLogin {
                            url: "HTTPS://APP.Example.COM:443/login?next=/dashboard".to_owned(),
                            reason: "Session expired\nneed staging sign-in".to_owned(),
                        },
                    },
                )
                .unwrap();
            let BoardReply::BrowserAction { result: req1_res } = req1 else { panic!("expected BrowserAction") };
            assert!(req1_res.ok);
            assert_eq!(req1_res.target, BrowserTarget::Authenticated);
            assert_eq!(req1_res.url.as_deref(), Some("https://app.example.com"));
            assert!(req1_res.observation.contains("https://app.example.com"));
            assert_eq!(
                fx.mock_state.closes.load(Ordering::SeqCst),
                closes_before + 1,
                "RequestLogin must cleanly yield the requester's own ControlledPersistent session"
            );
            // w4's Isolated session is completely untouched and reuses the exact same session!
            let w4_still = fx
                .rt
                .handle(
                    Some(&g_w4),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
                )
                .unwrap();
            let BoardReply::BrowserAction { result: w4_after } = w4_still else { panic!("expected BrowserAction") };
            assert_eq!(w4_after.title, iso_title_before, "Isolated session must not be closed by RequestLogin");

            let ev1 = auth_rx.try_recv().expect("RequestLogin must broadcast BrowserAuthChanged");
            assert_eq!(ev1.pending_login_requests.len(), 1);
            assert_eq!(ev1.pending_login_requests[0].host_label, "TestHost");
            assert_eq!(ev1.pending_login_requests[0].origin, "https://app.example.com");
            assert_eq!(ev1.pending_login_requests[0].requesters.len(), 1);
            assert_eq!(ev1.pending_login_requests[0].requesters[0].reason, "Session expired need staging sign-in");
            assert_eq!(
                ev1.pending_login_requests[0].requesters[0].task_id,
                Some(cf_proto::board::task_label(fx.t1_a.id))
            );

            // 3. Repeat from w1 (same project incarnation + member + task) dedups and updates reason/TTL.
            clock.advance(5_000);
            let _ = fx
                .rt
                .handle(
                    Some(&g_w1),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun {
                        target: BrowserTarget::Isolated,
                        action: BrowserAction::RequestLogin {
                            url: "https://app.example.com/login-v2".to_owned(),
                            reason: "Updated staging login reason".to_owned(),
                        },
                    },
                )
                .unwrap();
            let ev_dedup = auth_rx.try_recv().expect("repeat RequestLogin must broadcast updated snapshot");
            assert_eq!(ev_dedup.pending_login_requests.len(), 1);
            assert_eq!(ev_dedup.pending_login_requests[0].requesters.len(), 1);
            assert_eq!(ev_dedup.pending_login_requests[0].requesters[0].reason, "Updated staging login reason");
            assert_eq!(ev_dedup.pending_login_requests[0].expires_at_ms, 105_000 + 900_000);

            // 4. While w1's auto-opened manual sign-in is active (`AwaitingLogin`), ALL authenticated
            //    agent automation across projects (including w3) MUST stay suspended, AND cross-project
            //    equivalent RequestLogin from w2 merges cleanly WITHOUT interrupting or relaunching!
            let w3_suspended = fx
                .rt
                .handle(
                    Some(&g_w3),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
                )
                .unwrap_err();
            assert!(
                w3_suspended.to_string().contains("suspended"),
                "authenticated automation must be suspended while auto-opened sign-in is active: {w3_suspended}"
            );
            let manual_starts_before =
                fx.mock_state.starts.lock().unwrap().iter().filter(|l| l.mode == BrowserLaunchMode::ManualOnly).count();
            let closes_before_merge = fx.mock_state.closes.load(Ordering::SeqCst);

            let _ = fx
                .rt
                .handle(
                    Some(&g_w2),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun {
                        target: BrowserTarget::Authenticated,
                        action: BrowserAction::RequestLogin {
                            url: "https://app.example.com/settings".to_owned(),
                            reason: "Need staging login from proj-b".to_owned(),
                        },
                    },
                )
                .unwrap();
            assert_eq!(
                fx.mock_state.closes.load(Ordering::SeqCst),
                closes_before_merge,
                "duplicate/merged RequestLogin must NEVER close the active manual sign-in browser"
            );
            assert_eq!(
                fx.mock_state.starts.lock().unwrap().iter().filter(|l| l.mode == BrowserLaunchMode::ManualOnly).count(),
                manual_starts_before,
                "duplicate/merged RequestLogin must NEVER relaunch an already-active sign-in browser"
            );
            let ev_merged = auth_rx.try_recv().expect("cross-project merge must broadcast");
            assert_eq!(ev_merged.state, BrowserAuthState::AwaitingLogin);
            assert_eq!(ev_merged.active_login_origin.as_deref(), Some("https://app.example.com"));
            assert_eq!(ev_merged.pending_login_requests.len(), 1);
            assert_eq!(ev_merged.pending_login_requests[0].requesters.len(), 2);
            assert_eq!(ev_merged.pending_login_requests[0].requesters[0].project_slug, "proj-a");
            assert_eq!(ev_merged.pending_login_requests[0].requesters[1].project_slug, "proj-b");

            // 5. Distinct origin from w3 stays SEPARATE and NEVER interrupts w1's active sign-in!
            let _ = fx
                .rt
                .handle(
                    Some(&g_w3),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun {
                        target: BrowserTarget::Authenticated,
                        action: BrowserAction::RequestLogin {
                            url: "https://billing.example.org/signin".to_owned(),
                            reason: "Need billing portal sign-in".to_owned(),
                        },
                    },
                )
                .unwrap();
            let ev_two = auth_rx.try_recv().expect("distinct origin must broadcast");
            assert_eq!(ev_two.state, BrowserAuthState::AwaitingLogin);
            assert_eq!(ev_two.active_login_origin.as_deref(), Some("https://app.example.com"));
            assert_eq!(ev_two.pending_login_requests.len(), 2);
            assert_eq!(
                fx.mock_state.starts.lock().unwrap().iter().filter(|l| l.mode == BrowserLaunchMode::ManualOnly).count(),
                manual_starts_before,
                "distinct-origin RequestLogin must NEVER interrupt active sign-in for another origin"
            );

            // 6. Owner clicks `Done` (`BrowserAuthResume`) directly (without needing another Open!):
            //    clears ONLY `https://app.example.com`, wakes BOTH w1 and w2 with verification reminder,
            //    keeps `https://billing.example.org` pending and w4's Isolated session alive!
            let resumed = fx.browser.handle_host_request(HostRequest::BrowserAuthResume, &fx.identity, &fx.env, None);
            let HostResponse::BrowserAuth { session: after_resume } = resumed else {
                panic!("expected BrowserAuth on resume, got {resumed:?}");
            };
            assert_eq!(after_resume.state, BrowserAuthState::Authenticated);
            assert_eq!(after_resume.active_login_origin, None);
            assert_eq!(after_resume.pending_login_requests.len(), 1, "distinct origin must stay pending");
            assert_eq!(after_resume.pending_login_requests[0].origin, "https://billing.example.org");

            let notes_w1 = fx.board_notes_for(fx.proj_a.id, fx.w1_a.id, Some(fx.t1_a.id));
            let notes_w2 = fx.board_notes_for(fx.proj_b.id, fx.w2_b.id, Some(fx.t2_b.id));
            let notes_w3 = fx.board_notes_for(fx.proj_a.id, fx.w3_a.id, Some(fx.t3_a.id));
            assert_eq!(notes_w1.len(), 1, "w1 must receive wake note: {notes_w1:?}");
            assert!(
                notes_w1[0].contains("https://app.example.com")
                    && notes_w1[0].contains("Recheck access")
                    && notes_w1[0].contains("verify the intended page is actually accessible via open and inspect")
            );
            assert_eq!(notes_w2.len(), 1, "w2 in proj-b must receive wake note: {notes_w2:?}");
            assert!(notes_w2[0].contains("https://app.example.com") && notes_w2[0].contains("Recheck access"));
            assert!(notes_w3.is_empty(), "w3 waiting on distinct origin must not be woken yet: {notes_w3:?}");

            // w4's Isolated session STILL works throughout the entire handover!
            let w4_final = fx
                .rt
                .handle(
                    Some(&g_w4),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
                )
                .unwrap();
            assert!(matches!(w4_final, BoardReply::BrowserAction { result } if result.title == iso_title_before));

            // 7. Owner opens without a URL (`url: None`) + Resumes -> clears remaining pending requests and wakes w3.
            let _ = fx.browser.handle_host_request(
                HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
                &fx.identity,
                &fx.env,
                None,
            );
            let resumed_all =
                fx.browser.handle_host_request(HostRequest::BrowserAuthResume, &fx.identity, &fx.env, None);
            assert!(
                matches!(resumed_all, HostResponse::BrowserAuth { session } if session.pending_login_requests.is_empty()),
                "manual open without URL + resume must resolve all remaining pending login requests"
            );
            let notes_w3_after = fx.board_notes_for(fx.proj_a.id, fx.w3_a.id, Some(fx.t3_a.id));
            assert_eq!(notes_w3_after.len(), 1, "w3 must be woken on URL-less resume: {notes_w3_after:?}");
            assert!(notes_w3_after[0].contains("https://billing.example.org"));
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn login_request_expiry_reaps_automatically_and_notifies_waiting_requesters() {
            // Part A: Deterministic ManualClock expiry.
            let clock = Arc::new(ManualClock::at(50_000));
            let fx = HandoverBoardFixture::new_with(
                Arc::clone(&clock) as Arc<dyn cf_base::time::Clock>,
                Duration::from_secs(60),
                "macos",
                Vec::new(),
            );
            let mut auth_rx = fx.browser.subscribe_auth();
            let g_w1 = fx.active_grant(fx.w1_a.id, Some(fx.t1_a.id));
            let g_w2 = fx.active_grant(fx.w2_b.id, Some(fx.t2_b.id));

            for (grant, url) in [(&g_w1, "https://exp.example.test/a"), (&g_w2, "https://exp.example.test/b")] {
                let _ = fx
                    .rt
                    .handle(
                        Some(grant),
                        None,
                        None,
                        None,
                        BoardCall::BrowserRun {
                            target: BrowserTarget::Authenticated,
                            action: BrowserAction::RequestLogin {
                                url: url.to_owned(),
                                reason: "Need login before expiry".to_owned(),
                            },
                        },
                    )
                    .unwrap();
            }
            while auth_rx.try_recv().is_ok() {}

            // Just before TTL: still active, zero expiry notes.
            clock.advance(59_999);
            assert_eq!(fx.browser.reap_expired_login_requests(), 0);
            assert_eq!(fx.browser.current_auth_status().pending_login_requests.len(), 1);
            assert!(fx.board_notes_for(fx.proj_a.id, fx.w1_a.id, Some(fx.t1_a.id)).is_empty());

            // Crossing TTL: expires, broadcasts BrowserAuthChanged, informs EVERY waiting requester!
            clock.advance(1);
            assert_eq!(fx.browser.reap_expired_login_requests(), 1);
            let ev = auth_rx.try_recv().expect("expiry must broadcast BrowserAuthChanged");
            assert!(ev.pending_login_requests.is_empty());

            let notes_w1 = fx.board_notes_for(fx.proj_a.id, fx.w1_a.id, Some(fx.t1_a.id));
            let notes_w2 = fx.board_notes_for(fx.proj_b.id, fx.w2_b.id, Some(fx.t2_b.id));
            assert_eq!(notes_w1.len(), 1);
            assert!(
                notes_w1[0].contains("expired before sign-in completed")
                    && notes_w1[0].contains("do not assume access succeeded"),
                "{notes_w1:?}"
            );
            assert_eq!(notes_w2.len(), 1);
            assert!(notes_w2[0].contains("expired before sign-in completed"));
            drop(fx);

            // Part B: Real SystemClock + short TTL -> BackgroundReaper expires automatically!
            let fx_bg = HandoverBoardFixture::new_with(
                Arc::new(cf_base::time::SystemClock),
                Duration::from_millis(60),
                "macos",
                Vec::new(),
            );
            let mut bg_rx = fx_bg.browser.subscribe_auth();
            let g_bg = fx_bg.active_grant(fx_bg.w1_a.id, Some(fx_bg.t1_a.id));
            let _ = fx_bg
                .rt
                .handle(
                    Some(&g_bg),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun {
                        target: BrowserTarget::Authenticated,
                        action: BrowserAction::RequestLogin {
                            url: "https://bg-reap.example.test/login".to_owned(),
                            reason: "Test automatic background reaper expiry".to_owned(),
                        },
                    },
                )
                .unwrap();
            let _ = bg_rx.recv().await.unwrap(); // registration broadcast

            let cleared_ev = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let ev = bg_rx.recv().await.unwrap();
                    if ev.pending_login_requests.is_empty() {
                        return ev;
                    }
                }
            })
            .await
            .expect("background reaper must automatically clear expired login request and broadcast");
            assert!(cleared_ev.pending_login_requests.is_empty());

            let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            loop {
                let notes = fx_bg.board_notes_for(fx_bg.proj_a.id, fx_bg.w1_a.id, Some(fx_bg.t1_a.id));
                if !notes.is_empty() {
                    assert!(notes[0].contains("expired before sign-in completed"));
                    break;
                }
                assert!(tokio::time::Instant::now() < deadline, "background reaper must deliver expiry board note");
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn login_request_dismiss_and_clear_broadcast_and_notify_requesters() {
            let clock = Arc::new(ManualClock::at(20_000));
            let fx = HandoverBoardFixture::new_with(
                Arc::clone(&clock) as Arc<dyn cf_base::time::Clock>,
                Duration::from_secs(900),
                "macos",
                Vec::new(),
            );
            let mut auth_rx = fx.browser.subscribe_auth();
            let g_w1 = fx.active_grant(fx.w1_a.id, Some(fx.t1_a.id));
            let g_w2 = fx.active_grant(fx.w2_b.id, Some(fx.t2_b.id));
            let g_w3 = fx.active_grant(fx.w3_a.id, Some(fx.t3_a.id));

            // Empty request_id -> invalid-request.
            let bad = fx.browser.handle_host_request(
                HostRequest::BrowserLoginDismiss { request_id: "   ".to_owned() },
                &fx.identity,
                &fx.env,
                None,
            );
            assert!(matches!(bad, HostResponse::Error { ref code, .. } if code == "invalid-request"), "{bad:?}");

            // Register two distinct origins (w1 + w2 share origin A; w3 holds origin B).
            for (grant, url) in [
                (&g_w1, "https://alpha.example.test/login"),
                (&g_w2, "https://alpha.example.test/sso"),
                (&g_w3, "https://beta.example.test/login"),
            ] {
                let _ = fx
                    .rt
                    .handle(
                        Some(grant),
                        None,
                        None,
                        None,
                        BoardCall::BrowserRun {
                            target: BrowserTarget::Authenticated,
                            action: BrowserAction::RequestLogin {
                                url: url.to_owned(),
                                reason: "Need portal sign-in".to_owned(),
                            },
                        },
                    )
                    .unwrap();
            }
            while auth_rx.try_recv().is_ok() {}

            let pending = fx.browser.current_auth_status().pending_login_requests;
            assert_eq!(pending.len(), 2);
            let alpha_id = pending.iter().find(|r| r.origin == "https://alpha.example.test").unwrap().id.clone();

            // Dismiss origin A -> clears immediately, broadcasts, notifies BOTH w1 and w2; keeps origin B.
            let dismissed = fx.browser.handle_host_request(
                HostRequest::BrowserLoginDismiss { request_id: alpha_id.clone() },
                &fx.identity,
                &fx.env,
                None,
            );
            let HostResponse::BrowserAuth { session } = dismissed else {
                panic!("expected BrowserAuth on dismiss, got {dismissed:?}");
            };
            assert_eq!(session.pending_login_requests.len(), 1);
            assert_eq!(session.pending_login_requests[0].origin, "https://beta.example.test");
            let ev_dismiss = auth_rx.try_recv().expect("dismiss must broadcast BrowserAuthChanged");
            assert_eq!(ev_dismiss.pending_login_requests.len(), 1);

            for (proj_id, member_id, task_id) in
                [(fx.proj_a.id, fx.w1_a.id, Some(fx.t1_a.id)), (fx.proj_b.id, fx.w2_b.id, Some(fx.t2_b.id))]
            {
                let notes = fx.board_notes_for(proj_id, member_id, task_id);
                assert_eq!(notes.len(), 1);
                assert!(
                    notes[0].contains("https://alpha.example.test")
                        && notes[0].contains("was dismissed")
                        && notes[0].contains("do not assume access succeeded"),
                    "{notes:?}"
                );
            }
            assert!(fx.board_notes_for(fx.proj_a.id, fx.w3_a.id, Some(fx.t3_a.id)).is_empty());

            // Repeating dismiss for same ID is idempotent (no error, no duplicate notes, no broadcast).
            let again = fx.browser.handle_host_request(
                HostRequest::BrowserLoginDismiss { request_id: alpha_id },
                &fx.identity,
                &fx.env,
                None,
            );
            assert!(matches!(again, HostResponse::BrowserAuth { .. }));
            assert!(auth_rx.try_recv().is_err(), "idempotent dismiss must not emit duplicate broadcast");
            assert_eq!(fx.board_notes_for(fx.proj_a.id, fx.w1_a.id, Some(fx.t1_a.id)).len(), 1);

            // BrowserAuthClear clears remaining origin B, broadcasts, and notifies w3.
            let cleared = fx.browser.handle_host_request(HostRequest::BrowserAuthClear, &fx.identity, &fx.env, None);
            assert!(
                matches!(cleared, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Idle && session.pending_login_requests.is_empty()),
                "{cleared:?}"
            );
            let ev_clear = auth_rx.try_recv().expect("BrowserAuthClear must broadcast BrowserAuthChanged");
            assert!(ev_clear.pending_login_requests.is_empty());
            let notes_w3 = fx.board_notes_for(fx.proj_a.id, fx.w3_a.id, Some(fx.t3_a.id));
            assert_eq!(notes_w3.len(), 1);
            assert!(
                notes_w3[0].contains("https://beta.example.test")
                    && notes_w3[0].contains("was cleared")
                    && notes_w3[0].contains("do not assume access succeeded"),
                "{notes_w3:?}"
            );
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn login_handover_remote_headless_linux_with_fake_xvnc_opens_url_and_wakes_requester() {
            use std::os::unix::fs::PermissionsExt as _;

            let tmp_bin = tempfile::tempdir().unwrap();
            let fake_xvnc = tmp_bin.path().join("fake-xvnc.sh");
            std::fs::write(
                &fake_xvnc,
                "#!/bin/sh\nsock=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"-rfbunixpath\" ]; then sock=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nif [ -n \"$sock\" ]; then\n  python3 -c 'import socket,sys,time; s=socket.socket(socket.AF_UNIX); s.bind(sys.argv[1]); s.listen(4); time.sleep(30)' \"$sock\" &\nfi\nexec sleep 30\n",
            )
            .unwrap();
            std::fs::set_permissions(&fake_xvnc, std::fs::Permissions::from_mode(0o755)).unwrap();

            let clock = Arc::new(ManualClock::at(30_000));
            let fx = HandoverBoardFixture::new_with(
                Arc::clone(&clock) as Arc<dyn cf_base::time::Clock>,
                Duration::from_secs(900),
                "linux",
                vec![("CF4_XVNC_BIN", fake_xvnc.to_string_lossy().into_owned())],
            );
            let g_w1 = fx.active_grant(fx.w1_a.id, Some(fx.t1_a.id));

            // 1. Agent calls RequestLogin on headless Linux with Xvnc installed -> succeeds!
            let requested = fx
                .rt
                .handle(
                    Some(&g_w1),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun {
                        target: BrowserTarget::Authenticated,
                        action: BrowserAction::RequestLogin {
                            url: "https://remote-sso.example.test/login".to_owned(),
                            reason: "Need headless remote SSO sign-in".to_owned(),
                        },
                    },
                )
                .unwrap();
            assert!(matches!(requested, BoardReply::BrowserAction { result } if result.ok));
            let status = fx.browser.current_auth_status();
            assert!(status.interactive_viewer_available);
            assert_eq!(status.pending_login_requests.len(), 1);
            assert_eq!(status.pending_login_requests[0].url, "https://remote-sso.example.test/login");

            // 2. Owner opens ManualOnly directly to requested URL on headless Linux Xvnc display!
            let opened = fx.browser.handle_host_request(
                HostRequest::BrowserAuthOpen {
                    url: Some("https://remote-sso.example.test/login".to_owned()),
                    focus_if_open: false,
                },
                &fx.identity,
                &fx.env,
                None,
            );
            assert!(
                matches!(opened, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin),
                "{opened:?}"
            );
            {
                let starts = fx.mock_state.starts.lock().unwrap();
                let manual_launch = starts.iter().find(|l| l.mode == BrowserLaunchMode::ManualOnly).unwrap();
                assert_eq!(manual_launch.url.as_deref(), Some("https://remote-sso.example.test/login"));
            }

            // 3. Owner completes sign-in -> BrowserAuthResume clears request & wakes w1!
            let resumed = fx.browser.handle_host_request(HostRequest::BrowserAuthResume, &fx.identity, &fx.env, None);
            assert!(
                matches!(resumed, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated && session.pending_login_requests.is_empty()),
                "{resumed:?}"
            );
            let notes = fx.board_notes_for(fx.proj_a.id, fx.w1_a.id, Some(fx.t1_a.id));
            assert_eq!(notes.len(), 1);
            assert!(notes[0].contains("https://remote-sso.example.test") && notes[0].contains("Recheck access"));
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn login_request_denies_blind_and_counsel_and_cleans_up_on_lifecycle_events() {
            let clock = Arc::new(ManualClock::at(40_000));
            let fx = HandoverBoardFixture::new_with(
                Arc::clone(&clock) as Arc<dyn cf_base::time::Clock>,
                Duration::from_secs(900),
                "macos",
                Vec::new(),
            );
            let mut auth_rx = fx.browser.subscribe_auth();

            // 1. Counsel is strictly denied RequestLogin.
            let g_counsel = fx.active_grant(fx.counsel_a.id, None);
            for target in [BrowserTarget::Isolated, BrowserTarget::Authenticated] {
                let err = fx
                    .rt
                    .handle(
                        Some(&g_counsel),
                        None,
                        None,
                        None,
                        BoardCall::BrowserRun {
                            target,
                            action: BrowserAction::RequestLogin {
                                url: "https://counsel-denied.example.test/login".to_owned(),
                                reason: "Counsel must be denied".to_owned(),
                            },
                        },
                    )
                    .expect_err("Counsel must be denied RequestLogin");
                assert!(matches!(err, BoardError::NotAllowed(_)), "{err:?}");
            }

            // 2. Blind task is strictly hard-denied RequestLogin on BOTH Isolated AND Authenticated!
            let blind_worker = fx
                .rt
                .handle(
                    None,
                    Some(&fx.proj_a.slug),
                    None,
                    None,
                    BoardCall::MemberAdd {
                        session_id: None,
                        name: "w-blind".to_owned(),
                        role: MemberRole::Worker,
                        tier: Some(cf_proto::Tier::Standard),
                        harness: "claude".to_owned(),
                        model: None,
                        effort: None,
                        read: None,
                        args: Vec::new(),
                    },
                )
                .unwrap();
            let BoardReply::Member { .. } = blind_worker else { panic!("expected Member") };
            let blind_task_reply = fx
                .rt
                .handle(
                    None,
                    Some(&fx.proj_a.slug),
                    None,
                    None,
                    BoardCall::TaskNew {
                        title: "Blind task".to_owned(),
                        brief: "Isolated blind task".to_owned(),
                        assignee: Some("w-blind".to_owned()),
                        role: None,
                        tier: None,
                        after: None,
                        needs: None,
                        checks: None,
                        specs: None,
                        blind: true,
                    },
                )
                .unwrap();
            let BoardReply::Task { task: blind_task_view } = blind_task_reply else { panic!("expected Task") };
            let blind_tid = cf_proto::board::parse_label('T', &blind_task_view.id).unwrap();
            fx.rt
                .handle(None, Some(&fx.proj_a.slug), None, None, BoardCall::MemberStart { name: "w-blind".to_owned() })
                .unwrap();
            let blind_member_id: i64 = {
                let conn = rusqlite::Connection::open(&fx.ledger_path).unwrap();
                conn.query_row(
                    "SELECT id FROM members WHERE project_id = ?1 AND name = 'w-blind'",
                    rusqlite::params![fx.proj_a.id],
                    |r| r.get(0),
                )
                .unwrap()
            };
            let g_blind = fx.active_grant(blind_member_id, Some(blind_tid));

            for target in [BrowserTarget::Isolated, BrowserTarget::Authenticated] {
                let err = fx
                    .rt
                    .handle(
                        Some(&g_blind),
                        None,
                        None,
                        None,
                        BoardCall::BrowserRun {
                            target,
                            action: BrowserAction::RequestLogin {
                                url: "https://blind-denied.example.test/login".to_owned(),
                                reason: "Blind task must be denied".to_owned(),
                            },
                        },
                    )
                    .expect_err("blind task must be denied RequestLogin on every target");
                assert!(matches!(err, BoardError::NotAllowed(_)), "target={target:?} err={err:?}");
            }
            assert!(fx.browser.current_auth_status().pending_login_requests.is_empty());

            // 3. Stale requester cleanup on TaskCancel (zero wake notes, broadcasts removal!).
            let g_w1 = fx.active_grant(fx.w1_a.id, Some(fx.t1_a.id));
            let g_w3 = fx.active_grant(fx.w3_a.id, Some(fx.t3_a.id));
            let g_w2 = fx.active_grant(fx.w2_b.id, Some(fx.t2_b.id));

            let _ = fx
                .rt
                .handle(
                    Some(&g_w1),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun {
                        target: BrowserTarget::Authenticated,
                        action: BrowserAction::RequestLogin {
                            url: "https://cancel.example.test/login".to_owned(),
                            reason: "Wait for cancel cleanup".to_owned(),
                        },
                    },
                )
                .unwrap();
            while auth_rx.try_recv().is_ok() {}
            fx.rt
                .handle(
                    None,
                    Some(&fx.proj_a.slug),
                    None,
                    None,
                    BoardCall::TaskCancel {
                        task_id: cf_proto::board::task_label(fx.t1_a.id),
                        reason: Some("no longer needed".to_owned()),
                    },
                )
                .unwrap();
            let after_cancel = fx.browser.current_auth_status();
            assert!(after_cancel.pending_login_requests.is_empty());
            assert_ne!(
                after_cancel.state,
                BrowserAuthState::AwaitingLogin,
                "cancelling last requester must tear down auto-opened browser and end host pause: {after_cancel:?}"
            );
            assert!(auth_rx.try_recv().is_ok(), "TaskCancel cleanup must broadcast BrowserAuthChanged");
            assert!(fx.board_notes_for(fx.proj_a.id, fx.w1_a.id, Some(fx.t1_a.id)).is_empty());

            // 4. Stale requester cleanup on TaskAccept (zero wake notes, tears down auto-opened browser!).
            let _ = fx
                .rt
                .handle(
                    Some(&g_w3),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun {
                        target: BrowserTarget::Authenticated,
                        action: BrowserAction::RequestLogin {
                            url: "https://accept.example.test/login".to_owned(),
                            reason: "Wait for accept cleanup".to_owned(),
                        },
                    },
                )
                .unwrap();
            // Finish task 3 so it can be accepted cleanly.
            let _ = fx
                .rt
                .handle(
                    Some(&g_w3),
                    None,
                    None,
                    None,
                    BoardCall::TaskFinish {
                        task_id: Some(cf_proto::board::task_label(fx.t3_a.id)),
                        result: "Done without login".to_owned(),
                        outcome: None,
                        memory: None,
                    },
                )
                .unwrap();
            while auth_rx.try_recv().is_ok() {}
            fx.rt
                .handle(
                    None,
                    Some(&fx.proj_a.slug),
                    None,
                    None,
                    BoardCall::TaskAccept { task_id: cf_proto::board::task_label(fx.t3_a.id), outcome: None },
                )
                .unwrap();
            assert!(fx.browser.current_auth_status().pending_login_requests.is_empty());
            assert_ne!(
                fx.browser.current_auth_status().state,
                BrowserAuthState::AwaitingLogin,
                "accepting last requester must tear down auto-opened browser"
            );
            assert!(auth_rx.try_recv().is_ok(), "TaskAccept cleanup must broadcast BrowserAuthChanged");
            assert!(fx.board_notes_for(fx.proj_a.id, fx.w3_a.id, Some(fx.t3_a.id)).is_empty());

            // 4b. Stale requester cleanup on MemberStop (zero wake notes!).
            let g_w4 = fx.active_grant(fx.w4_iso.id, Some(fx.t4_iso.id));
            let _ = fx
                .rt
                .handle(
                    Some(&g_w4),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun {
                        target: BrowserTarget::Authenticated,
                        action: BrowserAction::RequestLogin {
                            url: "https://member-stop.example.test/login".to_owned(),
                            reason: "Wait for member stop cleanup".to_owned(),
                        },
                    },
                )
                .unwrap();
            while auth_rx.try_recv().is_ok() {}
            fx.rt
                .handle(None, Some(&fx.proj_a.slug), None, None, BoardCall::MemberStop { name: "w4".to_owned() })
                .unwrap();
            assert!(fx.browser.current_auth_status().pending_login_requests.is_empty());
            assert!(auth_rx.try_recv().is_ok(), "MemberStop cleanup must broadcast BrowserAuthChanged");
            assert!(fx.board_notes_for(fx.proj_a.id, fx.w4_iso.id, Some(fx.t4_iso.id)).is_empty());
            // Restart w4 so it can request login again for the ProjectClose test below.
            fx.rt
                .handle(None, Some(&fx.proj_a.slug), None, None, BoardCall::MemberStart { name: "w4".to_owned() })
                .unwrap();
            let g_w4 = fx.active_grant(fx.w4_iso.id, Some(fx.t4_iso.id));

            // 5. Stale requester cleanup on ProjectClose (preserves sibling project's requester!)
            //    and ProjectArchive, then ProjectRemove!
            for (grant, url) in [(&g_w4, "https://shared.example.test/a"), (&g_w2, "https://shared.example.test/b")] {
                let _ = fx
                    .rt
                    .handle(
                        Some(grant),
                        None,
                        None,
                        None,
                        BoardCall::BrowserRun {
                            target: BrowserTarget::Authenticated,
                            action: BrowserAction::RequestLogin {
                                url: url.to_owned(),
                                reason: "Wait across projects".to_owned(),
                            },
                        },
                    )
                    .unwrap();
            }
            assert_eq!(fx.browser.current_auth_status().pending_login_requests[0].requesters.len(), 2);
            while auth_rx.try_recv().is_ok() {}

            // Closing proj-a removes ONLY proj-a's requester, leaving proj-b's w2 pending with proj-b's URL!
            fx.rt.handle(None, Some(&fx.proj_a.slug), None, None, BoardCall::ProjectClose).unwrap();
            let after_close = fx.browser.current_auth_status().pending_login_requests;
            assert_eq!(after_close.len(), 1);
            assert_eq!(after_close[0].requesters.len(), 1);
            assert_eq!(after_close[0].requesters[0].project_slug, "proj-b");
            assert_eq!(
                after_close[0].url, "https://shared.example.test/b",
                "surviving project's URL must replace removed project's URL"
            );
            assert!(auth_rx.try_recv().is_ok(), "ProjectClose cleanup must broadcast BrowserAuthChanged");
            assert!(fx.board_notes_for(fx.proj_a.id, fx.w4_iso.id, Some(fx.t4_iso.id)).is_empty());

            // Archiving proj-a succeeds cleanly (and is safe/idempotent when empty).
            fx.rt.handle(None, Some(&fx.proj_a.slug), None, None, BoardCall::ProjectArchive).unwrap();
            assert_eq!(fx.browser.current_auth_status().pending_login_requests.len(), 1);

            // Removing proj-b clears proj-b's requester and drops the now-empty request!
            while auth_rx.try_recv().is_ok() {}
            fx.rt.handle(None, Some(&fx.proj_b.slug), None, None, BoardCall::ProjectRemove).unwrap();
            assert!(fx.browser.current_auth_status().pending_login_requests.is_empty());
            assert!(auth_rx.try_recv().is_ok(), "ProjectRemove cleanup must broadcast BrowserAuthChanged");
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn login_request_recomputes_url_from_surviving_requester_when_earlier_requester_removed() {
            let clock = Arc::new(ManualClock::at(60_000));
            let fx = HandoverBoardFixture::new_with(
                Arc::clone(&clock) as Arc<dyn cf_base::time::Clock>,
                Duration::from_secs(900),
                "macos",
                Vec::new(),
            );
            let g_w1 = fx.active_grant(fx.w1_a.id, Some(fx.t1_a.id));
            let g_w2 = fx.active_grant(fx.w2_b.id, Some(fx.t2_b.id));

            // 1. Project A requests `/a?tenant=a`, then Project B merges on the same origin with `/b?tenant=b`.
            fx.rt
                .handle(
                    Some(&g_w1),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun {
                        target: BrowserTarget::Authenticated,
                        action: BrowserAction::RequestLogin {
                            url: "https://tenant.example.test/a?tenant=a".to_owned(),
                            reason: "Project A tenant login".to_owned(),
                        },
                    },
                )
                .unwrap();
            fx.rt
                .handle(
                    Some(&g_w2),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun {
                        target: BrowserTarget::Authenticated,
                        action: BrowserAction::RequestLogin {
                            url: "https://tenant.example.test/b?tenant=b".to_owned(),
                            reason: "Project B tenant login".to_owned(),
                        },
                    },
                )
                .unwrap();

            let merged = fx.browser.current_auth_status().pending_login_requests;
            assert_eq!(merged.len(), 1);
            assert_eq!(merged[0].requesters.len(), 2);
            assert_eq!(merged[0].url, "https://tenant.example.test/a?tenant=a");

            // Same requester (Project A) updating its own URL refreshes the active group URL
            // without dropping Project B's stored URL.
            fx.rt
                .handle(
                    Some(&g_w1),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun {
                        target: BrowserTarget::Authenticated,
                        action: BrowserAction::RequestLogin {
                            url: "https://tenant.example.test/a2?tenant=a".to_owned(),
                            reason: "Project A updated URL".to_owned(),
                        },
                    },
                )
                .unwrap();
            let updated = fx.browser.current_auth_status().pending_login_requests;
            assert_eq!(updated.len(), 1);
            assert_eq!(updated[0].url, "https://tenant.example.test/a2?tenant=a");

            // 2. Closing Project A MUST remove Project A and recompute the surfaced URL to
            //    Project B's `/b?tenant=b` (NEVER retaining Project A's URL!).
            fx.rt.handle(None, Some(&fx.proj_a.slug), None, None, BoardCall::ProjectClose).unwrap();
            let after_close = fx.browser.current_auth_status().pending_login_requests;
            assert_eq!(after_close.len(), 1);
            assert_eq!(after_close[0].requesters.len(), 1);
            assert_eq!(after_close[0].requesters[0].project_slug, "proj-b");
            assert_eq!(
                after_close[0].url, "https://tenant.example.test/b?tenant=b",
                "closed project A's URL must NEVER be retained after project A closes"
            );
        }

        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn login_request_resume_resolves_only_active_manual_handover_never_second_or_saved_profile_resume() {
            let clock = Arc::new(ManualClock::at(70_000));
            let fx = HandoverBoardFixture::new_with(
                Arc::clone(&clock) as Arc<dyn cf_base::time::Clock>,
                Duration::from_secs(900),
                "macos",
                Vec::new(),
            );
            let g_w1 = fx.active_grant(fx.w1_a.id, Some(fx.t1_a.id));
            let g_w2 = fx.active_grant(fx.w2_b.id, Some(fx.t2_b.id));

            // 1. Register pending requests for origin A and origin B.
            for (grant, url, reason) in [
                (&g_w1, "https://app-a.example.test/login", "Need A"),
                (&g_w2, "https://app-b.example.test/login", "Need B"),
            ] {
                fx.rt
                    .handle(
                        Some(grant),
                        None,
                        None,
                        None,
                        BoardCall::BrowserRun {
                            target: BrowserTarget::Authenticated,
                            action: BrowserAction::RequestLogin { url: url.to_owned(), reason: reason.to_owned() },
                        },
                    )
                    .unwrap();
            }

            // 2. Open A + Resume -> resolves A, keeps B pending.
            assert!(matches!(
                fx.browser.handle_host_request(
                    HostRequest::BrowserAuthOpen { url: Some("https://app-a.example.test/login".to_owned()), focus_if_open: false },
                    &fx.identity,
                    &fx.env,
                    None,
                ),
                HostResponse::BrowserAuth { session } if session.state == BrowserAuthState::AwaitingLogin
            ));
            let resume1 = fx.browser.handle_host_request(HostRequest::BrowserAuthResume, &fx.identity, &fx.env, None);
            let HostResponse::BrowserAuth { session: s1 } = resume1 else {
                panic!("expected BrowserAuth on first resume, got {resume1:?}");
            };
            assert_eq!(s1.state, BrowserAuthState::Authenticated);
            assert_eq!(s1.pending_login_requests.len(), 1);
            assert_eq!(s1.pending_login_requests[0].origin, "https://app-b.example.test");
            assert_eq!(fx.board_notes_for(fx.proj_a.id, fx.w1_a.id, Some(fx.t1_a.id)).len(), 1);
            assert!(fx.board_notes_for(fx.proj_b.id, fx.w2_b.id, Some(fx.t2_b.id)).is_empty());

            // 3. Second Resume WITHOUT opening manual sign-in -> MUST resolve ZERO pending requests!
            let resume2 = fx.browser.handle_host_request(HostRequest::BrowserAuthResume, &fx.identity, &fx.env, None);
            let HostResponse::BrowserAuth { session: s2 } = resume2 else {
                panic!("expected BrowserAuth on second resume, got {resume2:?}");
            };
            assert_eq!(s2.state, BrowserAuthState::Authenticated);
            assert_eq!(
                s2.pending_login_requests.len(),
                1,
                "second Resume must NOT resolve unrelated pending request B"
            );
            assert_eq!(s2.pending_login_requests[0].origin, "https://app-b.example.test");
            assert!(
                fx.board_notes_for(fx.proj_b.id, fx.w2_b.id, Some(fx.t2_b.id)).is_empty(),
                "w2 must NOT be woken by second Resume"
            );

            // 4. Ordinary saved-profile Stop -> Resume (no manual Open) transitions Stopped -> Authenticated
            //    while STILL keeping pending request B unresolved!
            assert!(matches!(
                fx.browser.handle_host_request(HostRequest::BrowserAuthStop, &fx.identity, &fx.env, None),
                HostResponse::BrowserAuth { session } if session.state == BrowserAuthState::Stopped
            ));
            let saved_resume =
                fx.browser.handle_host_request(HostRequest::BrowserAuthResume, &fx.identity, &fx.env, None);
            let HostResponse::BrowserAuth { session: s_saved } = saved_resume else {
                panic!("expected BrowserAuth on saved-profile resume, got {saved_resume:?}");
            };
            assert_eq!(s_saved.state, BrowserAuthState::Authenticated);
            assert_eq!(
                s_saved.pending_login_requests.len(),
                1,
                "ordinary saved-profile Resume without manual Open must keep pending request B"
            );
            assert!(fx.board_notes_for(fx.proj_b.id, fx.w2_b.id, Some(fx.t2_b.id)).is_empty());

            // 5. Explicit URL-less BrowserAuthOpen { url: None } + Resume DOES resolve B and wake w2!
            assert!(matches!(
                fx.browser.handle_host_request(HostRequest::BrowserAuthOpen { url: None, focus_if_open: false }, &fx.identity, &fx.env, None),
                HostResponse::BrowserAuth { session } if session.state == BrowserAuthState::AwaitingLogin
            ));
            let manual_urlless_resume =
                fx.browser.handle_host_request(HostRequest::BrowserAuthResume, &fx.identity, &fx.env, None);
            let HostResponse::BrowserAuth { session: s_final } = manual_urlless_resume else {
                panic!("expected BrowserAuth on URL-less resume, got {manual_urlless_resume:?}");
            };
            assert_eq!(s_final.state, BrowserAuthState::Authenticated);
            assert!(
                s_final.pending_login_requests.is_empty(),
                "explicit URL-less BrowserAuthOpen + Resume must resolve remaining pending requests"
            );
            let notes_w2 = fx.board_notes_for(fx.proj_b.id, fx.w2_b.id, Some(fx.t2_b.id));
            assert_eq!(notes_w2.len(), 1);
            assert!(notes_w2[0].contains("https://app-b.example.test"));
        }

        #[tokio::test]
        async fn login_request_and_show_browser_share_the_desktop_fence_until_dismissal_or_expiry() {
            let tmp = tempfile::tempdir().unwrap();
            let lock = tmp.path().join("session.lock");
            let (peer, _request) =
                BrowserService::desktop_test_browser_in_session(&tmp.path().join("peer"), &lock, || {});
            let clock = Arc::new(ManualClock::at(100_000));
            let fx = HandoverBoardFixture::new_with(
                clock.clone(),
                Duration::from_secs(60),
                "macos",
                vec![(crate::desktop::session_lock::DESKTOP_LOCK_PATH_ENV, lock.to_string_lossy().into_owned())],
            );
            let grant = fx.active_grant(fx.w1_a.id, Some(fx.t1_a.id));
            let url = "https://login.example.test/account";
            let request = || {
                let action = BrowserAction::RequestLogin { url: url.to_owned(), reason: "Sign in".to_owned() };
                let call = BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action };
                fx.rt.handle(Some(&grant), None, None, None, call).unwrap();
            };
            let show = || {
                fx.browser.handle_host_request(
                    HostRequest::BrowserAuthOpen { url: Some(url.to_owned()), focus_if_open: true },
                    &fx.identity,
                    &fx.env,
                    None,
                )
            };

            // An occupied peer must prevent both launches without stranding the automatic claim.
            let worker = peer.try_desktop_worker().unwrap();
            let prior = fx.browser.current_auth_status().state;
            request();
            let pending = fx.browser.current_auth_status();
            assert_eq!(pending.state, prior);
            assert!(pending.pending_login_requests[0].open_error.is_some());
            assert!(matches!(show(), HostResponse::Error { code, .. } if code == "browser-cleanup-pending"));
            assert!(fx.mock_state.starts.lock().unwrap().is_empty());
            drop(worker);

            assert!(
                matches!(show(), HostResponse::BrowserAuth { session } if session.state == BrowserAuthState::AwaitingLogin)
            );
            assert!(!peer.desktop_allowed() && peer.try_desktop_worker().is_none());
            let dismiss = HostRequest::BrowserLoginDismiss { request_id: pending.pending_login_requests[0].id.clone() };
            assert!(matches!(
                fx.browser.handle_host_request(dismiss, &fx.identity, &fx.env, None),
                HostResponse::BrowserAuth { .. }
            ));
            assert!(peer.desktop_allowed() && peer.try_desktop_worker().is_some());

            // A fresh automatic open also fences other homes, and expiry releases them.
            request();
            assert_eq!(fx.browser.current_auth_status().state, BrowserAuthState::AwaitingLogin);
            assert!(!peer.desktop_allowed() && peer.try_desktop_worker().is_none());
            clock.advance(60_000);
            fx.browser.reap_expired_login_requests();
            assert!(fx.browser.current_auth_status().pending_login_requests.is_empty());
            assert!(peer.desktop_allowed() && peer.try_desktop_worker().is_some());
        }

        /// `m-6131` end-to-end host contract tests:
        /// 1. `requestLogin` auto-opens `ManualOnly` directly to requested URL (`active_login_origin`).
        /// 2. `Show browser` (`focus_if_open: true`) focuses the live manual browser without relaunching
        ///    or interrupting, and refuses interrupting a different origin's active sign-in (`browser-auth-busy`).
        /// 3. `Dismiss` cleanly ends an auto-opened manual session (preserving saved profile) without
        ///    closing a manually-opened Settings browser or another origin's active sign-in.
        /// 4. Transient auto-open failure surfaces actionable `open_error` on the pending request, and
        ///    retrying via `Show browser` succeeds and clears `open_error`.
        /// 5. Another agent's active `ControlledPersistent` session is NEVER closed when a second agent
        ///    calls `requestLogin`.
        #[tokio::test]
        async fn request_login_auto_open_show_browser_focus_dismiss_cleanup_open_error_and_active_agent_protection() {
            let clock = Arc::new(cf_base::time::ManualClock::at(500_000));
            let fx = HandoverBoardFixture::new_with(
                Arc::clone(&clock) as Arc<dyn cf_base::time::Clock>,
                Duration::from_secs(900),
                "macos",
                Vec::new(),
            );
            let g_w1 = fx.active_grant(fx.w1_a.id, Some(fx.t1_a.id));
            let g_w2 = fx.active_grant(fx.w2_b.id, Some(fx.t2_b.id));
            let g_w3 = fx.active_grant(fx.w3_a.id, Some(fx.t3_a.id));

            // 1. Auto-open failure (e.g. transient browser launch failure) registers pending request
            //    with actionable `open_error`, then `Show browser` retries and clears `open_error`!
            fx.mock_state.fail_next_start.store(true, Ordering::SeqCst);
            let res_fail = fx
                .rt
                .handle(
                    Some(&g_w1),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun {
                        target: BrowserTarget::Authenticated,
                        action: BrowserAction::RequestLogin {
                            url: "https://portal.example.com/signin?next=/home".to_owned(),
                            reason: "Sign in to portal".to_owned(),
                        },
                    },
                )
                .unwrap();
            assert!(matches!(res_fail, BoardReply::BrowserAction { ref result } if result.ok));
            let after_fail = fx.browser.current_auth_status();
            assert_eq!(after_fail.pending_login_requests.len(), 1);
            assert!(
                after_fail.pending_login_requests[0].open_error.is_some(),
                "transient auto-open failure must surface open_error on For You item: {after_fail:?}"
            );
            assert_ne!(after_fail.state, BrowserAuthState::AwaitingLogin);

            // `Show browser` (`focus_if_open: true`) retries launch, opens browser, and clears `open_error`!
            let starts_before_retry = fx.mock_state.starts.lock().unwrap().len();
            let shown_retry = fx.browser.handle_host_request(
                HostRequest::BrowserAuthOpen {
                    url: Some("https://portal.example.com/signin?next=/home".to_owned()),
                    focus_if_open: true,
                },
                &fx.identity,
                &fx.env,
                None,
            );
            let HostResponse::BrowserAuth { session: s_retry } = shown_retry else {
                panic!("expected BrowserAuth on Show browser retry: {shown_retry:?}");
            };
            assert_eq!(s_retry.state, BrowserAuthState::AwaitingLogin);
            assert_eq!(s_retry.active_login_origin.as_deref(), Some("https://portal.example.com"));
            assert_eq!(s_retry.pending_login_requests[0].open_error, None);
            assert_eq!(fx.mock_state.starts.lock().unwrap().len(), starts_before_retry + 1);

            // 2. Clicking `Show browser` again while already open focuses WITHOUT relaunching!
            let focus_before = fx.mock_state.focus_calls.load(Ordering::SeqCst);
            let starts_before_focus = fx.mock_state.starts.lock().unwrap().len();
            let focused = fx.browser.handle_host_request(
                HostRequest::BrowserAuthOpen {
                    url: Some("https://portal.example.com/signin?next=/home".to_owned()),
                    focus_if_open: true,
                },
                &fx.identity,
                &fx.env,
                None,
            );
            assert!(
                matches!(focused, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin)
            );
            assert_eq!(fx.mock_state.focus_calls.load(Ordering::SeqCst), focus_before + 1);
            assert_eq!(
                fx.mock_state.starts.lock().unwrap().len(),
                starts_before_focus,
                "Show browser must focus without restarting/interrupting active sign-in"
            );

            // 3. Second origin queues cleanly; `Show browser` on origin B while origin A is active
            //    refuses with `browser-auth-busy` instead of hijacking origin A!
            let _ = fx
                .rt
                .handle(
                    Some(&g_w2),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun {
                        target: BrowserTarget::Authenticated,
                        action: BrowserAction::RequestLogin {
                            url: "https://other.example.org/login".to_owned(),
                            reason: "Sign in to other portal".to_owned(),
                        },
                    },
                )
                .unwrap();
            let hijack = fx.browser.handle_host_request(
                HostRequest::BrowserAuthOpen {
                    url: Some("https://other.example.org/login".to_owned()),
                    focus_if_open: true,
                },
                &fx.identity,
                &fx.env,
                None,
            );
            assert!(
                matches!(hijack, HostResponse::Error { ref code, .. } if code == "browser-auth-busy"),
                "Show browser for another origin must not interrupt active sign-in: {hijack:?}"
            );

            // 4. Dismissing origin A cleanly ends its auto-opened manual session (keeping saved profile!)
            //    without touching origin B's pending request!
            let portal_id = fx
                .browser
                .current_auth_status()
                .pending_login_requests
                .iter()
                .find(|r| r.origin == "https://portal.example.com")
                .unwrap()
                .id
                .clone();
            let closes_before_dismiss = fx.mock_state.closes.load(Ordering::SeqCst);
            let dismissed = fx.browser.handle_host_request(
                HostRequest::BrowserLoginDismiss { request_id: portal_id },
                &fx.identity,
                &fx.env,
                None,
            );
            let HostResponse::BrowserAuth { session: s_dismissed } = dismissed else {
                panic!("expected BrowserAuth on dismiss: {dismissed:?}");
            };
            assert_eq!(s_dismissed.state, BrowserAuthState::Stopped);
            assert_eq!(s_dismissed.active_login_origin, None);
            assert_eq!(s_dismissed.pending_login_requests.len(), 1);
            assert_eq!(s_dismissed.pending_login_requests[0].origin, "https://other.example.org");
            assert_eq!(
                fx.mock_state.closes.load(Ordering::SeqCst),
                closes_before_dismiss + 1,
                "Dismiss must cleanly end manual session opened for that request"
            );
            assert!(
                super::auth::AuthRegistry::host_profile_exists_on_disk(&fx.browser.browser_root_in(&fx.env)).unwrap(),
                "Dismiss must keep the host-shared profile on disk"
            );

            // Complete origin B via Show browser + Done -> Authenticated!
            let open_b = fx.browser.handle_host_request(
                HostRequest::BrowserAuthOpen {
                    url: Some("https://other.example.org/login".to_owned()),
                    focus_if_open: true,
                },
                &fx.identity,
                &fx.env,
                None,
            );
            assert!(
                matches!(open_b, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin)
            );
            let done_b = fx.browser.handle_host_request(HostRequest::BrowserAuthResume, &fx.identity, &fx.env, None);
            assert!(
                matches!(done_b, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated && session.pending_login_requests.is_empty())
            );

            // 5. While w3 holds an active ControlledPersistent session, w2 calling RequestLogin
            //    MUST NOT close w3's active ControlledPersistent session!
            let _ = fx
                .rt
                .handle(
                    Some(&g_w3),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
                )
                .unwrap();
            let closes_while_w3 = fx.mock_state.closes.load(Ordering::SeqCst);
            let _ = fx
                .rt
                .handle(
                    Some(&g_w2),
                    None,
                    None,
                    None,
                    BoardCall::BrowserRun {
                        target: BrowserTarget::Authenticated,
                        action: BrowserAction::RequestLogin {
                            url: "https://third.example.net/login".to_owned(),
                            reason: "Need third site".to_owned(),
                        },
                    },
                )
                .unwrap();
            assert_eq!(
                fx.mock_state.closes.load(Ordering::SeqCst),
                closes_while_w3,
                "RequestLogin from w2 must never close w3's active ControlledPersistent session"
            );
            let s_deferred = fx.browser.current_auth_status();
            assert_eq!(s_deferred.state, BrowserAuthState::Authenticated);
            assert_eq!(s_deferred.pending_login_requests.len(), 1);
            assert_eq!(s_deferred.pending_login_requests[0].origin, "https://third.example.net");
        }

        /// `T-1961` regression covering Blockers #1, #3, #4, #5, and #6:
        /// - #1: Real two-Person `HostServer` IPC connections: foreign Person B calling
        ///   `BrowserLoginDismiss` on Person A's bound active sign-in is refused with
        ///   `browser-auth-busy` and zero mutation; unidentified (`None`) caller also refused.
        /// - #3: Blocked readiness probe inside `requestLogin` auto-open: atomic claim prevents a
        ///   concurrent agent from reserving/launching `ControlledPersistent` during the probe.
        /// - #4: Removing one of two merged requesters keeps auto-opened browser alive; removing
        ///   the last requester tears down the auto-opened browser and frees the next queued origin;
        ///   manual Settings browser is preserved across requester cancellation.
        /// - #5: Blank Settings `BrowserAuthOpen { url: None }` (`UnspecifiedUrl`) + two queued
        ///   origins refuses ambiguous `Show browser` (`focus_if_open: true`) with `browser-auth-busy`,
        ///   while explicit Settings `Resume` resolves cleanly.
        /// - #6: Failed yield of requester's own controlled browser STILL registers the `For You`
        ///   pending request with `open_error` (retryable via `Show browser`), and `Dismiss`
        ///   drain failure returns `browser-cleanup-pending` instead of discarding it.
        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn t1961_blocker_regressions_two_person_dismiss_atomic_claim_cleanup_blank_settings_and_yield_failure() {
            // --- Blocker #1: Two real Person IPC connections over HostServer ---
            {
                let tmp = tempfile::tempdir().unwrap();
                let sock = tmp.path().join("dismiss-owner.sock");
                let browser_root = tmp.path().join("browser");
                let env = Env::from_pairs([
                    ("HOME", tmp.path().to_string_lossy().as_ref()),
                    ("CF4_BROWSER_ROOT", browser_root.to_string_lossy().as_ref()),
                    ("TERM_PROGRAM", "iTerm.app"),
                    ("DISPLAY", ":99"),
                ]);
                let (mock, _) = MockEngine::new();
                let browser = Arc::new(
                    BrowserService::with_engine(Arc::new(mock))
                        .with_env(env.clone())
                        .with_browser_root(browser_root.clone()),
                );
                let proj = test_project(1, "alpha");
                let worker = test_worker(10, proj.id, "w1", Some(1));

                // Both the agent and the two IPC clients use the same mock interactive
                // desktop. Headless Linux has its own Xvnc test.
                let config = BoardConfig {
                    ledger_path: tmp.path().join("board.sqlite3"),
                    launches_root: tmp.path().join("launches"),
                    cf4: "/usr/bin/true".into(),
                    env: env.clone(),
                    harnesses: Vec::new(),
                    leftovers: Leftovers::default(),
                    #[cfg(feature = "fault-inject")]
                    crash_at: None,
                };
                let server =
                    Arc::new(crate::HostServer::new(&sock).with_browser(Arc::clone(&browser)).with_board(config));
                let shutdown = server.shutdown_handle();
                let run_srv = Arc::clone(&server);
                let srv_task = tokio::spawn(async move { run_srv.run().await });
                for _ in 0..100 {
                    if sock.exists() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }

                // Register + auto-open a login request.
                browser
                    .handle_board_call(
                        &worker,
                        &proj,
                        BoardCall::BrowserRun {
                            target: BrowserTarget::Authenticated,
                            action: BrowserAction::RequestLogin {
                                url: "https://secure.example.test/login".to_owned(),
                                reason: "Owner login needed".to_owned(),
                            },
                        },
                    )
                    .unwrap();
                let req_id = browser.current_auth_status().pending_login_requests[0].id.clone();

                let (person_a, _) = crate::HostClient::connect(&sock, "ui-window-a").await.unwrap();
                let (person_b, _) = crate::HostClient::connect(&sock, "ui-window-b").await.unwrap();

                // Person A binds ownership of the active sign-in via `Show browser` (`focus_if_open: true`).
                let bound = person_a
                    .request(HostRequest::BrowserAuthOpen {
                        url: Some("https://secure.example.test/login".to_owned()),
                        focus_if_open: true,
                    })
                    .await
                    .unwrap();
                assert!(
                    matches!(bound, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin)
                );

                // Person B calling `BrowserLoginDismiss` MUST be refused with `browser-auth-busy`
                // and MUST NOT remove the pending request or tear down Person A's sign-in!
                let b_dismiss =
                    person_b.request(HostRequest::BrowserLoginDismiss { request_id: req_id.clone() }).await.unwrap();
                assert!(
                    matches!(b_dismiss, HostResponse::Error { ref code, .. } if code == "browser-auth-busy"),
                    "foreign Person connection must not dismiss Person A's bound sign-in: {b_dismiss:?}"
                );
                let after_b = browser.current_auth_status();
                assert_eq!(after_b.state, BrowserAuthState::AwaitingLogin);
                assert_eq!(after_b.pending_login_requests.len(), 1);
                assert_eq!(after_b.pending_login_requests[0].id, req_id);

                // Direct unidentified (`None`) caller is ALSO refused while bound to Person A!
                let anon_dismiss = browser.handle_host_request(
                    HostRequest::BrowserLoginDismiss { request_id: req_id.clone() },
                    &test_identity("macos"),
                    &env,
                    None,
                );
                assert!(
                    matches!(anon_dismiss, HostResponse::Error { ref code, .. } if code == "browser-auth-busy"),
                    "missing owner identity must be refused for bound session: {anon_dismiss:?}"
                );

                // Person A (the owning window) CAN dismiss cleanly and tears down the browser.
                let a_dismiss =
                    person_a.request(HostRequest::BrowserLoginDismiss { request_id: req_id }).await.unwrap();
                assert!(
                    matches!(a_dismiss, HostResponse::BrowserAuth { ref session } if session.pending_login_requests.is_empty() && session.state != BrowserAuthState::AwaitingLogin),
                    "{a_dismiss:?}"
                );

                drop(person_a);
                drop(person_b);
                let _ = shutdown.send(true);
                let _ = srv_task.await;
            }

            // --- Blocker #3: Atomic claim during blocked readiness probe ---
            {
                let clock = Arc::new(cf_base::time::ManualClock::at(600_000));
                let fx = HandoverBoardFixture::new_with(
                    Arc::clone(&clock) as Arc<dyn cf_base::time::Clock>,
                    Duration::from_secs(900),
                    "macos",
                    Vec::new(),
                );
                let g_w1 = fx.active_grant(fx.w1_a.id, Some(fx.t1_a.id));
                let g_w2 = fx.active_grant(fx.w2_b.id, Some(fx.t2_b.id));
                // Reach Authenticated state first so w2 could otherwise start ControlledPersistent.
                let _ = fx.browser.handle_host_request(
                    HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
                    &fx.identity,
                    &fx.env,
                    None,
                );
                let _ = fx.browser.handle_host_request(HostRequest::BrowserAuthResume, &fx.identity, &fx.env, None);
                assert_eq!(fx.browser.current_auth_status().state, BrowserAuthState::Authenticated);

                let (entered_probe_tx, entered_probe_rx) = std::sync::mpsc::channel::<()>();
                let (release_probe_tx, release_probe_rx) = std::sync::mpsc::channel::<()>();
                let entered_probe_tx = Arc::new(Mutex::new(Some(entered_probe_tx)));
                let release_probe_rx = Arc::new(Mutex::new(release_probe_rx));
                *fx.mock_state.probe_hook.lock().unwrap() = Some(Arc::new(move || {
                    if let Some(tx) = entered_probe_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                        let _ = release_probe_rx.lock().unwrap().recv();
                    }
                }));

                let rt_w1 = Arc::clone(&fx.rt);
                let g1 = g_w1.clone();
                let t_w1 = std::thread::spawn(move || {
                    rt_w1.handle(
                        Some(&g1),
                        None,
                        None,
                        None,
                        BoardCall::BrowserRun {
                            target: BrowserTarget::Authenticated,
                            action: BrowserAction::RequestLogin {
                                url: "https://atomic.example.test/login".to_owned(),
                                reason: "Probe race".to_owned(),
                            },
                        },
                    )
                });

                entered_probe_rx.recv_timeout(Duration::from_secs(5)).expect("w1 must reach blocked probe");

                // While w1 is paused inside `persistent_runtime_ready`, w2 attempts Authenticated
                // Inspect: MUST be refused as suspended (never launching ControlledPersistent!).
                let starts_before_w2 = fx.mock_state.starts.lock().unwrap().len();
                let w2_err = fx
                    .rt
                    .handle(
                        Some(&g_w2),
                        None,
                        None,
                        None,
                        BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
                    )
                    .unwrap_err();
                assert!(
                    w2_err.to_string().contains("suspended"),
                    "concurrent agent must be refused while auto-open claim is probing: {w2_err}"
                );
                assert_eq!(fx.mock_state.starts.lock().unwrap().len(), starts_before_w2);

                *fx.mock_state.probe_hook.lock().unwrap() = None;
                release_probe_tx.send(()).unwrap();
                t_w1.join().unwrap().unwrap();
                assert_eq!(fx.browser.current_auth_status().state, BrowserAuthState::AwaitingLogin);
            }

            // --- Blocker #4, #5, #6: Merged cancel preservation + last-requester teardown + next origin,
            //     blank Settings refusal of ambiguous Show, failed yield preservation, and Dismiss drain error ---
            {
                let clock = Arc::new(cf_base::time::ManualClock::at(700_000));
                let fx = HandoverBoardFixture::new_with(
                    Arc::clone(&clock) as Arc<dyn cf_base::time::Clock>,
                    Duration::from_secs(900),
                    "macos",
                    Vec::new(),
                );
                let g_w1 = fx.active_grant(fx.w1_a.id, Some(fx.t1_a.id));
                let g_w2 = fx.active_grant(fx.w2_b.id, Some(fx.t2_b.id));
                let g_w3 = fx.active_grant(fx.w3_a.id, Some(fx.t3_a.id));

                // #4: Merged origin A (w1 + w2) + queued origin B (w3).
                for (grant, url, reason) in [
                    (&g_w1, "https://merged.example.test/a", "Need merged A"),
                    (&g_w2, "https://merged.example.test/b", "Also need merged A"),
                    (&g_w3, "https://next.example.org/login", "Need next B"),
                ] {
                    fx.rt
                        .handle(
                            Some(grant),
                            None,
                            None,
                            None,
                            BoardCall::BrowserRun {
                                target: BrowserTarget::Authenticated,
                                action: BrowserAction::RequestLogin { url: url.to_owned(), reason: reason.to_owned() },
                            },
                        )
                        .unwrap();
                }
                assert_eq!(fx.browser.current_auth_status().state, BrowserAuthState::AwaitingLogin);
                assert_eq!(
                    fx.browser.current_auth_status().active_login_origin.as_deref(),
                    Some("https://merged.example.test")
                );

                // Cancelling ONLY w1 (w2 still survives on merged.example.test) MUST keep browser open!
                fx.rt
                    .handle(
                        None,
                        Some(&fx.proj_a.slug),
                        None,
                        None,
                        BoardCall::TaskCancel { task_id: cf_proto::board::task_label(fx.t1_a.id), reason: None },
                    )
                    .unwrap();
                assert_eq!(fx.browser.current_auth_status().state, BrowserAuthState::AwaitingLogin);
                assert_eq!(fx.browser.current_auth_status().pending_login_requests.len(), 2);

                // Closing proj_b removes LAST requester (w2) for merged.example.test -> tears down
                // auto-opened browser cleanly, ends AwaitingLogin, and lets origin B open immediately!
                fx.rt.handle(None, Some(&fx.proj_b.slug), None, None, BoardCall::ProjectClose).unwrap();
                let after_last = fx.browser.current_auth_status();
                assert_ne!(after_last.state, BrowserAuthState::AwaitingLogin);
                assert_eq!(after_last.pending_login_requests.len(), 1);
                assert_eq!(after_last.pending_login_requests[0].origin, "https://next.example.org");

                // Origin B can now open cleanly via Show browser!
                let open_b = fx.browser.handle_host_request(
                    HostRequest::BrowserAuthOpen {
                        url: Some("https://next.example.org/login".to_owned()),
                        focus_if_open: true,
                    },
                    &fx.identity,
                    &fx.env,
                    None,
                );
                assert!(
                    matches!(open_b, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin)
                );

                // #6b: Dismiss while drain fails (`close_pending_count = 1`) surfaces `browser-cleanup-pending`!
                let next_id = fx.browser.current_auth_status().pending_login_requests[0].id.clone();
                fx.mock_state.close_pending_count.store(1, Ordering::SeqCst);
                let dismiss_pending = fx.browser.handle_host_request(
                    HostRequest::BrowserLoginDismiss { request_id: next_id },
                    &fx.identity,
                    &fx.env,
                    None,
                );
                assert!(
                    matches!(dismiss_pending, HostResponse::Error { ref code, .. } if code == "browser-cleanup-pending"),
                    "Dismiss must surface drain cleanup-pending failure to owner: {dismiss_pending:?}"
                );
                assert!(fx.browser.current_auth_status().pending_login_requests.is_empty());
                // Retry Stop cleans up pending handle cleanly.
                let _ = fx.browser.handle_host_request(HostRequest::BrowserAuthStop, &fx.identity, &fx.env, None);

                // #5: Blank Settings `BrowserAuthOpen { url: None }` + two queued origins:
                //     `Show browser` (`focus_if_open: true`) for a specific origin MUST refuse with
                //     `browser-auth-busy`, while explicit Settings `BrowserAuthResume` resolves all!
                let open_blank = fx.browser.handle_host_request(
                    HostRequest::BrowserAuthOpen { url: None, focus_if_open: false },
                    &fx.identity,
                    &fx.env,
                    None,
                );
                assert!(
                    matches!(open_blank, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin && session.active_login_origin.is_none())
                );
                let g_w4 = fx.active_grant(fx.w4_iso.id, Some(fx.t4_iso.id));
                for (grant, url) in [(&g_w3, "https://q1.example.test/login"), (&g_w4, "https://q2.example.org/login")]
                {
                    fx.rt
                        .handle(
                            Some(grant),
                            None,
                            None,
                            None,
                            BoardCall::BrowserRun {
                                target: BrowserTarget::Authenticated,
                                action: BrowserAction::RequestLogin {
                                    url: url.to_owned(),
                                    reason: "Queued behind blank Settings".to_owned(),
                                },
                            },
                        )
                        .unwrap();
                }
                let ambiguous_show = fx.browser.handle_host_request(
                    HostRequest::BrowserAuthOpen {
                        url: Some("https://q1.example.test/login".to_owned()),
                        focus_if_open: true,
                    },
                    &fx.identity,
                    &fx.env,
                    None,
                );
                assert!(
                    matches!(ambiguous_show, HostResponse::Error { ref code, .. } if code == "browser-auth-busy"),
                    "Show browser for specific origin must refuse while blank Settings browser is open: {ambiguous_show:?}"
                );
                // Explicit Settings Resume resolves both and grants Authenticated!
                let settings_resume =
                    fx.browser.handle_host_request(HostRequest::BrowserAuthResume, &fx.identity, &fx.env, None);
                assert!(
                    matches!(settings_resume, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::Authenticated && session.pending_login_requests.is_empty())
                );

                // #6a: Failed yield of requester's own controlled browser STILL registers For You
                //      item with `open_error` and recovers cleanly on `Show browser` retry!
                let _ = fx
                    .rt
                    .handle(
                        Some(&g_w3),
                        None,
                        None,
                        None,
                        BoardCall::BrowserRun { target: BrowserTarget::Authenticated, action: BrowserAction::Inspect },
                    )
                    .unwrap();
                fx.mock_state.close_pending_count.store(1, Ordering::SeqCst);
                let yield_fail_res = fx
                    .rt
                    .handle(
                        Some(&g_w3),
                        None,
                        None,
                        None,
                        BoardCall::BrowserRun {
                            target: BrowserTarget::Authenticated,
                            action: BrowserAction::RequestLogin {
                                url: "https://retry-yield.example.test/login".to_owned(),
                                reason: "Yield cleanup pending".to_owned(),
                            },
                        },
                    )
                    .unwrap();
                assert!(matches!(yield_fail_res, BoardReply::BrowserAction { ref result } if result.ok));
                let after_yield_fail = fx.browser.current_auth_status();
                assert_eq!(after_yield_fail.pending_login_requests.len(), 1);
                assert_eq!(after_yield_fail.pending_login_requests[0].origin, "https://retry-yield.example.test");
                assert!(
                    after_yield_fail.pending_login_requests[0]
                        .open_error
                        .as_deref()
                        .is_some_and(|e| e.contains("cleanup is still pending")),
                    "failed yield must surface open_error on For You item: {after_yield_fail:?}"
                );
                // Retrying `Show browser` drains pending cleanup, opens cleanly, and clears `open_error`!
                let retried = fx.browser.handle_host_request(
                    HostRequest::BrowserAuthOpen {
                        url: Some("https://retry-yield.example.test/login".to_owned()),
                        focus_if_open: true,
                    },
                    &fx.identity,
                    &fx.env,
                    None,
                );
                assert!(
                    matches!(retried, HostResponse::BrowserAuth { ref session } if session.state == BrowserAuthState::AwaitingLogin && session.pending_login_requests[0].open_error.is_none())
                );
            }

            // --- `T-1963` High #4: Cancelling the ONLY requester during blocked readiness probe
            //     AND during `ManualOnly` `start_in_env` spawn MUST unwind cleanly (zero orphaned
            //     `AwaitingLogin` pause and zero leaked browser)! ---
            {
                let clock = Arc::new(cf_base::time::ManualClock::at(800_000));
                let fx = HandoverBoardFixture::new_with(
                    Arc::clone(&clock) as Arc<dyn cf_base::time::Clock>,
                    Duration::from_secs(900),
                    "macos",
                    Vec::new(),
                );
                let g_w1 = fx.active_grant(fx.w1_a.id, Some(fx.t1_a.id));
                let g_w3 = fx.active_grant(fx.w3_a.id, Some(fx.t3_a.id));

                // 4a: Cancel last requester while paused inside `persistent_runtime_ready` probe!
                let (in_probe_tx, in_probe_rx) = std::sync::mpsc::channel::<()>();
                let (go_probe_tx, go_probe_rx) = std::sync::mpsc::channel::<()>();
                let in_probe_tx = Arc::new(Mutex::new(Some(in_probe_tx)));
                let go_probe_rx = Arc::new(Mutex::new(go_probe_rx));
                *fx.mock_state.probe_hook.lock().unwrap() = Some(Arc::new(move || {
                    if let Some(tx) = in_probe_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                        let _ = go_probe_rx.lock().unwrap().recv();
                    }
                }));

                let starts_before_probe_cancel = fx.mock_state.starts.lock().unwrap().len();
                let rt_p = Arc::clone(&fx.rt);
                let g1 = g_w1.clone();
                let t_probe = std::thread::spawn(move || {
                    rt_p.handle(
                        Some(&g1),
                        None,
                        None,
                        None,
                        BoardCall::BrowserRun {
                            target: BrowserTarget::Authenticated,
                            action: BrowserAction::RequestLogin {
                                url: "https://cancel-probe.example.test/login".to_owned(),
                                reason: "Cancel during probe".to_owned(),
                            },
                        },
                    )
                });
                in_probe_rx.recv_timeout(Duration::from_secs(5)).expect("must enter blocked probe");

                // Cancel w1's task while probe is blocked!
                fx.rt
                    .handle(
                        None,
                        Some(&fx.proj_a.slug),
                        None,
                        None,
                        BoardCall::TaskCancel { task_id: cf_proto::board::task_label(fx.t1_a.id), reason: None },
                    )
                    .unwrap();
                *fx.mock_state.probe_hook.lock().unwrap() = None;
                go_probe_tx.send(()).unwrap();
                t_probe.join().unwrap().unwrap();

                let after_probe_cancel = fx.browser.current_auth_status();
                assert!(after_probe_cancel.pending_login_requests.is_empty());
                assert_ne!(
                    after_probe_cancel.state,
                    BrowserAuthState::AwaitingLogin,
                    "cancelling during probe MUST unwind claim and never leave host paused: {after_probe_cancel:?}"
                );
                assert_eq!(
                    fx.mock_state.starts.lock().unwrap().len(),
                    starts_before_probe_cancel,
                    "cancelling during probe must launch ZERO ManualOnly browsers"
                );

                // 4b: Cancel last requester while paused inside `ManualOnly` `start_in_env` spawn
                //     WITH an initialized saved profile on disk -> MUST close stale browser,
                //     unwind `AwaitingLogin`, AND preserve `.cf4-handover-interrupted` (`T-1965`)
                //     so `Resume` refuses `browser-handover-interrupted` BOTH immediately AND
                //     after a host restart!
                let browser_root = fx.browser.browser_root_in(&fx.env);
                let profile_default = browser_root.join("host-profile").join("Default");
                std::fs::create_dir_all(&profile_default).unwrap();
                std::fs::write(profile_default.join("Cookies"), b"sqlite-cookies-data").unwrap();
                std::fs::write(browser_root.join("host-profile").join("Local State"), b"{}").unwrap();

                let (in_spawn_tx, in_spawn_rx) = std::sync::mpsc::channel::<()>();
                let (go_spawn_tx, go_spawn_rx) = std::sync::mpsc::channel::<()>();
                let in_spawn_tx = Arc::new(Mutex::new(Some(in_spawn_tx)));
                let go_spawn_rx = Arc::new(Mutex::new(go_spawn_rx));
                *fx.mock_state.start_hook.lock().unwrap() = Some(Arc::new(move |launch| {
                    if launch.mode == BrowserLaunchMode::ManualOnly {
                        if let Some(tx) = in_spawn_tx.lock().unwrap().take() {
                            let _ = tx.send(());
                            let _ = go_spawn_rx.lock().unwrap().recv();
                        }
                    }
                }));

                let closes_before_spawn_cancel = fx.mock_state.closes.load(Ordering::SeqCst);
                let rt_s = Arc::clone(&fx.rt);
                let g3 = g_w3.clone();
                let t_spawn = std::thread::spawn(move || {
                    rt_s.handle(
                        Some(&g3),
                        None,
                        None,
                        None,
                        BoardCall::BrowserRun {
                            target: BrowserTarget::Authenticated,
                            action: BrowserAction::RequestLogin {
                                url: "https://cancel-spawn.example.test/login".to_owned(),
                                reason: "Cancel during spawn".to_owned(),
                            },
                        },
                    )
                });
                in_spawn_rx.recv_timeout(Duration::from_secs(5)).expect("must enter ManualOnly start_in_env");

                // Cancel w3's task while ManualOnly browser is mid-spawn!
                fx.rt
                    .handle(
                        None,
                        Some(&fx.proj_a.slug),
                        None,
                        None,
                        BoardCall::TaskCancel { task_id: cf_proto::board::task_label(fx.t3_a.id), reason: None },
                    )
                    .unwrap();
                *fx.mock_state.start_hook.lock().unwrap() = None;
                go_spawn_tx.send(()).unwrap();
                t_spawn.join().unwrap().unwrap();

                let after_spawn_cancel = fx.browser.current_auth_status();
                assert!(after_spawn_cancel.pending_login_requests.is_empty());
                assert_ne!(
                    after_spawn_cancel.state,
                    BrowserAuthState::AwaitingLogin,
                    "cancelling during spawn MUST close stale browser and unwind AwaitingLogin: {after_spawn_cancel:?}"
                );
                assert_eq!(
                    fx.mock_state.closes.load(Ordering::SeqCst),
                    closes_before_spawn_cancel + 1,
                    "stale ManualOnly session rejected at install_manual_session MUST be closed immediately"
                );
                let resume_after_spawn_cancel =
                    fx.browser.handle_host_request(HostRequest::BrowserAuthResume, &fx.identity, &fx.env, None);
                assert!(
                    matches!(resume_after_spawn_cancel, HostResponse::Error { ref code, .. } if code == "browser-handover-interrupted"),
                    "Resume after cancelling an already-spawned browser MUST refuse browser-handover-interrupted: {resume_after_spawn_cancel:?}"
                );
                // Simulate host restart with a fresh BrowserService on the same `browser_root`!
                let (fresh_mock, _) = MockEngine::new();
                let restarted = BrowserService::with_engine(Arc::new(fresh_mock))
                    .with_env(fx.env.clone())
                    .with_browser_root(browser_root);
                let resume_after_restart =
                    restarted.handle_host_request(HostRequest::BrowserAuthResume, &fx.identity, &fx.env, None);
                assert!(
                    matches!(resume_after_restart, HostResponse::Error { ref code, .. } if code == "browser-handover-interrupted"),
                    "Resume after host restart MUST still refuse browser-handover-interrupted until fresh CleanZero exit: {resume_after_restart:?}"
                );
            }

            // --- `T-1965` High #2: Same-origin replacement during probe AND spawn + `Show browser`
            //     cancellation during probe MUST bind strictly to request ID + URL! ---
            {
                // 4c-probe: Block A's probe, cancel A, register B for a DIFFERENT tenant path on
                // the SAME origin before releasing A -> A MUST NOT launch `/tenant-a`, and B MUST
                // launch `/tenant-b` matching `For You`!
                let clock = Arc::new(cf_base::time::ManualClock::at(850_000));
                let fx = HandoverBoardFixture::new_with(
                    Arc::clone(&clock) as Arc<dyn cf_base::time::Clock>,
                    Duration::from_secs(900),
                    "macos",
                    Vec::new(),
                );
                let g_a = fx.active_grant(fx.w1_a.id, Some(fx.t1_a.id));
                let g_b = fx.active_grant(fx.w2_b.id, Some(fx.t2_b.id));

                let (in_probe_tx, in_probe_rx) = std::sync::mpsc::channel::<()>();
                let (go_probe_tx, go_probe_rx) = std::sync::mpsc::channel::<()>();
                let in_probe_tx = Arc::new(Mutex::new(Some(in_probe_tx)));
                let go_probe_rx = Arc::new(Mutex::new(go_probe_rx));
                *fx.mock_state.probe_hook.lock().unwrap() = Some(Arc::new(move || {
                    if let Some(tx) = in_probe_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                        let _ = go_probe_rx.lock().unwrap().recv();
                    }
                }));

                let rt_a = Arc::clone(&fx.rt);
                let ga = g_a.clone();
                let t_a = std::thread::spawn(move || {
                    rt_a.handle(
                        Some(&ga),
                        None,
                        None,
                        None,
                        BoardCall::BrowserRun {
                            target: BrowserTarget::Authenticated,
                            action: BrowserAction::RequestLogin {
                                url: "https://tenant.example.test/tenant-a".to_owned(),
                                reason: "Tenant A".to_owned(),
                            },
                        },
                    )
                });
                in_probe_rx.recv_timeout(Duration::from_secs(5)).expect("A must enter blocked probe");

                // Cancel A, then start B for `/tenant-b` on the SAME origin BEFORE releasing A!
                fx.rt
                    .handle(
                        None,
                        Some(&fx.proj_a.slug),
                        None,
                        None,
                        BoardCall::TaskCancel { task_id: cf_proto::board::task_label(fx.t1_a.id), reason: None },
                    )
                    .unwrap();
                *fx.mock_state.probe_hook.lock().unwrap() = None;

                let rt_b = Arc::clone(&fx.rt);
                let gb = g_b.clone();
                let t_b = std::thread::spawn(move || {
                    rt_b.handle(
                        Some(&gb),
                        None,
                        None,
                        None,
                        BoardCall::BrowserRun {
                            target: BrowserTarget::Authenticated,
                            action: BrowserAction::RequestLogin {
                                url: "https://tenant.example.test/tenant-b".to_owned(),
                                reason: "Tenant B".to_owned(),
                            },
                        },
                    )
                });
                // Wait until B has registered in `pending_login_requests` (before B acquires `auth_op_lock`)!
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                loop {
                    let st = fx.browser.current_auth_status();
                    if st.pending_login_requests.iter().any(|r| r.url == "https://tenant.example.test/tenant-b") {
                        break;
                    }
                    assert!(std::time::Instant::now() < deadline, "B did not register before releasing A");
                    std::thread::sleep(Duration::from_millis(10));
                }

                go_probe_tx.send(()).unwrap();
                t_a.join().unwrap().unwrap();
                t_b.join().unwrap().unwrap();

                let manual_urls: Vec<Option<String>> = fx
                    .mock_state
                    .starts
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|req| req.mode == BrowserLaunchMode::ManualOnly)
                    .map(|req| req.url.clone())
                    .collect();
                assert_eq!(
                    manual_urls,
                    vec![Some("https://tenant.example.test/tenant-b".to_owned())],
                    "cancelled A must NEVER launch /tenant-a when same-origin B replaced it during probe: {manual_urls:?}"
                );
                let after_replace = fx.browser.current_auth_status();
                assert_eq!(after_replace.state, BrowserAuthState::AwaitingLogin);
                assert_eq!(after_replace.pending_login_requests.len(), 1);
                assert_eq!(after_replace.pending_login_requests[0].url, "https://tenant.example.test/tenant-b");

                // 4c-spawn: Same-origin replacement while A is paused inside `ManualOnly` spawn!
                let clock_sp = Arc::new(cf_base::time::ManualClock::at(860_000));
                let fx_sp = HandoverBoardFixture::new_with(
                    Arc::clone(&clock_sp) as Arc<dyn cf_base::time::Clock>,
                    Duration::from_secs(900),
                    "macos",
                    Vec::new(),
                );
                let g_sa = fx_sp.active_grant(fx_sp.w1_a.id, Some(fx_sp.t1_a.id));
                let g_sb = fx_sp.active_grant(fx_sp.w2_b.id, Some(fx_sp.t2_b.id));

                let (in_sp_tx, in_sp_rx) = std::sync::mpsc::channel::<()>();
                let (go_sp_tx, go_sp_rx) = std::sync::mpsc::channel::<()>();
                let in_sp_tx = Arc::new(Mutex::new(Some(in_sp_tx)));
                let go_sp_rx = Arc::new(Mutex::new(go_sp_rx));
                *fx_sp.mock_state.start_hook.lock().unwrap() = Some(Arc::new(move |launch| {
                    if launch.mode == BrowserLaunchMode::ManualOnly {
                        if let Some(tx) = in_sp_tx.lock().unwrap().take() {
                            let _ = tx.send(());
                            let _ = go_sp_rx.lock().unwrap().recv();
                        }
                    }
                }));

                let rt_sa = Arc::clone(&fx_sp.rt);
                let gsa = g_sa.clone();
                let t_sa = std::thread::spawn(move || {
                    rt_sa.handle(
                        Some(&gsa),
                        None,
                        None,
                        None,
                        BoardCall::BrowserRun {
                            target: BrowserTarget::Authenticated,
                            action: BrowserAction::RequestLogin {
                                url: "https://tenant2.example.test/tenant-a".to_owned(),
                                reason: "Tenant A spawn".to_owned(),
                            },
                        },
                    )
                });
                in_sp_rx.recv_timeout(Duration::from_secs(5)).expect("A must enter ManualOnly spawn");

                fx_sp
                    .rt
                    .handle(
                        None,
                        Some(&fx_sp.proj_a.slug),
                        None,
                        None,
                        BoardCall::TaskCancel { task_id: cf_proto::board::task_label(fx_sp.t1_a.id), reason: None },
                    )
                    .unwrap();
                *fx_sp.mock_state.start_hook.lock().unwrap() = None;

                let rt_sb = Arc::clone(&fx_sp.rt);
                let gsb = g_sb.clone();
                let t_sb = std::thread::spawn(move || {
                    rt_sb.handle(
                        Some(&gsb),
                        None,
                        None,
                        None,
                        BoardCall::BrowserRun {
                            target: BrowserTarget::Authenticated,
                            action: BrowserAction::RequestLogin {
                                url: "https://tenant2.example.test/tenant-b".to_owned(),
                                reason: "Tenant B spawn".to_owned(),
                            },
                        },
                    )
                });
                let deadline_sp = std::time::Instant::now() + Duration::from_secs(5);
                loop {
                    let st = fx_sp.browser.current_auth_status();
                    if st.pending_login_requests.iter().any(|r| r.url == "https://tenant2.example.test/tenant-b") {
                        break;
                    }
                    assert!(std::time::Instant::now() < deadline_sp, "B did not register during A spawn");
                    std::thread::sleep(Duration::from_millis(10));
                }

                go_sp_tx.send(()).unwrap();
                t_sa.join().unwrap().unwrap();
                t_sb.join().unwrap().unwrap();

                assert!(
                    fx_sp.mock_state.closes.load(Ordering::SeqCst) >= 1,
                    "stale /tenant-a browser rejected at install_manual_session MUST be closed"
                );
                let sp_urls: Vec<Option<String>> = fx_sp
                    .mock_state
                    .starts
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|req| req.mode == BrowserLaunchMode::ManualOnly)
                    .map(|req| req.url.clone())
                    .collect();
                assert_eq!(
                    sp_urls.last().cloned().flatten().as_deref(),
                    Some("https://tenant2.example.test/tenant-b"),
                    "replacement B must open /tenant-b after stale A closes: {sp_urls:?}"
                );
                let after_sp = fx_sp.browser.current_auth_status();
                assert_eq!(after_sp.state, BrowserAuthState::AwaitingLogin);
                assert_eq!(after_sp.pending_login_requests.len(), 1);
                assert_eq!(after_sp.pending_login_requests[0].url, "https://tenant2.example.test/tenant-b");

                // 4d: `Show browser` (`focus_if_open: true`) cancelled during its probe MUST refuse
                // with `login-request-cancelled` and NEVER turn into an untracked Settings launch!
                let clock_show = Arc::new(cf_base::time::ManualClock::at(870_000));
                let fx_show = HandoverBoardFixture::new_with(
                    Arc::clone(&clock_show) as Arc<dyn cf_base::time::Clock>,
                    Duration::from_secs(900),
                    "macos",
                    Vec::new(),
                );
                let g_show = fx_show.active_grant(fx_show.w1_a.id, Some(fx_show.t1_a.id));
                // Fail initial auto-open so the request sits pending with `open_error` (not yet open).
                fx_show.mock_state.fail_next_start.store(true, Ordering::SeqCst);
                fx_show
                    .rt
                    .handle(
                        Some(&g_show),
                        None,
                        None,
                        None,
                        BoardCall::BrowserRun {
                            target: BrowserTarget::Authenticated,
                            action: BrowserAction::RequestLogin {
                                url: "https://show-cancel.example.test/login".to_owned(),
                                reason: "Retry via Show browser".to_owned(),
                            },
                        },
                    )
                    .unwrap();
                assert_eq!(fx_show.browser.current_auth_status().pending_login_requests.len(), 1);

                let (in_sh_tx, in_sh_rx) = std::sync::mpsc::channel::<()>();
                let (go_sh_tx, go_sh_rx) = std::sync::mpsc::channel::<()>();
                let in_sh_tx = Arc::new(Mutex::new(Some(in_sh_tx)));
                let go_sh_rx = Arc::new(Mutex::new(go_sh_rx));
                *fx_show.mock_state.probe_hook.lock().unwrap() = Some(Arc::new(move || {
                    if let Some(tx) = in_sh_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                        let _ = go_sh_rx.lock().unwrap().recv();
                    }
                }));

                let starts_before_show = fx_show.mock_state.starts.lock().unwrap().len();
                let browser_sh = Arc::clone(&fx_show.browser);
                let id_sh = fx_show.identity.clone();
                let env_sh = fx_show.env.clone();
                let t_show = std::thread::spawn(move || {
                    browser_sh.handle_host_request(
                        HostRequest::BrowserAuthOpen {
                            url: Some("https://show-cancel.example.test/login".to_owned()),
                            focus_if_open: true,
                        },
                        &id_sh,
                        &env_sh,
                        None,
                    )
                });
                in_sh_rx.recv_timeout(Duration::from_secs(5)).expect("Show browser must enter blocked probe");

                // Cancel the login request while Show browser is paused inside its probe!
                fx_show
                    .rt
                    .handle(
                        None,
                        Some(&fx_show.proj_a.slug),
                        None,
                        None,
                        BoardCall::TaskCancel { task_id: cf_proto::board::task_label(fx_show.t1_a.id), reason: None },
                    )
                    .unwrap();
                *fx_show.mock_state.probe_hook.lock().unwrap() = None;
                go_sh_tx.send(()).unwrap();
                let show_resp = t_show.join().unwrap();
                assert!(
                    matches!(show_resp, HostResponse::Error { ref code, .. } if code == "login-request-cancelled"),
                    "stale Show browser cancelled during probe MUST refuse login-request-cancelled: {show_resp:?}"
                );
                assert_eq!(
                    fx_show.mock_state.starts.lock().unwrap().len(),
                    starts_before_show,
                    "cancelled Show browser MUST launch ZERO browsers (never an untracked Settings browser!)"
                );
                assert_ne!(
                    fx_show.browser.current_auth_status().state,
                    BrowserAuthState::AwaitingLogin,
                    "cancelled Show browser MUST NOT leave host paused in AwaitingLogin"
                );
            }
        }
    }

    #[test]
    fn session_temp_dir_stays_short_for_unix_singleton_socket_and_cleans_up() {
        let tmp = tempfile::tempdir().unwrap();
        let long_root = tmp
            .path()
            .join("very-long-home-directory-name-exceeding-unix-singleton-socket-budget")
            .join(".consensflow4")
            .join("browser");
        std::fs::create_dir_all(&long_root).unwrap();

        let dir = super::playwright::create_session_temp_dir(&long_root).unwrap();
        assert!(dir.is_dir(), "session temp dir must be created: {}", dir.display());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            // Chromium appends `/org.chromium.Chromium.XXXXXX/SingletonSocket` (45 bytes);
            // keep the full socket path safely under macOS's 104-byte and Linux's 108-byte sun_path.
            assert!(
                dir.as_os_str().len() <= 56,
                "Unix session temp dir must stay <= 56 bytes for Chromium SingletonSocket, got {} ({})",
                dir.as_os_str().len(),
                dir.display()
            );
            let mode = std::fs::symlink_metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "session temp dir must be 0700 private");
            let name = dir.file_name().and_then(std::ffi::OsStr::to_str).unwrap();
            assert!(name.starts_with("cf4b-"), "expected cf4b- short fallback prefix, got {name}");
        }

        // Cleanup via remove_owned_temp_dir must accept and remove the created directory cleanly.
        super::process::remove_owned_temp_dir(&long_root, &dir).unwrap();
        assert!(!dir.exists(), "owned session temp dir must be removed cleanly");

        // Arbitrary non-cf4b/non-cf4v directories under /tmp must still be refused!
        let foreign = tempfile::Builder::new().prefix("not-cf4-owned-").tempdir().unwrap();
        let err = super::process::remove_owned_temp_dir(&long_root, foreign.path()).unwrap_err();
        assert!(err.contains("outside owned ephemeral browser roots"), "unexpected error: {err}");
        assert!(foreign.path().exists());
    }

    #[cfg(unix)]
    #[test]
    fn session_temp_dir_keeps_short_browser_root_under_tmp_subdir() {
        let short_root = PathBuf::from(format!("/tmp/c4-{}", &uuid::Uuid::new_v4().simple().to_string()[..6]));
        std::fs::create_dir_all(&short_root).unwrap();
        let dir = super::playwright::create_session_temp_dir(&short_root).unwrap();
        assert!(
            dir.starts_with(short_root.join("tmp")),
            "short browser_root should keep session dir inside <browser_root>/tmp, got {}",
            dir.display()
        );
        super::process::remove_owned_temp_dir(&short_root, &dir).unwrap();
        assert!(!dir.exists());
        let _ = std::fs::remove_dir_all(&short_root);
    }
}
