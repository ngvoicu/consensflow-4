//! `cf4`: the board from the command line, for the person and for every agent in a member.
//!
//! Who is calling is said by `CF4_MEMBER`, the pass a member's pane is handed at launch; without
//! it the caller is the person. Every command is one call on the host over its socket.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::io::{BufRead, IsTerminal as _, Read as _, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;

use cf_base::env::Env;
use cf_engine::text::BriefRole;
use cf_host::{HelloOptions, HostClient, HostSession, LocalCliProxy, MachineRegistry, SshConfig};
use cf_proto::{BoardCall, BoardReply, HostEvent, HostRequest, HostResponse};

mod args;
mod browser_cmd;
pub mod catalog;
mod consensus_cmd;
pub mod demo;
mod desktop_cmd;
mod doctor;
mod mcp;
mod member_mcp;
pub mod render;
mod routines_cmd;
pub mod specs_cmd;

use args::{Command, Invocation, RulesBlock, SessionRoleMode, TextSource};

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
            // An empty brief is the board's to refuse, as one given inline is.
            BoardCall::TaskEdit { brief, .. } => *brief = Some(trimmed),
            BoardCall::TaskFinish { result, .. } => *result = require_non_empty("the result")?,
            BoardCall::TaskRework { note, .. } => *note = require_non_empty("what to change")?,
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
            BoardCall::GlobalRulesSet { .. } => {
                if let Some(block) = RulesBlock::set_by(call) {
                    *call = block.set(block.checked_text(&text)?);
                }
            }
            BoardCall::ConsensusAsk { question, .. } => *question = Some(require_non_empty("the question")?),
            BoardCall::ConsensusAmend { body, .. } => *body = require_non_empty("the amendment")?,
            BoardCall::ConsensusClose { synthesis, .. } => *synthesis = Some(require_non_empty("the synthesis")?),
            BoardCall::ConsensusReply { body, .. } => *body = require_non_empty("the reply")?,
            BoardCall::ConsensusClarify { body, .. } => *body = require_non_empty("the question")?,
            BoardCall::RoutineDraft { routine } => routine.prompt = require_non_empty("the prompt")?,
            BoardCall::MemorySave { summary, .. } => {
                *summary = Some(require_non_empty("the memory summary")?);
            }
            BoardCall::NativeSpecCreate { body_md, .. } => *body_md = require_non_empty("the spec's body")?,
            BoardCall::NativeSpecUpdate { body_md, .. } => *body_md = Some(require_non_empty("the spec's body")?),
            BoardCall::BrowserRun { action: cf_proto::BrowserAction::Fill { value, .. }, .. } => {
                *value = trimmed;
            }
            BoardCall::BrowserRun { action: cf_proto::BrowserAction::FillFields { fields }, .. } => {
                *fields = browser_cmd::cli_fill_fields_of(&text)?;
            }
            BoardCall::DesktopRun { op: cf_proto::DesktopOp::SetText { text, mode, .. } } => {
                *text = desktop_cmd::text_of(&trimmed, *mode)?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Why a call on the host came back with no reply. Its kind is read from the host's code or from
/// what happened to the connection, never from words. Its message is always safe to show: a
/// genuine board refusal's own words, or `cf4`'s fixed words; never a grant, session, path, store
/// error or raw IPC text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallError {
    pub kind: CallErrorKind,
    message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallErrorKind {
    /// The host answered with an error. `code` is its wire word when it is one of
    /// [`catalog::HOST_REASONS`]; `None` for any other (unknown, empty or malformed).
    Host { code: Option<&'static str> },
    /// No answer from the host, or none that could be read.
    Transport(TransportKind),
    /// Not sent: `cf4` itself kept it back, with `code` ([`catalog::CatalogError`]'s), as a member
    /// line that is not bound and Ready keeps every call back (`BC-04`).
    Local { code: &'static str },
}

/// What happened to the connection when the host gave no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    /// It could not be reached.
    Unavailable,
    /// It closed before answering.
    Closed,
    /// It did not answer in time.
    Timeout,
    /// What it answered could not be read, or it speaks another protocol.
    Protocol,
    /// It does not take what was asked (a capability it does not advertise).
    Unsupported,
}

impl TransportKind {
    /// Its code, for MCP's `_meta.errorCode` and the command line.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Unavailable => catalog::CatalogError::HOST_UNAVAILABLE,
            Self::Closed => catalog::CatalogError::HOST_CLOSED,
            Self::Timeout => catalog::CatalogError::HOST_TIMEOUT,
            Self::Protocol => catalog::CatalogError::HOST_PROTOCOL,
            Self::Unsupported => catalog::CatalogError::HOST_UNSUPPORTED,
        }
    }

    /// What happened, in `cf4`'s own fixed words; never the error's own text, which can carry a
    /// path, a machine's address or what the host sent.
    fn of(e: &cf_host::ClientError) -> (Self, String) {
        match e {
            cf_host::ClientError::Io(_) => (Self::Unavailable, "the connection to the host failed".to_owned()),
            cf_host::ClientError::Json(_) => (Self::Protocol, "the host's answer could not be read".to_owned()),
            cf_host::ClientError::Closed => (Self::Closed, cf_host::ClientError::Closed.to_string()),
            cf_host::ClientError::Timeout(after) => (Self::Timeout, cf_host::ClientError::Timeout(*after).to_string()),
            cf_host::ClientError::Protocol(_) => {
                (Self::Protocol, "the host here is of another ConsensFlow 4".to_owned())
            }
        }
    }
}

impl CallError {
    /// The host's answer `HostResponse::Error { code, message }`: a genuine board refusal keeps
    /// the board's words; any other code, known or not, is said in fixed words
    /// ([`catalog::HOST_REASONS`]) and the host's are dropped.
    pub fn from_host(code: &str, message: String) -> Self {
        match catalog::host_reason(code) {
            Some(reason) => Self {
                kind: CallErrorKind::Host { code: Some(reason.wire) },
                message: match reason.says {
                    Some(says) => says.to_owned(),
                    None => message,
                },
            },
            None => Self {
                kind: CallErrorKind::Host { code: None },
                message: catalog::UNKNOWN_HOST_CODE.says.unwrap_or_default().to_owned(),
            },
        }
    }

    /// Kept back by `cf4` itself with `code`, said in `message`: `cf4`'s own fixed words only.
    pub(crate) fn local(code: &'static str, message: impl Into<String>) -> Self {
        Self { kind: CallErrorKind::Local { code }, message: message.into() }
    }

    /// A failure of the connection, said in `message`: `cf4`'s own fixed words only.
    pub(crate) fn transport(kind: TransportKind, message: impl Into<String>) -> Self {
        Self { kind: CallErrorKind::Transport(kind), message: message.into() }
    }

    /// The connection's failure `e`, said as `the host did not answer: <what happened><after>`.
    fn no_answer(e: &cf_host::ClientError, after: &str) -> Self {
        let (kind, what) = TransportKind::of(e);
        Self::transport(kind, format!("the host did not answer: {what}{after}"))
    }

    /// Said of a durable call whose first try's reply was lost, and whose try after it failed:
    /// `how` that try went, this failure (of that try alone), then that the call's outcome is not
    /// known. Its kind and code stay; nothing is sent for it.
    fn after_lost_reply(mut self, how: &str) -> Self {
        let end = if self.message.ends_with('.') { "" } else { "." };
        self.message = format!(
            "{how}{}{end} Whether the call was done is not known: the reply to its first try was lost. \
             Look at the board before sending it again.",
            self.message
        );
        self
    }

