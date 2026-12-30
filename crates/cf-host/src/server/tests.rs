//! Unix IPC and a synthetic shell pane. Only test binaries run as its children.
use std::net::Shutdown;
use std::os::fd::AsFd;
use tokio::io::AsyncBufReadExt;
use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::*;
use crate::board::fixture::{Loss, Pane, State, Team};
use cf_proto::{BoardCall, BoardReply, MemberRole};

const LIMIT: Duration = Duration::from_secs(10);

/// The test executable, started under a real pane, connects both sockets itself. The
/// control socket drives its host line independently of the test process.
#[test]
fn socket_peer() {
    if cf_base::env::Env::from_process().text("BC05_FIXTURE") != Some("yes") {
        return;
    }
    use std::os::unix::net::UnixStream;
    let mut host = UnixStream::connect("host").unwrap();
    let mut control = UnixStream::connect("control").unwrap();
    let mut read = host.try_clone().unwrap();
    let mut out = control.try_clone().unwrap();
    let forward = std::thread::spawn(move || {
        let _ = std::io::copy(&mut read, &mut out);
    });
    let _ = std::io::copy(&mut control, &mut host);
    let _ = host.shutdown(Shutdown::Both);
    forward.join().unwrap();
}

struct Scene {
    team: Team,
    ctx: Arc<ClientContext>,
    host: Listener,
    control: UnixListener,
    path: PathBuf,
    _tmp: tempfile::TempDir,
}

impl Scene {
    fn new() -> Self {
        let scratch = Path::new("../../target/test-scratch");
        std::fs::create_dir_all(scratch).unwrap();
        let tmp = tempfile::tempdir_in(scratch).unwrap();
        let team = Team::new(&tmp.path().canonicalize().unwrap());
        let dir = scratch.join(tmp.path().file_name().unwrap()).join("fixture");
        let path = dir.join("host");
        let host_env = Arc::new(cf_base::env::Env::default());
        let identity = Arc::new(HostIdentity::load(None, &host_env));
        let desktop = Arc::clone(team.rt.desktop());
        desktop.seed_identity(&identity.host_id, &identity.boot_id, &identity.hostname);
        let browser = Arc::clone(team.rt.browser());
        browser.seed_host_identity(&identity.os, &identity.hostname);
        let lock_env = cf_base::env::Env::from_pairs([(
            crate::desktop::session_lock::DESKTOP_LOCK_PATH_ENV,
            dir.join("desktop.lock").to_string_lossy().as_ref(),
        )]);
        desktop.seed_host_env(&lock_env);
        let ctx = Arc::new(ClientContext {
            identity,
            host_env,
            panes: Arc::new(PaneRegistry::new()),
            desktop,
            browser,
            board: Some(team.rt.clone()),
            shutdown_tx: watch::channel(false).0,
        });
        Self {
            team,
            ctx,
            host: Listener::bind(&path).unwrap(),
            control: UnixListener::bind(dir.join("control")).unwrap(),
            path,
            _tmp: tmp,
        }
    }

    async fn accept(&mut self, stream: UnixStream) -> Line {
        let (accepted, pid) = timeout(LIMIT, self.host.accept()).await.unwrap().unwrap();
        assert!(pid.is_some());
        let duplicate = std::os::unix::net::UnixStream::from(accepted.as_fd().try_clone_to_owned().unwrap());
        let task = tokio::spawn(handle_client(accepted, CallerPrincipal::LocalPeer { pid }, self.ctx.clone()));
        Line { stream: BufReader::new(stream), task, duplicate }
    }

    async fn child(&mut self, pane: &Pane) -> Line {
        pane.handle.write_input(b"child\n").unwrap();
        let (control, _) = timeout(LIMIT, self.control.accept()).await.unwrap().unwrap();
        let mut line = self.accept(control).await;
        assert!(line.greet(SessionMode::Local).await);
        line
    }

    async fn external(&mut self) -> Line {
        self.accept(UnixStream::connect(&self.path).await.unwrap()).await
    }
}

struct Line {
    stream: BufReader<UnixStream>,
    task: JoinHandle<()>,
    duplicate: std::os::unix::net::UnixStream,
}

fn hello(mode: SessionMode) -> HostRequest {
    HostRequest::Hello {
        protocol_version: PROTOCOL_VERSION,
        client_name: MEMBER_CLIENT.into(),
        min_protocol: None,
        max_protocol: None,
        client_version: None,
        session_mode: Some(mode),
        subscribe_events: None,
    }
}

fn bind(pass: Option<&str>, role: Option<MemberRole>, prior: Option<u64>) -> HostRequest {
    HostRequest::MemberMcpBind { member: pass.map(str::to_owned), role, prior }
}

fn inbox(pass: Option<&str>) -> HostRequest {
    HostRequest::Board {
        member: pass.map(str::to_owned),
        project: None,
        call: BoardCall::Inbox,
        session: Some("fixture-session".into()),
        op_id: Some("fixture-op".into()),
    }
}

impl Line {
    async fn send(&mut self, req: HostRequest) {
        let mut line = serde_json::to_vec(&WireFrame::Request { id: 1, req }).unwrap();
        line.push(b'\n');
        self.stream.write_all(&line).await.unwrap();
    }

    async fn receive(&mut self) -> HostResponse {
        let mut line = String::new();
        timeout(LIMIT, self.stream.read_line(&mut line)).await.unwrap().unwrap();
        let WireFrame::Response { id: 1, res } = serde_json::from_str(&line).unwrap() else {
            panic!("expected response")
        };
        res
    }

    async fn request(&mut self, req: HostRequest) -> HostResponse {
        self.send(req).await;
        self.receive().await
    }

    async fn greet(&mut self, mode: SessionMode) -> bool {
        let HostResponse::Hello { capabilities, .. } = self.request(hello(mode)).await else {
            panic!("expected Hello")
        };
        capabilities.iter().any(|c| c == MEMBER_MCP_CAPABILITY)
    }

    async fn refused(&mut self, req: HostRequest, expected: &str) {
        let HostResponse::Error { code, message } = self.request(req).await else { panic!("expected refusal") };
        assert_eq!(code, expected);
        assert!(message == "member board connection refused" || message == "malformed request frame");
    }

    async fn bind(&mut self, pane: &Pane, prior: Option<u64>) -> u64 {
        match self.request(bind(Some(&pane.pass), Some(pane.role), prior)).await {
            HostResponse::MemberMcpBound { link } => link,
            HostResponse::Error { code, .. } => panic!("expected bound, got {code}"),
            _ => panic!("expected bound"),
        }
    }

    async fn ready(&mut self, pane: &Pane, prior: Option<u64>) -> u64 {
        let id = self.bind(pane, prior).await;
        assert_eq!(self.request(HostRequest::MemberMcpReady).await, HostResponse::Ok);
        id
    }

