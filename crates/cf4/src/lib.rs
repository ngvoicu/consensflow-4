//! `cf4`: the board from the command line, for the person and for every agent in a member.
//!
//! Who is calling is said by `CF4_MEMBER`, the pass a member's pane is handed at launch; without
//! it the caller is the person. Every command is one call on the host over its socket.

use std::cell::RefCell;
use std::future::Future;
use std::io::{BufRead, Read as _, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;

use cf_base::env::Env;
use cf_host::{HelloOptions, HostClient, HostSession, LocalCliProxy, MachineRegistry, SshConfig};
use cf_proto::{BoardCall, BoardReply, HostEvent, HostRequest, HostResponse};

pub mod args;
pub mod catalog;
pub mod demo;
pub mod doctor;
pub mod mcp;
pub mod render;

use args::{Command, Invocation, RulesBlock, TextSource};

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
            // The person's edit, or reason, from stdin or a file: what is sent is what was read.
            BoardCall::MessageApprove { body, .. } => *body = Some(require_non_empty("the approved text")?),
            BoardCall::MessageDecline { reason, .. } => *reason = (!trimmed.trim().is_empty()).then_some(trimmed),
            BoardCall::MessageRevise { body, .. } => *body = require_non_empty("the revised text")?,
            // `cf4 rules set <all|role> -` (or `--file`): the one block it sets, normalized and
            // checked here as inline text is, so that only that goes to the host.
            BoardCall::GlobalRulesSet { all, roles } => match roles.first_mut() {
                Some(block) => block.text = RulesBlock::Role(block.role).checked_text(&text)?,
                None => *all = Some(RulesBlock::All.checked_text(&text)?),
            },
            _ => {}
        }
    }
    Ok(())
}

/// Makes the line to the host anew, as it was first made: the local socket, or the saved remote
/// machine, with what that host advertises at hello. Asked when the line closes under a durable
/// call ([`Line::send`]).
type Reconnect = Box<dyn Fn() -> Pin<Box<dyn Future<Output = Result<(HostClient, Vec<String>), String>>>>>;

/// What a host advertises at hello, beyond its protocol; nothing from any other answer.
fn capabilities_of(hello: &HostResponse) -> Vec<String> {
    match hello {
        HostResponse::Hello { capabilities, .. } => capabilities.clone(),
        _ => Vec::new(),
    }
}

/// What a call needs a host to advertise beyond its protocol (`T-606`): a Counsel's draft revised,
/// or approved as of the revision reviewed, goes only to a host with `message-revise`. One of
/// before would drop `reviewed`, and could send what the person did not review.
fn needs_of(call: &BoardCall) -> Option<&'static str> {
    match call {
        BoardCall::MessageRevise { .. } | BoardCall::MessageApprove { reviewed: Some(_), .. } => Some("message-revise"),
        _ => None,
    }
}

fn host_id(client: &HostClient) -> Option<&str> {
    client.hello_info().map(|info| info.host_id.as_str()).filter(|id| !id.trim().is_empty())
}

/// Draft ids and operation receipts belong to one host. Its socket or saved machine can
/// reach another host after a disconnect, while its own boot id can change on restart.
fn check_draft_retry(request: &HostRequest, original: &HostClient, fresh: &HostClient) -> Result<(), String> {
    let HostRequest::Board { call, .. } = request else { return Ok(()) };
    let message_id = match call {
        BoardCall::MessageApprove { message_id, .. }
        | BoardCall::MessageDecline { message_id, .. }
        | BoardCall::MessageRevise { message_id, .. } => message_id,
        _ => return Ok(()),
    };
    let why = match (host_id(original), host_id(fresh)) {
        (Some(first), Some(next)) if first == next => return Ok(()),
        (Some(_), Some(_)) => "the new connection reached a different host",
        _ => "the host identity could not be verified",
    };
    let label = cf_proto::board::parse_label('m', message_id)
        .map(cf_proto::board::message_label)
        .unwrap_or_else(|| "<m-n>".to_owned());
    Err(format!(
        "the connection closed before a reply and {why}. The request was not repeated. \
         Its outcome is not known. Before trying again, run cf4 history --message {label} \
         on the original host in the same project."
    ))
}

/// A [`Reconnect`] to the host on `socket`: of this protocol, or of any where `any` (`cf4 host stop`).
fn reconnect_local(socket: &Path, any: bool) -> Reconnect {
    let socket = socket.to_path_buf();
    Box::new(move || {
        let socket = socket.clone();
        Box::pin(async move {
            let connected = if any {
                HostClient::connect_any(&socket, "cf4").await
            } else {
                HostClient::connect(&socket, "cf4").await
            };
            connected.map(|(client, hello)| (client, capabilities_of(&hello))).map_err(|e| e.to_string())
        })
    })
}

/// A [`Reconnect`] to a saved remote machine, the way it was first reached.
fn reconnect_remote(machine: RemoteMachine) -> Reconnect {
    Box::new(move || {
        let machine = machine.clone();
        Box::pin(async move { machine.connect().await.map(|(client, hello)| (client, capabilities_of(&hello))) })
    })
}

/// Where a call goes and who it is from.
struct Line {
    /// The host's connection: made anew, and kept for every later call, when it closes under a
    /// durable call. Taken out as an `Rc` for each use, so that nothing borrows it across an await.
    client: RefCell<Rc<HostClient>>,
    /// How the connection is made anew; none where it is not.
    reconnect: Option<Reconnect>,
    member: Option<String>,
    project: Option<String>,
    /// What the harness calls the agent's session, when this command was told where to look.
    session: Option<String>,
    /// What the host on the line advertised at hello: as the line was made, then as it was made
    /// anew. None where it was not looked at.
    capabilities: RefCell<Vec<String>>,
}