    /// What can be shown of it.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Its code, for MCP's `_meta.errorCode` and the command line.
    pub fn code(&self) -> &'static str {
        match self.kind {
            CallErrorKind::Host { code: Some(code) } => {
                catalog::host_reason(code).unwrap_or(catalog::UNKNOWN_HOST_CODE).code
            }
            CallErrorKind::Host { code: None } => catalog::UNKNOWN_HOST_CODE.code,
            CallErrorKind::Transport(kind) => kind.code(),
            CallErrorKind::Local { code } => code,
        }
    }

    /// A genuine board refusal's own code from the host (`_meta.hostCode`); none for anything else.
    pub fn host_code(&self) -> Option<&'static str> {
        match self.kind {
            CallErrorKind::Host { code: Some(code) } => {
                catalog::host_reason(code).filter(|reason| reason.says.is_none()).map(|reason| reason.wire)
            }
            _ => None,
        }
    }

    /// As a tool's error for MCP, and as the command line says it ([`render::call_failed`]).
    pub fn tool_error(&self) -> catalog::CatalogError {
        catalog::CatalogError { host_code: self.host_code(), ..catalog::CatalogError::new(self.code(), &self.message) }
    }
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Makes the line to the host anew, as it was first made: the local socket, or the saved remote
/// machine, with what that host advertises at hello. Asked when the line closes under a durable
/// call ([`Line::send`]).
type Reconnect = Box<dyn Fn() -> Pin<Box<dyn Future<Output = Result<(HostClient, Vec<String>), CallError>>>>>;

/// What a host advertises at hello, beyond its protocol; nothing from any other answer.
fn capabilities_of(hello: &HostResponse) -> Vec<String> {
    match hello {
        HostResponse::Hello { capabilities, .. } => capabilities.clone(),
        _ => Vec::new(),
    }
}

/// A capability a call needs a host to advertise beyond its protocol, and what the person is
/// told where the host on the line does not.
struct Need {
    capability: &'static str,
    /// Before the call is sent: nothing was.
    refused: &'static str,
    /// When the host reached again, after a reply was lost, no longer advertises it: said after
    /// what became of the first try.
    refused_again: &'static str,
}

/// What capabilities a call needs a host to advertise beyond its protocol: only what was added
/// under Protocol 31, as every host of it has all that came before.
///
/// A call can require several: a routine drafted on demand needs `routine-draft` and
/// `routine-on-demand`. Each is verified before sending (for both read-only and durable calls)
/// and again after reconnect before replay. `by_member`: a team member calls, not the person.
fn needs_of(call: &BoardCall, by_member: bool) -> Vec<Need> {
    let mut needs = Vec::new();
    match call {
        // Any host gives a thread a name of its own.
        BoardCall::ProjectThreadStart { .. } | BoardCall::ProjectRename { workspace: true, .. } => needs.push(Need {
            capability: cf_proto::PROJECT_THREADS_CAPABILITY,
            refused: "this host does not support project threads (it is of a ConsensFlow from before them): nothing \
                      was sent. Update ConsensFlow and restart its host, then try again",
            refused_again: "it was reached again, but no longer supports project threads: nothing was sent again, \
                            and whether the first try was done is not known (see cf4 project list). Update \
                            ConsensFlow and restart its host before trying again",
        }),
        BoardCall::ConsensusSearch { .. } => needs.push(Need {
            capability: cf_proto::CONSENSUS_SEARCH_CAPABILITY,
            refused: "this host does not search Consensus rounds (it is of a ConsensFlow from before that search): \
                      nothing was sent. List every round instead, or update ConsensFlow and restart its host",
            refused_again: "it was reached again, but no longer searches Consensus rounds: nothing was sent again. \
                            Update ConsensFlow and restart its host before trying again",
        }),
        // A host from before drafts lists the routines for the person alone.
        BoardCall::RoutineList if by_member => needs.push(Need {
            capability: cf_proto::ROUTINE_DRAFT_CAPABILITY,
            refused: "this host does not list routines for a Counsel (it is of a ConsensFlow from before that): \
                      nothing was sent. Update ConsensFlow and restart its host, then try again",
            refused_again: "it was reached again, but no longer lists routines for a Counsel: nothing was sent again. \
                            Update ConsensFlow and restart its host before trying again",
        }),
        BoardCall::RoutineDraft { .. } => needs.push(Need {
            capability: cf_proto::ROUTINE_DRAFT_CAPABILITY,
            refused: "this host does not take routine drafts (it is of a ConsensFlow from before them): nothing was \
                      sent. Update ConsensFlow and restart its host, then try again",
            refused_again: "it was reached again, but no longer takes routine drafts: nothing was sent again, and \
                            whether the first try was done is not known. Update ConsensFlow and restart its host \
                            before trying again",
        }),
        BoardCall::RoutineList
        | BoardCall::RoutineRuns { .. }
        | BoardCall::RoutinePreview { .. }
        | BoardCall::RoutineSave { .. }
        | BoardCall::RoutineSetEnabled { .. }
        | BoardCall::RoutineRemove { .. }
        | BoardCall::RoutineRunNow { .. } => needs.push(Need {
            capability: cf_proto::ROUTINES_CAPABILITY,
            refused: "this host does not support routines (it is of a ConsensFlow from before them): nothing was \
                      sent. Update ConsensFlow and restart its host, then try again",
            refused_again: "it was reached again, but no longer supports routines: nothing was sent again, and \
                            whether the first try was done is not known. Update ConsensFlow and restart its host \
                            before trying again",
        }),
        _ => {}
    }
    // An older host refuses it as a routine with no day to run on.
    if let BoardCall::RoutineDraft { routine } | BoardCall::RoutineSave { routine, .. } = call {
        if routine.schedule.is_on_demand() {
            needs.push(Need {
                capability: cf_proto::ROUTINE_ON_DEMAND_CAPABILITY,
                refused: "this host does not take routines on demand (it is of a ConsensFlow from before them): \
                          nothing was sent. Give it days, times and a timezone, or update ConsensFlow and restart \
                          its host, then try again",
                refused_again: "it was reached again, but no longer takes routines on demand: nothing was sent again, \
                                and whether the first try was done is not known. Update ConsensFlow and restart its \
                                host before trying again",
            });
        }
    }
    needs
}

/// Refuse owner-only operations before sending them to the host on either channel.
fn persons_alone(call: &BoardCall) -> Option<&'static str> {
    match call {
        BoardCall::TaskNew { assignee: Some(_), .. } => Some(
            "only the user gives a task to a member by name: give it by --role and --tier instead. Nothing was sent.",
        ),
        BoardCall::TaskAssign { .. } => Some("only the user may assign or move a task. Nothing was sent."),
        BoardCall::NativeSpecExport { .. } => Some("only the user may export project specs. Nothing was sent."),
        BoardCall::Models { .. } | BoardCall::Harnesses => {
            Some("only the user may list harnesses and models. Nothing was sent.")
        }
        BoardCall::MemberRetry { .. }
        | BoardCall::MemberVerifyAccess { .. }
        | BoardCall::MemberRetrySchedule { .. }
        | BoardCall::MemberRetryCancel { .. }
        | BoardCall::ProjectRetryQuota => {
            Some("only the user retries a blocked member, schedules or cancels its retry. Nothing was sent.")
        }
        _ => None,
    }
}

fn host_id(client: &HostClient) -> Option<&str> {
    client.hello_info().map(|info| info.host_id.as_str()).filter(|id| !id.trim().is_empty())
}

