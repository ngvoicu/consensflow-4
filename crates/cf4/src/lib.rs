//! `cf4`: the board from the command line, for the person and for every agent in a member.
//!
//! Who is calling is said by `CF4_MEMBER`, the pass a member's pane is handed at launch; without
//! it the caller is the person. Every command is one call on the host over its socket.

use std::io::{BufRead, Read as _, Write};
use std::path::{Path, PathBuf};

use cf_base::env::Env;
use cf_host::{HelloOptions, HostClient, HostSession, LocalCliProxy, MachineRegistry, SshConfig};
use cf_proto::{BoardCall, BoardReply, HostEvent, HostRequest, HostResponse};

pub mod args;
pub mod catalog;
pub mod demo;
pub mod doctor;
pub mod mcp;
pub mod render;

use args::{Command, Invocation, TextSource};

/// Maximum text size read via `--file <path>` or `-` stdin (2 MiB, `ARCH-19`).
const TEXT_INPUT_MAX: u64 = 2 * 1024 * 1024;

fn read_text_source(source: &TextSource, cwd: &Path, input: &mut dyn BufRead) -> Result<String, String> {
    let bytes = match source {
        TextSource::File(path) => {
            let full = cwd.join(path);
            let file = std::fs::File::open(&full).map_err(|e| format!("could not read {}: {e}", full.display()))?;
            let mut buf = Vec::new();
            file.take(TEXT_INPUT_MAX + 1)
                .read_to_end(&mut buf)
                .map_err(|e| format!("could not read {}: {e}", full.display()))?;
            buf
        }
        TextSource::Stdin => {
            let mut buf = Vec::new();
            let mut input = input;
            std::io::Read::take(&mut input, TEXT_INPUT_MAX + 1)
                .read_to_end(&mut buf)
                .map_err(|e| format!("could not read stdin: {e}"))?;
            buf
        }
    };
    if bytes.len() as u64 > TEXT_INPUT_MAX {
        return Err(format!("input exceeds the {} MiB limit", TEXT_INPUT_MAX / (1024 * 1024)));
    }
    String::from_utf8(bytes).map_err(|_| "input is not valid UTF-8 text".to_owned())
}

fn apply_text_source(invocation: &mut Invocation, cwd: &Path, input: &mut dyn BufRead) -> Result<(), String> {
    let Some(source) = invocation.text_source.take() else {
        return Ok(());
    };
    let text = read_text_source(&source, cwd, input)?;
    let trimmed = text.trim_end_matches(['\r', '\n']).to_owned();
    let require_non_empty = |what: &str| {
        if trimmed.trim().is_empty() {
            Err(format!("{what} is empty"))
        } else {
            Ok(trimmed.clone())
        }
    };
    if let Command::Call(call) = &mut invocation.command {
        match call {
            BoardCall::TaskNew { brief, .. } => *brief = trimmed,
            BoardCall::TaskFinish { result, .. } => *result = require_non_empty("the result")?,
            BoardCall::TaskRework { note, .. } => *note = require_non_empty("what to change")?,
            BoardCall::TaskCheck { what, .. } => *what = require_non_empty("what you verified yourself")?,
            BoardCall::TaskCancel { reason, .. } => {
                *reason = (!trimmed.trim().is_empty()).then_some(trimmed);
            }
            BoardCall::Say { body, .. } => *body = require_non_empty("the text")?,
            BoardCall::Ask { question, .. } => *question = require_non_empty("the question")?,
            BoardCall::Answer { body, .. } => *body = require_non_empty("the answer")?,
            _ => {}
        }
    }
    Ok(())
}

/// Where a call goes and who it is from.
struct Line {
    client: HostClient,
    member: Option<String>,
    project: Option<String>,
    /// What the harness calls the agent's session, when this command was told where to look.
    session: Option<String>,
}

