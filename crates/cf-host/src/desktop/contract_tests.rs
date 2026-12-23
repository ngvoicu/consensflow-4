//! Shared Computer Use (`[BCU-09]`, `eval-bcu-05` §Remaining proof gates #1, Blocker #16) contract
//! and resilience test suite executed identically against BOTH:
//!
//! 1. [`FakeDesktopAdapter`] — in-memory controllable adapter enforcing the full handle, snapshot
//!    invalidation, redaction, pre-gate/post-gate cancellation, and zero-stray-events contract.
//! 2. [`AgentDesktopEngine`] — real production subprocess adapter driven by a reviewed mock
//!    executable script speaking the exact `agent-desktop v1.4.1` CLI/JSON protocol with matching
//!    `.manifest.json` + SHA-256 (validating `version` self-test, `snapshot --window-id`,
//!    qualified positional `@<snapshot_id>:eN` refs for `click`/`set-value`/`type`/`scroll`,
//!    stdin-only `SetText` including >128 KiB blocked-stdin cancel racing, password/protected
//!    redaction, pre-gate vs post-gate Stop, grandchild process-group SIGKILL, held-input
//!    zero-stray-events, oversized tree replies, unconfirmable teardown failures, and real
//!    `SIGKILL` forced host death via independent Unix EOF watchdog).

#[cfg(target_os = "macos")]
#[path = "live_tests.rs"]
mod live_tests;

use std::future::Future as _;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_engine::BoardError;
use cf_proto::{
    BoardCall, DesktopActionDisposition, DesktopAppView, DesktopErrorCode, DesktopLeaseSnapshot, DesktopLeaseState,
    DesktopNodeView, DesktopOp, DesktopReadinessView, DesktopReply, DesktopScrollDirection, DesktopTextMode,
    DesktopWindowView, MAX_FRAME_BYTES,
};

use super::agent_desktop::is_protected_node;
#[cfg(unix)]
use super::agent_desktop::{write_reviewed_manifest, AgentDesktopConfig, AgentDesktopEngine, AGENT_DESKTOP_BIN_ENV};
use super::handles::{HandleKind, HandleScope, HandleStore};
#[cfg(unix)]
use super::preflight::PreflightOverride;
#[cfg(unix)]
use super::process::{
    reconcile_owned_leftovers, spawn_desktop_worker, DesktopWorkerSpawn, OwnedDesktopProcessRecord,
    OWNED_DESKTOP_PROCESSES_FILE,
};
use super::session_lock::{DesktopSessionLock, SessionLockProbe, DESKTOP_LOCK_PATH_ENV};
use super::{
    bound_desktop_reply, format_target_label, is_mutating_op, ActionContext, BoxFuture, Desktop, DesktopCallContext,
    DesktopEngineError, DesktopLeaseController, DesktopService, ProbeContext, MAX_DESKTOP_REPLY_BYTES,
};
use crate::lease::{DesktopLeaseConfig, DesktopLeaseManager, LeaseAcquireRequest, LeaseError};

const SECRET_PASSWORD_CANARY: &str = "SUPER_SECRET_PASSWORD_CANARY_9412";
const SECRET_PROTECTED_CANARY: &str = "PROTECTED_API_TOKEN_CANARY_7741";
const SECRET_SETTEXT_CANARY: &str = "STDIN_ONLY_SETTEXT_SECRET_8820";

/// Backend harness interface allowing one shared contract test suite to run identically against
/// both [`FakeDesktopAdapter`] and [`AgentDesktopEngine`].
trait ContractBackend: Send + Sync {
    fn adapter(&self) -> Arc<dyn Desktop>;
    fn env_with_lock(&self, lock_path: &Path) -> Env;
    fn set_normal(&self);
    fn set_oversized_tree(&self);
    fn arm_blocking(&self) -> Box<dyn FnOnce() + Send>;
    fn wait_until_blocked(&self, timeout: Duration);
    fn arm_pre_gate_pause(&self);
    fn wait_until_pre_gate_paused(&self, timeout: Duration);
    fn release_pre_gate_pause(&self);
    fn arm_held_input(&self);
    fn wait_until_held_input_active(&self, timeout: Duration);
    fn emitted_held_input_events(&self) -> usize;
    fn arm_unreapable(&self);
    fn disarm_unreapable(&self);
    fn arm_late_completion(&self);
    fn wait_until_late_started(&self, timeout: Duration);
    fn release_late_completion(&self);
    fn max_concurrent(&self) -> usize;
    fn total_invocations(&self) -> usize;
    /// Returns a `'static` probe returning `true` iff ZERO held-input workers / descendants remain alive.
    fn zero_descendants_probe(&self) -> Arc<dyn Fn() -> bool + Send + Sync>;
    fn assert_zero_surviving_descendants(&self);
    fn assert_stdin_set_text_and_no_argv_secret(&self, expected_secret: &str);
    fn assert_no_legacy_or_prompting_cli_calls(&self);
}

// ---------------------------------------------------------------------------
// Backend 1: Controllable in-memory `FakeDesktopAdapter`
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum FakeMode {
    Normal,
    OversizedTree,
    PreGatePause { entered: Arc<AtomicBool>, release: Arc<AtomicBool> },
    Blocking { started: Arc<AtomicBool>, unreapable: bool },
    HeldInput { started: Arc<AtomicBool>, events: Arc<AtomicUsize> },
    LateCompletion { started: Arc<AtomicBool>, release: Arc<AtomicBool> },
}

struct FakeDesktopAdapter {
    handles: HandleStore,
    mode: Mutex<FakeMode>,
    active_calls: AtomicUsize,
    max_concurrent: AtomicUsize,
    total_calls: AtomicUsize,
    last_set_text_stdin: Mutex<Option<String>>,
    last_argv_log: Mutex<Vec<String>>,
    descendants_alive: AtomicBool,
}

impl FakeDesktopAdapter {
    fn new() -> Self {
        Self {
            handles: HandleStore::new(),
            mode: Mutex::new(FakeMode::Normal),
            active_calls: AtomicUsize::new(0),
            max_concurrent: AtomicUsize::new(0),
            total_calls: AtomicUsize::new(0),
            last_set_text_stdin: Mutex::new(None),
            last_argv_log: Mutex::new(Vec::new()),
            descendants_alive: AtomicBool::new(false),
        }
    }
}

impl Desktop for FakeDesktopAdapter {
    fn probe(&self, _cx: ProbeContext) -> BoxFuture<'_, Result<DesktopReadinessView, DesktopEngineError>> {
        Box::pin(async move {
            Ok(DesktopReadinessView {
                session_class: "macos-aqua".to_owned(),
                engine_available: true,
                engine_name: "fake-desktop".to_owned(),
                engine_version: Some("1.0.0".to_owned()),
                semantic_supported: true,
                image_supported: false,
                input_supported: true,
                availability: None,
                accessibility_granted: Some(true),
                screen_recording_granted: Some(false),
                responsible_app: Some("ConsensFlow".to_owned()),
                evidence_level: "test-fake".to_owned(),
                relaunch_required: false,
                reason: None,
                remediation: None,
            })
        })
    }

    fn self_test(&self, cx: ProbeContext) -> BoxFuture<'_, Result<DesktopReadinessView, DesktopEngineError>> {
        Box::pin(async move {
            let mut view = self.probe(cx).await?;
            view.evidence_level = "self-test".to_owned();
            Ok(view)
        })
    }

    fn execute(&self, mut cx: ActionContext, op: DesktopOp) -> BoxFuture<'_, Result<DesktopReply, DesktopEngineError>> {
        Box::pin(async move {
            let mutating = is_mutating_op(&op);
            let interrupted_disp =
                if mutating { DesktopActionDisposition::Unknown } else { DesktopActionDisposition::NotDelivered };

            if *cx.cancel.borrow() {
                self.handles.clear();
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::Revoked,
                    DesktopActionDisposition::NotDelivered,
                    "cancelled before start",
                ));
            }
            if Instant::now() >= cx.deadline {
                return Err(DesktopEngineError::new(
                    DesktopErrorCode::Timeout,
                    DesktopActionDisposition::NotDelivered,
                    "expired before start",
                ));
            }

            let scope = HandleScope {
                host_id: cx.host_id.clone(),
                boot_id: cx.boot_id.clone(),
                lease_generation: cx.lease_generation,
                controller_epoch: cx.controller_epoch,
            };
            self.handles.sync_scope(&scope);

            // Validate qualified handles BEFORE pre-gate or incrementing invocation count.
            let bound_win = match &op {
                DesktopOp::ListApps => None,
                DesktopOp::ListWindows { app } => {
                    if let Some(a) = app.as_deref() {
                        if HandleStore::looks_like_opaque_handle(a) {
                            self.handles.resolve(&scope, HandleKind::App, a)?;
                        }
                    }
                    None
                }
                DesktopOp::InspectWindow { window_handle, .. } => {
                    Some(self.handles.resolve(&scope, HandleKind::Window, window_handle)?)
                }
                DesktopOp::InvokeControl { element_handle }
                | DesktopOp::FocusControl { element_handle }
                | DesktopOp::SetText { element_handle, .. }
                | DesktopOp::Scroll { element_handle, .. } => {
                    Some(self.handles.resolve(&scope, HandleKind::Element, element_handle)?)
                }
                DesktopOp::Find { window_handle, .. }
                | DesktopOp::FocusWindow { window_handle }
                | DesktopOp::PressKey { window_handle, .. }
                | DesktopOp::Hotkey { window_handle, .. }
                | DesktopOp::Screenshot { window_handle }
                | DesktopOp::Pointer { window_handle, .. } => {
                    Some(self.handles.resolve(&scope, HandleKind::Window, window_handle)?)
                }
            };

            let mode = self.mode.lock().unwrap().clone();
            if let FakeMode::PreGatePause { ref entered, ref release } = mode {
                // Simulate pausing strictly BEFORE releasing the start-gate (zero worker execution!).
                entered.store(true, Ordering::SeqCst);
                while !release.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }

            // Atomically serialize spawn commit with Stop/revocation via `cx.spawn_gate`!
            match cx.spawn_gate.try_commit_spawn(cx.deadline, || Ok::<(), ()>(())) {
                Ok(Ok(())) => {}
                Ok(Err(())) | Err(crate::lease::PreStartFence::Cancelled) => {
                    self.handles.clear();
                    return Err(DesktopEngineError::new(
                        DesktopErrorCode::Revoked,
                        DesktopActionDisposition::NotDelivered,
                        "cancelled at pre-gate before execution",
                    ));
                }
                Err(crate::lease::PreStartFence::TimedOut) => {
                    return Err(DesktopEngineError::new(
                        DesktopErrorCode::Timeout,
                        DesktopActionDisposition::NotDelivered,
                        "expired at pre-gate before execution",
                    ));
                }
            }

            self.total_calls.fetch_add(1, Ordering::SeqCst);
            let cur = self.active_calls.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_concurrent.fetch_max(cur, Ordering::SeqCst);
            struct ActiveGuard<'a>(&'a AtomicUsize);
            impl Drop for ActiveGuard<'_> {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::SeqCst);
                }
            }
            let _active = ActiveGuard(&self.active_calls);

            if mutating {
                if let Some(target) = bound_win.as_ref() {
                    self.handles.invalidate_window_observations(&scope, &target.pid_birth_tag, &target.window_id);
                }
            }

            match mode {
                FakeMode::Blocking { started, unreapable } => {
                    self.descendants_alive.store(true, Ordering::SeqCst);
                    started.store(true, Ordering::SeqCst);
                    let wait_cancel = async {
                        if !*cx.cancel.borrow() {
                            let _ = cx.cancel.changed().await;
                        }
                    };
                    let hit_cancel = tokio::select! {
                        biased;
                        _ = wait_cancel => true,
                        _ = tokio::time::sleep_until(tokio::time::Instant::from_std(cx.deadline)) => false,
                    };
                    self.descendants_alive.store(false, Ordering::SeqCst);
                    self.handles.clear();
                    if unreapable {
                        return Err(DesktopEngineError::new(
                            DesktopErrorCode::CleanupPending,
                            interrupted_disp,
                            "simulated non-reapable worker",
                        ));
                    }
                    let code = if hit_cancel { DesktopErrorCode::Revoked } else { DesktopErrorCode::Timeout };
                    return Err(DesktopEngineError::new(code, interrupted_disp, "interrupted"));
                }
                FakeMode::HeldInput { started, events } => {
                    self.descendants_alive.store(true, Ordering::SeqCst);
                    events.fetch_add(1, Ordering::SeqCst);
                    started.store(true, Ordering::SeqCst);
                    let hit_cancel = loop {
                        let wait_cancel = async {
                            if !*cx.cancel.borrow() {
                                let _ = cx.cancel.changed().await;
                            }
                        };
                        tokio::select! {
                            biased;
                            _ = wait_cancel => break true,
                            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(cx.deadline)) => break false,
                            _ = tokio::time::sleep(Duration::from_millis(80)) => {
                                events.fetch_add(1, Ordering::SeqCst);
                            }
                        }
                    };
                    self.descendants_alive.store(false, Ordering::SeqCst);
                    self.handles.clear();
                    let code = if hit_cancel { DesktopErrorCode::Revoked } else { DesktopErrorCode::Timeout };
                    return Err(DesktopEngineError::new(code, interrupted_disp, "held input interrupted"));
                }
                FakeMode::LateCompletion { started, release } => {
                    started.store(true, Ordering::SeqCst);
                    while !release.load(Ordering::SeqCst) {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    if *cx.cancel.borrow() {
                        self.handles.clear();
                        return Err(DesktopEngineError::new(
                            DesktopErrorCode::Revoked,
                            interrupted_disp,
                            "late completion discarded",
                        ));
                    }
                }
                FakeMode::Normal | FakeMode::OversizedTree | FakeMode::PreGatePause { .. } => {}
            }

            let target_label = format_target_label(&cx.host_label, cx.session_label.as_deref());
            match op {
                DesktopOp::ListApps => {
                    self.last_argv_log.lock().unwrap().push("list-apps".to_owned());
                    let h = self.handles.mint(
                        &scope,
                        HandleKind::App,
                        "101:1000".into(),
                        String::new(),
                        "Notes".into(),
                        None,
                        "com.example.Notes".into(),
                    );
                    Ok(DesktopReply {
                        ok: true,
                        target_label,
                        disposition: DesktopActionDisposition::DeliveredVerified,
                        apps: vec![DesktopAppView {
                            handle: h,
                            name: "Notes".into(),
                            bundle_or_exe: Some("com.example.Notes".into()),
                            window_count: 1,
                        }],
                        windows: Vec::new(),
                        root: None,
                        matches: None,
                        frame: None,
                        image: None,
                        truncated: false,
                        incomplete_reason: None,
                        message: "Listed apps.".into(),
                        error_code: None,
                    })
                }
                DesktopOp::ListWindows { .. } => {
                    self.last_argv_log.lock().unwrap().push("list-windows".to_owned());
                    let h = self.handles.mint(
                        &scope,
                        HandleKind::Window,
                        "101:1000".into(),
                        "@win1".into(),
                        "Notes".into(),
                        None,
                        "@win1".into(),
                    );
                    Ok(DesktopReply {
                        ok: true,
                        target_label,
                        disposition: DesktopActionDisposition::DeliveredVerified,
                        apps: Vec::new(),
                        windows: vec![DesktopWindowView {
                            handle: h,
                            app_name: "Notes".into(),
                            title: "Scratchpad".into(),
                            pid_birth_tag: "101:1000".into(),
                            focused: true,
                            minimized: false,
                        }],
                        root: None,
                        matches: None,
                        frame: None,
                        image: None,
                        truncated: false,
                        incomplete_reason: None,
                        message: "Listed windows.".into(),
                        error_code: None,
                    })
                }
                DesktopOp::InspectWindow { .. } => {
                    let bw = bound_win.expect("window handle validated above");
                    let snap_id =
                        self.handles.begin_window_snapshot(&scope, &bw.pid_birth_tag, &bw.window_id, "fake-snap-1")?;
                    self.last_argv_log.lock().unwrap().push(format!("snapshot --window-id {}", bw.window_id));
                    let oversized = matches!(*self.mode.lock().unwrap(), FakeMode::OversizedTree);
                    if oversized {
                        let big_val = "A".repeat(4_096);
                        let children: Vec<DesktopNodeView> = (0..350)
                            .map(|i| DesktopNodeView {
                                handle: self.handles.mint(
                                    &scope,
                                    HandleKind::Element,
                                    bw.pid_birth_tag.clone(),
                                    bw.window_id.clone(),
                                    bw.app_or_window.clone(),
                                    Some(snap_id.clone()),
                                    format!("@big{i}"),
                                ),
                                role: "textbox".into(),
                                label: format!("Big {i}"),
                                state: vec!["enabled".into()],
                                actions: Vec::new(),
                                value: Some(big_val.clone()),
                                children: Vec::new(),
                            })
                            .collect();
                        let root_h = self.handles.mint(
                            &scope,
                            HandleKind::Element,
                            bw.pid_birth_tag.clone(),
                            bw.window_id.clone(),
                            bw.app_or_window.clone(),
                            Some(snap_id),
                            "@root".into(),
                        );
                        return Ok(bound_desktop_reply(DesktopReply {
                            ok: true,
                            target_label,
                            disposition: DesktopActionDisposition::DeliveredVerified,
                            apps: Vec::new(),
                            windows: Vec::new(),
                            root: Some(DesktopNodeView {
                                handle: root_h,
                                role: "window".into(),
                                label: "Oversized".into(),
                                state: Vec::new(),
                                actions: Vec::new(),
                                value: None,
                                children,
                            }),
                            truncated: false,
                            matches: None,
                            frame: None,
                            image: None,
                            incomplete_reason: None,
                            message: "Inspected oversized window.".into(),
                            error_code: None,
                        }));
                    }

                    let make_node =
                        |raw_ref: &str, role: &str, label: &str, state: Vec<String>, raw_val: Option<&str>| {
                            let value = if is_protected_node(role, &state) { None } else { raw_val.map(str::to_owned) };
                            DesktopNodeView {
                                handle: self.handles.mint(
                                    &scope,
                                    HandleKind::Element,
                                    bw.pid_birth_tag.clone(),
                                    bw.window_id.clone(),
                                    bw.app_or_window.clone(),
                                    Some(snap_id.clone()),
                                    raw_ref.to_owned(),
                                ),
                                role: role.to_owned(),
                                label: label.to_owned(),
                                state,
                                actions: vec!["press".into()],
                                value,
                                children: Vec::new(),
                            }
                        };
                    let root_h = self.handles.mint(
                        &scope,
                        HandleKind::Element,
                        bw.pid_birth_tag.clone(),
                        bw.window_id.clone(),
                        bw.app_or_window.clone(),
                        Some(snap_id.clone()),
                        "@root".into(),
                    );
                    Ok(DesktopReply {
                        ok: true,
                        target_label,
                        disposition: DesktopActionDisposition::DeliveredVerified,
                        apps: Vec::new(),
                        windows: Vec::new(),
                        root: Some(DesktopNodeView {
                            handle: root_h,
                            role: "window".into(),
                            label: "Scratchpad".into(),
                            state: vec!["focused".into()],
                            actions: Vec::new(),
                            value: None,
                            children: vec![
                                make_node("@e1", "button", "Submit", vec!["enabled".into()], None),
                                make_node("@e2", "textbox", "Note", vec!["enabled".into()], Some("visible-note")),
                                make_node(
                                    "@e3",
                                    "AXSecureTextField",
                                    "Password",
                                    vec!["enabled".into(), "protected".into()],
                                    Some(SECRET_PASSWORD_CANARY),
                                ),
                                make_node(
                                    "@e4",
                                    "textfield",
                                    "API Token",
                                    vec!["enabled".into(), "masked".into()],
                                    Some(SECRET_PROTECTED_CANARY),
                                ),
                                make_node("@e5", "scrollarea", "Feed", vec!["enabled".into()], None),
                            ],
                        }),
                        truncated: false,
                        matches: None,
                        frame: None,
                        image: None,
                        incomplete_reason: None,
                        message: "Inspected window.".into(),
                        error_code: None,
                    })
                }
                DesktopOp::InvokeControl { .. } => {
                    self.last_argv_log.lock().unwrap().push("click @fake-snap-1:e1".to_owned());
                    Ok(DesktopReply {
                        ok: true,
                        target_label,
                        disposition: DesktopActionDisposition::DeliveredVerified,
                        apps: Vec::new(),
                        windows: Vec::new(),
                        root: None,
                        matches: None,
                        frame: None,
                        image: None,
                        truncated: false,
                        incomplete_reason: None,
                        message: "Invoked control.".into(),
                        error_code: None,
                    })
                }
                DesktopOp::SetText { text, mode, .. } => {
                    let subcmd = match mode {
                        DesktopTextMode::Replace => "set-value",
                        DesktopTextMode::Insert => "type",
                    };
                    self.last_argv_log.lock().unwrap().push(format!("{subcmd} @fake-snap-1:e2 --stdin"));
                    *self.last_set_text_stdin.lock().unwrap() = Some(text);
                    Ok(DesktopReply {
                        ok: true,
                        target_label,
                        disposition: DesktopActionDisposition::DeliveredVerified,
                        apps: Vec::new(),
                        windows: Vec::new(),
                        root: None,
                        matches: None,
                        frame: None,
                        image: None,
                        truncated: false,
                        incomplete_reason: None,
                        message: "Updated text.".into(),
                        error_code: None,
                    })
                }
                DesktopOp::Scroll { direction, .. } => {
                    self.last_argv_log
                        .lock()
                        .unwrap()
                        .push(format!("scroll @fake-snap-1:e5 --direction {}", direction.word()));
                    Ok(DesktopReply {
                        ok: true,
                        target_label,
                        disposition: DesktopActionDisposition::DeliveredVerified,
                        apps: Vec::new(),
                        windows: Vec::new(),
                        root: None,
                        matches: None,
                        frame: None,
                        image: None,
                        truncated: false,
                        incomplete_reason: None,
                        message: "Scrolled.".into(),
                        error_code: None,
                    })
                }
                DesktopOp::Find { .. }
                | DesktopOp::FocusControl { .. }
                | DesktopOp::FocusWindow { .. }
                | DesktopOp::PressKey { .. }
                | DesktopOp::Hotkey { .. }
                | DesktopOp::Screenshot { .. }
                | DesktopOp::Pointer { .. } => Err(DesktopEngineError::unsupported("unsupported in fake")),
            }
        })
    }
}