/// Draft ids, W2B memory/task-check/blind calls, and operation receipts belong to one host.
/// Its socket or saved machine can reach another host after a disconnect, while its own boot id
/// can change on restart. Require matching non-empty `host_id` on both connections before
/// retrying (`RM-04` / `T-1500`).
fn check_host_identity_retry(
    request: &HostRequest,
    original: &HostClient,
    fresh: &HostClient,
) -> Result<(), CallError> {
    let HostRequest::Board { call, .. } = request else { return Ok(()) };
    enum Kind<'a> {
        Draft(&'a str),
        MemoryRead,
        W2bWrite,
        NativeSpecRead,
        NativeSpecWrite,
    }
    let kind = match call {
        BoardCall::MessageApprove { message_id, .. }
        | BoardCall::MessageDecline { message_id, .. }
        | BoardCall::MessageRevise { message_id, .. } => Kind::Draft(message_id),
        BoardCall::MemorySearch { .. } => Kind::MemoryRead,
        BoardCall::MemorySave { .. }
        | BoardCall::MemoryWithdraw { .. }
        | BoardCall::TaskFinish { memory: Some(_), .. }
        | BoardCall::TaskNew { checks: Some(_), .. }
        | BoardCall::TaskNew { specs: Some(_), .. }
        | BoardCall::TaskNew { blind: true, .. }
        | BoardCall::TaskEdit { checks: Some(_), .. }
        | BoardCall::ProjectThreadStart { .. }
        | BoardCall::RoutineDraft { .. } => Kind::W2bWrite,
        BoardCall::NativeSpecList { .. } | BoardCall::NativeSpecGet { .. } | BoardCall::NativeSpecExport { .. } => {
            Kind::NativeSpecRead
        }
        BoardCall::NativeSpecCreate { .. }
        | BoardCall::NativeSpecUpdate { .. }
        | BoardCall::NativeSpecSetStatus { .. }
        | BoardCall::NativeSpecCriterionAccept { .. }
        | BoardCall::NativeSpecLinkTask { .. }
        | BoardCall::NativeSpecUnlinkTask { .. }
        | BoardCall::NativeSpecLinkMemory { .. }
        | BoardCall::NativeSpecUnlinkMemory { .. } => Kind::NativeSpecWrite,
        _ => return Ok(()),
    };
    let why = match (host_id(original), host_id(fresh)) {
        (Some(first), Some(next)) if first == next => return Ok(()),
        (Some(_), Some(_)) => "the new connection reached a different host",
        _ => "the host identity could not be verified",
    };
    let message = match kind {
        Kind::Draft(message_id) => {
            let label = cf_proto::board::parse_label('m', message_id)
                .map(cf_proto::board::message_label)
                .unwrap_or_else(|| "<m-n>".to_owned());
            format!(
                "the connection closed before a reply and {why}. The request was not repeated. \
                 Its outcome is not known. Before trying again, run cf4 history --message {label} \
                 on the original host in the same project."
            )
        }
        Kind::MemoryRead => format!(
            "the connection closed before a reply and {why}. The memory search was not repeated. \
             Verify you are connected to the original host and try again."
        ),
        Kind::W2bWrite => format!(
            "the connection closed before a reply and {why}. The request was not repeated. \
             Its outcome is not known. Verify you are connected to the original host and inspect \
             the original board before trying again."
        ),
        Kind::NativeSpecRead => format!(
            "the connection closed before a reply and {why}. The spec request was not repeated. \
             Verify you are connected to the original host and try again."
        ),
        Kind::NativeSpecWrite => format!(
            "the connection closed before a reply and {why}. The spec update was not repeated. \
             Its outcome is not known. Verify you are connected to the original host and inspect \
             project specs before trying again."
        ),
    };
    Err(CallError::transport(TransportKind::Closed, message))
}

/// A [`Reconnect`] to the host on `socket`: of this protocol, or of any where `any` (`cf4 host stop`).
fn reconnect_local(socket: &Path, any: bool, subscribe_events: bool) -> Reconnect {
    let socket = socket.to_path_buf();
    Box::new(move || {
        let socket = socket.clone();
        Box::pin(async move {
            let connected = if any {
                HostClient::connect_any(&socket, "cf4").await
            } else {
                HostClient::connect_with(&socket, HelloOptions::local("cf4").with_events(subscribe_events)).await
            };
            connected.map(|(client, hello)| (client, capabilities_of(&hello))).map_err(|e| {
                let (kind, what) = TransportKind::of(&e);
                CallError::transport(kind, what)
            })
        })
    })
}

/// A [`Reconnect`] to a saved remote machine, the way it was first reached.
fn reconnect_remote(machine: RemoteMachine, subscribe_events: bool) -> Reconnect {
    Box::new(move || {
        let machine = machine.clone();
        Box::pin(async move {
            // Why it could not be reached is said in words alone, which name the machine: not
            // passed on, and not read for a kind.
            machine
                .connect(subscribe_events)
                .await
                .map(|(client, hello)| (client, capabilities_of(&hello)))
                .map_err(|_| CallError::transport(TransportKind::Unavailable, "the saved machine could not be reached"))
        })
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
    /// A team member's own MCP line's binding (`BC-04`): the link its connection was Ready as,
    /// none before; nothing goes to the board without it. `None` for every other line.
    bound: Option<member_mcp::Bound>,
    /// How many messages the host said wait, beside a reply, not yet passed on to the agent.
    waiting: Rc<Cell<u32>>,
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
            bound: None,
            waiting: Rc::default(),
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

    async fn call(&self, call: BoardCall) -> Result<BoardReply, CallError> {
        self.call_from(call, None).await
    }

    /// One call, with the session the harness named for it, when it named one.
    /// Attaches a caller-scoped UUID `op_id` on durable mutations (`RM-04`).
    async fn call_from(&self, call: BoardCall, session: Option<String>) -> Result<BoardReply, CallError> {
        if let Some(why) = self.member.as_ref().and_then(|_| persons_alone(&call)) {
            return Err(CallError::local(catalog::CatalogError::BOARD_REFUSED, why));
        }
        let op_id = call.is_durable_mutation().then(|| uuid::Uuid::new_v4().to_string());
        let request = HostRequest::Board {
            member: self.member.clone(),
            project: self.project.clone(),
            call,
            session: session.or_else(|| self.session.clone()),
            op_id,
        };
        match self.send(request).await? {
            HostResponse::Board { reply, waiting } => {
                if waiting > 0 {
                    self.waiting.set(waiting);
                }
                Ok(*reply)
            }
            HostResponse::Error { code, message } => Err(CallError::from_host(&code, message)),
            // What it was is not said: an answer of another kind can carry anything.
            _ => Err(CallError::transport(
                TransportKind::Protocol,
                "the host answered something other than the board's reply",
            )),
        }
    }

    /// Sends `request`. A durable call (one with an `op_id`) or a call that only looks
    /// ([`BoardCall::is_read_only`]) whose connection closes under it is sent once more, as it
    /// was, on a connection made anew, which every later call then takes: the host does what one
    /// `op_id` asks once, and answers a call it has done again with what it answered (`RM-04`);
    /// a call that only looks changes nothing, and is sent with no `op_id` again. Draft and W2B
    /// calls require the same known host on both connections (see [`check_host_identity_retry`]). Nothing else is
    /// sent again: not a call that changes the board with no `op_id` (a member stopped or
    /// started, a team notice), not a refusal, not a timeout, and nothing closed under twice.
    async fn send(&self, request: HostRequest) -> Result<HostResponse, CallError> {
        // A member's own line sends the board nothing until its connection is bound and Ready,
        // and nothing with no pass (`BC-04`). Its connection made anew is bound again first.
        if let (Some(bound), HostRequest::Board { member, .. }) = (&self.bound, &request) {
            if member.is_none() {
                return Err(CallError::local(
                    catalog::CatalogError::MEMBER_CONTEXT_MISSING,
                    "this call names no team member, so it was not sent",
                ));
            }
            if bound.get().is_none() {
                return Err(CallError::local(
                    catalog::CatalogError::LINK_NOT_READY,
                    "this terminal's board connection is not ready, so this call was not sent",
                ));
            }
        }
        let needs = match &request {
            HostRequest::Board { call, member, .. } => needs_of(call, member.is_some()),
            _ => Vec::new(),
        };
        if let Some(need) = needs.iter().find(|need| !self.can(need.capability)) {
            return Err(CallError::transport(TransportKind::Unsupported, need.refused));
        }
        // A durable call's first try may have been done with its reply lost: what the try after it
        // meets says nothing of that, so it is said to be not known.
        let durable = matches!(&request, HostRequest::Board { op_id: Some(_), .. });
        let lost = |why: CallError, how: &str| if durable { why.after_lost_reply(how) } else { why };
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
                        check_host_identity_retry(&request, &client, &fresh)?;
                        *self.capabilities.borrow_mut() = capabilities;
                        Rc::new(fresh)
                    }
                    // Of the kind it could not be reached again with, in fixed words.
                    Err(again) => {
                        return Err(match again.kind {
                            CallErrorKind::Transport(kind) => lost(
                                CallError::transport(
                                    kind,
                                    format!(
                                        "the host did not answer: {}; and it could not be reached again: {}",
                                        cf_host::ClientError::Closed,
                                        again.message
                                    ),
                                ),
                                "",
                            ),
                            CallErrorKind::Host { .. } | CallErrorKind::Local { .. } => lost(
                                again,
                                "the host did not answer: host connection closed; and a new connection was refused: ",
                            ),
                        });
                    }
                };
                if let Ok(mut kept) = self.client.try_borrow_mut() {
                    *kept = Rc::clone(&fresh);
                }
                // Reached again on a host that no longer takes it: not sent to it again.
                if let Some(need) = needs.iter().find(|need| !self.can(need.capability)) {
                    return Err(CallError::transport(
                        TransportKind::Unsupported,
                        format!("the host did not answer: {}; {}", cf_host::ClientError::Closed, need.refused_again),
                    ));
                }
                match fresh.request(request).await {
                    // The board's genuine refusal answers this very call, of its `op_id` (`RM-04`):
                    // as it is. Any other error is of this try alone.
                    Ok(HostResponse::Error { code, message })
                        if durable && catalog::host_reason(&code).is_none_or(|reason| reason.says.is_some()) =>
                    {
                        Err(lost(
                            CallError::from_host(&code, message),
                            "the host did not answer: host connection closed; asked once more, on a new connection: ",
                        ))
                    }
                    answered => answered
                        .map_err(|e| lost(CallError::no_answer(&e, " (asked once more, on a new connection)"), "")),
                }
            }
            (answered, _) => answered.map_err(|e| CallError::no_answer(&e, "")),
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
            compact: false,
            message_id: None,
        };
        let (messages, has_more) = match page(call)? {
            BoardReply::LogPage { messages, has_more } => (messages, has_more),
            // What it was is not said: an answer of another kind can carry anything.
            _ => return Err("the host answered something else than a page of the log".to_owned()),
        };
        let oldest = messages.first().map(|message| message.id.clone());
        pages.push(messages);
        if !has_more {
            break;
        }
        let Some(oldest) = oldest else {
            return Err("the host says older messages remain, and gave an empty page".to_owned());
        };
        // Said in cf4's own words alone: an id is named only as made anew from its number, never
        // as the host gave it.
        let number = cf_proto::board::parse_label('m', &oldest).ok_or_else(|| {
            "the host gave a message id cf4 cannot read back from; the log was not read whole".to_owned()
        })?;
        if let Some((_, earlier_number)) = &before {
            if number >= *earlier_number {
                return Err(format!(
                    "the host's page before {} began at {}, which is not older; the log was not read whole",
                    cf_proto::board::message_label(*earlier_number),
                    cf_proto::board::message_label(number)
                ));
            }
        }
        before = Some((oldest, number));
    }
    Ok(BoardReply::LogPage { messages: pages.into_iter().rev().flatten().collect(), has_more: false })
}

