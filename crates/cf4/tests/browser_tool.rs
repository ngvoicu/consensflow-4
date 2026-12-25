#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! End-to-end deterministic offline integration tests for the single ConsensFlow Browser CLI
//! (`cf4 browser ...`) and single MCP tool (`browser`) against a real `cf_host::HostServer`
//! backed by an injected recording mock `BrowserEngine`:
//! 1. `Native` session: hidden in MCP `tools/list`, locally refused, and spoofed
//!    `CF4_BROWSER_USE=consensflow` is refused authoritatively by `BoardRuntime::handle_browser_call`
//!    (`Refused`, zero mock engine calls).
//! 2. `Counsel` session: NEVER sees `browser` in `cf4 mcp` or `cf4 mcp member` `tools/list` even
//!    with `CF4_BROWSER_USE=consensflow`, and direct host/CLI calls return `NotAllowed`.
//! 3. `ConsensFlow` non-Counsel session: sees strictly ONE `browser` tool in `cf4 mcp` and
//!    `cf4 mcp member` `tools/list`, and invokes BOTH `BrowserRun` (`open`, `inspect`, `click`,
//!    `fill`, `press`, `wait`, `selectTab`, `closeTab`, `closeSession`) AND `BrowserDiagnose`
//!    (`lighthousePerformanceSeo` & `internalTraceMetrics`) end-to-end via MCP and CLI.
//! 4. Schema & no-echo security: unknown keys, explicit `null` optionals, cross-action mismatched
//!    fields, and invalid `fill` / error paths NEVER echo canary secrets and NEVER reach the engine.
//! 5. Capability gate: older host without `"browser-use"` capability is refused locally with
//!    `HOST_UNSUPPORTED` before sending any board frame over CLI, `cf4 mcp`, or `cf4 mcp member`.
//! 6. `requestLogin` (`m-5611`): answered at once over `cf4 mcp`, in-pane `cf4 mcp member`, and
//!    CLI, merged into one pending request the owner sees, cleared by the owner's
//!    `BrowserAuthOpen` + `BrowserAuthResume`, after which the requester gets a board note; a
//!    blind task is `not-allowed` (and, in 1 and 2, a non-ConsensFlow session `refused`, Counsel
//!    `not-allowed`), never reaching the engine.

use std::future::{poll_fn, Future as _};
use std::io::{BufRead as _, BufReader, Cursor, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;

use cf_base::env::Env;
use cf_harness::{
    DeliveryDoor, Harness, HarnessCapabilities, HarnessMeta, InstallPaths, LaunchFile, LaunchSpec, MemberLaunch,
    StatusSource,
};
use cf_host::browser::{
    BrowserEngine, BrowserEngineError, BrowserEngineProbe, BrowserLaunchRequest, BrowserService, BrowserShutdownState,
    OwnedBrowserSession,
};
use cf_host::desktop::session_lock::DESKTOP_LOCK_PATH_ENV;
use cf_host::server::WireFrame;
use cf_host::{BoardConfig, HostClient, HostServer, Leftovers};
use cf_process::Program;
use cf_proto::board::MemberSpec;
use cf_proto::host::MEMBER_MCP_CAPABILITY;
use cf_proto::{
    BoardCall, BoardReply, BrowserAction, BrowserActionResult, BrowserAuthSessionView, BrowserAuthState,
    BrowserDiagnosticKind, BrowserDiagnosticResult, BrowserDownload, BrowserFailureDiagnostics, BrowserFillField,
    BrowserFillFieldResult, BrowserFillFieldStatus, BrowserScrollDirection, BrowserTarget, CapabilityMode,
    DesktopImage, DesktopImageMime, HostEvent, HostRequest, HostResponse, MemberRole, Tier,
};
use serde_json::{json, Value};
use tokio::sync::watch;
use tokio::time::timeout;

const UP_WITHIN: Duration = Duration::from_secs(30);
const PNG_1X1: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

// ---------------------------------------------------------------------------------------------
// Recording mock BrowserEngine injected into real HostServer.
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum RecordedCall {
    Start { session_key: String },
    Action(BrowserAction),
    Diagnose { kind: BrowserDiagnosticKind, url: Option<String> },
    Close,
}

#[derive(Default)]
struct RecordingEngine {
    calls: Arc<Mutex<Vec<RecordedCall>>>,
}

impl RecordingEngine {
    fn new() -> Arc<Self> {
        Arc::new(Self { calls: Arc::new(Mutex::new(Vec::new())) })
    }

    fn snapshot(&self) -> Vec<RecordedCall> {
        self.calls.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.calls.lock().unwrap().clear();
    }
}

struct RecordingSession {
    calls: Arc<Mutex<Vec<RecordedCall>>>,
}

impl OwnedBrowserSession for RecordingSession {
    fn perform(&self, action: &BrowserAction) -> Result<BrowserActionResult, BrowserEngineError> {
        self.calls.lock().unwrap().push(RecordedCall::Action(action.clone()));
        match action {
            BrowserAction::Click { element_ref } if element_ref == "el-fail" => Ok(BrowserActionResult {
                ok: false,
                target: BrowserTarget::Isolated,
                tab_ref: Some("tab-1".to_owned()),
                open_tabs: vec!["tab-1".to_owned(), "tab-2".to_owned()],
                url: Some("http://127.0.0.1:3000/checkout".to_owned()),
                title: Some("Checkout".to_owned()),
                observation: "Button click timed out.".to_owned(),
                failure: Some(BrowserFailureDiagnostics {
                    failing_step: "click(el-fail)".to_owned(),
                    console_errors: vec!["TypeError: submit is null".to_owned()],
                    failed_requests: vec!["500 POST http://127.0.0.1:3000/api/pay".to_owned()],
                    dom_changes: vec!["added .error-toast".to_owned()],
                }),
                ..BrowserActionResult::default()
            }),
            BrowserAction::Open { url, viewport, color_scheme } => Ok(BrowserActionResult {
                ok: true,
                target: BrowserTarget::Isolated,
                tab_ref: Some("tab-1".to_owned()),
                open_tabs: vec!["tab-1".to_owned()],
                url: Some(url.clone()),
                title: Some("Demo App".to_owned()),
                observation: format!(
                    "Opened page (viewport={}, colorScheme={}).\n[el-1] button \"Sign in\"",
                    viewport.as_deref().unwrap_or("default"),
                    color_scheme.as_deref().unwrap_or("default"),
                ),
                ..BrowserActionResult::default()
            }),
            BrowserAction::Inspect => Ok(BrowserActionResult {
                ok: true,
                target: BrowserTarget::Isolated,
                tab_ref: Some("tab-1".to_owned()),
                open_tabs: vec!["tab-1".to_owned()],
                url: Some("http://127.0.0.1:3000/".to_owned()),
                title: Some("Demo App".to_owned()),
                observation: "[el-1] button \"Sign in\"\n[el-2] input \"Email\"".to_owned(),
                ..BrowserActionResult::default()
            }),
            BrowserAction::Click { element_ref } => Ok(BrowserActionResult {
                ok: true,
                target: BrowserTarget::Isolated,
                tab_ref: Some("tab-1".to_owned()),
                open_tabs: vec!["tab-1".to_owned()],
                url: Some("http://127.0.0.1:3000/clicked".to_owned()),
                title: Some("Clicked".to_owned()),
                observation: format!("Clicked {element_ref}."),
                ..BrowserActionResult::default()
            }),
            BrowserAction::Fill { element_ref, .. } => Ok(BrowserActionResult {
                ok: true,
                target: BrowserTarget::Isolated,
                tab_ref: Some("tab-1".to_owned()),
                open_tabs: vec!["tab-1".to_owned()],
                url: Some("http://127.0.0.1:3000/".to_owned()),
                title: Some("Demo App".to_owned()),
                observation: format!("Filled {element_ref}."),
                ..BrowserActionResult::default()
            }),
            BrowserAction::FillFields { fields } => {
                if let Some((fail_idx, fail_field)) =
                    fields.iter().enumerate().find(|(_, f)| f.element_ref == "el-fail")
                {
                    let results = fields
                        .iter()
                        .enumerate()
                        .map(|(i, f)| {
                            let (status, reason) = if i < fail_idx {
                                (BrowserFillFieldStatus::Filled, None)
                            } else if i == fail_idx {
                                (BrowserFillFieldStatus::Failed, Some("element_disabled".to_owned()))
                            } else {
                                (BrowserFillFieldStatus::Skipped, None)
                            };
                            BrowserFillFieldResult {
                                index: i as u32,
                                element_ref: f.element_ref.clone(),
                                status,
                                reason,
                            }
                        })
                        .collect();
                    return Ok(BrowserActionResult {
                        ok: false,
                        target: BrowserTarget::Isolated,
                        tab_ref: Some("tab-1".to_owned()),
                        open_tabs: vec!["tab-1".to_owned()],
                        url: Some("http://127.0.0.1:3000/".to_owned()),
                        title: Some("Demo App".to_owned()),
                        observation: format!("fillFields stopped at field[{fail_idx}] ({}).", fail_field.element_ref),
                        failure: Some(BrowserFailureDiagnostics {
                            failing_step: format!("fillFields[{fail_idx}]: element_disabled"),
                            console_errors: Vec::new(),
                            failed_requests: Vec::new(),
                            dom_changes: Vec::new(),
                        }),
                        completed_count: Some(fail_idx as u32),
                        failed_index: Some(fail_idx as u32),
                        failed_ref: Some(fail_field.element_ref.clone()),
                        field_results: Some(results),
                        ..BrowserActionResult::default()
                    });
                }
                let results = fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| BrowserFillFieldResult {
                        index: i as u32,
                        element_ref: f.element_ref.clone(),
                        status: BrowserFillFieldStatus::Filled,
                        reason: None,
                    })
                    .collect();
                Ok(BrowserActionResult {
                    ok: true,
                    target: BrowserTarget::Isolated,
                    tab_ref: Some("tab-1".to_owned()),
                    open_tabs: vec!["tab-1".to_owned()],
                    url: Some("http://127.0.0.1:3000/".to_owned()),
                    title: Some("Demo App".to_owned()),
                    observation: format!("Filled {} field(s).", fields.len()),
                    failure: None,
                    completed_count: Some(fields.len() as u32),
                    failed_index: None,
                    failed_ref: None,
                    field_results: Some(results),
                    ..BrowserActionResult::default()
                })
            }
            BrowserAction::Press { key, element_ref } => Ok(BrowserActionResult {
                ok: true,
                target: BrowserTarget::Isolated,
                tab_ref: Some("tab-1".to_owned()),
                open_tabs: vec!["tab-1".to_owned()],
                url: Some("http://127.0.0.1:3000/".to_owned()),
                title: Some("Demo App".to_owned()),
                observation: match element_ref {
                    Some(element_ref) => format!("Pressed {key:?} on {element_ref}."),
                    None => format!("Pressed {key:?}."),
                },
                ..BrowserActionResult::default()
            }),
            BrowserAction::Wait { text, selector, timeout_ms } => Ok(BrowserActionResult {
                ok: true,
                target: BrowserTarget::Isolated,
                tab_ref: Some("tab-1".to_owned()),
                open_tabs: vec!["tab-1".to_owned()],
                url: Some("http://127.0.0.1:3000/".to_owned()),
                title: Some("Demo App".to_owned()),
                observation: format!(
                    "Wait satisfied (text={:?}, selector={:?}, timeoutMs={:?}).",
                    text, selector, timeout_ms
                ),
                ..BrowserActionResult::default()
            }),
            BrowserAction::SelectTab { tab_ref } => Ok(BrowserActionResult {
                ok: true,
                target: BrowserTarget::Isolated,
                tab_ref: Some(tab_ref.clone()),
                open_tabs: vec!["tab-1".to_owned(), "tab-2".to_owned()],
                url: Some("http://127.0.0.1:3000/tab".to_owned()),
                title: Some("Second Tab".to_owned()),
                observation: format!("Selected {tab_ref}."),
                ..BrowserActionResult::default()
            }),
            BrowserAction::Screenshot { full_page } => Ok(BrowserActionResult {
                ok: true,
                tab_ref: Some("tab-1".to_owned()),
                open_tabs: vec!["tab-1".to_owned()],
                observation: format!("Screenshot (full page: {full_page})."),
                image: Some(DesktopImage { mime_type: DesktopImageMime::ImagePng, data_base64: PNG_1X1.to_owned() }),
                ..BrowserActionResult::default()
            }),
            BrowserAction::Hover { .. } | BrowserAction::Scroll { .. } | BrowserAction::Upload { .. } => {
                Ok(BrowserActionResult { ok: true, observation: "Done.".to_owned(), ..BrowserActionResult::default() })
            }
            BrowserAction::Download { element_ref } => Ok(BrowserActionResult {
                ok: true,
                observation: format!("Clicked {element_ref}."),
                download: Some(BrowserDownload {
                    file_name: "report.csv".to_owned(),
                    path: "/browser/downloads/1/report.csv".to_owned(),
                    size_bytes: 1234,
                }),
                ..BrowserActionResult::default()
            }),
            BrowserAction::CloseTab { tab_ref } => Ok(BrowserActionResult {
                ok: true,
                target: BrowserTarget::Isolated,
                tab_ref: Some("tab-1".to_owned()),
                open_tabs: vec!["tab-1".to_owned()],
                url: None,
                title: None,
                observation: format!("Closed {tab_ref}."),
                ..BrowserActionResult::default()
            }),
            BrowserAction::CloseSession => Ok(BrowserActionResult {
                ok: true,
                target: BrowserTarget::Isolated,
                tab_ref: None,
                open_tabs: Vec::new(),
                url: None,
                title: None,
                observation: "Browser session closed.".to_owned(),
                ..BrowserActionResult::default()
            }),
            // The host answers a sign-in request itself; one reaching the engine is recorded and failed.
            BrowserAction::RequestLogin { .. } => {
                Err(BrowserEngineError::Unavailable("requestLogin must never reach the engine".to_owned()))
            }
        }
    }

    fn diagnose(
        &self,
        kind: BrowserDiagnosticKind,
        url: Option<&str>,
    ) -> Result<BrowserDiagnosticResult, BrowserEngineError> {
        self.calls.lock().unwrap().push(RecordedCall::Diagnose { kind, url: url.map(str::to_owned) });
        if url == Some("http://127.0.0.1:3000/diag-fail") {
            return Ok(BrowserDiagnosticResult {
                kind,
                ok: false,
                url: url.map(str::to_owned),
                performance_score: None,
                seo_score: None,
                accessibility_score: None,
                best_practices_score: None,
                lcp_ms: None,
                summary: "Diagnostic audit failed: target returned HTTP 500.".to_owned(),
                issues: vec!["Main document returned HTTP 500.".to_owned()],
            });
        }
        match kind {
            BrowserDiagnosticKind::LighthousePerformanceSeo => Ok(BrowserDiagnosticResult {
                kind,
                ok: true,
                url: url.map(str::to_owned),
                performance_score: Some(96),
                seo_score: Some(99),
                accessibility_score: Some(94),
                best_practices_score: Some(97),
                lcp_ms: Some(210),
                summary: "Lighthouse audit passed.".to_owned(),
                issues: vec!["Preload hero image".to_owned()],
            }),
            BrowserDiagnosticKind::InternalTraceMetrics => Ok(BrowserDiagnosticResult {
                kind,
                ok: true,
                url: url.map(str::to_owned),
                performance_score: None,
                seo_score: None,
                accessibility_score: None,
                best_practices_score: None,
                lcp_ms: Some(145),
                summary: "Internal trace metrics captured.".to_owned(),
                issues: Vec::new(),
            }),
        }
    }

    fn close(&self, _deadline_ms: u64) -> Result<BrowserShutdownState, BrowserEngineError> {
        self.calls.lock().unwrap().push(RecordedCall::Close);
        Ok(BrowserShutdownState::Closed)
    }
}