struct FakeBackend {
    adapter: Arc<FakeDesktopAdapter>,
    blocked_flag: Mutex<Option<Arc<AtomicBool>>>,
    pre_gate_entered: Mutex<Option<Arc<AtomicBool>>>,
    pre_gate_release: Mutex<Option<Arc<AtomicBool>>>,
    held_started: Mutex<Option<Arc<AtomicBool>>>,
    held_events: Mutex<Option<Arc<AtomicUsize>>>,
    late_started: Mutex<Option<Arc<AtomicBool>>>,
    late_release: Mutex<Option<Arc<AtomicBool>>>,
}

impl FakeBackend {
    fn new() -> Self {
        Self {
            adapter: Arc::new(FakeDesktopAdapter::new()),
            blocked_flag: Mutex::new(None),
            pre_gate_entered: Mutex::new(None),
            pre_gate_release: Mutex::new(None),
            held_started: Mutex::new(None),
            held_events: Mutex::new(None),
            late_started: Mutex::new(None),
            late_release: Mutex::new(None),
        }
    }
}

impl ContractBackend for FakeBackend {
    fn adapter(&self) -> Arc<dyn Desktop> {
        Arc::clone(&self.adapter) as Arc<dyn Desktop>
    }

    fn env_with_lock(&self, lock_path: &Path) -> Env {
        Env::from_pairs([
            ("HOME", "/tmp/fake-home"),
            ("TERM_PROGRAM", "iTerm.app"),
            (DESKTOP_LOCK_PATH_ENV, lock_path.to_string_lossy().as_ref()),
        ])
    }

    fn set_normal(&self) {
        *self.adapter.mode.lock().unwrap() = FakeMode::Normal;
    }

    fn set_oversized_tree(&self) {
        *self.adapter.mode.lock().unwrap() = FakeMode::OversizedTree;
    }

    fn arm_blocking(&self) -> Box<dyn FnOnce() + Send> {
        let flag = Arc::new(AtomicBool::new(false));
        *self.blocked_flag.lock().unwrap() = Some(Arc::clone(&flag));
        *self.adapter.mode.lock().unwrap() = FakeMode::Blocking { started: flag, unreapable: false };
        Box::new(|| {})
    }

    fn wait_until_blocked(&self, timeout: Duration) {
        let flag = self.blocked_flag.lock().unwrap().clone().expect("arm_blocking not called");
        let deadline = Instant::now() + timeout;
        while !flag.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "FakeDesktopAdapter did not enter blocking op");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn arm_pre_gate_pause(&self) {
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        *self.pre_gate_entered.lock().unwrap() = Some(Arc::clone(&entered));
        *self.pre_gate_release.lock().unwrap() = Some(Arc::clone(&release));
        *self.adapter.mode.lock().unwrap() = FakeMode::PreGatePause { entered, release };
    }

    fn wait_until_pre_gate_paused(&self, timeout: Duration) {
        let flag = self.pre_gate_entered.lock().unwrap().clone().expect("arm_pre_gate_pause not called");
        let deadline = Instant::now() + timeout;
        while !flag.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "FakeDesktopAdapter did not reach pre-gate pause");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn release_pre_gate_pause(&self) {
        if let Some(rel) = self.pre_gate_release.lock().unwrap().as_ref() {
            rel.store(true, Ordering::SeqCst);
        }
    }

    fn arm_held_input(&self) {
        let started = Arc::new(AtomicBool::new(false));
        let events = Arc::new(AtomicUsize::new(0));
        *self.held_started.lock().unwrap() = Some(Arc::clone(&started));
        *self.held_events.lock().unwrap() = Some(Arc::clone(&events));
        *self.adapter.mode.lock().unwrap() = FakeMode::HeldInput { started, events };
    }

    fn wait_until_held_input_active(&self, timeout: Duration) {
        let flag = self.held_started.lock().unwrap().clone().expect("arm_held_input not called");
        let deadline = Instant::now() + timeout;
        while !flag.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "FakeDesktopAdapter did not enter held-input mode");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn emitted_held_input_events(&self) -> usize {
        self.held_events.lock().unwrap().as_ref().map_or(0, |e| e.load(Ordering::SeqCst))
    }

    fn arm_unreapable(&self) {
        let flag = Arc::new(AtomicBool::new(false));
        *self.blocked_flag.lock().unwrap() = Some(Arc::clone(&flag));
        *self.adapter.mode.lock().unwrap() = FakeMode::Blocking { started: flag, unreapable: true };
    }

    fn disarm_unreapable(&self) {
        self.set_normal();
    }

    fn arm_late_completion(&self) {
        let started = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        *self.late_started.lock().unwrap() = Some(Arc::clone(&started));
        *self.late_release.lock().unwrap() = Some(Arc::clone(&release));
        *self.adapter.mode.lock().unwrap() = FakeMode::LateCompletion { started, release };
    }

    fn wait_until_late_started(&self, timeout: Duration) {
        let started = self.late_started.lock().unwrap().clone().expect("arm_late_completion not called");
        let deadline = Instant::now() + timeout;
        while !started.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "late op did not start");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn release_late_completion(&self) {
        if let Some(rel) = self.late_release.lock().unwrap().as_ref() {
            rel.store(true, Ordering::SeqCst);
        }
    }

    fn max_concurrent(&self) -> usize {
        self.adapter.max_concurrent.load(Ordering::SeqCst)
    }

    fn total_invocations(&self) -> usize {
        self.adapter.total_calls.load(Ordering::SeqCst)
    }

    fn zero_descendants_probe(&self) -> Arc<dyn Fn() -> bool + Send + Sync> {
        let adapter = Arc::clone(&self.adapter);
        Arc::new(move || !adapter.descendants_alive.load(Ordering::SeqCst))
    }

    fn assert_zero_surviving_descendants(&self) {
        assert!(!self.adapter.descendants_alive.load(Ordering::SeqCst));
    }

    fn assert_stdin_set_text_and_no_argv_secret(&self, expected_secret: &str) {
        assert_eq!(self.adapter.last_set_text_stdin.lock().unwrap().as_deref(), Some(expected_secret));
        for line in self.adapter.last_argv_log.lock().unwrap().iter() {
            assert!(!line.contains(expected_secret), "SetText secret leaked into argv: {line}");
        }
    }

    fn assert_no_legacy_or_prompting_cli_calls(&self) {
        for line in self.adapter.last_argv_log.lock().unwrap().iter() {
            assert!(!line.contains("--json"), "unexpected legacy --json flag: {line}");
            assert!(!line.contains("permissions"), "unexpected prompting permissions call: {line}");
        }
    }
}

// ---------------------------------------------------------------------------
// Backend 2: Real `AgentDesktopEngine` with reviewed mock executable (Unix)
// ---------------------------------------------------------------------------

#[cfg(unix)]
struct CountingAgentDesktopAdapter {
    inner: AgentDesktopEngine,
    active_calls: AtomicUsize,
    max_concurrent: AtomicUsize,
    argv_log: PathBuf,
}

#[cfg(unix)]
impl Desktop for CountingAgentDesktopAdapter {
    fn probe(&self, cx: ProbeContext) -> BoxFuture<'_, Result<DesktopReadinessView, DesktopEngineError>> {
        self.inner.probe(cx)
    }

    fn probe_eligibility(&self, cx: ProbeContext) -> BoxFuture<'_, crate::desktop::SessionEligibility> {
        self.inner.probe_eligibility(cx)
    }

    fn self_test(&self, cx: ProbeContext) -> BoxFuture<'_, Result<DesktopReadinessView, DesktopEngineError>> {
        self.inner.self_test(cx)
    }

    fn runtime_fingerprint(&self, env: &Env) -> String {
        self.inner.runtime_fingerprint(env)
    }

    fn execute(&self, cx: ActionContext, op: DesktopOp) -> BoxFuture<'_, Result<DesktopReply, DesktopEngineError>> {
        let cur = self.active_calls.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_concurrent.fetch_max(cur, Ordering::SeqCst);
        Box::pin(async move {
            struct Dec<'a>(&'a AtomicUsize);
            impl Drop for Dec<'_> {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::SeqCst);
                }
            }
            let _dec = Dec(&self.active_calls);
            self.inner.execute(cx, op).await
        })
    }
}

#[cfg(unix)]
struct MockAgentDesktopBackend {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
    bin_path: PathBuf,
    mode_file: PathBuf,
    argv_log: PathBuf,
    stdin_log: PathBuf,
    env_log: PathBuf,
    pids_file: PathBuf,
    started_file: PathBuf,
    held_events_log: PathBuf,
    late_release_file: PathBuf,
    simulate_cleanup_failure: Arc<AtomicBool>,
    pre_gate_armed: Arc<AtomicBool>,
    pre_gate_entered: Arc<AtomicBool>,
    pre_gate_release: Arc<AtomicBool>,
    adapter: Arc<CountingAgentDesktopAdapter>,
}