impl Line {
    /// What a member's terminal shows now, as text: its oldest task's, or the one of `task`.
    async fn screen(&self, member: &str, task: Option<&str>) -> Result<String, String> {
        use base64::Engine as _;
        let BoardReply::Board { board } = self.call(BoardCall::Show).await? else {
            return Err("the host did not show the board".to_owned());
        };
        let shown = board
            .members
            .iter()
            .find(|shown| shown.name == member)
            .ok_or_else(|| format!("no team member is named {member}"))?;
        let pane_id = match task {
            None => shown.pane_id.clone().ok_or_else(|| format!("{member} has no terminal running"))?,
            Some(task) => shown
                .terminals
                .iter()
                .find(|terminal| terminal.task.as_deref() == Some(task))
                .map(|terminal| terminal.pane_id.clone())
                .ok_or_else(|| format!("{member} has no terminal of {task}"))?,
        };
        let mut events = self.client.subscribe();
        let attach_req = HostRequest::PaneAttach { pane_id: pane_id.clone(), since_seq: None };
        let shown = match self.client.request(attach_req).await {
            Ok(HostResponse::PaneAttached { pane, replay_base64, replay_chunked, attach, .. }) => {
                let bytes = if replay_chunked {
                    let mut buf = Vec::new();
                    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
                    while tokio::time::Instant::now() < deadline {
                        let Ok(Ok(ev)) = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv()).await
                        else {
                            break;
                        };
                        if let HostEvent::PaneReplayChunk { pane_id: pid, attach: a, data_base64, done, .. } = ev {
                            if pid == pane_id && a == attach {
                                let chunk = base64::engine::general_purpose::STANDARD
                                    .decode(data_base64)
                                    .map_err(|e| e.to_string())?;
                                buf.extend_from_slice(&chunk);
                                if done {
                                    break;
                                }
                            }
                        }
                    }
                    buf
                } else {
                    base64::engine::general_purpose::STANDARD.decode(replay_base64).map_err(|e| e.to_string())?
                };
                render::screen(pane.rows, pane.cols, &bytes)
            }
            Ok(HostResponse::Error { message, .. }) => return Err(message),
            Ok(other) => return Err(format!("the host answered something else: {other:?}")),
            Err(e) => return Err(format!("the host did not answer: {e}")),
        };
        let _ = self.client.request(HostRequest::PaneDetach { pane_id, attach: None }).await;
        Ok(shown)
    }

    async fn call(&self, call: BoardCall) -> Result<BoardReply, String> {
        self.call_from(call, None).await
    }

    /// One call, with the session the harness named for it, when it named one.
    /// Attaches a caller-scoped UUID `op_id` on durable mutations (`RM-04`).
    async fn call_from(&self, call: BoardCall, session: Option<String>) -> Result<BoardReply, String> {
        let op_id = is_durable_mutation(&call).then(|| uuid::Uuid::new_v4().to_string());
        let request = HostRequest::Board {
            member: self.member.clone(),
            project: self.project.clone(),
            call,
            session: session.or_else(|| self.session.clone()),
            op_id,
        };
        match self.client.request(request).await {
            Ok(HostResponse::Board { reply }) => Ok(*reply),
            Ok(HostResponse::Error { message, .. }) => Err(message),
            Ok(other) => Err(format!("the host answered something else: {other:?}")),
            Err(e) => Err(format!("the host did not answer: {e}")),
        }
    }
}

/// Whether a call changes the board, so that the host keeps its receipt (`operation_receipts`)
/// and a call sent twice is done once. The same calls as `DURABLE_BOARD_MUTATIONS` in the app's
/// `apps/ui/src/host/link.ts`.
fn is_durable_mutation(call: &BoardCall) -> bool {
    matches!(
        call,
        BoardCall::ProjectAdd { .. }
            | BoardCall::ProjectStart { .. }
            | BoardCall::ProjectClose
            | BoardCall::ProjectResume
            | BoardCall::ProjectRename { .. }
            | BoardCall::ProjectDescribe { .. }
            | BoardCall::ProjectRemove
            | BoardCall::SpecsSet { .. }
            | BoardCall::ProjectSpecsSet { .. }
            | BoardCall::MemberAdd { .. }
            | BoardCall::MemberChange { .. }
            | BoardCall::MemberSwitch { .. }
            | BoardCall::MemberToBackup { .. }
            | BoardCall::MemberNewSession { .. }
            | BoardCall::MemberTier { .. }
            | BoardCall::MemberBackup { .. }
            | BoardCall::MemberHands { .. }
            | BoardCall::MemberRemove { .. }
            | BoardCall::TaskNew { .. }
            | BoardCall::TaskAssign { .. }
            | BoardCall::TaskAccept { .. }
            | BoardCall::TaskRework { .. }
            | BoardCall::TaskCheck { .. }
            | BoardCall::TaskFinish { .. }
            | BoardCall::TaskCancel { .. }
            | BoardCall::TaskDelete { .. }
            | BoardCall::TasksDeleteFinished
            | BoardCall::Inbox
            | BoardCall::Say { .. }
            | BoardCall::Ask { .. }
            | BoardCall::Answer { .. }
            | BoardCall::MessageApprove { .. }
            | BoardCall::MessageDecline { .. }
    )
}

