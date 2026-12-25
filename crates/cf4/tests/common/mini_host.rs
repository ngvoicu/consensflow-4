//! A real `HostServer` in this process, on a home of its own, for the suites that drive `cf4`
//! against one: its socket, ledger and launches are under one scratch folder, and its harnesses
//! are the suite's stand-ins. Taken in by path (`#[path = "common/mini_host.rs"]`), apart from
//! the other suites' scene.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::future::{poll_fn, Future as _};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use cf_base::env::Env;
use cf_harness::{
    DeliveryDoor, Harness, HarnessCapabilities, HarnessMeta, InstallPaths, LaunchFile, LaunchSpec, MemberLaunch,
    StatusSource,
};
use cf_host::{BoardConfig, HostClient, HostServer, Leftovers};
use cf_proto::board::MemberSpec;
use cf_proto::{BoardCall, BoardReply, HostRequest, HostResponse, MemberRole, Tier};
use tokio::sync::watch;
use tokio::time::timeout;

/// How long a host may take to come up. It bounds a failure; nothing is timed by it.
const UP_WITHIN: Duration = Duration::from_secs(30);

/// Minimal test harness that emits OSC 7501 `idle`, logs whatever lines are typed into it, and
/// waits quietly so tests can run real `cf4` / `cf4 mcp` calls using the real `rg-...` grants
/// issued by `cf-host`.
pub struct IdleHarness {
    meta: HarnessMeta,
}

impl IdleHarness {
    pub fn boxed(id: &'static str, supports_mcp: bool) -> Arc<dyn Harness> {
        Arc::new(Self { meta: sh_meta(id, supports_mcp) })
    }
}

/// What a stand-in that `sh` runs says of itself: a team member in any role may run on it.
pub fn sh_meta(id: &'static str, supports_mcp: bool) -> HarnessMeta {
    HarnessMeta {
        id,
        display_name: id,
        program: "sh",
        capabilities: HarnessCapabilities { can_generate_images: true, supports_mcp },
        install: InstallPaths::default(),
        asks_folder_trust: false,
        login_args: &[],
    }
}

impl Harness for IdleHarness {
    fn id(&self) -> &'static str {
        self.meta.id
    }

    fn meta(&self) -> HarnessMeta {
        self.meta
    }

    fn flags(&self) -> &'static [cf_harness::Flag] {
        &[]
    }

    fn launch(&self, launch: &MemberLaunch<'_>) -> LaunchSpec {
        let log_file = launch.launch_dir.join("typed.log");
        let grant_file = launch.launch_dir.join("grant.txt");
        let grant =
            launch.agent_env.iter().find(|(k, _)| k == "CF4_MEMBER").map(|(_, v)| v.clone()).unwrap_or_default();
        let script = format!(
            "printf '\\033]7501;state=idle\\007'; while IFS= read -r line; do printf '%s\\n' \"$line\" >> '{}'; done",
            log_file.display()
        );
        let mut env = launch.agent_env.to_vec();
        env.push(("TERM".to_owned(), "xterm-256color".to_owned()));
        LaunchSpec {
            program: "sh".to_owned(),
            args: vec!["-c".to_owned(), script],
            env,
            files: vec![LaunchFile { path: grant_file, contents: grant }],
            door: DeliveryDoor::TypedLine { enter_after_ms: 50 },
            status: StatusSource { settle_ms: 50, first_turn_within_ms: 0, passive_permission_block: None },
            briefed: true,
            conversation: cf_harness::Named::NotKept,
        }
    }
}

pub struct MiniHost {
    _tmp: tempfile::TempDir,
    pub home: PathBuf,
    pub socket: PathBuf,
    pub ledger_path: PathBuf,
    pub project_dir: PathBuf,
    /// The connections it has open, each to be broken alone, where the suite asked for that.
    #[cfg(unix)]
    pub lines: Option<cf_host::server::OpenLines>,
    harnesses: Vec<Arc<dyn Harness>>,
    shutdown: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl MiniHost {
    /// On a scratch folder of the system's, with [`IdleHarness`] twice: with MCP and without.
    pub async fn start() -> Self {
        let harnesses = vec![IdleHarness::boxed("mcp-idle", true), IdleHarness::boxed("cli-idle", false)];
        let mut host = Self::new(tempfile::tempdir().unwrap(), harnesses);
        host.serve("start").await;
        host
    }

    /// On `tmp`, removed with the host, with `harnesses`, and with [`Self::lines`].
    #[cfg(unix)]
    pub async fn start_with_lines(tmp: tempfile::TempDir, harnesses: Vec<Arc<dyn Harness>>) -> Self {
        let mut host = Self::new(tmp, harnesses);
        host.lines = Some(cf_host::server::OpenLines::default());
        host.serve("start").await;
        host
    }

    fn new(tmp: tempfile::TempDir, harnesses: Vec<Arc<dyn Harness>>) -> Self {
        let home = tmp.path().join("home");
        let project_dir = tmp.path().join("proj");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&project_dir).unwrap();
        let socket = home.join("host.sock");
        let ledger_path = home.join("board.sqlite3");
        let (shutdown, _) = watch::channel(false);
        Self {
            _tmp: tmp,
            home,
            socket,
            ledger_path,
            project_dir,
            #[cfg(unix)]
            lines: None,
            harnesses,
            shutdown,
            task: tokio::spawn(async {}),
        }
    }

