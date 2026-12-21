//! Opt-in macOS tests. Compile tests/fixtures/desktop-v2.swift to CF4Fixture beside the
//! patched standalone agent-desktop and its manifest. Set CF4_TEST_DESKTOP_V2_DIR to
//! that absolute directory. Run a single ignored test at a time in a disposable session.

use super::*;
use crate::desktop::agent_desktop::FixtureControls;
use cf_proto::{DesktopGesture, DesktopKey, DesktopModifier, DesktopSurface};
use std::process::{Child, Command, Stdio};

struct Fixture {
    app: Child,
    log: PathBuf,
    svc: Arc<DesktopService>,
    controls: Arc<FixtureControls>,
    worker: Arc<Mutex<Option<OwnedDesktopProcessRecord>>>,
    window: String,
    _tmp: tempfile::TempDir,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.app.kill();
        let _ = self.app.wait();
    }
}

async fn until(what: &str, check: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(4);
    while !check() {
        assert!(Instant::now() < end, "did not observe {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn node<'a>(tree: &'a DesktopNodeView, label: &str) -> Option<&'a DesktopNodeView> {
    if tree.label == label {
        Some(tree)
    } else {
        tree.children.iter().find_map(|child| node(child, label))
    }
}

fn context() -> DesktopCallContext {
    make_ctx(1, "fixture", 10, "w1", 1, 0)
}

impl Fixture {
    async fn open(interactive: bool) -> Self {
        Self::open_mode(interactive, None).await
    }

    async fn open_mode(interactive: bool, mode: Option<&str>) -> Self {
        let dir =
            Env::from_process().path("CF4_TEST_DESKTOP_V2_DIR").expect("specify the disposable fixture directory");
        assert!(dir.is_absolute());
        let tmp = tempfile::tempdir().unwrap();
        let lock_path = tmp.path().join("test.lock");
        let log = tmp.path().join("events");
        let env = Env::from_pairs([
            ("HOME", tmp.path().to_str().unwrap()),
            ("CONSENSFLOW4_HOME", tmp.path().to_str().unwrap()),
            ("PATH", "/usr/bin:/bin"),
            (DESKTOP_LOCK_PATH_ENV, lock_path.to_str().unwrap()),
            (AGENT_DESKTOP_BIN_ENV, dir.join("agent-desktop").to_str().unwrap()),
        ]);
        let worker = Arc::new(Mutex::new(None));
        let capture = Arc::clone(&worker);
        let controls = Arc::new(FixtureControls::default());
        let mut engine = AgentDesktopEngine::with_config(AgentDesktopConfig {
            pre_gate_hook: Some(Arc::new(move |rec| *capture.lock().unwrap() = Some(rec.clone()))),
            ..Default::default()
        });
        engine.fixture = Some(Arc::clone(&controls));
        let svc = build_service(ServiceSpec {
            tmp: &tmp,
            adapter: Arc::new(engine),
            env: &env,
            lock_path: &lock_path,
            state_subdir: "state",
            host_id: "fixture",
            boot_id: "fixture-boot",
            host_label: "Mac",
            op_timeout: Duration::from_secs(15),
            teardown_timeout: Duration::from_secs(2),
        });
        let ready = svc.self_test_in_env(&env, "fixture", "Mac").unwrap();
        assert_eq!(ready.accessibility_granted, Some(true));
        assert!(ready.availability.unwrap().rooted);
        if interactive {
            assert_eq!(ready.screen_recording_granted, Some(true));
        }
        #[allow(
            clippy::disallowed_methods,
            reason = "fixture requires an empty environment and private event file, under cf_process::while_starting"
        )]
        let mut command = Command::new(dir.join("CF4Fixture"));
        command
            .env_clear()
            .env("HOME", tmp.path())
            .env("TMPDIR", tmp.path())
            .stdin(Stdio::null())
            .stdout(std::fs::File::create(&log).unwrap());
        if interactive {
            command.arg("--interactive");
        }
        if let Some(mode) = mode {
            command.arg(mode);
        }
        cf_process::hold_only_the_streams(&mut command);
        let app = cf_process::while_starting(|| command.spawn()).unwrap();
        let mut fixture = Self { app, log, svc, controls, worker, window: String::new(), _tmp: tmp };
        until("AppKit ready", || fixture.events().lines().any(|e| e.starts_with("ready "))).await;
        let events = fixture.events();
        assert!(
            events.lines().all(|e| e.starts_with("ready ") || matches!(e, "unfocused-secure" | "decoy")),
            "unrelated input before the fixture was ready, discard this trial"
        );
        let number = events.lines().find_map(|s| s.strip_prefix("ready ")?.parse::<u32>().ok()).unwrap();
        fixture.controls.window.set((fixture.app.id(), format!("w-{number}"))).unwrap();
        fixture.arm();
        fixture.list().await;
        fixture
    }

    fn events(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap()
    }

    fn arm(&self) {
        self.svc.controller().supervise_arm(1, Some("fixture"), Some("fixture-boot"), Some(30_000)).unwrap();
    }

    async fn list(&mut self) {
        let wins = self.run(DesktopOp::ListWindows { app: Some("CF4Fixture".into()) }).await;
        let pid = format!("{}:", self.app.id());
        let decoy = self.events().lines().any(|e| e == "decoy");
        let mut ours = wins.windows.iter().filter(|w| {
            w.pid_birth_tag.starts_with(&pid) && w.title == "CF4 disposable quota" && !(decoy && w.focused)
        });
        self.window.clone_from(&ours.next().expect("fixture PID and title").handle);
        assert!(ours.next().is_none());
    }

    async fn run(&self, op: DesktopOp) -> DesktopReply {
        let kind = op.kind();
        let reply = self.svc.execute_desktop_run(context(), op).await.unwrap();
        assert!(reply.ok, "{kind:?} failed {:?} {}", reply.error_code, reply.message);
        reply
    }

    async fn tree(&self, surface: Option<DesktopSurface>, root_handle: Option<String>) -> DesktopNodeView {
        self.run(DesktopOp::InspectWindow {
            window_handle: self.window.clone(),
            max_depth: None,
            max_nodes: None,
            surface,
            root_handle,
        })
        .await
        .root
        .unwrap()
    }

    async fn suspended_worker(&self) -> OwnedDesktopProcessRecord {
        until("acknowledged, suspended worker", || {
            let Some(kill) = self.controls.armed_worker.get() else { return false };
            let ps = cf_process::Program::new("/bin/ps")
                .args(["-p", &kill.pid.to_string(), "-o", "state="])
                .output()
                .unwrap();
            String::from_utf8_lossy(&ps.stdout).trim().starts_with('T')
        })
        .await;
        let kill = self.controls.armed_worker.get().unwrap();
        let record = self.worker.lock().unwrap().clone().unwrap();
        assert_eq!(record.pid, kill.pid);
        assert_eq!(Some(cf_process::identity::of(record.pid).unwrap().unique), record.start_unique);
        record
    }

    async fn stop(&self) {
        let (_, complete, _) =
            self.svc.controller().force_stop_async(Some("fixture"), Some("fixture-boot")).await.unwrap();
        assert!(complete);
        assert_eq!(DesktopSessionLock::at(self._tmp.path().join("test.lock")).probe(), SessionLockProbe::Free);
        assert!(!self.svc.controller().is_cleanup_pending());
    }

    fn screenshot(&self) -> DesktopOp {
        DesktopOp::Screenshot { window_handle: self.window.clone() }
    }

    async fn click(&self, gesture: DesktopGesture, second: bool) -> DesktopOp {
        let snap = self.run(self.screenshot()).await;
        let frame = snap.frame.unwrap();
        assert!(snap.image.is_some());
        DesktopOp::Pointer {
            window_handle: self.window.clone(),
            frame_handle: frame.handle,
            gesture,
            x: if second { frame.width / 3 } else { frame.width / 2 },
            y: frame.height * 3 / 4,
            to_x: None,
            to_y: None,
        }
    }

    // Stop only after the actual backend has posted down or suspended its capture child.
    async fn interrupt(&self, op: DesktopOp, stop: bool) {
        let svc = Arc::clone(&self.svc);
        let capture = matches!(op, DesktopOp::Screenshot { .. });
        let (down, up) = match op {
            DesktopOp::PressKey { .. } | DesktopOp::Hotkey { .. } => ("key-down", "key-up"),
            DesktopOp::Pointer { gesture: DesktopGesture::RightClick, .. } => ("right-down", "right-up"),
            _ => ("down", "up"),
        };
        let flag = match &op {
            DesktopOp::PressKey { .. } => Some("plain"),
            DesktopOp::Hotkey { modifiers, .. } if modifiers == &[DesktopModifier::Shift] => Some("shifted"),
            DesktopOp::Hotkey { modifiers, .. } if modifiers == &[DesktopModifier::Cmd] => Some("commanded"),
            DesktopOp::Hotkey { modifiers, .. } if modifiers == &[DesktopModifier::Cmd, DesktopModifier::Shift] => {
                Some("command-shifted")
            }
            DesktopOp::Hotkey { .. } => panic!("unsupported fixture chord"),
            _ => None,
        };
        let initial = self.events();
        if flag.is_some() {
            assert!(initial.lines().all(|e| e.starts_with("ready ")), "discard trial with unrelated input");
        }
        let before = initial.len();
        self.controls.pause.store(true, Ordering::SeqCst);
        *self.worker.lock().unwrap() = None;
        let call = tokio::spawn(async move { svc.execute_desktop_run(context(), op).await.unwrap() });
        until("recorded worker", || self.worker.lock().unwrap().is_some()).await;
        let worker = self.worker.lock().unwrap().clone().unwrap();
        let tmp = worker.ad_home.unwrap().join("tmp");
        let marker = tmp.join("capture-paused");
        let mut capture_pid = None;
        if capture {
            until("suspended capture", || marker.exists()).await;
            let child: u32 = std::fs::read_to_string(&marker).unwrap().trim().parse().unwrap();
            let ps = cf_process::Program::new("/bin/ps")
                .args(["-p", &child.to_string(), "-o", "ppid=,pgid=,state=,comm="])
                .output()
                .unwrap();
            let line = String::from_utf8(ps.stdout).unwrap();
            let fields: Vec<_> = line.split_whitespace().collect();
            assert_eq!(fields[0], worker.pid.to_string());
            assert_eq!(fields[1], worker.pgid.to_string());
            assert!(fields[2].starts_with('T'));
            assert_eq!(fields[3], "/usr/sbin/screencapture");
            capture_pid = Some(child);
        } else {
            until("fixture-local down", || self.events()[before..].lines().any(|e| e == down)).await;
            if let Some(expected) = flag {
                assert!(self.events()[before..].lines().eq([expected, down]), "unexpected down or flags");
            }
        }
        assert!(!call.is_finished());
        if stop {
            self.stop().await;
        } else {
            let id = cf_process::identity::of(worker.pid).unwrap();
            assert_eq!(Some(id.unique), worker.start_unique);
            let pid = rustix::process::Pid::from_raw(i32::try_from(worker.pid).unwrap()).unwrap();
            rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
        }
        let reply = call.await.unwrap();
        assert!(!reply.ok && reply.image.is_none() && reply.frame.is_none());
        assert!(!self.svc.controller().is_cleanup_pending());
        assert!(cf_process::identity::of(worker.pid).is_none());
        if let Some(pid) = capture_pid {
            assert!(cf_process::identity::of(pid).is_none());
            assert!(!tmp.exists());
        } else {
            until("fixture-local release and clear OS state", || {
                self.events()[before..].lines().skip_while(|e| *e != up).any(|e| e == "released")
            })
            .await;
            let events = self.events();
            assert_eq!(events[before..].lines().filter(|e| *e == up).count(), 1);
            assert_eq!(events[before..].lines().filter(|e| *e == down).count(), 1);
            if let Some(expected) = flag {
                assert!(
                    events[before..].lines().eq([expected, down, up, "released"]),
                    "unexpected input during release"
                );
            } else {
                assert!(events[before..].lines().any(|e| e == "visible-pointer"));
            }
        }
        self.controls.pause.store(false, Ordering::SeqCst);
    }
}