impl BrowserEngine for RecordingEngine {
    fn probe(&self) -> BrowserEngineProbe {
        BrowserEngineProbe {
            available: true,
            engine_name: "recording-mock".to_owned(),
            browser_version: Some("1.0.0".to_owned()),
            detail: None,
        }
    }

    fn start(&self, launch: BrowserLaunchRequest) -> Result<Box<dyn OwnedBrowserSession>, BrowserEngineError> {
        self.calls.lock().unwrap().push(RecordedCall::Start { session_key: launch.session_key });
        Ok(Box::new(RecordingSession { calls: Arc::clone(&self.calls) }))
    }
}

// ---------------------------------------------------------------------------------------------
// Minimal stand-in harness that emits OSC 7501 `idle`, records the live grant, and can spawn
// real `cf4 mcp member` as a genuine child process of the member's pane for OS peer-PID binding.
// ---------------------------------------------------------------------------------------------

struct BrowserTestHarness {
    meta: HarnessMeta,
}

impl BrowserTestHarness {
    fn boxed(id: &'static str) -> Arc<dyn Harness> {
        Arc::new(Self {
            meta: HarnessMeta {
                id,
                display_name: id,
                program: "sh",
                capabilities: HarnessCapabilities { supports_mcp: true, ..Default::default() },
                install: InstallPaths::default(),
                asks_folder_trust: false,
                login_args: &[],
            },
        })
    }
}