/// Whether a reply says the board did not do what was asked: a member whose terminal could
/// not be started.
/// It is a failure to whoever asked, so that no script and no agent goes on as if it were
/// done.
fn not_done(reply: &BoardReply) -> bool {
    match reply {
        BoardReply::MemberStarted { failed, .. } => failed.is_some(),
        _ => false,
    }
}

/// Which project a call is about, as the host is told it. With none named, the folder the
/// person is in. A word with no path in it is a project's short name, as it is; a word that
/// is written as a path (`.`, `./sub`, `sub/`, `/work/x`) is a folder, made whole from
/// where the person is, and `~` is their home. The host is never left to read a folder's name from where it
/// happens to run.
fn project_named(named: Option<&str>, cwd: &Path, home: Option<&Path>) -> String {
    let Some(named) = named else {
        return cwd.to_string_lossy().into_owned();
    };
    // From the person's home: a shell leaves `~` as it is inside quotes, which a path with
    // a space in it is written in. Joined to where the person is, it named their project.
    if let Some(path) = cf_base::paths::from_home(named, home) {
        return path.to_string_lossy().into_owned();
    }
    let as_a_path = named == "." || named == ".." || named.contains(['/', '\\']);
    if as_a_path {
        cwd.join(named).to_string_lossy().into_owned()
    } else {
        named.to_owned()
    }
}

/// Reads the harness-assigned session/conversation/thread ID from the environment variable named
/// by `CF4_SESSION_FROM` when present and non-empty.
fn session_from_env(env: &Env) -> Option<String> {
    env.text("CF4_SESSION_FROM")
        .and_then(|name| env.text(name))
        .map(str::trim)
        .filter(|session| !session.is_empty())
        .map(str::to_owned)
}

/// What a harness's own hook is handed as a session starts (or completes a turn via Codex
/// `--notify`), recording the root session ID on the host and, unless `quiet`, answering with the
/// member's live role brief from the host socket when reachable (falling back to the cached `role`
/// file if offline, `ARCH-16`) for a session of the terminal's own (`cf_harness::session_role`).
/// Never fails or writes to stderr so a hook never blocks its harness.
fn say_the_role(input: &mut dyn BufRead, out: &mut dyn Write, env: &Env, invocation: &Invocation, cwd: &Path) {
    let Command::SessionRole { role, quiet, payload } = &invocation.command else {
        return;
    };
    let (role, quiet, payload) = (role.as_deref(), *quiet, payload.as_deref());
    let event = match payload {
        Some(raw) => {
            if raw.len() as u64 > cf_harness::session_role::EVENT_MOST {
                return;
            }
            raw.as_bytes().to_vec()
        }
        None => {
            let mut buf = Vec::new();
            let mut reader = input;
            if std::io::Read::take(&mut reader, cf_harness::session_role::EVENT_MOST + 1).read_to_end(&mut buf).is_err()
            {
                return;
            }
            buf
        }
    };
    // agy's later model calls of a turn name the session its first did: nothing is asked.
    if quiet && cf_harness::session_role::is_repeat_invocation(&event) {
        return;
    }
    if cf_harness::session_role::is_helper_event(&event) {
        return;
    }
    let session = cf_harness::session_role::session_id_of(&event).or_else(|| session_from_env(env));
    if quiet {
        if session.is_some() {
            let _ = live_role_brief(env, invocation, cwd, session);
        }
        return;
    }
    let live = live_role_brief(env, invocation, cwd, session);
    let text = match live {
        Some(brief) => brief,
        None => {
            let Some(path) = role else {
                return;
            };
            let Ok(bytes) = std::fs::read(path) else {
                return;
            };
            String::from_utf8_lossy(&bytes).into_owned()
        }
    };
    if let Some(said) = cf_harness::session_role::answer_to(&event, &text) {
        let _ = out.write_all(said.as_bytes());
        let _ = out.flush();
    }
}