struct ProjectAddArgs {
    dir: String,
    name: Option<String>,
    new_project: bool,
    harness: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    chief_name: Option<String>,
    chief_args: Vec<String>,
}

/// Runs `cf4 project add` against `ask`, implementing the locked SC-05 contract:
/// - Existing-folder lookup (no `--new`, no Chief creation options): read-only `ProjectLookup`.
/// - Chief creation options without `--new` on a folder that already has a project: refused before
///   any DB write (`project already exists in <dir>; ...`).
/// - Ambiguous folder (no `--new`, >1 projects): refused by `ProjectLookup` listing slugs.
/// - Empty folder (without `--new`) or `--new` on any folder: requires `--harness` before any DB
///   write, then calls atomic `BoardCall::ProjectStart` with the 1 Chief `MemberSpec`.
fn run_project_add(
    req: ProjectAddArgs,
    mut ask: impl FnMut(BoardCall) -> Result<BoardReply, CallError>,
) -> Result<(BoardCall, BoardReply), CallError> {
    let ProjectAddArgs { dir, name, new_project, harness, model, effort, chief_name, chief_args } = req;
    let has_chief_flags =
        harness.is_some() || model.is_some() || effort.is_some() || chief_name.is_some() || !chief_args.is_empty();
    let start_call = |harness: String| BoardCall::ProjectStart {
        sessions: Vec::new(),
        dir: dir.clone(),
        name,
        members: vec![cf_proto::board::MemberSpec {
            name: chief_name.unwrap_or_else(|| "chief".to_owned()),
            role: cf_proto::MemberRole::Chief,
            tier: None,
            harness,
            model,
            effort,
            read: None,
            args: chief_args,
            is_consensus_coordinator: false,
            in_consensus: false,
        }],
        specs: None,
    };
    if new_project {
        let Some(harness) = harness else {
            return Err(CallError::local(
                catalog::CatalogError::BOARD_REFUSED,
                "a new project requires a Chief: pass --harness <harness>",
            ));
        };
        let call = start_call(harness);
        let reply = ask(call.clone())?;
        return Ok((call, reply));
    }
    let lookup = BoardCall::ProjectLookup { dir: dir.clone() };
    match ask(lookup.clone()) {
        Ok(BoardReply::Project { project }) if has_chief_flags => Err(CallError::local(
            catalog::CatalogError::BOARD_REFUSED,
            format!(
                "project already exists in {}; pass --new to create another project here, or omit Chief options to \
                 look it up",
                project.dir
            ),
        )),
        Ok(reply) => Ok((lookup, reply)),
        Err(why) if why.host_code() == Some("not-found") => {
            let Some(harness) = harness else {
                return Err(why);
            };
            let call = start_call(harness);
            let reply = ask(call.clone())?;
            Ok((call, reply))
        }
        Err(why) => Err(why),
    }
}

/// A board reply as an MCP tool answers it (`ARCH-18`): its words in the MCP channel, that
/// `waiting` messages wait where some do and, for a screenshot, its PNG beside them as an image,
/// never as text (`T-1929` §3.4). A reply that says the work was not done is a refusal, in those
/// words alone.
pub(crate) fn tool_output(
    role: cf_proto::MemberRole,
    request: &catalog::ToolCall,
    reply: BoardReply,
    waiting: u32,
) -> Result<mcp::ToolOutput, catalog::CatalogError> {
    let mut text = render::reply_with_spec_body(
        cf_engine::text::Channel::Mcp,
        Some(role),
        &request.call,
        &reply,
        &request.spec_body,
    );
    if let Some(waits) = render::what_waits(waiting) {
        text = format!("{}\n{waits}", text.trim_end());
    }
    if not_done(&reply) {
        return Err(catalog::CatalogError::new(catalog::CatalogError::BOARD_REFUSED, text));
    }
    let image = match reply {
        BoardReply::DesktopRun { result } => result.image,
        BoardReply::BrowserAction { result } => result.image,
        _ => None,
    };
    Ok(mcp::ToolOutput { text, image })
}

/// The PNG bytes of a screenshot reply, and what is said beside them on stderr.
fn png_of(reply: &BoardReply) -> Result<(Vec<u8>, String), &'static str> {
    match reply {
        BoardReply::DesktopRun { result } => desktop_cmd::png_of(result),
        BoardReply::BrowserAction { result } => browser_cmd::png_of(result),
        _ => Err("the host's reply was not a screenshot"),
    }
}

fn png_output_refused(call: &BoardCall, stdout_is_terminal: bool) -> Option<&'static str> {
    match call {
        BoardCall::BrowserRun { .. } => stdout_is_terminal.then_some(browser_cmd::PNG_TO_TERMINAL_REFUSED),
        _ => desktop_cmd::png_output_refused(stdout_is_terminal),
    }
}