impl Line {
    fn new(client: HostClient, reconnect: Option<Reconnect>) -> Self {
        Self {
            client: RefCell::new(Rc::new(client)),
            reconnect,
            member: None,
            project: None,
            session: None,
            capabilities: RefCell::new(Vec::new()),
        }
    }

    /// Whether the host on the line advertised `capability`.
    fn can(&self, capability: &str) -> bool {
        self.capabilities.borrow().iter().any(|advertised| advertised == capability)
    }

    /// The host's connection as it is now.
    fn client(&self) -> Rc<HostClient> {
        Rc::clone(&self.client.borrow())
    }

    async fn call(&self, call: BoardCall) -> Result<BoardReply, String> {
        self.call_from(call, None).await
    }

    /// One call, with the session the harness named for it, when it named one.
    /// Attaches a caller-scoped UUID `op_id` on durable mutations (`RM-04`).
    async fn call_from(&self, call: BoardCall, session: Option<String>) -> Result<BoardReply, String> {
        let op_id = call.is_durable_mutation().then(|| uuid::Uuid::new_v4().to_string());
        let request = HostRequest::Board {
            member: self.member.clone(),
            project: self.project.clone(),
            call,
            session: session.or_else(|| self.session.clone()),
            op_id,
        };
        match self.send(request).await? {
            HostResponse::Board { reply } => Ok(*reply),
            HostResponse::Error { message, .. } => Err(message),
            other => Err(format!("the host answered something else: {other:?}")),
        }
    }

    /// Sends `request`. A durable call (one with an `op_id`) or a call that only looks
    /// ([`BoardCall::is_read_only`]) whose connection closes under it is sent once more, as it
    /// was, on a connection made anew, which every later call then takes: the host does what one
    /// `op_id` asks once, and answers a call it has done again with what it answered (`RM-04`);
    /// a call that only looks changes nothing, and is sent with no `op_id` again. Draft changes
    /// require the same known host on both connections (see [`check_draft_retry`]). Nothing else is
    /// sent again: not a call that changes the board with no `op_id` (a member stopped or
    /// started, a team notice), not a refusal, not a timeout, and nothing closed under twice.
    async fn send(&self, request: HostRequest) -> Result<HostResponse, String> {
        let needs = match &request {
            HostRequest::Board { call, .. } => needs_of(call),
            _ => None,
        };
        if needs.is_some_and(|capability| !self.can(capability)) {
            return Err("this host does not take revised drafts (it is of a ConsensFlow from before them): \
                        nothing was sent"
                .to_owned());
        }
        let again = match (&request, &self.reconnect) {
            (HostRequest::Board { op_id: Some(_), .. }, Some(reconnect)) => Some((request.clone(), reconnect)),
            (HostRequest::Board { call, .. }, Some(reconnect)) if call.is_read_only() => {
                Some((request.clone(), reconnect))
            }
            _ => None,
        };
        let client = self.client();
        match (client.request(request).await, again) {
            (Err(cf_host::ClientError::Closed), Some((request, reconnect))) => {
                let fresh = match reconnect().await {
                    Ok((fresh, capabilities)) => {
                        check_draft_retry(&request, &client, &fresh)?;
                        *self.capabilities.borrow_mut() = capabilities;
                        Rc::new(fresh)
                    }
                    Err(why) => {
                        return Err(format!(
                            "the host did not answer: {}; and it could not be reached again: {why}",
                            cf_host::ClientError::Closed
                        ))
                    }
                };
                if let Ok(mut kept) = self.client.try_borrow_mut() {
                    *kept = Rc::clone(&fresh);
                }
                // Reached again on a host that no longer takes it: not sent to it again.
                if needs.is_some_and(|capability| !self.can(capability)) {
                    return Err(format!(
                        "the host did not answer: {}; it was reached again, but no longer takes revised drafts: \
                         nothing was sent again, and whether the first try was done is not known (see cf4 board)",
                        cf_host::ClientError::Closed
                    ));
                }
                fresh
                    .request(request)
                    .await
                    .map_err(|e| format!("the host did not answer: {e} (asked once more, on a new connection)"))
            }
            (answered, _) => answered.map_err(|e| format!("the host did not answer: {e}")),
        }
    }
}