/// Fetches the calling member's live role brief from the host over `CF4_SOCKET` + `CF4_MEMBER`
/// with a short bounded timeout (`ARCH-16`), carrying any hook-reported `session` so the host
/// persists `conversations` immediately before the agent makes its first board call. Returns
/// `None` if offline, unauthenticated, or slow.
fn live_role_brief(env: &Env, invocation: &Invocation, cwd: &Path, session: Option<String>) -> Option<String> {
    let member = env.text("CF4_MEMBER")?.to_owned();
    let socket = socket_of(invocation, env).ok()?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
    let project = project_named(invocation.project.as_deref(), cwd, env.user_home().as_deref());
    runtime.block_on(async move {
        let work = async {
            let (client, _hello) = HostClient::connect(&socket, "cf4-session-role").await.ok()?;
            let line = Line { client, member: Some(member), session, project: Some(project) };
            match line.call(BoardCall::RoleBrief).await.ok()? {
                BoardReply::RoleBrief { brief, .. } if !brief.trim().is_empty() => Some(brief),
                _ => None,
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(2), work).await.ok().flatten()
    })
}

/// A reply as `--json` prints it. The board leaves out each task's `brief` and `result`, which
/// `cf4 task show <T-n>` gives in full: the whole board of a long project is otherwise hundreds of
/// kilobytes (`btb` #1). What is left still reads as a [`BoardReply`].
pub fn json_of(reply: &BoardReply) -> String {
    let BoardReply::Board { .. } = reply else {
        return serde_json::to_string_pretty(reply).unwrap_or_default();
    };
    let Ok(mut value) = serde_json::to_value(reply) else {
        return String::new();
    };
    if let Some(tasks) = value.pointer_mut("/board/tasks").and_then(serde_json::Value::as_array_mut) {
        for task in tasks.iter_mut().filter_map(serde_json::Value::as_object_mut) {
            task.remove("brief");
            task.remove("result");
        }
    }
    serde_json::to_string_pretty(&value).unwrap_or_default()
}

/// Whether these arguments run `cf4 relay`, which reads and writes its own input and output.
pub fn is_relay(args: &[String], cwd: &Path) -> bool {
    args::parse(args, cwd).is_ok_and(|invocation| invocation.command == Command::Relay)
}

/// Serves a saved remote machine locally over one persistent multiplexed SSH session (`RM-05`).
fn remote_start(
    machine_query: &str,
    explicit_socket: Option<&Path>,
    env: &Env,
    runtime: &tokio::runtime::Runtime,
    err: &mut dyn Write,
) -> u8 {
    let Some(cf_home) = env.cf_home() else {
        let _ = writeln!(err, "cf4: no home folder is known (HOME or CONSENSFLOW4_HOME)");
        return 2;
    };
    let registry = match MachineRegistry::load(&cf_home) {
        Ok(reg) => reg,
        Err(why) => {
            let _ = writeln!(err, "cf4: could not read machines.json: {why}");
            return 2;
        }
    };
    let Some(profile) = registry.find(machine_query).cloned() else {
        let _ = writeln!(err, "cf4: no saved machine matches {machine_query:?} in machines.json");
        return 2;
    };
    let proxy_sock = explicit_socket
        .map(Path::to_path_buf)
        .unwrap_or_else(|| cf_host::machines::proxy_socket_path(&cf_home, &profile.id));
    let ssh_cfg = SshConfig::for_relay(&profile.ssh_target, profile.relay_command());
    let connected = runtime.block_on(HostSession::connect_ssh(&ssh_cfg, HelloOptions::remote_desktop("cf4-remote")));
    let (session, info) = match connected {
        Ok(pair) => pair,
        Err(why) => {
            let _ = writeln!(err, "cf4: could not connect to {} ({}): {why}", profile.label, profile.ssh_target);
            return 2;
        }
    };
    let session = std::sync::Arc::new(session);
    let _health = session.start_heartbeat(
        cf_host::session::DEFAULT_HEARTBEAT_INTERVAL,
        cf_host::session::DEFAULT_HEARTBEAT_INTERVAL,
        cf_host::session::DEFAULT_HEARTBEAT_MAX_MISSES,
    );
    // Never bind the remote proxy over this machine's own host socket, and check both the
    // default `host.sock` and any distinct `CF4_SOCKET` override (`A11-08`, `T-134 F-02`).
    let default_host_sock = cf_home.join("host.sock");
    let env_host_sock = env.path("CF4_SOCKET");
    if proxy_sock == default_host_sock || env_host_sock.as_deref() == Some(proxy_sock.as_path()) {
        let _ = writeln!(err, "cf4: proxy socket {} cannot be the local host socket", proxy_sock.display());
        return 2;
    }
    let mut proxy = LocalCliProxy::new(&proxy_sock, session).with_local_host_socket(default_host_sock);
    if let Some(extra) = env_host_sock {
        proxy = proxy.with_local_host_socket(extra);
    }
    let _ = writeln!(
        err,
        "cf4: {} ({}/{}, host {}) served via persistent SSH on {}",
        profile.label,
        info.os,
        info.arch,
        info.host_id,
        proxy_sock.display()
    );
    match runtime.block_on(proxy.run()) {
        Ok(()) => 0,
        Err(why) => {
            let _ = writeln!(err, "cf4: proxy stopped with error: {why}");
            2
        }
    }
}

/// Connects to a saved remote machine: reuses its running local proxy socket if available,
/// otherwise opens a direct hardened SSH session (`RM-05`).
fn connect_remote_machine(
    machine_query: &str,
    env: &Env,
    runtime: &tokio::runtime::Runtime,
) -> Result<(HostClient, cf_proto::HostResponse), String> {
    let cf_home = env.cf_home().ok_or_else(|| "no home folder is known (HOME or CONSENSFLOW4_HOME)".to_owned())?;
    let registry = MachineRegistry::load(&cf_home).map_err(|e| format!("could not read machines.json: {e}"))?;
    let profile = registry
        .find(machine_query)
        .ok_or_else(|| format!("no saved machine matches {machine_query:?} in machines.json"))?;
    let proxy_sock = cf_host::machines::proxy_socket_path(&cf_home, &profile.id);
    if let Ok((client, hello)) = runtime.block_on(HostClient::connect(&proxy_sock, "cf4")) {
        return Ok((client, hello));
    }
    let ssh_cfg = SshConfig::for_relay(&profile.ssh_target, profile.relay_command());
    let (session, info) = runtime
        .block_on(HostSession::connect_ssh(&ssh_cfg, HelloOptions::remote_cli("cf4")))
        .map_err(|e| format!("could not reach {} ({}): {e}", profile.label, profile.ssh_target))?;
    Ok((HostClient::from_session(session), info.to_response()))
}

fn socket_of(invocation: &Invocation, env: &Env) -> Result<PathBuf, String> {
    invocation
        .socket
        .clone()
        .or_else(|| env.path("CF4_SOCKET"))
        .or_else(|| env.cf_home().map(|home| home.join("host.sock")))
        .ok_or_else(|| "no host is named: pass --socket <path>".to_owned())
}

/// Runs one `cf4` command and gives back its exit code: 0 done, 1 refused, 2 not understood
/// or no host.
pub fn run(
    args: &[String],
    env: &Env,
    cwd: &Path,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let mut invocation = match args::parse(args, cwd) {
        Ok(invocation) => invocation,
        Err(why) => {
            let _ = writeln!(err, "cf4: {why}\nSee: cf4 help");
            return 2;
        }
    };
    if matches!(invocation.command, Command::SessionRole { .. }) {
        say_the_role(input, out, env, &invocation, cwd);
        return 0;
    }
    let remote_machine = invocation.machine.clone().or_else(|| env.text("CF4_MACHINE").map(str::to_owned));
    // A folder written from the person's home is under the local home only for local hosts;
    // remote `--machine` calls send raw `~` and paths untouched to the remote host (`RM-05`).
    if remote_machine.is_none() {
        if let Command::Call(BoardCall::ProjectAdd { dir, .. }) = &mut invocation.command {
            if let Some(path) = cf_base::paths::from_home(dir, env.user_home().as_deref()) {
                *dir = path.to_string_lossy().into_owned();
            }
        }
    }
    if invocation.command == Command::Help {
        let _ = write!(out, "{}", args::USAGE);
        return 0;
    }
    if let Err(why) = apply_text_source(&mut invocation, cwd, input) {
        let _ = writeln!(err, "cf4: {why}");
        return 2;
    }
    if env.os("CF4_MEMBER").is_some_and(|pass| pass.is_empty()) {
        // An empty pass is no pass, and no pass is the person. An agent whose pass was
        // emptied on the way (a subshell, a script) must not become the person by it.
        let _ = writeln!(err, "cf4: CF4_MEMBER is set and empty; the board cannot tell which team member this is");
        return 2;
    }
    let socket = match socket_of(&invocation, env) {
        Ok(socket) => socket,
        Err(why) => {
            let _ = writeln!(err, "cf4: {why}");
            return 2;
        }
    };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
        let _ = writeln!(err, "cf4: could not start");
        return 2;
    };
    match &invocation.command {
        // On the host's computer, run there by ssh: until either side ends.
        Command::Relay => {
            return match runtime.block_on(cf_host::relay::relay_stdio(&socket)) {
                Ok(()) => 0,
                Err(why) => {
                    let _ = writeln!(err, "cf4: no ConsensFlow host is running on {}: {why}", socket.display());
                    2
                }
            };
        }
        Command::RemoteStart { machine } => {
            return remote_start(machine, invocation.socket.as_deref(), env, &runtime, err);
        }
        Command::Doctor => {
            if env.text("CF4_MEMBER").is_some() {
                let _ = writeln!(err, "cf4: doctor is for the person alone, from outside a team member's terminal");
                return 1;
            }
            let report = doctor::collect(env, &socket, &runtime);
            if invocation.json {
                let _ = writeln!(out, "{}", serde_json::to_string_pretty(&report).unwrap_or_default());
            } else {
                let _ = write!(out, "{}", doctor::render(&report));
            }
            return 0;
        }
        _ => {}
    }
    // Stopping is asked of a host whatever ConsensFlow 4 it is of, so that one of another can
    // be ended and started anew; nothing else is asked of one.
    let connected = if let Some(machine_name) = remote_machine.as_deref() {
        match connect_remote_machine(machine_name, env, &runtime) {
            Ok(pair) => Ok(pair),
            Err(why) => {
                let _ = writeln!(err, "cf4: {why}");
                return 2;
            }
        }
    } else if invocation.command == Command::HostStop {
        runtime.block_on(HostClient::connect_any(&socket, "cf4"))
    } else {
        runtime.block_on(HostClient::connect(&socket, "cf4"))
    };
    let line = match connected {
        Err(cf_host::ClientError::Protocol(why)) => {
            let _ = writeln!(
                err,
                "cf4: the host on {} is of another ConsensFlow 4 ({why}). Stop it with: cf4 host stop; \
                 then start this one's (open the window, or run cf-host)",
                socket.display()
            );
            return 2;
        }
        Ok((client, _hello)) => Line {
            client,
            member: env.text("CF4_MEMBER").map(str::to_owned),
            // A harness that names the agent's session in a variable of its own says which.
            session: session_from_env(env),
            project: if remote_machine.is_some() {
                invocation.project.clone()
            } else {
                Some(project_named(invocation.project.as_deref(), cwd, env.user_home().as_deref()))
            },
        },
        Err(_) if env.text("CF4_MEMBER").is_some() => {
            // An agent in a member: its host runs, or it would not have been started. A harness
            // that runs commands in a sandbox keeps them from the host's socket. Its tools are
            // named only to an agent that has them: not to `cf4 mcp` itself, and not to a
            // terminal the board gave the command line alone (`CF4_CHANNEL=cli`, `T-123 F18`).
            let role =
                env.text("CF4_ROLE").and_then(cf_proto::MemberRole::from_word).unwrap_or(cf_proto::MemberRole::Worker);
            let has_tools = invocation.command != Command::Mcp && env.text("CF4_CHANNEL") != Some("cli");
            let instead = if has_tools {
                format!(" Use the tools of cf-board instead: {}.", catalog::tool_names_for(role).join(", "))
            } else {
                String::new()
            };
            let _ = writeln!(
                err,
                "cf4: the board cannot be reached from this shell ({}); a sandbox may be in the way.{instead}",
                socket.display()
            );
            return 2;
        }
        Err(_) => {
            let _ = writeln!(err, "cf4: no ConsensFlow host is running on {}", socket.display());
            return 2;
        }
    };

    // An agent's replies are worded for an agent on the command line; the person's for the person.
    let caller_role = line.member.as_ref().map(|_| {
        env.text("CF4_ROLE").and_then(cf_proto::MemberRole::from_word).unwrap_or(cf_proto::MemberRole::Worker)
    });
    let show = |call: &BoardCall, reply: &BoardReply| {
        if invocation.json {
            json_of(reply) + "\n"
        } else {
            render::reply_for_call(cf_engine::text::Channel::Cli, caller_role, call, reply)
        }
    };
    match invocation.command {
        // Each was done above, with no line of cf4's own to the host.
        Command::Help
        | Command::SessionRole { .. }
        | Command::Relay
        | Command::RemoteStart { .. }
        | Command::Doctor => 0,
        Command::Mcp => {
            let role =
                env.text("CF4_ROLE").and_then(cf_proto::MemberRole::from_word).unwrap_or(cf_proto::MemberRole::Worker);
            let served = mcp::Served { role, session_key: env.text("CF4_SESSION_META") };
            // A harness that names its session in a variable started this server in it, maybe
            // before any turn: the board hears it now, so that a first turn its provider
            // refuses before the agent calls the board is still read.
            if line.session.is_some() && line.member.is_some() {
                let _ = runtime.block_on(line.call_from(BoardCall::Started, None));
            }
            mcp::serve_as(input, out, &served, &mut |call, session| {
                let reply = runtime.block_on(line.call_from(call.clone(), session))?;
                let text = render::reply_for_call(cf_engine::text::Channel::Mcp, Some(role), &call, &reply);
                if not_done(&reply) {
                    Err(text)
                } else {
                    Ok(text)
                }
            })
        }
        Command::HostStop => match runtime.block_on(line.client.request(HostRequest::Shutdown)) {
            Ok(HostResponse::Error { message, .. }) => {
                let _ = writeln!(err, "cf4: {message}");
                1
            }
            Ok(_) => {
                let _ = writeln!(out, "The host is ending, with every terminal it ran.");
                0
            }
            Err(why) => {
                let _ = writeln!(err, "cf4: the host did not answer: {why}");
                1
            }
        },
        Command::Screen { ref member, ref task } => {
            let result = if line.member.is_some() {
                runtime.block_on(async {
                    match line.call(BoardCall::Screen { member: member.clone(), task_id: task.clone() }).await? {
                        BoardReply::Screen { text, .. } => Ok(text),
                        other => Err(format!("the host answered something else: {other:?}")),
                    }
                })
            } else {
                runtime.block_on(line.screen(member, task.as_deref()))
            };
            match result {
                Ok(shown) => {
                    let _ = write!(out, "{shown}");
                    0
                }
                Err(why) => {
                    let _ = writeln!(err, "cf4: {why}");
                    1
                }
            }
        }
        Command::Call(ref call) => match runtime.block_on(line.call(call.clone())) {
            Ok(reply) if not_done(&reply) => {
                let _ = write!(err, "{}", show(call, &reply));
                1
            }
            Ok(reply) => {
                let _ = write!(out, "{}", show(call, &reply));
                0
            }
            Err(why) => {
                let _ = writeln!(err, "cf4: {why}");
                1
            }
        },
        Command::Board { watch } => {
            let mut events = line.client.subscribe();
            let mut last = String::new();
            loop {
                match runtime.block_on(line.call(BoardCall::Show)) {
                    Ok(reply) => {
                        let text = show(&BoardCall::Show, &reply);
                        if text != last {
                            let _ = write!(out, "{text}");
                            if watch {
                                let _ = writeln!(out);
                            }
                            let _ = out.flush();
                            last = text;
                        }
                    }
                    Err(why) => {
                        let _ = writeln!(err, "cf4: {why}");
                        return 1;
                    }
                }
                if !watch {
                    return 0;
                }
                // Shown again whenever the host says a board changed, until the host is gone.
                loop {
                    match runtime.block_on(events.recv()) {
                        Ok(HostEvent::BoardChanged { .. }) => break,
                        Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return 0,
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use cf_proto::{BoardView, MemberRole, ProjectView, TaskState, TaskView, Tier};

    use super::*;

    #[test]
    fn a_call_that_changes_the_board_carries_an_op_id_and_one_that_only_looks_does_not() {
        let name = || "w1".to_owned();
        let changes = [
            BoardCall::ProjectRename { name: name() },
            BoardCall::ProjectDescribe { description: "Mine".to_owned() },
            BoardCall::ProjectRemove,
            BoardCall::SpecsSet { on: true, folder: None, variant: None },
            BoardCall::ProjectSpecsSet { on: None, folder: None, variant: None },
            BoardCall::MemberChange {
                name: name(),
                new_name: None,
                harness: "claude".to_owned(),
                model: None,
                effort: None,
                read: None,
                args: Vec::new(),
            },
            BoardCall::MemberTier { name: name(), tier: Tier::Standard },
            BoardCall::MemberBackup {
                of: name(),
                name: None,
                harness: "claude".to_owned(),
                model: None,
                effort: None,
                read: None,
                args: Vec::new(),
            },
            BoardCall::MemberHands { name: name(), own_hands: true },
            BoardCall::TaskDelete { task_id: "T-1".to_owned() },
            BoardCall::TasksDeleteFinished,
            BoardCall::Inbox,
            BoardCall::MessageApprove { message_id: "m-1".to_owned(), body: None },
            BoardCall::MessageDecline { message_id: "m-1".to_owned(), reason: None },
        ];
        for call in &changes {
            assert!(is_durable_mutation(call), "{call:?} changes the board");
        }
        let looks = [
            BoardCall::Show,
            BoardCall::Log,
            BoardCall::LogPage { task_id: None, before_id: None, limit: None },
            BoardCall::ForYou,
            BoardCall::ProjectList,
        ];
        for call in &looks {
            assert!(!is_durable_mutation(call), "{call:?} only looks");
        }
    }

    #[test]
    fn the_boards_json_leaves_out_briefs_and_results_and_still_reads_as_a_reply() {
        let task = TaskView {
            routed: None,
            id: "T-1".to_owned(),
            title: "Say hi".to_owned(),
            brief: "A LONG BRIEF".to_owned(),
            state: TaskState::Done,
            assignee: Some("w1".to_owned()),
            assignee_role: Some(MemberRole::Worker),
            parent_feature_id: None,
            needs: None,
            continue_from: None,
            slot_wait: None,
            result: Some("A LONG RESULT".to_owned()),
            changed_at_ms: 0,
            checked: None,
        };
        let board = BoardReply::Board {
            board: BoardView {
                project: ProjectView {
                    slug: "demo".to_owned(),
                    name: "Demo".to_owned(),
                    dir: "/work/demo".to_owned(),
                    description: None,
                    paused: false,
                    specs: None,
                },
                members: Vec::new(),
                tasks: vec![task.clone()],
                unread_for_you: 0,
                change: 0,
                pending_approvals: None,
            },
        };
        let json = json_of(&board);
        assert!(!json.contains("A LONG BRIEF") && !json.contains("A LONG RESULT"), "{json}");
        assert!(!json.contains("\"brief\"") && !json.contains("\"result\""), "{json}");
        let BoardReply::Board { board: read } = serde_json::from_str::<BoardReply>(&json).unwrap() else {
            panic!("{json}")
        };
        assert_eq!(read.tasks[0].title, "Say hi");
        assert_eq!((read.tasks[0].brief.as_str(), read.tasks[0].result.as_deref()), ("", None));

        // `task show` keeps both.
        let shown = json_of(&BoardReply::Task { task });
        assert!(shown.contains("A LONG BRIEF") && shown.contains("A LONG RESULT"), "{shown}");
    }
}
