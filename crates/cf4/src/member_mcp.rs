//! `cf4 mcp member`: a team member's own board MCP server, as an opted-in terminal starts it
//! (`board-connection` BC-04).
//!
//! It is the member's alone, and never the person's. What it is comes from the terminal's launch
//! and nothing else:
//! - its host is `CF4_SOCKET`, over local IPC: no default socket, project, home, remote machine
//!   or person stands in for it;
//! - its pass is `CF4_MEMBER`, nonblank Unicode text; its role is `CF4_ROLE`, a role's word. Neither
//!   has a default.
//!
//! Its connection is bound before any board call goes on it:
//! 1. once the client's `initialize` is answered: the host's connection is made (bounded), the host
//!    must advertise `member-mcp`, and `MemberMcpBind { member, role, prior: None }` must be
//!    answered with `MemberMcpBound { link }`;
//! 2. once the client is initialized (`notifications/initialized`, or its first `tools/list`
//!    answered): `MemberMcpReady` on that same connection must be answered with `Ok`.
//!
//! Only then do tool calls go, each with the pass. Before then, and for good once a step fails,
//! each tool call is answered with why, typed, and nothing is sent. No step is tried twice.
//!
//! A `desktop` call alone does not go on that connection: the host takes none on a bound one
//! (`eval-bcu-05`). It goes, with the pass, on an unbound connection made for it alone, under a
//! name of its own (the host keeps `cf4 mcp member` for the bound line), let go once answered,
//! never made anew.
//!
//! With its pass or role missing and its socket known, it binds once with what is missing left
//! out, so that the host can tell which terminal's launch lacks it. Whatever the host answers, it
//! is not bound, sends nothing more, and makes no call.
//!
//! A connection that closes under a call is made anew as every line's is ([`crate::Line::send`],
//! once): bound again with `prior`, the link it was Ready as, and Ready again, before the call goes
//! again, with its `op_id`. It never binds afresh (`prior: None`) after its first time.

use std::cell::Cell;
use std::ffi::OsStr;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use cf_base::env::Env;
use cf_host::HostClient;
use cf_proto::host::MEMBER_MCP_CAPABILITY;
use cf_proto::{BoardCall, HostRequest, HostResponse, MemberRole};

use crate::catalog::{self, CatalogError};
use crate::mcp::{self, Handshake};
use crate::{CallError, CallErrorKind, Line, Reconnect, TransportKind};

/// How long the host's connection may take to be made, its greeting included.
pub const CONNECT_WITHIN: Duration = Duration::from_secs(5);
/// How long the host may take to answer a Bind, or a Ready.
pub const HANDSHAKE_WITHIN: Duration = Duration::from_secs(5);

/// What the host is told the member's bound connection is called. The host keeps this name for
/// that line alone: whatever follows such a hello goes to binding and the bound line, never to the
/// host's other requests.
const CLIENT_NAME: &str = "cf4 mcp member";
/// What the host is told a desktop call's own connection is called: any name but [`CLIENT_NAME`],
/// so that the call reaches the host's desktop dispatch, as `cf4 desktop`'s does.
const DESKTOP_CLIENT_NAME: &str = "cf4-desktop-mcp";

/// How long each step of the handshake may take: [`CONNECT_WITHIN`] and [`HANDSHAKE_WITHIN`],
/// or a test's own.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Bounds {
    pub(crate) connect: Duration,
    pub(crate) handshake: Duration,
}

impl Bounds {
    pub(crate) const LAUNCH: Self = Self { connect: CONNECT_WITHIN, handshake: HANDSHAKE_WITHIN };
}

/// The link a member line's connection was Ready as; none until it is. Shared by the line, which
/// sends nothing to the board without it, and by its reconnect, which binds anew from it.
pub(crate) type Bound = Rc<Cell<Option<u64>>>;

/// Why a variable of the launch cannot be used, in fixed words: never its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unusable {
    NotSet,
    Empty,
    Blank,
    NotUnicode,
    NoRole,
}

impl Unusable {
    const fn words(self) -> &'static str {
        match self {
            Self::NotSet => "is not set",
            Self::Empty => "is empty",
            Self::Blank => "is blank",
            Self::NotUnicode => "is not Unicode text",
            Self::NoRole => "names no team role",
        }
    }

    /// `value` as text: set, not empty, and Unicode.
    fn text(value: Option<&OsStr>) -> Result<&str, Self> {
        match value {
            None => Err(Self::NotSet),
            Some(value) if value.is_empty() => Err(Self::Empty),
            Some(value) => value.to_str().ok_or(Self::NotUnicode),
        }
    }
}

/// What the terminal's launch says of this member, read once.
struct Context {
    socket: Result<PathBuf, Unusable>,
    member: Result<String, Unusable>,
    role: Result<MemberRole, Unusable>,
}

impl Context {
    fn read(env: &Env) -> Self {
        let socket = match env.os("CF4_SOCKET") {
            None => Err(Unusable::NotSet),
            Some(path) if path.is_empty() => Err(Unusable::Empty),
            Some(path) => Ok(PathBuf::from(path)),
        };
        let member = Unusable::text(env.os("CF4_MEMBER")).and_then(|pass| {
            if pass.trim().is_empty() {
                Err(Unusable::Blank)
            } else {
                Ok(pass.to_owned())
            }
        });
        let role = Unusable::text(env.os("CF4_ROLE"))
            .and_then(|word| MemberRole::from_stored_word(word).ok_or(Unusable::NoRole));
        Self { socket, member, role }
    }

    /// Why it is not whole, as every call is told it; none when it is.
    fn missing(&self) -> Option<CatalogError> {
        let unusable: Vec<String> = [
            ("CF4_SOCKET", self.socket.as_ref().err()),
            ("CF4_MEMBER", self.member.as_ref().err()),
            ("CF4_ROLE", self.role.as_ref().err()),
        ]
        .into_iter()
        .filter_map(|(name, why)| why.map(|why| format!("{name} {}", why.words())))
        .collect();
        (!unusable.is_empty()).then(|| {
            CatalogError::new(
                CatalogError::MEMBER_CONTEXT_MISSING,
                format!(
                    "this terminal's board server was started without what names its team member ({}), so it \
                     cannot connect as one, and this call was not sent.",
                    unusable.join(", ")
                ),
            )
        })
    }
}

/// How far this server's connection has come.
enum Stage {
    /// The client's `initialize` is still to come.
    Waiting,
    /// Bound as `link` on the line's connection; Ready waits for the client to be initialized.
    Bound { link: u64 },
    /// Ready: calls go on the line.
    Ready,
    /// Not bound, for good: why, as every call is told it.
    Unbound(CatalogError),
}

/// A tool call's answer while the connection could not be made, for `why`.
fn not_sent(why: &CallError) -> CatalogError {
    CatalogError::new(
        why.code(),
        format!("this terminal's board connection was not made, so this call was not sent: {}", why.message()),
    )
}

/// The host's refusal of a step of the handshake. A code `cf4` says in fixed words keeps its
/// typed code: the route's seven, the store's and the host's own (`store-failed` and
/// `board-failed` as `BOARD_FAILED`, `no-board` as `NO_BOARD`, the frame's and protocol's as
/// `HOST_PROTOCOL`, `proxy-disconnected` as `HOST_CLOSED`), in the catalog's words, or in the
/// handshake's own where the catalog's are of a call ([`handshake_says`]). Any other (a board's
/// refusal, whose words would be the host's, or a code `cf4` does not know) is no answer to a
/// connection: `HOST_PROTOCOL`, with the host's words dropped. None gives a host code.
fn refused(code: &str, message: String) -> CallError {
    match catalog::host_reason(code) {
        Some(reason) if reason.says.is_some() => match handshake_says(reason.code) {
            Some(says) => CallError { kind: CallErrorKind::Host { code: Some(reason.wire) }, message: says.to_owned() },
            None => CallError::from_host(code, message),
        },
        _ => CallError::transport(
            TransportKind::Protocol,
            "the host refused this terminal's board connection with an answer cf4 does not take for one",
        ),
    }
}

/// What a step of the handshake that failed under the board, or under a remote host's line, is
/// said in, by its typed code. The catalog's words for these codes are of a board call, and say
/// whether it was done is not known; a step of the handshake is no call, so they say only that
/// the connection failed. Where a call's reply was lost before the connection was made anew, the
/// line says of that call, after these, that whether it was done is not known.
fn handshake_says(code: &'static str) -> Option<&'static str> {
    match code {
        CatalogError::BOARD_FAILED => Some("the board failed while it took the connection."),
        CatalogError::HOST_CLOSED => Some("the remote host's line closed before it answered the connection."),
        _ => None,
    }
}

/// The host on `socket`, greeted as `client_name`, within `bounds`: its connection, and what it
/// advertised at hello.
async fn connect(socket: &Path, client_name: &str, bounds: Bounds) -> Result<(HostClient, Vec<String>), CallError> {
    match tokio::time::timeout(
        bounds.connect,
        HostClient::connect_with(socket, cf_host::HelloOptions::local(client_name)),
    )
    .await
    {
        Err(_) => Err(CallError::transport(TransportKind::Timeout, "the host did not greet this connection in time")),
        Ok(Err(e)) => {
            let (kind, what) = TransportKind::of(&e);
            Err(CallError::transport(kind, format!("the host could not be reached: {what}")))
        }
        Ok(Ok((client, hello))) => Ok((client, crate::capabilities_of(&hello))),
    }
}

/// Why a host that did not advertise `member-mcp` is not bound to.
fn unsupported() -> CallError {
    CallError::transport(
        TransportKind::Unsupported,
        "the host does not take a team member's own board connection (it does not advertise member-mcp), so \
         nothing was asked of it",
    )
}

/// Binds the connection: `MemberMcpBound { link }` alone is the host's yes.
async fn bind_on(
    client: &HostClient,
    member: Option<String>,
    role: Option<MemberRole>,
    prior: Option<u64>,
    within: Duration,
) -> Result<u64, CallError> {
    match client.request_timeout(HostRequest::MemberMcpBind { member, role, prior }, within).await {
        Ok(HostResponse::MemberMcpBound { link }) => Ok(link),
        Ok(HostResponse::Error { code, message }) => Err(refused(&code, message)),
        // What it was is not said: an answer of another kind can carry anything.
        Ok(_) => Err(CallError::transport(
            TransportKind::Protocol,
            "the host answered this terminal's board connection with something other than its binding",
        )),
        Err(e) => Err(CallError::no_answer(&e, "")),
    }
}

/// Says the bound connection is Ready: `Ok` alone is the host's yes.
async fn ready_on(client: &HostClient, within: Duration) -> Result<(), CallError> {
    match client.request_timeout(HostRequest::MemberMcpReady, within).await {
        Ok(HostResponse::Ok) => Ok(()),
        Ok(HostResponse::Error { code, message }) => Err(refused(&code, message)),
        Ok(_) => Err(CallError::transport(
            TransportKind::Protocol,
            "the host answered this terminal's board connection being ready with something other than its yes",
        )),
        Err(e) => Err(CallError::no_answer(&e, "")),
    }
}

/// A [`Reconnect`] for a member line: the host on `socket` again, bound with `prior`, the link the
/// line was Ready as, and Ready, before anything is sent again on it. A host that no longer
/// advertises `member-mcp` is asked nothing; a refusal keeps its code. The link becomes the new
/// one only once the new connection is Ready.
fn reconnect_member(socket: PathBuf, member: String, role: MemberRole, bound: Bound, bounds: Bounds) -> Reconnect {
    Box::new(move || {
        let (socket, member, bound) = (socket.clone(), member.clone(), Rc::clone(&bound));
        Box::pin(async move {
            let Some(prior) = bound.get() else {
                return Err(CallError::local(
                    CatalogError::LINK_NOT_READY,
                    "this terminal's board connection was never ready, so it is not made anew",
                ));
            };
            let (client, capabilities) = connect(&socket, CLIENT_NAME, bounds).await?;
            if !capabilities.iter().any(|advertised| advertised == MEMBER_MCP_CAPABILITY) {
                return Err(unsupported());
            }
            let link = bind_on(&client, Some(member), Some(role), Some(prior), bounds.handshake).await?;
            ready_on(&client, bounds.handshake).await?;
            bound.set(Some(link));
            Ok((client, capabilities))
        })
    })
}

/// The member's own server: its launch's context, its line once bound, and how far it has come.
struct Member<'e> {
    env: &'e Env,
    context: Context,
    bounds: Bounds,
    /// One worker drives the connection while the server reads its input; `None` when it could
    /// not be started.
    runtime: Option<tokio::runtime::Runtime>,
    line: Option<Line>,
    bound: Bound,
    stage: Stage,
}