const BUTTON: &str = "Usage Model Quota";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "opt-in macOS disposable AppKit fixture and reviewed v2 helper"]
async fn live_deep_projection_find_and_root() {
    let fixture = Fixture::open(false).await;
    let tree = fixture.tree(None, None).await;
    let button = node(&tree, BUTTON).expect("24 groups must flatten at default depth");
    assert!(!button.handle.is_empty());
    let found = fixture
        .run(DesktopOp::Find {
            window_handle: fixture.window.clone(),
            root_handle: None,
            surface: None,
            name: Some(BUTTON.into()),
            role: Some("button".into()),
            exact: Some(true),
            limit: None,
        })
        .await
        .matches
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].label, BUTTON);
    assert!(!found[0].handle.is_empty());
    let root = fixture.tree(None, Some(found[0].handle.clone())).await;
    assert_eq!(root.label, BUTTON);
    assert!(root.children.is_empty());
    fixture.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an idle disposable macOS session, explicit fixture focus and private menu"]
async fn live_menu_and_semantic_invoke() {
    let fixture = Fixture::open(true).await;
    let search = |surface| DesktopOp::Find {
        window_handle: fixture.window.clone(),
        root_handle: None,
        surface: Some(surface),
        role: Some("menuitem".into()),
        name: None,
        exact: None,
        limit: Some(50),
    };
    *fixture.worker.lock().unwrap() = None;
    for op in [
        search(DesktopSurface::Menu),
        DesktopOp::InspectWindow {
            window_handle: fixture.window.clone(),
            surface: Some(DesktopSurface::Menu),
            root_handle: None,
            max_depth: None,
            max_nodes: None,
        },
    ] {
        let reply = fixture.svc.execute_desktop_run(context(), op).await.unwrap();
        assert_eq!(reply.error_code, Some(DesktopErrorCode::Unsupported));
        assert!(fixture.worker.lock().unwrap().is_none());
    }
    let matches = fixture.run(search(DesktopSurface::Menubar)).await.matches.unwrap();
    assert!(!matches
        .iter()
        .any(|m| matches!(m.label.as_str(), "Apple" | "Fixture" | "Deschise recent" | "Nested data")));
    let found = matches.iter().find(|m| m.label == "Quota Demo").unwrap();
    assert!(found.actions.is_empty() && found.handle.is_empty());

    // Only the fresh inspection reports the same leaf's press action.
    let menu = fixture.tree(Some(DesktopSurface::Menubar), None).await;
    assert!(node(&menu, "Apple").is_none());
    assert!(node(&menu, "Fixture").unwrap().handle.is_empty());
    assert!(node(&menu, "Deschise recent").is_none());
    let demo = node(&menu, "Quota Demo").unwrap();
    assert!(!demo.handle.is_empty());
    fixture.run(DesktopOp::InvokeControl { element_handle: demo.handle.clone() }).await;
    until("menu receipt", || fixture.events().lines().any(|e| e == "menu")).await;
    let tree = fixture.tree(None, None).await;
    fixture.run(DesktopOp::InvokeControl { element_handle: node(&tree, BUTTON).unwrap().handle.clone() }).await;
    until("quota receipt", || fixture.events().lines().any(|e| e == "quota")).await;
    let tree = fixture.tree(None, None).await;
    assert!(node(&tree, "Fixture A available 73%").is_some());
    fixture.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an idle disposable macOS session and exact-window Screen Recording"]
async fn live_capture_refuses_secure_sibling() {
    // The control has the same layout, owner checks and grants. The only
    // change in the second instance is the synthetic unfocused secure field.
    let fixture = Fixture::open(true).await;
    let reply = fixture.run(fixture.screenshot()).await;
    let frame = reply.frame.unwrap();
    assert!(!frame.handle.is_empty());
    assert!((1..=1600).contains(&frame.width) && (1..=1600).contains(&frame.height));
    assert!((1..=436_908).contains(&reply.image.unwrap().data_base64.len()));
    fixture.stop().await;
    drop(fixture);

    let fixture = Fixture::open_mode(true, Some("--protected")).await;
    assert!(fixture.events().lines().any(|e| e == "unfocused-secure"));
    // A real capture child would stop at the same barrier used in the
    // Stop/SIGKILL test. The field-specific refusal must precede it.
    fixture.controls.pause.store(true, Ordering::SeqCst);
    let reply = fixture.svc.execute_desktop_run(context(), fixture.screenshot()).await.unwrap();
    assert!(!reply.ok && reply.image.is_none() && reply.frame.is_none());
    assert_eq!(reply.error_code, Some(DesktopErrorCode::StaleTarget));
    assert_eq!(reply.disposition, DesktopActionDisposition::NotDelivered);
    assert!(fixture.controls.secure_field_refused_before_capture.load(Ordering::SeqCst));
    let public = serde_json::to_string(&reply).unwrap();
    assert!(!["protected", "synthetic-canary", "cf4_target"].iter().any(|s| public.contains(s)));
    fixture.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an idle disposable macOS session and exact-window Screen Recording"]
async fn live_capture_stop_and_sigkill() {
    for stop in [true, false] {
        let fixture = Fixture::open(true).await;
        fixture.interrupt(fixture.screenshot(), stop).await;
        if !stop {
            fixture.stop().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an idle disposable macOS session and explicit focus on the fixture"]
async fn live_focus_with_same_title_decoy() {
    // Same process, same title, different key window. A key must not
    // cause a focus switch. The explicit focus operation must do so.
    let fixture = Fixture::open_mode(true, Some("--decoy")).await;
    assert!(fixture.events().lines().any(|e| e == "decoy"));
    let key = DesktopOp::PressKey { window_handle: fixture.window.clone(), key: DesktopKey::Tab };
    let refused = fixture.svc.execute_desktop_run(context(), key).await.unwrap();
    assert!(!refused.ok && refused.disposition == DesktopActionDisposition::NotDelivered);
    assert!(!fixture.events().lines().any(|e| e == "key-down"));
    fixture.run(DesktopOp::FocusWindow { window_handle: fixture.window.clone() }).await;
    until("original window regained focus", || fixture.events().lines().any(|e| e == "original")).await;
    let noop = DesktopOp::FocusWindow { window_handle: fixture.window.clone() };
    let reply = fixture.svc.execute_desktop_run(context(), noop).await.unwrap();
    assert!(!reply.ok && reply.disposition == DesktopActionDisposition::NotDelivered);
    assert!(reply.message.contains("already focused"));
    let tree = fixture.tree(None, None).await;
    fixture.run(DesktopOp::FocusControl { element_handle: node(&tree, BUTTON).unwrap().handle.clone() }).await;
    fixture.stop().await;
    assert!(!fixture.events().lines().any(|e| e == "key-down"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires two isolated disposable AppKit processes in an idle macOS session"]
async fn live_failed_focus_never_redirects_input_to_another_process() {
    // When the second fixture activates, the first deliberately moves its
    // window. The stale geometry makes focus refusal deterministic.
    let target = Fixture::open_mode(true, Some("--move-on-deactivate")).await;
    let decoy = Fixture::open(true).await;
    decoy.stop().await;
    assert_ne!(target.app.id(), decoy.app.id());
    until("original process deactivated and moved", || target.events().lines().any(|e| e == "moved")).await;
    for op in [
        DesktopOp::FocusWindow { window_handle: target.window.clone() },
        DesktopOp::PressKey { window_handle: target.window.clone(), key: DesktopKey::Tab },
    ] {
        let reply = target.svc.execute_desktop_run(context(), op).await.unwrap();
        assert!(!reply.ok && reply.disposition == DesktopActionDisposition::NotDelivered);
        assert_eq!(reply.error_code, Some(DesktopErrorCode::StaleTarget));
    }
    target.stop().await;
    for fixture in [&target, &decoy] {
        assert!(fixture.events().lines().all(|e| e.starts_with("ready ") || e == "moved"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an idle disposable macOS session and guarded key input"]
async fn live_allowlisted_keys() {
    let fixture = Fixture::open(true).await;
    for key in DesktopKey::STANDALONE {
        fixture.run(DesktopOp::PressKey { window_handle: fixture.window.clone(), key }).await;
    }
    // Successful receipts do not verify UI effects. Command-1 has a
    // separately observable synthetic application menu action.
    for chord in crate::desktop::policy::allowed_hotkeys("macos-aqua") {
        let before = fixture.events().len();
        fixture
            .run(DesktopOp::Hotkey {
                window_handle: fixture.window.clone(),
                modifiers: chord.modifiers,
                key: chord.key,
            })
            .await;
        if chord.key == DesktopKey::Digit1 {
            until("fixture menu action", || fixture.events()[before..].lines().any(|e| e == "menu")).await;
        }
    }
    fixture.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an idle disposable macOS session and a supervised guard"]
async fn live_same_window_field_change_after_ack_prevents_text_down() {
    for mode in cf_proto::DesktopTextMode::ALL {
        for between_chunks in [false, true] {
            field_change_after_ack(mode, between_chunks).await;
        }
    }
}

async fn field_change_after_ack(mode: cf_proto::DesktopTextMode, between_chunks: bool) {
    let fixture = Fixture::open_mode(true, Some("--cell-editor")).await;
    let write = |tree: DesktopNodeView, text: String| DesktopOp::SetText {
        element_handle: node(&tree, "Fixture editor").expect("synthetic cell editor").handle.clone(),
        text,
        mode,
    };
    fixture.run(write(fixture.tree(None, None).await, "A".into())).await;
    until("text key-up", || fixture.events().lines().any(|e| e == "key-up")).await;
    let tree = fixture.tree(None, None).await;
    assert!(node(&tree, "Fixture neighbor").is_some());
    // Each Unicode event carries at most 32 UTF-16 units.
    let op = write(tree, "B".repeat(if between_chunks { 33 } else { 1 }));
    let svc = Arc::clone(&fixture.svc);
    fixture.controls.pause_after_arm.store(true, Ordering::SeqCst);
    let call = tokio::spawn(async move { svc.execute_desktop_run(context(), op).await.unwrap() });
    let record = fixture.suspended_worker().await;
    let pid = |id| rustix::process::Pid::from_raw(i32::try_from(id).unwrap()).unwrap();
    let resume = || rustix::process::kill_process(pid(record.pid), rustix::process::Signal::CONT).unwrap();
    if between_chunks {
        resume();
        until("first chunk released", || fixture.events().lines().filter(|e| *e == "key-up").count() == 2).await;
        assert_eq!(fixture.suspended_worker().await.pid, record.pid);
    }
    let initial = fixture.events();
    assert_eq!(initial.lines().filter(|e| *e == "key-down").count(), 1 + usize::from(between_chunks));
    rustix::process::kill_process(pid(fixture.app.id()), rustix::process::Signal::USR1).unwrap();
    until("focus on neighbor", || fixture.events().lines().any(|e| e == "neighbor")).await;
    resume();
    let reply = call.await.unwrap();
    assert!(!reply.ok);
    let disposition =
        if between_chunks { DesktopActionDisposition::Unknown } else { DesktopActionDisposition::NotDelivered };
    assert_eq!(reply.disposition, disposition, "{mode:?} between chunks {between_chunks}");
    assert!(!fixture.svc.controller().is_cleanup_pending());
    assert!(fixture.controls.field_change_refused.load(Ordering::SeqCst));
    assert_eq!(fixture.events(), format!("{initial}neighbor\n"));
    fixture.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an idle disposable macOS session and a synthetic AX text field"]
async fn live_failed_ax_replace_never_retries_with_keyboard_input() {
    let fixture = Fixture::open_mode(true, Some("--unchanged")).await;
    let tree = fixture.tree(None, None).await;
    let editor = node(&tree, "Fixture editor").expect("synthetic text field");
    let op = DesktopOp::SetText {
        element_handle: editor.handle.clone(),
        text: "A".into(),
        mode: cf_proto::DesktopTextMode::Replace,
    };
    let initial = fixture.events();
    let reply = fixture.svc.execute_desktop_run(context(), op).await.unwrap();
    assert_eq!(fixture.events(), format!("{initial}ax-unchanged\n"));
    assert!(fixture.controls.ax_mismatch.load(Ordering::SeqCst));
    assert!(!reply.ok);
    assert_eq!(reply.disposition, DesktopActionDisposition::Unknown);
    assert!(!fixture.svc.controller().is_cleanup_pending());
    assert_eq!(reply.error_code, Some(DesktopErrorCode::InvalidRequest));
    fixture.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an idle disposable macOS session and a supervised guard"]
async fn live_guard_death_after_ack_prevents_down_and_blocks_rearm() {
    let fixture = Fixture::open(true).await;
    let initial = fixture.events();
    assert!(initial.lines().all(|e| e.starts_with("ready ")), "discard trial with unrelated input");
    let op = DesktopOp::PressKey { window_handle: fixture.window.clone(), key: DesktopKey::Tab };
    let svc = Arc::clone(&fixture.svc);
    fixture.controls.pause_after_arm.store(true, Ordering::SeqCst);
    let call = tokio::spawn(async move { svc.execute_desktop_run(context(), op).await.unwrap() });
    let record = fixture.suspended_worker().await;
    let kill = fixture.controls.armed_worker.get().unwrap();
    use std::os::unix::process::ExitStatusExt as _;
    assert_eq!(kill.kill_fixture_guard().unwrap().signal(), Some(9));
    let pid = rustix::process::Pid::from_raw(i32::try_from(record.pid).unwrap()).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::CONT).unwrap();
    let reply = call.await.unwrap();
    assert_eq!(reply.error_code, Some(DesktopErrorCode::CleanupPending));
    assert!(cf_process::identity::of(record.pid).is_none());
    assert!(fixture.events() == initial, "guard loss must prevent any input");
    assert!(fixture.svc.controller().is_cleanup_pending());
    assert!(fixture.svc.controller().supervise_arm(1, Some("fixture"), Some("fixture-boot"), Some(5_000)).is_err());
    assert!(matches!(
        DesktopSessionLock::at(fixture._tmp.path().join("test.lock")).probe(),
        SessionLockProbe::ExternalBusy(_)
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an idle disposable macOS session and guarded keyboard input"]
async fn live_shortcuts_stop_and_sigkill() {
    // Neutral modifiers are flags on the guarded down, with no separate
    // modifier key to release. Command-2 has no fixture menu binding.
    use DesktopModifier::{Cmd, Shift};
    for (modifiers, key) in [
        (vec![], DesktopKey::Tab),
        (vec![Shift], DesktopKey::Tab),
        (vec![Cmd], DesktopKey::Digit2),
        (vec![Cmd, Shift], DesktopKey::Z),
    ] {
        for stop in [true, false] {
            let fixture = Fixture::open(true).await;
            let window_handle = fixture.window.clone();
            let op = if modifiers.is_empty() {
                DesktopOp::PressKey { window_handle, key }
            } else {
                DesktopOp::Hotkey { window_handle, modifiers: modifiers.clone(), key }
            };
            fixture.interrupt(op, stop).await;
            if !stop {
                let before = fixture.events().len();
                fixture.run(DesktopOp::PressKey { window_handle: fixture.window.clone(), key: DesktopKey::Tab }).await;
                until("plain key after release", || fixture.events()[before..].lines().any(|e| e == "released")).await;
                assert!(fixture.events()[before..].lines().eq(["plain", "key-down", "key-up", "released"]));
                fixture.stop().await;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an idle disposable macOS session and guarded clicks on fixture pad"]
async fn live_pointer_stop_and_sigkill() {
    for (gesture, receipt, count) in [
        (DesktopGesture::Click, "up", 1),
        (DesktopGesture::RightClick, "right-up", 1),
        (DesktopGesture::DoubleClick, "up", 2),
    ] {
        for stop in [true, false] {
            let fixture = Fixture::open(true).await;
            fixture.run(fixture.click(gesture, false).await).await;
            until("visible pad receipt", || fixture.events().lines().filter(|e| *e == receipt).count() == count).await;
            assert_eq!(fixture.events().lines().filter(|e| *e == "visible-pointer").count(), count);
            if count == 2 {
                assert!(fixture.events().lines().any(|e| e == "double"));
            }
            fixture.interrupt(fixture.click(gesture, true).await, stop).await;
            if !stop {
                fixture.stop().await;
            }
        }
    }
}