impl Harness for BrowserTestHarness {
    fn id(&self) -> &'static str {
        self.meta.id
    }

    fn meta(&self) -> HarnessMeta {
        self.meta
    }

    fn flags(&self) -> &'static [cf_harness::Flag] {
        &[]
    }

    fn board_link(&self) -> bool {
        true
    }

    fn launch(&self, launch: &MemberLaunch<'_>) -> LaunchSpec {
        let grant_file = launch.launch_dir.join("grant.txt");
        let grant =
            launch.agent_env.iter().find(|(k, _)| k == "CF4_MEMBER").map(|(_, v)| v.clone()).unwrap_or_default();
        let script_file = launch.launch_dir.join("pane.sh");
        let script = r#"
dir="$1"
cf4_bin="$2"
printf '\033]7501;state=idle\007'
mkfifo "$dir/cmd.fifo"
exec 4<>"$dir/cmd.fifo"
: > "$dir/ready"
while IFS= read -r line <&4; do
  mode="${line%%:*}"
  tag="${line#*:}"
  if [ -n "$mode" ]; then
    CF4_BROWSER_USE="$mode" "$cf4_bin" mcp member < "$dir/in.$tag" > "$dir/out.$tag.tmp" 2> "$dir/err.$tag"
  else
    (unset CF4_BROWSER_USE; "$cf4_bin" mcp member < "$dir/in.$tag" > "$dir/out.$tag.tmp" 2> "$dir/err.$tag")
  fi
  mv "$dir/out.$tag.tmp" "$dir/out.$tag"
done
"#;
        let mut env = launch.agent_env.to_vec();
        env.push(("TERM".to_owned(), "xterm-256color".to_owned()));
        LaunchSpec {
            program: "sh".to_owned(),
            args: vec![
                script_file.to_string_lossy().into_owned(),
                launch.launch_dir.to_string_lossy().into_owned(),
                launch.cf4.to_string_lossy().into_owned(),
            ],
            env,
            files: vec![
                LaunchFile { path: grant_file, contents: grant },
                LaunchFile { path: script_file, contents: script.to_owned() },
            ],
            door: DeliveryDoor::TypedLine { enter_after_ms: 50 },
            status: StatusSource { settle_ms: 50, first_turn_within_ms: 0, passive_permission_block: None },
            briefed: true,
            conversation: cf_harness::Named::NotKept,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Self-contained real HostServer harness with injected RecordingEngine.
// ---------------------------------------------------------------------------------------------

struct BrowserHost {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    socket: PathBuf,
    project_dir: PathBuf,
    engine: Arc<RecordingEngine>,
    shutdown: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
    seq: AtomicUsize,
}

impl BrowserHost {
    async fn start(browser_mode: CapabilityMode) -> Self {
        Self::start_with_env(browser_mode, &[]).await
    }

    /// Starts the host with `extra_env` added to its own environment.
    async fn start_with_env(browser_mode: CapabilityMode, extra_env: &[(&str, &str)]) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let project_dir = tmp.path().join("proj");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&project_dir).unwrap();
        let socket = home.join("host.sock");
        let ledger_path = home.join("board.sqlite3");
        let engine = RecordingEngine::new();
        let service = Arc::new(BrowserService::with_engine(Arc::clone(&engine) as Arc<dyn BrowserEngine>));

        let home_text = home.to_string_lossy().into_owned();
        // The sign-in interlock is one per machine: a test that fails mid sign-in would leave its
        // marker there and refuse every later sign-in, the installed app's too.
        let lock_text = home.join("desktop.lock").to_string_lossy().into_owned();
        let mut env_pairs = vec![("HOME", home_text.as_str()), ("CONSENSFLOW4_HOME", home_text.as_str())];
        env_pairs.push((DESKTOP_LOCK_PATH_ENV, lock_text.as_str()));
        env_pairs.push(("PATH", "/usr/bin:/bin"));
        env_pairs.extend_from_slice(extra_env);
        let env = Env::from_pairs(env_pairs);
        let server = HostServer::new(&socket).with_browser(service).with_board(BoardConfig {
            ledger_path,
            launches_root: home.join("launches"),
            cf4: PathBuf::from(env!("CARGO_BIN_EXE_cf4")),
            env,
            harnesses: vec![BrowserTestHarness::boxed("mcp-idle")],
            leftovers: Leftovers::ListOnly,
            crash_at: None,
        });
        let shutdown = server.shutdown_handle();
        let listening = shutdown.receiver_count();
        let mut run = Box::pin(async move {
            let _ = server.run().await;
        });
        let bound = poll_fn(|cx| match run.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(false),
            Poll::Pending if shutdown.receiver_count() > listening => Poll::Ready(true),
            Poll::Pending => Poll::Pending,
        });
        assert_eq!(timeout(UP_WITHIN, bound).await, Ok(true), "HostServer failed to bind");
        let task = tokio::spawn(run);
        let (client, _) = timeout(UP_WITHIN, HostClient::connect(&socket, "browser-test")).await.unwrap().unwrap();

        if browser_mode != CapabilityMode::Native {
            let resp = client
                .request(HostRequest::HostCapabilitiesSet { browser_use: Some(browser_mode), computer_use: None })
                .await
                .unwrap();
            assert!(matches!(resp, HostResponse::HostCapabilities { .. }), "{resp:?}");
        }

        Self { _tmp: tmp, home, socket, project_dir, engine, shutdown, task, seq: AtomicUsize::new(1) }
    }

    async fn stop(self) {
        let _ = self.shutdown.send(true);
        let _ = self.task.await;
    }

    /// The answer to a `call` of the person's.
    async fn ask(&self, project: Option<&str>, call: BoardCall) -> BoardReply {
        let (client, _) = HostClient::connect(&self.socket, "person").await.unwrap();
        let project = project.map(str::to_owned);
        let request = HostRequest::Board { member: None, project, call, session: None, op_id: None };
        let answer = client.request(request).await.unwrap();
        let HostResponse::Board { reply, .. } = answer else { panic!("{answer:?}") };
        *reply
    }

    async fn start_project(&self, name: &str, members: &[(&str, MemberRole, Option<Tier>)]) -> String {
        let specs = members
            .iter()
            .map(|&(member, role, tier)| MemberSpec {
                name: member.to_owned(),
                role,
                tier,
                harness: "mcp-idle".to_owned(),
                model: None,
                effort: None,
                read: None,
                args: Vec::new(),
                is_consensus_coordinator: false,
                in_consensus: false,
            })
            .collect();
        let start = BoardCall::ProjectStart {
            sessions: Vec::new(),
            dir: self.project_dir.to_string_lossy().into_owned(),
            name: Some(name.to_owned()),
            members: specs,
            specs: None,
        };
        let reply = self.ask(None, start).await;
        let BoardReply::ProjectStarted { project, .. } = reply else { panic!("{reply:?}") };
        project.slug
    }

    fn launch_dir(&self, slug: &str, member: &str, task_id: Option<i64>) -> PathBuf {
        let launch = task_id.map_or_else(|| member.to_owned(), |id| format!("{member}.T-{id}"));
        self.home.join("launches").join(slug).join(launch)
    }

    /// Whether the board knows `member`'s terminal (of a task of its) to run: one it does not know
    /// yet may have started, and is refused as gone.
    async fn runs_on_the_board(&self, slug: &str, member: &str, task_id: Option<i64>) -> bool {
        let reply = self.ask(Some(slug), BoardCall::Show { tasks: None }).await;
        let BoardReply::Board { board } = reply else { panic!("{reply:?}") };
        let task = task_id.map(|id| format!("T-{id}"));
        let mut terminals = board.members.iter().filter(|one| one.name == member).flat_map(|one| &one.terminals);
        terminals.any(|terminal| terminal.task == task && terminal.running)
    }

    async fn wait_pane_ready(&self, slug: &str, member: &str, task_id: Option<i64>) -> String {
        let dir = self.launch_dir(slug, member, task_id);
        let grant_file = dir.join("grant.txt");
        let ready_file = dir.join("ready");
        let until = tokio::time::Instant::now() + UP_WITHIN;
        loop {
            if ready_file.is_file() {
                if let Ok(grant) = std::fs::read_to_string(&grant_file) {
                    let trimmed = grant.trim();
                    if !trimmed.is_empty() && self.runs_on_the_board(slug, member, task_id).await {
                        return trimmed.to_owned();
                    }
                }
            }
            assert!(tokio::time::Instant::now() < until, "pane not ready at {}", dir.display());
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    async fn run_cf4(
        &self,
        slug: &str,
        extra_env: &[(&str, &str)],
        args: &[&str],
        stdin_text: &str,
    ) -> (u8, String, String) {
        let home = self.home.to_string_lossy().into_owned();
        let socket = self.socket.to_string_lossy().into_owned();
        let mut pairs: Vec<(&str, String)> = vec![
            ("HOME", home.clone()),
            ("CONSENSFLOW4_HOME", home),
            ("CF4_SOCKET", socket),
            ("PATH", "/usr/bin:/bin".to_owned()),
        ];
        for (k, v) in extra_env {
            pairs.push((k, (*v).to_owned()));
        }
        let borrowed: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let env = Env::from_pairs(borrowed);
        let cwd = self.project_dir.clone();
        let full_args: Vec<String> =
            ["--project", slug].into_iter().chain(args.iter().copied()).map(str::to_owned).collect();
        let stdin_bytes = stdin_text.as_bytes().to_vec();
        tokio::task::spawn_blocking(move || {
            let mut input = Cursor::new(stdin_bytes);
            let mut out = Vec::new();
            let mut err = Vec::new();
            let code = cf4::run(&full_args, &env, &cwd, &mut input, &mut out, &mut err);
            (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
        })
        .await
        .unwrap()
    }

    async fn run_mcp(
        &self,
        slug: &str,
        grant: &str,
        role: &str,
        browser_use: Option<&str>,
        calls: &[Value],
    ) -> Vec<Value> {
        let stdin: String = calls.iter().map(|c| format!("{c}\n")).collect();
        let mut env = vec![("CF4_MEMBER", grant), ("CF4_ROLE", role)];
        if let Some(mode) = browser_use {
            env.push(("CF4_BROWSER_USE", mode));
        }
        let (code, out, err) = self.run_cf4(slug, &env, &["mcp"], &stdin).await;
        assert_eq!(code, 0, "cf4 mcp failed: {err}");
        out.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    /// Spawns real `cf4 mcp member` inside the member's launched terminal pane so the host
    /// authenticates the connection via real OS peer PID ancestry.
    async fn run_member_mcp_in_pane(
        &self,
        slug: &str,
        member: &str,
        task_id: Option<i64>,
        browser_use: &str,
        calls: &[Value],
    ) -> Vec<Value> {
        let dir = self.launch_dir(slug, member, task_id);
        let tag = self.seq.fetch_add(1, Ordering::Relaxed);
        let input_path = dir.join(format!("in.{tag}"));
        let output_path = dir.join(format!("out.{tag}"));
        let stdin: String = calls.iter().map(|c| format!("{c}\n")).collect();
        std::fs::write(&input_path, stdin).unwrap();
        let fifo_path = dir.join("cmd.fifo");
        let cmd = format!("{browser_use}:{tag}\n");
        tokio::task::spawn_blocking(move || {
            let mut fifo = std::fs::OpenOptions::new().write(true).open(&fifo_path).unwrap();
            fifo.write_all(cmd.as_bytes()).unwrap();
            fifo.flush().unwrap();
        })
        .await
        .unwrap();
        let until = tokio::time::Instant::now() + UP_WITHIN;
        loop {
            if output_path.is_file() {
                let raw = std::fs::read_to_string(&output_path).unwrap();
                return raw.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
            }
            assert!(tokio::time::Instant::now() < until, "member mcp output timed out at {}", output_path.display());
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}

fn initialize(id: u32) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "browser-test", "version": "1" }
        }
    })
}

fn initialized() -> Value {
    json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
}

fn list_tools(id: u32) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/list" })
}

fn tool_call(id: u32, name: &str, arguments: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": arguments } })
}

fn listed_names(answer: &Value) -> Vec<String> {
    answer["result"]["tools"].as_array().unwrap().iter().map(|tool| tool["name"].as_str().unwrap().to_owned()).collect()
}

fn tool_text(answer: &Value) -> &str {
    answer["result"]["content"][0]["text"].as_str().unwrap()
}

// ---------------------------------------------------------------------------------------------
// 1. Native session: hidden in MCP tools/list, and spoofed CF4_BROWSER_USE refused by HostServer.
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn native_session_hides_browser_tool_and_host_refuses_spoofed_env() {
    let host = BrowserHost::start(CapabilityMode::Native).await;
    let slug = host
        .start_project(
            "native-proj",
            &[("chief", MemberRole::Chief, None), ("w1", MemberRole::Worker, Some(Tier::Standard))],
        )
        .await;
    let chief = host.wait_pane_ready(&slug, "chief", None).await;

    // Without CF4_BROWSER_USE and with CF4_BROWSER_USE=native: zero `browser` tool and local refusal.
    for mode in [None, Some("native")] {
        let answers = host
            .run_mcp(
                &slug,
                &chief,
                "chief",
                mode,
                &[list_tools(1), tool_call(2, "browser", json!({ "action": "inspect" }))],
            )
            .await;
        let names = listed_names(&answers[0]);
        assert!(!names.iter().any(|n| n.contains("browser") || n.contains("devtools")), "{mode:?}: {names:?}");
        assert_eq!(answers[1]["result"]["isError"], true);
        assert_eq!(answers[1]["result"]["_meta"]["errorCode"], "UNKNOWN_TOOL");
    }
    assert!(host.engine.snapshot().is_empty(), "mock engine must not be called in Native mode");

    // Spoof CF4_BROWSER_USE=consensflow in MCP env: real HostServer (`BoardRuntime::handle_browser_call`)
    // MUST refuse both BrowserRun and BrowserDiagnose with `Refused` without invoking the engine!
    let spoofed_mcp = host
        .run_mcp(
            &slug,
            &chief,
            "chief",
            Some("consensflow"),
            &[
                tool_call(1, "browser", json!({ "action": "open", "url": "http://127.0.0.1:3000" })),
                tool_call(
                    2,
                    "browser",
                    json!({
                        "action": "diagnose",
                        "diagnosticKind": "lighthousePerformanceSeo",
                        "url": "http://127.0.0.1:3000"
                    }),
                ),
                tool_call(
                    3,
                    "browser",
                    json!({ "action": "requestLogin", "url": "http://127.0.0.1:3000/login", "reason": "Sign in" }),
                ),
            ],
        )
        .await;
    assert_eq!(spoofed_mcp.len(), 3);
    for answer in &spoofed_mcp {
        assert_eq!(answer["result"]["isError"], true, "{answer}");
        assert_eq!(answer["result"]["_meta"]["errorCode"], "BOARD_REFUSED", "{answer}");
        assert_eq!(answer["result"]["_meta"]["hostCode"], "refused", "{answer}");
    }

    // Spoof CF4_BROWSER_USE=consensflow on CLI too: HostServer refuses both BrowserRun & BrowserDiagnose.
    let spoofed_env = [("CF4_MEMBER", chief.as_str()), ("CF4_ROLE", "chief"), ("CF4_BROWSER_USE", "consensflow")];
    for args in [
        &["browser", "open", "http://127.0.0.1:3000", "--json"][..],
        &["browser", "diagnose", "lighthouse", "--url", "http://127.0.0.1:3000", "--json"],
        &["browser", "request-login", "--url", "http://127.0.0.1:3000/login", "--reason", "Sign in", "--json"],
    ] {
        let (code, out, err) = host.run_cf4(&slug, &spoofed_env, args, "").await;
        assert_eq!(code, 1, "{args:?}: out={out} err={err}");
        let parsed: Value = serde_json::from_str(&err).unwrap();
        assert_eq!(parsed["error"]["code"], "BOARD_REFUSED", "{parsed}");
        assert_eq!(parsed["error"]["hostCode"], "refused", "{parsed}");
    }

    assert!(host.engine.snapshot().is_empty(), "spoofed Native session must never reach BrowserEngine");
    host.stop().await;
}