#[cfg(unix)]
impl MockAgentDesktopBackend {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt as _;

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let mode_file = dir.join("mode.txt");
        let argv_log = dir.join("argv.log");
        let stdin_log = dir.join("stdin.log");
        let env_log = dir.join("env.log");
        let pids_file = dir.join("pids.txt");
        let started_file = dir.join("started.marker");
        let held_events_log = dir.join("held-events.log");
        let late_release_file = dir.join("late-release.marker");
        let snap_seq_file = dir.join("snap-seq.txt");
        let active_snap_file = dir.join("active-snap.txt");
        std::fs::write(&mode_file, "normal").unwrap();
        std::fs::write(&snap_seq_file, "0").unwrap();

        let mock_os = std::env::consts::OS;
        let mock_arch = std::env::consts::ARCH;
        let bin_path = dir.join("mock-agent-desktop");
        let revision = super::policy::REVIEWED_PATCH_REVISION;
        let features = serde_json::json!(super::policy::ALL_REVIEWED_FEATURES);
        let script = format!(
            r#"#!/bin/sh
# Reviewed mock speaking the exact `agent-desktop v1.4.1` CLI/JSON protocol for all 6 typed ops,
# `version` self-test, qualified positional `@<snapshot_id>:eN` refs, stdin-only `set-value`/`type`,
# password redaction, grandchild process-group spawning, held-input event streaming (without
# reading stdin), and oversized tree replies.
if [ "$CF4_DESKTOP_RELEASE_GUARD" = 1 ]; then
  # The mock never emits physical input. Confirm an empty ledger at worker EOF.
  while IFS= read -r _; do :; done < "/dev/fd/$CF4_DESKTOP_GUARD_REQ_FD"
  printf '{{"cleared":true,"released":0}}\n' > "/dev/fd/$CF4_DESKTOP_GUARD_STATUS_FD"
  exit 0
fi
printf '%s\n' "$*" >> '{argv_log}'
env > '{env_log}'
MODE=$(cat '{mode_file}' 2>/dev/null || printf 'normal')

# Verify clean child env & parent-liveness FD presence on every invocation.
if [ -z "$AGENT_DESKTOP_HOME" ] || [ "$DO_NOT_TRACK" != "1" ] || [ -z "$CF4_DESKTOP_PARENT_FD" ]; then
  printf '{{"version":"2.7","ok":false,"command":"unknown","error":{{"code":"INVALID_ARGS","message":"missing required runtime env","disposition":{{"delivery":"not_delivered","retry":"safe"}}}}}}\n'
  exit 2
fi
if [ -n "$CF4_SECRET_LEAK" ] || [ -n "$ANTHROPIC_API_KEY" ] || [ -n "$HTTP_PROXY" ]; then
  printf '{{"version":"2.7","ok":false,"command":"unknown","error":{{"code":"INVALID_ARGS","message":"secret env leaked into child","disposition":{{"delivery":"not_delivered","retry":"safe"}}}}}}\n'
  exit 3
fi

# Real `agent-desktop v1.4.1` NEVER accepts a global `--json` flag!
if [ "$1" = "--json" ]; then
  printf '{{"version":"2.7","ok":false,"command":"unknown","error":{{"code":"INVALID_ARGS","message":"unexpected --json flag","disposition":{{"delivery":"not_delivered","retry":"safe"}}}}}}\n'
  exit 2
fi
CMD="$1"
shift

if [ "$CMD" = "version" ]; then
  printf '{{"version":"2.7","ok":true,"command":"version","data":{{"os":"{mock_os}","target":"{mock_arch}","version":"1.4.1","cf4PatchRevision":{revision},"cf4Features":{features}}}}}\n'
  exit 0
fi

if [ "$MODE" = "block" ]; then
  trap '' TERM
  /bin/sh -c "trap '' TERM; exec /bin/sleep 60" &
  GRAND_PID=$!
  printf '%s %s\n' "$$" "$GRAND_PID" > '{pids_file}'
  : > '{started_file}'
  /bin/sleep 60
  exit 0
fi

if [ "$MODE" = "held_input" ]; then
  # Intentionally DO NOT read stdin (tests async stdin cancel race with >128 KiB payload!)
  # and stream periodic events until killed, plus fork a SIGTERM-ignoring grandchild.
  trap '' TERM
  /bin/sh -c "trap '' TERM; exec /bin/sleep 60" &
  GRAND_PID=$!
  printf '%s %s\n' "$$" "$GRAND_PID" > '{pids_file}'
  printf 'ev\n' >> '{held_events_log}'
  : > '{started_file}'
  while true; do
    /bin/sleep 0.1
    printf 'ev\n' >> '{held_events_log}'
  done
  exit 0
fi

if [ "$MODE" = "late" ]; then
  : > '{started_file}'
  while [ ! -f '{late_release_file}' ]; do
    /bin/sleep 0.01
  done
  printf '{{"version":"2.7","ok":true,"command":"%s","data":{{"disposition":{{"delivery":"delivered_verified","retry":"unsafe"}}}}}}\n' "$CMD"
  exit 0
fi

require_arg() {{
  NEED="$1"
  shift
  case " $* " in
    *" $NEED "*) ;;
    *)
      printf '{{"version":"2.7","ok":false,"command":"%s","error":{{"code":"INVALID_ARGS","message":"missing required flag","disposition":{{"delivery":"not_delivered","retry":"safe"}}}}}}\n' "$CMD"
      exit 4
      ;;
  esac
}}

require_qualified_ref() {{
  REF_ARG="$1"
  EXPECTED_SNAP=$(cat '{active_snap_file}' 2>/dev/null || printf '')
  if [ -z "$EXPECTED_SNAP" ]; then
    printf '{{"version":"2.7","ok":false,"command":"%s","error":{{"code":"SNAPSHOT_NOT_FOUND","message":"no active snapshot","disposition":{{"delivery":"not_delivered","retry":"safe"}}}}}}\n' "$CMD"
    exit 5
  fi
  case "$REF_ARG" in
    "@$EXPECTED_SNAP:"*) ;;
    *)
      printf '{{"version":"2.7","ok":false,"command":"%s","error":{{"code":"STALE_REF","message":"snapshot mismatch","disposition":{{"delivery":"not_delivered","retry":"safe"}}}}}}\n' "$CMD"
      exit 5
      ;;
  esac
}}

case "$CMD" in
  list-apps)
    printf '{{"version":"2.7","ok":true,"command":"list-apps","data":{{"apps":[{{"name":"Notes","pid":101,"process_instance":"macos-proc-v1:1000:1","bundle_id":"com.example.Notes"}}]}}}}\n'
    ;;
  list-windows)
    printf '{{"version":"2.7","ok":true,"command":"list-windows","data":[{{"id":"w-101","app_name":"Notes","title":"Scratchpad","pid":101,"process_instance":"macos-proc-v1:1000:1","is_focused":true,"bounds":{{"x":10,"y":12,"width":200,"height":120}},"scale_factor":2,"minimized":null,"accessible":true,"visible":true}}]}}\n'
    ;;
  snapshot)
    require_arg "--window-id" "$@"
    SEQ=$(cat '{snap_seq_file}' 2>/dev/null || printf '0')
    SEQ=$((SEQ + 1))
    printf '%s' "$SEQ" > '{snap_seq_file}'
    SNAP_ID="helper-snap-$SEQ"
    printf '%s' "$SNAP_ID" > '{active_snap_file}'
    if [ "$MODE" = "oversized" ]; then
      PAD=$(printf '%0.sX' $(seq 1 3500))
      printf '{{"version":"2.7","ok":true,"command":"snapshot","data":{{"app":"Notes","window":{{"id":"w-101","title":"Oversized"}},"snapshot_id":"%s","complete":true,"tree":{{"ref_id":"@%s:root","role":"window","name":"Oversized","children":[' "$SNAP_ID" "$SNAP_ID"
      i=0
      while [ "$i" -lt 120 ]; do
        if [ "$i" -gt 0 ]; then printf ','; fi
        printf '{{"ref_id":"@%s:big%s","role":"textfield","name":"Big %s","value":"%s"}}' "$SNAP_ID" "$i" "$i" "$PAD"
        i=$((i + 1))
      done
      printf ']}}}}}}\n'
    else
      printf '{{"version":"2.7","ok":true,"command":"snapshot","data":{{"app":"Notes","window":{{"id":"w-101","title":"Scratchpad"}},"snapshot_id":"%s","complete":true,"tree":{{"ref_id":"@%s:root","role":"window","name":"Scratchpad","states":["focused"],"children":[{{"ref_id":"@%s:e1","role":"button","name":"Submit","states":["enabled"],"available_actions":["press"]}},{{"ref_id":"@%s:e2","role":"textfield","name":"Note","states":["enabled"],"value":"visible-note"}},{{"ref_id":"@%s:e3","role":"AXSecureTextField","name":"Password","states":["enabled","protected"],"value":"{pw}"}},{{"ref_id":"@%s:e4","role":"textfield","name":"API Token","states":["enabled","masked"],"value":"{tok}"}},{{"ref_id":"@%s:e5","role":"scrollarea","name":"Feed","states":["enabled"]}}]}}}}}}\n' "$SNAP_ID" "$SNAP_ID" "$SNAP_ID" "$SNAP_ID" "$SNAP_ID" "$SNAP_ID" "$SNAP_ID"
    fi
    ;;
  click)
    require_qualified_ref "$1"
    printf '{{"version":"2.7","ok":true,"command":"click","data":{{"action":"click","disposition":{{"delivery":"delivered_verified","retry":"unsafe"}}}}}}\n'
    ;;
  set-value|type)
    require_qualified_ref "$1"
    require_arg "--stdin" "$@"
    # Read text STRICTLY from stdin!
    cat > '{stdin_log}'
    printf '{{"version":"2.7","ok":true,"command":"%s","data":{{"action":"%s","disposition":{{"delivery":"delivered_verified","retry":"unsafe"}}}}}}\n' "$CMD" "$CMD"
    ;;
  scroll)
    require_qualified_ref "$1"
    require_arg "--direction" "$@"
    printf '{{"version":"2.7","ok":true,"command":"scroll","data":{{"action":"scroll","disposition":{{"delivery":"delivered_verified","retry":"unsafe"}}}}}}\n'
    ;;
  *)
    printf '{{"version":"2.7","ok":false,"command":"%s","error":{{"code":"ACTION_NOT_SUPPORTED","message":"unknown subcommand","disposition":{{"delivery":"not_delivered","retry":"safe"}}}}}}\n' "$CMD"
    exit 1
    ;;
esac
"#,
            argv_log = argv_log.display(),
            env_log = env_log.display(),
            mode_file = mode_file.display(),
            pids_file = pids_file.display(),
            started_file = started_file.display(),
            held_events_log = held_events_log.display(),
            late_release_file = late_release_file.display(),
            snap_seq_file = snap_seq_file.display(),
            active_snap_file = active_snap_file.display(),
            stdin_log = stdin_log.display(),
            mock_os = mock_os,
            mock_arch = mock_arch,
            pw = SECRET_PASSWORD_CANARY,
            tok = SECRET_PROTECTED_CANARY,
        );
        std::fs::write(&bin_path, script).unwrap();
        std::fs::set_permissions(&bin_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Write genuine sibling `.manifest.json` with verified SHA-256 (`Blocker #8`).
        let manifest = write_reviewed_manifest(&bin_path);
        let mut data: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
        data["cf4PatchRevision"] = revision.into();
        data["features"] = features;
        std::fs::write(manifest, serde_json::to_vec(&data).unwrap()).unwrap();

        let simulate_cleanup_failure = Arc::new(AtomicBool::new(false));
        let pre_gate_armed = Arc::new(AtomicBool::new(false));
        let pre_gate_entered = Arc::new(AtomicBool::new(false));
        let pre_gate_release = Arc::new(AtomicBool::new(false));

        let hook_armed = Arc::clone(&pre_gate_armed);
        let hook_entered = Arc::clone(&pre_gate_entered);
        let hook_release = Arc::clone(&pre_gate_release);
        let pre_gate_hook: super::agent_desktop::PreGateHook = Arc::new(move |_record| {
            if hook_armed.load(Ordering::SeqCst) {
                hook_entered.store(true, Ordering::SeqCst);
                while !hook_release.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        });

        let engine = AgentDesktopEngine::with_config(AgentDesktopConfig {
            binary_override: None, // Discover via CF4_AGENT_DESKTOP_BIN + verified `.manifest.json`!
            current_exe_override: None,
            preflight_override: Some(PreflightOverride::ready_for(std::env::consts::OS)),
            kill_verify_timeout: Some(Duration::from_millis(800)),
            simulate_cleanup_failure: Some(Arc::clone(&simulate_cleanup_failure)),
            pre_gate_hook: Some(pre_gate_hook),
        });

        let adapter = Arc::new(CountingAgentDesktopAdapter {
            inner: engine,
            active_calls: AtomicUsize::new(0),
            max_concurrent: AtomicUsize::new(0),
            argv_log: argv_log.clone(),
        });

        Self {
            _tmp: tmp,
            dir,
            bin_path,
            mode_file,
            argv_log,
            stdin_log,
            env_log,
            pids_file,
            started_file,
            held_events_log,
            late_release_file,
            simulate_cleanup_failure,
            pre_gate_armed,
            pre_gate_entered,
            pre_gate_release,
            adapter,
        }
    }
}

#[cfg(unix)]
impl ContractBackend for MockAgentDesktopBackend {
    fn adapter(&self) -> Arc<dyn Desktop> {
        Arc::clone(&self.adapter) as Arc<dyn Desktop>
    }