/// Reads the project's whole message log with `page`, one call a page: the newest page first,
/// then each one older, from before the oldest message of the page before it, until the host
/// says no older one remains. Oldest first, as one page is, and said as one page with nothing
/// older left. A host that says older messages remain and gives an empty page, or a page that
/// does not reach further back than the one before, is not asked again: the read is refused,
/// never looped for ever, nor given with a gap.
pub fn read_whole_log(mut page: impl FnMut(BoardCall) -> Result<BoardReply, String>) -> Result<BoardReply, String> {
    let mut pages: Vec<Vec<cf_proto::MessageView>> = Vec::new();
    // The oldest message read so far: its id, the page cursor, and its number.
    let mut before: Option<(String, i64)> = None;
    loop {
        let call = BoardCall::LogPage {
            task_id: None,
            before_id: before.as_ref().map(|(id, _)| id.clone()),
            limit: None,
            find: None,
        };
        let (messages, has_more) = match page(call)? {
            BoardReply::LogPage { messages, has_more } => (messages, has_more),
            other => return Err(format!("the host answered something else: {other:?}")),
        };
        let oldest = messages.first().map(|message| message.id.clone());
        pages.push(messages);
        if !has_more {
            break;
        }
        let Some(oldest) = oldest else {
            return Err("the host says older messages remain, and gave an empty page".to_owned());
        };
        let number = cf_proto::board::parse_label('m', &oldest)
            .ok_or_else(|| format!("the host gave a message cf4 cannot read back from: {oldest:?}"))?;
        if let Some((earlier, earlier_number)) = &before {
            if number >= *earlier_number {
                return Err(format!(
                    "the host's page before {earlier} began at {oldest}, which is not older; the log was not read whole"
                ));
            }
        }
        before = Some((oldest, number));
    }
    Ok(BoardReply::LogPage { messages: pages.into_iter().rev().flatten().collect(), has_more: false })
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
            let _ = live_role_brief(env, invocation, cwd, session, true);
        }
        return;
    }
    let live = live_role_brief(env, invocation, cwd, session, false);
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
    // A brief past what the harness takes of a hook is pointed to instead, in the terminal's own
    // channel, as `cf4` reads it everywhere: the board's tools unless it was given the command line
    // alone (`CF4_CHANNEL=cli`).
    let channel = if env.text("CF4_CHANNEL") == Some("cli") {
        cf_engine::text::Channel::Cli
    } else {
        cf_engine::text::Channel::Mcp
    };
    let instead = cf_engine::text::role_brief_too_long_for_a_hook(channel);
    if let Some(said) = cf_harness::session_role::answer_to(&event, &text, instead) {
        let _ = out.write_all(said.as_bytes());
        let _ = out.flush();
    }
}

/// Fetches the calling member's live role brief from the host over `CF4_SOCKET` + `CF4_MEMBER`
/// with a short bounded timeout (`ARCH-16`), carrying any hook-reported `session` so the host
/// persists `conversations` immediately before the agent makes its first board call. A `quiet`
/// hook only tells the session ([`hook_asks`]). Returns `None` if offline, unauthenticated, slow,
/// or quiet.
fn live_role_brief(
    env: &Env,
    invocation: &Invocation,
    cwd: &Path,
    session: Option<String>,
    quiet: bool,
) -> Option<String> {
    let member = env.text("CF4_MEMBER")?.to_owned();
    let socket = socket_of(invocation, env).ok()?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
    let project = project_named(invocation.project.as_deref(), cwd, env.user_home().as_deref());
    runtime.block_on(async move {
        let work = async {
            let (client, _hello) = HostClient::connect(&socket, "cf4-session-role").await.ok()?;
            let line = Line { member: Some(member), session, project: Some(project), ..Line::new(client, None) };
            hook_asks(&line, quiet).await
        };
        tokio::time::timeout(std::time::Duration::from_secs(2), work).await.ok().flatten()
    })
}