// ---------------------------------------------------------------------------------------------
// 2. Counsel session: the same single `browser` tool as any member, over MCP, member MCP & CLI.
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn counsel_has_the_browser_tool_over_mcp_member_mcp_and_cli() {
    let host = BrowserHost::start(CapabilityMode::ConsensFlow).await;
    let slug = host
        .start_project("counsel-proj", &[("chief", MemberRole::Chief, None), ("counsel", MemberRole::Counsel, None)])
        .await;
    let counsel = host.wait_pane_ready(&slug, "counsel", None).await;
    let open = json!({ "action": "open", "url": "http://127.0.0.1:3000" });

    let answers = host
        .run_mcp(
            &slug,
            &counsel,
            "counsel",
            Some("consensflow"),
            &[list_tools(1), tool_call(2, "browser", open.clone())],
        )
        .await;
    let names = listed_names(&answers[0]);
    assert_eq!(names.iter().filter(|n| n.contains("browser")).count(), 1, "{names:?}");
    assert_eq!(answers[1]["result"]["isError"], false, "{}", answers[1]);

    // Real `cf4 mcp member` inside Counsel's terminal pane.
    let member_answers = host
        .run_member_mcp_in_pane(
            &slug,
            "counsel",
            None,
            "consensflow",
            &[initialize(1), initialized(), list_tools(2), tool_call(3, "browser", open)],
        )
        .await;
    let member_call = member_answers.iter().find(|a| a["id"] == 3).unwrap();
    assert_eq!(member_call["result"]["isError"], false, "{member_call}");

    let counsel_env = [("CF4_MEMBER", counsel.as_str()), ("CF4_ROLE", "counsel"), ("CF4_BROWSER_USE", "consensflow")];
    let (code, out, err) = host.run_cf4(&slug, &counsel_env, &["browser", "inspect", "--json"], "").await;
    assert_eq!(code, 0, "out={out} err={err}");

    assert!(!host.engine.snapshot().is_empty(), "Counsel's actions reach the BrowserEngine");
    host.stop().await;
}