    /// Runs a server on this home, and comes back once it answers. `doing` names it in a failure.
    /// Nothing is tried again here: the host is driven until its socket is bound, going on only as
    /// the host itself does, and then greeted once.
    async fn serve(&mut self, doing: &str) {
        let env = Env::from_pairs([
            ("HOME", self.home.to_string_lossy().as_ref()),
            ("CONSENSFLOW4_HOME", self.home.to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
        ]);
        let server = HostServer::new(&self.socket).with_board(BoardConfig {
            ledger_path: self.ledger_path.clone(),
            launches_root: self.home.join("launches"),
            cf4: PathBuf::from(env!("CARGO_BIN_EXE_cf4")),
            env,
            harnesses: self.harnesses.clone(),
            leftovers: Leftovers::ListOnly,
            crash_at: None,
        });
        self.shutdown = server.shutdown_handle();
        #[cfg(unix)]
        if self.lines.is_some() {
            self.lines = Some(server.open_lines());
        }
        // It begins to listen for its shutdown only once its socket is bound.
        let listening = self.shutdown.receiver_count();
        let mut run = Box::pin(async move {
            let _ = server.run().await;
        });
        let bound = poll_fn(|cx| match run.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(false),
            Poll::Pending if self.shutdown.receiver_count() > listening => Poll::Ready(true),
            Poll::Pending => Poll::Pending,
        });
        assert_eq!(timeout(UP_WITHIN, bound).await, Ok(true), "MiniHost failed to {doing}");
        self.task = tokio::spawn(run);
        let greeted = timeout(UP_WITHIN, HostClient::connect(&self.socket, "ready")).await;
        assert!(matches!(greeted, Ok(Ok(_))), "MiniHost failed to {doing}");
    }

    pub async fn restart(&mut self) {
        let _ = self.shutdown.send(true);
        let task = std::mem::replace(&mut self.task, tokio::spawn(async {}));
        let _ = task.await;
        let _ = std::fs::remove_file(&self.socket);
        self.serve("restart").await;
    }

    pub async fn stop(self) {
        let _ = self.shutdown.send(true);
        let _ = self.task.await;
    }

    fn base_env(&self, extra: &[(&str, &str)]) -> Env {
        let home = self.home.to_string_lossy().into_owned();
        let socket = self.socket.to_string_lossy().into_owned();
        let mut pairs: Vec<(&str, String)> = vec![
            ("HOME", home.clone()),
            ("CONSENSFLOW4_HOME", home),
            ("CF4_SOCKET", socket),
            ("PATH", "/usr/bin:/bin".to_owned()),
        ];
        for (k, v) in extra {
            pairs.push((k, (*v).to_owned()));
        }
        let borrowed: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (*k, v.as_str())).collect();
        Env::from_pairs(borrowed)
    }

    /// The grant of `member`'s terminal in the project `slug` (of its terminal for task `task_id`,
    /// where it takes tasks), as [`IdleHarness`] writes it beside its launch, once it is up.
    pub async fn live_grant(&self, slug: &str, member: &str, task_id: Option<i64>) -> String {
        let launch = task_id.map_or_else(|| member.to_owned(), |id| format!("{member}.T-{id}"));
        let file = self.home.join("launches").join(slug).join(launch).join("grant.txt");
        let until = tokio::time::Instant::now() + UP_WITHIN;
        loop {
            let grant = std::fs::read_to_string(&file).map(|grant| grant.trim().to_owned()).unwrap_or_default();
            if !grant.is_empty() {
                return grant;
            }
            assert!(tokio::time::Instant::now() < until, "no live grant at {}", file.display());
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    pub async fn run_cf4(&self, args: &[&str], extra_env: &[(&str, &str)], stdin_text: &str) -> (u8, String, String) {
        let env = self.base_env(extra_env);
        let cwd = self.project_dir.clone();
        let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        let stdin_bytes = stdin_text.as_bytes().to_vec();
        tokio::task::spawn_blocking(move || {
            let mut input = Cursor::new(stdin_bytes);
            let mut out = Vec::new();
            let mut err = Vec::new();
            let code = cf4::run(&args, &env, &cwd, &mut input, &mut out, &mut err);
            (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
        })
        .await
        .unwrap()
    }
}

pub async fn board_call(
    client: &HostClient,
    member: Option<&str>,
    project: Option<&str>,
    call: BoardCall,
) -> HostResponse {
    client
        .request(HostRequest::Board {
            member: member.map(str::to_owned),
            project: project.map(str::to_owned),
            call,
            session: None,
            op_id: None,
        })
        .await
        .unwrap()
}

/// A member a project is started with: its name, role, tier and harness.
pub type Hire<'a> = (&'a str, MemberRole, Option<Tier>, &'a str);

/// The short name of a project started in `dir` with `members`, its Chief among them.
pub async fn start_project(client: &HostClient, dir: &Path, name: &str, members: &[Hire<'_>]) -> String {
    let members = members.iter().map(|&(name, role, tier, harness)| MemberSpec {
        name: name.to_owned(),
        role,
        tier,
        harness: harness.to_owned(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
        is_consensus_coordinator: false,
        in_consensus: false,
    });
    let call = BoardCall::ProjectStart {
        sessions: Vec::new(),
        dir: dir.to_string_lossy().into_owned(),
        name: Some(name.to_owned()),
        members: members.collect(),
        specs: None,
    };
    let started = board_call(client, None, None, call).await;
    let HostResponse::Board { reply, .. } = started else { panic!("{started:?}") };
    let BoardReply::ProjectStarted { project, .. } = *reply else { panic!("{reply:?}") };
    project.slug
}