impl Member<'_> {
    /// On the client's `initialize` answered: the host's connection made and bound, or why not.
    fn bind(&mut self) -> Stage {
        let Some(runtime) = &self.runtime else {
            return Stage::Unbound(not_sent(&CallError::transport(
                TransportKind::Unavailable,
                "cf4 could not start its connection to the host",
            )));
        };
        let missing = self.context.missing();
        let Ok(socket) = &self.context.socket else {
            return Stage::Unbound(missing.unwrap_or_else(|| not_sent(&unsupported())));
        };
        let bounds = self.bounds;
        if let Some(missing) = missing {
            // Its socket is known: the host is told, by a bind with what is missing left out,
            // so that it can tell which terminal's launch lacks it. Whatever it answers, nothing
            // is bound and nothing more is sent.
            let member = self.context.member.clone().ok();
            let role = self.context.role.ok();
            runtime.block_on(async move {
                if let Ok((client, capabilities)) = connect(socket, CLIENT_NAME, bounds).await {
                    if capabilities.iter().any(|advertised| advertised == MEMBER_MCP_CAPABILITY) {
                        let _ = bind_on(&client, member, role, None, bounds.handshake).await;
                    }
                }
            });
            return Stage::Unbound(missing);
        }
        let (Ok(member), Ok(role)) = (&self.context.member, self.context.role) else {
            return Stage::Unbound(not_sent(&unsupported()));
        };
        let bound = runtime.block_on(async {
            let (client, capabilities) = connect(socket, CLIENT_NAME, bounds).await?;
            if !capabilities.iter().any(|advertised| advertised == MEMBER_MCP_CAPABILITY) {
                return Err(unsupported());
            }
            let link = bind_on(&client, Some(member.clone()), Some(role), None, bounds.handshake).await?;
            Ok((client, capabilities, link))
        });
        match bound {
            Ok((client, capabilities, link)) => {
                let reconnect = reconnect_member(socket.clone(), member.clone(), role, Rc::clone(&self.bound), bounds);
                self.line = Some(Line {
                    member: Some(member.clone()),
                    // The pass names the project: none is named for it.
                    project: None,
                    session: crate::session_from_env(self.env),
                    capabilities: std::cell::RefCell::new(capabilities),
                    bound: Some(Rc::clone(&self.bound)),
                    ..Line::new(client, Some(reconnect))
                });
                Stage::Bound { link }
            }
            Err(why) => Stage::Unbound(not_sent(&why)),
        }
    }

    /// On the client initialized: the bound connection said Ready, on that same connection, or why
    /// not. A connection that is not made Ready is let go.
    fn ready(&mut self, link: u64) -> Stage {
        let ready = match (&self.runtime, &self.line) {
            (Some(runtime), Some(line)) => {
                let client = line.client();
                runtime.block_on(ready_on(&client, self.bounds.handshake))
            }
            _ => Err(CallError::local(CatalogError::LINK_NOT_READY, "this terminal's board connection is gone")),
        };
        match ready {
            Ok(()) => {
                self.bound.set(Some(link));
                Stage::Ready
            }
            Err(why) => {
                self.line = None;
                Stage::Unbound(not_sent(&why))
            }
        }
    }
}

/// Whether `call` drives this host's desktop. The host takes none on a bound member connection
/// (`eval-bcu-05`: desktop control is isolated from it), so each goes on a connection of its own
/// ([`desktop_call`]).
const fn is_desktop(call: &BoardCall) -> bool {
    matches!(call, BoardCall::DesktopRun { .. } | BoardCall::DesktopStatus | BoardCall::DesktopDone)
}

/// A desktop call on a connection made for it alone, as `cf4 desktop` makes one: unbound, greeted
/// as [`DESKTOP_CLIENT_NAME`], with the member line's pass and session, let go once answered. It is
/// never made anew, so the call is never sent twice, and a host that does not advertise what the
/// call needs on this very connection (`computer-use`, and `computer-use-v2` for an extended
/// action) is asked nothing.
async fn desktop_call(
    socket: &Path,
    bound_line: &Line,
    bounds: Bounds,
    call: BoardCall,
    session: Option<String>,
) -> Result<cf_proto::BoardReply, CallError> {
    let (client, capabilities) = connect(socket, DESKTOP_CLIENT_NAME, bounds).await?;
    let line = Line {
        member: bound_line.member.clone(),
        project: None,
        session: bound_line.session.clone(),
        capabilities: std::cell::RefCell::new(capabilities),
        waiting: Rc::clone(&bound_line.waiting),
        ..Line::new(client, None)
    };
    line.call_from(call, session).await
}

impl mcp::Board for Member<'_> {
    fn call(&mut self, request: catalog::ToolCall, session: Option<String>) -> Result<mcp::ToolOutput, CatalogError> {
        let (Some(runtime), Some(line), Ok(socket), Ok(role)) =
            (&self.runtime, &self.line, &self.context.socket, self.context.role)
        else {
            return Err(not_sent(&CallError::local(
                CatalogError::LINK_NOT_READY,
                "this terminal's board connection is not ready",
            )));
        };
        let call = &request.call;
        let reply = if is_desktop(call) {
            runtime.block_on(desktop_call(socket, line, self.bounds, call.clone(), session))
        } else {
            runtime.block_on(line.call_from(call.clone(), session))
        }
        .map_err(|why| why.tool_error())?;
        crate::tool_output(role, &request, reply, line.waiting.take())
    }

    fn handshake(&mut self, reached: Handshake) {
        self.stage = match (std::mem::replace(&mut self.stage, Stage::Waiting), reached) {
            (Stage::Waiting, Handshake::Initialize) => self.bind(),
            (Stage::Bound { link }, Handshake::Initialized) => self.ready(link),
            (stage, _) => stage,
        };
    }

    fn refuses(&mut self) -> Option<CatalogError> {
        match &self.stage {
            Stage::Ready if self.bound.get().is_some() && self.line.is_some() => None,
            Stage::Unbound(why) => Some(why.clone()),
            // What is missing from its launch is said at once, before the client has started it.
            Stage::Waiting | Stage::Bound { .. } | Stage::Ready => Some(self.context.missing().unwrap_or_else(|| {
                CatalogError::new(
                    CatalogError::LINK_NOT_READY,
                    "this terminal's board connection is not ready yet: its MCP client has not finished starting \
                     it, so this call was not sent.",
                )
            })),
        }
    }
}

/// Serves `cf4 mcp member` until its input ends; always 0. Nothing is written but the server's
/// answers: no error goes to stderr, and the server is never left before it serves. One run from a
/// sub-agent's shell is refused before this ([`crate::run`]).
pub(crate) fn serve(env: &Env, input: &mut dyn BufRead, out: &mut dyn Write) -> u8 {
    serve_within(env, input, out, Bounds::LAUNCH)
}

/// As [`serve`], each step of the handshake within `bounds`.
pub(crate) fn serve_within(env: &Env, input: &mut dyn BufRead, out: &mut dyn Write, bounds: Bounds) -> u8 {
    let context = Context::read(env);
    // The tools of its own role are offered. With no usable role, `inbox_read` alone, for
    // diagnosis only: every call, that one too, is refused and not sent to the board. No default
    // role stands in.
    let role = context.role.ok().map(|role| crate::seat_from_env(env, role));
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().ok();
    let mut member =
        Member { env, context, bounds, runtime, line: None, bound: Rc::new(Cell::new(None)), stage: Stage::Waiting };
    mcp::serve_board_with_capabilities(
        input,
        out,
        role,
        mcp::SessionKeys::of(env),
        crate::browser_use_from_env(env),
        crate::computer_use_from_env(env),
        &mut member,
    )
}