/// Whether a reply says the board did not do what was asked: a member whose terminal could
/// not be started, or a browser action/diagnostic whose result reported `ok: false`.
/// It is a failure to whoever asked, so that no script and no agent goes on as if it were
/// done.
fn not_done(reply: &BoardReply) -> bool {
    match reply {
        BoardReply::MemberStarted { failed, .. } => failed.is_some(),
        BoardReply::BrowserAction { result } => !result.ok,
        BoardReply::BrowserDiagnostic { result } => !result.ok,
        BoardReply::DesktopRun { result } => !result.ok,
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

/// Reads whether the terminal's launch enabled ConsensFlow Browser Use (`CF4_BROWSER_USE=consensflow`).
pub(crate) fn browser_use_from_env(env: &Env) -> bool {
    env.text("CF4_BROWSER_USE") == Some("consensflow")
}

/// Reads whether the terminal's launch enabled ConsensFlow Computer Use (`CF4_COMPUTER_USE=consensflow`).
pub(crate) fn computer_use_from_env(env: &Env) -> bool {
    env.text("CF4_COMPUTER_USE") == Some("consensflow")
}

/// Whose tools and commands a terminal of a member of `role` has: a Counsel's place in the Consensus
/// Group is told it at launch (`CF4_CONSENSUS`).
pub(crate) fn seat_from_env(env: &Env, role: cf_proto::MemberRole) -> BriefRole {
    BriefRole::with_consensus_word(role, env.text("CF4_CONSENSUS"))
}

/// Reads the harness-assigned session/conversation/thread ID from the environment variable named
/// by `CF4_SESSION_FROM` when present and non-empty.
fn session_from_env(env: &Env) -> Option<String> {
    session_named_by(env, "CF4_SESSION_FROM").map(str::to_owned)
}

/// The session in the harness's own variable that the launch's variable `from` names.
fn session_named_by<'a>(env: &'a Env, from: &str) -> Option<&'a str> {
    env.text(from).and_then(|name| env.text(name)).map(str::trim).filter(|session| !session.is_empty())
}

/// Whether a sub-agent of a team member runs this command, not the team member itself, by the two
/// sessions its harness names in the variables `CF4_SESSION_FROM` and `CF4_ROOT_SESSION_FROM` name.
fn run_by_a_sub_agent(env: &Env) -> bool {
    env.os("CF4_MEMBER").is_some()
        && is_a_sub_agents(session_named_by(env, "CF4_SESSION_FROM"), session_named_by(env, "CF4_ROOT_SESSION_FROM"))
}

/// Whether what is done in the session `own` is a sub-agent's: the terminal's own agent is in
/// another, `root`. Not where its harness names only one of them: whose it is cannot be told, and
/// a wrong refusal would keep the team member itself off the board.
fn is_a_sub_agents(own: Option<&str>, root: Option<&str>) -> bool {
    own.zip(root).is_some_and(|(own, root)| own != root)
}

/// Whether the step a hook's `event` is of is a sub-agent's, not the team member's itself. In a Devin
/// terminal its wire log tells, and a call it does not tell of is taken for a sub-agent's: one told
/// that messages wait would end its turn, and the team member would not hear of them.
fn of_a_sub_agent(env: &Env, event: &[u8]) -> bool {
    run_by_a_sub_agent(env)
        || env.path(cf_harness::devin::WIRE_LOG_IN_ENV).is_some_and(|log| {
            !cf_harness::session_role::tool_call_id(event)
                .is_some_and(|call| cf_host::history::own_agents_call(&log, &call))
        })
}

/// What a sub-agent's call is answered with, here: the host is asked nothing.
fn sub_agent_refused() -> catalog::CatalogError {
    catalog::CatalogError::new(catalog::CatalogError::BOARD_REFUSED, cf_harness::session_role::SUB_AGENT_REFUSED)
}

/// What a harness's own hook is handed as a session starts (or completes a turn via Codex
/// `--notify`), recording the root session ID on the host and, unless `quiet`, answering with the
/// member's live role brief from the host socket when reachable (falling back to the cached `role`
/// file if offline, `ARCH-16`) for a session of the terminal's own (`cf_harness::session_role`).
/// Never fails or writes to stderr so a hook never blocks its harness.
fn say_the_role(input: &mut dyn BufRead, out: &mut dyn Write, env: &Env, invocation: &Invocation, cwd: &Path) {
    let Command::SessionRole { role, mode, payload } = &invocation.command else {
        return;
    };
    let (role, mode, payload) = (role.as_deref(), *mode, payload.as_deref());
    let limit = match mode {
        SessionRoleMode::StatusLine => 256 * 1024,
        SessionRoleMode::StopFailure => 64 * 1024,
        _ => cf_harness::session_role::EVENT_MOST,
    };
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
            if std::io::Read::take(&mut reader, limit + 1).read_to_end(&mut buf).is_err() {
                return;
            }
            if buf.len() as u64 > limit {
                // Read to its end all the same: a harness still writing it would find its pipe broken.
                let _ = std::io::copy(&mut reader, &mut std::io::sink());
                return;
            }
            buf
        }
    };
    match mode {
        SessionRoleMode::StatusLine | SessionRoleMode::StopFailure => {
            use cf_base::time::{Clock, SystemClock};
            let now = SystemClock.now_ms();
            if mode == SessionRoleMode::StatusLine {
                if let Some(reading) = cf_harness::claude::quota::parse_status_line_quota(&event, now) {
                    cf_host::quota::save_status_line(env, reading);
                }
                if let Some(cmd) = env.text(cf_harness::claude::USER_STATUSLINE_CMD) {
                    cf_host::quota::forward_status_line(cmd, event, out);
                }
            } else if let Some(refusal) = cf_harness::claude::quota::parse_stop_failure_hook(&event, now) {
                cf_host::quota::save_stop_failure(env, refusal);
            }
            return;
        }
        SessionRoleMode::Guard => {
            return print_answer(out, cf_harness::session_role::pre_tool_use_answer(&event).as_deref());
        }
        SessionRoleMode::Stop => return print_answer(out, cf_harness::agy::stop_answer(&event)),
        // Before agy's later model calls are passed over below: they are what it answers. The host
        // is told no session: it hears of one by the hooks of a turn's start.
        SessionRoleMode::MidTurn => {
            if cf_harness::session_role::is_mid_turn(&event) && !of_a_sub_agent(env, &event) {
                let said = on_the_hooks_line(env, invocation, cwd, None, async |line| {
                    let BoardReply::MidTurn { count } = line.call(BoardCall::MidTurnCheck).await.ok()? else {
                        return None;
                    };
                    cf_harness::session_role::mid_turn_answer(&event, count.into())
                });
                print_answer(out, said.as_deref());
            }
            return;
        }
        SessionRoleMode::PermissionTimeout => {
            let secs = cf_harness::session_role::permission_timeout_secs(
                env.text(cf_harness::session_role::PERMISSION_TIMEOUT_ENV),
            );
            let Some(answer) = cf_harness::session_role::permission_timeout_answer(&event, secs) else {
                return;
            };
            std::thread::sleep(std::time::Duration::from_secs(secs));
            return print_answer(out, Some(&answer));
        }
        _ => {}
    }
    // agy's later model calls of a turn name the session its first did, and were handed the
    // turn's team news with it: nothing is asked.
    if mode != SessionRoleMode::Role && cf_harness::session_role::is_repeat_invocation(&event) {
        return;
    }
    if cf_harness::session_role::is_helper_event(&event) || run_by_a_sub_agent(env) {
        return;
    }
    let session = cf_harness::session_role::session_id_of(&event).or_else(|| session_from_env(env));
    let compacted = cf_harness::session_role::is_compaction(&event);
    match mode {
        // What a turn of a Chief's or a Counsel's terminal is handed as it starts
        // (`BCC-05`). Nothing is printed where there is no news, no host is reached, or the news
        // would not fit a hook's answer; news printed and not said to have been handed on is
        // given again, by the next turn's hook or with the next read.
        SessionRoleMode::Turn => {
            on_the_hooks_line(env, invocation, cwd, session, async |line| {
                let asks = BoardCall::TeamNews { told: None, compacted, role_given: false };
                let answer = |news: &str| cf_harness::session_role::turn_answer(&event, news);
                team_news_handed(line, asks, answer, out).await
            });
            return;
        }
        // The host is told the session, where the harness names it, and nothing is printed but to a
        // Chief or a Counsel whose session was compacted, named or not: the team it was told is
        // handed to it again.
        SessionRoleMode::Quiet | SessionRoleMode::Notify => {
            let named = session.is_some();
            if named || compacted {
                on_the_hooks_line(env, invocation, cwd, session, async |line| {
                    if named {
                        hook_asks(line, true).await;
                    }
                    if compacted {
                        let asks = BoardCall::TeamNews { told: None, compacted, role_given: false };
                        let answer = |news: &str| cf_harness::session_role::start_answer(&event, news);
                        team_news_handed(line, asks, answer, out).await?;
                    }
                    Some(())
                });
            }
            return;
        }
        SessionRoleMode::Role
        | SessionRoleMode::MidTurn
        | SessionRoleMode::Guard
        | SessionRoleMode::Stop
        | SessionRoleMode::StatusLine
        | SessionRoleMode::StopFailure
        | SessionRoleMode::PermissionTimeout => {}
    }
    // A compacted session is handed the team with its role, in the one answer its harness reads.
    // Where the two are too long together it is given the role alone, and the team, not said to have
    // been handed on, with its next turn; as its role is, where that alone is too long. Kept out
    // here, what the host said and what was printed of it stand, however late the rest is.
    let (mut live, mut handed) = (None, false);
    on_the_hooks_line(env, invocation, cwd, session, async |line| {
        let brief = live.insert(hook_asks(line, false).await?);
        let answer = |news: &str| {
            let said = cf_harness::session_role::start_answer(&event, &format!("{brief}\n\n{news}"));
            handed = said.is_some();
            said
        };
        if compacted {
            let role_given = cf_harness::session_role::start_answer(&event, brief).is_some();
            let asks = BoardCall::TeamNews { told: None, compacted, role_given };
            team_news_handed(line, asks, answer, out).await?;
        }
        Some(())
    });
    if handed {
        return;
    }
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
    print_answer(out, cf_harness::session_role::answer_to(&event, &text, instead).as_deref());
}