// ---------------------------------------------------------------------------------------------
// 3. ConsensFlow non-Counsel session: single `browser` tool end-to-end via MCP, member MCP & CLI.
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn consensflow_non_counsel_runs_actions_and_diagnostics_end_to_end_via_mcp_and_cli() {
    let host = BrowserHost::start(CapabilityMode::ConsensFlow).await;
    let slug = host
        .start_project(
            "cf-browser-proj",
            &[("chief", MemberRole::Chief, None), ("w1", MemberRole::Worker, Some(Tier::Standard))],
        )
        .await;
    let chief = host.wait_pane_ready(&slug, "chief", None).await;

    // Assign a task to `w1` so `w1` launches under ConsensFlow Browser Use too.
    let chief_env = [("CF4_MEMBER", chief.as_str()), ("CF4_ROLE", "chief")];
    let (code, _, err) = host
        .run_cf4(
            &slug,
            &chief_env,
            &["task", "new", "Verify UI", "--brief", "Check login flow", "--tier", "standard"],
            "",
        )
        .await;
    assert_eq!(code, 0, "{err}");
    let worker = host.wait_pane_ready(&slug, "w1", Some(1)).await;

    // 3a. Real `cf4 mcp` as `w1` with `CF4_BROWSER_USE=consensflow`:
    //     strictly ONE `browser` tool, plus full BrowserRun & BrowserDiagnose round-trips.
    let mcp_answers = host
        .run_mcp(
            &slug,
            &worker,
            "worker",
            Some("consensflow"),
            &[
                list_tools(1),
                tool_call(
                    2,
                    "browser",
                    json!({
                        "action": "open",
                        "url": "http://127.0.0.1:3000/login",
                        "viewport": "1280x720",
                        "colorScheme": "dark"
                    }),
                ),
                tool_call(3, "browser", json!({ "action": "inspect" })),
                tool_call(4, "browser", json!({ "action": "click", "elementRef": "el-1" })),
                tool_call(5, "browser", json!({ "action": "fill", "elementRef": "el-2", "value": "user@example.com" })),
                tool_call(6, "browser", json!({ "action": "click", "elementRef": "el-fail" })),
                tool_call(7, "browser", json!({ "action": "closeSession" })),
                tool_call(
                    8,
                    "browser",
                    json!({
                        "action": "diagnose",
                        "diagnosticKind": "lighthousePerformanceSeo",
                        "url": "http://127.0.0.1:3000/login"
                    }),
                ),
                tool_call(
                    9,
                    "browser",
                    json!({
                        "action": "diagnose",
                        "diagnosticKind": "internalTraceMetrics",
                        "url": "http://127.0.0.1:3000/login"
                    }),
                ),
                tool_call(
                    10,
                    "browser",
                    json!({
                        "action": "diagnose",
                        "diagnosticKind": "lighthousePerformanceSeo",
                        "url": "http://127.0.0.1:3000/diag-fail"
                    }),
                ),
                tool_call(11, "browser", json!({ "action": "press", "key": "Enter", "elementRef": "el-1-2" })),
                tool_call(12, "browser", json!({ "action": "press", "key": " " })),
                tool_call(13, "browser", json!({ "action": "press", "key": "Escape" })),
                tool_call(14, "browser", json!({ "action": "press", "key": "+" })),
                tool_call(15, "browser", json!({ "action": "press", "key": "Shift+Tab" })),
                tool_call(16, "browser", json!({ "action": "press", "key": "Shift+Enter", "elementRef": "el-1-2" })),
                tool_call(17, "browser", json!({ "action": "press", "key": "Shift+ ", "elementRef": "el-1-2" })),
                tool_call(
                    18,
                    "browser",
                    json!({ "action": "press", "key": "Control+Shift+Enter", "elementRef": "el-1-2" }),
                ),
                tool_call(19, "browser", json!({ "action": "press", "key": "Control++" })),
                tool_call(20, "browser", json!({ "action": "press", "key": "control+enter", "elementRef": "el-1-2" })),
            ],
        )
        .await;

    let names = listed_names(&mcp_answers[0]);
    let browser_like: Vec<&String> =
        names.iter().filter(|n| n.contains("browser") || n.contains("devtools") || n.contains("cdp")).collect();
    assert_eq!(browser_like, vec!["browser"], "must expose strictly ONE `browser` tool: {names:?}");
    let browser_schema =
        mcp_answers[0]["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "browser").unwrap();
    assert_eq!(browser_schema["inputSchema"]["additionalProperties"], false);

    for (idx, answer) in mcp_answers.iter().enumerate().skip(1) {
        if idx == 5 || idx == 9 {
            // `ok: false` action/diagnostic results MUST signal MCP tool failure (`isError: true`)
            // while retaining the full rendered structured diagnostics in `content[0].text`.
            assert_eq!(answer["result"]["isError"], true, "failed browser call {idx} must set isError: true: {answer}");
            assert_eq!(answer["result"]["_meta"]["errorCode"], "BOARD_REFUSED", "mcp answer {idx}: {answer}");
        } else {
            assert_eq!(answer["result"]["isError"], false, "mcp answer {idx}: {answer}");
        }
    }
    assert!(tool_text(&mcp_answers[1]).contains("Browser [ok · isolated · tab tab-1]"));
    assert!(tool_text(&mcp_answers[1]).contains("URL: http://127.0.0.1:3000/login"));
    assert!(tool_text(&mcp_answers[1]).contains("viewport=1280x720, colorScheme=dark"));
    assert!(tool_text(&mcp_answers[2]).contains("[el-2] input \"Email\""));
    assert!(tool_text(&mcp_answers[3]).contains("Clicked el-1."));
    assert!(tool_text(&mcp_answers[4]).contains("Filled el-2."));
    assert!(!tool_text(&mcp_answers[4]).contains("user@example.com"));
    // Structured failure diagnostics rendered cleanly even with `isError: true`.
    let fail_text = tool_text(&mcp_answers[5]);
    assert!(fail_text.contains("Browser [failed · isolated · tab tab-1 (open: tab-1, tab-2)]"), "{fail_text}");
    assert!(fail_text.contains("Failed step: click(el-fail)"), "{fail_text}");
    assert!(fail_text.contains("TypeError: submit is null"), "{fail_text}");
    assert!(fail_text.contains("500 POST http://127.0.0.1:3000/api/pay"), "{fail_text}");
    assert!(fail_text.contains("added .error-toast"), "{fail_text}");
    assert!(tool_text(&mcp_answers[6]).contains("Isolated browser session closed."));
    // Both diagnostic kinds succeeded and rendered metrics/issues/summary.
    let lh_text = tool_text(&mcp_answers[7]);
    assert!(lh_text.contains("Browser diagnostic [ok · lighthouse (performance/SEO)]"), "{lh_text}");
    assert!(lh_text.contains("performance 96/100 · seo 99/100"), "{lh_text}");
    assert!(lh_text.contains("LCP 210ms"), "{lh_text}");
    assert!(lh_text.contains("Preload hero image"), "{lh_text}");
    let trace_text = tool_text(&mcp_answers[8]);
    assert!(trace_text.contains("Browser diagnostic [ok · trace-metrics (internal)]"), "{trace_text}");
    assert!(trace_text.contains("LCP 145ms"), "{trace_text}");
    let diag_fail_text = tool_text(&mcp_answers[9]);
    assert!(diag_fail_text.contains("Browser diagnostic [failed · lighthouse (performance/SEO)]"), "{diag_fail_text}");
    assert!(diag_fail_text.contains("Main document returned HTTP 500."), "{diag_fail_text}");
    // `press` carries its optional `elementRef` and the single-space Space key through to the engine.
    assert!(tool_text(&mcp_answers[10]).contains("Pressed \"Enter\" on el-1-2."), "{}", mcp_answers[10]);
    assert!(tool_text(&mcp_answers[11]).contains("Pressed \" \"."), "{}", mcp_answers[11]);
    assert!(tool_text(&mcp_answers[12]).contains("Pressed \"Escape\"."), "{}", mcp_answers[12]);
    // Modifier chords decode cleanly, with each modifier respelled as Playwright spells it.
    assert!(tool_text(&mcp_answers[19]).contains("Pressed \"Control+enter\" on el-1-2."), "{}", mcp_answers[19]);
    let recorded = host.engine.snapshot();
    for (key, element_ref) in [
        ("Enter", Some("el-1-2")),
        (" ", None),
        ("Escape", None),
        ("+", None),
        ("Shift+Tab", None),
        ("Shift+Enter", Some("el-1-2")),
        ("Shift+ ", Some("el-1-2")),
        ("Control+Shift+Enter", Some("el-1-2")),
        ("Control++", None),
        ("Control+enter", Some("el-1-2")),
    ] {
        let press = BrowserAction::Press { key: key.to_owned(), element_ref: element_ref.map(str::to_owned) };
        assert!(recorded.contains(&RecordedCall::Action(press.clone())), "{press:?} not recorded: {recorded:?}");
    }

    // 3b. Real `cf4 mcp member` spawned inside Chief's terminal pane (real OS peer-PID binding).
    let member_answers = host
        .run_member_mcp_in_pane(
            &slug,
            "chief",
            None,
            "consensflow",
            &[
                initialize(1),
                initialized(),
                list_tools(2),
                tool_call(3, "browser", json!({ "action": "open", "url": "http://127.0.0.1:3000/dashboard" })),
                tool_call(
                    4,
                    "browser",
                    json!({
                        "action": "diagnose",
                        "diagnosticKind": "internalTraceMetrics",
                        "url": "http://127.0.0.1:3000/dashboard"
                    }),
                ),
                tool_call(5, "browser", json!({ "action": "click", "elementRef": "el-fail" })),
                tool_call(
                    6,
                    "browser",
                    json!({
                        "action": "diagnose",
                        "diagnosticKind": "lighthousePerformanceSeo",
                        "url": "http://127.0.0.1:3000/diag-fail"
                    }),
                ),
                tool_call(
                    7,
                    "browser",
                    json!({
                        "action": "fillFields",
                        "fields": [
                            { "elementRef": "el-2", "value": "alice@example.test" },
                            { "elementRef": "el-3", "value": "Alice" }
                        ]
                    }),
                ),
                tool_call(
                    8,
                    "browser",
                    json!({
                        "action": "fillFields",
                        "fields": [
                            { "elementRef": "el-2", "value": "alice@example.test" },
                            { "elementRef": "el-fail", "value": "bad" },
                            { "elementRef": "el-4", "value": "skipped" }
                        ]
                    }),
                ),
            ],
        )
        .await;
    let member_list = member_answers.iter().find(|a| a["id"] == 2).unwrap();
    let member_names = listed_names(member_list);
    assert_eq!(member_names.iter().filter(|n| n.contains("browser")).count(), 1, "{member_names:?}");
    let member_open = member_answers.iter().find(|a| a["id"] == 3).unwrap();
    assert_eq!(member_open["result"]["isError"], false, "{member_open}");
    assert!(tool_text(member_open).contains("http://127.0.0.1:3000/dashboard"));
    let member_diag = member_answers.iter().find(|a| a["id"] == 4).unwrap();
    assert_eq!(member_diag["result"]["isError"], false, "{member_diag}");
    assert!(tool_text(member_diag).contains("LCP 145ms"));
    let member_action_fail = member_answers.iter().find(|a| a["id"] == 5).unwrap();
    assert_eq!(member_action_fail["result"]["isError"], true, "{member_action_fail}");
    assert_eq!(member_action_fail["result"]["_meta"]["errorCode"], "BOARD_REFUSED", "{member_action_fail}");
    assert!(tool_text(member_action_fail).contains("Failed step: click(el-fail)"), "{member_action_fail}");
    let member_diag_fail = member_answers.iter().find(|a| a["id"] == 6).unwrap();
    assert_eq!(member_diag_fail["result"]["isError"], true, "{member_diag_fail}");
    assert_eq!(member_diag_fail["result"]["_meta"]["errorCode"], "BOARD_REFUSED", "{member_diag_fail}");
    assert!(tool_text(member_diag_fail).contains("Main document returned HTTP 500."), "{member_diag_fail}");
    let member_ff_ok = member_answers.iter().find(|a| a["id"] == 7).unwrap();
    assert_eq!(member_ff_ok["result"]["isError"], false, "{member_ff_ok}");
    assert!(tool_text(member_ff_ok).contains("Filled: 2 field(s)"), "{member_ff_ok}");
    let member_ff_fail = member_answers.iter().find(|a| a["id"] == 8).unwrap();
    assert_eq!(member_ff_fail["result"]["isError"], true, "{member_ff_fail}");
    assert!(
        tool_text(member_ff_fail).contains("Batch: filled 1/3, failed at field[1] (el-fail)")
            && tool_text(member_ff_fail).contains("- [0] el-2: filled")
            && tool_text(member_ff_fail).contains("- [1] el-fail: failed (element_disabled)")
            && tool_text(member_ff_fail).contains("- [2] el-4: skipped"),
        "{member_ff_fail}"
    );

    // 3c. Real `cf4 browser ...` CLI as `w1` (plain text and `--json`, plus stdin `--value -`).
    host.engine.clear();
    let worker_env = [("CF4_MEMBER", worker.as_str()), ("CF4_ROLE", "worker"), ("CF4_BROWSER_USE", "consensflow")];
    let (code, out, err) = host
        .run_cf4(
            &slug,
            &worker_env,
            &["browser", "open", "http://127.0.0.1:3000/app", "--viewport", "mobile", "--color-scheme", "light"],
            "",
        )
        .await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Browser [ok · isolated · tab tab-1]") && out.contains("viewport=mobile"), "{out}");

    let (code, out, err) = host.run_cf4(&slug, &worker_env, &["browser", "inspect", "--json"], "").await;
    assert_eq!(code, 0, "{err}");
    let inspected: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(inspected["reply"], "browserAction");
    assert_eq!(inspected["result"]["ok"], true);
    assert_eq!(inspected["result"]["target"], "isolated");

    let (code, out, err) = host.run_cf4(&slug, &worker_env, &["browser", "click", "el-1"], "").await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Clicked el-1."), "{out}");

    let (code, out, err) =
        host.run_cf4(&slug, &worker_env, &["browser", "fill", "el-2", "--value", "-"], "piped-secret-99\n").await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Filled el-2.") && !out.contains("piped-secret-99"), "{out}");

    // CLI `browser fill-fields`: inline JSON, stdin `--fields -`, and `--file <path>` (with `element_ref` alias).
    let (code, out, err) = host
        .run_cf4(
            &slug,
            &worker_env,
            &[
                "browser",
                "fill-fields",
                "--fields",
                r#"[{"elementRef":"el-2","value":"batch-secret-1"},{"element_ref":"el-3","value":"batch-secret-2"}]"#,
            ],
            "",
        )
        .await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Filled: 2 field(s)") && !out.contains("batch-secret-1"), "{out}");

    let (code, out, err) = host
        .run_cf4(
            &slug,
            &worker_env,
            &["browser", "fill-fields", "--fields", "-"],
            r#"[{"elementRef":"el-2","value":"stdin-batch-val"}]"#,
        )
        .await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Filled: 1 field(s)") && !out.contains("stdin-batch-val"), "{out}");

    let fields_file = host._tmp.path().join("fill-fields.json");
    std::fs::write(
        &fields_file,
        r#"[{"elementRef":"el-2","value":"file-batch-1"},{"elementRef":"el-fail","value":"file-batch-2"}]"#,
    )
    .unwrap();
    let fields_file_str = fields_file.to_string_lossy().into_owned();
    let (code, out, err) =
        host.run_cf4(&slug, &worker_env, &["browser", "fill-fields", "--file", &fields_file_str, "--json"], "").await;
    assert_eq!(code, 1, "failed fill-fields --json must exit 1: out={out} err={err}");
    assert!(out.is_empty(), "{out}");
    let ff_fail_json: Value = serde_json::from_str(&err).unwrap();
    assert_eq!(ff_fail_json["result"]["ok"], false);
    assert_eq!(ff_fail_json["result"]["completedCount"], 1);
    assert_eq!(ff_fail_json["result"]["failedIndex"], 1);
    assert_eq!(ff_fail_json["result"]["failedRef"], "el-fail");
    assert!(!err.contains("file-batch-1") && !err.contains("file-batch-2"), "{err}");

    for (args, pressed) in [
        (&["browser", "press", "Enter"][..], "Pressed \"Enter\"."),
        (&["browser", "press", " "], "Pressed \" \"."),
        (&["browser", "press", "Enter", "--element-ref", "el-1-2"], "Pressed \"Enter\" on el-1-2."),
        (&["browser", "press", "+"], "Pressed \"+\"."),
        (&["browser", "press", "Shift+Tab"], "Pressed \"Shift+Tab\"."),
        (&["browser", "press", "Shift+Enter", "--element-ref", "el-1-2"], "Pressed \"Shift+Enter\" on el-1-2."),
        (&["browser", "press", "Shift+ ", "--element-ref", "el-1-2"], "Pressed \"Shift+ \" on el-1-2."),
        (
            &["browser", "press", "Control+Shift+Enter", "--element-ref", "el-1-2"],
            "Pressed \"Control+Shift+Enter\" on el-1-2.",
        ),
        (&["browser", "press", "Control++"], "Pressed \"Control++\"."),
        (&["browser", "press", "control+enter", "--element-ref", "el-1-2"], "Pressed \"Control+enter\" on el-1-2."),
    ] {
        let (code, out, err) = host.run_cf4(&slug, &worker_env, args, "").await;
        assert_eq!(code, 0, "{args:?}: {err}");
        assert!(out.contains(pressed), "{args:?}: {out}");
    }

    let (code, out, err) =
        host.run_cf4(&slug, &worker_env, &["browser", "wait", "--text", "Saved", "--timeout-ms", "1500"], "").await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Wait satisfied"), "{out}");

    let (code, out, err) = host.run_cf4(&slug, &worker_env, &["browser", "select-tab", "tab-2"], "").await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("tab tab-2"), "{out}");

    let (code, out, err) = host.run_cf4(&slug, &worker_env, &["browser", "close-tab", "tab-2"], "").await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Closed tab-2."), "{out}");

    let (code, out, err) = host.run_cf4(&slug, &worker_env, &["browser", "close-session"], "").await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Isolated browser session closed."), "{out}");

    let (code, out, err) = host
        .run_cf4(&slug, &worker_env, &["browser", "diagnose", "lighthouse", "--url", "http://127.0.0.1:3000/app"], "")
        .await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("performance 96/100") && out.contains("seo 99/100"), "{out}");

    let (code, out, err) = host
        .run_cf4(
            &slug,
            &worker_env,
            &["browser", "diagnose", "trace-metrics", "--url", "http://127.0.0.1:3000/app", "--json"],
            "",
        )
        .await;
    assert_eq!(code, 0, "{err}");
    let diag_json: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(diag_json["reply"], "browserDiagnostic");
    assert_eq!(diag_json["result"]["kind"], "internalTraceMetrics");
    assert_eq!(diag_json["result"]["lcpMs"], 145);

    // Failed action (`ok: false`) and failed diagnostic (`ok: false`) MUST exit non-zero on CLI
    // (both plain text and `--json`) while preserving full structured diagnostics on stderr.
    let (code, out, err) = host.run_cf4(&slug, &worker_env, &["browser", "click", "el-fail"], "").await;
    assert_eq!(code, 1, "failed browser action CLI must exit 1: out={out} err={err}");
    assert!(out.is_empty(), "expected empty stdout on CLI failure, got: {out}");
    assert!(err.contains("Failed step: click(el-fail)") && err.contains("TypeError: submit is null"), "{err}");

    let (code, out, err) = host.run_cf4(&slug, &worker_env, &["browser", "click", "el-fail", "--json"], "").await;
    assert_eq!(code, 1, "failed browser action CLI --json must exit 1: out={out} err={err}");
    assert!(out.is_empty(), "expected empty stdout on CLI --json failure, got: {out}");
    let fail_action_json: Value = serde_json::from_str(&err).unwrap();
    assert_eq!(fail_action_json["reply"], "browserAction");
    assert_eq!(fail_action_json["result"]["ok"], false);
    assert_eq!(fail_action_json["result"]["failure"]["failingStep"], "click(el-fail)");

    let (code, out, err) = host
        .run_cf4(
            &slug,
            &worker_env,
            &["browser", "diagnose", "lighthouse", "--url", "http://127.0.0.1:3000/diag-fail"],
            "",
        )
        .await;
    assert_eq!(code, 1, "failed browser diagnostic CLI must exit 1: out={out} err={err}");
    assert!(out.is_empty(), "expected empty stdout on CLI diagnostic failure, got: {out}");
    assert!(
        err.contains("Browser diagnostic [failed · lighthouse (performance/SEO)]")
            && err.contains("Main document returned HTTP 500."),
        "{err}"
    );

    let (code, out, err) = host
        .run_cf4(
            &slug,
            &worker_env,
            &["browser", "diagnose", "lighthouse", "--url", "http://127.0.0.1:3000/diag-fail", "--json"],
            "",
        )
        .await;
    assert_eq!(code, 1, "failed browser diagnostic CLI --json must exit 1: out={out} err={err}");
    assert!(out.is_empty(), "expected empty stdout on CLI diagnostic --json failure, got: {out}");
    let fail_diag_json: Value = serde_json::from_str(&err).unwrap();
    assert_eq!(fail_diag_json["reply"], "browserDiagnostic");
    assert_eq!(fail_diag_json["result"]["ok"], false);
    assert_eq!(fail_diag_json["result"]["issues"], json!(["Main document returned HTTP 500."]));

    let recorded = host.engine.snapshot();
    for (key, element_ref) in [
        ("Enter", None),
        (" ", None),
        ("Enter", Some("el-1-2")),
        ("+", None),
        ("Shift+Tab", None),
        ("Shift+Enter", Some("el-1-2")),
        ("Shift+ ", Some("el-1-2")),
        ("Control+Shift+Enter", Some("el-1-2")),
        ("Control++", None),
        ("Control+enter", Some("el-1-2")),
    ] {
        let press = BrowserAction::Press { key: key.to_owned(), element_ref: element_ref.map(str::to_owned) };
        assert!(recorded.contains(&RecordedCall::Action(press.clone())), "{press:?} not recorded: {recorded:?}");
    }
    assert!(recorded.contains(&RecordedCall::Action(BrowserAction::Fill {
        element_ref: "el-2".to_owned(),
        value: "piped-secret-99".to_owned(),
    })));
    assert!(recorded.contains(&RecordedCall::Action(BrowserAction::FillFields {
        fields: vec![
            BrowserFillField { element_ref: "el-2".to_owned(), value: "batch-secret-1".to_owned() },
            BrowserFillField { element_ref: "el-3".to_owned(), value: "batch-secret-2".to_owned() },
        ],
    })));
    assert!(recorded.contains(&RecordedCall::Action(BrowserAction::FillFields {
        fields: vec![BrowserFillField { element_ref: "el-2".to_owned(), value: "stdin-batch-val".to_owned() }],
    })));
    assert!(recorded.contains(&RecordedCall::Diagnose {
        kind: BrowserDiagnosticKind::LighthousePerformanceSeo,
        url: Some("http://127.0.0.1:3000/app".to_owned()),
    }));
    assert!(recorded.contains(&RecordedCall::Diagnose {
        kind: BrowserDiagnosticKind::InternalTraceMetrics,
        url: Some("http://127.0.0.1:3000/app".to_owned()),
    }));

    host.stop().await;
}