    async fn close(self) {
        drop(self.stream);
        timeout(LIMIT, self.task).await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn valid_child_binds() {
    let mut s = Scene::new();
    for (name, role) in [("worker", MemberRole::Worker), ("chief", MemberRole::Chief)] {
        let pane = s.team.spawn(name, role);
        let mut child = s.child(&pane).await;
        let id = child.bind(&pane, None).await;
        assert_eq!(s.team.state(&pane), (State::Pending, None));
        s.team.untouched(&pane);
        assert_eq!(child.request(HostRequest::MemberMcpReady).await, HostResponse::Ok);
        assert_eq!(s.team.state(&pane), (State::Ready, Some(id)));
        s.team.untouched(&pane);
        let read = child.request(inbox(Some(&pane.pass))).await;
        let HostResponse::Board { reply, .. } = &read else { panic!("expected Inbox") };
        assert!(matches!(reply.as_ref(), BoardReply::Inbox { messages, again: false, .. } if messages.len() == 1));
        assert_eq!(child.request(inbox(Some(&pane.pass))).await, read);
        s.team.read(&pane);
        child.close().await;
        assert_eq!(s.team.state(&pane), (State::Lost(Loss::ConnectionClosed), Some(id)));
    }
}

#[tokio::test]
async fn member_mcp_is_advertised() {
    let mut s = Scene::new();
    let mut client = s.external().await;
    assert!(client.greet(SessionMode::Local).await);
    assert!(!persons_alone(&bind(None, None, None)));
    assert!(!persons_alone(&HostRequest::MemberMcpReady));
    client.close().await;
}

#[tokio::test]
async fn external_peer_with_valid_grant() {
    let mut s = Scene::new();
    let pane = s.team.spawn("a", MemberRole::Worker);
    let mut external = s.external().await;
    assert!(external.greet(SessionMode::Local).await);
    external.refused(bind(Some(&pane.pass), Some(pane.role), None), "peer-unverified").await;
    external.close().await;
    assert_eq!(s.team.state(&pane), (State::Pending, None));
    s.team.untouched(&pane);
}

#[tokio::test]
async fn sibling_grant_under_other_pane() {
    let mut s = Scene::new();
    let a = s.team.spawn("a", MemberRole::Worker);
    let b = s.team.spawn("b", MemberRole::Worker);
    let mut caller = s.child(&a).await;
    caller.refused(bind(Some(&b.pass), Some(b.role), None), "grant-invalid").await;
    caller.close().await;
    assert_eq!(s.team.state(&a), (State::Lost(Loss::GrantInvalid), None));
    assert_eq!(s.team.state(&b), (State::Pending, None));
    s.team.untouched(&a);
    s.team.untouched(&b);
}

#[tokio::test]
async fn unknown_sibling_root_does_not_block_verified_bind_or_reconnect() {
    let mut s = Scene::new();
    let a = s.team.spawn("a", MemberRole::Worker);
    let b = s.team.spawn("b", MemberRole::Worker);
    s.team.unknown_root(&b);

    // Test refusals while A is Pending so its healthy-link guard cannot mask a false fault.
    for pass in [&a.pass, &b.pass] {
        let mut unknown = s.child(&b).await;
        unknown.refused(bind(Some(pass), Some(b.role), None), "peer-unverified").await;
        unknown.close().await;
        assert_eq!(s.team.state(&a), (State::Pending, None));
        assert_eq!(s.team.state(&b), (State::Pending, None));
    }
    let mut first = s.child(&a).await;
    let prior = first.ready(&a, None).await;
    assert_eq!(s.team.state(&a), (State::Ready, Some(prior)));
    assert_eq!(s.team.state(&b), (State::Pending, None));
    first.close().await;
    assert_eq!(s.team.state(&a), (State::Lost(Loss::ConnectionClosed), Some(prior)));
    let mut again = s.child(&a).await;
    let current = again.ready(&a, Some(prior)).await;
    assert!(current > prior);
    assert_eq!(s.team.state(&a), (State::Ready, Some(current)));
    again.close().await;
    assert_eq!(s.team.state(&b), (State::Pending, None));
    s.team.untouched(&a);
    s.team.untouched(&b);
}

#[tokio::test]
async fn ambiguous_peer_is_not_attributed() {
    let mut s = Scene::new();
    let a = s.team.spawn("a", MemberRole::Worker);
    let b = s.team.spawn("b", MemberRole::Worker);
    s.team.share_root(&b, &a);
    for pass in [None, Some(a.pass.as_str())] {
        let mut caller = s.child(&a).await;
        caller.refused(bind(pass, Some(a.role), None), "peer-unverified").await;
        caller.close().await;
    }
    assert_eq!(s.team.state(&a), (State::Pending, None));
    assert_eq!(s.team.state(&b), (State::Pending, None));
}

#[tokio::test]
async fn missing_context_under_pane() {
    let mut s = Scene::new();
    let pane = s.team.spawn("a", MemberRole::Worker);
    let mut child = s.child(&pane).await;
    child.refused(bind(None, Some(pane.role), None), "member-context-missing").await;
    child.close().await;
    assert_eq!(s.team.state(&pane), (State::Lost(Loss::MemberContextMissing), None));
    s.team.untouched(&pane);
}

#[tokio::test]
async fn missing_role_with_valid_pass_and_wrong_role_control() {
    let mut s = Scene::new();
    let pane = s.team.spawn("a", MemberRole::Worker);
    for (pass, role, code, loss) in [
        (pane.pass.as_str(), None, "member-context-missing", Loss::MemberContextMissing),
        (pane.pass.as_str(), Some(MemberRole::Chief), "scope-mismatch", Loss::ScopeMismatch),
        ("unknown", None, "grant-invalid", Loss::GrantInvalid),
    ] {
        let mut child = s.child(&pane).await;
        child.refused(bind(Some(pass), role, None), code).await;
        child.close().await;
        assert_eq!(s.team.state(&pane), (State::Lost(loss), None));
    }
    s.team.revoke(&pane);
    let mut child = s.child(&pane).await;
    child.refused(bind(Some(&pane.pass), None, None), "grant-invalid").await;
    child.close().await;
    s.team.untouched(&pane);
}

#[tokio::test]
async fn bind_waits_for_installation() {
    let mut s = Scene::new();
    let pane = s.team.spawn("a", MemberRole::Worker);
    let mut child = s.child(&pane).await;
    let (release, task) = s.team.hold_turn();
    s.team.uninstall(&pane);
    child.send(bind(Some(&pane.pass), Some(pane.role), None)).await;
    assert!(timeout(Duration::from_millis(100), child.receive()).await.is_err());
    s.team.install(&pane);
    release.send(()).unwrap();
    task.await.unwrap();
    assert!(matches!(child.receive().await, HostResponse::MemberMcpBound { .. }));
    assert_eq!(child.request(HostRequest::MemberMcpReady).await, HostResponse::Ok);
    child.close().await;
}

#[tokio::test]
async fn old_prior_is_replaced() {
    let mut s = Scene::new();
    let pane = s.team.spawn("a", MemberRole::Worker);
    let mut a = s.child(&pane).await;
    let old = a.ready(&pane, None).await;
    let mut b = s.child(&pane).await;
    let current = b.ready(&pane, None).await;
    assert!(current > old);
    a.refused(inbox(Some(&pane.pass)), "connection-replaced").await;
    a.refused(HostRequest::MemberMcpReady, "connection-replaced").await;
    let mut late = s.child(&pane).await;
    late.refused(bind(Some(&pane.pass), Some(pane.role), Some(old)), "connection-replaced").await;
    late.close().await;
    a.close().await;
    assert_eq!(s.team.state(&pane), (State::Ready, Some(current)));
    b.close().await;
    let mut again = s.child(&pane).await;
    let id = again.ready(&pane, Some(current)).await;
    assert_eq!(s.team.state(&pane), (State::Ready, Some(id)));
    s.team.untouched(&pane);
    again.close().await;
}

#[tokio::test]
async fn replaced_child_cannot_return_after_newer_exit() {
    let mut s = Scene::new();
    let pane = s.team.spawn("a", MemberRole::Worker);
    let mut a = s.child(&pane).await;
    let old = a.ready(&pane, None).await;
    let mut pending = s.child(&pane).await;
    pending.bind(&pane, None).await;
    let mut b = s.child(&pane).await;
    let id = b.ready(&pane, None).await;
    b.close().await;
    a.refused(inbox(Some(&pane.pass)), "connection-replaced").await;
    pending.refused(HostRequest::MemberMcpReady, "connection-replaced").await;
    pending.close().await;
    let mut stale = s.child(&pane).await;
    stale.refused(bind(Some(&pane.pass), Some(pane.role), Some(old)), "connection-replaced").await;
    stale.close().await;
    assert_eq!(s.team.state(&pane), (State::Lost(Loss::ConnectionClosed), Some(id)));
    let mut fresh = s.child(&pane).await;
    let new = fresh.ready(&pane, None).await;
    a.close().await;
    assert_eq!(s.team.state(&pane), (State::Ready, Some(new)));
    fresh.close().await;
}

#[tokio::test]
async fn racing_reconnects_recheck_prior_on_ready() {
    let mut s = Scene::new();
    let pane = s.team.spawn("a", MemberRole::Worker);
    let mut first = s.child(&pane).await;
    let prior = first.ready(&pane, None).await;
    first.close().await;
    let mut a = s.child(&pane).await;
    let id = a.bind(&pane, Some(prior)).await;
    let mut b = s.child(&pane).await;
    assert!(b.bind(&pane, Some(prior)).await > id);
    assert_eq!(a.request(HostRequest::MemberMcpReady).await, HostResponse::Ok);
    b.refused(HostRequest::MemberMcpReady, "connection-replaced").await;
    b.close().await;
    assert_eq!(s.team.state(&pane), (State::Ready, Some(id)));
    a.close().await;
}

#[tokio::test]
async fn refused_or_half_open_keeps_current() {
    let mut s = Scene::new();
    let pane = s.team.spawn("a", MemberRole::Worker);
    let mut a = s.child(&pane).await;
    let id = a.ready(&pane, None).await;
    let mut b = s.child(&pane).await;
    b.bind(&pane, None).await;
    assert_eq!(s.team.state(&pane), (State::Ready, Some(id)));
    b.close().await;
    for (req, code) in [
        (bind(None, None, None), "member-context-missing"),
        (bind(Some(&pane.pass), None, None), "member-context-missing"),
        (bind(Some("wrong"), Some(pane.role), None), "grant-invalid"),
        (bind(Some(&pane.pass), Some(MemberRole::Counsel), None), "scope-mismatch"),
    ] {
        let mut other = s.child(&pane).await;
        other.refused(req, code).await;
        other.close().await;
        assert_eq!(s.team.state(&pane), (State::Ready, Some(id)));
    }
    s.team.untouched(&pane);
    a.close().await;
}

#[tokio::test]
async fn old_child_eof_after_new_run() {
    let mut s = Scene::new();
    let old = s.team.spawn("a", MemberRole::Worker);
    let mut a = s.child(&old).await;
    a.ready(&old, None).await;
    let pane = s.team.restart(&old);
    let mut b = s.child(&pane).await;
    let id = b.ready(&pane, None).await;
    a.refused(inbox(Some(&old.pass)), "pane-gone").await;
    a.close().await;
    assert_eq!(s.team.state(&pane), (State::Ready, Some(id)));
    b.close().await;
}

#[tokio::test]
async fn writer_loss_closes_link() {
    let mut s = Scene::new();
    let pane = s.team.spawn("a", MemberRole::Worker);
    let mut child = s.child(&pane).await;
    let id = child.ready(&pane, None).await;
    // Inject a host write failure through a duplicate of its actual socket. Shutting
    // down a peer reader alone does not reliably fail Unix socket writes on macOS.
    child.duplicate.shutdown(Shutdown::Write).unwrap();
    child.send(inbox(Some(&pane.pass))).await;
    // The child's write side is still open. Only a failed host write can end this loop.
    timeout(LIMIT, child.task).await.unwrap().unwrap();
    assert_eq!(s.team.state(&pane), (State::Lost(Loss::ConnectionClosed), Some(id)));
}

#[tokio::test]
async fn shutdown_and_cancellation_close_link() {
    for cancel in [true, false] {
        let mut s = Scene::new();
        let pane = s.team.spawn("a", MemberRole::Worker);
        let mut child = s.child(&pane).await;
        let id = child.ready(&pane, None).await;
        if cancel {
            child.task.abort();
            assert!(timeout(LIMIT, child.task).await.unwrap().unwrap_err().is_cancelled());
        } else {
            s.ctx.shutdown_tx.send(true).unwrap();
            timeout(LIMIT, child.task).await.unwrap().unwrap();
        }
        assert_eq!(s.team.state(&pane), (State::Lost(Loss::ConnectionClosed), Some(id)));
    }
}

#[tokio::test]
async fn eof_while_ready_waits_cannot_publish() {
    let mut s = Scene::new();
    let pane = s.team.spawn("a", MemberRole::Worker);
    let mut a = s.child(&pane).await;
    let id = a.ready(&pane, None).await;
    let mut b = s.child(&pane).await;
    b.bind(&pane, None).await;
    let (release, task) = s.team.hold_turn();
    b.send(HostRequest::MemberMcpReady).await;
    assert!(timeout(Duration::from_millis(100), b.receive()).await.is_err());
    b.close().await;
    release.send(()).unwrap();
    task.await.unwrap();
    let mut c = s.child(&pane).await;
    c.bind(&pane, Some(id)).await;
    assert_eq!(s.team.state(&pane), (State::Ready, Some(id)));
    c.close().await;
    a.close().await;
}

#[tokio::test]
async fn grant_generation_and_task_are_rechecked() {
    let mut s = Scene::new();
    let pane = s.team.spawn("a", MemberRole::Worker);
    let mut a = s.child(&pane).await;
    a.bind(&pane, None).await;
    s.team.revoke(&pane);
    a.refused(HostRequest::MemberMcpReady, "grant-invalid").await;
    a.close().await;
    let pane = s.team.restart(&pane);
    s.team.wrong_generation(&pane);
    let mut b = s.child(&pane).await;
    b.refused(bind(Some(&pane.pass), Some(pane.role), None), "grant-invalid").await;
    b.close().await;
    let pane = s.team.restart(&pane);
    let mut c = s.child(&pane).await;
    c.bind(&pane, None).await;
    s.team.unassign(&pane);
    c.refused(HostRequest::MemberMcpReady, "scope-mismatch").await;
    c.close().await;
    assert_eq!(s.team.state(&pane), (State::Pending, None));
    let mut d = s.child(&pane).await;
    d.refused(bind(Some(&pane.pass), Some(pane.role), None), "scope-mismatch").await;
    d.close().await;
    assert_eq!(s.team.state(&pane), (State::Lost(Loss::ScopeMismatch), None));
}

#[tokio::test]
async fn dedicated_line_never_falls_back_to_person_or_dispatch() {
    let mut s = Scene::new();
    let pane = s.team.spawn("a", MemberRole::Worker);
    let mut child = s.child(&pane).await;
    child.bind(&pane, None).await;
    child.refused(inbox(Some(&pane.pass)), "link-not-ready").await;
    child.refused(hello(SessionMode::RemoteDesktop), "invalid-frame").await;
    child.refused(bind(Some(&pane.pass), Some(pane.role), None), "invalid-frame").await;
    assert_eq!(child.request(HostRequest::MemberMcpReady).await, HostResponse::Ok);
    for req in [HostRequest::MemberMcpReady, HostRequest::Ping, HostRequest::Shutdown, HostRequest::PaneList] {
        child.refused(req, "invalid-frame").await;
    }
    child.refused(inbox(None), "scope-mismatch").await;
    child.refused(inbox(Some("wrong")), "scope-mismatch").await;
    let mut started = inbox(Some(&pane.pass));
    if let HostRequest::Board { call, .. } = &mut started {
        *call = BoardCall::Started;
    }
    s.team.untouched(&pane);
    assert_eq!(child.request(started).await, HostResponse::Board { reply: Box::new(BoardReply::Heard), waiting: 0 });
    assert!(matches!(child.request(inbox(Some(&pane.pass))).await, HostResponse::Board { .. }));
    assert_eq!(s.team.state(&pane).0, State::Ready);
    s.team.read(&pane);
    child.close().await;
}

#[tokio::test]
async fn remote_and_out_of_order_requests_are_refused() {
    let mut s = Scene::new();
    for mode in [SessionMode::RemoteCli, SessionMode::RemoteDesktop] {
        let mut client = s.external().await;
        assert!(!client.greet(mode).await);
        client.refused(bind(None, None, None), "peer-unverified").await;
        client.close().await;
    }
    let mut client = s.external().await;
    client.refused(bind(None, None, None), "handshake-required").await;
    client.close().await;
    for (req, code) in [
        (HostRequest::MemberMcpReady, "invalid-frame"),
        (inbox(None), "link-not-ready"),
        (hello(SessionMode::Local), "invalid-frame"),
        (HostRequest::Ping, "invalid-frame"),
    ] {
        let mut client = s.external().await;
        assert!(client.greet(SessionMode::Local).await);
        client.refused(req, code).await;
        client.close().await;
    }
    // A normal client still handles ordinary requests. It cannot change to a member line.
    let mut client = s.external().await;
    let mut ordinary = hello(SessionMode::Local);
    if let HostRequest::Hello { client_name, .. } = &mut ordinary {
        *client_name = "ordinary".into();
    }
    assert!(matches!(client.request(ordinary).await, HostResponse::Hello { .. }));
    assert_eq!(client.request(HostRequest::Ping).await, HostResponse::Pong);
    client.refused(bind(None, None, None), "invalid-frame").await;
    client.close().await;
}

#[tokio::test]
async fn malformed_bind_does_not_echo_input_or_fall_back() {
    let mut s = Scene::new();
    let mut client = s.external().await;
    assert!(client.greet(SessionMode::Local).await);
    client
        .stream
        .write_all(b"{\"frame\":\"request\",\"id\":1,\"op\":\"memberMcpBind\",\"role\":\"private-fixture\"}\n")
        .await
        .unwrap();
    let HostResponse::Error { code, message } = client.receive().await else { panic!("expected refusal") };
    assert_eq!(code, "invalid-frame");
    assert!(!message.contains("private-fixture"));
    timeout(LIMIT, client.task).await.unwrap().unwrap();
}

#[tokio::test]
async fn role_change_opt_out_and_host_close() {
    let mut s = Scene::new();
    let pane = s.team.spawn("a", MemberRole::Worker);
    let mut a = s.child(&pane).await;
    a.bind(&pane, None).await;
    s.team.change_role(&pane);
    a.refused(HostRequest::MemberMcpReady, "scope-mismatch").await;
    a.close().await;
    s.team.opt_out(&pane);
    let mut b = s.child(&pane).await;
    b.refused(bind(Some(&pane.pass), Some(pane.role), None), "peer-unverified").await;
    b.close().await;
    let seat = s.team.spawn("chief", MemberRole::Chief);
    let mut c = s.child(&seat).await;
    c.bind(&seat, None).await;
    s.team.rt.closing();
    c.refused(HostRequest::MemberMcpReady, "pane-gone").await;
    c.close().await;
    assert_eq!(s.team.state(&seat), (State::Pending, None));
}

#[test]
fn wire_debug_does_not_include_launch_or_board_data() {
    let private = "private-fixture";
    for req in [bind(Some(private), None, None), inbox(Some(private))] {
        let frame = WireFrame::Request { id: 1, req };
        assert!(!format!("{frame:?}").contains(private));
    }
}

#[tokio::test]
async fn read_error_closes_link_without_waiting_for_eof() {
    let mut s = Scene::new();
    let pane = s.team.spawn("a", MemberRole::Worker);
    let mut child = s.child(&pane).await;
    let id = child.ready(&pane, None).await;
    child.stream.write_all(b"\xff\n").await.unwrap();
    timeout(LIMIT, child.task).await.unwrap().unwrap();
    assert_eq!(s.team.state(&pane), (State::Lost(Loss::ConnectionClosed), Some(id)));
}

#[tokio::test]
async fn absent_pid_does_not_attribute_a_valid_pass() {
    let mut s = Scene::new();
    let pane = s.team.spawn("a", MemberRole::Worker);
    pane.handle.write_input(b"child\n").unwrap();
    let (control, _) = timeout(LIMIT, s.control.accept()).await.unwrap().unwrap();
    let (accepted, _) = timeout(LIMIT, s.host.accept()).await.unwrap().unwrap();
    let duplicate = std::os::unix::net::UnixStream::from(accepted.as_fd().try_clone_to_owned().unwrap());
    // Simulate an OS that cannot supply this connection's PID.
    let task = tokio::spawn(handle_client(accepted, CallerPrincipal::LocalPeer { pid: None }, s.ctx.clone()));
    let mut child = Line { stream: BufReader::new(control), task, duplicate };
    assert!(child.greet(SessionMode::Local).await);
    child.refused(bind(Some(&pane.pass), Some(pane.role), None), "peer-unverified").await;
    child.close().await;
    assert_eq!(s.team.state(&pane), (State::Pending, None));
}

#[tokio::test]
async fn verified_board_frames_recheck_scope_before_looks_and_replay() {
    let mut scene = Scene::new();
    let pane = scene.team.spawn("worker", MemberRole::Worker);
    let mut child = scene.child(&pane).await;
    let id = child.ready(&pane, None).await;
    let mut look = inbox(Some(&pane.pass));
    if let HostRequest::Board { call, session, .. } = &mut look {
        *call = BoardCall::Started;
        *session = Some("stale".into());
    }
    assert!(matches!(child.request(inbox(Some(&pane.pass))).await, HostResponse::Board { .. }));
    scene.team.read(&pane);
    scene.team.unassign(&pane);
    child.refused(look.clone(), "scope-mismatch").await;
    child.refused(inbox(Some(&pane.pass)), "scope-mismatch").await;
    scene.team.revoke(&pane);
    child.refused(look, "grant-invalid").await;
    child.refused(inbox(Some(&pane.pass)), "grant-invalid").await;
    assert_eq!(scene.team.state(&pane), (State::Ready, Some(id)));
    scene.team.read(&pane);
    scene.team.rt.closing();
    child.refused(inbox(Some(&pane.pass)), "pane-gone").await;
    child.close().await;
}

#[tokio::test]
async fn global_events_restricted_to_verified_person_sessions() {
    use tokio::io::AsyncBufReadExt as _;

    let mut scene = Scene::new();
    let pane = scene.team.spawn("worker", MemberRole::Worker);

    let trigger_events = |ctx: &Arc<ClientContext>, desktop: &Arc<DesktopService>, label: &str| {
        let desktop = Arc::clone(desktop);
        let browser = Arc::clone(&ctx.browser);
        let identity = Arc::clone(&ctx.identity);
        let host_env = Arc::clone(&ctx.host_env);
        let board = ctx.board.clone().unwrap();
        let host_id = ctx.identity.host_id.clone();
        let boot_id = ctx.identity.boot_id.clone();
        let label = label.to_owned();
        async move {
            let _ = desktop.controller().supervise_arm(999, Some(&host_id), Some(&boot_id), Some(5_000)).unwrap();
            let _ = desktop.controller().force_stop(Some(&host_id), Some(&boot_id)).unwrap();
            let _ = browser.handle_host_request(HostRequest::BrowserAuthStop, &identity, &host_env, None);
            board
                .handle(
                    None,
                    Some("fixture"),
                    None,
                    None,
                    BoardCall::TaskNew {
                        title: label,
                        brief: "trigger board change".into(),
                        assignee: None,
                        role: None,
                        tier: None,
                        after: None,
                        needs: None,
                        checks: None,
                        specs: None,
                        blind: false,
                    },
                )
                .unwrap();
        }
    };

    async fn read_event_kinds(stream: &mut BufReader<UnixStream>) -> Vec<&'static str> {
        let mut kinds = Vec::new();
        let until = tokio::time::Instant::now() + Duration::from_millis(250);
        loop {
            let mut line = String::new();
            match tokio::time::timeout_at(until, stream.read_line(&mut line)).await {
                Ok(Ok(n)) if n > 0 => {
                    if let Ok(WireFrame::Event { ev }) = serde_json::from_str::<WireFrame>(line.trim()) {
                        match ev {
                            HostEvent::BoardChanged { .. } => kinds.push("board"),
                            HostEvent::DesktopLeaseChanged { .. } => kinds.push("lease"),
                            HostEvent::BrowserAuthChanged { .. } => kinds.push("browser_auth"),
                            _ => {}
                        }
                    }
                }
                _ => break,
            }
        }
        kinds
    }

    // 1. Socket accepted BEFORE `Hello` receives ZERO global events.
    let mut pre_hello = scene.external().await;
    trigger_events(&scene.ctx, &scene.ctx.desktop, "pre-hello").await;
    assert!(read_event_kinds(&mut pre_hello.stream).await.is_empty(), "pre-Hello must receive zero global events");
    pre_hello.close().await;

    // 2. Process running INSIDE a team member's PTY pane requesting `subscribe_events: Some(true)`:
    //    `Hello` succeeds (member CLIs must still connect), yet receives ZERO global events!
    pane.handle.write_input(b"child\n").unwrap();
    let (control, _) = timeout(LIMIT, scene.control.accept()).await.unwrap().unwrap();
    let mut inside_pane = scene.accept(control).await;
    let hello_sub = HostRequest::Hello {
        protocol_version: PROTOCOL_VERSION,
        client_name: "in-pane-cli".into(),
        min_protocol: None,
        max_protocol: None,
        client_version: None,
        session_mode: Some(SessionMode::Local),
        subscribe_events: Some(true),
    };
    assert!(matches!(inside_pane.request(hello_sub.clone()).await, HostResponse::Hello { .. }));
    trigger_events(&scene.ctx, &scene.ctx.desktop, "in-pane").await;
    assert!(
        read_event_kinds(&mut inside_pane.stream).await.is_empty(),
        "in-pane peer must receive zero global events even when asking for subscribe_events"
    );
    inside_pane.close().await;

    // 3. External peer with `subscribe_events: None` or `Some(false)` receives ZERO global events.
    let mut no_sub = scene.external().await;
    let hello_no_sub = HostRequest::Hello {
        protocol_version: PROTOCOL_VERSION,
        client_name: "external-cli".into(),
        min_protocol: None,
        max_protocol: None,
        client_version: None,
        session_mode: Some(SessionMode::Local),
        subscribe_events: None,
    };
    assert!(matches!(no_sub.request(hello_no_sub).await, HostResponse::Hello { .. }));
    trigger_events(&scene.ctx, &scene.ctx.desktop, "no-sub").await;
    assert!(
        read_event_kinds(&mut no_sub.stream).await.is_empty(),
        "default Local Hello must receive zero global events"
    );
    no_sub.close().await;

    // 4. Verified Person peer (outside any member pane) with `subscribe_events: Some(true)`
    //    receives BOTH `BoardChanged` and `DesktopLeaseChanged` — AND immediately stops once it
    //    sends a member-scoped `HostRequest::Board { member: Some(_), .. }` (even after re-Hello).
    let mut person = scene.external().await;
    assert!(matches!(person.request(hello_sub.clone()).await, HostResponse::Hello { .. }));
    trigger_events(&scene.ctx, &scene.ctx.desktop, "person-ok").await;
    let seen = read_event_kinds(&mut person.stream).await;
    assert!(
        seen.contains(&"board") && seen.contains(&"lease") && seen.contains(&"browser_auth"),
        "verified Person must receive board, lease, and browser_auth events: {seen:?}"
    );

    // Transitioning to a member-scoped request immediately aborts global subscriptions permanently.
    let _ = person.request(inbox(Some(&pane.pass))).await;
    // Drain any events already enqueued before the member-scoped request landed.
    let _ = read_event_kinds(&mut person.stream).await;
    // Even re-sending `Hello { subscribe_events: Some(true) }` cannot revive global subscriptions.
    assert!(matches!(person.request(hello_sub).await, HostResponse::Hello { .. }));
    trigger_events(&scene.ctx, &scene.ctx.desktop, "after-member-scoped").await;
    assert!(
        read_event_kinds(&mut person.stream).await.is_empty(),
        "connection that issued member-scoped Board call must receive zero global events thereafter"
    );
    person.close().await;
}

#[tokio::test]
async fn browser_login_dismiss_and_auth_events_refuse_member_and_counsel_sockets() {
    let mut scene = Scene::new();
    let worker_pane = scene.team.spawn("worker", MemberRole::Worker);
    let counsel_pane = scene.team.spawn("counsel", MemberRole::Counsel);

    let hello_sub = HostRequest::Hello {
        protocol_version: PROTOCOL_VERSION,
        client_name: "in-pane-cli".into(),
        min_protocol: None,
        max_protocol: None,
        client_version: None,
        session_mode: Some(SessionMode::Local),
        subscribe_events: Some(true),
    };

    // Member and Counsel sockets inside PTY panes MUST be refused `BrowserLoginDismiss` and
    // `BrowserLoginDone`, and NEVER receive `BrowserAuthChanged`.
    for pane in [&worker_pane, &counsel_pane] {
        pane.handle.write_input(b"child\n").unwrap();
        let (control, _) = timeout(LIMIT, scene.control.accept()).await.unwrap().unwrap();
        let mut in_pane = scene.accept(control).await;
        assert!(matches!(in_pane.request(hello_sub.clone()).await, HostResponse::Hello { .. }));
        for request in [
            HostRequest::BrowserLoginDismiss { request_id: "login-1".into() },
            HostRequest::BrowserLoginDone { request_id: "login-1".into() },
        ] {
            let resp = in_pane.request(request.clone()).await;
            assert!(
                matches!(resp, HostResponse::Error { ref code, .. } if code == "not-allowed"),
                "in-pane socket must be refused {request:?}: {resp:?}"
            );
        }
        // Trigger a browser auth broadcast; member/Counsel socket must receive ZERO events.
        let _ = scene.ctx.browser.handle_host_request(
            HostRequest::BrowserAuthStop,
            &scene.ctx.identity,
            &scene.ctx.host_env,
            None,
        );
        let mut line = String::new();
        assert!(
            tokio::time::timeout(Duration::from_millis(150), in_pane.stream.read_line(&mut line)).await.is_err(),
            "in-pane member/Counsel socket must never receive BrowserAuthChanged: {line:?}"
        );
        in_pane.close().await;
    }

    // Verified Person socket outside any member pane CAN call both: a missing request may be
    // dismissed again, an empty name is invalid, and nothing is done before the browser is connected.
    let mut person = scene.external().await;
    assert!(matches!(person.request(hello_sub).await, HostResponse::Hello { .. }));
    let empty_err = person.request(HostRequest::BrowserLoginDismiss { request_id: "  ".into() }).await;
    assert!(matches!(empty_err, HostResponse::Error { ref code, .. } if code == "invalid-request"), "{empty_err:?}");
    let ok = person.request(HostRequest::BrowserLoginDismiss { request_id: "login-missing".into() }).await;
    assert!(matches!(ok, HostResponse::BrowserAuth { .. }), "{ok:?}");
    for (request_id, refusal) in [("", "invalid-request"), ("login-missing", "browser-not-connected")] {
        let done = person.request(HostRequest::BrowserLoginDone { request_id: request_id.into() }).await;
        assert!(matches!(done, HostResponse::Error { ref code, .. } if code == refusal), "{done:?}");
    }
    person.close().await;
}

/// `m-6098` end-to-end `HostServer` + SQLite restart & IPC supervision recovery regression:
/// - Selecting `ConsensFlow` in `HostCapabilitiesSet` alone does NOT set `enabled = true`.
/// - Persisted `enabled = true` survives host restart (`enabled = true, armed = false` on startup)
///   and restores cleanly via `DesktopSuperviseArm { auto_restore: true }` pinned to new `boot_id`.
/// - Explicit `DesktopLeaseForceStop` persists `enabled = false` + `stop_latched = true` and wins
///   over delayed `DesktopSuperviseRenew`, delayed `auto_restore: true`, and host restart.
/// - Screen lock, missing OS Accessibility permission, and `ExternalBusy` are never overridden by
///   `auto_restore: true`.
#[tokio::test]
async fn persistent_desktop_enable_survives_host_restart_enforces_stop_and_blocks_locked_or_unprivileged_auto_restore()
{
    use crate::desktop::agent_desktop::{AgentDesktopConfig, AgentDesktopEngine};
    use crate::desktop::preflight::PreflightOverride;
    use crate::desktop::session_lock::{DesktopSessionLock, SessionLockMetadata, DESKTOP_LOCK_PATH_ENV};
    use crate::desktop::{Desktop, DesktopLeaseController, DesktopService};
    use crate::lease::{DesktopLeaseConfig, DesktopLeaseManager};
    use crate::{BoardConfig, HostClient, HostServer};
    use cf_base::env::Env;
    use cf_proto::{CapabilityMode, DesktopLeaseState};

    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("host.sock");
    let ledger_path = tmp.path().join("board.sqlite3");
    let lock_path = tmp.path().join("desktop.lock");
    let env = Env::from_pairs([
        ("CONSENSFLOW4_HOME", tmp.path().to_string_lossy().as_ref()),
        (DESKTOP_LOCK_PATH_ENV, lock_path.to_string_lossy().as_ref()),
    ]);

    let make_desktop = |preflight: PreflightOverride| {
        let engine = Arc::new(AgentDesktopEngine::with_config(AgentDesktopConfig {
            preflight_override: Some(preflight),
            ..AgentDesktopConfig::default()
        }));
        let mgr = Arc::new(DesktopLeaseManager::with_config(DesktopLeaseConfig {
            min_supervise_ttl_ms: 100,
            max_supervise_ttl_ms: 30_000,
            recovery_wait: Duration::from_millis(200),
            session_lock: Some(DesktopSessionLock::at(&lock_path)),
            ..DesktopLeaseConfig::default()
        }));
        Arc::new(DesktopService::with_adapter_and_controller(
            engine as Arc<dyn Desktop>,
            Arc::new(DesktopLeaseController::with_manager(mgr)),
        ))
    };

    let start_host = |desktop: Arc<DesktopService>| {
        let cfg = BoardConfig {
            ledger_path: ledger_path.clone(),
            launches_root: tmp.path().join("launches"),
            cf4: PathBuf::from("/bin/true"),
            env: env.clone(),
            harnesses: Vec::new(),
            leftovers: crate::Leftovers::default(),
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };
        let srv = Arc::new(HostServer::new(&sock).with_desktop(desktop).with_board(cfg));
        let shutdown = srv.shutdown_handle();
        let run_srv = Arc::clone(&srv);
        let task = tokio::spawn(async move { run_srv.run().await });
        (shutdown, task)
    };

    let connect = || async {
        for _ in 0..100 {
            if let Ok(pair) = HostClient::connect(&sock, "ui-client").await {
                return pair;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("host did not become ready on {}", sock.display());
    };

    // --- Boot 1: ConsensFlow capability alone NEVER enables; explicit Enable persists enabled=true ---
    {
        let (shutdown, task) = start_host(make_desktop(PreflightOverride::ready_for("macos")));
        let (client, hello) = connect().await;
        let (host_id, boot_1) = match hello {
            HostResponse::Hello { host_id, boot_id, .. } => (host_id, boot_id),
            other => panic!("expected Hello, got {other:?}"),
        };

        // Setting computer_use=ConsensFlow MUST NOT set enabled=true!
        let caps_res = client
            .request(HostRequest::HostCapabilitiesSet {
                browser_use: None,
                computer_use: Some(CapabilityMode::ConsensFlow),
                native_memory_enabled: None,
            })
            .await
            .unwrap();
        assert!(matches!(caps_res, HostResponse::HostCapabilities { .. }), "{caps_res:?}");

        let status = match client.request(HostRequest::DesktopLeaseStatus).await.unwrap() {
            HostResponse::DesktopLeaseStatus { snapshot } => snapshot,
            other => panic!("expected DesktopLeaseStatus, got {other:?}"),
        };
        assert!(!status.enabled && !status.armed, "provider switch alone must not enable");

        // `auto_restore: true` MUST be rejected while enabled == false!
        let rejected = client
            .request(HostRequest::DesktopSuperviseArm {
                expected_host_id: Some(host_id.clone()),
                expected_boot_id: Some(boot_1.clone()),
                ttl_ms: Some(10_000),
                auto_restore: true,
            })
            .await
            .unwrap();
        assert!(matches!(rejected, HostResponse::Error { .. }), "auto_restore must fail when disabled: {rejected:?}");

        // Explicit user Enable (`auto_restore: false`) persists enabled=true & arms live supervision.
        let armed = match client
            .request(HostRequest::DesktopSuperviseArm {
                expected_host_id: Some(host_id),
                expected_boot_id: Some(boot_1),
                ttl_ms: Some(10_000),
                auto_restore: false,
            })
            .await
            .unwrap()
        {
            HostResponse::DesktopLeaseStatus { snapshot } => snapshot,
            other => panic!("expected armed snapshot, got {other:?}"),
        };
        assert!(armed.enabled && armed.armed && !armed.stop_latched);

        drop(client);
        let _ = shutdown.send(true);
        task.await.unwrap().unwrap();
    }

    // --- Boot 2: Restart preserves enabled=true with armed=false; auto_restore succeeds on new boot_id;
    //             Stop persists enabled=false and blocks delayed renew & delayed auto_restore ---
    {
        let (shutdown, task) = start_host(make_desktop(PreflightOverride::ready_for("macos")));
        let (client, hello) = connect().await;
        let (host_id, boot_2) = match hello {
            HostResponse::Hello { host_id, boot_id, .. } => (host_id, boot_id),
            other => panic!("expected Hello, got {other:?}"),
        };

        let on_boot = match client.request(HostRequest::DesktopLeaseStatus).await.unwrap() {
            HostResponse::DesktopLeaseStatus { snapshot } => snapshot,
            other => panic!("expected DesktopLeaseStatus, got {other:?}"),
        };
        assert!(on_boot.enabled, "persisted enabled=true MUST survive host restart");
        assert!(!on_boot.armed, "host MUST start disarmed until UI reconnects");
        assert!(!on_boot.stop_latched);

        // ExternalBusy blocks auto_restore without silently taking over!
        let ext_guard = DesktopSessionLock::at(&lock_path)
            .try_acquire(&SessionLockMetadata {
                host_id: "other-host".into(),
                boot_id: "other-boot".into(),
                host_label: "Other".into(),
                pid: 99999,
                session_label: None,
                project_slug: "ext".into(),
                member: "w1".into(),
                acquired_at_ms: 1,
            })
            .unwrap();
        let ext_err = client
            .request(HostRequest::DesktopSuperviseArm {
                expected_host_id: Some(host_id.clone()),
                expected_boot_id: Some(boot_2.clone()),
                ttl_ms: Some(10_000),
                auto_restore: true,
            })
            .await
            .unwrap();
        assert!(matches!(ext_err, HostResponse::Error { .. }), "ExternalBusy must refuse auto_restore: {ext_err:?}");
        drop(ext_guard);

        // Once free, `auto_restore: true` restores supervision cleanly!
        let restored = match client
            .request(HostRequest::DesktopSuperviseArm {
                expected_host_id: Some(host_id.clone()),
                expected_boot_id: Some(boot_2.clone()),
                ttl_ms: Some(10_000),
                auto_restore: true,
            })
            .await
            .unwrap()
        {
            HostResponse::DesktopLeaseStatus { snapshot } => snapshot,
            other => panic!("expected restored snapshot, got {other:?}"),
        };
        assert!(restored.enabled && restored.armed);

        // Explicit Stop / Disable ALWAYS wins!
        let stop_ack = client
            .request(HostRequest::DesktopLeaseForceStop {
                expected_host_id: Some(host_id.clone()),
                expected_boot_id: Some(boot_2.clone()),
            })
            .await
            .unwrap();
        match stop_ack {
            HostResponse::DesktopStopAck { received, completed, snapshot } => {
                assert!(received && completed);
                assert!(!snapshot.enabled && !snapshot.armed && snapshot.stop_latched);
                assert_eq!(snapshot.state, DesktopLeaseState::StoppedLatched);
            }
            other => panic!("expected DesktopStopAck, got {other:?}"),
        }

        // Delayed renew AND delayed `auto_restore: true` are BOTH rejected after Stop!
        let late_renew = client
            .request(HostRequest::DesktopSuperviseRenew {
                expected_host_id: Some(host_id.clone()),
                expected_boot_id: Some(boot_2.clone()),
                ttl_ms: Some(10_000),
            })
            .await
            .unwrap();
        assert!(matches!(late_renew, HostResponse::Error { .. }), "{late_renew:?}");
        let late_restore = client
            .request(HostRequest::DesktopSuperviseArm {
                expected_host_id: Some(host_id),
                expected_boot_id: Some(boot_2),
                ttl_ms: Some(10_000),
                auto_restore: true,
            })
            .await
            .unwrap();
        assert!(matches!(late_restore, HostResponse::Error { .. }), "{late_restore:?}");

        drop(client);
        let _ = shutdown.send(true);
        task.await.unwrap().unwrap();
    }

    // --- Boot 3: Restart after Stop stays disabled; auto_restore rejected; explicit re-enable works ---
    {
        let (shutdown, task) = start_host(make_desktop(PreflightOverride::ready_for("macos")));
        let (client, hello) = connect().await;
        let (host_id, boot_3) = match hello {
            HostResponse::Hello { host_id, boot_id, .. } => (host_id, boot_id),
            other => panic!("expected Hello, got {other:?}"),
        };
        let status = match client.request(HostRequest::DesktopLeaseStatus).await.unwrap() {
            HostResponse::DesktopLeaseStatus { snapshot } => snapshot,
            other => panic!("expected DesktopLeaseStatus, got {other:?}"),
        };
        assert!(!status.enabled && !status.armed, "Stop must persist enabled=false across restart");

        let denied = client
            .request(HostRequest::DesktopSuperviseArm {
                expected_host_id: Some(host_id.clone()),
                expected_boot_id: Some(boot_3.clone()),
                ttl_ms: Some(10_000),
                auto_restore: true,
            })
            .await
            .unwrap();
        assert!(matches!(denied, HostResponse::Error { .. }), "auto_restore must fail after Stop+restart");

        // Re-enable explicitly for Boot 4 OS-blocker checks.
        let re_enabled = match client
            .request(HostRequest::DesktopSuperviseArm {
                expected_host_id: Some(host_id),
                expected_boot_id: Some(boot_3),
                ttl_ms: Some(10_000),
                auto_restore: false,
            })
            .await
            .unwrap()
        {
            HostResponse::DesktopLeaseStatus { snapshot } => snapshot,
            other => panic!("expected re-enabled snapshot, got {other:?}"),
        };
        assert!(re_enabled.enabled && re_enabled.armed);

        drop(client);
        let _ = shutdown.send(true);
        task.await.unwrap().unwrap();
    }

    // --- Boot 4 & 5: Locked screen AND missing OS Accessibility permission refuse `auto_restore: true` ---
    for (label, preflight) in [
        (
            "screen locked",
            PreflightOverride {
                session_class: Some("macos-locked".to_owned()),
                ..PreflightOverride::ready_for("macos")
            },
        ),
        (
            "missing accessibility",
            PreflightOverride { accessibility_granted: Some(Some(false)), ..PreflightOverride::ready_for("macos") },
        ),
    ] {
        let (shutdown, task) = start_host(make_desktop(preflight));
        let (client, hello) = connect().await;
        let (host_id, boot_id) = match hello {
            HostResponse::Hello { host_id, boot_id, .. } => (host_id, boot_id),
            other => panic!("expected Hello, got {other:?}"),
        };
        let err = client
            .request(HostRequest::DesktopSuperviseArm {
                expected_host_id: Some(host_id),
                expected_boot_id: Some(boot_id),
                ttl_ms: Some(10_000),
                auto_restore: true,
            })
            .await
            .unwrap();
        assert!(matches!(err, HostResponse::Error { .. }), "{label}: auto_restore MUST NOT override OS state: {err:?}");
        let snap = match client.request(HostRequest::DesktopLeaseStatus).await.unwrap() {
            HostResponse::DesktopLeaseStatus { snapshot } => snapshot,
            other => panic!("expected DesktopLeaseStatus, got {other:?}"),
        };
        assert!(snap.enabled && !snap.armed, "{label}: must keep enabled=true while remaining disarmed");
        drop(client);
        let _ = shutdown.send(true);
        task.await.unwrap().unwrap();
    }

    // --- Boot 6: Provider switch ConsensFlow -> Native atomically clears persisted enabled=false
    //             in SQLite, and restarting + switching back to ConsensFlow stays disabled! ---
    {
        let (shutdown, task) = start_host(make_desktop(PreflightOverride::ready_for("macos")));
        let (client, hello) = connect().await;
        let (host_id, boot_6) = match hello {
            HostResponse::Hello { host_id, boot_id, .. } => (host_id, boot_id),
            other => panic!("expected Hello, got {other:?}"),
        };
        // Currently enabled=true from Boot 3 -> restore supervision, then switch provider to Native!
        let restored = match client
            .request(HostRequest::DesktopSuperviseArm {
                expected_host_id: Some(host_id),
                expected_boot_id: Some(boot_6),
                ttl_ms: Some(10_000),
                auto_restore: true,
            })
            .await
            .unwrap()
        {
            HostResponse::DesktopLeaseStatus { snapshot } => snapshot,
            other => panic!("expected restored snapshot, got {other:?}"),
        };
        assert!(restored.enabled && restored.armed);

        let to_native = client
            .request(HostRequest::HostCapabilitiesSet {
                browser_use: None,
                computer_use: Some(CapabilityMode::Native),
                native_memory_enabled: None,
            })
            .await
            .unwrap();
        assert!(matches!(to_native, HostResponse::HostCapabilities { .. }), "{to_native:?}");

        let after_native = match client.request(HostRequest::DesktopLeaseStatus).await.unwrap() {
            HostResponse::DesktopLeaseStatus { snapshot } => snapshot,
            other => panic!("expected DesktopLeaseStatus, got {other:?}"),
        };
        assert!(!after_native.enabled && !after_native.armed);

        drop(client);
        let _ = shutdown.send(true);
        task.await.unwrap().unwrap();
    }

    // Reopen SQLite directly and restart host: consent MUST remain false even after switching back to ConsensFlow!
    {
        let ledger = cf_ledger::Ledger::open(&ledger_path).unwrap();
        assert!(
            !ledger.desktop_control_enabled().unwrap(),
            "switching provider away from ConsensFlow must atomically persist enabled=false in SQLite"
        );
        drop(ledger);

        let (shutdown, task) = start_host(make_desktop(PreflightOverride::ready_for("macos")));
        let (client, hello) = connect().await;
        let (host_id, boot_7) = match hello {
            HostResponse::Hello { host_id, boot_id, .. } => (host_id, boot_id),
            other => panic!("expected Hello, got {other:?}"),
        };
        let _ = client
            .request(HostRequest::HostCapabilitiesSet {
                browser_use: None,
                computer_use: Some(CapabilityMode::ConsensFlow),
                native_memory_enabled: None,
            })
            .await
            .unwrap();
        let status = match client.request(HostRequest::DesktopLeaseStatus).await.unwrap() {
            HostResponse::DesktopLeaseStatus { snapshot } => snapshot,
            other => panic!("expected DesktopLeaseStatus, got {other:?}"),
        };
        assert!(
            !status.enabled && !status.armed,
            "re-selecting ConsensFlow after restart must not grant implicit enable"
        );
        let denied = client
            .request(HostRequest::DesktopSuperviseArm {
                expected_host_id: Some(host_id),
                expected_boot_id: Some(boot_7),
                ttl_ms: Some(10_000),
                auto_restore: true,
            })
            .await
            .unwrap();
        assert!(matches!(denied, HostResponse::Error { .. }), "{denied:?}");

        drop(client);
        let _ = shutdown.send(true);
        task.await.unwrap().unwrap();
    }
}