/// What a hook asks the host on `line`, which carries its session. A quiet one (`--quiet`,
/// `--notify`) only tells the host the session, with `Started`, which only looks: it neither
/// stamps the pane's brief revision with a brief nobody reads nor builds one. Another asks for
/// the live role brief it prints.
async fn hook_asks(line: &Line, quiet: bool) -> Option<String> {
    let call = if quiet { BoardCall::Started } else { BoardCall::RoleBrief };
    match line.call(call).await.ok()? {
        BoardReply::RoleBrief { brief, .. } if !brief.trim().is_empty() => Some(brief),
        _ => None,
    }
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

/// A saved remote machine, and how it is reached (`RM-05`).
#[derive(Clone)]
struct RemoteMachine {
    label: String,
    ssh_target: String,
    /// Its running local proxy's socket, tried first.
    proxy_sock: PathBuf,
    /// A direct hardened SSH session, where no proxy serves it.
    ssh: SshConfig,
}

impl RemoteMachine {
    /// The saved machine `machine_query` names in `machines.json`.
    fn find(machine_query: &str, env: &Env) -> Result<Self, String> {
        let cf_home = env.cf_home().ok_or_else(|| "no home folder is known (HOME or CONSENSFLOW4_HOME)".to_owned())?;
        let registry = MachineRegistry::load(&cf_home).map_err(|e| format!("could not read machines.json: {e}"))?;
        let profile = registry
            .find(machine_query)
            .ok_or_else(|| format!("no saved machine matches {machine_query:?} in machines.json"))?;
        Ok(Self {
            label: profile.label.clone(),
            ssh_target: profile.ssh_target.clone(),
            proxy_sock: cf_host::machines::proxy_socket_path(&cf_home, &profile.id),
            ssh: SshConfig::for_relay(&profile.ssh_target, profile.relay_command()),
        })
    }

    /// Connects: reuses its running local proxy socket if available, otherwise opens a direct
    /// hardened SSH session.
    async fn connect(&self) -> Result<(HostClient, cf_proto::HostResponse), String> {
        if let Ok((client, hello)) = HostClient::connect(&self.proxy_sock, "cf4").await {
            return Ok((client, hello));
        }
        let (session, info) = HostSession::connect_ssh(&self.ssh, HelloOptions::remote_cli("cf4"))
            .await
            .map_err(|e| format!("could not reach {} ({}): {e}", self.label, self.ssh_target))?;
        Ok((HostClient::from_session(session), info.to_response()))
    }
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
    let (connected, reconnect) = if let Some(machine_name) = remote_machine.as_deref() {
        let machine = RemoteMachine::find(machine_name, env);
        match machine.and_then(|machine| Ok((runtime.block_on(machine.connect())?, machine))) {
            Ok((pair, machine)) => (Ok(pair), reconnect_remote(machine)),
            Err(why) => {
                let _ = writeln!(err, "cf4: {why}");
                return 2;
            }
        }
    } else {
        let any = invocation.command == Command::HostStop;
        let connected = if any {
            runtime.block_on(HostClient::connect_any(&socket, "cf4"))
        } else {
            runtime.block_on(HostClient::connect(&socket, "cf4"))
        };
        (connected, reconnect_local(&socket, any))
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
        Ok((client, hello)) => Line {
            capabilities: RefCell::new(capabilities_of(&hello)),
            member: env.text("CF4_MEMBER").map(str::to_owned),
            // A harness that names the agent's session in a variable of its own says which.
            session: session_from_env(env),
            project: if remote_machine.is_some() {
                invocation.project.clone()
            } else {
                Some(project_named(invocation.project.as_deref(), cwd, env.user_home().as_deref()))
            },
            ..Line::new(client, Some(reconnect))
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
    // One call, and its reply.
    let ask = |call: BoardCall, session: Option<String>| runtime.block_on(line.call_from(call, session));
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
                let reply = ask(call.clone(), session)?;
                let text = render::reply_for_call(cf_engine::text::Channel::Mcp, Some(role), &call, &reply);
                if not_done(&reply) {
                    Err(text)
                } else {
                    Ok(text)
                }
            })
        }
        Command::HostStop => match runtime.block_on(line.client().request(HostRequest::Shutdown)) {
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
            let call = BoardCall::Screen { member: member.clone(), task_id: task.clone() };
            match ask(call.clone(), None) {
                Ok(reply) if not_done(&reply) => {
                    let _ = write!(err, "{}", show(&call, &reply));
                    1
                }
                Ok(reply) => {
                    let _ = write!(out, "{}", show(&call, &reply));
                    0
                }
                Err(why) => {
                    let _ = writeln!(err, "cf4: {why}");
                    1
                }
            }
        }
        // Every block, or the one named: the host gives them all; one is shown here.
        Command::RulesShow { block } => {
            let call = BoardCall::GlobalRulesGet;
            match ask(call.clone(), None) {
                Ok(reply) if not_done(&reply) => {
                    let _ = write!(err, "{}", show(&call, &reply));
                    1
                }
                // One block: that alone, as text or as JSON.
                Ok(BoardReply::GlobalRules { settings, .. }) if block.is_some() => {
                    let shown = match block {
                        Some(block) if invocation.json => render::global_rules_block_json(&settings, block),
                        _ => render::global_rules(&settings, block),
                    };
                    let _ = write!(out, "{shown}");
                    0
                }
                Ok(reply) => {
                    let _ = write!(out, "{}", show(&call, &reply));
                    0
                }
                Err(why) => {
                    let _ = writeln!(err, "cf4: {why}");
                    1
                }
            }
        }
        Command::MessagesFull => {
            let call = BoardCall::LogPage { task_id: None, before_id: None, limit: None, find: None };
            match read_whole_log(|page| runtime.block_on(line.call_from(page, None))) {
                Ok(reply) if not_done(&reply) => {
                    let _ = write!(err, "{}", show(&call, &reply));
                    1
                }
                Ok(reply) => {
                    let _ = write!(out, "{}", show(&call, &reply));
                    0
                }
                Err(why) => {
                    let _ = writeln!(err, "cf4: {why}");
                    1
                }
            }
        }
        Command::Call(ref call) => match ask(call.clone(), None) {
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
            let mut events = line.client().subscribe();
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

    /// `T-606`: the text of a draft revised, of the person's edit at approval and of a decline's
    /// reason, from stdin or a file, is what goes to the host; an approval given no text there
    /// is refused rather than sent as the draft it did not edit.
    #[test]
    fn a_drafts_text_from_stdin_or_a_file_is_what_is_sent() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("edit.txt"), "The person's edit.\n").unwrap();
        let read = |line: &[&str], stdin: &str| -> Result<BoardCall, String> {
            let words: Vec<String> = line.iter().map(|w| (*w).to_owned()).collect();
            let mut invocation = args::parse(&words, tmp.path())?;
            apply_text_source(&mut invocation, tmp.path(), &mut std::io::Cursor::new(stdin.as_bytes().to_vec()))?;
            match invocation.command {
                Command::Call(call) => Ok(call),
                other => Err(format!("{other:?}")),
            }
        };
        let id = || "m-4".to_owned();
        assert_eq!(
            read(&["message", "revise", "m-4", "-"], "Line one.\nLine two.\n").unwrap(),
            BoardCall::MessageRevise { message_id: id(), body: "Line one.\nLine two.".to_owned() }
        );
        assert!(read(&["message", "revise", "m-4", "-"], "  \n").unwrap_err().contains("empty"));
        assert_eq!(
            read(&["message", "approve", "m-4", "--reviewed", "1", "--file", "edit.txt"], "").unwrap(),
            BoardCall::MessageApprove {
                message_id: id(),
                body: Some("The person's edit.".to_owned()),
                reviewed: Some(1)
            }
        );
        assert_eq!(
            read(&["message", "approve", "m-4", "-"], "Edited.\n").unwrap(),
            BoardCall::MessageApprove { message_id: id(), body: Some("Edited.".to_owned()), reviewed: None }
        );
        assert!(read(&["message", "approve", "m-4", "-"], "\n").unwrap_err().contains("empty"));
        assert_eq!(
            read(&["message", "decline", "m-4", "-"], "Covered already.\n").unwrap(),
            BoardCall::MessageDecline { message_id: id(), reason: Some("Covered already.".to_owned()) }
        );
        assert_eq!(
            read(&["message", "decline", "m-4", "-"], "").unwrap(),
            BoardCall::MessageDecline { message_id: id(), reason: None }
        );
    }

    fn message(n: i64) -> cf_proto::MessageView {
        cf_proto::MessageView {
            id: cf_proto::board::message_label(n),
            from: "chief".to_owned(),
            from_role: None,
            to: "w1".to_owned(),
            task_id: None,
            kind: cf_proto::MessageKind::Note,
            body: format!("body {n}"),
            reply_to: None,
            created_at_ms: 0,
            withheld: None,
            read_at_ms: None,
            unreached: false,
            revision: None,
        }
    }

    /// A host's log of `m-1`..`m-<count>`, paged `size` at a time as `Board::log_page` pages it.
    fn paged_host(count: i64, size: usize) -> impl FnMut(BoardCall) -> Result<BoardReply, String> {
        move |call| {
            let BoardCall::LogPage { task_id: None, before_id, limit: None, find: None } = call else {
                return Err(format!("not a whole-log page: {call:?}"));
            };
            let before = before_id.map_or(count + 1, |id| cf_proto::board::parse_label('m', &id).unwrap());
            let older: Vec<i64> = (1..before.min(count + 1)).collect();
            let page = &older[older.len().saturating_sub(size)..];
            Ok(BoardReply::LogPage {
                messages: page.iter().copied().map(message).collect(),
                has_more: older.len() > page.len(),
            })
        }
    }

    fn ids(reply: &BoardReply) -> Vec<String> {
        let BoardReply::LogPage { messages, has_more: false } = reply else {
            panic!("not one whole page: {reply:?}");
        };
        messages.iter().map(|m| m.id.clone()).collect()
    }

    #[test]
    fn the_whole_log_is_read_page_by_page_back_to_its_start_oldest_first() {
        let mut asked = Vec::new();
        let mut host = paged_host(5, 2);
        let whole = read_whole_log(|call| {
            if let BoardCall::LogPage { before_id, .. } = &call {
                asked.push(before_id.clone());
            }
            host(call)
        })
        .unwrap();
        assert_eq!(ids(&whole), ["m-1", "m-2", "m-3", "m-4", "m-5"]);
        assert_eq!(asked, [None, Some("m-4".to_owned()), Some("m-2".to_owned())]);
        // One page, or none written yet: one call.
        assert_eq!(ids(&read_whole_log(paged_host(3, 50)).unwrap()), ["m-1", "m-2", "m-3"]);
        assert!(ids(&read_whole_log(paged_host(0, 50)).unwrap()).is_empty());
    }

    #[test]
    fn a_host_that_pages_badly_is_refused_never_looped_on() {
        // Older messages remain, and the page is empty.
        let empty = read_whole_log(|_| Ok(BoardReply::LogPage { messages: Vec::new(), has_more: true }));
        assert!(empty.unwrap_err().contains("empty page"));
        // The same page again and again: asked twice, then refused.
        let mut calls = 0;
        let stuck = read_whole_log(|_| {
            calls += 1;
            Ok(BoardReply::LogPage { messages: vec![message(4), message(5)], has_more: true })
        });
        assert!(stuck.unwrap_err().contains("not older"));
        assert_eq!(calls, 2);
        // Older is said by number, not text: `m-9` after `m-10` is read on, `m-11` after it refused.
        let mut pages = vec![vec![message(10)], vec![message(9)], vec![message(11)]].into_iter();
        let forward = read_whole_log(|_| Ok(BoardReply::LogPage { messages: pages.next().unwrap(), has_more: true }));
        assert!(forward.unwrap_err().contains("began at m-11"));
        // An id that is no message's, another reply, or a refusal: given back as it is.
        let odd = read_whole_log(|_| {
            Ok(BoardReply::LogPage {
                messages: vec![cf_proto::MessageView { id: "x".to_owned(), ..message(1) }],
                has_more: true,
            })
        });
        assert!(odd.unwrap_err().contains("\"x\""));
        assert!(read_whole_log(|_| Ok(BoardReply::Heard)).unwrap_err().contains("something else"));
        assert_eq!(read_whole_log(|_| Err("not allowed".to_owned())).unwrap_err(), "not allowed");
    }

    #[test]
    fn a_call_that_changes_the_board_carries_an_op_id_and_one_that_only_looks_does_not() {
        let name = || "w1".to_owned();
        let changes = [
            BoardCall::ProjectRename { name: name() },
            BoardCall::ProjectDescribe { description: "Mine".to_owned() },
            BoardCall::ProjectRemove,
            BoardCall::SpecsSet { on: true, folder: None, variant: None },
            BoardCall::ProjectSpecsSet { on: None, folder: None, variant: None },
            BoardCall::GlobalRulesSet { all: Some(String::new()), roles: Vec::new() },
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
            BoardCall::QuestionDismiss { message_id: "m-1".to_owned() },
            BoardCall::MessageApprove { message_id: "m-1".to_owned(), body: None, reviewed: None },
            BoardCall::MessageRevise { message_id: "m-1".to_owned(), body: "Revised.".to_owned() },
            BoardCall::MessageDecline { message_id: "m-1".to_owned(), reason: None },
        ];
        for call in &changes {
            assert!(call.is_durable_mutation(), "{call:?} changes the board");
        }
        let looks = [
            BoardCall::Show,
            BoardCall::LogPage { task_id: None, before_id: None, limit: None, find: None },
            BoardCall::ForYou,
            BoardCall::ProjectList,
            BoardCall::GlobalRulesGet,
        ];
        for call in &looks {
            assert!(!call.is_durable_mutation() && call.is_read_only(), "{call:?} only looks");
        }
    }

    /// What a made-up host does with each board call it reads.
    #[derive(Clone, Copy)]
    enum Does {
        /// Closes the whole connection, the call unanswered.
        Drops,
        Refuses,
        Answers,
    }

    /// A made-up host on an in-memory connection: it greets, hands each board call to `heard`,
    /// then does with it what `does` says.
    async fn made_up_host(
        does: Does,
        heard: tokio::sync::mpsc::UnboundedSender<HostRequest>,
    ) -> Result<HostClient, String> {
        made_up_host_advertising(does, "h1", "b1", &[], heard).await.map(|(client, _)| client)
    }

    /// As [`made_up_host`], advertising `advertises` at hello; with what the line read of it.
    async fn made_up_host_advertising(
        does: Does,
        host_id: &'static str,
        boot_id: &'static str,
        advertises: &'static [&'static str],
        heard: tokio::sync::mpsc::UnboundedSender<HostRequest>,
    ) -> Result<(HostClient, Vec<String>), String> {
        use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            let (read, mut write) = tokio::io::split(theirs);
            let mut lines = tokio::io::BufReader::new(read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(cf_host::server::WireFrame::Request { id, req }) = serde_json::from_str(&line) else {
                    return;
                };
                let res = match req {
                    HostRequest::Hello { .. } => serde_json::from_value(serde_json::json!({
                        "kind": "hello",
                        "protocol_version": cf_proto::PROTOCOL_VERSION,
                        "min_protocol": cf_proto::PROTOCOL_VERSION,
                        "max_protocol": cf_proto::PROTOCOL_VERSION,
                        "host_id": host_id,
                        "boot_id": boot_id,
                        "host_version": "4.0.0",
                        "host_pid": 1,
                        "capabilities": advertises,
                    }))
                    .unwrap(),
                    req @ HostRequest::Board { .. } => {
                        let _ = heard.send(req);
                        match does {
                            Does::Drops => return,
                            Does::Refuses => {
                                HostResponse::Error { code: "refused".to_owned(), message: "not yours".to_owned() }
                            }
                            Does::Answers => HostResponse::Board { reply: Box::new(BoardReply::Heard) },
                        }
                    }
                    other => HostResponse::Error { code: "unknown".to_owned(), message: format!("{other:?}") },
                };
                let frame = serde_json::to_string(&cf_host::server::WireFrame::Response { id, res }).unwrap() + "\n";
                if write.write_all(frame.as_bytes()).await.is_err() {
                    return;
                }
            }
        });
        let (session, hello) =
            HostSession::from_stream(ours, HelloOptions::local("cf4-test")).await.map_err(|e| e.to_string())?;
        Ok((HostClient::from_session(session), capabilities_of(&hello.to_response())))
    }

    /// A line on a host that does `first`, made anew on one that does `then`; how many times it
    /// was made anew; and every board call either host heard.
    async fn line_on(
        first: Does,
        then: Does,
    ) -> (Line, Rc<std::cell::Cell<u32>>, tokio::sync::mpsc::UnboundedReceiver<HostRequest>) {
        line_advertising((first, &[]), (then, &[])).await
    }

    /// As [`line_on`], each host advertising what it is paired with.
    async fn line_advertising(
        (first, first_advertises): (Does, &'static [&'static str]),
        (then, then_advertises): (Does, &'static [&'static str]),
    ) -> (Line, Rc<std::cell::Cell<u32>>, tokio::sync::mpsc::UnboundedReceiver<HostRequest>) {
        line_between((first, "h1", "b1", first_advertises), (then, "h1", "b1", then_advertises)).await
    }

    async fn line_between(
        (first, host, boot, first_advertises): (Does, &'static str, &'static str, &'static [&'static str]),
        (then, next_host, next_boot, then_advertises): (Does, &'static str, &'static str, &'static [&'static str]),
    ) -> (Line, Rc<std::cell::Cell<u32>>, tokio::sync::mpsc::UnboundedReceiver<HostRequest>) {
        let (tell, heard) = tokio::sync::mpsc::unbounded_channel();
        let made = Rc::new(std::cell::Cell::new(0));
        let counted = Rc::clone(&made);
        let (client, capabilities) =
            made_up_host_advertising(first, host, boot, first_advertises, tell.clone()).await.unwrap();
        let reconnect: Reconnect = Box::new(move || {
            counted.set(counted.get() + 1);
            Box::pin(made_up_host_advertising(then, next_host, next_boot, then_advertises, tell.clone()))
        });
        let line = Line {
            member: Some("w1".to_owned()),
            project: Some("demo".to_owned()),
            capabilities: RefCell::new(capabilities),
            ..Line::new(client, Some(reconnect))
        };
        (line, made, heard)
    }

    fn approve(reviewed: Option<u32>) -> BoardCall {
        BoardCall::MessageApprove { message_id: "m-7".to_owned(), body: None, reviewed }
    }

    #[tokio::test]
    async fn draft_retry_refuses_a_replacement_host_even_with_the_same_capabilities() {
        for call in [
            approve(Some(1)),
            approve(None),
            BoardCall::MessageApprove { message_id: "m-7".to_owned(), body: Some("Edit.".to_owned()), reviewed: None },
            BoardCall::MessageDecline { message_id: "m-7".to_owned(), reason: None },
            BoardCall::MessageRevise { message_id: "m-7".to_owned(), body: "New.".to_owned() },
        ] {
            let (mut line, made, mut heard) = line_between(
                (Does::Drops, "h1", "b1", &["message-revise"]),
                (Does::Answers, "h2", "b2", &["message-revise"]),
            )
            .await;
            line.member = matches!(call, BoardCall::MessageRevise { .. }).then(|| "counsel".to_owned());
            let original = line.client();
            let reply = within(&line, call.clone()).await;
            let asked = all(&mut heard);
            assert_eq!(made.get(), 1);
            assert_eq!(asked.len(), 1, "{reply:?}: {asked:?}");
            assert!(matches!(&asked[0], HostRequest::Board { call: sent, op_id: Some(_), .. } if sent == &call));
            assert!(Rc::ptr_eq(&original, &line.client()));
            let failed = reply.unwrap_err();
            assert!(failed.contains("different host") && failed.contains("is not known"), "{failed}");
            assert!(failed.contains("original host") && failed.contains("cf4 history --message m-7"), "{failed}");
        }
    }

    #[tokio::test]
    async fn draft_retry_needs_a_known_host_id_on_both_connections() {
        for (host, next_host) in [("", "h2"), ("h1", ""), ("", ""), (" ", " ")] {
            let (mut line, _, mut heard) =
                line_between((Does::Drops, host, "b1", &[]), (Does::Answers, next_host, "b2", &["message-revise"]))
                    .await;
            line.member = None;
            let original = line.client();
            let reply = within(&line, approve(None)).await;
            let asked = all(&mut heard);
            assert_eq!(asked.len(), 1, "{reply:?}: {asked:?}");
            assert!(Rc::ptr_eq(&original, &line.client()));
            assert!(!line.can("message-revise"));
            let failed = reply.unwrap_err();
            assert!(failed.contains("identity") && failed.contains("is not known"), "{failed}");
            assert!(failed.contains("original host") && failed.contains("cf4 history --message m-7"), "{failed}");
        }
    }

    /// `T-606`: a Counsel's draft revised, or approved as of the revision reviewed, goes only to a
    /// host that advertises `message-revise`: one from before would drop `reviewed`, and could send
    /// what the person did not review. An approval that names no revision goes to any host.
    #[tokio::test]
    async fn a_call_bound_to_a_drafts_revision_goes_only_to_a_host_that_takes_revised_drafts() {
        let (line, _, mut heard) = line_advertising((Does::Answers, &["question-dismiss"]), (Does::Answers, &[])).await;
        let revise = BoardCall::MessageRevise { message_id: "m-7".to_owned(), body: "New.".to_owned() };
        for call in [approve(Some(0)), approve(Some(1)), revise] {
            let refused = within(&line, call.clone()).await.unwrap_err();
            assert!(
                refused.contains("does not take revised drafts") && refused.contains("nothing was sent"),
                "{refused}"
            );
        }
        assert!(all(&mut heard).is_empty());
        assert_eq!(within(&line, approve(None)).await, Ok(BoardReply::Heard));
        assert!(
            matches!(&all(&mut heard)[..], [HostRequest::Board { call, op_id: Some(_), .. }] if *call == approve(None))
        );
        let (line, _, mut heard) = line_advertising((Does::Answers, &["message-revise"]), (Does::Answers, &[])).await;
        assert_eq!(within(&line, approve(Some(1))).await, Ok(BoardReply::Heard));
        assert!(matches!(&all(&mut heard)[..], [HostRequest::Board { call, .. }] if *call == approve(Some(1))));
    }

    /// Closed under, it is sent once more, as it was, only to a host that still takes revised
    /// drafts: reached again on one from before, it is not, and the person is told it is not known
    /// whether the first try was done.
    #[tokio::test]
    async fn draft_retry_after_a_reboot_keeps_the_op_id_and_checks_capabilities_again() {
        let (mut line, made, mut heard) = line_between(
            (Does::Drops, "h1", "b1", &["message-revise"]),
            (Does::Answers, "h1", "b2", &["message-revise"]),
        )
        .await;
        line.member = None;
        assert_eq!(within(&line, approve(Some(2))).await, Ok(BoardReply::Heard));
        assert_eq!(made.get(), 1);
        let asked = all(&mut heard);
        assert!(matches!(&asked[..], [HostRequest::Board { op_id: Some(_), .. }, _]), "{asked:?}");
        assert_eq!(asked[0], asked[1]);
        let (mut line, made, mut heard) =
            line_between((Does::Drops, "h1", "b1", &["message-revise"]), (Does::Answers, "h1", "b2", &[])).await;
        line.member = None;
        let failed = within(&line, approve(Some(2))).await.unwrap_err();
        assert!(failed.contains("no longer takes revised drafts") && failed.contains("is not known"), "{failed}");
        assert_eq!(made.get(), 1);
        assert_eq!(all(&mut heard).len(), 1);
        // A later revision-bound call on that line is refused there, sent to no one.
        assert!(within(&line, approve(Some(2))).await.unwrap_err().contains("nothing was sent"));
        assert!(all(&mut heard).is_empty());
    }

    /// One call on `line`, failing the test rather than hanging it.
    async fn within(line: &Line, call: BoardCall) -> Result<BoardReply, String> {
        tokio::time::timeout(std::time::Duration::from_secs(5), line.call(call)).await.unwrap()
    }

    fn all(heard: &mut tokio::sync::mpsc::UnboundedReceiver<HostRequest>) -> Vec<HostRequest> {
        std::iter::from_fn(|| heard.try_recv().ok()).collect()
    }

    #[tokio::test]
    async fn a_durable_call_closed_under_is_sent_once_more_as_it_was_on_a_new_connection_kept_after() {
        let (line, made, mut heard) = line_on(Does::Drops, Does::Answers).await;
        assert_eq!(within(&line, BoardCall::Inbox).await, Ok(BoardReply::Heard));
        assert_eq!(made.get(), 1);
        let asked = all(&mut heard);
        assert_eq!(asked.len(), 2, "{asked:?}");
        assert!(matches!(&asked[0], HostRequest::Board { call: BoardCall::Inbox, op_id: Some(_), .. }), "{asked:?}");
        // The very same request, its `op_id` with it.
        assert_eq!(asked[0], asked[1]);
        // A later call goes on the new connection, made no more.
        assert_eq!(within(&line, BoardCall::Show).await, Ok(BoardReply::Heard));
        assert_eq!(made.get(), 1);
        assert!(matches!(&all(&mut heard)[..], [HostRequest::Board { call: BoardCall::Show, op_id: None, .. }]));
    }

    #[tokio::test]
    async fn a_durable_call_closed_under_twice_is_not_sent_a_third_time() {
        let (line, made, mut heard) = line_on(Does::Drops, Does::Drops).await;
        let failed = within(&line, BoardCall::MemberHands { name: "w1".to_owned(), own_hands: true }).await;
        assert!(failed.unwrap_err().contains("host connection closed"));
        assert_eq!(made.get(), 1);
        let asked = all(&mut heard);
        assert_eq!(asked.len(), 2, "{asked:?}");
        assert!(matches!(&asked[0], HostRequest::Board { op_id: Some(_), .. }), "{asked:?}");
        assert_eq!(asked[0], asked[1]);
    }

    #[tokio::test]
    async fn a_call_that_only_looks_closed_under_is_sent_once_more_with_no_op_id() {
        // A read keeps its usual retry behavior even if a different host answers.
        let (line, made, mut heard) =
            line_between((Does::Drops, "h1", "b1", &[]), (Does::Answers, "h2", "b2", &[])).await;
        assert_eq!(within(&line, BoardCall::Show).await, Ok(BoardReply::Heard));
        assert_eq!(made.get(), 1);
        let asked = all(&mut heard);
        assert!(
            matches!(
                &asked[..],
                [
                    HostRequest::Board { call: BoardCall::Show, op_id: None, .. },
                    HostRequest::Board { call: BoardCall::Show, op_id: None, .. }
                ]
            ),
            "{asked:?}"
        );
        assert_eq!(asked[0], asked[1]);
        // Closed under twice: not asked a third time.
        let (line, made, mut heard) = line_on(Does::Drops, Does::Drops).await;
        assert!(within(&line, BoardCall::Show).await.unwrap_err().contains("host connection closed"));
        assert_eq!(made.get(), 1);
        assert_eq!(all(&mut heard).len(), 2);
    }

    #[tokio::test]
    async fn a_call_that_changes_the_board_with_no_op_id_or_is_refused_is_never_sent_again() {
        // Closed under a call that changes the board and keeps no receipt: not asked again.
        let (line, made, mut heard) = line_on(Does::Drops, Does::Answers).await;
        assert!(within(&line, BoardCall::TeamNotify).await.unwrap_err().contains("host connection closed"));
        assert_eq!(made.get(), 0);
        assert!(matches!(&all(&mut heard)[..], [HostRequest::Board { call: BoardCall::TeamNotify, op_id: None, .. }]));
        // A durable call the host refuses: its refusal, as it is.
        let (line, made, mut heard) = line_on(Does::Refuses, Does::Answers).await;
        assert_eq!(within(&line, BoardCall::Inbox).await, Err("not yours".to_owned()));
        assert_eq!(made.get(), 0);
        assert!(matches!(&all(&mut heard)[..], [HostRequest::Board { op_id: Some(_), .. }]));
    }

    /// A quiet hook (`cf4 session-role --quiet`, `--notify`) with a session tells the host only
    /// the session, with `Started` (which only looks), never `RoleBrief`; a hook that prints the
    /// role asks for it, with its session.
    #[tokio::test]
    async fn a_quiet_hook_tells_the_session_with_started_and_never_asks_for_the_role() {
        for (quiet, asked) in [(true, BoardCall::Started), (false, BoardCall::RoleBrief)] {
            let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
            let client = made_up_host(Does::Answers, tell).await.unwrap();
            let line = Line {
                member: Some("rg-w1".to_owned()),
                project: Some("demo".to_owned()),
                session: Some("s-new".to_owned()),
                ..Line::new(client, None)
            };
            let said = tokio::time::timeout(std::time::Duration::from_secs(5), hook_asks(&line, quiet)).await.unwrap();
            assert_eq!(said, None, "the made-up host answers `Heard`");
            match &all(&mut heard)[..] {
                [HostRequest::Board { call, session: Some(session), member: Some(member), op_id: None, .. }] => {
                    assert_eq!((call, session.as_str(), member.as_str()), (&asked, "s-new", "rg-w1"), "{quiet}");
                }
                other => panic!("{quiet}: {other:?}"),
            }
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
            answer_queued: false,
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
                    inbox_for_you: None,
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