/// Pictures reach MCP as an image and the command line as bytes, never as text; files go in by
/// whole path and come out named, with their size.
#[tokio::test]
async fn pictures_and_files_cross_the_browser_tool_in_mcp_and_cli() {
    let host = BrowserHost::start(CapabilityMode::ConsensFlow).await;
    let slug = host.start_project("browser-files", &[("chief", MemberRole::Chief, None)]).await;
    let chief = host.wait_pane_ready(&slug, "chief", None).await;
    let upload = host.project_dir.join("a.csv");
    std::fs::write(&upload, "a,b").unwrap();
    let upload = upload.canonicalize().unwrap().to_string_lossy().into_owned();

    let answers = host
        .run_mcp(
            &slug,
            &chief,
            "chief",
            Some("consensflow"),
            &[
                tool_call(1, "browser", json!({ "action": "screenshot", "fullPage": true })),
                tool_call(2, "browser", json!({ "action": "upload", "elementRef": "el-1", "paths": [upload] })),
                tool_call(3, "browser", json!({ "action": "download", "elementRef": "el-1" })),
                tool_call(
                    4,
                    "browser",
                    json!({ "action": "upload", "elementRef": "el-1", "paths": ["/no/such/CANARY"] }),
                ),
            ],
        )
        .await;
    let shown = tool_text(&answers[0]);
    assert!(shown.contains("Screenshot (full page: true).") && shown.contains("Picture: 1x1 PNG, 70 bytes"), "{shown}");
    assert!(!shown.contains(PNG_1X1));
    let image = json!({ "type": "image", "data": PNG_1X1, "mimeType": "image/png" });
    assert_eq!(answers[0]["result"]["content"][1], image);
    assert_eq!(answers[1]["result"]["isError"], false, "{}", answers[1]);
    let saved = tool_text(&answers[2]);
    assert!(
        saved.contains("Downloaded: report.csv (1234 bytes)\nSaved to: /browser/downloads/1/report.csv"),
        "{saved}"
    );
    let refused = tool_text(&answers[3]);
    assert!(refused.contains("path[0] does not exist") && !refused.contains("CANARY"), "{refused}");

    let env = [("CF4_MEMBER", chief.as_str()), ("CF4_ROLE", "chief")];
    let (code, out, err) = host.run_cf4(&slug, &env, &["--json", "browser", "screenshot"], "").await;
    assert_eq!(code, 0, "{err}");
    let reply: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(reply["result"]["image"]["dataBase64"], PNG_1X1);
    for args in [
        &["browser", "scroll", "down", "--amount", "300"][..],
        &["browser", "hover", "el-1"],
        &["browser", "upload", "el-1", "a.csv"],
    ] {
        let (code, _, err) = host.run_cf4(&slug, &env, args, "").await;
        assert_eq!(code, 0, "{args:?}: {err}");
    }

    // The bytes themselves, from a real `cf4` whose output is a pipe.
    let png = Program::new(env!("CARGO_BIN_EXE_cf4"))
        .args(["--project", &slug, "browser", "screenshot", "--png"])
        .clear_env()
        .cwd(&host.project_dir);
    let png = [("HOME", &host.home), ("CONSENSFLOW4_HOME", &host.home), ("CF4_SOCKET", &host.socket)]
        .into_iter()
        .fold(png, |png, (name, path)| png.env(name, path))
        .env("CF4_MEMBER", &chief)
        .env("CF4_ROLE", "chief");
    let png = tokio::task::spawn_blocking(move || png.output()).await.unwrap().unwrap();
    assert!(png.success() && png.stdout.starts_with(b"\x89PNG\r\n\x1a\n"), "{png:?}");
    assert_eq!((png.stdout.len(), String::from_utf8_lossy(&png.stderr).as_ref()), (70, "Picture: 1x1 PNG, 70 bytes\n"));

    let recorded = host.engine.snapshot();
    let scroll =
        BrowserAction::Scroll { direction: BrowserScrollDirection::Down, amount: Some(300), element_ref: None };
    assert!(recorded.contains(&RecordedCall::Action(scroll)), "{recorded:?}");
    let uploads: Vec<_> =
        recorded.iter().filter(|call| matches!(call, RecordedCall::Action(BrowserAction::Upload { .. }))).collect();
    let upload = RecordedCall::Action(BrowserAction::Upload { element_ref: "el-1".to_owned(), paths: vec![upload] });
    assert_eq!(uploads, [&upload, &upload], "both ways give the page the same whole path");

    host.stop().await;
}