/// Prints a hook's answer, where it has one.
fn print_answer(out: &mut dyn Write, said: Option<&str>) {
    if let Some(said) = said {
        let _ = out.write_all(said.as_bytes());
        let _ = out.flush();
    }
}

/// How long a hook gives itself on the host, all it asks there and hands on included: under
/// each harness's own wait for it (Claude Code's and Muse Code's 5 s as the launch sets them,
/// agy's 10 s, Pi's door's 3 s), so that what a hook says it handed on is never dropped by its
/// harness for lateness.
const HOOK_WITHIN: std::time::Duration = std::time::Duration::from_secs(2);

/// Runs `work` on a line to the host over `CF4_SOCKET` + `CF4_MEMBER`, carrying the hook's
/// `session` so the host persists `conversations` before the agent makes its first board call,
/// all within [`HOOK_WITHIN`] (`ARCH-16`). `None` if offline, unauthenticated, slow, or `work`
/// gave nothing.
fn on_the_hooks_line<T>(
    env: &Env,
    invocation: &Invocation,
    cwd: &Path,
    session: Option<String>,
    work: impl AsyncFnOnce(&Line) -> Option<T>,
) -> Option<T> {
    let member = env.text("CF4_MEMBER")?.to_owned();
    let socket = socket_of(invocation, env).ok()?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
    let project = project_named(invocation.project.as_deref(), cwd, env.user_home().as_deref());
    runtime.block_on(async move {
        let on_the_line = async {
            let (client, _hello) = HostClient::connect(&socket, "cf4-session-role").await.ok()?;
            let line = Line { member: Some(member), session, project: Some(project), ..Line::new(client, None) };
            work(&line).await
        };
        tokio::time::timeout(HOOK_WITHIN, on_the_line).await.ok().flatten()
    })
}