    fn env_with_lock(&self, lock_path: &Path) -> Env {
        Env::from_pairs([
            ("HOME", self.dir.to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
            ("TERM_PROGRAM", "iTerm.app"),
            (AGENT_DESKTOP_BIN_ENV, self.bin_path.to_string_lossy().as_ref()),
            (DESKTOP_LOCK_PATH_ENV, lock_path.to_string_lossy().as_ref()),
            // Secret & proxy vars that MUST be stripped before spawning the mock binary!
            ("CF4_SECRET_LEAK", "must-never-reach-child"),
            ("ANTHROPIC_API_KEY", "sk-ant-must-not-leak"),
            ("HTTP_PROXY", "http://127.0.0.1:9999"),
        ])
    }

    fn set_normal(&self) {
        self.simulate_cleanup_failure.store(false, Ordering::SeqCst);
        self.pre_gate_armed.store(false, Ordering::SeqCst);
        self.pre_gate_entered.store(false, Ordering::SeqCst);
        self.pre_gate_release.store(true, Ordering::SeqCst);
        let _ = std::fs::remove_file(&self.started_file);
        let _ = std::fs::remove_file(&self.pids_file);
        let _ = std::fs::remove_file(&self.late_release_file);
        std::fs::write(&self.mode_file, "normal").unwrap();
    }

    fn set_oversized_tree(&self) {
        std::fs::write(&self.mode_file, "oversized").unwrap();
    }

    fn arm_blocking(&self) -> Box<dyn FnOnce() + Send> {
        self.simulate_cleanup_failure.store(false, Ordering::SeqCst);
        self.pre_gate_armed.store(false, Ordering::SeqCst);
        let _ = std::fs::remove_file(&self.started_file);
        let _ = std::fs::remove_file(&self.pids_file);
        std::fs::write(&self.mode_file, "block").unwrap();
        Box::new(|| {})
    }

    fn wait_until_blocked(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while !self.started_file.exists() {
            assert!(Instant::now() < deadline, "mock agent-desktop did not enter blocking mode");
            std::thread::sleep(Duration::from_millis(10));
        }
        // Verify BOTH child and grandchild PIDs are actually alive before Stop!
        let pids_text = std::fs::read_to_string(&self.pids_file).unwrap();
        let pids: Vec<u32> = pids_text.split_whitespace().map(|s| s.parse().unwrap()).collect();
        assert_eq!(pids.len(), 2, "expected child + grandchild PIDs: {pids_text:?}");
        assert!(cf_process::identity::of(pids[0]).is_some(), "child pid {} not alive", pids[0]);
        assert!(cf_process::identity::of(pids[1]).is_some(), "grandchild pid {} not alive", pids[1]);
    }

    fn arm_pre_gate_pause(&self) {
        self.pre_gate_entered.store(false, Ordering::SeqCst);
        self.pre_gate_release.store(false, Ordering::SeqCst);
        self.pre_gate_armed.store(true, Ordering::SeqCst);
        std::fs::write(&self.mode_file, "normal").unwrap();
    }

    fn wait_until_pre_gate_paused(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while !self.pre_gate_entered.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "mock agent-desktop did not reach pre-gate pause");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn release_pre_gate_pause(&self) {
        self.pre_gate_release.store(true, Ordering::SeqCst);
        self.pre_gate_armed.store(false, Ordering::SeqCst);
    }

    fn arm_held_input(&self) {
        self.simulate_cleanup_failure.store(false, Ordering::SeqCst);
        self.pre_gate_armed.store(false, Ordering::SeqCst);
        let _ = std::fs::remove_file(&self.started_file);
        let _ = std::fs::remove_file(&self.pids_file);
        let _ = std::fs::remove_file(&self.held_events_log);
        std::fs::write(&self.mode_file, "held_input").unwrap();
    }

    fn wait_until_held_input_active(&self, timeout: Duration) {
        self.wait_until_blocked(timeout);
    }

    fn emitted_held_input_events(&self) -> usize {
        std::fs::read_to_string(&self.held_events_log).map(|s| s.lines().count()).unwrap_or(0)
    }

    fn arm_unreapable(&self) {
        self.pre_gate_armed.store(false, Ordering::SeqCst);
        let _ = std::fs::remove_file(&self.started_file);
        let _ = std::fs::remove_file(&self.pids_file);
        self.simulate_cleanup_failure.store(true, Ordering::SeqCst);
        std::fs::write(&self.mode_file, "block").unwrap();
    }

    fn disarm_unreapable(&self) {
        self.simulate_cleanup_failure.store(false, Ordering::SeqCst);
        self.set_normal();
    }

    fn arm_late_completion(&self) {
        self.pre_gate_armed.store(false, Ordering::SeqCst);
        let _ = std::fs::remove_file(&self.started_file);
        let _ = std::fs::remove_file(&self.late_release_file);
        std::fs::write(&self.mode_file, "late").unwrap();
    }

    fn wait_until_late_started(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while !self.started_file.exists() {
            assert!(Instant::now() < deadline, "late mock op did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn release_late_completion(&self) {
        std::fs::write(&self.late_release_file, "go").unwrap();
    }

    fn max_concurrent(&self) -> usize {
        self.adapter.max_concurrent.load(Ordering::SeqCst)
    }

    fn total_invocations(&self) -> usize {
        // Count actual subprocess executions recorded by line 1 of the mock script!
        std::fs::read_to_string(&self.adapter.argv_log).map(|s| s.lines().count()).unwrap_or(0)
    }

    fn zero_descendants_probe(&self) -> Arc<dyn Fn() -> bool + Send + Sync> {
        let pids_file = self.pids_file.clone();
        Arc::new(move || {
            let Ok(text) = std::fs::read_to_string(&pids_file) else {
                return false;
            };
            let mut saw_any = false;
            for pid_str in text.split_whitespace() {
                let Ok(pid) = pid_str.parse::<u32>() else {
                    return false;
                };
                saw_any = true;
                if cf_process::identity::of(pid).is_some() {
                    return false;
                }
            }
            saw_any
        })
    }

    fn assert_zero_surviving_descendants(&self) {
        if let Ok(text) = std::fs::read_to_string(&self.pids_file) {
            for pid_str in text.split_whitespace() {
                let pid: u32 = pid_str.parse().unwrap();
                assert!(
                    cf_process::identity::of(pid).is_none(),
                    "owned desktop child/grandchild PID {pid} survived teardown!"
                );
            }
        }
    }

    fn assert_stdin_set_text_and_no_argv_secret(&self, expected_secret: &str) {
        let stdin_got = std::fs::read_to_string(&self.stdin_log).unwrap();
        assert_eq!(stdin_got, expected_secret, "SetText payload must arrive strictly via stdin");
        let argv_got = std::fs::read_to_string(&self.argv_log).unwrap();
        assert!(!argv_got.contains(expected_secret), "SetText payload MUST NEVER appear in argv: {argv_got}");
        assert!(argv_got.contains("snapshot --window-id w-101"), "snapshot --window-id arg missing: {argv_got}");
        assert!(
            argv_got.contains("set-value @helper-snap-2:e2 --stdin"),
            "qualified set-value --stdin arg missing: {argv_got}"
        );
        let env_got = std::fs::read_to_string(&self.env_log).unwrap();
        assert!(env_got.contains("DO_NOT_TRACK=1"), "child env missing DO_NOT_TRACK=1");
        assert!(env_got.contains("AGENT_DESKTOP_HOME="), "child env missing AGENT_DESKTOP_HOME");
        assert!(!env_got.contains("CF4_SECRET_LEAK"), "CF4_* secret leaked into child env");
        assert!(!env_got.contains("ANTHROPIC_API_KEY"), "API key leaked into child env");
        assert!(!env_got.contains("HTTP_PROXY"), "proxy var leaked into child env");
    }

    fn assert_no_legacy_or_prompting_cli_calls(&self) {
        if let Ok(argv_got) = std::fs::read_to_string(&self.argv_log) {
            for line in argv_got.lines() {
                assert!(!line.split_whitespace().any(|w| w == "--json"), "unexpected legacy --json flag: {line}");
                assert!(
                    !line.split_whitespace().any(|w| w == "cf4-self-test" || w == "permissions"),
                    "unexpected legacy/prompting subcommand: {line}"
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Shared Contract & Resilience Suite (`eval-bcu-05` §Remaining proof gates #1)
// ---------------------------------------------------------------------------

fn make_ctx(
    project_id: i64,
    slug: &str,
    member_id: i64,
    member: &str,
    run_gen: i64,
    turn_epoch: u64,
) -> DesktopCallContext {
    DesktopCallContext {
        project_id,
        project_incarnation: project_id as u64,
        project_slug: slug.to_owned(),
        member_id,
        member_name: member.to_owned(),
        task_db_id: Some(1),
        task_label: Some("T-1".to_owned()),
        run_gen,
        turn_epoch,
        blind_task: false,
        revalidate: Arc::new(|| Ok(())),
    }
}

struct ServiceSpec<'a> {
    tmp: &'a tempfile::TempDir,
    adapter: Arc<dyn Desktop>,
    env: &'a Env,
    lock_path: &'a Path,
    state_subdir: &'a str,
    host_id: &'a str,
    boot_id: &'a str,
    host_label: &'a str,
    op_timeout: Duration,
    teardown_timeout: Duration,
}

fn build_service(spec: ServiceSpec<'_>) -> Arc<DesktopService> {
    let mgr = Arc::new(DesktopLeaseManager::with_config(DesktopLeaseConfig {
        min_supervise_ttl_ms: 100,
        max_supervise_ttl_ms: 30_000,
        queue_wait: Duration::from_secs(5),
        op_timeout: spec.op_timeout,
        teardown_timeout: spec.teardown_timeout,
        recovery_wait: Duration::from_millis(250),
        session_lock: Some(DesktopSessionLock::at(spec.lock_path)),
    }));
    let svc = Arc::new(DesktopService::with_adapter_and_controller(
        spec.adapter,
        Arc::new(DesktopLeaseController::with_manager(mgr)),
    ));
    svc.seed_identity(spec.host_id, spec.boot_id, spec.host_label);
    svc.seed_host_env(spec.env);
    svc.set_state_root(spec.tmp.path().join(spec.state_subdir));
    svc
}

/// Inspects apps -> windows -> window tree and returns `(window_handle, button_handle, text_handle, scroll_handle)`.
async fn discover_handles(
    svc: &Arc<DesktopService>,
    ctx_maker: impl Fn() -> DesktopCallContext,
) -> (String, String, String, String) {
    let apps = svc.execute_desktop_run(ctx_maker(), DesktopOp::ListApps).await.unwrap();
    assert!(apps.ok, "ListApps failed: {apps:?}");
    assert_eq!(apps.apps.len(), 1);
    let app_handle = apps.apps[0].handle.clone();

    let wins = svc.execute_desktop_run(ctx_maker(), DesktopOp::ListWindows { app: Some(app_handle) }).await.unwrap();
    assert!(wins.ok, "ListWindows failed: {wins:?}");
    assert_eq!(wins.windows.len(), 1);
    let win_handle = wins.windows[0].handle.clone();

    let tree = svc
        .execute_desktop_run(
            ctx_maker(),
            DesktopOp::InspectWindow {
                window_handle: win_handle.clone(),
                max_depth: Some(6),
                max_nodes: Some(64),
                root_handle: None,
                surface: None,
            },
        )
        .await
        .unwrap();
    assert!(tree.ok, "InspectWindow failed: {tree:?}");

    // Negative guard: password & protected fields MUST be redacted (`value == None`, zero secret in reply).
    let encoded = serde_json::to_string(&tree).unwrap();
    assert!(!encoded.contains(SECRET_PASSWORD_CANARY), "password field leaked into reply: {encoded}");
    assert!(!encoded.contains(SECRET_PROTECTED_CANARY), "protected field leaked into reply: {encoded}");

    let root = tree.root.expect("expected root node");
    assert_eq!(root.children.len(), 5);
    assert_eq!(root.children[1].value.as_deref(), Some("visible-note"));
    assert_eq!(root.children[2].value, None, "password field must have value = None");
    assert_eq!(root.children[3].value, None, "masked/protected field must have value = None");

    (win_handle, root.children[0].handle.clone(), root.children[1].handle.clone(), root.children[4].handle.clone())
}

async fn run_shared_desktop_contract_suite(backend: &dyn ContractBackend) {
    let tmp = tempfile::tempdir().unwrap();
    let shared_lock = tmp.path().join("shared-physical-session.lock");
    let env = backend.env_with_lock(&shared_lock);

    let svc = build_service(ServiceSpec {
        tmp: &tmp,
        adapter: backend.adapter(),
        env: &env,
        lock_path: &shared_lock,
        state_subdir: "state-home-a",
        host_id: "host-a",
        boot_id: "boot-a",
        host_label: "Mac-A",
        op_timeout: Duration::from_secs(5),
        teardown_timeout: Duration::from_secs(2),
    });
    let mut events_rx = svc.subscribe();
    let collected_events: Arc<Mutex<Vec<DesktopLeaseSnapshot>>> = Arc::new(Mutex::new(Vec::new()));
    let events_sink = Arc::clone(&collected_events);
    let event_collector = tokio::spawn(async move {
        while let Ok(snap) = events_rx.recv().await {
            events_sink.lock().unwrap().push(snap);
        }
    });

    // -----------------------------------------------------------------------
    // 1. Negative guard: `probe()` MUST NEVER spawn any subprocess, and
    //    `self_test_in_env` verifies the manifest-checked binary via `version`!
    // -----------------------------------------------------------------------
    let readiness = svc.probe_in_env(&env, "host-a", "Mac-A");
    assert!(readiness.engine_available && readiness.semantic_supported);
    assert_eq!(backend.total_invocations(), 0, "probe() must execute zero subprocesses");
    let self_tested = svc.self_test_in_env(&env, "host-a", "Mac-A").expect("reviewed helper self-test must pass");
    assert!(self_tested.engine_available && self_tested.semantic_supported);
    assert_eq!(self_tested.evidence_level, "self-test");
    assert!(self_tested.engine_version.is_some(), "self_test must capture engine_version");
    backend.assert_no_legacy_or_prompting_cli_calls();

    // -----------------------------------------------------------------------
    // 2. End-to-end typed ops + password redaction + stdin-only SetText +
    //    per-window snapshot invalidation (`@e1` reuse) + forged/wrong-kind/cross-lease refusal.
    // -----------------------------------------------------------------------
    backend.set_normal();
    svc.controller().supervise_arm(1, Some("host-a"), Some("boot-a"), Some(15_000)).unwrap();

    let (win_h, btn_h, old_text, _) = discover_handles(&svc, || make_ctx(1, "alpha", 10, "w1", 1, 0)).await;

    let inv = svc
        .execute_desktop_run(
            make_ctx(1, "alpha", 10, "w1", 1, 0),
            DesktopOp::InvokeControl { element_handle: btn_h.clone() },
        )
        .await
        .unwrap();
    assert!(inv.ok && inv.disposition == DesktopActionDisposition::DeliveredVerified);

    let after_invoke = backend.total_invocations();
    let stale = svc
        .execute_desktop_run(
            make_ctx(1, "alpha", 10, "w1", 1, 0),
            DesktopOp::SetText { element_handle: old_text, text: "stale".into(), mode: DesktopTextMode::Replace },
        )
        .await
        .unwrap();
    assert_eq!(stale.error_code, Some(DesktopErrorCode::StaleTarget));
    assert_eq!(backend.total_invocations(), after_invoke);
    let (_, _, text_h, _) = discover_handles(&svc, || make_ctx(1, "alpha", 10, "w1", 1, 0)).await;
    let typed = svc
        .execute_desktop_run(
            make_ctx(1, "alpha", 10, "w1", 1, 0),
            DesktopOp::SetText {
                element_handle: text_h.clone(),
                text: SECRET_SETTEXT_CANARY.to_owned(),
                mode: DesktopTextMode::Replace,
            },
        )
        .await
        .unwrap();
    assert!(typed.ok && typed.disposition == DesktopActionDisposition::DeliveredVerified);
    let typed_json = serde_json::to_string(&typed).unwrap();
    assert!(!typed_json.contains(SECRET_SETTEXT_CANARY), "SetText secret must never echo into reply");
    backend.assert_stdin_set_text_and_no_argv_secret(SECRET_SETTEXT_CANARY);

    let (_, _, _, scroll_h) = discover_handles(&svc, || make_ctx(1, "alpha", 10, "w1", 1, 0)).await;
    let before_scroll = backend.total_invocations();
    let scrolled = svc
        .execute_desktop_run(
            make_ctx(1, "alpha", 10, "w1", 1, 0),
            DesktopOp::Scroll { element_handle: scroll_h, direction: DesktopScrollDirection::Down, amount: Some(3) },
        )
        .await
        .unwrap();
    if matches!(readiness.session_class.as_str(), "linux-x11" | "linux-wayland") {
        assert!(!scrolled.ok);
        assert_eq!(scrolled.error_code, Some(DesktopErrorCode::Unsupported));
        assert_eq!(scrolled.disposition, DesktopActionDisposition::NotDelivered);
        assert_eq!(backend.total_invocations(), before_scroll, "unsupported scroll started a helper");
    } else {
        assert!(scrolled.ok && scrolled.disposition == DesktopActionDisposition::DeliveredVerified);
    }

    // Blocker #12: a SECOND `InspectWindow` on the SAME window within the SAME lease reusing `@e1`
    // MUST immediately invalidate the prior snapshot's `btn_h` (`StaleTarget`, `NotDelivered`,
    // zero worker spawn!) while the fresh snapshot's handle succeeds!
    let (_, btn_h, _, _) = discover_handles(&svc, || make_ctx(1, "alpha", 10, "w1", 1, 0)).await;
    let snap2 = svc
        .execute_desktop_run(
            make_ctx(1, "alpha", 10, "w1", 1, 0),
            DesktopOp::InspectWindow {
                window_handle: win_h.clone(),
                max_depth: Some(6),
                max_nodes: Some(64),
                root_handle: None,
                surface: None,
            },
        )
        .await
        .unwrap();
    assert!(snap2.ok);
    let btn_h_snap2 = snap2.root.unwrap().children[0].handle.clone();
    assert_ne!(btn_h, btn_h_snap2);

    let calls_before_stale_snap = backend.total_invocations();
    let stale_snap = svc
        .execute_desktop_run(
            make_ctx(1, "alpha", 10, "w1", 1, 0),
            DesktopOp::InvokeControl { element_handle: btn_h.clone() },
        )
        .await
        .unwrap();
    assert!(!stale_snap.ok);
    assert_eq!(stale_snap.error_code, Some(DesktopErrorCode::StaleTarget));
    assert_eq!(stale_snap.disposition, DesktopActionDisposition::NotDelivered);
    assert_eq!(
        backend.total_invocations(),
        calls_before_stale_snap,
        "superseded snapshot handle must fail closed BEFORE spawning worker"
    );

    let fresh_snap_ok = svc
        .execute_desktop_run(
            make_ctx(1, "alpha", 10, "w1", 1, 0),
            DesktopOp::InvokeControl { element_handle: btn_h_snap2.clone() },
        )
        .await
        .unwrap();
    assert!(fresh_snap_ok.ok && fresh_snap_ok.disposition == DesktopActionDisposition::DeliveredVerified);

    // Forged raw ref & wrong-kind handle refused with StaleTarget (NotDelivered) BEFORE spawn!
    let calls_before_forged = backend.total_invocations();
    for bad_op in [
        DesktopOp::InvokeControl { element_handle: "@e1".into() },
        DesktopOp::InvokeControl { element_handle: "cfel_9999_deadbeef".into() },
        DesktopOp::InvokeControl { element_handle: win_h.clone() },
        DesktopOp::InspectWindow {
            window_handle: btn_h_snap2.clone(),
            max_depth: None,
            max_nodes: None,
            root_handle: None,
            surface: None,
        },
    ] {
        let bad = svc.execute_desktop_run(make_ctx(1, "alpha", 10, "w1", 1, 0), bad_op).await.unwrap();
        assert!(!bad.ok);
        assert_eq!(bad.error_code, Some(DesktopErrorCode::StaleTarget));
        assert_eq!(bad.disposition, DesktopActionDisposition::NotDelivered);
    }
    assert_eq!(backend.total_invocations(), calls_before_forged, "forged handles must fail closed before child spawn");

    // Oversized tree reply is strictly bounded well under 1 MiB (MAX_FRAME_BYTES).
    backend.set_oversized_tree();
    let big = svc
        .execute_desktop_run(
            make_ctx(1, "alpha", 10, "w1", 1, 0),
            DesktopOp::InspectWindow {
                window_handle: win_h.clone(),
                max_depth: Some(8),
                max_nodes: Some(500),
                root_handle: None,
                surface: None,
            },
        )
        .await
        .unwrap();
    assert!(big.ok);
    assert!(big.truncated, "oversized reply must mark truncated=true");
    let big_bytes = serde_json::to_vec(&big).unwrap().len();
    const _: () = assert!(MAX_DESKTOP_REPLY_BYTES < MAX_FRAME_BYTES);
    assert!(big_bytes <= MAX_DESKTOP_REPLY_BYTES, "reply exceeded bound: {big_bytes}");
    backend.set_normal();

    // Release lease 1 -> acquire lease 2 -> handle from lease 1 MUST fail closed with StaleTarget!
    let _ = svc.handle_call_async(make_ctx(1, "alpha", 10, "w1", 1, 0), BoardCall::DesktopDone).await.unwrap();
    let stale_cross_lease = svc
        .execute_desktop_run(
            make_ctx(1, "alpha", 10, "w1", 1, 0),
            DesktopOp::InvokeControl { element_handle: btn_h_snap2 },
        )
        .await
        .unwrap();
    assert!(!stale_cross_lease.ok);
    assert_eq!(stale_cross_lease.error_code, Some(DesktopErrorCode::StaleTarget));
    assert_eq!(stale_cross_lease.disposition, DesktopActionDisposition::NotDelivered);
    let _ = svc.handle_call_async(make_ctx(1, "alpha", 10, "w1", 1, 0), BoardCall::DesktopDone).await.unwrap();

    // -----------------------------------------------------------------------
    // 3. Two same-member concurrent operations -> strictly serialized (`max_concurrent == 1`).
    // -----------------------------------------------------------------------
    let (r1, r2) = tokio::join!(
        svc.execute_desktop_run(make_ctx(1, "alpha", 10, "w1", 1, 0), DesktopOp::ListApps),
        svc.execute_desktop_run(make_ctx(1, "alpha", 10, "w1", 1, 0), DesktopOp::ListWindows { app: None }),
    );
    assert!(r1.unwrap().ok);
    assert!(r2.unwrap().ok);
    assert_eq!(backend.max_concurrent(), 1, "same-member concurrent ops must never overlap");
    let _ = svc.handle_call_async(make_ctx(1, "alpha", 10, "w1", 1, 0), BoardCall::DesktopDone).await.unwrap();

    // -----------------------------------------------------------------------
    // 4. Two concurrent projects + two separate host homes sharing one `CF4_DESKTOP_LOCK_PATH`:
    //    ExternalBusy with verifiable owner metadata -> clean handoff after release.
    // -----------------------------------------------------------------------
    let svc_home_b = build_service(ServiceSpec {
        tmp: &tmp,
        adapter: backend.adapter(),
        env: &env,
        lock_path: &shared_lock,
        state_subdir: "state-home-b",
        host_id: "host-b",
        boot_id: "boot-b",
        host_label: "Mac-B",
        op_timeout: Duration::from_secs(5),
        teardown_timeout: Duration::from_secs(2),
    });
    svc_home_b.controller().supervise_arm(2, Some("host-b"), Some("boot-b"), Some(15_000)).unwrap();

    let a_ok = svc.execute_desktop_run(make_ctx(1, "alpha", 10, "w1", 1, 0), DesktopOp::ListApps).await.unwrap();
    assert!(a_ok.ok);

    let snap_b = svc_home_b.snapshot();
    assert_eq!(snap_b.state, DesktopLeaseState::ExternalBusy);
    let owner_meta = snap_b.holder.as_ref().expect("ExternalBusy must surface verifiable owner metadata");
    assert_eq!(owner_meta.project_slug, "alpha");
    assert_eq!(owner_meta.member, "w1");
    let busy_b =
        svc_home_b.execute_desktop_run(make_ctx(2, "beta", 20, "w2", 1, 0), DesktopOp::ListApps).await.unwrap();
    assert!(!busy_b.ok);
    assert_eq!(busy_b.error_code, Some(DesktopErrorCode::Busy));
    assert_eq!(busy_b.disposition, DesktopActionDisposition::NotDelivered);

    // Release Home A -> clean handoff to Home B!
    let _ = svc.handle_call_async(make_ctx(1, "alpha", 10, "w1", 1, 0), BoardCall::DesktopDone).await.unwrap();
    assert_eq!(svc_home_b.snapshot().state, DesktopLeaseState::Idle);
    let b_ok = svc_home_b.execute_desktop_run(make_ctx(2, "beta", 20, "w2", 1, 0), DesktopOp::ListApps).await.unwrap();
    assert!(b_ok.ok);
    let _ = svc_home_b.handle_call_async(make_ctx(2, "beta", 20, "w2", 1, 0), BoardCall::DesktopDone).await.unwrap();
    assert_eq!(DesktopSessionLock::at(&shared_lock).probe(), SessionLockProbe::Free);

    // -----------------------------------------------------------------------
    // 5. Proof Gap #1 (Blocker #16): TRUE lost-reply / waiter cancellation AT promotion handoff
    //    + backup/run-generation replacement revoking stale run before dispatch!
    // -----------------------------------------------------------------------
    // Member 1 holds lease.
    let hold_ok = svc.execute_desktop_run(make_ctx(1, "alpha", 10, "w1", 1, 0), DesktopOp::ListApps).await.unwrap();
    assert!(hold_ok.ok);

    // Queue Waiter 2 (`stale_run_gen=1` superseded right before promotion).
    let stale_run_allowed = Arc::new(AtomicBool::new(true));
    let stale_flag = Arc::clone(&stale_run_allowed);
    let mut stale_ctx = make_ctx(2, "beta", 20, "w2", 1, 0);
    stale_ctx.revalidate = Arc::new(move || {
        if stale_flag.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(BoardError::Refused("stale run_gen 1 superseded by backup run_gen 2".to_owned()))
        }
    });
    let svc_stale = Arc::clone(&svc);
    let stale_task = tokio::spawn(async move { svc_stale.execute_desktop_run(stale_ctx, DesktopOp::ListApps).await });
    tokio::time::sleep(Duration::from_millis(20)).await;

    // Queue Waiter 3 directly via `acquire_op_slot` polled ONCE so its future stays pending in the
    // queue, allowing us to drop Waiter 3's receiver STRICTLY AFTER `promote_next` has promoted it!
    let ctrl_for_lost = Arc::clone(svc.controller());
    let mut lost_promo_fut = Box::pin(async move {
        ctrl_for_lost
            .acquire_op_slot(LeaseAcquireRequest {
                host_id: "host-a".into(),
                host_label: "Mac-A".into(),
                session_label: Some("Aqua".into()),
                project_id: 3,
                project_incarnation: 3,
                project_slug: "gamma".into(),
                member_id: 30,
                member: "w3-lost-at-promo".into(),
                task_db_id: Some(1),
                task_id: Some("T-1".into()),
                run_gen: 1,
                turn_epoch: 0,
                action_mode: Some("listApps".into()),
                ttl_ms: None,
            })
            .await
    });
    {
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        assert!(matches!(Pin::as_mut(&mut lost_promo_fut).poll(&mut cx), Poll::Pending));
    }

    // Queue Waiter 4 (valid backup run_gen=2) behind Waiter 3.
    let svc_valid = Arc::clone(&svc);
    let valid_task = tokio::spawn(async move {
        svc_valid.execute_desktop_run(make_ctx(2, "beta", 20, "w2", 2, 0), DesktopOp::ListApps).await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(svc.snapshot().queue.len(), 3);

    // Trigger promotion: Waiter 2 fails pre-dispatch revalidation and aborts its newly promoted
    // slot -> `promote_next` IMMEDIATELY promotes Waiter 3 (`w3-lost-at-promo`) into `active`!
    let calls_before_promo = backend.total_invocations();
    stale_run_allowed.store(false, Ordering::SeqCst);
    let _ = svc.handle_call_async(make_ctx(1, "alpha", 10, "w1", 1, 0), BoardCall::DesktopDone).await.unwrap();

    assert!(matches!(stale_task.await.unwrap(), Err(BoardError::Refused(_))), "stale run must fail before dispatch");
    // Wait until Waiter 3 HAS actually been promoted as active holder while its future was NEVER polled!
    let promo_deadline = Instant::now() + Duration::from_secs(2);
    while svc.snapshot().holder.as_ref().map(|h| h.member.as_str()) != Some("w3-lost-at-promo") {
        assert!(Instant::now() < promo_deadline, "Waiter 3 never reached promoted handoff state");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // NOW drop Waiter 3's future WITHOUT polling its promoted slot (true lost grant / cancellation
    // AT promotion handoff)! `CrossWaiterGuard::drop` MUST reclaim the abandoned grant immediately
    // and promote Waiter 4 behind it!
    drop(lost_promo_fut);

    let valid_res = tokio::time::timeout(Duration::from_secs(3), valid_task).await.unwrap().unwrap().unwrap();
    assert!(valid_res.ok, "Waiter 4 behind abandoned promotion must succeed immediately: {valid_res:?}");
    assert_eq!(
        backend.total_invocations(),
        calls_before_promo + 1,
        "only the valid Waiter 4 should invoke the backend"
    );

    // Also prove lost wire reply after `DesktopRun` completion immediately reclaims the unobserved hold!
    let outcome = svc
        .handle_call_with_disconnect(
            make_ctx(2, "beta", 20, "w2", 2, 0),
            BoardCall::DesktopRun { op: DesktopOp::ListApps },
            None,
        )
        .await
        .unwrap();
    let hold_ref = outcome.hold.expect("successful DesktopRun must return DesktopHoldRef");
    assert!(
        svc.controller().revoke_unobserved_lease(&hold_ref.lease_id, hold_ref.lease_generation, "lost reply").await
    );
    assert_eq!(svc.snapshot().state, DesktopLeaseState::Idle);
    assert_eq!(DesktopSessionLock::at(&shared_lock).probe(), SessionLockProbe::Free);

    // -----------------------------------------------------------------------
    // 6. Proof Gap #2 (Blocker #16): TRUE Stop racing spawn!
    //    6a. Pre-gate Stop racing spawn -> worker NEVER executes, mutating op returns `NotDelivered`!
    //    6b. Post-gate Stop while child + SIGTERM-ignoring grandchild execute -> immediate kill + `Unknown`!
    // -----------------------------------------------------------------------
    let (_w_pre, btn_pre, _t_pre, _s_pre) = discover_handles(&svc, || make_ctx(1, "alpha", 10, "w1", 3, 0)).await;
    backend.arm_pre_gate_pause();
    let calls_before_pre_gate = backend.total_invocations();

    let svc_pre_gate = Arc::clone(&svc);
    let pre_gate_task = tokio::spawn(async move {
        svc_pre_gate
            .execute_desktop_run(
                make_ctx(1, "alpha", 10, "w1", 3, 0),
                DesktopOp::InvokeControl { element_handle: btn_pre },
            )
            .await
    });
    backend.wait_until_pre_gate_paused(Duration::from_secs(3));
    // Trigger human Stop RIGHT WHILE spawn is paused at the pre-release start-gate!
    let pre_stop_rev = svc.controller().begin_force_stop(Some("host-a"), Some("boot-a")).unwrap();
    backend.release_pre_gate_pause();
    assert!(pre_stop_rev.wait().await, "pre-gate Stop must confirm clean abort");

    let pre_gate_reply = pre_gate_task.await.unwrap().unwrap();
    assert!(!pre_gate_reply.ok);
    assert_eq!(pre_gate_reply.error_code, Some(DesktopErrorCode::Revoked));
    assert_eq!(
        pre_gate_reply.disposition,
        DesktopActionDisposition::NotDelivered,
        "pre-gate Stop before execve/resume MUST guarantee NotDelivered even for mutating InvokeControl!"
    );
    assert_eq!(
        backend.total_invocations(),
        calls_before_pre_gate,
        "pre-gate cancelled worker MUST NEVER execute a single line!"
    );
    assert_eq!(svc.snapshot().state, DesktopLeaseState::StoppedLatched);
    assert_eq!(DesktopSessionLock::at(&shared_lock).probe(), SessionLockProbe::Free);

    // 6b. Post-gate Stop while hanging child WITH SIGTERM-ignoring grandchild is executing
    //     + timing measurement + same-turn reentry blocked EVEN AFTER explicit re-arm!
    backend.set_normal();
    svc.controller().supervise_arm(1, Some("host-a"), Some("boot-a"), Some(15_000)).unwrap();
    let (_w2, btn_h2, _t2, _s2) = discover_handles(&svc, || make_ctx(1, "alpha", 10, "w1", 3, 1)).await;
    let _cleanup_guard = backend.arm_blocking();

    let svc_hang = Arc::clone(&svc);
    let hang_task = tokio::spawn(async move {
        svc_hang
            .execute_desktop_run(
                make_ctx(1, "alpha", 10, "w1", 3, 1),
                DesktopOp::InvokeControl { element_handle: btn_h2 },
            )
            .await
    });
    backend.wait_until_blocked(Duration::from_secs(3));

    let stop_started = Instant::now();
    let (received, completed, ack_snap) =
        svc.controller().force_stop_async(Some("host-a"), Some("boot-a")).await.unwrap();
    let stop_elapsed = stop_started.elapsed();

    assert!(received && completed, "immediate Stop must confirm teardown completion");
    assert_eq!(ack_snap.state, DesktopLeaseState::StoppedLatched);
    assert!(stop_elapsed < Duration::from_secs(1), "Stop -> exit -> StoppedLatched took too long: {stop_elapsed:?}");
    backend.assert_zero_surviving_descendants();
    assert_eq!(DesktopSessionLock::at(&shared_lock).probe(), SessionLockProbe::Free);

    let hang_reply = hang_task.await.unwrap().unwrap();
    assert!(!hang_reply.ok);
    assert_eq!(hang_reply.error_code, Some(DesktopErrorCode::Revoked));
    assert_eq!(hang_reply.disposition, DesktopActionDisposition::Unknown, "interrupted mutation must report Unknown");

    // Same-turn human Stop blocks reentry EVEN AFTER explicit re-arm!
    backend.set_normal();
    svc.controller().supervise_arm(1, Some("host-a"), Some("boot-a"), Some(15_000)).unwrap();
    let calls_before_reentry = backend.total_invocations();
    let blocked_reentry =
        svc.execute_desktop_run(make_ctx(1, "alpha", 10, "w1", 3, 1), DesktopOp::ListApps).await.unwrap();
    assert!(!blocked_reentry.ok);
    assert_eq!(blocked_reentry.error_code, Some(DesktopErrorCode::Revoked));
    assert_eq!(blocked_reentry.disposition, DesktopActionDisposition::NotDelivered);
    assert_eq!(backend.total_invocations(), calls_before_reentry, "same-turn reentry must never spawn worker");

    // New turn (`turn_epoch: 2`) succeeds cleanly!
    let next_turn_ok =
        svc.execute_desktop_run(make_ctx(1, "alpha", 10, "w1", 3, 2), DesktopOp::ListApps).await.unwrap();
    assert!(next_turn_ok.ok);
    let _ = svc.handle_call_async(make_ctx(1, "alpha", 10, "w1", 3, 2), BoardCall::DesktopDone).await.unwrap();

    // -----------------------------------------------------------------------
    // 7. Proof Gap #4 (Blocker #16): Held-input / blocked >128 KiB stdin `SetText` cancel race
    //    + ZERO stray events emitted after fencing + Activation/rollback drain test!
    // -----------------------------------------------------------------------
    let (_wh, _bh, text_held, _sh) = discover_handles(&svc, || make_ctx(1, "alpha", 10, "w1", 4, 0)).await;
    backend.arm_held_input();
    let large_payload = "X".repeat(192 * 1024); // > 64 KiB OS pipe buffer!
    let svc_held = Arc::clone(&svc);
    let held_task = tokio::spawn(async move {
        svc_held
            .execute_desktop_run(
                make_ctx(1, "alpha", 10, "w1", 4, 0),
                DesktopOp::SetText { element_handle: text_held, text: large_payload, mode: DesktopTextMode::Replace },
            )
            .await
    });
    backend.wait_until_held_input_active(Duration::from_secs(3));
    assert!(matches!(DesktopSessionLock::at(&shared_lock).probe(), SessionLockProbe::ExternalBusy(_)));
    let events_at_fence = backend.emitted_held_input_events();
    assert!(events_at_fence >= 1);

    // Proof Gap #4 (Blocker #2/#16): Verify STRICT ordering right BEFORE the OS session lock is
    // dropped on Stop retirement: held-input worker & grandchild MUST already be completely
    // released WHILE the OS lock is still held!
    let pre_unlock_checked = Arc::new(AtomicBool::new(false));
    let pre_unlock_lock_held = Arc::new(AtomicBool::new(false));
    let pre_unlock_workers_dead = Arc::new(AtomicBool::new(false));
    {
        let checked = Arc::clone(&pre_unlock_checked);
        let lock_held = Arc::clone(&pre_unlock_lock_held);
        let workers_dead = Arc::clone(&pre_unlock_workers_dead);
        let lock_probe = shared_lock.clone();
        let zero_descendants = backend.zero_descendants_probe();
        svc.controller().set_before_os_unlock_hook(Some(Arc::new(move || {
            lock_held.store(
                matches!(DesktopSessionLock::at(&lock_probe).probe(), SessionLockProbe::ExternalBusy(_)),
                Ordering::SeqCst,
            );
            workers_dead.store(zero_descendants(), Ordering::SeqCst);
            checked.store(true, Ordering::SeqCst);
        })));
    }

    // Human Stop must cancel & kill IMMEDIATELY even while 192 KiB stdin write is blocked!
    // Start counting worker events strictly from the ACTUAL Stop fence point (`begin_force_stop`,
    // BEFORE teardown completes — capturing any event emitted during teardown!).
    let held_stop_start = Instant::now();
    let held_stop_rev = svc.controller().begin_force_stop(Some("host-a"), Some("boot-a")).unwrap();
    let h_comp = held_stop_rev.wait().await;
    svc.controller().set_before_os_unlock_hook(None);
    let h_snap = svc.snapshot();

    assert!(h_comp);
    assert_eq!(h_snap.state, DesktopLeaseState::StoppedLatched);
    assert!(pre_unlock_checked.load(Ordering::SeqCst), "pre-OS-unlock hook must have fired on Stop retirement");
    assert!(pre_unlock_lock_held.load(Ordering::SeqCst), "OS session lock must STILL be held until teardown finishes");
    assert!(
        pre_unlock_workers_dead.load(Ordering::SeqCst),
        "held-input worker and grandchild MUST be completely dead/released BEFORE OS session lock is dropped!"
    );
    assert_eq!(DesktopSessionLock::at(&shared_lock).probe(), SessionLockProbe::Free);
    assert!(
        held_stop_start.elapsed() < Duration::from_millis(900),
        "Stop while stdin blocked took too long: {:?}",
        held_stop_start.elapsed()
    );
    backend.assert_zero_surviving_descendants();

    // Zero stray input events MUST be emitted during teardown OR after fencing!
    assert_eq!(
        backend.emitted_held_input_events(),
        events_at_fence,
        "stray input events were emitted DURING Stop teardown!"
    );
    tokio::time::sleep(Duration::from_millis(220)).await;
    assert_eq!(
        backend.emitted_held_input_events(),
        events_at_fence,
        "stray input events were emitted AFTER Stop fencing!"
    );

    let held_reply = held_task.await.unwrap().unwrap();
    assert!(!held_reply.ok);
    assert_eq!(held_reply.error_code, Some(DesktopErrorCode::Revoked));
    assert_eq!(held_reply.disposition, DesktopActionDisposition::Unknown);

    // 7b. Activation / rollback drain test: synchronous `fence_run` enters `Stopping` immediately,
    //     rejects queued retries from the rolled-back run with `Revoked + NotDelivered`, drains
    //     to `Idle` with 0 surviving descendants and OS lock `Free`, and admits the replacement
    //     activation cleanly!
    backend.set_normal();
    svc.controller().supervise_arm(1, Some("host-a"), Some("boot-a"), Some(15_000)).unwrap();
    let (_wr, btn_rb, _tr, _sr) = discover_handles(&svc, || make_ctx(1, "alpha", 10, "w1", 20, 0)).await;
    let _rb_guard = backend.arm_blocking();

    let svc_rb = Arc::clone(&svc);
    let rb_task = tokio::spawn(async move {
        svc_rb
            .execute_desktop_run(
                make_ctx(1, "alpha", 10, "w1", 20, 0),
                DesktopOp::InvokeControl { element_handle: btn_rb },
            )
            .await
    });
    backend.wait_until_blocked(Duration::from_secs(3));
    assert!(matches!(DesktopSessionLock::at(&shared_lock).probe(), SessionLockProbe::ExternalBusy(_)));

    // Enqueue a concurrent retry from the same rolled-back run (`run_gen = 20`) while the active
    // worker is running; `fence_run` MUST reject it deterministically with `Revoked + NotDelivered`.
    let svc_rb_retry = Arc::clone(&svc);
    let rb_retry_task = tokio::spawn(async move {
        svc_rb_retry.execute_desktop_run(make_ctx(1, "alpha", 10, "w1", 20, 0), DesktopOp::ListApps).await
    });
    tokio::time::sleep(Duration::from_millis(25)).await;

    // Subscribe BEFORE `fence_run` so the `Stopping` -> `Idle` transition sequence is observed
    // deterministically even when teardown completes in microseconds.
    let mut rb_events = svc.subscribe();

    // Phase 1 (synchronous non-blocking fence during activation rollback).
    let rb_rev = svc.fence_run(10, 20, "activation rollback drain");

    // Phase 2: await rollback drain completion -> 0 descendants, OS lock Free, Idle!
    assert!(rb_rev.wait().await, "activation rollback drain must confirm clean teardown");
    backend.assert_zero_surviving_descendants();
    assert_eq!(svc.snapshot().state, DesktopLeaseState::Idle);
    assert_eq!(DesktopSessionLock::at(&shared_lock).probe(), SessionLockProbe::Free);

    let mut saw_stopping = false;
    let mut saw_idle_after_stopping = false;
    while let Ok(ev) = rb_events.try_recv() {
        if ev.state == DesktopLeaseState::Stopping {
            saw_stopping = true;
        } else if saw_stopping && ev.state == DesktopLeaseState::Idle {
            saw_idle_after_stopping = true;
        }
    }
    assert!(saw_stopping, "fence_run MUST publish Stopping transition before releasing lease");
    assert!(saw_idle_after_stopping, "drain completion MUST publish Idle transition after Stopping");

    let retry_while_draining = rb_retry_task.await.unwrap().unwrap();
    assert!(!retry_while_draining.ok);
    assert_eq!(retry_while_draining.error_code, Some(DesktopErrorCode::Revoked));
    assert_eq!(retry_while_draining.disposition, DesktopActionDisposition::NotDelivered);

    let rb_reply = rb_task.await.unwrap().unwrap();
    assert_eq!(rb_reply.error_code, Some(DesktopErrorCode::Revoked));
    assert_eq!(rb_reply.disposition, DesktopActionDisposition::Unknown);

    // Replacement activation (`run_gen = 21`) succeeds immediately!
    backend.set_normal();
    let repl_ok = svc.execute_desktop_run(make_ctx(1, "alpha", 10, "w1", 21, 0), DesktopOp::ListApps).await.unwrap();
    assert!(repl_ok.ok);
    let _ = svc.handle_call_async(make_ctx(1, "alpha", 10, "w1", 21, 0), BoardCall::DesktopDone).await.unwrap();

    // 7c. Stop while blocked on read-only op (`ListApps`) -> `Revoked` + `NotDelivered`!
    let _g2 = backend.arm_blocking();
    let svc_read = Arc::clone(&svc);
    let read_task = tokio::spawn(async move {
        svc_read.execute_desktop_run(make_ctx(1, "alpha", 10, "w1", 4, 1), DesktopOp::ListApps).await
    });
    backend.wait_until_blocked(Duration::from_secs(3));
    let (r_rec, r_comp, _) = svc.controller().force_stop_async(Some("host-a"), Some("boot-a")).await.unwrap();
    assert!(r_rec && r_comp);
    backend.assert_zero_surviving_descendants();
    let read_reply = read_task.await.unwrap().unwrap();
    assert!(!read_reply.ok);
    assert_eq!(read_reply.error_code, Some(DesktopErrorCode::Revoked));
    assert_eq!(read_reply.disposition, DesktopActionDisposition::NotDelivered);

    // 7d. Late completion after Stop is discarded (NEVER returns ok=true after Stop!).
    svc.controller().supervise_arm(1, Some("host-a"), Some("boot-a"), Some(15_000)).unwrap();
    backend.arm_late_completion();
    let svc_late = Arc::clone(&svc);
    let late_task = tokio::spawn(async move {
        svc_late.execute_desktop_run(make_ctx(1, "alpha", 10, "w1", 5, 0), DesktopOp::ListApps).await
    });
    backend.wait_until_late_started(Duration::from_secs(3));
    let stop_rev = svc.controller().begin_force_stop(Some("host-a"), Some("boot-a")).unwrap();
    backend.release_late_completion();
    assert!(stop_rev.wait().await);
    let late_reply = late_task.await.unwrap().unwrap();
    assert!(!late_reply.ok, "late completion after Stop MUST be discarded: {late_reply:?}");
    assert_eq!(late_reply.error_code, Some(DesktopErrorCode::Revoked));
    backend.set_normal();

    // -----------------------------------------------------------------------
    // 8. Expiry during input (`Timeout`, `Unknown` disposition on mutation, zero replay).
    // -----------------------------------------------------------------------
    let svc_short = build_service(ServiceSpec {
        tmp: &tmp,
        adapter: backend.adapter(),
        env: &env,
        lock_path: &shared_lock,
        state_subdir: "state-short-timeout",
        host_id: "host-short",
        boot_id: "boot-short",
        host_label: "Mac-Short",
        op_timeout: Duration::from_millis(250),
        teardown_timeout: Duration::from_secs(2),
    });
    svc_short.controller().supervise_arm(1, Some("host-short"), Some("boot-short"), Some(15_000)).unwrap();
    let (_ws, _bs, text_h_short, _ss) = discover_handles(&svc_short, || make_ctx(1, "alpha", 10, "w1", 1, 0)).await;
    let _g3 = backend.arm_blocking();
    let calls_before_timeout = backend.total_invocations();
    let timed_out = svc_short
        .execute_desktop_run(
            make_ctx(1, "alpha", 10, "w1", 1, 0),
            DesktopOp::SetText {
                element_handle: text_h_short,
                text: "never-replayed".into(),
                mode: DesktopTextMode::Insert,
            },
        )
        .await
        .unwrap();
    assert!(!timed_out.ok);
    assert_eq!(timed_out.error_code, Some(DesktopErrorCode::Timeout));
    assert_eq!(timed_out.disposition, DesktopActionDisposition::Unknown);
    assert_eq!(backend.total_invocations(), calls_before_timeout + 1, "timeout must NEVER auto-replay");
    backend.assert_zero_surviving_descendants();
    assert_eq!(svc_short.snapshot().state, DesktopLeaseState::Idle);
    assert_eq!(DesktopSessionLock::at(&shared_lock).probe(), SessionLockProbe::Free);
    backend.set_normal();

    // -----------------------------------------------------------------------
    // 9. Project-scoped close (Project A close MUST NOT interrupt Project B!),
    //    member stop, grant replacement (`revoke_run`), capability switch, and shutdown drain.
    // -----------------------------------------------------------------------
    svc.controller().supervise_arm(1, Some("host-a"), Some("boot-a"), Some(15_000)).unwrap();
    let proj_b_ok = svc.execute_desktop_run(make_ctx(2, "beta", 20, "wb", 1, 0), DesktopOp::ListApps).await.unwrap();
    assert!(proj_b_ok.ok);
    assert_eq!(svc.snapshot().holder.unwrap().project_slug, "beta");

    // Closing Project A (project_id=1) MUST NOT interrupt Project B (project_id=2)!
    assert!(svc.revoke_project(1, "closing unrelated project alpha").await);
    assert_eq!(svc.snapshot().state, DesktopLeaseState::Held);
    assert_eq!(svc.snapshot().holder.unwrap().project_slug, "beta");

    // Closing Project B DOES revoke Project B cleanly!
    assert!(svc.revoke_project(2, "closing project beta").await);
    assert_eq!(svc.snapshot().state, DesktopLeaseState::Idle);

    // Member stop revokes active blocking op cleanly.
    let _g4 = backend.arm_blocking();
    let svc_ms = Arc::clone(&svc);
    let ms_task = tokio::spawn(async move {
        svc_ms.execute_desktop_run(make_ctx(1, "alpha", 10, "w1", 6, 0), DesktopOp::ListApps).await
    });
    backend.wait_until_blocked(Duration::from_secs(3));
    assert!(svc.revoke_member(10, None, "member stopped").await);
    backend.assert_zero_surviving_descendants();
    assert_eq!(ms_task.await.unwrap().unwrap().error_code, Some(DesktopErrorCode::Revoked));

    // Grant / run-gen replacement (`revoke_run`) revokes active op cleanly.
    let _g5 = backend.arm_blocking();
    let svc_rr = Arc::clone(&svc);
    let rr_task = tokio::spawn(async move {
        svc_rr.execute_desktop_run(make_ctx(1, "alpha", 10, "w1", 7, 0), DesktopOp::ListApps).await
    });
    backend.wait_until_blocked(Duration::from_secs(3));
    assert!(svc.revoke_run(10, 7, "grant replaced").await);
    backend.assert_zero_surviving_descendants();
    assert_eq!(rr_task.await.unwrap().unwrap().error_code, Some(DesktopErrorCode::Revoked));

    // Capability switch revokes active op and disarms supervision.
    let _g6 = backend.arm_blocking();
    let svc_cap = Arc::clone(&svc);
    let cap_task = tokio::spawn(async move {
        svc_cap.execute_desktop_run(make_ctx(1, "alpha", 10, "w1", 8, 0), DesktopOp::ListApps).await
    });
    backend.wait_until_blocked(Duration::from_secs(3));
    assert!(svc.revoke_capability_change("switched computer_use to native").await);
    backend.assert_zero_surviving_descendants();
    assert!(!svc.snapshot().armed);
    assert_eq!(cap_task.await.unwrap().unwrap().error_code, Some(DesktopErrorCode::Revoked));

    // -----------------------------------------------------------------------
    // 10. `CleanupFailed` (`completed: false`, `cleanup_pending: true`) blocks
    //     further control & re-arm until `reconcile_on_open` confirms cleanup.
    // -----------------------------------------------------------------------
    backend.set_normal();
    svc.controller().supervise_arm(1, Some("host-a"), Some("boot-a"), Some(15_000)).unwrap();
    let (_wc, btn_h_clean, _tc, _sc) = discover_handles(&svc, || make_ctx(1, "alpha", 10, "w1", 9, 0)).await;
    backend.arm_unreapable();

    let svc_unreap = Arc::clone(&svc);
    let unreap_task = tokio::spawn(async move {
        svc_unreap
            .execute_desktop_run(
                make_ctx(1, "alpha", 10, "w1", 9, 0),
                DesktopOp::InvokeControl { element_handle: btn_h_clean },
            )
            .await
    });
    backend.wait_until_blocked(Duration::from_secs(3));
    let (u_rec, u_comp, u_snap) = svc.controller().force_stop_async(Some("host-a"), Some("boot-a")).await.unwrap();
    assert!(u_rec && !u_comp, "unconfirmed cleanup must report completed = false");
    assert_eq!(u_snap.state, DesktopLeaseState::CleanupFailed);
    assert!(u_snap.cleanup_pending);
    let unreap_reply = unreap_task.await.unwrap().unwrap();
    assert_eq!(unreap_reply.error_code, Some(DesktopErrorCode::CleanupPending));
    assert_eq!(unreap_reply.disposition, DesktopActionDisposition::Unknown);

    // Re-arm and new ops are BOTH refused while `cleanup_pending == true`!
    assert!(matches!(
        svc.controller().supervise_arm(2, Some("host-a"), Some("boot-a"), Some(15_000)),
        Err(LeaseError::CleanupPending)
    ));
    let refused_while_dirty =
        svc.execute_desktop_run(make_ctx(1, "alpha", 10, "w1", 10, 0), DesktopOp::ListApps).await.unwrap();
    assert_eq!(refused_while_dirty.error_code, Some(DesktopErrorCode::CleanupPending));

    // Reconcile recovers back to Idle cleanly.
    backend.disarm_unreapable();
    assert!(svc.reconcile_on_open(&env));
    assert_eq!(svc.snapshot().state, DesktopLeaseState::Idle);
    assert!(!svc.snapshot().cleanup_pending);

    // -----------------------------------------------------------------------
    // 11. Host shutdown drain cancels active op cleanly and blocks further admissions.
    // -----------------------------------------------------------------------
    svc.controller().supervise_arm(3, Some("host-a"), Some("boot-a"), Some(15_000)).unwrap();
    let _g7 = backend.arm_blocking();
    let svc_shut = Arc::clone(&svc);
    let shut_task = tokio::spawn(async move {
        svc_shut.execute_desktop_run(make_ctx(1, "alpha", 10, "w1", 11, 0), DesktopOp::ListApps).await
    });
    backend.wait_until_blocked(Duration::from_secs(3));
    assert!(svc.shutdown_drain().await);
    backend.assert_zero_surviving_descendants();
    assert_eq!(shut_task.await.unwrap().unwrap().error_code, Some(DesktopErrorCode::Revoked));
    assert!(matches!(
        svc.controller().supervise_arm(4, Some("host-a"), Some("boot-a"), Some(15_000)),
        Err(LeaseError::ShuttingDown)
    ));

    // -----------------------------------------------------------------------
    // 12. Negative guard: ZERO secret canaries in any broadcast lease event!
    // -----------------------------------------------------------------------
    drop(svc);
    let _ = event_collector.await;
    let all_events_json = serde_json::to_string(&*collected_events.lock().unwrap()).unwrap();
    for secret in [SECRET_PASSWORD_CANARY, SECRET_PROTECTED_CANARY, SECRET_SETTEXT_CANARY] {
        assert!(!all_events_json.contains(secret), "secret {secret} leaked into public lease events!");
    }
    backend.assert_no_legacy_or_prompting_cli_calls();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_desktop_contract_suite_fake_desktop_adapter() {
    let backend = FakeBackend::new();
    run_shared_desktop_contract_suite(&backend).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_desktop_contract_suite_agent_desktop_engine() {
    let backend = MockAgentDesktopBackend::new();
    run_shared_desktop_contract_suite(&backend).await;
}

/// Helper subprocess entry point invoked ONLY by
/// [`forced_host_sigkill_watchdog_kills_worker_and_grandchild`] to act as a REAL host parent
/// process that spawns a supervised worker + grandchild and is then killed via `SIGKILL`.
#[cfg(unix)]
#[test]
#[ignore = "invoked as a real parent subprocess by forced_host_sigkill_watchdog_kills_worker_and_grandchild"]
fn helper_host_parent_for_sigkill_watchdog_test() {
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt as _;

    let dir = Env::from_process().path("CF4_TEST_SIGKILL_DIR").expect("missing CF4_TEST_SIGKILL_DIR");
    let state_root = dir.join("desktop-state");
    let lease_dir = state_root.join("lease-sigkill-1");
    let ad_home = lease_dir.join("ad-home");
    let pids_file = dir.join("worker-pids.txt");
    let worker_ready = dir.join("worker-ready");
    let host_ready = dir.join("host-ready");

    // Mock worker that ignores SIGTERM, completely IGNORES `$CF4_DESKTOP_PARENT_FD` (simulating a
    // worker blocked inside AX), and spawns a SIGTERM-ignoring grandchild!
    let worker_script = dir.join("blocked-ax-worker.sh");
    std::fs::write(
        &worker_script,
        format!(
            r#"#!/bin/sh
trap '' TERM
/bin/sh -c "trap '' TERM; exec /bin/sleep 60" &
GRAND_PID=$!
printf '%s %s\n' "$$" "$GRAND_PID" > '{}'
: > '{}'
/bin/sleep 60
"#,
            pids_file.display(),
            worker_ready.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&worker_script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let _worker = spawn_desktop_worker(DesktopWorkerSpawn {
        program: worker_script,
        args: Vec::new(),
        env: vec![
            (OsString::from("PATH"), OsString::from("/usr/bin:/bin")),
            (OsString::from("AGENT_DESKTOP_HOME"), ad_home.as_os_str().to_os_string()),
            (OsString::from("DO_NOT_TRACK"), OsString::from("1")),
        ],
        pipe_stdin: false,
        host_id: "host-sigkill".into(),
        state_root,
        state_dir: lease_dir,
        ad_home,
        session_lock_path: None,
        spawn_gate: None,
        use_release_guard: false,
    })
    .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while !worker_ready.exists() {
        assert!(Instant::now() < deadline, "blocked worker never wrote ready marker");
        std::thread::sleep(Duration::from_millis(10));
    }
    std::fs::write(&host_ready, format!("{}", std::process::id())).unwrap();
    // Stay alive holding `_worker` until the test parent sends real `SIGKILL`!
    std::thread::sleep(Duration::from_secs(60));
}

/// Proof Gap #3A (Blocker #16 + Blocker #8): REAL forced host-process death (`SIGKILL` on a real
/// spawned parent subprocess) hosting a supervised `SIGTERM`-ignoring worker (that ignores
/// `CF4_DESKTOP_PARENT_FD`) + `SIGTERM`-ignoring grandchild!
///
/// Proves the independent Unix EOF watchdog AUTOMATICALLY kills BOTH worker AND grandchild
/// immediately on parent `SIGKILL` (0 surviving PIDs!), AND subsequent `reconcile_on_open` cleans
/// the leftover crash manifest and `ad-home` cleanly back to `Idle`.
#[cfg(unix)]
#[test]
fn forced_host_sigkill_watchdog_kills_worker_and_grandchild() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let state_root = dir.join("desktop-state");
    let lock_path = dir.join("desktop.lock");
    let pids_file = dir.join("worker-pids.txt");
    let host_ready = dir.join("host-ready");

    let exe = std::env::current_exe().expect("test binary exe path");
    #[allow(clippy::disallowed_methods)]
    let mut host_parent = std::process::Command::new(exe)
        .args([
            "--ignored",
            "--exact",
            "desktop::contract_tests::helper_host_parent_for_sigkill_watchdog_test",
            "--nocapture",
        ])
        .env("CF4_TEST_SIGKILL_DIR", dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn host parent subprocess");

    let ready_deadline = Instant::now() + Duration::from_secs(8);
    while !host_ready.exists() {
        if let Some(status) = host_parent.try_wait().unwrap() {
            panic!("host parent helper exited prematurely: {status:?}");
        }
        assert!(Instant::now() < ready_deadline, "host parent helper did not become ready");
        std::thread::sleep(Duration::from_millis(15));
    }

    let parent_pid = host_parent.id();
    let pids: Vec<u32> =
        std::fs::read_to_string(&pids_file).unwrap().split_whitespace().map(|s| s.parse().unwrap()).collect();
    assert_eq!(pids.len(), 2, "expected worker + grandchild PIDs");
    let (worker_pid, grand_pid) = (pids[0], pids[1]);

    // Confirm ALL THREE processes (host parent, worker, grandchild) are alive and manifest exists!
    assert!(cf_process::identity::of(parent_pid).is_some());
    assert!(cf_process::identity::of(worker_pid).is_some());
    assert!(cf_process::identity::of(grand_pid).is_some());
    assert!(state_root.join(OWNED_DESKTOP_PROCESSES_FILE).is_file());

    // Send REAL `SIGKILL` to the host parent subprocess!
    let raw_parent = rustix::process::Pid::from_raw(i32::try_from(parent_pid).unwrap()).unwrap();
    rustix::process::kill_process(raw_parent, rustix::process::Signal::KILL).unwrap();
    let _ = host_parent.wait();

    // Independent Unix EOF watchdog MUST automatically terminate BOTH worker AND grandchild
    // without `reconcile_owned_leftovers` having run yet!
    let kill_deadline = Instant::now() + Duration::from_secs(3);
    while cf_process::identity::of(worker_pid).is_some() || cf_process::identity::of(grand_pid).is_some() {
        assert!(
            Instant::now() < kill_deadline,
            "independent EOF watchdog failed to kill worker ({worker_pid}) and grandchild ({grand_pid}) after parent SIGKILL!"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(cf_process::identity::of(worker_pid).is_none());
    assert!(cf_process::identity::of(grand_pid).is_none());

    // Startup `reconcile_on_open` cleans the leftover crash manifest and `ad-home` cleanly!
    let env = Env::from_pairs([
        ("CF4_DESKTOP_STATE_DIR", state_root.to_string_lossy().as_ref()),
        (DESKTOP_LOCK_PATH_ENV, lock_path.to_string_lossy().as_ref()),
    ]);
    let restarted = DesktopService::new();
    assert!(restarted.reconcile_on_open(&env), "reconcile_on_open must clean manifest after host SIGKILL");
    assert_eq!(restarted.snapshot().state, DesktopLeaseState::Idle);
    assert!(!state_root.join("lease-sigkill-1").join("ad-home").exists());
}

/// Proof Gap #3B (Blocker #16 + Blocker #9): startup `reconcile_owned_leftovers` against a
/// surviving crash manifest kills verified stale worker + grandchild cleanly, while corrupt
/// manifest JSON, unknown `boot_id`, and mismatched executable identity ALL fail closed (`CleanupFailed`,
/// `cleanup_pending = true`, never killing unrelated PIDs, blocking admission)!
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconcile_on_open_reaps_surviving_worker_and_fails_closed_on_corrupt_or_mismatched_manifest() {
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt as _;

    let tmp = tempfile::tempdir().unwrap();
    let state_root = tmp.path().join("desktop-state");
    let lock_path = tmp.path().join("desktop.lock");
    let pids_file = tmp.path().join("crash-pids.txt");
    let ready_file = tmp.path().join("crash-ready");

    // 1. Surviving verified stale worker + SIGTERM-ignoring grandchild -> reaped cleanly!
    let worker_script = tmp.path().join("mock-agent-desktop");
    std::fs::write(
        &worker_script,
        format!(
            r#"#!/bin/sh
trap '' TERM
/bin/sh -c "trap '' TERM; exec /bin/sleep 60" &
GRAND_PID=$!
printf '%s %s\n' "$$" "$GRAND_PID" > '{}'
: > '{}'
/bin/sleep 60
"#,
            pids_file.display(),
            ready_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&worker_script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let lease_dir = state_root.join("lease-42");
    let ad_home = lease_dir.join("ad-home");
    let mut crashed_worker = spawn_desktop_worker(DesktopWorkerSpawn {
        program: worker_script,
        args: Vec::new(),
        env: vec![
            (OsString::from("PATH"), OsString::from("/usr/bin:/bin")),
            (OsString::from("AGENT_DESKTOP_HOME"), ad_home.as_os_str().to_os_string()),
            (OsString::from("DO_NOT_TRACK"), OsString::from("1")),
        ],
        pipe_stdin: false,
        host_id: "host-crash".into(),
        state_root: state_root.clone(),
        state_dir: lease_dir,
        ad_home: ad_home.clone(),
        session_lock_path: None,
        spawn_gate: None,
        use_release_guard: false,
    })
    .unwrap();

    let ready_deadline = Instant::now() + Duration::from_secs(3);
    while !ready_file.exists() {
        assert!(Instant::now() < ready_deadline, "crash simulation worker did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    let pids: Vec<u32> =
        std::fs::read_to_string(&pids_file).unwrap().split_whitespace().map(|s| s.parse().unwrap()).collect();
    let (worker_pid, grand_pid) = (pids[0], pids[1]);
    assert!(cf_process::identity::of(worker_pid).is_some());
    assert!(cf_process::identity::of(grand_pid).is_some());

    let reaper = std::thread::spawn(move || {
        let _ = crashed_worker.child.wait();
    });
    let env = Env::from_pairs([
        ("CF4_DESKTOP_STATE_DIR", state_root.to_string_lossy().as_ref()),
        (DESKTOP_LOCK_PATH_ENV, lock_path.to_string_lossy().as_ref()),
    ]);
    let restarted = DesktopService::new();
    restarted.seed_identity("host-crash", "boot-new", "Mac-Crash");
    assert!(
        restarted.reconcile_on_open(&env),
        "verified stale worker must reconcile cleanly; snapshot={:?}",
        restarted.snapshot()
    );
    reaper.join().unwrap();

    assert!(cf_process::identity::of(worker_pid).is_none(), "stale worker pid {worker_pid} must be killed");
    assert!(cf_process::identity::of(grand_pid).is_none(), "stale grandchild pid {grand_pid} must be killed");
    assert!(!ad_home.exists(), "stale ad-home must be cleaned on reconciliation");
    assert_eq!(reconcile_owned_leftovers(&env, &state_root).unwrap(), 0);
    assert_eq!(restarted.snapshot().state, DesktopLeaseState::Idle);

    // 2. Mismatched executable path for an unrelated live PID -> NEVER kills unrelated PID AND
    //    fails closed (`CleanupFailed`, `cleanup_pending = true`, blocks admission)!
    let sleep_bin = if Path::new("/bin/sleep").is_file() { "/bin/sleep" } else { "/usr/bin/sleep" };
    #[allow(clippy::disallowed_methods)]
    let mut unrelated = std::process::Command::new(sleep_bin).arg("60").spawn().unwrap();
    let unrelated_pid = unrelated.id();
    let unrelated_id = cf_process::identity::of(unrelated_pid).unwrap();
    super::process::record_owned_process(
        &state_root,
        &OwnedDesktopProcessRecord {
            release_pending: false,
            record_id: "dw-unrelated".into(),
            pid: unrelated_pid,
            pgid: unrelated_pid,
            start_unique: Some(unrelated_id.unique),
            start_version: Some(unrelated_id.version),
            boot_id: cf_process::identity::boot(),
            executable_path: PathBuf::from("/opt/other/never-matched-agent-desktop"),
            resolved_exe_path: None,
            started_at: None,
            host_id: "host-crash".into(),
            owner_host: None,
            state_dir: state_root.join("lease-99"),
            ad_home: None,
            created_at_ms: 1_000,
        },
    )
    .unwrap();

    assert!(!restarted.reconcile_on_open(&env), "unverified executable MUST fail closed on reconcile_on_open");
    assert_eq!(restarted.snapshot().state, DesktopLeaseState::CleanupFailed);
    assert!(restarted.snapshot().cleanup_pending);
    assert!(
        matches!(unrelated.try_wait(), Ok(None)),
        "startup reconciliation must NEVER kill an unrelated process with mismatched executable identity"
    );
    assert!(matches!(
        restarted.controller().supervise_arm(1, Some("host-crash"), Some("boot-new"), Some(5_000)),
        Err(LeaseError::CleanupPending)
    ));
    let _ = unrelated.kill();
    let _ = unrelated.wait();

    // 3. Corrupt manifest JSON -> preserved intact on disk, sets `CleanupFailed`, blocks admission!
    let corrupt_dir = tmp.path().join("corrupt-state");
    std::fs::create_dir_all(&corrupt_dir).unwrap();
    let corrupt_manifest = corrupt_dir.join(OWNED_DESKTOP_PROCESSES_FILE);
    std::fs::write(&corrupt_manifest, b"{corrupt-json!!!").unwrap();
    let corrupt_env = Env::from_pairs([
        ("CF4_DESKTOP_STATE_DIR", corrupt_dir.to_string_lossy().as_ref()),
        (DESKTOP_LOCK_PATH_ENV, lock_path.to_string_lossy().as_ref()),
    ]);
    let corrupt_svc = DesktopService::new();
    corrupt_svc.seed_identity("host-corrupt", "boot-corrupt", "Mac-Corrupt");
    assert!(!corrupt_svc.reconcile_on_open(&corrupt_env), "corrupt manifest MUST fail closed!");
    assert_eq!(corrupt_svc.snapshot().state, DesktopLeaseState::CleanupFailed);
    assert!(corrupt_svc.snapshot().cleanup_pending);
    assert_eq!(
        std::fs::read(&corrupt_manifest).unwrap(),
        b"{corrupt-json!!!",
        "corrupt manifest must remain intact on disk"
    );
    assert!(matches!(
        corrupt_svc.controller().supervise_arm(1, Some("host-corrupt"), Some("boot-corrupt"), Some(5_000)),
        Err(LeaseError::CleanupPending)
    ));
}

/// High #2/#16 regression: tightly racing concurrent human Stop against `AgentDesktopEngine`
/// start-gate commit across repeated iterations MUST ALWAYS yield a consistent serialized outcome:
/// - If Stop won `SpawnGate` BEFORE `b'G'`: `NotDelivered` AND zero worker executions!
/// - If `SpawnGate` committed `b'G'` BEFORE Stop: `Unknown` (for mutating ops), child killed, 0 survivors!
/// Also proves that if `cx.cancel` is already set before stdin writing begins, ZERO stdin bytes
/// are written to the helper.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gate_serialized_stop_never_mismatches_disposition_or_writes_cancelled_stdin() {
    let backend = MockAgentDesktopBackend::new();
    let tmp = tempfile::tempdir().unwrap();
    let shared_lock = tmp.path().join("gate-race.lock");
    let env = backend.env_with_lock(&shared_lock);

    let svc = build_service(ServiceSpec {
        tmp: &tmp,
        adapter: backend.adapter(),
        env: &env,
        lock_path: &shared_lock,
        state_subdir: "state-gate-race",
        host_id: "host-gate",
        boot_id: "boot-gate",
        host_label: "Mac-Gate",
        op_timeout: Duration::from_secs(5),
        teardown_timeout: Duration::from_secs(2),
    });

    for iter in 0..6u64 {
        backend.set_normal();
        svc.controller().supervise_arm(10 + iter, Some("host-gate"), Some("boot-gate"), Some(15_000)).unwrap();
        let (_wh, btn_h, txt_h, _sh) =
            discover_handles(&svc, || make_ctx(1, "alpha", 10, "w1", 100 + iter as i64, iter)).await;

        let calls_before = backend.total_invocations();
        let svc_op = Arc::clone(&svc);
        // Exercise BOTH `InvokeControl` (even iters) AND `SetText` with stdin payload (odd iters)
        // racing concurrent Stop across pre-gate, mid-gate, and post-gate timings.
        let op = if iter % 2 == 0 {
            DesktopOp::InvokeControl { element_handle: btn_h }
        } else {
            DesktopOp::SetText {
                element_handle: txt_h,
                text: format!("GATE_STDIN_PAYLOAD_{iter}"),
                mode: DesktopTextMode::Replace,
            }
        };
        let op_task = tokio::spawn(async move {
            svc_op.execute_desktop_run(make_ctx(1, "alpha", 10, "w1", 100 + iter as i64, iter), op).await
        });

        // Vary jitter slightly across iterations to hit pre-gate, mid-gate, and post-gate points.
        if iter > 0 {
            tokio::time::sleep(Duration::from_millis(iter * 2)).await;
        }
        let (received, completed, snap) =
            svc.controller().force_stop_async(Some("host-gate"), Some("boot-gate")).await.unwrap();
        assert!(received && completed);
        assert_eq!(snap.state, DesktopLeaseState::StoppedLatched);
        assert_eq!(DesktopSessionLock::at(&shared_lock).probe(), SessionLockProbe::Free);

        let reply = op_task.await.unwrap().unwrap();
        let calls_after = backend.total_invocations();
        let delta = calls_after - calls_before;

        if reply.ok {
            // Op finished completely before Stop arrived.
            assert_eq!(delta, 1);
            assert_eq!(reply.disposition, DesktopActionDisposition::DeliveredVerified);
        } else {
            assert_eq!(reply.error_code, Some(DesktopErrorCode::Revoked));
            match reply.disposition {
                DesktopActionDisposition::NotDelivered => {
                    assert_eq!(
                        delta, 0,
                        "iter {iter}: NotDelivered MUST guarantee ZERO worker executions (got {delta})"
                    );
                }
                DesktopActionDisposition::Unknown => {
                    assert!(delta <= 1);
                }
                other => panic!("unexpected disposition {other:?} on cancelled InvokeControl"),
            }
        }
        backend.assert_zero_surviving_descendants();
    }
}

/// `m-6098` contract regression with real `AgentDesktopEngine` + `HandleStore`:
/// real supervision expiry while idle (no active agent) + new `DesktopRun` triggers bounded
/// on-demand recovery -> UI sends `auto_restore: true` -> supervision restores automatically,
/// stale element/window handles from the prior epoch FAIL CLOSED with `StaleTarget` (zero worker
/// execution, forcing fresh observation), and freshly observed handles succeed cleanly!
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn idle_expiry_on_demand_recovery_rejects_stale_handles_and_requires_fresh_observation() {
    let backend = MockAgentDesktopBackend::new();
    let tmp = tempfile::tempdir().unwrap();
    let shared_lock = tmp.path().join("recovery-contract.lock");
    let env = backend.env_with_lock(&shared_lock);
    let clock = Arc::new(cf_base::time::ManualClock::at(100_000));
    let mgr = Arc::new(DesktopLeaseManager::with_clock_and_config(
        Arc::clone(&clock) as Arc<dyn cf_base::time::Clock>,
        DesktopLeaseConfig {
            min_supervise_ttl_ms: 100,
            max_supervise_ttl_ms: 30_000,
            queue_wait: Duration::from_secs(5),
            op_timeout: Duration::from_secs(5),
            teardown_timeout: Duration::from_secs(2),
            recovery_wait: Duration::from_millis(500),
            session_lock: Some(DesktopSessionLock::at(&shared_lock)),
        },
    ));
    let svc = Arc::new(DesktopService::with_adapter_and_controller(
        backend.adapter(),
        Arc::new(DesktopLeaseController::with_manager(mgr)),
    ));
    svc.seed_identity("host-rec", "boot-rec", "Mac-Recovery");
    svc.set_state_root(tmp.path().join("state-rec"));
    assert!(svc.reconcile_on_open(&env));

    // 1. Explicit Enable (`auto_restore: false`) and discover window + element handles.
    let armed1 = svc.supervise_arm_async(1, Some("host-rec"), Some("boot-rec"), Some(3_000), false).await.unwrap();
    assert!(armed1.enabled && armed1.armed);
    let (stale_win, stale_btn, _stale_txt, _stale_scroll) =
        discover_handles(&svc, || make_ctx(1, "alpha", 10, "w1", 1, 0)).await;
    // Release lease so the host goes truly idle with NO active agent.
    let _ = svc.handle_call_async(make_ctx(1, "alpha", 10, "w1", 1, 0), BoardCall::DesktopDone).await.unwrap();
    assert_eq!(svc.snapshot().state, DesktopLeaseState::Idle);
    assert!(svc.snapshot().holder.is_none());

    // 2. Real supervision expiry while idle (no active agent): disarms & bumps epoch, keeps enabled=true.
    clock.advance(4_000);
    let expired = svc.controller().expire_stale().await.expect("idle expiry must publish snapshot");
    assert!(expired.enabled && !expired.armed);
    assert!(expired.controller_epoch > armed1.controller_epoch);

    // 3. Agent attempts to reuse stale element handle from prior epoch -> triggers bounded on-demand
    //    recovery -> UI sends `auto_restore: true` -> supervision restores automatically, AND the
    //    stale handle MUST fail closed with `StaleTarget` (`NotDelivered`) with ZERO worker invocations!
    let calls_before_stale = backend.total_invocations();
    let mut sub = svc.subscribe();
    let svc_stale = Arc::clone(&svc);
    let stale_task = tokio::spawn(async move {
        svc_stale
            .execute_desktop_run(
                make_ctx(1, "alpha", 10, "w1", 1, 0),
                DesktopOp::InvokeControl { element_handle: stale_btn },
            )
            .await
    });
    let wake = tokio::time::timeout(Duration::from_secs(1), sub.recv()).await.unwrap().unwrap();
    assert!(wake.enabled && !wake.armed && wake.recovery_needed);

    let restored = svc.supervise_arm_async(2, Some("host-rec"), Some("boot-rec"), Some(3_000), true).await.unwrap();
    assert!(restored.enabled && restored.armed && !restored.recovery_needed);
    assert!(restored.controller_epoch > expired.controller_epoch);

    let stale_reply = stale_task.await.unwrap().unwrap();
    assert!(!stale_reply.ok);
    assert_eq!(stale_reply.error_code, Some(DesktopErrorCode::StaleTarget));
    assert_eq!(stale_reply.disposition, DesktopActionDisposition::NotDelivered);
    assert_eq!(
        backend.total_invocations(),
        calls_before_stale,
        "stale handle across supervision expiry MUST fail closed before spawning any worker!"
    );

    // Stale window handle from prior epoch also fails closed!
    let stale_win_reply = svc
        .execute_desktop_run(
            make_ctx(1, "alpha", 10, "w1", 1, 0),
            DesktopOp::InspectWindow {
                window_handle: stale_win,
                max_depth: None,
                max_nodes: None,
                root_handle: None,
                surface: None,
            },
        )
        .await
        .unwrap();
    assert!(!stale_win_reply.ok);
    assert_eq!(stale_win_reply.error_code, Some(DesktopErrorCode::StaleTarget));
    assert_eq!(stale_win_reply.disposition, DesktopActionDisposition::NotDelivered);

    // 4. Fresh observation (`listWindows` -> `inspectWindow` -> `invokeControl`) succeeds cleanly!
    let (_fresh_win, fresh_btn, _fresh_txt, _fresh_scroll) =
        discover_handles(&svc, || make_ctx(1, "alpha", 10, "w1", 1, 0)).await;
    let invoke_ok = svc
        .execute_desktop_run(
            make_ctx(1, "alpha", 10, "w1", 1, 0),
            DesktopOp::InvokeControl { element_handle: fresh_btn },
        )
        .await
        .unwrap();
    assert!(invoke_ok.ok, "freshly observed handle after auto-restore must succeed: {invoke_ok:?}");
    assert_eq!(invoke_ok.disposition, DesktopActionDisposition::DeliveredVerified);
    backend.assert_zero_surviving_descendants();
}