// ---------------------------------------------------------------------------------------------
// 4. Schema & no-echo security tests end-to-end through real MCP and CLI.
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn schema_validation_and_no_echo_security_hold_over_real_mcp_and_cli() {
    const CANARY: &str = "CANARY_SECRET_PW_8842";
    let host = BrowserHost::start(CapabilityMode::ConsensFlow).await;
    let slug = host.start_project("sec-proj", &[("chief", MemberRole::Chief, None)]).await;
    let chief = host.wait_pane_ready(&slug, "chief", None).await;

    let bad_mcp_calls = vec![
        // Unknown key
        tool_call(1, "browser", json!({ "action": "inspect", "UNKNOWN_KEY_CANARY": CANARY })),
        // Explicit null optionals
        tool_call(2, "browser", json!({ "action": "inspect", "target": null })),
        tool_call(3, "browser", json!({ "action": "open", "url": "http://127.0.0.1:3000", "viewport": null })),
        tool_call(4, "browser", json!({ "action": "open", "url": "http://127.0.0.1:3000", "colorScheme": null })),
        tool_call(5, "browser", json!({ "action": "wait", "timeoutMs": null })),
        tool_call(6, "browser", json!({ "action": "diagnose", "diagnosticKind": "internalTraceMetrics", "url": null })),
        // Cross-action mismatched fields
        tool_call(7, "browser", json!({ "action": "inspect", "value": CANARY })),
        tool_call(
            8,
            "browser",
            json!({ "action": "open", "url": "http://127.0.0.1:3000", "diagnosticKind": "internalTraceMetrics" }),
        ),
        tool_call(9, "browser", json!({ "action": "click", "elementRef": "el-1", "value": CANARY })),
        // Invalid fill values & missing required fields carrying canary sibling
        tool_call(10, "browser", json!({ "action": "fill", "value": CANARY })),
        tool_call(11, "browser", json!({ "action": "fill", "elementRef": "el-1", "value": [CANARY] })),
        tool_call(12, "browser", json!({ "action": "fill", "elementRef": "el-1", "value": null })),
        tool_call(13, "browser", json!({ "action": "open", "url": format!("javascript:{CANARY}") })),
        // press: invalid or null `elementRef`, blank / control / multi-space keys, other actions' fields
        tool_call(14, "browser", json!({ "action": "press", "key": "Enter", "elementRef": null })),
        tool_call(15, "browser", json!({ "action": "press", "key": "Enter", "elementRef": format!("bad {CANARY}") })),
        tool_call(16, "browser", json!({ "action": "press", "key": "" })),
        tool_call(17, "browser", json!({ "action": "press", "key": "  " })),
        tool_call(18, "browser", json!({ "action": "press", "key": format!("{CANARY}\n") })),
        tool_call(19, "browser", json!({ "action": "press", "key": "Enter", "value": CANARY })),
        tool_call(20, "browser", json!({ "action": "press", "key": "Enter", "tabRef": CANARY })),
        // press chords: only modifiers may come before the last key, since Playwright holds each one down
        tool_call(21, "browser", json!({ "action": "press", "key": "Enter+Tab", "elementRef": "el-1" })),
        tool_call(22, "browser", json!({ "action": "press", "key": "Space+Escape" })),
        tool_call(23, "browser", json!({ "action": "press", "key": "Shift+Enter+Tab" })),
        tool_call(24, "browser", json!({ "action": "press", "key": "Shift+" })),
        tool_call(25, "browser", json!({ "action": "press", "key": "+Enter" })),
        tool_call(26, "browser", json!({ "action": "press", "key": "Shift+Shift+Enter" })),
        tool_call(27, "browser", json!({ "action": "press", "key": "Enter Tab" })),
        tool_call(28, "browser", json!({ "action": "press", "key": format!("{CANARY}+Enter") })),
        tool_call(29, "browser", json!({ "action": "press", "key": format!("Shift+{CANARY}+Tab") })),
        tool_call(30, "browser", json!({ "action": "press", "key": format!("Enter {CANARY}") })),
        // fillFields: authenticated target, duplicates, >16, >16 KiB, invalid/snake item keys never echo
        tool_call(
            31,
            "browser",
            json!({ "action": "fillFields", "target": "authenticated", "fields": [{ "elementRef": "el-1", "value": CANARY }] }),
        ),
        tool_call(
            32,
            "browser",
            json!({ "action": "fillFields", "fields": [{ "elementRef": "el-1", "value": CANARY }, { "elementRef": "el-1", "value": "two" }] }),
        ),
        tool_call(
            33,
            "browser",
            json!({ "action": "fillFields", "fields": [{ "element_ref": "el-1", "value": CANARY }] }),
        ),
        tool_call(
            34,
            "browser",
            json!({ "action": "fillFields", "fields": [{ "elementRef": "el-1", "value": CANARY, "UNKNOWN_KEY_CANARY": 1 }] }),
        ),
        tool_call(35, "browser", json!({ "action": "fillFields", "fields": [] })),
    ];
    let answers = host.run_mcp(&slug, &chief, "chief", Some("consensflow"), &bad_mcp_calls).await;
    assert_eq!(answers.len(), bad_mcp_calls.len());
    for answer in &answers {
        assert_eq!(answer["result"]["isError"], true, "{answer}");
        let raw = answer.to_string();
        assert!(!raw.contains(CANARY), "MCP error leaked canary: {raw}");
        assert!(!raw.contains("UNKNOWN_KEY_CANARY"), "MCP error leaked unknown key: {raw}");
    }
    // Bad press chords (calls 21–30) are refused by cf4's own decoder, not by the host.
    for answer in &answers[20..] {
        assert_eq!(answer["result"]["_meta"]["errorCode"], "INVALID_ARGUMENT", "{answer}");
    }

    // Invalid CLI invocations never echo canary secrets either.
    let chief_env = [("CF4_MEMBER", chief.as_str()), ("CF4_ROLE", "chief"), ("CF4_BROWSER_USE", "consensflow")];
    for args in [
        &["browser", "fill", "el-1", CANARY, "--bogus=CANARY_SECRET_PW_8842"][..],
        &["browser", "fill", "el-1", CANARY, "extra"],
        &["browser", "fill", "el-1", CANARY, "--target", CANARY],
        &["browser", "open", "javascript:CANARY_SECRET_PW_8842"],
        &["browser", "press", "Enter", "--element-ref", "bad CANARY_SECRET_PW_8842"],
        &["browser", "press", "Enter", "--element-ref", ""],
        &["browser", "press", "  "],
        &["browser", "press", "CANARY_SECRET_PW_8842\t"],
        &["browser", "press", "Enter+Tab"],
        &["browser", "press", "Space+Escape"],
        &["browser", "press", "Shift+Enter+Tab"],
        &["browser", "press", "Shift+"],
        &["browser", "press", "+Enter"],
        &["browser", "press", "Shift+Shift+Enter"],
        &["browser", "press", "Enter Tab"],
        &["browser", "press", "CANARY_SECRET_PW_8842+Enter"],
        &["browser", "press", "Shift+CANARY_SECRET_PW_8842+Tab"],
        &["browser", "press", "Enter CANARY_SECRET_PW_8842"],
        &["browser", "press", "Enter", "--value", CANARY],
        &["browser", "press", "Enter", CANARY],
    ] {
        let (code, out, err) = host.run_cf4(&slug, &chief_env, args, "").await;
        assert_eq!(code, 2, "{args:?}: out={out} err={err}");
        assert!(!out.contains(CANARY) && !err.contains(CANARY), "{args:?} echoed canary: err={err}");
    }

    assert!(host.engine.snapshot().is_empty(), "rejected inputs must never invoke BrowserEngine");
    host.stop().await;
}

// ---------------------------------------------------------------------------------------------
// 5. Capability gate: older host without `"browser-use"` is refused locally before sending.
// ---------------------------------------------------------------------------------------------