/// `asks` `line`'s host for the news its terminal has not been told, writes it to `out` as `answer`
/// words it for the harness, and says it was handed on (`BCC-05`). None where any of it was not done.
async fn team_news_handed(
    line: &Line,
    asks: BoardCall,
    answer: impl FnOnce(&str) -> Option<String>,
    out: &mut dyn Write,
) -> Option<()> {
    let BoardReply::TeamNews { news: Some(news), revision: Some(revision) } = line.call(asks).await.ok()? else {
        return None;
    };
    let said = answer(&news)?;
    out.write_all(said.as_bytes()).ok()?;
    out.flush().ok()?;
    line.call(BoardCall::TeamNews { told: Some(revision), compacted: false, role_given: false }).await.ok().map(drop)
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

/// `cf4 spec export --out <dir> --json`: the export's reply as `--json` prints it, with the folder
/// it was written under (`writtenTo`).
fn export_written_json(bundle: &cf_proto::SpecExportBundle, dir: &Path) -> String {
    let reply = BoardReply::NativeSpecExport { bundle: bundle.clone() };
    let mut value = serde_json::to_value(&reply).unwrap_or_default();
    value["writtenTo"] = serde_json::Value::String(dir.to_string_lossy().into_owned());
    serde_json::to_string_pretty(&value).unwrap_or_default() + "\n"
}

/// A reply as `--json` prints it. The board leaves out each task's `brief` and `result`, which
/// `cf4 task show <T-n>` gives in full: the whole board of a long project is otherwise hundreds of
/// kilobytes (`btb` #1). The person's JSON can still be read as a [`BoardReply`].
pub fn json_of(reply: &BoardReply) -> String {
    if !matches!(reply, BoardReply::Board { .. }) {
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

/// Only member JSON omits legacy memory metadata. The host and owner keep the typed reply.
fn json_for(reply: &BoardReply, member: bool) -> String {
    if !member || !matches!(reply, BoardReply::MemorySearch { .. } | BoardReply::NativeSpec { .. }) {
        return json_of(reply);
    }
    let Ok(mut value) = serde_json::to_value(reply) else {
        return String::new();
    };
    let compact_memory = |record: &mut serde_json::Value| {
        if let Some(fields) = record.as_object_mut() {
            fields.remove("basis");
            fields.remove("attempt");
        }
    };
    if let Some(hits) = value.get_mut("hits").and_then(serde_json::Value::as_array_mut) {
        for hit in hits {
            compact_memory(&mut hit["record"]);
        }
    }
    if let Some(linked) = value.pointer_mut("/spec/linkedMemory").and_then(serde_json::Value::as_array_mut) {
        for record in linked {
            compact_memory(record);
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
    async fn connect(&self, subscribe_events: bool) -> Result<(HostClient, cf_proto::HostResponse), String> {
        if let Ok((client, hello)) =
            HostClient::connect_with(&self.proxy_sock, HelloOptions::local("cf4").with_events(subscribe_events)).await
        {
            return Ok((client, hello));
        }
        let (session, info) =
            HostSession::connect_ssh(&self.ssh, HelloOptions::remote_cli("cf4").with_events(subscribe_events))
                .await
                .map_err(|e| format!("could not reach {} ({}): {e}", self.label, self.ssh_target))?;
        Ok((HostClient::from_session(session), info.to_response()))
    }
}

/// How long `cf4 --version` waits for the local host's greeting: a host that is there greets at once.
const VERSION_PROBE: std::time::Duration = std::time::Duration::from_millis(500);

/// What `cf4 --version` says: this program's version, and the version of the host on the local
/// socket when it greets within [`VERSION_PROBE`] (or that it is of another protocol). It never
/// starts a host nor reaches a remote machine, and needs neither a project nor a host.
fn versions(invocation: &Invocation, env: &Env) -> String {
    let cli = env!("CARGO_PKG_VERSION");
    let host = socket_of(invocation, env).ok().and_then(|socket| local_host_version(&socket));
    if invocation.json {
        // Named as `cf4 doctor --json` names them.
        let mut said = serde_json::json!({ "cf4_version": cli, "host_version": null });
        match host {
            Some(Ok(version)) => said["host_version"] = version.into(),
            Some(Err(other)) => said["host_other_protocol"] = other.into(),
            None => {}
        }
        return format!("{said}\n");
    }
    match host {
        Some(Ok(version)) => format!("cf4 {cli}\nhost {version}\n"),
        Some(Err(other)) => format!("cf4 {cli}\nhost of another ConsensFlow 4: {other}\n"),
        None => format!("cf4 {cli}\n"),
    }
}

/// The version the host on `socket` greets with; why it is of another protocol, when it is; and
/// none when no host greets there in time.
fn local_host_version(socket: &Path) -> Option<Result<String, String>> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
    runtime.block_on(async {
        match tokio::time::timeout(
            VERSION_PROBE,
            HostClient::connect_with(socket, HelloOptions::local("cf4 --version")),
        )
        .await
        {
            Ok(Ok((_, HostResponse::Hello { host_version, .. }))) => Some(Ok(host_version)),
            Ok(Err(cf_host::ClientError::Protocol(why))) => Some(Err(why)),
            _ => None,
        }
    })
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
    let member = env.os("CF4_MEMBER").is_some();
    let mut invocation = match args::parse_for(args, cwd, member) {
        Ok(invocation) => invocation,
        Err(why) => {
            let _ = writeln!(err, "cf4: {why}\nSee: cf4 help");
            return 2;
        }
    };
    // The board is the team member's alone: a sub-agent's command is refused here, and the host
    // hears nothing of it, its session least of all.
    let asks_the_board = !matches!(invocation.command, Command::SessionRole { .. } | Command::Help | Command::Version);
    if asks_the_board && run_by_a_sub_agent(env) {
        let _ = write!(err, "{}", render::call_failed(&sub_agent_refused(), true, invocation.json));
        return 1;
    }
    // A team member's own server, before anything that could make it another's: no default
    // socket, remote machine, project or person, no empty-pass exit before it serves, and no
    // session told at its start (`BC-04`). It serves, whatever its launch lacks. A sub-agent that
    // shares it is refused by the call (`mcp::SessionKeys`).
    if invocation.command == Command::McpMember {
        return member_mcp::serve(env, input, out);
    }
    if matches!(invocation.command, Command::SessionRole { .. }) {
        say_the_role(input, out, env, &invocation, cwd);
        return 0;
    }
    // Refuse person-only calls from members before connecting or reading a brief.
    if member {
        let refusal = match &invocation.command {
            Command::Call(call) => persons_alone(call),
            Command::SpecExport { .. } => persons_alone(&BoardCall::NativeSpecExport { slug: None }),
            _ => None,
        };
        if let Some(why) = refusal {
            let refused = catalog::CatalogError::new(catalog::CatalogError::BOARD_REFUSED, why);
            let _ = write!(err, "{}", render::call_failed(&refused, true, invocation.json));
            return 1;
        }
    }
    // Agent `cf4 desktop` requires the issued local socket and member grant, and MUST reject
    // `--machine`, `CF4_MACHINE`, and `--socket` overrides BEFORE normal CLI routing (`eval-bcu-05`).
    if invocation.command.is_desktop() {
        if invocation.machine.is_some()
            || env.text("CF4_MACHINE").is_some_and(|v| !v.trim().is_empty())
            || invocation.socket.is_some()
        {
            let refused = catalog::CatalogError::new(
                catalog::CatalogError::INVALID_ARGUMENT,
                "cf4 desktop runs strictly on this terminal's issued local host socket and refuses --machine, CF4_MACHINE, and --socket overrides",
            );
            let _ = write!(err, "{}", render::call_failed(&refused, true, invocation.json));
            return 1;
        }
        if env.path("CF4_SOCKET").is_none() || env.text("CF4_MEMBER").is_none_or(|m| m.trim().is_empty()) {
            let refused = catalog::CatalogError::new(
                catalog::CatalogError::MEMBER_CONTEXT_MISSING,
                "cf4 desktop requires an authenticated team member terminal with CF4_SOCKET and CF4_MEMBER",
            );
            let _ = write!(err, "{}", render::call_failed(&refused, true, invocation.json));
            return 1;
        }
    }
    // Binary PNG is never written to a terminal: refused before a picture is taken.
    if let Command::Png(call) = &invocation.command {
        if let Some(why) = png_output_refused(call, std::io::stdout().is_terminal()) {
            let refused = catalog::CatalogError::new(catalog::CatalogError::INVALID_ARGUMENT, why);
            let member = env.text("CF4_MEMBER").is_some();
            let _ = write!(err, "{}", render::call_failed(&refused, member, invocation.json));
            return 1;
        }
    }
    let remote_machine = invocation.machine.clone().or_else(|| env.text("CF4_MACHINE").map(str::to_owned));
    // A folder written from the person's home is under the local home only for local hosts;
    // remote `--machine` calls send raw `~` and paths untouched to the remote host (`RM-05`).
    if remote_machine.is_none() {
        if let Command::ProjectAdd { dir, .. } = &mut invocation.command {
            if let Some(path) = cf_base::paths::from_home(dir, env.user_home().as_deref()) {
                *dir = path.to_string_lossy().into_owned();
            }
        }
    }
    if invocation.command == Command::Help {
        if member {
            let help = match env.text("CF4_ROLE").and_then(cf_proto::MemberRole::from_stored_word) {
                Some(role) => cf_engine::text::render_commands_for_capabilities(
                    seat_from_env(env, role.effective()),
                    cf_engine::text::Channel::Cli,
                    browser_use_from_env(env),
                    computer_use_from_env(env),
                ),
                None => "cf4 inbox    Read your board inbox for your role and instructions.".to_owned(),
            };
            let _ = writeln!(out, "{help}");
        } else {
            let _ = write!(out, "{}", args::USAGE);
        }
        return 0;
    }
    if invocation.command == Command::Version {
        let _ = write!(out, "{}", versions(&invocation, env));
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
        Command::Board { watch: true, .. } if env.text("CF4_MEMBER").is_some() => {
            let _ = writeln!(err, "cf4: board --watch is for the person alone, from outside a team member's terminal");
            return 1;
        }
        _ => {}
    }
    let subscribe_events =
        matches!(invocation.command, Command::Board { watch: true, .. }) && env.text("CF4_MEMBER").is_none();
    // Stopping is asked of a host whatever ConsensFlow 4 it is of, so that one of another can
    // be ended and started anew; nothing else is asked of one.
    let (connected, reconnect) = if let Some(machine_name) = remote_machine.as_deref() {
        let machine = RemoteMachine::find(machine_name, env);
        match machine.and_then(|machine| Ok((runtime.block_on(machine.connect(subscribe_events))?, machine))) {
            Ok((pair, machine)) => (Ok(pair), reconnect_remote(machine, subscribe_events)),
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
            runtime
                .block_on(HostClient::connect_with(&socket, HelloOptions::local("cf4").with_events(subscribe_events)))
        };
        (connected, reconnect_local(&socket, any, subscribe_events))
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
            let role = env
                .text("CF4_ROLE")
                .and_then(cf_proto::MemberRole::from_stored_word)
                .map(cf_proto::MemberRole::effective)
                .unwrap_or(cf_proto::MemberRole::Worker);
            let has_tools = invocation.command != Command::Mcp && env.text("CF4_CHANNEL") != Some("cli");
            let instead = if has_tools {
                let browser_use = browser_use_from_env(env);
                let computer_use = computer_use_from_env(env);
                format!(
                    " Use the tools of cf-board instead: {}.",
                    catalog::tool_names_for_capabilities(seat_from_env(env, role), browser_use, computer_use)
                        .join(", ")
                )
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
    // Beside JSON or a picture, what waits is said on stderr, so that stdout stays whole; not where
    // the JSON is a failure's, which stderr is given.
    let json = invocation.json;
    let apart = json || matches!(invocation.command, Command::Png(_));
    let code = carry_out(invocation, &line, &runtime, env, cwd, input, out, err);
    let failed = code != 0;
    if let Some(waits) = render::what_waits(line.waiting.take()).filter(|_| !(json && failed)) {
        let _ = if apart || failed { write!(err, "{waits}") } else { write!(out, "{waits}") };
    }
    code
}

/// Does what `invocation` asks on `line`, its host's connection: what [`run`] ends with.
#[allow(clippy::too_many_arguments, reason = "the command, its connection and where it reads and writes")]
fn carry_out(
    invocation: Invocation,
    line: &Line,
    runtime: &tokio::runtime::Runtime,
    env: &Env,
    cwd: &Path,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    // An agent's replies are worded for an agent on the command line; the person's for the person.
    let caller_role = line.member.as_ref().map(|_| {
        env.text("CF4_ROLE")
            .and_then(cf_proto::MemberRole::from_stored_word)
            .map(cf_proto::MemberRole::effective)
            .unwrap_or(cf_proto::MemberRole::Worker)
    });
    let show = |call: &BoardCall, reply: &BoardReply| {
        if invocation.json {
            json_for(reply, line.member.is_some()) + "\n"
        } else {
            render::reply_with_spec_body(cf_engine::text::Channel::Cli, caller_role, call, reply, &invocation.spec_body)
        }
    };
    // One call, and its reply.
    let ask = |call: BoardCall, session: Option<String>| runtime.block_on(line.call_from(call, session));
    // A call that failed, as the person, a team member or `--json` is told it.
    let failed = |why: &CallError| render::call_failed(&why.tool_error(), caller_role.is_some(), invocation.json);
    match invocation.command {
        // Each was done above, with no line of cf4's own to the host.
        Command::Help
        | Command::Version
        | Command::SessionRole { .. }
        | Command::Relay
        | Command::RemoteStart { .. }
        | Command::Doctor
        | Command::McpMember => 0,
        Command::Mcp => {
            let role = env
                .text("CF4_ROLE")
                .and_then(cf_proto::MemberRole::from_stored_word)
                .map(cf_proto::MemberRole::effective)
                .unwrap_or(cf_proto::MemberRole::Worker);
            let served = mcp::Served {
                role: seat_from_env(env, role),
                session_keys: mcp::SessionKeys::of(env),
                browser_use: browser_use_from_env(env),
                computer_use: computer_use_from_env(env),
            };
            // A harness that names its session in a variable started this server in it, maybe
            // before any turn: the board hears it now, so that a first turn its provider
            // refuses before the agent calls the board is still read.
            if line.session.is_some() && line.member.is_some() {
                let _ = runtime.block_on(line.call_from(BoardCall::Started, None));
            }
            mcp::serve_typed(input, out, &served, &mut |request, session| {
                let reply = ask(request.call.clone(), session).map_err(|why| why.tool_error())?;
                tool_output(role, &request, reply, line.waiting.take())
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
                    let _ = write!(err, "{}", failed(&why));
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
                    let _ = write!(err, "{}", failed(&why));
                    1
                }
            }
        }
        Command::MessagesFull => {
            let call = BoardCall::LogPage {
                task_id: None,
                before_id: None,
                limit: None,
                find: None,
                compact: false,
                message_id: None,
            };
            // A page's failure as the host gave it; the paging's own (a host that pages badly) in
            // `read_whole_log`'s fixed words, which name no id as the host gave it.
            let mut page_failed = None;
            let whole = read_whole_log(|page| {
                runtime.block_on(line.call_from(page, None)).map_err(|why| {
                    let said = why.message().to_owned();
                    page_failed = Some(why);
                    said
                })
            })
            .map_err(|said| page_failed.take().unwrap_or_else(|| CallError::transport(TransportKind::Protocol, said)));
            match whole {
                Ok(reply) if not_done(&reply) => {
                    let _ = write!(err, "{}", show(&call, &reply));
                    1
                }
                Ok(reply) => {
                    let _ = write!(out, "{}", show(&call, &reply));
                    0
                }
                Err(why) => {
                    let _ = write!(err, "{}", failed(&why));
                    1
                }
            }
        }
        Command::ProjectAdd { dir, name, new_project, harness, model, effort, chief_name, chief_args } => {
            let req = ProjectAddArgs { dir, name, new_project, harness, model, effort, chief_name, chief_args };
            match run_project_add(req, |call| ask(call, None)) {
                Ok((call, reply)) if not_done(&reply) => {
                    let _ = write!(err, "{}", show(&call, &reply));
                    1
                }
                Ok((call, reply)) => {
                    let _ = write!(out, "{}", show(&call, &reply));
                    0
                }
                Err(why) => {
                    let _ = write!(err, "{}", failed(&why));
                    1
                }
            }
        }
        Command::SpecExport { ref slug, ref dir } => {
            let call = BoardCall::NativeSpecExport { slug: slug.clone() };
            match ask(call.clone(), None) {
                Ok(BoardReply::NativeSpecExport { bundle }) => {
                    let dir = cwd.join(dir);
                    if let Err(why) = specs_cmd::write_export(&bundle, &dir) {
                        let not_written = catalog::CatalogError::new(catalog::CatalogError::EXPORT_NOT_WRITTEN, why);
                        let _ = write!(
                            err,
                            "{}",
                            render::call_failed(&not_written, caller_role.is_some(), invocation.json)
                        );
                        return 1;
                    }
                    let shown = if invocation.json {
                        export_written_json(&bundle, &dir)
                    } else {
                        specs_cmd::render_spec_export_written(&bundle, &dir)
                    };
                    let _ = write!(out, "{shown}");
                    0
                }
                // Anything but a bundle is said as it came, and nothing is written.
                Ok(reply) => {
                    let _ = write!(err, "{}", show(&call, &reply));
                    1
                }
                Err(why) => {
                    let _ = write!(err, "{}", failed(&why));
                    1
                }
            }
        }
        // Sent in turn; the first that fails stops the rest, and says what was applied before it.
        Command::SpecBatch { ref calls } => {
            let mut last = None;
            for (applied, call) in calls.iter().enumerate() {
                match ask(call.clone(), None) {
                    Ok(reply) => last = Some(reply),
                    Err(why) => {
                        let mut stopped = why.tool_error();
                        stopped.message = specs_cmd::batch_stopped(calls, applied, &stopped.message);
                        let _ =
                            write!(err, "{}", render::call_failed(&stopped, caller_role.is_some(), invocation.json));
                        return 1;
                    }
                }
            }
            let shown = match &last {
                Some(BoardReply::NativeSpec { spec }) if !invocation.json => specs_cmd::render_spec_change(calls, spec),
                Some(reply) => show(&calls[calls.len() - 1], reply),
                None => String::new(),
            };
            let _ = write!(out, "{shown}");
            0
        }
        // The picture's PNG bytes to stdout, checked to be one (never to a terminal: refused above),
        // what it shows to stderr; anything else as any reply is said, with no image bytes.
        Command::Png(call) => match ask(call.clone(), None) {
            Ok(reply) if !not_done(&reply) => match png_of(&reply) {
                Ok((png, receipt)) => {
                    if out.write_all(&png).and_then(|()| out.flush()).is_err() {
                        let _ = writeln!(err, "cf4: the PNG could not be written");
                        return 1;
                    }
                    let _ = write!(err, "{receipt}");
                    0
                }
                Err(why) => {
                    let unread = catalog::CatalogError::new(catalog::CatalogError::BOARD_FAILED, why);
                    let _ = write!(err, "{}", render::call_failed(&unread, caller_role.is_some(), false));
                    1
                }
            },
            Ok(reply) => {
                let _ = write!(err, "{}", show(&call, &reply));
                1
            }
            Err(why) => {
                let _ = write!(err, "{}", failed(&why));
                1
            }
        },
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
                let _ = write!(err, "{}", failed(&why));
                1
            }
        },
        Command::Board { watch, tasks } => {
            let mut events = line.client().subscribe();
            let mut last = String::new();
            let call = BoardCall::Show { tasks };
            loop {
                match runtime.block_on(line.call(call.clone())) {
                    Ok(reply) => {
                        let text = show(&call, &reply);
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
                        let _ = write!(err, "{}", failed(&why));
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
#[path = "lib_tests.rs"]
mod tests;