// Unix sockets: a made-up host on one, as a terminal's launch names its host.
#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::ffi::OsString;
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::os::unix::ffi::OsStringExt as _;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::thread::JoinHandle;

    use cf_proto::BoardReply;
    use serde_json::{json, Value};

    use super::*;

    /// What a host or a connection may carry that no answer may show.
    const SECRET: &str = "grant rg-SECRET of /Users/someone/.consensflow4/board.db, session s-SECRET (os error 2)";
    const SECRETS: &[&str] = &["rg-SECRET", "/Users/someone", "s-SECRET", "board.db", "os error"];
    /// The terminal's pass, as its launch hands it.
    const PASS: &str = "rg-pass-of-w1";
    const MEMBER_MCP: &[&str] = &[MEMBER_MCP_CAPABILITY];

    /// What a made-up host answers a request with.
    #[derive(Debug, Clone, Copy)]
    enum Answer {
        Bound(u64),
        Ok,
        /// The board's reply.
        Board,
        /// The board's reply, with this many messages said to wait beside it.
        Waits(u32),
        Spec,
        /// The board's reply to a desktop action that was not done.
        DesktopNotDone,
        /// An error with this code, and the secret for its words.
        Err(&'static str),
        /// An answer of another kind.
        Pong,
        /// The connection closed, unanswered.
        Drop,
        /// No answer, ever; the connection stays.
        Hang,
    }

    /// How a made-up host serves one connection.
    #[derive(Debug, Clone, Copy)]
    struct Conn {
        advertises: &'static [&'static str],
        bind: Answer,
        ready: Answer,
        board: Answer,
    }

    /// A host that binds as `link`, readies, and answers every call.
    const fn healthy(link: u64) -> Conn {
        Conn { advertises: MEMBER_MCP, bind: Answer::Bound(link), ready: Answer::Ok, board: Answer::Board }
    }

    /// A host that says yes to everything, whatever it is asked: what a member's server makes of
    /// it is its own to decide.
    const YES_TO_ALL: Conn = healthy(9);

    /// A made-up host on a socket in a folder of its own under the project's `target/`: it serves
    /// each connection as it comes, side by side with those still open, the n-th as `conns[n]`
    /// says (any past them: closed, unanswered), and keeps every request, in the order heard, with
    /// its connection's number, until it is ended.
    struct FakeHost {
        folder: tempfile::TempDir,
        socket: PathBuf,
        serving: Option<JoinHandle<Vec<(usize, HostRequest)>>>,
    }

    /// A folder of a test's own, under the workspace's `target/test-scratch/`, paired with its
    /// short relative path so Unix sockets stay well under `SUN_LEN` even inside deep worktrees.
    fn scratch() -> (tempfile::TempDir, PathBuf) {
        let root = Path::new("../../target/test-scratch");
        std::fs::create_dir_all(root).unwrap();
        let dir = tempfile::tempdir_in(root).unwrap();
        let rel = root.join(dir.path().file_name().unwrap());
        (dir, rel)
    }

    fn answer(answer: Answer) -> Option<HostResponse> {
        Some(match answer {
            Answer::Bound(link) => HostResponse::MemberMcpBound { link },
            Answer::Ok => HostResponse::Ok,
            Answer::Board => HostResponse::Board { reply: Box::new(BoardReply::Heard), waiting: 0 },
            Answer::Waits(waiting) => HostResponse::Board { reply: Box::new(BoardReply::Heard), waiting },
            Answer::Spec => {
                let mut spec = crate::specs_cmd::tests::full_view();
                spec.body_md = format!("## Plan\nRead this\n## Appendix\n{}", "rest".repeat(1600));
                HostResponse::Board { reply: Box::new(BoardReply::NativeSpec { spec }), waiting: 0 }
            }
            Answer::DesktopNotDone => HostResponse::Board {
                reply: Box::new(BoardReply::DesktopRun {
                    result: cf_proto::DesktopReply {
                        ok: false,
                        target_label: "Desktop · Studio".to_owned(),
                        disposition: cf_proto::DesktopActionDisposition::NotDelivered,
                        apps: Vec::new(),
                        windows: Vec::new(),
                        root: None,
                        matches: None,
                        frame: None,
                        image: None,
                        truncated: false,
                        incomplete_reason: None,
                        message: "another member holds the desktop".to_owned(),
                        error_code: Some(cf_proto::DesktopErrorCode::Busy),
                    },
                }),
                waiting: 0,
            },
            Answer::Err(code) => HostResponse::Error { code: code.to_owned(), message: SECRET.to_owned() },
            Answer::Pong => HostResponse::Pong,
            Answer::Drop | Answer::Hang => return None,
        })
    }

    impl FakeHost {
        fn new(conns: Vec<Conn>) -> Self {
            let (folder, rel) = scratch();
            let socket = rel.join("host.sock");
            let listener = UnixListener::bind(&socket).unwrap();
            let serving = std::thread::spawn(move || {
                let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
                let mut served = Vec::new();
                for n in 0.. {
                    let Ok((stream, _)) = listener.accept() else { break };
                    // Every client speaks first: its first line tells the end from a connection.
                    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                    let Some(Ok(first)) = lines.next() else { continue };
                    if first == "END" {
                        break;
                    }
                    let (heard, conn) = (std::sync::Arc::clone(&heard), conns.get(n).copied());
                    served.push(std::thread::spawn(move || serve(n, conn, stream, first, lines, &heard)));
                }
                for connection in served {
                    connection.join().unwrap();
                }
                let all = std::mem::take(&mut *heard.lock().unwrap());
                all
            });
            Self { folder, socket, serving: Some(serving) }
        }

        /// Ends it, and gives every request it heard, with its connection's number. Each
        /// connection is served to its end first, so a client gone is all heard.
        fn heard(mut self) -> Vec<(usize, HostRequest)> {
            let mut end = UnixStream::connect(&self.socket).unwrap();
            end.write_all(b"END\n").unwrap();
            drop(end);
            self.serving.take().unwrap().join().unwrap()
        }
    }

    /// Serves connection `n` as `conn` says, from its `first` line on.
    fn serve(
        n: usize,
        conn: Option<Conn>,
        stream: UnixStream,
        first: String,
        rest: std::io::Lines<BufReader<UnixStream>>,
        heard: &std::sync::Mutex<Vec<(usize, HostRequest)>>,
    ) {
        let mut write = stream;
        for line in std::iter::once(Ok(first)).chain(rest) {
            let Ok(line) = line else { break };
            let Ok(cf_host::server::WireFrame::Request { id, req }) = serde_json::from_str(&line) else {
                break;
            };
            heard.lock().unwrap().push((n, req.clone()));
            let Some(conn) = conn else { break };
            let res = match req {
                HostRequest::Hello { .. } => serde_json::from_value(json!({
                    "kind": "hello",
                    "protocol_version": cf_proto::PROTOCOL_VERSION,
                    "min_protocol": cf_proto::PROTOCOL_VERSION,
                    "max_protocol": cf_proto::PROTOCOL_VERSION,
                    "host_id": "h1",
                    "boot_id": "b1",
                    "host_version": "4.0.0",
                    "host_pid": 1,
                    "capabilities": conn.advertises,
                }))
                .ok(),
                HostRequest::MemberMcpBind { .. } => answer(conn.bind),
                HostRequest::MemberMcpReady => answer(conn.ready),
                HostRequest::Board { .. } => answer(conn.board),
                _ => answer(Answer::Err("invalid-frame")),
            };
            let gone = |answer: Answer| matches!(answer, Answer::Drop);
            let Some(res) = res else {
                let dropped = match req {
                    HostRequest::MemberMcpBind { .. } => gone(conn.bind),
                    HostRequest::MemberMcpReady => gone(conn.ready),
                    HostRequest::Board { .. } => gone(conn.board),
                    _ => true,
                };
                if dropped {
                    break;
                }
                continue;
            };
            let frame = serde_json::to_string(&cf_host::server::WireFrame::Response { id, res }).unwrap();
            if write.write_all(format!("{frame}\n").as_bytes()).is_err() {
                break;
            }
        }
    }

    fn initialize(id: i64) -> Value {
        json!({"jsonrpc":"2.0","id":id,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}})
    }

    fn initialized() -> Value {
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    }

    fn list(id: i64) -> Value {
        json!({"jsonrpc":"2.0","id":id,"method":"tools/list"})
    }

    fn tool(id: i64, name: &str, arguments: Value) -> Value {
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}})
    }

    fn inbox(id: i64) -> Value {
        tool(id, "inbox_read", json!({}))
    }

    /// A launch's environment: on `host`, as `w1`, a worker, with a home of its own holding no
    /// host; then each of `changes`, which sets a variable, or with `None` leaves it out.
    fn launch(host: &FakeHost, changes: &[(&str, Option<OsString>)]) -> Env {
        let mut pairs: Vec<(OsString, OsString)> = vec![
            ("CF4_SOCKET".into(), host.socket.clone().into_os_string()),
            ("CF4_MEMBER".into(), PASS.into()),
            ("CF4_ROLE".into(), "worker".into()),
            ("HOME".into(), host.folder.path().join("home").into_os_string()),
            ("CONSENSFLOW4_HOME".into(), host.folder.path().join("cf").into_os_string()),
        ];
        for (name, value) in changes {
            pairs.retain(|(given, _)| given != name);
            if let Some(value) = value {
                pairs.push(((*name).into(), value.clone()));
            }
        }
        Env::from_pairs(pairs)
    }

    /// `cf4 mcp member` run on `input` in `env`: its exit code, its answers by id, and its stderr.
    fn member_mcp(env: &Env, input: &[Value]) -> (u8, Vec<Value>, String) {
        let input: String = input.iter().map(|line| format!("{line}\n")).collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let args = ["mcp".to_owned(), "member".to_owned()];
        let code = crate::run(&args, env, Path::new("/"), &mut input.as_bytes(), &mut out, &mut err);
        let out = String::from_utf8(out).unwrap();
        for secret in SECRETS.iter().chain([&PASS]) {
            assert!(!out.contains(secret), "{secret} shown: {out}");
        }
        let answers = out.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        (code, answers, String::from_utf8(err).unwrap())
    }

    fn by_id(answers: &[Value], id: i64) -> &Value {
        answers.iter().find(|answer| answer["id"] == id).unwrap_or_else(|| panic!("no answer {id}: {answers:?}"))
    }

    /// A tool call's error: its code and words; none for no hostCode, and refused if it went.
    fn failed(answers: &[Value], id: i64) -> (String, String) {
        let result = &by_id(answers, id)["result"];
        assert_eq!(result["isError"], true, "{result}");
        assert!(result["_meta"].get("hostCode").is_none(), "{result}");
        let code = result["_meta"]["errorCode"].as_str().unwrap().to_owned();
        let text = result["content"][0]["text"].as_str().unwrap().to_owned();
        assert!(text.starts_with(&format!("[{code}] ")), "{text}");
        (code, text)
    }

    fn went(answers: &[Value], id: i64) {
        assert_eq!(by_id(answers, id)["result"]["isError"], false, "{answers:?}");
    }

    fn bind(member: Option<&str>, role: Option<MemberRole>, prior: Option<u64>) -> HostRequest {
        HostRequest::MemberMcpBind { member: member.map(str::to_owned), role, prior }
    }

    /// The requests of `heard`, without the hellos that open each connection, which are counted.
    fn after_hello(heard: &[(usize, HostRequest)]) -> (usize, Vec<(usize, HostRequest)>) {
        let hellos = heard.iter().filter(|(_, req)| matches!(req, HostRequest::Hello { .. })).count();
        (hellos, heard.iter().filter(|(_, req)| !matches!(req, HostRequest::Hello { .. })).cloned().collect())
    }

    fn no_board_frame(heard: &[(usize, HostRequest)]) {
        assert!(!heard.iter().any(|(_, req)| matches!(req, HostRequest::Board { .. })), "{heard:?}");
    }

    /// `BC-04` (BC-A06): a launch whose pass, role or socket cannot be used serves, and every
    /// tool call is answered `MEMBER_CONTEXT_MISSING`, naming what is missing and nothing of its
    /// value. Even a host that says yes to everything is asked one bind alone, with what is
    /// missing left out: never Ready, never a board call, never one with no member. With no
    /// socket, no other host is reached: not the home's, nor a machine's.
    #[test]
    fn member_mode_fails_closed() {
        let not_unicode = || Some(OsString::from_vec(vec![b'w', 0xff, b'1']));
        let lines = [
            inbox(1),
            initialize(2),
            initialized(),
            list(3),
            inbox(4),
            tool(5, "task_finish", json!({"result":"done"})),
            json!({"jsonrpc":"2.0","id":6,"method":"ping"}),
        ];
        let worker = Some(MemberRole::Worker);
        for (what, changes, member, role, says) in [
            ("no pass", vec![("CF4_MEMBER", None)], None, worker, "CF4_MEMBER is not set"),
            ("an empty pass", vec![("CF4_MEMBER", Some("".into()))], None, worker, "CF4_MEMBER is empty"),
            ("a blank pass", vec![("CF4_MEMBER", Some(" \t ".into()))], None, worker, "CF4_MEMBER is blank"),
            ("a pass not Unicode", vec![("CF4_MEMBER", not_unicode())], None, worker, "CF4_MEMBER is not Unicode"),
            ("no role", vec![("CF4_ROLE", None)], Some(PASS), None, "CF4_ROLE is not set"),
            ("an empty role", vec![("CF4_ROLE", Some("".into()))], Some(PASS), None, "CF4_ROLE is empty"),
            ("no such role", vec![("CF4_ROLE", Some("person".into()))], Some(PASS), None, "CF4_ROLE names no"),
            ("a role not Unicode", vec![("CF4_ROLE", not_unicode())], Some(PASS), None, "CF4_ROLE is not Unicode"),
            (
                "neither",
                vec![("CF4_MEMBER", Some("".into())), ("CF4_ROLE", Some("Worker".into()))],
                None,
                None,
                "CF4_MEMBER is empty, CF4_ROLE names no team role",
            ),
        ] {
            let host = FakeHost::new(vec![YES_TO_ALL]);
            let (code, answers, err) = member_mcp(&launch(&host, &changes), &lines);
            assert_eq!((code, err.as_str()), (0, ""), "{what}");
            assert_eq!(answers.len(), 6, "{what}: one answer each, the notification none: {answers:?}");
            for id in [1, 4, 5] {
                let (code, text) = failed(&answers, id);
                assert_eq!(code, CatalogError::MEMBER_CONTEXT_MISSING, "{what}: {text}");
                assert!(text.contains(says) && text.contains("this call was not sent"), "{what}: {text}");
            }
            assert_eq!(by_id(&answers, 6)["result"], json!({}));
            // With no role, no role's tools, none standing in: `inbox_read` alone, as every role
            // has it. With its role, that role's.
            let listed = &by_id(&answers, 3)["result"]["tools"];
            let offered = role.map_or_else(|| json!([catalog::inbox_read_tool()]), catalog::tools_for);
            assert_eq!(listed, &offered, "{what}");
            // One bind, with what is missing left out; nothing after it.
            let heard = host.heard();
            assert_eq!(after_hello(&heard), (1, vec![(0, bind(member, role, None))]), "{what}");
        }

        // A host that does not take member connections is asked nothing.
        let host = FakeHost::new(vec![Conn { advertises: &[], ..YES_TO_ALL }]);
        let (_, answers, _) = member_mcp(&launch(&host, &[("CF4_MEMBER", None)]), &lines);
        assert_eq!(failed(&answers, 4).0, CatalogError::MEMBER_CONTEXT_MISSING);
        assert_eq!(after_hello(&host.heard()), (1, vec![]));

        // No socket: no host at all, though the home names a live one, the person's default,
        // and a remote machine is named.
        for socket in [None, Some(OsString::new())] {
            let home = FakeHost::new(vec![YES_TO_ALL]);
            let mut changes = vec![("CF4_SOCKET", socket.clone()), ("CF4_MACHINE", Some("far".into()))];
            changes.push(("CONSENSFLOW4_HOME", Some(home.folder.path().as_os_str().to_owned())));
            let (code, answers, err) = member_mcp(&launch(&home, &changes), &lines);
            assert_eq!((code, err.as_str()), (0, ""));
            let (code, text) = failed(&answers, 4);
            assert_eq!(code, CatalogError::MEMBER_CONTEXT_MISSING);
            let says = if socket.is_some() { "CF4_SOCKET is empty" } else { "CF4_SOCKET is not set" };
            assert!(text.contains(says), "{text}");
            assert_eq!(home.heard(), vec![], "the home's host is never reached");
        }
    }

    /// `BC-04`: a client that learns what to call from the list, as a harness does, reaches why a
    /// launch with no usable role is not served. It is offered `inbox_read` alone, as every role
    /// has it; the tool it is offered, and any it is not, is refused `MEMBER_CONTEXT_MISSING`
    /// naming what is missing, with nothing of the pass. The host is asked one bind alone, with
    /// the role left out; a launch with nothing at all reaches no host, not the home's.
    #[test]
    fn a_client_that_lists_before_it_calls_is_told_why_with_no_role() {
        let not_unicode = || Some(OsString::from_vec(vec![b'w', 0xff, b'1']));
        let nothing = [("CF4_SOCKET", None), ("CF4_MEMBER", None), ("CF4_ROLE", None)];
        for (what, changes, says) in [
            ("no role", vec![("CF4_ROLE", None)], "CF4_ROLE is not set"),
            ("an empty role", vec![("CF4_ROLE", Some("".into()))], "CF4_ROLE is empty"),
            ("a blank role", vec![("CF4_ROLE", Some(" \t ".into()))], "CF4_ROLE names no team role"),
            ("a role not Unicode", vec![("CF4_ROLE", not_unicode())], "CF4_ROLE is not Unicode"),
            ("no such role", vec![("CF4_ROLE", Some("person".into()))], "CF4_ROLE names no team role"),
            ("no launch at all", nothing.to_vec(), "CF4_SOCKET is not set, CF4_MEMBER is not set, CF4_ROLE is not set"),
        ] {
            let host = FakeHost::new(vec![YES_TO_ALL]);
            let launched_with_nothing = changes.len() == nothing.len();
            let mut changes = changes;
            if launched_with_nothing {
                // The person's own default host, which this server never falls back to.
                changes.push(("CONSENSFLOW4_HOME", Some(host.folder.path().as_os_str().to_owned())));
            }
            let env = launch(&host, &changes);

            // The server on pipes, as a harness starts it: asked, then read, then asked again.
            let (input, mut asks) = std::io::pipe().unwrap();
            let (said, out) = std::io::pipe().unwrap();
            let serving = std::thread::spawn(move || {
                let (mut out, mut err) = (out, Vec::new());
                let args = ["mcp".to_owned(), "member".to_owned()];
                let code = crate::run(&args, &env, Path::new("/"), &mut BufReader::new(input), &mut out, &mut err);
                (code, String::from_utf8(err).unwrap())
            });
            let mut said = BufReader::new(said);
            let mut read = || {
                let mut line = String::new();
                said.read_line(&mut line).unwrap();
                assert!(!line.contains(PASS), "{what}: the pass is shown: {line}");
                serde_json::from_str::<Value>(&line).unwrap()
            };
            for line in [initialize(1), initialized(), list(2)] {
                writeln!(asks, "{line}").unwrap();
            }
            assert_eq!(read()["id"], 1);
            let listed = read();
            assert_eq!(listed["id"], 2);
            let tools = listed["result"]["tools"].as_array().unwrap().clone();
            assert_eq!(tools, [catalog::inbox_read_tool()], "{what}");

            // Each tool it was offered, by the name it was given, then one it was not.
            let mut names: Vec<String> = tools.iter().map(|tool| tool["name"].as_str().unwrap().to_owned()).collect();
            names.push("ask".to_owned());
            for (n, name) in names.iter().enumerate() {
                writeln!(asks, "{}", tool(10 + n as i64, name, json!({"question": "why?"}))).unwrap();
                let answer = read();
                assert_eq!(answer["id"], 10 + n as i64);
                let (code, text) = failed(&[answer], 10 + n as i64);
                assert_eq!(code, CatalogError::MEMBER_CONTEXT_MISSING, "{what}: {name}: {text}");
                assert!(text.contains(says) && text.contains("this call was not sent"), "{what}: {name}: {text}");
                for secret in SECRETS {
                    assert!(!text.contains(secret), "{what}: {secret} shown: {text}");
                }
            }
            drop(asks);
            let (code, err) = serving.join().unwrap();
            assert_eq!((code, err.as_str()), (0, ""), "{what}");

            // One bind with the role left out, or with no socket no host at all; never Ready,
            // never a call.
            let heard = host.heard();
            if launched_with_nothing {
                assert_eq!(heard, vec![], "{what}: the home's host is never reached");
            } else {
                assert_eq!(after_hello(&heard), (1, vec![(0, bind(Some(PASS), None, None))]), "{what}");
            }
        }
    }

    #[test]
    fn member_mcp_sends_only_plain_tasks_to_a_host_without_task_spec_links() {
        let host = FakeHost::new(vec![Conn {
            advertises: &[MEMBER_MCP_CAPABILITY, cf_proto::NATIVE_SPECS_CAPABILITY],
            ..YES_TO_ALL
        }]);
        let env = launch(&host, &[("CF4_ROLE", Some("chief".into()))]);
        let (code, answers, err) = member_mcp(
            &env,
            &[
                initialize(1),
                initialized(),
                tool(2, "task_new", json!({"title":"Linked","brief":"Build","specs":["release"]})),
                tool(3, "task_new", json!({"title":"Plain","brief":"Build","specs":[]})),
            ],
        );
        assert_eq!((code, err.as_str()), (0, ""));
        assert_eq!(failed(&answers, 2).0, CatalogError::HOST_UNSUPPORTED);
        went(&answers, 3);
        let calls: Vec<_> = host
            .heard()
            .into_iter()
            .filter_map(|(_, req)| match req {
                HostRequest::Board { call, .. } => Some(call),
                _ => None,
            })
            .collect();
        assert!(matches!(&calls[..], [BoardCall::TaskNew { title, specs: None, .. }] if title == "Plain"), "{calls:?}");
    }

    #[test]
    fn member_spec_get_keeps_each_view_local_to_its_call() {
        let host = FakeHost::new(vec![Conn {
            advertises: &[MEMBER_MCP_CAPABILITY, cf_proto::NATIVE_SPECS_CAPABILITY],
            board: Answer::Spec,
            ..YES_TO_ALL
        }]);
        let (code, answers, err) = member_mcp(
            &launch(&host, &[]),
            &[
                initialize(1),
                initialized(),
                tool(2, "spec_get", json!({"slug":"native-specs","section":"plan","full":false})),
                tool(3, "spec_get", json!({"slug":"native-specs","full":true})),
                tool(4, "spec_get", json!({"slug":"native-specs"})),
            ],
        );
        assert_eq!((code, err.as_str()), (0, ""));
        let text = |id| by_id(&answers, id)["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text(2).ends_with("## Plan\nRead this\n"), "{}", text(2));
        assert!(text(3).contains("## Appendix\nrestrest"));
        assert!(text(4).contains("`full: true`") && !text(4).contains("Read this"));
        let heard = host.heard();
        let calls: Vec<_> = heard
            .iter()
            .filter_map(|(_, req)| match req {
                HostRequest::Board { call, .. } => Some(call.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(calls, vec![BoardCall::NativeSpecGet { slug: "native-specs".into() }; 3]);
    }

    /// `BC-04`: a member line is bound when the client's `initialize` is answered and Ready on
    /// `notifications/initialized`, on that one connection, before any call goes; a call before
    /// either is answered `LINK_NOT_READY` and is not sent. Calls then go with the pass and no
    /// project. Neither step changes anything else: no `Started`, no session.
    #[test]
    fn a_member_line_binds_and_readies_before_any_call_goes() {
        let host = FakeHost::new(vec![healthy(7)]);
        // A machine named for the person changes nothing here.
        let env = launch(&host, &[("CF4_MACHINE", Some("far".into())), ("CF4_ROLE", Some("chief".into()))]);
        let (code, answers, err) = member_mcp(
            &env,
            &[
                inbox(1),
                initialize(2),
                inbox(3),
                initialized(),
                list(4),
                inbox(5),
                tool(6, "task_show", json!({"task_id":"T-1"})),
            ],
        );
        assert_eq!((code, err.as_str()), (0, ""));
        for id in [1, 3] {
            let (code, text) = failed(&answers, id);
            assert_eq!(code, CatalogError::LINK_NOT_READY, "{text}");
            assert!(text.contains("not ready yet") && text.contains("not sent"), "{text}");
        }
        went(&answers, 5);
        went(&answers, 6);
        let heard = host.heard();
        let (hellos, asked) = after_hello(&heard);
        assert_eq!(hellos, 1);
        let chief = Some(MemberRole::Chief);
        assert_eq!(&asked[..2], &[(0, bind(Some(PASS), chief, None)), (0, HostRequest::MemberMcpReady)]);
        let calls: Vec<_> = asked[2..]
            .iter()
            .map(|(conn, req)| match req {
                HostRequest::Board { member, project, call, session, op_id } => {
                    assert_eq!((member.as_deref(), project, session), (Some(PASS), &None, &None), "{req:?}");
                    (*conn, call.clone(), op_id.is_some())
                }
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            calls,
            vec![(0, BoardCall::Inbox, true), (0, BoardCall::TaskShow { task_id: Some("T-1".into()) }, false)]
        );
    }

    /// A terminal launched as `advisor` before that role became part of the Architect / Advisor
    /// keeps its exact word: it binds as `advisor` for the host to check, never as a worker nor
    /// as a launch that names no role, and is offered the Architect / Advisor's tools.
    #[test]
    fn a_launch_as_advisor_binds_its_own_word_and_never_becomes_a_worker() {
        let host = FakeHost::new(vec![healthy(7)]);
        let env = launch(&host, &[("CF4_ROLE", Some("advisor".into()))]);
        let (code, answers, err) = member_mcp(&env, &[initialize(1), initialized(), list(2), inbox(3)]);
        assert_eq!((code, err.as_str()), (0, ""));
        went(&answers, 3);
        let offered: Vec<&str> = by_id(&answers, 2)["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert_eq!(offered, catalog::tool_names_for(MemberRole::Architect));
        let (_, asked) = after_hello(&host.heard());
        assert_eq!(asked[0], (0, bind(Some(PASS), Some(MemberRole::Advisor), None)));
    }

    /// `BC-04`: Ready on the first `tools/list` answered, when the client says no
    /// `notifications/initialized`; and nothing at all on a bare start, a ping, a line that is
    /// no request, or a message out of order.
    #[test]
    fn the_first_list_readies_and_nothing_else_binds() {
        let host = FakeHost::new(vec![healthy(3)]);
        let (_, answers, _) = member_mcp(&launch(&host, &[]), &[initialize(1), list(2), inbox(3), initialized()]);
        went(&answers, 3);
        let (_, asked) = after_hello(&host.heard());
        let order: Vec<&str> = asked
            .iter()
            .map(|(_, req)| match req {
                HostRequest::MemberMcpBind { .. } => "bind",
                HostRequest::MemberMcpReady => "ready",
                HostRequest::Board { .. } => "board",
                _ => "other",
            })
            .collect();
        assert_eq!(order, ["bind", "ready", "board"], "the later notification readies nothing again");

        let host = FakeHost::new(vec![YES_TO_ALL]);
        let (code, answers, err) = member_mcp(
            &launch(&host, &[]),
            &[
                initialized(),
                list(1),
                json!({"jsonrpc":"2.0","id":2,"method":"ping"}),
                json!({"jsonrpc":"2.0","id":3,"method":"initialize","params":{}}),
                json!({"jsonrpc":"2.0","method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
                json!({"id":4,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
                json!({"jsonrpc":"2.0","id":{"x":1},"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
                json!([initialize(5)]),
                inbox(6),
            ],
        );
        assert_eq!((code, err.as_str()), (0, ""));
        assert_eq!(failed(&answers, 6).0, CatalogError::LINK_NOT_READY);
        assert_eq!(host.heard(), vec![], "no connection at all");

        // An `initialize` whose version is blank binds nothing.
        let host = FakeHost::new(vec![YES_TO_ALL]);
        let (_, answers, _) = member_mcp(
            &launch(&host, &[]),
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":""}}),
                json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"  "}}),
                initialized(),
                inbox(3),
            ],
        );
        assert_eq!(failed(&answers, 3).0, CatalogError::LINK_NOT_READY);
        assert_eq!(host.heard(), vec![], "no connection at all");

        // After a good `initialize`, a notification or a list whose params are not an object
        // readies nothing, and no call goes, until one that is good: then Ready, then the call.
        let bad = |method: &str, id: Option<i64>, params: Value| {
            let mut line = json!({"jsonrpc":"2.0","method":method,"params":params});
            if let Some(id) = id {
                line["id"] = json!(id);
            }
            line
        };
        for good in [initialized(), list(9)] {
            let host = FakeHost::new(vec![healthy(4)]);
            let (_, answers, _) = member_mcp(
                &launch(&host, &[]),
                &[
                    initialize(1),
                    bad("notifications/initialized", None, json!(false)),
                    bad("notifications/initialized", None, json!([])),
                    bad("tools/list", Some(2), json!(false)),
                    bad("tools/list", Some(3), json!(null)),
                    bad("tools/list", Some(4), json!({"cursor": 1})),
                    inbox(5),
                    good.clone(),
                    inbox(6),
                ],
            );
            for id in [2, 3, 4] {
                assert_eq!(by_id(&answers, id)["result"]["tools"], catalog::tools_for(MemberRole::Worker));
            }
            assert_eq!(failed(&answers, 5).0, CatalogError::LINK_NOT_READY, "{good}");
            went(&answers, 6);
            let (_, asked) = after_hello(&host.heard());
            assert_eq!(asked.len(), 3, "{good}: {asked:?}");
            assert_eq!(asked[0], (0, bind(Some(PASS), Some(MemberRole::Worker), None)));
            assert_eq!(asked[1], (0, HostRequest::MemberMcpReady), "{good}");
            assert!(matches!(asked[2], (0, HostRequest::Board { call: BoardCall::Inbox, .. })), "{good}");
        }
    }

    /// A writer that takes `takes` lines and fails at the one after: at its write, or, with
    /// `at_flush`, once it is written, at its flush.
    struct Fails {
        takes: usize,
        at_flush: bool,
        written: usize,
    }

    impl Write for Fails {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.written == self.takes && !self.at_flush {
                return Err(std::io::Error::other("closed"));
            }
            if bytes.ends_with(b"\n") {
                self.written += 1;
            }
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            if self.at_flush && self.written > self.takes {
                return Err(std::io::Error::other("closed"));
            }
            Ok(())
        }
    }

    /// `BC-04`: an answer that could not be written, or written but not flushed, proves
    /// nothing: no bind when `initialize`'s fails, no Ready when the list's fails; the server
    /// ends, as with stdin's end.
    #[test]
    fn an_answer_not_written_binds_and_readies_nothing() {
        for at_flush in [false, true] {
            an_answer_not_out_binds_and_readies_nothing(at_flush);
        }
    }

    fn an_answer_not_out_binds_and_readies_nothing(at_flush: bool) {
        let run = |takes: usize, lines: &[Value]| {
            let host = FakeHost::new(vec![YES_TO_ALL]);
            let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
            let args = ["mcp".to_owned(), "member".to_owned()];
            let mut err = Vec::new();
            let code = crate::run(
                &args,
                &launch(&host, &[]),
                Path::new("/"),
                &mut input.as_bytes(),
                &mut Fails { takes, at_flush, written: 0 },
                &mut err,
            );
            assert_eq!((code, err.as_slice()), (0, &b""[..]));
            host.heard()
        };
        assert_eq!(run(0, &[initialize(1), initialized(), inbox(2)]), vec![], "at flush: {at_flush}");
        let (hellos, asked) = after_hello(&run(1, &[initialize(1), list(2), initialized(), inbox(3)]));
        let bound = vec![(0, bind(Some(PASS), Some(MemberRole::Worker), None))];
        assert_eq!((hellos, asked), (1, bound), "at flush: {at_flush}");
    }

    /// The handshake's own words for a step the board failed under, or a remote host's line
    /// closed under: of the connection alone.
    const BOARD_FAILED_IT: &str = "the board failed while it took the connection.";
    const LINE_CLOSED_ON_IT: &str = "the remote host's line closed before it answered the connection.";

    /// What a call is told of a first handshake's step answered `answer`: its fixed words, the
    /// handshake's own for a failure of the board or of a remote line, the catalog's for any
    /// other it says in fixed words; for a board's refusal or an unknown code, that it is no
    /// answer. Never that whether anything was done is not known: no call was sent.
    fn said_of_a_handshake(answer: Answer, text: &str) {
        assert!(!text.contains("not known") && !text.contains("Whether"), "{answer:?}: no call was sent: {text}");
        let Answer::Err(wire) = answer else { return };
        let says = match wire {
            "store-failed" | "board-failed" => Some(BOARD_FAILED_IT),
            "proxy-disconnected" => Some(LINE_CLOSED_ON_IT),
            _ => catalog::host_reason(wire).and_then(|reason| reason.says),
        };
        match says {
            Some(says) => assert!(text.ends_with(&format!("this call was not sent: {says}")), "{wire}: {text}"),
            None => assert!(text.contains("an answer cf4 does not take for one"), "{wire}: {text}"),
        }
    }

    /// `BC-04`: a step of the handshake the host refuses, answers amiss, or never answers binds
    /// nothing and sends no call; every call is answered with its code, in fixed words, with no
    /// host code and nothing the host said. A board refusal's code, or one cf4 does not know, is
    /// no refusal of a connection: `HOST_PROTOCOL`. A host without `member-mcp` is asked nothing.
    #[test]
    fn a_handshake_refused_or_answered_amiss_binds_nothing_and_says_why() {
        let lines = [initialize(1), initialized(), inbox(2), tool(3, "task_show", json!({}))];
        let bind_answers = [
            (Answer::Err("member-context-missing"), "MEMBER_CONTEXT_MISSING"),
            (Answer::Err("grant-invalid"), "GRANT_INVALID"),
            (Answer::Err("scope-mismatch"), "SCOPE_MISMATCH"),
            (Answer::Err("pane-gone"), "PANE_GONE"),
            (Answer::Err("peer-unverified"), "PEER_UNVERIFIED"),
            (Answer::Err("connection-replaced"), "CONNECTION_REPLACED"),
            (Answer::Err("link-not-ready"), "LINK_NOT_READY"),
            // A host of before BC-05 that is asked anyway.
            (Answer::Err("invalid-frame"), "HOST_PROTOCOL"),
            (Answer::Err("refused"), "HOST_PROTOCOL"),
            (Answer::Err("not-allowed"), "HOST_PROTOCOL"),
            (Answer::Err("teapot"), "HOST_PROTOCOL"),
            (Answer::Ok, "HOST_PROTOCOL"),
            (Answer::Pong, "HOST_PROTOCOL"),
            (Answer::Drop, "HOST_CLOSED"),
        ];
        // Every code the host may give, as cf4 knows it: one said in fixed words (a route's, the
        // store's or the host's own) keeps its code and those words; a board's refusal, whose
        // words would be the host's, is no answer to a bind.
        let mut bind_answers = bind_answers.to_vec();
        for reason in catalog::HOST_REASONS {
            let served = if reason.says.is_some() { reason.code } else { CatalogError::HOST_PROTOCOL };
            bind_answers.push((Answer::Err(reason.wire), served));
        }
        for (bind_answer, served) in bind_answers {
            let host = FakeHost::new(vec![Conn { bind: bind_answer, ..YES_TO_ALL }]);
            let (code, answers, err) = member_mcp(&launch(&host, &[]), &lines);
            assert_eq!((code, err.as_str()), (0, ""));
            for id in [2, 3] {
                let (code, text) = failed(&answers, id);
                assert_eq!(code, served, "{bind_answer:?}: {text}");
                assert!(text.contains("board connection was not made, so this call was not sent"), "{text}");
                said_of_a_handshake(bind_answer, &text);
            }
            let heard = host.heard();
            assert_eq!(after_hello(&heard), (1, vec![(0, bind(Some(PASS), Some(MemberRole::Worker), None))]));
        }
        let mut ready_answers = vec![
            (Answer::Err("teapot"), "HOST_PROTOCOL"),
            (Answer::Bound(4), "HOST_PROTOCOL"),
            (Answer::Board, "HOST_PROTOCOL"),
            (Answer::Drop, "HOST_CLOSED"),
        ];
        for reason in catalog::HOST_REASONS {
            let served = if reason.says.is_some() { reason.code } else { CatalogError::HOST_PROTOCOL };
            ready_answers.push((Answer::Err(reason.wire), served));
        }
        for (ready_answer, served) in ready_answers {
            let host = FakeHost::new(vec![Conn { ready: ready_answer, ..YES_TO_ALL }]);
            let (_, answers, _) = member_mcp(&launch(&host, &[]), &lines);
            let (code, text) = failed(&answers, 2);
            assert_eq!(code, served, "{ready_answer:?}");
            assert!(text.contains("board connection was not made, so this call was not sent"), "{text}");
            said_of_a_handshake(ready_answer, &text);
            let (_, asked) = after_hello(&host.heard());
            assert_eq!(asked.len(), 2, "{ready_answer:?}: bind and Ready alone: {asked:?}");
            assert_eq!(asked[1], (0, HostRequest::MemberMcpReady));
        }

        // A board call that fails so, once the connection is made, is said in the catalog's own
        // words: whether it was done is not known.
        for wire in ["store-failed", "board-failed", "proxy-disconnected"] {
            let host = FakeHost::new(vec![Conn { board: Answer::Err(wire), ..YES_TO_ALL }]);
            let (_, answers, _) = member_mcp(&launch(&host, &[]), &lines);
            let (code, text) = failed(&answers, 2);
            let reason = catalog::host_reason(wire).unwrap();
            assert_eq!(code, reason.code, "{wire}");
            assert_eq!(text, format!("[{code}] {}", reason.says.unwrap()), "{wire}");
            assert!(text.contains("Whether this attempt was done is not known"), "{text}");
            let (_, asked) = after_hello(&host.heard());
            assert!(matches!(asked[2], (0, HostRequest::Board { .. })), "{asked:?}");
        }

        // No `member-mcp`, as every host before BC-05: nothing asked.
        let host = FakeHost::new(vec![Conn { advertises: &["message-revise"], ..YES_TO_ALL }]);
        let (_, answers, _) = member_mcp(&launch(&host, &[]), &lines);
        let (code, text) = failed(&answers, 2);
        assert_eq!(code, CatalogError::HOST_UNSUPPORTED);
        assert!(text.contains("does not advertise member-mcp"), "{text}");
        assert_eq!(after_hello(&host.heard()), (1, vec![]));

        // No host on the socket.
        let (_gone, gone_rel) = scratch();
        let socket = Some(gone_rel.join("none.sock").into_os_string());
        let host = FakeHost::new(vec![]);
        let (_, answers, _) = member_mcp(&launch(&host, &[("CF4_SOCKET", socket)]), &lines);
        assert_eq!(failed(&answers, 2).0, CatalogError::HOST_UNAVAILABLE);
        assert_eq!(host.heard(), vec![]);

        // A host that never answers: within the bound, then for good.
        let short = Bounds { connect: Duration::from_secs(5), handshake: Duration::from_millis(200) };
        for conn in [Conn { bind: Answer::Hang, ..YES_TO_ALL }, Conn { ready: Answer::Hang, ..YES_TO_ALL }] {
            let host = FakeHost::new(vec![conn]);
            let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
            let mut out = Vec::new();
            assert_eq!(serve_within(&launch(&host, &[]), &mut input.as_bytes(), &mut out, short), 0);
            let answers: Vec<Value> =
                String::from_utf8(out).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
            assert_eq!(failed(&answers, 2).0, CatalogError::HOST_TIMEOUT, "{conn:?}");
            no_board_frame(&host.heard());
        }
    }

    /// `BC-04`: a member line whose connection closes under a call is made anew once, as every
    /// line is: the host greets it with `member-mcp`, it is bound with `prior` (the link it was
    /// Ready as) and Ready, and only then does the call go again, as it was, its `op_id` with it.
    /// Later calls go on the new connection, and a later one made anew binds with the newer link.
    #[test]
    fn a_member_line_made_anew_is_bound_with_its_prior_and_ready_before_the_call_goes_again() {
        let dropping = |link| Conn { board: Answer::Drop, ..healthy(link) };
        let host = FakeHost::new(vec![dropping(7), healthy(8)]);
        let (_, answers, _) = member_mcp(&launch(&host, &[]), &[initialize(1), initialized(), inbox(2), inbox(3)]);
        went(&answers, 2);
        went(&answers, 3);
        let heard = host.heard();
        let (hellos, asked) = after_hello(&heard);
        assert_eq!(hellos, 2);
        let worker = Some(MemberRole::Worker);
        assert_eq!(asked[..2], [(0, bind(Some(PASS), worker, None)), (0, HostRequest::MemberMcpReady)]);
        assert_eq!(asked[3..5], [(1, bind(Some(PASS), worker, Some(7))), (1, HostRequest::MemberMcpReady)]);
        let (first, again, next) = (&asked[2], &asked[5], &asked[6]);
        assert!(matches!(first, (0, HostRequest::Board { op_id: Some(_), .. })), "{first:?}");
        assert_eq!(again, &(1, first.1.clone()), "sent again as it was, its op_id with it");
        assert!(matches!(next, (1, HostRequest::Board { op_id: Some(_), .. })) && next.1 != first.1, "{next:?}");
        assert_eq!(asked.len(), 7);

        // A call that only looks, with no op_id, closed under on the new connection too: not sent
        // a third time, as no call is. The next call makes the line anew from the newer link.
        let host = FakeHost::new(vec![dropping(7), dropping(8), healthy(9)]);
        let show = |id| tool(id, "task_show", json!({}));
        let (_, answers, _) = member_mcp(&launch(&host, &[]), &[initialize(1), initialized(), show(2), show(3)]);
        let (code, text) = failed(&answers, 2);
        assert_eq!(code, CatalogError::HOST_CLOSED, "{text}");
        assert!(text.contains("asked once more, on a new connection"), "{text}");
        went(&answers, 3);
        let (_, asked) = after_hello(&host.heard());
        assert_eq!(asked.iter().filter(|(_, req)| matches!(req, HostRequest::Board { .. })).count(), 3);
        let binds: Vec<_> =
            asked.iter().filter(|(_, req)| matches!(req, HostRequest::MemberMcpBind { .. })).cloned().collect();
        assert_eq!(
            binds,
            [
                (0, bind(Some(PASS), worker, None)),
                (1, bind(Some(PASS), worker, Some(7))),
                (2, bind(Some(PASS), worker, Some(8)))
            ]
        );
        assert!(asked.iter().all(|(_, req)| !matches!(req, HostRequest::Board { op_id: Some(_), .. })));
    }

    /// `BC-04`: a member line made anew whose new connection the host does not take sends the
    /// call no more: not on a host without `member-mcp`, nor after a refused bind or Ready. The
    /// refusal keeps its code; a call that changes the board says its outcome is not known. The
    /// link stays the one last Ready, and a later call made anew binds from it, never afresh.
    #[test]
    fn a_member_line_not_taken_again_sends_the_call_no_more() {
        let dropping = Conn { board: Answer::Drop, ..healthy(7) };
        for (then, served) in [
            (Conn { bind: Answer::Err("connection-replaced"), ..healthy(8) }, "CONNECTION_REPLACED"),
            (Conn { bind: Answer::Err("grant-invalid"), ..healthy(8) }, "GRANT_INVALID"),
            (Conn { bind: Answer::Ok, ..healthy(8) }, "HOST_PROTOCOL"),
            (Conn { ready: Answer::Err("pane-gone"), ..healthy(8) }, "PANE_GONE"),
            (Conn { advertises: &[], ..healthy(8) }, "HOST_UNSUPPORTED"),
            // The board, or a remote line, failing under the new connection's handshake.
            (Conn { bind: Answer::Err("store-failed"), ..healthy(8) }, "BOARD_FAILED"),
            (Conn { bind: Answer::Err("board-failed"), ..healthy(8) }, "BOARD_FAILED"),
            (Conn { bind: Answer::Err("proxy-disconnected"), ..healthy(8) }, "HOST_CLOSED"),
            (Conn { ready: Answer::Err("store-failed"), ..healthy(8) }, "BOARD_FAILED"),
            (Conn { ready: Answer::Err("board-failed"), ..healthy(8) }, "BOARD_FAILED"),
            (Conn { ready: Answer::Err("proxy-disconnected"), ..healthy(8) }, "HOST_CLOSED"),
        ] {
            let host = FakeHost::new(vec![dropping, then, healthy(9)]);
            let (_, answers, _) = member_mcp(
                &launch(&host, &[]),
                &[initialize(1), initialized(), inbox(2), tool(3, "task_show", json!({}))],
            );
            let (code, text) = failed(&answers, 2);
            assert_eq!(code, served, "{then:?}: {text}");
            // The call's first try may have been done: that stays said, once, and nothing says
            // it was not sent.
            assert!(
                text.contains("Whether the call was done is not known: the reply to its first try was lost"),
                "{text}"
            );
            assert_eq!(text.matches("not known").count(), 1, "{text}");
            assert!(!text.contains("not sent"), "{text}");
            match served {
                "BOARD_FAILED" => {
                    assert!(text.contains(&format!("a new connection was refused: {BOARD_FAILED_IT}")), "{text}")
                }
                "HOST_CLOSED" => {
                    assert!(text.contains(&format!("a new connection was refused: {LINE_CLOSED_ON_IT}")), "{text}")
                }
                _ => {}
            }
            went(&answers, 3);
            let heard = host.heard();
            let on = |conn: usize| -> Vec<&HostRequest> {
                heard
                    .iter()
                    .filter(|(n, req)| *n == conn && !matches!(req, HostRequest::Hello { .. }))
                    .map(|(_, req)| req)
                    .collect()
            };
            assert!(on(1).iter().all(|req| !matches!(req, HostRequest::Board { .. })), "{then:?}: {heard:?}");
            assert_eq!(
                on(2)[0],
                &bind(Some(PASS), Some(MemberRole::Worker), Some(7)),
                "{then:?}: from the link last Ready"
            );
            assert_eq!(heard.iter().filter(|(_, req)| matches!(req, HostRequest::Board { .. })).count(), 2);
        }
    }

    /// The names a harness may give its session in a launch: `CF4_SESSION_FROM` names a variable
    /// that holds the session, and `CF4_SESSION_META` a key of a call's `_meta`, not that
    /// variable's name, under which a call may carry a session of its own.
    const SESSION_VARIABLE: &str = "HARNESS_THREAD_ID";
    const SESSION_META_KEY: &str = "threadId";
    /// The session the launch's variable holds.
    const LAUNCH_SESSION: &str = "s-of-the-launch";

    /// A launch whose session is known: on `host`, as `w1`, a worker.
    fn launch_with_session(host: &FakeHost) -> Env {
        launch(
            host,
            &[
                ("CF4_SESSION_FROM", Some(SESSION_VARIABLE.into())),
                (SESSION_VARIABLE, Some(LAUNCH_SESSION.into())),
                ("CF4_SESSION_META", Some(SESSION_META_KEY.into())),
            ],
        )
    }

    /// A tool call whose `_meta` is `meta`.
    fn tool_with_meta(id: i64, name: &str, arguments: Value, meta: Value) -> Value {
        let mut line = tool(id, name, arguments);
        line["params"]["_meta"] = meta;
        line
    }

    /// A tool call that names `session` as its own, under the launch's key.
    fn tool_as(id: i64, name: &str, session: &str) -> Value {
        tool_with_meta(id, name, json!({}), json!({ SESSION_META_KEY: session }))
    }

    /// What a host heard, by kind. A bind's pass and role are checked as the launch's, and a
    /// board call's pass, with no project; so is the name each connection was greeted by, as
    /// [`greeted_as`] does; anything else heard fails the test.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Frame {
        Hello,
        Bind {
            prior: Option<u64>,
        },
        Ready,
        /// A board call, with its session and whether it has an `op_id`.
        Board {
            call: BoardCall,
            session: Option<String>,
            op_id: bool,
        },
    }

    fn frames(heard: &[(usize, HostRequest)]) -> Vec<(usize, Frame)> {
        let frame = |req: &HostRequest| match req {
            HostRequest::Hello { .. } => Frame::Hello,
            HostRequest::MemberMcpBind { member, role, prior } => {
                assert_eq!((member.as_deref(), *role), (Some(PASS), Some(MemberRole::Worker)), "{req:?}");
                Frame::Bind { prior: *prior }
            }
            HostRequest::MemberMcpReady => Frame::Ready,
            HostRequest::Board { member, project, call, session, op_id } => {
                assert_eq!((member.as_deref(), project), (Some(PASS), &None), "{req:?}");
                Frame::Board { call: call.clone(), session: session.clone(), op_id: op_id.is_some() }
            }
            other => panic!("a member line sends no such frame: {other:?}"),
        };
        greeted_as(heard);
        heard.iter().map(|(conn, req)| (*conn, frame(req))).collect()
    }

    /// The name each connection was greeted by, in the order they were heard. The host keeps
    /// [`CLIENT_NAME`] for a bound line and sends whatever follows its hello there alone: a
    /// connection that binds (first or made anew) is greeted by it, and one that carries a desktop
    /// call by [`DESKTOP_CLIENT_NAME`].
    fn greeted_as(heard: &[(usize, HostRequest)]) -> Vec<(usize, String)> {
        let carries =
            |conn: usize, what: fn(&HostRequest) -> bool| heard.iter().any(|(n, req)| *n == conn && what(req));
        let names: Vec<(usize, String)> = heard
            .iter()
            .filter_map(|(conn, req)| match req {
                HostRequest::Hello { client_name, .. } => Some((*conn, client_name.clone())),
                _ => None,
            })
            .collect();
        for (conn, name) in &names {
            if carries(*conn, |req| matches!(req, HostRequest::MemberMcpBind { .. })) {
                assert_eq!(name, CLIENT_NAME, "connection {conn} binds: {heard:?}");
            }
            if carries(*conn, |req| matches!(req, HostRequest::Board { call, .. } if is_desktop(call))) {
                assert_eq!(name, DESKTOP_CLIENT_NAME, "connection {conn} carries a desktop call: {heard:?}");
            }
        }
        names
    }

    fn board_as(call: BoardCall, session: &str, op_id: bool) -> Frame {
        Frame::Board { call, session: Some(session.to_owned()), op_id }
    }

    /// `BC-04`: a launch whose session is known sends the board nothing of it at start, at Bind
    /// or at Ready, whichever readies it, the client's `notifications/initialized` or its first
    /// `tools/list` answered: no `Started`, no board call at all, until a tool is called. Each
    /// call then carries its own session, from its `_meta` under the launch's key, or else the
    /// launch's; never one an earlier call carried, nor one under any other key.
    #[test]
    fn a_known_session_sends_nothing_before_a_call_and_each_call_carries_its_own() {
        let ping = json!({"jsonrpc":"2.0","id":4,"method":"ping"});
        // A bare start, or a ping and a list before `initialize`: no connection at all.
        for lines in [vec![], vec![ping.clone(), list(5)]] {
            let host = FakeHost::new(vec![YES_TO_ALL]);
            let (code, _, err) = member_mcp(&launch_with_session(&host), &lines);
            assert_eq!((code, err.as_str()), (0, ""));
            assert_eq!(host.heard(), vec![], "{lines:?}");
        }
        let ready = vec![(0, Frame::Hello), (0, Frame::Bind { prior: None }), (0, Frame::Ready)];
        for ready_by in [initialized(), list(2)] {
            // Started and Ready, with no call: hello, bind and Ready alone.
            let host = FakeHost::new(vec![healthy(7)]);
            let lines = [initialize(1), ready_by.clone(), list(3), ping.clone()];
            let (code, _, err) = member_mcp(&launch_with_session(&host), &lines);
            assert_eq!((code, err.as_str()), (0, ""));
            assert_eq!(frames(&host.heard()), ready, "{ready_by}");

            // Then calls, each heard once, in turn, with its own session. One before Ready is not
            // sent, and its session goes with nothing later either.
            let host = FakeHost::new(vec![healthy(7)]);
            let lines = [
                initialize(1),
                tool_as(10, "inbox_read", "s-before-ready"),
                ready_by.clone(),
                tool_as(11, "inbox_read", "s-of-call-11"),
                inbox(12),
                tool_as(13, "inbox_read", ""),
                tool_with_meta(
                    14,
                    "inbox_read",
                    json!({}),
                    json!({ SESSION_VARIABLE: "s-other-key", "sessionId": "s-other-key" }),
                ),
                tool_as(15, "task_show", "s-of-call-15"),
                tool(16, "task_show", json!({})),
            ];
            let (code, answers, err) = member_mcp(&launch_with_session(&host), &lines);
            assert_eq!((code, err.as_str()), (0, ""));
            assert_eq!(failed(&answers, 10).0, CatalogError::LINK_NOT_READY, "{ready_by}");
            for id in 11..=16 {
                went(&answers, id);
            }
            let show = BoardCall::TaskShow { task_id: None };
            let mut expected = ready.clone();
            expected.extend([
                (0, board_as(BoardCall::Inbox, "s-of-call-11", true)),
                (0, board_as(BoardCall::Inbox, LAUNCH_SESSION, true)),
                (0, board_as(BoardCall::Inbox, LAUNCH_SESSION, true)),
                (0, board_as(BoardCall::Inbox, LAUNCH_SESSION, true)),
                (0, board_as(show.clone(), "s-of-call-15", false)),
                (0, board_as(show, LAUNCH_SESSION, false)),
            ]);
            assert_eq!(frames(&host.heard()), expected, "{ready_by}");
        }
    }

    /// `T-1102`: Codex's sub-agents share their parent's server. A call of theirs, which names a
    /// session other than the terminal's own, is refused in its answer and sends the host nothing;
    /// the parent's next goes on the same connection, with its own session.
    #[test]
    fn a_sub_agents_call_sends_nothing_and_its_parents_next_goes_on_the_same_connection() {
        let host = FakeHost::new(vec![healthy(7)]);
        let mut env = launch_with_session(&host);
        env.set("CF4_ROOT_SESSION_META", "sessionId");
        let call = |id: i64, session: &str| {
            tool_with_meta(id, "inbox_read", json!({}), json!({ SESSION_META_KEY: session, "sessionId": "root" }))
        };
        let lines =
            [initialize(1), initialized(), call(2, "child"), call(3, "root"), call(4, "child"), call(5, "root")];
        let (code, answers, err) = member_mcp(&env, &lines);
        assert_eq!((code, err.as_str()), (0, ""));
        for id in [2, 4] {
            let (code, text) = failed(&answers, id);
            assert_eq!(code, CatalogError::BOARD_REFUSED);
            assert!(text.contains(cf_harness::session_role::SUB_AGENT_REFUSED), "{text}");
        }
        went(&answers, 3);
        went(&answers, 5);
        let parents = (0, board_as(BoardCall::Inbox, "root", true));
        assert_eq!(
            frames(&host.heard()),
            [(0, Frame::Hello), (0, Frame::Bind { prior: None }), (0, Frame::Ready), parents.clone(), parents]
        );
    }

    /// `BC-04`: a member line made anew, with its session known, sends the board nothing of it
    /// either. The new connection is bound with `prior` and Ready; then the call goes again
    /// exactly as it went, its `op_id`, if it has one, and its session with it; then the next
    /// call, with its own session, not the one before it.
    #[test]
    fn a_known_session_sends_nothing_at_a_reconnect_and_the_call_goes_again_as_it_was() {
        let dropping = Conn { board: Answer::Drop, ..healthy(7) };
        let show = BoardCall::TaskShow { task_id: None };
        for (ready_by, first, first_heard, next, next_heard) in [
            // A call that changes the board, with a session of its own, readied by the notification.
            (
                initialized(),
                tool_as(2, "inbox_read", "s-of-call-2"),
                board_as(BoardCall::Inbox, "s-of-call-2", true),
                inbox(3),
                board_as(BoardCall::Inbox, LAUNCH_SESSION, true),
            ),
            // A call that only looks, with the launch's session, readied by the first list.
            (
                list(9),
                tool(2, "task_show", json!({})),
                board_as(show.clone(), LAUNCH_SESSION, false),
                tool_as(3, "task_show", "s-of-call-3"),
                board_as(show.clone(), "s-of-call-3", false),
            ),
        ] {
            let host = FakeHost::new(vec![dropping, healthy(8)]);
            let lines = [initialize(1), ready_by.clone(), first, next];
            let (code, answers, err) = member_mcp(&launch_with_session(&host), &lines);
            assert_eq!((code, err.as_str()), (0, ""));
            went(&answers, 2);
            went(&answers, 3);
            let heard = host.heard();
            let expected = vec![
                (0, Frame::Hello),
                (0, Frame::Bind { prior: None }),
                (0, Frame::Ready),
                (0, first_heard.clone()),
                (1, Frame::Hello),
                (1, Frame::Bind { prior: Some(7) }),
                (1, Frame::Ready),
                (1, first_heard),
                (1, next_heard),
            ];
            assert_eq!(frames(&heard), expected, "{ready_by}");
            // Sent again as it was: the very request, its `op_id` the same; the next has its own.
            let calls: Vec<&HostRequest> =
                heard.iter().map(|(_, req)| req).filter(|req| matches!(req, HostRequest::Board { .. })).collect();
            assert_eq!(calls[1], calls[0], "{ready_by}");
            let op_id = |req: &HostRequest| match req {
                HostRequest::Board { op_id, .. } => op_id.clone(),
                other => panic!("{other:?}"),
            };
            if op_id(calls[0]).is_some() {
                assert_ne!(op_id(calls[2]), op_id(calls[0]), "{ready_by}");
            }
        }
    }

    #[test]
    fn browser_use_env_controls_single_browser_tool_and_capability_gate_in_member_mcp() {
        const MEMBER_AND_BROWSER: &[&str] = &[MEMBER_MCP_CAPABILITY, cf_proto::BROWSER_USE_CAPABILITY];
        let inspect = tool(3, "browser", json!({ "action": "inspect" }));
        let lines = [initialize(1), initialized(), list(2), inspect];

        // 1. Default (`CF4_BROWSER_USE` unset) & explicit `native`: hidden and refused unsent.
        for val in [None, Some(OsString::from("native"))] {
            let host = FakeHost::new(vec![Conn { advertises: MEMBER_AND_BROWSER, ..YES_TO_ALL }]);
            let env = launch(&host, &[("CF4_BROWSER_USE", val.clone())]);
            let (code, answers, err) = member_mcp(&env, &lines);
            assert_eq!((code, err.as_str()), (0, ""));
            let names: Vec<&str> = by_id(&answers, 2)["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["name"].as_str().unwrap())
                .collect();
            assert!(!names.contains(&"browser"), "{val:?}: {names:?}");
            assert_eq!(failed(&answers, 3).0, CatalogError::UNKNOWN_TOOL);
            no_board_frame(&host.heard());
        }

        // 2. Worker with `CF4_BROWSER_USE=consensflow` on older host lacking `browser-use`:
        //    listed, then refused locally with HOST_UNSUPPORTED before sending any board frame.
        let host = FakeHost::new(vec![YES_TO_ALL]);
        let env = launch(&host, &[("CF4_BROWSER_USE", Some("consensflow".into()))]);
        let (code, answers, err) = member_mcp(&env, &lines);
        assert_eq!((code, err.as_str()), (0, ""));
        let names: Vec<&str> = by_id(&answers, 2)["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names.iter().filter(|n| n.contains("browser")).count(), 1, "{names:?}");
        assert_eq!(failed(&answers, 3).0, CatalogError::HOST_UNSUPPORTED);
        no_board_frame(&host.heard());

        // 3. `CF4_BROWSER_USE=consensflow` on host advertising `browser-use`: sent, for Counsel too.
        for role in ["worker", "counsel"] {
            let host = FakeHost::new(vec![Conn { advertises: MEMBER_AND_BROWSER, ..YES_TO_ALL }]);
            let env =
                launch(&host, &[("CF4_ROLE", Some(role.into())), ("CF4_BROWSER_USE", Some("consensflow".into()))]);
            let (code, answers, err) = member_mcp(&env, &lines);
            assert_eq!((code, err.as_str()), (0, ""));
            went(&answers, 3);
            let heard = host.heard();
            assert!(heard.iter().any(|(_, req)| matches!(
                req,
                HostRequest::Board {
                    call: BoardCall::BrowserRun {
                        target: cf_proto::BrowserTarget::Isolated,
                        action: cf_proto::BrowserAction::Inspect,
                    },
                    ..
                }
            )));
        }
    }

    fn tool_names(answers: &[Value], id: i64) -> Vec<String> {
        let tools = by_id(answers, id)["result"]["tools"].as_array().unwrap().clone();
        tools.iter().map(|tool| tool["name"].as_str().unwrap().to_owned()).collect()
    }

    const MEMBER_AND_DESKTOP: &[&str] = &[MEMBER_MCP_CAPABILITY, cf_proto::COMPUTER_USE_CAPABILITY];
    /// A desktop call's own connection: a host that advertises Computer Use and answers its call.
    const DESKTOP: Conn = Conn { advertises: MEMBER_AND_DESKTOP, ..YES_TO_ALL };

    fn desktop(id: i64, op: &str) -> Value {
        tool(id, "desktop", json!({ "op": op }))
    }

    /// `[BCU-09]`: the `desktop` tool is offered, alone of its kind, only to a member whose launch
    /// set `CF4_COMPUTER_USE=consensflow` (the word the host's launch writes), Counsel included;
    /// otherwise it is neither listed nor sent.
    #[test]
    fn computer_use_env_controls_a_single_desktop_tool_in_member_mcp() {
        let lines = [initialize(1), initialized(), list(2), desktop(3, "status")];
        for (role, value) in
            [("worker", None), ("worker", Some("0")), ("worker", Some("1")), ("worker", Some("native"))]
        {
            let host = FakeHost::new(vec![Conn { advertises: MEMBER_AND_DESKTOP, ..YES_TO_ALL }]);
            let env =
                launch(&host, &[("CF4_ROLE", Some(role.into())), ("CF4_COMPUTER_USE", value.map(OsString::from))]);
            let (code, answers, err) = member_mcp(&env, &lines);
            assert_eq!((code, err.as_str()), (0, ""));
            let names = tool_names(&answers, 2);
            assert!(!names.iter().any(|name| name.contains("desktop")), "{role} {value:?}: {names:?}");
            assert_eq!(failed(&answers, 3).0, CatalogError::UNKNOWN_TOOL, "{role} {value:?}");
            no_board_frame(&host.heard());
        }

        for role in ["worker", "counsel"] {
            let host = FakeHost::new(vec![healthy(7), DESKTOP]);
            let env =
                launch(&host, &[("CF4_ROLE", Some(role.into())), ("CF4_COMPUTER_USE", Some("consensflow".into()))]);
            let (code, answers, err) = member_mcp(&env, &lines);
            assert_eq!((code, err.as_str()), (0, ""));
            let names = tool_names(&answers, 2);
            let desktop_tools: Vec<&String> = names.iter().filter(|name| name.contains("desktop")).collect();
            assert_eq!(desktop_tools, ["desktop"], "{role}: {names:?}");
            went(&answers, 3);
        }
    }

    /// `eval-bcu-05`: a desktop call never goes on the member's bound connection, whose host
    /// refuses it there. Each goes on an unbound connection of its own, greeted by a name of its
    /// own (never the one the host keeps for the bound line), with the pass and no `op_id`, on a
    /// host that advertises Computer Use; the bound connection carries on with every other call.
    /// A desktop action not done is an error to the member.
    #[test]
    fn desktop_calls_go_on_an_unbound_connection_of_their_own() {
        let env_on = |host: &FakeHost| launch(host, &[("CF4_COMPUTER_USE", Some("consensflow".into()))]);
        let list_apps = || BoardCall::DesktopRun { op: cf_proto::DesktopOp::ListApps };
        let unsent = |call: BoardCall| Frame::Board { call, session: None, op_id: false };

        // The bound host advertises no Computer Use: each desktop connection's own hello decides.
        let host = FakeHost::new(vec![healthy(7), DESKTOP, DESKTOP, DESKTOP]);
        let lines =
            [initialize(1), initialized(), desktop(2, "status"), inbox(3), desktop(4, "listApps"), desktop(5, "done")];
        let (code, answers, err) = member_mcp(&env_on(&host), &lines);
        assert_eq!((code, err.as_str()), (0, ""));
        for id in 2..=5 {
            went(&answers, id);
        }
        let host_heard = host.heard();
        let heard = frames(&host_heard);
        assert_eq!(heard[..3], [(0, Frame::Hello), (0, Frame::Bind { prior: None }), (0, Frame::Ready)], "{heard:?}");
        assert_eq!(
            heard[3..],
            [
                (1, Frame::Hello),
                (1, unsent(BoardCall::DesktopStatus)),
                (0, Frame::Board { call: BoardCall::Inbox, session: None, op_id: true }),
                (2, Frame::Hello),
                (2, unsent(list_apps())),
                (3, Frame::Hello),
                (3, unsent(BoardCall::DesktopDone)),
            ],
            "{heard:?}"
        );
        let names = greeted_as(&host_heard);
        let desktop_name = DESKTOP_CLIENT_NAME.to_owned();
        assert_eq!(
            names,
            [(0, CLIENT_NAME.to_owned()), (1, desktop_name.clone()), (2, desktop_name.clone()), (3, desktop_name)],
        );

        // A desktop action the host did not do is an error, in the board's own words.
        let host = FakeHost::new(vec![healthy(7), Conn { board: Answer::DesktopNotDone, ..DESKTOP }]);
        let (_, answers, _) = member_mcp(&env_on(&host), &[initialize(1), initialized(), desktop(2, "listApps")]);
        let (code, text) = failed(&answers, 2);
        assert_eq!(code, CatalogError::BOARD_REFUSED, "{text}");
        assert!(text.contains("Desktop · Studio") && text.contains("busy"), "{text}");

        // A desktop connection whose host does not advertise Computer Use is asked nothing.
        let host = FakeHost::new(vec![healthy(7), YES_TO_ALL]);
        let (_, answers, _) = member_mcp(&env_on(&host), &[initialize(1), initialized(), desktop(2, "status")]);
        assert_eq!(failed(&answers, 2).0, CatalogError::HOST_UNSUPPORTED);
        let heard = host.heard();
        no_board_frame(&heard);
        assert_eq!(greeted_as(&heard), [(0, CLIENT_NAME.to_owned()), (1, DESKTOP_CLIENT_NAME.to_owned())]);
    }

    /// `m-8191`: what the host says waits stands after a tool's own words, on the bound connection
    /// and on a desktop call's own.
    #[test]
    fn a_tools_reply_is_followed_by_what_the_host_says_waits() {
        const WAIT: &str = "\n---\n2 new messages wait for you. End your turn at the next safe step to read them.\n";
        let texts = |board: Answer| {
            let host = FakeHost::new(vec![Conn { board, ..healthy(7) }, Conn { board, ..DESKTOP }]);
            let env = launch(&host, &[("CF4_COMPUTER_USE", Some("consensflow".into()))]);
            let lines = [initialize(1), initialized(), tool(2, "task_show", json!({})), desktop(3, "status")];
            let (code, answers, err) = member_mcp(&env, &lines);
            assert_eq!((code, err.as_str()), (0, ""));
            [2, 3].map(|id| {
                went(&answers, id);
                by_id(&answers, id)["result"]["content"][0]["text"].as_str().unwrap().to_owned()
            })
        };
        let followed = texts(Answer::Board).map(|plain| plain.trim_end().to_owned() + WAIT);
        assert_eq!(texts(Answer::Waits(2)), followed);
    }

    /// `eval-bcu-05`: a desktop call whose own connection closes under it, or is never greeted,
    /// is not sent again, nor its connection made anew: not even `status`, which only looks. Its
    /// error names neither the socket nor the pass, and the bound connection carries on.
    #[test]
    fn a_desktop_call_closed_under_is_never_sent_again() {
        let dropping = Conn { board: Answer::Drop, ..DESKTOP };
        for (op, conns) in [
            ("listApps", vec![healthy(7), dropping]),
            ("status", vec![healthy(7), dropping]),
            ("done", vec![healthy(7), dropping]),
            // No answer to its hello: the connection is not made.
            ("status", vec![healthy(7)]),
        ] {
            let greeted = conns.len() > 1;
            let host = FakeHost::new(conns);
            let socket = host.socket.to_string_lossy().into_owned();
            let env = launch(&host, &[("CF4_COMPUTER_USE", Some("consensflow".into()))]);
            let (code, answers, err) = member_mcp(&env, &[initialize(1), initialized(), desktop(2, op), inbox(3)]);
            assert_eq!((code, err.as_str()), (0, ""));
            let (_, text) = failed(&answers, 2);
            assert!(!text.contains(&socket) && !text.contains("host.sock") && !text.contains(PASS), "{op}: {text}");
            went(&answers, 3);
            let heard = host.heard();
            let desktop_frames =
                heard.iter().filter(|(n, req)| *n != 0 && matches!(req, HostRequest::Board { .. })).count();
            assert_eq!(desktop_frames, usize::from(greeted), "{op}: {heard:?}");
            assert!(heard.iter().all(|(n, _)| *n <= 1), "{op}: no connection is made anew: {heard:?}");
        }
    }

    /// `BC-04`, `eval-bcu-05`: a desktop call waits for the member's own connection as every call
    /// does: before it is Ready, or once its bind is refused, the call is refused and no desktop
    /// connection is made. The board failing on the desktop connection keeps its code.
    #[test]
    fn a_desktop_call_waits_for_the_ready_member_line_and_keeps_a_refusal_typed() {
        let env_on = |host: &FakeHost| launch(host, &[("CF4_COMPUTER_USE", Some("consensflow".into()))]);
        for (conns, ready_by) in [
            // Before the client is initialized: bound, not Ready.
            (vec![healthy(7), DESKTOP], None),
            // A refused bind: never Ready.
            (vec![Conn { bind: Answer::Err("grant-invalid"), ..healthy(7) }, DESKTOP], Some(initialized())),
        ] {
            let host = FakeHost::new(conns);
            let lines: Vec<Value> =
                [initialize(1)].into_iter().chain(ready_by.clone()).chain([desktop(2, "status")]).collect();
            let (code, answers, err) = member_mcp(&env_on(&host), &lines);
            assert_eq!((code, err.as_str()), (0, ""));
            assert_eq!(by_id(&answers, 2)["result"]["isError"], true, "{ready_by:?}: {answers:?}");
            let heard = host.heard();
            assert!(heard.iter().all(|(n, _)| *n == 0), "{ready_by:?}: no desktop connection: {heard:?}");
            no_board_frame(&heard);
        }

        // The board failing under the call: cf4's own words, none of the host's (`member_mcp`
        // asserts no secret of the host's answer shows).
        let host = FakeHost::new(vec![healthy(7), Conn { board: Answer::Err("board-failed"), ..DESKTOP }]);
        let (code, answers, err) = member_mcp(&env_on(&host), &[initialize(1), initialized(), desktop(2, "done")]);
        assert_eq!((code, err.as_str()), (0, ""));
        let result = &by_id(&answers, 2)["result"];
        assert_eq!(result["isError"], true, "{result}");
        assert_eq!(result["_meta"]["errorCode"], CatalogError::BOARD_FAILED, "{result}");
    }
}