#[test]
fn older_host_without_browser_use_capability_is_refused_locally_before_sending() {
    let tmp = tempfile::tempdir().unwrap();
    let socket = tmp.path().join("older.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let serving = std::thread::spawn(move || {
        let mut heard = Vec::new();
        loop {
            let Ok((stream, _)) = listener.accept() else { break };
            let mut write = stream.try_clone().unwrap();
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                if line == "END" {
                    return heard;
                }
                let Ok(WireFrame::Request { id, req }) = serde_json::from_str(&line) else { break };
                heard.push(req.clone());
                let res = match req {
                    HostRequest::Hello { .. } => serde_json::from_value(json!({
                        "kind": "hello",
                        "protocol_version": cf_proto::PROTOCOL_VERSION,
                        "min_protocol": cf_proto::PROTOCOL_VERSION,
                        "max_protocol": cf_proto::PROTOCOL_VERSION,
                        "host_id": "older-host",
                        "boot_id": "b1",
                        "host_version": "4.0.0",
                        "host_pid": 1,
                        // Deliberately omits `"browser-use"`!
                        "capabilities": [MEMBER_MCP_CAPABILITY],
                    }))
                    .unwrap(),
                    HostRequest::MemberMcpBind { .. } => HostResponse::MemberMcpBound { link: 1 },
                    HostRequest::MemberMcpReady => HostResponse::Ok,
                    other => panic!("older host must never receive board call: {other:?}"),
                };
                let frame = serde_json::to_string(&WireFrame::Response { id, res }).unwrap();
                if write.write_all(format!("{frame}\n").as_bytes()).is_err() {
                    break;
                }
            }
        }
        heard
    });

    let env_for = |extra: &[(&str, &str)]| {
        let mut pairs = vec![
            ("HOME", tmp.path().to_string_lossy().into_owned()),
            ("CONSENSFLOW4_HOME", tmp.path().to_string_lossy().into_owned()),
            ("CF4_SOCKET", socket.to_string_lossy().into_owned()),
        ];
        for (k, v) in extra {
            pairs.push((k, (*v).to_owned()));
        }
        let borrowed: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (*k, v.as_str())).collect();
        Env::from_pairs(borrowed)
    };

    let run = |args: &[&str], extra: &[(&str, &str)], stdin_text: &str| -> (u8, String, String) {
        let env = env_for(extra);
        let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        let mut input = Cursor::new(stdin_text.as_bytes());
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = cf4::run(&args, &env, tmp.path(), &mut input, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    };

    // 5a. CLI `browser open` & `browser diagnose` refused locally with HOST_UNSUPPORTED.
    for args in [
        &["browser", "open", "http://127.0.0.1:3000", "--json"][..],
        &["browser", "diagnose", "lighthouse", "--url", "http://127.0.0.1:3000", "--json"],
    ] {
        let (code, _, err) = run(args, &[], "");
        assert_eq!(code, 1, "{args:?}: {err}");
        let parsed: Value = serde_json::from_str(&err).unwrap();
        assert_eq!(parsed["error"]["code"], "HOST_UNSUPPORTED", "{parsed}");
    }

    // 5b. `cf4 mcp` with `CF4_BROWSER_USE=consensflow` refused locally with HOST_UNSUPPORTED.
    let mcp_in = format!(
        "{}\n{}\n",
        tool_call(1, "browser", json!({ "action": "inspect" })),
        tool_call(2, "browser", json!({ "action": "diagnose", "diagnosticKind": "internalTraceMetrics" })),
    );
    let (code, out, err) = run(
        &["mcp"],
        &[("CF4_MEMBER", "rg-test"), ("CF4_ROLE", "worker"), ("CF4_BROWSER_USE", "consensflow")],
        &mcp_in,
    );
    assert_eq!(code, 0, "{err}");
    let answers: Vec<Value> = out.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(answers.len(), 2);
    for a in &answers {
        assert_eq!(a["result"]["isError"], true, "{a}");
        assert_eq!(a["result"]["_meta"]["errorCode"], "HOST_UNSUPPORTED", "{a}");
    }

    // 5c. `cf4 mcp member` with `CF4_BROWSER_USE=consensflow` refused locally with HOST_UNSUPPORTED.
    let member_in =
        format!("{}\n{}\n{}\n", initialize(1), initialized(), tool_call(2, "browser", json!({ "action": "inspect" })),);
    let (code, out, err) = run(
        &["mcp", "member"],
        &[("CF4_MEMBER", "rg-test"), ("CF4_ROLE", "worker"), ("CF4_BROWSER_USE", "consensflow")],
        &member_in,
    );
    assert_eq!(code, 0, "{err}");
    let member_answers: Vec<Value> = out.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let call_res = member_answers.iter().find(|a| a["id"] == 2).unwrap();
    assert_eq!(call_res["result"]["isError"], true, "{call_res}");
    assert_eq!(call_res["result"]["_meta"]["errorCode"], "HOST_UNSUPPORTED", "{call_res}");

    // Shut down older host and verify ZERO Board requests were ever transmitted!
    let mut end = UnixStream::connect(&socket).unwrap();
    end.write_all(b"END\n").unwrap();
    drop(end);
    let heard = serving.join().unwrap();
    assert!(
        !heard.iter().any(|req| matches!(req, HostRequest::Board { .. })),
        "older host received unexpected Board frame: {heard:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// 6. requestLogin: an immediate answer, one pending request the owner sees and resolves by
//    signing in, and a board note to the requester; a blind task is refused by the host.
// ---------------------------------------------------------------------------------------------

fn auth_view(resp: HostResponse) -> BrowserAuthSessionView {
    match resp {
        HostResponse::BrowserAuth { session } => session,
        other => panic!("expected BrowserAuth, got {other:?}"),
    }
}

/// The next `BrowserAuthChanged` pushed to `events` for which `wanted` holds.
async fn auth_change(
    events: &mut tokio::sync::broadcast::Receiver<HostEvent>,
    wanted: impl Fn(&BrowserAuthSessionView) -> bool,
) -> BrowserAuthSessionView {
    let deadline = tokio::time::Instant::now() + UP_WITHIN;
    loop {
        match tokio::time::timeout_at(deadline, events.recv()).await {
            Ok(Ok(HostEvent::BrowserAuthChanged { session })) if wanted(&session) => return session,
            Ok(Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
            other => panic!("no wanted BrowserAuthChanged before the deadline: {other:?}"),
        }
    }
}

#[tokio::test]
async fn request_login_returns_at_once_and_owner_sign_in_wakes_every_requester() {
    // An interactive display, so a Linux host takes the sign-in handover too (macOS needs none).
    let host = BrowserHost::start_with_env(CapabilityMode::ConsensFlow, &[("DISPLAY", ":0")]).await;
    let slug = host
        .start_project(
            "login-proj",
            &[
                ("chief", MemberRole::Chief, None),
                ("w1", MemberRole::Worker, Some(Tier::Standard)),
                ("r1", MemberRole::Reviewer, Some(Tier::Standard)),
                ("counsel", MemberRole::Counsel, None),
            ],
        )
        .await;
    let chief = host.wait_pane_ready(&slug, "chief", None).await;
    let chief_env = [("CF4_MEMBER", chief.as_str()), ("CF4_ROLE", "chief")];
    for args in [
        &["task", "new", "Check staging", "--brief", "Check the account page", "--tier", "standard"][..],
        &[
            "task",
            "new",
            "Review staging",
            "--brief",
            "Neutral review",
            "--role",
            "reviewer",
            "--tier",
            "standard",
            "--blind",
        ],
    ] {
        let (code, _, err) = host.run_cf4(&slug, &chief_env, args, "").await;
        assert_eq!(code, 0, "{args:?}: {err}");
    }
    let worker = host.wait_pane_ready(&slug, "w1", Some(1)).await;
    let blind = host.wait_pane_ready(&slug, "r1", Some(2)).await;
    let counsel = host.wait_pane_ready(&slug, "counsel", None).await;

    let (owner, _) = HostClient::connect(&host.socket, "owner").await.unwrap();
    let mut owner_events = owner.subscribe();
    let idle = auth_view(owner.request(HostRequest::BrowserAuthStatus).await.unwrap());
    assert!(idle.pending_login_requests.is_empty(), "{idle:?}");
    host.engine.clear();

    // 6a. MCP: the request is answered at once; `target: "isolated"` is refused before the host.
    let answers = host
        .run_mcp(
            &slug,
            &worker,
            "worker",
            Some("consensflow"),
            &[
                tool_call(
                    1,
                    "browser",
                    json!({ "action": "requestLogin", "url": "http://127.0.0.1:3000/login", "reason": "Need staging sign-in" }),
                ),
                tool_call(
                    2,
                    "browser",
                    json!({
                        "action": "requestLogin",
                        "target": "isolated",
                        "url": "http://127.0.0.1:3000/login",
                        "reason": "Need staging sign-in"
                    }),
                ),
            ],
        )
        .await;
    assert_eq!(answers[0]["result"]["isError"], false, "{}", answers[0]);
    let requested = tool_text(&answers[0]);
    for snippet in
        ["Browser [ok · authenticated]", "URL: http://127.0.0.1:3000\n", "Sign-in requested for http://127.0.0.1:3000"]
    {
        assert!(requested.contains(snippet), "missing {snippet:?} in:\n{requested}");
    }
    assert_eq!(answers[1]["result"]["isError"], true, "{}", answers[1]);
    assert_eq!(answers[1]["result"]["_meta"]["errorCode"], "INVALID_ARGUMENT", "{}", answers[1]);
    let pushed = auth_change(&mut owner_events, |session| !session.pending_login_requests.is_empty()).await;
    assert_eq!(pushed.pending_login_requests[0].origin, "http://127.0.0.1:3000");

    // Real `cf4 mcp member` in w1's own terminal (peer-PID bound): answered at once, same request.
    let member_answers = host
        .run_member_mcp_in_pane(
            &slug,
            "w1",
            Some(1),
            "consensflow",
            &[
                initialize(1),
                initialized(),
                tool_call(
                    2,
                    "browser",
                    json!({ "action": "requestLogin", "url": "http://127.0.0.1:3000/", "reason": "Recheck staging" }),
                ),
            ],
        )
        .await;
    let member_requested = member_answers.iter().find(|answer| answer["id"] == 2).unwrap();
    assert_eq!(member_requested["result"]["isError"], false, "{member_requested}");
    assert!(tool_text(member_requested).contains("Sign-in requested for http://127.0.0.1:3000"), "{member_requested}");

    // 6b. CLI, same origin and requester: merged into that one request with its latest page and reason.
    let worker_env = [("CF4_MEMBER", worker.as_str()), ("CF4_ROLE", "worker"), ("CF4_BROWSER_USE", "consensflow")];
    let (code, out, err) = host
        .run_cf4(
            &slug,
            &worker_env,
            &[
                "browser",
                "request-login",
                "--url",
                "http://127.0.0.1:3000/account",
                "--reason",
                "Check the account page",
                "--json",
            ],
            "",
        )
        .await;
    assert_eq!(code, 0, "out={out} err={err}");
    let reply: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(reply["reply"], "browserAction", "{reply}");
    assert_eq!(reply["result"]["ok"], true, "{reply}");
    assert_eq!(reply["result"]["target"], "authenticated", "{reply}");
    assert_eq!(reply["result"]["url"], "http://127.0.0.1:3000", "{reply}");

    // 6c. A blind task and a Counsel ask like anyone else, over MCP and the command line.
    let blind_answers = host
        .run_mcp(
            &slug,
            &blind,
            "reviewer",
            Some("consensflow"),
            &[tool_call(
                1,
                "browser",
                json!({ "action": "requestLogin", "url": "http://127.0.0.1:3000/login", "reason": "Blind sign-in" }),
            )],
        )
        .await;
    assert_eq!(blind_answers[0]["result"]["isError"], false, "{}", blind_answers[0]);
    let counsel_env = [("CF4_MEMBER", counsel.as_str()), ("CF4_ROLE", "counsel"), ("CF4_BROWSER_USE", "consensflow")];
    let (code, out, err) = host
        .run_cf4(
            &slug,
            &counsel_env,
            &["browser", "request-login", "--url", "http://127.0.0.1:3000/", "--reason", "Counsel sign-in", "--json"],
            "",
        )
        .await;
    assert_eq!(code, 0, "out={out} err={err}");

    // The owner sees one pending request for the origin, each requester with its latest reason.
    let pending = auth_view(owner.request(HostRequest::BrowserAuthStatus).await.unwrap()).pending_login_requests;
    assert_eq!(pending.len(), 1, "{pending:?}");
    let request = &pending[0];
    assert_eq!(request.origin, "http://127.0.0.1:3000");
    let asked: Vec<_> = request
        .requesters
        .iter()
        .map(|r| (r.project_slug.as_str(), r.member.as_str(), r.task_id.as_deref(), r.reason.as_str()))
        .collect();
    assert_eq!(
        asked,
        [
            (slug.as_str(), "w1", Some("T-1"), "Check the account page"),
            (slug.as_str(), "r1", Some("T-2"), "Blind sign-in"),
            (slug.as_str(), "counsel", None, "Counsel sign-in"),
        ]
    );
    assert!(
        !host
            .engine
            .snapshot()
            .iter()
            .any(|call| matches!(call, RecordedCall::Action(BrowserAction::RequestLogin { .. }))),
        "a sign-in request action never reaches engine perform()"
    );

    // 6d. `request-login` already auto-opened the host CF4 browser (`AwaitingLogin`); clicking
    //     `Show browser` (`focus_if_open: true`) keeps the active sign-in intact without calling
    //     `RequestLogin` on the engine, and single-click `Done` (`BrowserAuthResume`) hands back
    //     to `Authenticated`, clears the pending request, and wakes every requester with verification guidance!
    let status_before = auth_view(owner.request(HostRequest::BrowserAuthStatus).await.unwrap());
    assert_eq!(status_before.state, BrowserAuthState::AwaitingLogin, "{status_before:?}");
    assert_eq!(status_before.active_login_origin.as_deref(), Some("http://127.0.0.1:3000"));
    let focused = auth_view(
        owner
            .request(HostRequest::BrowserAuthOpen { url: Some(request.url.clone()), focus_if_open: true })
            .await
            .unwrap(),
    );
    assert_eq!(focused.state, BrowserAuthState::AwaitingLogin, "{focused:?}");
    let resumed = auth_view(owner.request(HostRequest::BrowserAuthResume).await.unwrap());
    assert_eq!(resumed.state, BrowserAuthState::Authenticated, "{resumed:?}");
    assert!(resumed.pending_login_requests.is_empty(), "{resumed:?}");
    auth_change(&mut owner_events, |session| {
        session.state == BrowserAuthState::Authenticated && session.pending_login_requests.is_empty()
    })
    .await;
    assert!(
        !host
            .engine
            .snapshot()
            .iter()
            .any(|call| matches!(call, RecordedCall::Action(BrowserAction::RequestLogin { .. }))),
        "a sign-in request never reaches the engine"
    );

    const WOKEN: &str = "Owner completed sign-in on the host CF4 browser for http://127.0.0.1:3000.";
    const VERIFY_HINT: &str = "verify the intended page is actually accessible via open and inspect";
    let until = tokio::time::Instant::now() + UP_WITHIN;
    loop {
        // Read as the owner, who may read every message of the project.
        let (code, out, err) = host.run_cf4(&slug, &[], &["messages", "--all"], "").await;
        assert_eq!(code, 0, "{err}");
        let told = |who: &str| {
            out.split("\n---").any(|message| {
                message.contains(&format!("note from board to {who}"))
                    && message.contains(WOKEN)
                    && message.contains(VERIFY_HINT)
            })
        };
        if ["w1 · T-1", "r1 · T-2", "counsel"].into_iter().all(told) {
            break;
        }
        assert!(tokio::time::Instant::now() < until, "a requester was never told sign-in completed:\n{out}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // 6e. Signed in: a blind task and a Counsel drive the authenticated browser, and a blind
    //     task runs diagnostics.
    for (grant, role) in [(&blind, "reviewer"), (&counsel, "counsel")] {
        let answers = host
            .run_mcp(
                &slug,
                grant,
                role,
                Some("consensflow"),
                &[tool_call(
                    1,
                    "browser",
                    json!({ "action": "open", "target": "authenticated", "url": "http://127.0.0.1:3000/account" }),
                )],
            )
            .await;
        assert_eq!(answers[0]["result"]["isError"], false, "{role}: {}", answers[0]);
    }
    let diagnosed = host
        .run_mcp(
            &slug,
            &blind,
            "reviewer",
            Some("consensflow"),
            &[tool_call(
                1,
                "browser",
                json!({
                    "action": "diagnose",
                    "diagnosticKind": "internalTraceMetrics",
                    "url": "http://127.0.0.1:3000/"
                }),
            )],
        )
        .await;
    assert_eq!(diagnosed[0]["result"]["isError"], false, "{}", diagnosed[0]);

    host.stop().await;
}
