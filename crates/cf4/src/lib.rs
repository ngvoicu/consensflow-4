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
use cf_proto::{BoardCall, BoardReply, HostEvent, HostRequest, HostResponse, TaskOutcome};

pub mod args;
pub mod browser_cmd;
pub mod catalog;
mod consensus_cmd;
pub mod demo;
pub mod desktop_cmd;
pub mod doctor;
pub mod mcp;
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

/// What capabilities a call needs a host to advertise beyond its protocol.
///
/// A call can require multiple capabilities. For example, a `TaskFinish` with both a non-success
/// `outcome` and an attached `memory` contribution needs both
/// `task-outcomes` and `project-memory`. Each required capability is verified before sending
/// (for both read-only and durable calls) and again after reconnect before replay. `by_member`: a team
/// member calls, not the person.
fn needs_of(call: &BoardCall, by_member: bool) -> Vec<Need> {
    let mut needs = Vec::new();
    let project_memory = || Need {
        capability: cf_proto::PROJECT_MEMORY_CAPABILITY,
        refused: "this host does not support project memory (it is of a ConsensFlow from before project memory): \
                  nothing was sent. Update ConsensFlow and restart its host, then try again",
        refused_again: "it was reached again, but no longer supports project memory: nothing was sent again, and \
                        whether the first try was done is not known (see cf4 memory search). Update ConsensFlow \
                        and restart its host before trying again",
    };
    let task_outcomes = || Need {
        capability: "task-outcomes",
        refused: "this host does not record partial or blocked task outcomes (it is of a ConsensFlow from \
                  before task outcomes): nothing was sent. Update ConsensFlow and restart its host, then \
                  try again",
        refused_again: "it was reached again, but no longer records partial or blocked task outcomes: nothing \
                        was sent again, and whether the first try was done is not known (see cf4 board). \
                        Update ConsensFlow and restart its host before trying again",
    };
    let task_checks = || Need {
        capability: cf_proto::TASK_CHECKS_CAPABILITY,
        refused: "this host does not support task checks or blind tasks (it is of a ConsensFlow from before \
                  them): nothing was sent. Update ConsensFlow and restart its host, then try again",
        refused_again: "it was reached again, but no longer supports task checks or blind tasks: nothing was \
                        sent again, and whether the first try was done is not known (see cf4 board). Update \
                        ConsensFlow and restart its host before trying again",
    };
    let native_specs = || Need {
        capability: cf_proto::NATIVE_SPECS_CAPABILITY,
        refused: "this host does not support native specs (it is of a ConsensFlow from before native specs): \
                  nothing was sent. Update ConsensFlow and restart its host, then try again",
        refused_again: "it was reached again, but no longer supports native specs: nothing was sent again, and \
                        whether the first try was done is not known. Update ConsensFlow and restart its host \
                        before trying again",
    };
    let browser_use = || Need {
        capability: cf_proto::BROWSER_USE_CAPABILITY,
        refused: "this host does not support CF4 browser use (it is of a ConsensFlow from before browser use): \
                  nothing was sent. Update ConsensFlow and restart its host, then try again",
        refused_again: "it was reached again, but no longer supports CF4 browser use: nothing was sent again. \
                        Update ConsensFlow and restart its host before trying again",
    };
    let computer_use = || Need {
        capability: cf_proto::COMPUTER_USE_CAPABILITY,
        refused: "this host does not support CF4 computer use (it is of a ConsensFlow from before computer use): \
                  nothing was sent. Update ConsensFlow and restart its host, then try again",
        refused_again: "it was reached again, but no longer supports CF4 computer use: nothing was sent again. \
                        Update ConsensFlow and restart its host before trying again",
    };
    // An older host would refuse an action it does not know, or read an inspection without its
    // root or surface and inspect the wrong scope: neither is sent to it (`T-1929` §4.1).
    let computer_use_v2 = || Need {
        capability: cf_proto::COMPUTER_USE_EXTENDED_CAPABILITY,
        refused: "this host's computer use does not take this desktop action (it is of a ConsensFlow from before \
                  Computer Use v2): nothing was sent. Update ConsensFlow and restart its host, then try again",
        refused_again: "it was reached again, but its computer use no longer takes this desktop action (Computer \
                        Use v2): nothing was sent again. Update ConsensFlow and restart its host before trying \
                        again",
    };
    match call {
        BoardCall::ProjectArchive | BoardCall::ProjectRestore => needs.push(Need {
            capability: cf_proto::host::PROJECT_ARCHIVE_CAPABILITY,
            refused: "this host does not archive projects (it is of a ConsensFlow from before archiving): nothing \
                      was sent. Update ConsensFlow and restart its host, then try again",
            refused_again: "it was reached again, but no longer archives projects: nothing was sent again, and \
                            whether the first try was done is not known (see cf4 project list). Update \
                            ConsensFlow and restart its host before trying again",
        }),
        // Any host gives a thread a name of its own.
        BoardCall::ProjectThreadStart { .. } | BoardCall::ProjectRename { workspace: true, .. } => needs.push(Need {
            capability: cf_proto::PROJECT_THREADS_CAPABILITY,
            refused: "this host does not support project threads (it is of a ConsensFlow from before them): nothing \
                      was sent. Update ConsensFlow and restart its host, then try again",
            refused_again: "it was reached again, but no longer supports project threads: nothing was sent again, \
                            and whether the first try was done is not known (see cf4 project list). Update \
                            ConsensFlow and restart its host before trying again",
        }),
        BoardCall::MessageRevise { .. } | BoardCall::MessageApprove { reviewed: Some(_), .. } => needs.push(Need {
            capability: "message-revise",
            refused:
                "this host does not take revised drafts (it is of a ConsensFlow from before them): nothing was sent",
            refused_again: "it was reached again, but no longer takes revised drafts: nothing was sent again, and \
                            whether the first try was done is not known (see cf4 board)",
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
        BoardCall::MemorySearch { .. } | BoardCall::MemorySave { .. } | BoardCall::MemoryWithdraw { .. } => {
            needs.push(project_memory());
        }
        BoardCall::TaskFinish { outcome, memory, .. } => {
            if matches!(outcome, Some(TaskOutcome::Partial | TaskOutcome::Blocked)) {
                needs.push(task_outcomes());
            }
            if memory.is_some() {
                needs.push(project_memory());
            }
        }
        BoardCall::TaskAccept { outcome: Some(TaskOutcome::Partial | TaskOutcome::Blocked), .. } => {
            needs.push(task_outcomes());
        }
        BoardCall::TaskNew { checks, specs, blind, .. } => {
            if checks.is_some() || *blind {
                needs.push(task_checks());
            }
            if specs.is_some() {
                needs.push(Need {
                    capability: cf_proto::TASK_SPEC_LINKS_CAPABILITY,
                    refused: "this host does not support task spec links at creation: nothing was sent. \
                              Update ConsensFlow and restart its host, then try again",
                    refused_again: "the host no longer supports task spec links at creation: nothing was sent again, \
                                    and whether the first try was done is not known (see cf4 board). Update \
                                    ConsensFlow and restart its host before trying again",
                });
            }
        }
        BoardCall::TaskEdit { checks: Some(_), .. } => {
            needs.push(task_checks());
        }
        BoardCall::NativeSpecList { .. }
        | BoardCall::NativeSpecGet { .. }
        | BoardCall::NativeSpecExport { .. }
        | BoardCall::NativeSpecCreate { .. }
        | BoardCall::NativeSpecUpdate { .. }
        | BoardCall::NativeSpecSetStatus { .. }
        | BoardCall::NativeSpecCriterionAccept { .. }
        | BoardCall::NativeSpecLinkTask { .. }
        | BoardCall::NativeSpecUnlinkTask { .. }
        | BoardCall::NativeSpecLinkMemory { .. }
        | BoardCall::NativeSpecUnlinkMemory { .. } => {
            needs.push(native_specs());
        }
        BoardCall::BrowserRun { .. } | BoardCall::BrowserDiagnose { .. } => {
            needs.push(browser_use());
        }
        BoardCall::DesktopRun { op } if op.needs_extended_capability() => {
            needs.push(computer_use());
            needs.push(computer_use_v2());
        }
        BoardCall::DesktopRun { .. } | BoardCall::DesktopStatus | BoardCall::DesktopDone => {
            needs.push(computer_use());
        }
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
mod tests {
    use cf_proto::{BoardView, MemberRole, ProjectView, TaskState, TaskView, Tier};

    use super::*;

    #[test]
    fn claude_quota_hooks_are_private_bounded_and_silent() {
        let tmp = tempfile::tempdir().unwrap();
        let status = tmp.path().join("statusline-quota.json");
        let failure = tmp.path().join("stop-failure.json");
        let mut env = Env::from_pairs([
            ("CF4_QUOTA_SIDECAR", status.as_os_str()),
            ("CF4_STOP_FAILURE_SIDECAR", failure.as_os_str()),
        ]);
        let profile = "claude:sub:0123456789abcdef";
        env.set("CF4_CLAUDE_SCOPE_KEY", profile);
        #[cfg(unix)]
        env.set(cf_harness::claude::USER_STATUSLINE_CMD, "printf 'line: '; cat; printf 'ignored' >&2");
        let invoke = |mode: &str, data: &[u8]| {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = run(
                &["session-role".into(), mode.into()],
                &env,
                tmp.path(),
                &mut std::io::Cursor::new(data),
                &mut out,
                &mut err,
            );
            assert_eq!(code, 0);
            assert!(err.is_empty());
            out
        };
        let input = br#"{"rate_limits":{"five_hour":{"used_percentage":93}},"prompt":"private!"}"#;
        let output = invoke("--status-line", input);
        #[cfg(unix)]
        assert_eq!(output, [b"line: ".as_slice(), input].concat());
        #[cfg(windows)]
        assert!(output.is_empty());
        let saved = std::fs::read_to_string(&status).unwrap();
        let row: serde_json::Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(row["scope_key"], profile);
        assert_eq!(row["windows"][0]["usedPct"], 93.0);
        assert_eq!(row.as_object().unwrap().len(), 6);
        assert!(!saved.contains("private!"));
        let event = br#"{"hook_event_name":"StopFailure","error_type":"rate_limit","error_message":"You've hit your weekly limit |private!"}"#;
        assert!(invoke("--stop-failure", event).is_empty());
        let saved = std::fs::read_to_string(&failure).unwrap();
        let row: serde_json::Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(row["refused"], "usage");
        assert_eq!(row.as_object().unwrap().len(), 4);
        assert!(!saved.contains("private!"));
        #[cfg(unix)]
        for file in [&status, &failure] {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        for (mode, file, n) in [("--status-line", status, 256), ("--stop-failure", failure, 64)] {
            std::fs::remove_file(&file).unwrap();
            assert!(invoke(mode, &vec![b' '; n * 1024 + 1]).is_empty());
            assert!(!file.exists());
        }
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }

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
        // What the Consensus Group writes, as its guidance tells a terminal without the tools to.
        let (round, body) = (Some(2), || "The person's edit.".to_owned());
        for (line, call) in [
            (vec!["reply", "--round", "2"], BoardCall::ConsensusReply { round, body: body() }),
            (vec!["clarify", "--round", "2"], BoardCall::ConsensusClarify { round, body: body() }),
            (vec!["amend", "--round", "2"], BoardCall::ConsensusAmend { round, body: body() }),
            (vec!["close", "--round", "2"], BoardCall::ConsensusClose { round, synthesis: Some(body()) }),
        ] {
            let with = |source: &[&'static str]| [&["consensus"], line.as_slice(), source].concat();
            assert_eq!(read(&with(&["-"]), "The person's edit.\n").unwrap(), call);
            assert_eq!(read(&with(&["--file", "edit.txt"]), "").unwrap(), call);
            assert!(read(&with(&["-"]), "\n").unwrap_err().contains("empty"), "{line:?}");
        }
        let draft = "routine draft --name N --members c1 --days mon --times 09:00 --timezone UTC";
        for (source, stdin) in [(["--prompt", "-"], "The person's edit.\n"), (["--file", "edit.txt"], "")] {
            let line: Vec<&str> = draft.split(' ').chain(source).collect();
            let BoardCall::RoutineDraft { routine } = read(&line, stdin).unwrap() else { panic!("not a draft") };
            assert_eq!(routine.prompt, "The person's edit.");
        }
        let empty: Vec<&str> = draft.split(' ').chain(["--prompt", "-"]).collect();
        assert!(read(&empty, "\n").unwrap_err().contains("the prompt is empty"));
        let BoardCall::ConsensusAsk { question, .. } = read(&["consensus", "ask", "-"], "Which store?\n").unwrap()
        else {
            panic!("not an ask")
        };
        assert_eq!(question.as_deref(), Some("Which store?"));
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
            truncated: false,
        }
    }

    /// A host's log of `m-1`..`m-<count>`, paged `size` at a time as `Board::log_page` pages it.
    fn paged_host(count: i64, size: usize) -> impl FnMut(BoardCall) -> Result<BoardReply, String> {
        move |call| {
            let BoardCall::LogPage { task_id: None, before_id, limit: None, find: None, .. } = call else {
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
        // An id that is no message's: refused in fixed words, naming no id as the host gave it
        // (`BC-01`); one that reads back is named as made anew from its number.
        for id in ["x", "rg-SECRET /Users/someone/board.db", "m-1\u{1b}[2J"] {
            let odd = read_whole_log(|_| {
                Ok(BoardReply::LogPage {
                    messages: vec![cf_proto::MessageView { id: id.to_owned(), ..message(1) }],
                    has_more: true,
                })
            })
            .unwrap_err();
            assert_eq!(odd, "the host gave a message id cf4 cannot read back from; the log was not read whole");
        }
        let mut pages =
            vec![vec![message(10)], vec![cf_proto::MessageView { id: " M-0011 ".to_owned(), ..message(1) }]]
                .into_iter();
        let forward = read_whole_log(|_| Ok(BoardReply::LogPage { messages: pages.next().unwrap(), has_more: true }));
        assert_eq!(
            forward.unwrap_err(),
            "the host's page before m-10 began at m-11, which is not older; the log was not read whole"
        );
        // Another reply, or a refusal: given back as it is.
        assert!(read_whole_log(|_| Ok(BoardReply::Heard)).unwrap_err().contains("something else"));
        assert_eq!(read_whole_log(|_| Err("not allowed".to_owned())).unwrap_err(), "not allowed");
    }

    #[test]
    fn a_call_that_changes_the_board_carries_an_op_id_and_one_that_only_looks_does_not() {
        let name = || "w1".to_owned();
        let changes = [
            BoardCall::ProjectThreadStart { name: name(), description: None, fork: false },
            BoardCall::ProjectRename { name: name(), workspace: false },
            BoardCall::ProjectDescribe { description: "Mine".to_owned() },
            BoardCall::ProjectRemove,
            BoardCall::SpecsSet { on: true, folder: None, variant: None },
            BoardCall::ProjectSpecsSet { on: None, folder: None, variant: None },
            BoardCall::GlobalRulesSet { all: Some(String::new()), roles: Vec::new(), consensus_coordinator: None },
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
            BoardCall::MemberRetry { name: name(), key: cf_proto::RetryKey { incident: 1, version: 1 } },
            BoardCall::MemberVerifyAccess { name: name(), key: cf_proto::RetryKey { incident: 1, version: 1 } },
            BoardCall::MemberRetrySchedule {
                name: name(),
                key: cf_proto::RetryKey { incident: 1, version: 1 },
                at_ms: None,
            },
            BoardCall::MemberRetryCancel { name: name(), key: cf_proto::RetryKey { incident: 1, version: 1 } },
            BoardCall::ProjectRetryQuota,
            BoardCall::TaskAssign { task_id: "T-1".to_owned(), member: None, role: None, tier: Some(Tier::Light) },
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
            BoardCall::Show { tasks: None },
            BoardCall::LogPage {
                task_id: None,
                before_id: None,
                limit: None,
                find: None,
                compact: false,
                message_id: None,
            },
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
        /// Answers with this error code and these words.
        Errs {
            code: &'static str,
            message: &'static str,
        },
        /// Answers with something that is not the board's reply.
        Pongs,
        /// Answers an ask for team news with this news, under the revision `r-1`; any other call
        /// with no news.
        News {
            news: &'static str,
        },
        /// As `News`, and gives this role brief to whoever asks for it.
        #[cfg(unix)]
        Briefs {
            brief: &'static str,
            news: &'static str,
        },
        /// Answers the hook between tool calls that this many messages wait, and says it beside any
        /// other call's reply: for an action of the browser's, that it was not done.
        #[cfg(unix)]
        Waits {
            count: u32,
        },
        /// Greets, and answers no call.
        #[cfg(unix)]
        Hangs,
        /// Answers with a page of the log whose one message has this id, older ones remaining.
        /// Only the socket tests use it, and they run on Unix alone.
        #[cfg(unix)]
        Pages {
            id: &'static str,
        },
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
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        tokio::spawn(serve_made_up(theirs, does, host_id, boot_id, advertises, heard));
        let (session, hello) =
            HostSession::from_stream(ours, HelloOptions::local("cf4-test")).await.map_err(|e| e.to_string())?;
        Ok((HostClient::from_session(session), capabilities_of(&hello.to_response())))
    }

    /// A made-up host's side of one connection `theirs`.
    async fn serve_made_up<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + 'static>(
        theirs: S,
        does: Does,
        host_id: &'static str,
        boot_id: &'static str,
        advertises: &'static [&'static str],
        heard: tokio::sync::mpsc::UnboundedSender<HostRequest>,
    ) {
        use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
        let (read, mut write) = tokio::io::split(theirs);
        let mut lines = tokio::io::BufReader::new(read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let Some(frame) = made_up_answer(&line, does, host_id, boot_id, advertises, &heard) else {
                return;
            };
            if write.write_all(frame.as_bytes()).await.is_err() {
                return;
            }
        }
    }

    /// A made-up host's answer to the frame `line`, as a line to write; none where it closes
    /// the connection.
    fn made_up_answer(
        line: &str,
        does: Does,
        host_id: &'static str,
        boot_id: &'static str,
        advertises: &'static [&'static str],
        heard: &tokio::sync::mpsc::UnboundedSender<HostRequest>,
    ) -> Option<String> {
        let Ok(cf_host::server::WireFrame::Request { id, req }) = serde_json::from_str(line) else {
            return None;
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
                let asks_news = matches!(&req, HostRequest::Board { call: BoardCall::TeamNews { told: None, .. }, .. });
                #[cfg(unix)]
                let asks_role = matches!(&req, HostRequest::Board { call: BoardCall::RoleBrief, .. });
                #[cfg(unix)]
                let mid_turn = matches!(&req, HostRequest::Board { call: BoardCall::MidTurnCheck, .. });
                #[cfg(unix)]
                let browses = matches!(&req, HostRequest::Board { call: BoardCall::BrowserRun { .. }, .. });
                let _ = heard.send(req);
                match does {
                    Does::Drops => return None,
                    Does::Refuses => {
                        HostResponse::Error { code: "refused".to_owned(), message: "not yours".to_owned() }
                    }
                    Does::Answers => HostResponse::Board { reply: Box::new(BoardReply::Heard), waiting: 0 },
                    Does::Errs { code, message } => {
                        HostResponse::Error { code: code.to_owned(), message: message.to_owned() }
                    }
                    Does::Pongs => HostResponse::Pong,
                    Does::News { news } => HostResponse::Board {
                        reply: Box::new(BoardReply::TeamNews {
                            news: asks_news.then(|| news.to_owned()),
                            revision: asks_news.then(|| "r-1".to_owned()),
                        }),
                        waiting: 0,
                    },
                    #[cfg(unix)]
                    Does::Briefs { brief, .. } if asks_role => HostResponse::Board {
                        reply: Box::new(BoardReply::RoleBrief { brief: brief.to_owned(), revision: 1 }),
                        waiting: 0,
                    },
                    #[cfg(unix)]
                    Does::Briefs { news, .. } => HostResponse::Board {
                        reply: Box::new(BoardReply::TeamNews {
                            news: asks_news.then(|| news.to_owned()),
                            revision: asks_news.then(|| "r-1".to_owned()),
                        }),
                        waiting: 0,
                    },
                    #[cfg(unix)]
                    Does::Waits { count } if mid_turn => {
                        HostResponse::Board { reply: Box::new(BoardReply::MidTurn { count }), waiting: 0 }
                    }
                    #[cfg(unix)]
                    Does::Waits { count } => {
                        let reply = if browses {
                            BoardReply::BrowserAction { result: cf_proto::BrowserActionResult::default() }
                        } else {
                            BoardReply::Heard
                        };
                        HostResponse::Board { reply: Box::new(reply), waiting: count }
                    }
                    // An empty line, which a client passes over.
                    #[cfg(unix)]
                    Does::Hangs => return Some("\n".to_owned()),
                    #[cfg(unix)]
                    Does::Pages { id } => HostResponse::Board {
                        reply: Box::new(BoardReply::LogPage {
                            messages: vec![cf_proto::MessageView { id: id.to_owned(), ..message(1) }],
                            has_more: true,
                        }),
                        waiting: 0,
                    },
                }
            }
            other => HostResponse::Error { code: "unknown".to_owned(), message: format!("{other:?}") },
        };
        Some(serde_json::to_string(&cf_host::server::WireFrame::Response { id, res }).unwrap() + "\n")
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
            let made = made_up_host_advertising(then, next_host, next_boot, then_advertises, tell.clone());
            Box::pin(async move {
                made.await.map_err(|_| CallError::transport(TransportKind::Unavailable, "no made-up host"))
            })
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

    /// The draft refusals keep their words, word for word, beside the other capabilities'.
    #[tokio::test]
    async fn a_host_from_before_revised_drafts_is_told_of_in_the_same_words() {
        let (mut line, _, _) = line_advertising((Does::Answers, &[]), (Does::Answers, &[])).await;
        line.member = None;
        assert_eq!(
            within(&line, approve(Some(1))).await.unwrap_err(),
            "this host does not take revised drafts (it is of a ConsensFlow from before them): nothing was sent"
        );
        let (mut line, _, _) =
            line_between((Does::Drops, "h1", "b1", &["message-revise"]), (Does::Answers, "h1", "b2", &[])).await;
        line.member = None;
        assert_eq!(
            within(&line, approve(Some(1))).await.unwrap_err(),
            format!(
                "the host did not answer: {}; it was reached again, but no longer takes revised drafts: nothing was \
                 sent again, and whether the first try was done is not known (see cf4 board)",
                cf_host::ClientError::Closed
            )
        );
    }

    fn finish(outcome: Option<TaskOutcome>) -> BoardCall {
        BoardCall::TaskFinish { task_id: Some("T-1".to_owned()), result: "Summary.".to_owned(), outcome, memory: None }
    }

    fn accept(outcome: Option<TaskOutcome>) -> BoardCall {
        BoardCall::TaskAccept { task_id: "T-1".to_owned(), outcome }
    }

    /// `T-1155`: partial/blocked outcomes on `TaskFinish` and `TaskAccept` go only
    /// to a host advertising `task-outcomes`: an `alpha.31` host would silently drop `outcome` and
    /// record a success. Plain (omitted) and explicit `success` outcomes stay compatible with
    /// older hosts.
    #[tokio::test]
    async fn a_non_success_task_outcome_goes_only_to_a_host_that_records_them() {
        let (line, _, mut heard) = line_advertising((Does::Answers, &["message-revise"]), (Does::Answers, &[])).await;
        for call in [
            finish(Some(TaskOutcome::Partial)),
            finish(Some(TaskOutcome::Blocked)),
            accept(Some(TaskOutcome::Partial)),
            accept(Some(TaskOutcome::Blocked)),
        ] {
            let failed = within_typed(&line, call.clone()).await.unwrap_err();
            assert_eq!(failed.code(), "HOST_UNSUPPORTED", "{call:?}");
            let msg = failed.message();
            assert!(
                msg.contains("does not record partial or blocked task outcomes")
                    && msg.contains("nothing was sent")
                    && msg.contains("Update ConsensFlow and restart its host"),
                "{call:?}: {msg}"
            );
        }
        assert!(all(&mut heard).is_empty(), "old host must receive no frame for partial/blocked outcomes");

        // Plain (omitted) and explicit `success` still go through to an older host.
        for call in [finish(None), finish(Some(TaskOutcome::Success)), accept(None), accept(Some(TaskOutcome::Success))]
        {
            assert_eq!(within(&line, call.clone()).await, Ok(BoardReply::Heard), "{call:?}");
            assert!(
                matches!(&all(&mut heard)[..], [HostRequest::Board { call: sent, op_id: Some(_), .. }] if *sent == call)
            );
        }

        // Supporting host accepts all non-success outcome calls.
        let (line, _, mut heard) = line_advertising((Does::Answers, &["task-outcomes"]), (Does::Answers, &[])).await;
        for call in [finish(Some(TaskOutcome::Blocked)), accept(Some(TaskOutcome::Partial))] {
            assert_eq!(within(&line, call.clone()).await, Ok(BoardReply::Heard), "{call:?}");
            assert!(
                matches!(&all(&mut heard)[..], [HostRequest::Board { call: sent, op_id: Some(_), .. }] if *sent == call)
            );
        }
    }

    /// Closed under, a partial/blocked outcome call is sent once more, keeping its `op_id`, only
    /// when the reconnected host still advertises `task-outcomes`: if it no longer does, nothing
    /// is sent again and the caller is told the first try's outcome is not known, while plain and
    /// `success` calls still go through.
    #[tokio::test]
    async fn a_non_success_task_outcome_after_a_lost_reply_goes_again_only_to_a_host_that_records_them() {
        let (line, made, mut heard) = line_between(
            (Does::Drops, "h1", "b1", &["task-outcomes"]),
            (Does::Answers, "h1", "b2", &["task-outcomes"]),
        )
        .await;
        assert_eq!(within(&line, finish(Some(TaskOutcome::Blocked))).await, Ok(BoardReply::Heard));
        assert_eq!(made.get(), 1);
        let asked = all(&mut heard);
        assert!(matches!(&asked[..], [HostRequest::Board { op_id: Some(_), .. }, _]), "{asked:?}");
        assert_eq!(asked[0], asked[1]);

        let (line, made, mut heard) =
            line_between((Does::Drops, "h1", "b1", &["task-outcomes"]), (Does::Answers, "h1", "b2", &[])).await;
        let failed = within_typed(&line, accept(Some(TaskOutcome::Partial))).await.unwrap_err();
        assert_eq!(failed.code(), "HOST_UNSUPPORTED");
        let msg = failed.message();
        assert!(
            msg.contains("no longer records partial or blocked task outcomes")
                && msg.contains("is not known (see cf4 board)")
                && msg.contains("Update ConsensFlow and restart its host"),
            "{msg}"
        );
        assert_eq!(made.get(), 1);
        assert_eq!(all(&mut heard).len(), 1);
        // Subsequent non-success call on that downgraded line is refused locally; plain/success still goes.
        assert!(within(&line, accept(Some(TaskOutcome::Blocked))).await.unwrap_err().contains("nothing was sent"));
        assert!(all(&mut heard).is_empty());
        assert_eq!(within(&line, finish(None)).await, Ok(BoardReply::Heard));
        assert!(matches!(&all(&mut heard)[..], [HostRequest::Board { call, .. }] if *call == finish(None)));
        assert_eq!(within(&line, finish(Some(TaskOutcome::Success))).await, Ok(BoardReply::Heard));
        assert!(
            matches!(&all(&mut heard)[..], [HostRequest::Board { call, .. }] if *call == finish(Some(TaskOutcome::Success)))
        );
    }

    /// Rounds are searched only by a host that can: one from before is sent nothing, and lists them.
    #[tokio::test]
    async fn rounds_are_searched_only_by_a_host_that_can() {
        let search = BoardCall::ConsensusSearch { query: Some("SQLite".to_owned()), before: None, limit: None };
        let (line, _, mut heard) = line_advertising((Does::Answers, &["consensus-group"]), (Does::Answers, &[])).await;
        let failed = within_typed(&line, search.clone()).await.unwrap_err();
        assert_eq!(failed.code(), "HOST_UNSUPPORTED");
        assert!(failed.message().contains("nothing was sent. List every round instead"), "{}", failed.message());
        assert!(all(&mut heard).is_empty());
        assert_eq!(within(&line, BoardCall::ConsensusList).await, Ok(BoardReply::Heard));

        let (line, _, _) = line_advertising((Does::Answers, &["consensus-search"]), (Does::Answers, &[])).await;
        assert_eq!(within(&line, search).await, Ok(BoardReply::Heard));
    }

    /// A host from before routines is sent none of their calls.
    #[tokio::test]
    async fn routines_are_asked_only_of_a_host_that_has_them() {
        let calls = [
            BoardCall::RoutineList,
            BoardCall::RoutineRunNow { id: 1 },
            BoardCall::RoutineSetEnabled { id: 1, enabled: true },
        ];
        let (mut line, _, mut heard) =
            line_advertising((Does::Answers, &["consensus-group"]), (Does::Answers, &[])).await;
        line.member = None;
        for call in calls.clone() {
            let failed = within_typed(&line, call).await.unwrap_err();
            assert_eq!(failed.code(), "HOST_UNSUPPORTED");
            assert!(failed.message().contains("does not support routines"), "{}", failed.message());
        }
        assert!(all(&mut heard).is_empty());

        let (mut line, _, _) = line_advertising((Does::Answers, &["routines"]), (Does::Answers, &[])).await;
        line.member = None;
        for call in calls {
            assert_eq!(within(&line, call).await, Ok(BoardReply::Heard));
        }
    }

    /// A host of routines from before drafts lists them for the person alone: a Counsel's call is not sent
    /// to it. A draft goes again after a lost reply only to the same host, which still takes drafts.
    #[tokio::test]
    async fn a_counsels_routine_calls_go_only_to_a_host_that_takes_drafts() {
        let schedule =
            cf_proto::RoutineSchedule { days: Vec::new(), times: Vec::new(), timezone: "Europe/Bucharest".to_owned() };
        let draft = routines_cmd::draft("Morning".to_owned(), "What?".to_owned(), Vec::new(), false, schedule, None);
        // Each line is a member's.
        let (line, _, mut heard) = line_advertising((Does::Answers, &["routines"]), (Does::Answers, &[])).await;
        for (call, says) in
            [(BoardCall::RoutineList, "does not list routines for a Counsel"), (draft.clone(), "take routine drafts")]
        {
            let failed = within_typed(&line, call).await.unwrap_err();
            assert_eq!(failed.code(), "HOST_UNSUPPORTED");
            assert!(failed.message().contains(says) && failed.message().contains("nothing was sent"), "{failed}");
        }
        assert!(all(&mut heard).is_empty());

        let able: &[&str] = &["routines", "routine-draft"];
        let (line, _, _) = line_advertising((Does::Answers, able), (Does::Answers, &[])).await;
        for call in [BoardCall::RoutineList, draft.clone()] {
            assert_eq!(within(&line, call).await, Ok(BoardReply::Heard));
        }

        for (host, again, sent) in [("h1", able, 2), ("h2", able, 1), ("h1", &["routines"][..], 1)] {
            let (line, _, mut heard) =
                line_between((Does::Drops, "h1", "b1", able), (Does::Answers, host, "b2", again)).await;
            let answered = within(&line, draft.clone()).await;
            assert_eq!((answered.is_ok(), all(&mut heard).len()), (sent == 2, sent), "{host} {again:?}: {answered:?}");
        }
    }

    /// A routine on demand is drafted and saved only on a host that takes one, which an older host with
    /// routines and drafts is not; there, one with a schedule is.
    #[tokio::test]
    async fn a_routine_on_demand_goes_only_to_a_host_that_takes_one() {
        use cf_proto::{RoutineSchedule, RoutineWeekday};
        let drafts = |schedule| {
            routines_cmd::draft("Audit".to_owned(), "What?".to_owned(), vec!["c1".to_owned()], false, schedule, None)
        };
        let saves = |schedule| {
            let BoardCall::RoutineDraft { routine } = drafts(schedule) else { panic!("not a draft") };
            BoardCall::RoutineSave { id: None, routine }
        };
        let monday = RoutineSchedule {
            days: vec![RoutineWeekday::Monday],
            times: vec!["09:00".to_owned()],
            timezone: "UTC".to_owned(),
        };
        let older: &[&str] = &["routines", "routine-draft"];
        let able: &[&str] = &["routines", "routine-draft", "routine-on-demand"];
        // A draft is a member's, and a save the person's.
        for (call, by_member) in
            [(drafts(RoutineSchedule::on_demand()), true), (saves(RoutineSchedule::on_demand()), false)]
        {
            let lines = |able| async move {
                let (mut line, _, heard) = line_advertising((Does::Answers, able), (Does::Answers, &[])).await;
                if !by_member {
                    line.member = None;
                }
                (line, heard)
            };
            let (line, mut heard) = lines(older).await;
            let failed = within_typed(&line, call.clone()).await.unwrap_err();
            assert_eq!(failed.code(), "HOST_UNSUPPORTED");
            assert!(failed.message().contains("does not take routines on demand"), "{failed}");
            assert!(all(&mut heard).is_empty());
            let scheduled = if by_member { drafts(monday.clone()) } else { saves(monday.clone()) };
            assert_eq!(within(&line, scheduled).await, Ok(BoardReply::Heard));
            assert_eq!(within(&lines(able).await.0, call).await, Ok(BoardReply::Heard));
        }
        // One from before routines says so first.
        let (line, _, _) = line_advertising((Does::Answers, &[]), (Does::Answers, &[])).await;
        let failed = within_typed(&line, drafts(RoutineSchedule::on_demand())).await.unwrap_err();
        assert!(failed.message().contains("does not take routine drafts"), "{failed}");
        // Reconnecting to a host that lost routine-on-demand refuses to replay and says so.
        let on_demand_draft = drafts(RoutineSchedule::on_demand());
        for (again, sent) in [(able, 2), (older, 1)] {
            let (line, _, mut heard) =
                line_between((Does::Drops, "h1", "b1", able), (Does::Answers, "h1", "b2", again)).await;
            let answered = within_typed(&line, on_demand_draft.clone()).await;
            assert_eq!((answered.is_ok(), all(&mut heard).len()), (sent == 2, sent), "{again:?}: {answered:?}");
            if sent == 1 {
                let err = answered.unwrap_err();
                assert_eq!(err.code(), "HOST_UNSUPPORTED");
                assert!(err.message().contains("no longer takes routines on demand"), "{err}");
            }
        }
    }

    /// `m-4335`: a project is archived or restored only by a host advertising `project-archive`:
    /// one from before is sent nothing; and, closed under, the call goes again, with its `op_id`,
    /// only to a host that still advertises it, else the caller is told the first try's end is not
    /// known.
    #[tokio::test]
    async fn a_project_is_archived_or_restored_only_by_a_host_that_archives() {
        let archiving = [BoardCall::ProjectArchive, BoardCall::ProjectRestore];
        let (line, _, mut heard) = line_advertising((Does::Answers, &["task-outcomes"]), (Does::Answers, &[])).await;
        for call in archiving.clone() {
            let failed = within_typed(&line, call.clone()).await.unwrap_err();
            assert_eq!(failed.code(), "HOST_UNSUPPORTED", "{call:?}");
            let msg = failed.message();
            assert!(msg.contains("does not archive projects") && msg.contains("nothing was sent"), "{call:?}: {msg}");
        }
        assert!(all(&mut heard).is_empty(), "an older host is sent nothing");

        let (line, _, mut heard) = line_advertising((Does::Answers, &["project-archive"]), (Does::Answers, &[])).await;
        for call in archiving.clone() {
            assert_eq!(within(&line, call.clone()).await, Ok(BoardReply::Heard), "{call:?}");
            assert!(
                matches!(&all(&mut heard)[..], [HostRequest::Board { call: sent, op_id: Some(_), .. }] if *sent == call)
            );
        }

        for call in archiving {
            let (line, made, mut heard) = line_between(
                (Does::Drops, "h1", "b1", &["project-archive"]),
                (Does::Answers, "h1", "b2", &["project-archive"]),
            )
            .await;
            assert_eq!(within(&line, call.clone()).await, Ok(BoardReply::Heard), "{call:?}");
            assert_eq!(made.get(), 1);
            let asked = all(&mut heard);
            assert!(matches!(&asked[..], [HostRequest::Board { op_id: Some(_), .. }, _]), "{asked:?}");
            assert_eq!(asked[0], asked[1], "the same call, the same op_id");

            let (line, made, mut heard) =
                line_between((Does::Drops, "h1", "b1", &["project-archive"]), (Does::Answers, "h1", "b2", &[])).await;
            let failed = within_typed(&line, call.clone()).await.unwrap_err();
            assert_eq!(failed.code(), "HOST_UNSUPPORTED", "{call:?}");
            let msg = failed.message();
            assert!(
                msg.contains("no longer archives projects") && msg.contains("is not known (see cf4 project list)"),
                "{call:?}: {msg}"
            );
            assert_eq!(made.get(), 1);
            assert_eq!(all(&mut heard).len(), 1, "{call:?}: not sent again");
        }
    }

    /// A thread is started, and a project renamed over its threads, only by a host with project threads:
    /// one without is sent neither, at first or once it is reached again. A thread's own rename goes to any.
    #[tokio::test]
    async fn threads_are_asked_only_of_a_host_that_has_them() {
        let thread = BoardCall::ProjectThreadStart { name: "Billing".to_owned(), description: None, fork: true };
        let rename = |workspace| BoardCall::ProjectRename { name: "Site".to_owned(), workspace };
        let able: &[&str] = &["project-archive", "project-threads"];
        let older: &[&str] = &["project-archive"];
        for call in [thread.clone(), rename(true)] {
            let (line, _, mut heard) = line_advertising((Does::Answers, older), (Does::Answers, &[])).await;
            let failed = within_typed(&line, call.clone()).await.unwrap_err();
            assert_eq!(failed.code(), "HOST_UNSUPPORTED", "{call:?}");
            assert!(
                failed.message().contains("does not support project threads")
                    && failed.message().contains("nothing was sent"),
                "{failed}"
            );
            assert!(all(&mut heard).is_empty());
            assert_eq!(within(&line, rename(false)).await, Ok(BoardReply::Heard));

            for (again, sent) in [(able, 2), (older, 1)] {
                let (line, _, mut heard) =
                    line_between((Does::Drops, "h1", "b1", able), (Does::Answers, "h1", "b2", again)).await;
                let answered = within_typed(&line, call.clone()).await;
                assert_eq!((answered.is_ok(), all(&mut heard).len()), (sent == 2, sent), "{again:?}: {answered:?}");
                if let Err(failed) = answered {
                    assert_eq!(failed.code(), "HOST_UNSUPPORTED");
                    assert!(failed.message().contains("no longer supports project threads"), "{failed}");
                }
            }
        }
        // Another host makes no second thread.
        let (line, _, mut heard) =
            line_between((Does::Drops, "h1", "b1", able), (Does::Answers, "h2", "b2", able)).await;
        let failed = within(&line, thread).await.unwrap_err();
        assert!(failed.contains("reached a different host") && failed.contains("was not repeated"), "{failed}");
        assert_eq!(all(&mut heard).len(), 1);
    }

    /// Multi-capability gating (`OE-05`, `OE-06`): `project-memory` and `task-checks` are checked
    /// before initial send (including read-only `MemorySearch`) AND after reconnect downgrade, and
    /// combined `TaskFinish` calls with both non-success `outcome` and `memory`
    /// require BOTH `task-outcomes` and `project-memory`.
    #[tokio::test]
    async fn project_memory_task_checks_and_combined_capabilities_are_gated_before_send_and_replay() {
        use cf_proto::{MemoryContribution, MemoryKind, MemoryTopic};

        let contrib = MemoryContribution {
            kind: MemoryKind::Finding,
            topic: MemoryTopic::Gap,
            summary: Some("Found edge case".to_owned()),
            basis: None,
            limitation: None,
            attempt: None,
            verdict: None,
            supersedes: None,
        };
        let mem_search = BoardCall::MemorySearch {
            query: Some("edge".to_owned()),
            task_id: None,
            kind: None,
            topic: None,
            handle: None,
            history: false,
            limit: None,
        };
        let mem_save = BoardCall::MemorySave {
            kind: MemoryKind::Finding,
            topic: MemoryTopic::Gap,
            summary: Some("Note".to_owned()),
            basis: None,
            limitation: None,
            attempt: None,
            verdict: None,
            task_id: None,
            supersedes: None,
        };
        let mem_withdraw = BoardCall::MemoryWithdraw { handle: "M-1".to_owned() };
        let task_new_checks = BoardCall::TaskNew {
            title: "Review".to_owned(),
            brief: "Check".to_owned(),
            assignee: None,
            tier: None,
            role: None,
            needs: None,
            after: None,
            checks: Some(vec!["T-1".to_owned()]),
            specs: None,
            blind: false,
        };
        let task_new_blind = BoardCall::TaskNew {
            title: "Blind".to_owned(),
            brief: "Criteria".to_owned(),
            assignee: None,
            tier: None,
            role: None,
            needs: None,
            after: None,
            checks: None,
            specs: None,
            blind: true,
        };
        let task_edit_checks = BoardCall::TaskEdit {
            task_id: "T-2".to_owned(),
            brief: None,
            needs: None,
            checks: Some(vec!["T-1".to_owned()]),
        };
        let finish_both = BoardCall::TaskFinish {
            task_id: None,
            result: "Partial".to_owned(),
            outcome: Some(TaskOutcome::Partial),
            memory: Some(contrib.clone()),
        };

        // 1. Host lacking `project-memory` refuses `MemorySearch`, `MemorySave`, `MemoryWithdraw`, and combined calls.
        let (line, _, mut heard) =
            line_advertising((Does::Answers, &["task-outcomes", "task-checks"]), (Does::Answers, &[])).await;
        for call in [&mem_search, &mem_save, &mem_withdraw, &finish_both] {
            let err = within_typed(&line, call.clone()).await.unwrap_err();
            assert_eq!(err.code(), "HOST_UNSUPPORTED", "{call:?}");
            assert!(err.message().contains("project memory") && err.message().contains("nothing was sent"));
        }
        assert!(all(&mut heard).is_empty());
        // `task-checks` calls succeed on this host.
        for call in [&task_new_checks, &task_new_blind, &task_edit_checks] {
            assert_eq!(within(&line, call.clone()).await, Ok(BoardReply::Heard), "{call:?}");
        }
        assert_eq!(all(&mut heard).len(), 3);

        // 2. Host with `project-memory` alone refuses `task-checks` calls AND combined calls (missing `task-outcomes`).
        let (line, _, mut heard) = line_advertising((Does::Answers, &["project-memory"]), (Does::Answers, &[])).await;
        for call in [&task_new_checks, &task_new_blind, &task_edit_checks] {
            let err = within_typed(&line, call.clone()).await.unwrap_err();
            assert_eq!(err.code(), "HOST_UNSUPPORTED", "{call:?}");
            assert!(err.message().contains("task checks or blind tasks"));
        }
        let err = within_typed(&line, finish_both.clone()).await.unwrap_err();
        assert_eq!(err.code(), "HOST_UNSUPPORTED");
        assert!(err.message().contains("partial or blocked task outcomes"));
        assert!(all(&mut heard).is_empty());
        // Standalone memory calls succeed on this host (`MemorySearch` has no op_id; `MemorySave` & `MemoryWithdraw` have op_id).
        assert_eq!(within(&line, mem_search.clone()).await, Ok(BoardReply::Heard));
        assert_eq!(within(&line, mem_save.clone()).await, Ok(BoardReply::Heard));
        assert_eq!(within(&line, mem_withdraw.clone()).await, Ok(BoardReply::Heard));
        let sent = all(&mut heard);
        assert!(matches!(
            &sent[..],
            [
                HostRequest::Board { op_id: None, .. },
                HostRequest::Board { op_id: Some(_), .. },
                HostRequest::Board { op_id: Some(_), .. },
            ]
        ));

        let mut linked_blind = task_new_blind.clone();
        let BoardCall::TaskNew { specs, .. } = &mut linked_blind else { unreachable!() };
        *specs = Some(vec!["release".into()]);
        // 3. Reconnect downgrade dropping either `project-memory` OR `task-outcomes` blocks replay
        //    of combined `TaskFinish`, and dropping `project-memory` blocks `MemorySearch`/`MemorySave`/`MemoryWithdraw`,
        //    and dropping `task-checks` blocks `TaskNew(blind)`/`TaskEdit(checks)`.
        for (call, after_caps, expect_substr) in [
            (finish_both.clone(), &["task-outcomes"][..], "no longer supports project memory"),
            (finish_both.clone(), &["project-memory"][..], "no longer records partial or blocked task outcomes"),
            (mem_save.clone(), &[][..], "no longer supports project memory"),
            (mem_withdraw.clone(), &[][..], "no longer supports project memory"),
            (mem_search.clone(), &[][..], "no longer supports project memory"),
            (linked_blind.clone(), &["task-checks"][..], "no longer supports task spec links"),
            (linked_blind, &["task-spec-links"][..], "no longer supports task checks or blind tasks"),
            (task_new_blind.clone(), &["project-memory"][..], "no longer supports task checks or blind tasks"),
            (task_edit_checks.clone(), &["project-memory"][..], "no longer supports task checks or blind tasks"),
        ] {
            let (line, made, mut heard) = line_between(
                (Does::Drops, "h1", "b1", &["task-outcomes", "project-memory", "task-checks", "task-spec-links"]),
                (Does::Answers, "h1", "b2", after_caps),
            )
            .await;
            let err = within_typed(&line, call.clone()).await.unwrap_err();
            assert_eq!(err.code(), "HOST_UNSUPPORTED", "{call:?}");
            assert!(err.message().contains(expect_substr), "{call:?}: {}", err.message());
            assert_eq!(made.get(), 1);
            assert_eq!(all(&mut heard).len(), 1, "{call:?}: must not replay on downgraded host");
        }

        // 4. Reconnect with all required capabilities replays cleanly with same `op_id`.
        let (line, made, mut heard) = line_between(
            (Does::Drops, "h1", "b1", &["task-outcomes", "project-memory"]),
            (Does::Answers, "h1", "b2", &["task-outcomes", "project-memory"]),
        )
        .await;
        assert_eq!(within(&line, finish_both).await, Ok(BoardReply::Heard));
        assert_eq!(made.get(), 1);
        let asked = all(&mut heard);
        assert!(matches!(&asked[..], [HostRequest::Board { op_id: Some(_), .. }, _]));
        assert_eq!(asked[0], asked[1]);
    }

    /// Blocker 4 (`T-1500`): ALL W2B reads (`MemorySearch`) and writes (`MemorySave`,
    /// `TaskFinish` with `memory`, `TaskNew` with `checks`/`blind`, `TaskEdit` with
    /// `checks`) require matching non-empty `host_id` across reconnect even when capabilities are
    /// identical; different `host_id` OR absent/empty `host_id` on either connection refuses retry
    /// cleanly without sending a second request.
    #[tokio::test]
    async fn t1500_b4_w2b_reads_and_writes_require_matching_non_empty_host_id_on_retry() {
        use cf_proto::{MemoryContribution, MemoryKind, MemoryTopic};

        let all_caps = &["task-outcomes", "project-memory", "task-checks"];
        let contrib = MemoryContribution {
            kind: MemoryKind::Finding,
            topic: MemoryTopic::Gap,
            summary: Some("Found gap".to_owned()),
            basis: None,
            limitation: None,
            attempt: None,
            verdict: None,
            supersedes: None,
        };
        let w2b_calls = [
            BoardCall::MemorySearch {
                query: Some("gap".to_owned()),
                task_id: None,
                kind: None,
                topic: None,
                handle: None,
                history: false,
                limit: None,
            },
            BoardCall::MemorySave {
                kind: MemoryKind::Finding,
                topic: MemoryTopic::Gap,
                summary: Some("Save gap".to_owned()),
                basis: None,
                limitation: None,
                attempt: None,
                verdict: None,
                task_id: None,
                supersedes: None,
            },
            BoardCall::MemoryWithdraw { handle: "M-1".to_owned() },
            BoardCall::TaskFinish {
                task_id: None,
                result: "Done".to_owned(),
                outcome: None,
                memory: Some(contrib.clone()),
            },
            BoardCall::TaskNew {
                title: "Review".to_owned(),
                brief: "Check".to_owned(),
                assignee: None,
                tier: None,
                role: None,
                needs: None,
                after: None,
                checks: Some(vec!["T-1".to_owned()]),
                specs: None,
                blind: false,
            },
            BoardCall::TaskNew {
                title: "Blind".to_owned(),
                brief: "Criteria".to_owned(),
                assignee: None,
                tier: None,
                role: None,
                needs: None,
                after: None,
                checks: None,
                specs: None,
                blind: true,
            },
            BoardCall::TaskEdit {
                task_id: "T-2".to_owned(),
                brief: None,
                needs: None,
                checks: Some(vec!["T-1".to_owned()]),
            },
        ];

        for call in &w2b_calls {
            // Different host_id with identical capabilities -> MUST refuse retry.
            let (line, made, mut heard) =
                line_between((Does::Drops, "host-a", "b1", all_caps), (Does::Answers, "host-b", "b2", all_caps)).await;
            let err = within_typed(&line, call.clone()).await.unwrap_err();
            assert_eq!(err.code(), "HOST_CLOSED", "{call:?}: {err:?}");
            assert!(err.message().contains("different host"), "{call:?}: {}", err.message());
            assert_eq!(made.get(), 1);
            assert_eq!(all(&mut heard).len(), 1, "{call:?}: must NOT retry on different host");

            // Absent/empty host_id on fresh OR original connection -> MUST refuse retry.
            for (h_orig, h_fresh) in [("host-a", ""), ("", "host-a")] {
                let (line, made, mut heard) =
                    line_between((Does::Drops, h_orig, "b1", all_caps), (Does::Answers, h_fresh, "b2", all_caps)).await;
                let err = within_typed(&line, call.clone()).await.unwrap_err();
                assert_eq!(err.code(), "HOST_CLOSED", "{call:?} ({h_orig:?}->{h_fresh:?}): {err:?}");
                assert!(err.message().contains("host identity could not be verified"), "{call:?}: {}", err.message());
                assert_eq!(made.get(), 1);
                assert_eq!(all(&mut heard).len(), 1, "{call:?}: must NOT retry with absent host_id");
            }

            // Same non-empty host_id across reboot (different boot_id) -> retries cleanly!
            let (line, made, mut heard) =
                line_between((Does::Drops, "host-a", "b1", all_caps), (Does::Answers, "host-a", "b2", all_caps)).await;
            assert_eq!(within(&line, call.clone()).await, Ok(BoardReply::Heard), "{call:?}");
            assert_eq!(made.get(), 1);
            assert_eq!(all(&mut heard).len(), 2, "{call:?}: same host_id should retry cleanly");
        }
    }

    /// Every Native Spec call, the three that only look first (`[NS-02]`, `[NS-04]`).
    fn native_spec_calls() -> (Vec<BoardCall>, Vec<BoardCall>) {
        use cf_proto::{NativeSpecPriority, NativeSpecStatus};
        let s = || "native-specs".to_owned();
        let reads = vec![
            BoardCall::NativeSpecList { status: None },
            BoardCall::NativeSpecGet { slug: s() },
            BoardCall::NativeSpecExport { slug: None },
        ];
        let writes = vec![
            BoardCall::NativeSpecCreate {
                slug: s(),
                title: s(),
                priority: NativeSpecPriority::High,
                objective: String::new(),
                body_md: String::new(),
                milestones: Vec::new(),
                criteria: Vec::new(),
            },
            BoardCall::NativeSpecUpdate {
                slug: s(),
                title: None,
                priority: None,
                objective: Some(s()),
                body_md: None,
                milestones: None,
                criteria: None,
                recheck_seqs: vec![1],
            },
            BoardCall::NativeSpecSetStatus { slug: s(), status: NativeSpecStatus::Paused },
            BoardCall::NativeSpecCriterionAccept { slug: s(), seq: 1, accepted: true },
            BoardCall::NativeSpecLinkTask { slug: s(), task_id: "T-1".to_owned() },
            BoardCall::NativeSpecUnlinkTask { slug: s(), task_id: "T-1".to_owned() },
            BoardCall::NativeSpecLinkMemory { slug: s(), handle: "M-1".to_owned() },
            BoardCall::NativeSpecUnlinkMemory { slug: s(), handle: "M-1".to_owned() },
        ];
        (reads, writes)
    }

    /// `[NS-02]`: a Native Spec call goes only to a host that has native specs, checked before it
    /// is sent and again before a call closed under is sent once more. The eight that change specs
    /// carry an `op_id`, the same when sent again; the three that only look carry none.
    #[tokio::test]
    async fn native_spec_calls_need_the_capability_and_only_their_writes_carry_an_op_id() {
        const SPECS: &[&str] = &[cf_proto::NATIVE_SPECS_CAPABILITY];
        let (reads, writes) = native_spec_calls();
        let every = || reads.iter().chain(&writes);
        // A host from before native specs is sent nothing.
        let (mut line, _, mut heard) = line_advertising((Does::Answers, &[]), (Does::Answers, &[])).await;
        line.member = None;
        for call in every() {
            let err = within_typed(&line, call.clone()).await.unwrap_err();
            assert_eq!(err.code(), "HOST_UNSUPPORTED", "{call:?}");
            assert!(err.message().contains("native specs") && err.message().contains("nothing was sent"), "{err:?}");
        }
        assert!(all(&mut heard).is_empty());
        // A host that has them: a write with an `op_id`, a read with none.
        let (mut line, _, mut heard) = line_advertising((Does::Answers, SPECS), (Does::Answers, SPECS)).await;
        line.member = None;
        for call in every() {
            assert_eq!(within(&line, call.clone()).await, Ok(BoardReply::Heard), "{call:?}");
            let sent = all(&mut heard);
            let [HostRequest::Board { call: sent, op_id, .. }] = &sent[..] else { panic!("{sent:?}") };
            assert_eq!(sent, call);
            assert_eq!(op_id.is_some(), writes.contains(call), "{call:?}");
        }
        // Closed under, and reached again on a host that no longer has them: not sent again.
        for call in every() {
            let (mut line, made, mut heard) = line_advertising((Does::Drops, SPECS), (Does::Answers, &[])).await;
            line.member = None;
            let err = within_typed(&line, call.clone()).await.unwrap_err();
            assert_eq!(err.code(), "HOST_UNSUPPORTED", "{call:?}");
            assert!(err.message().contains("no longer supports native specs"), "{err:?}");
            assert_eq!((made.get(), all(&mut heard).len()), (1, 1), "{call:?}");
        }
        // Closed under, on the same host with them: sent once more, as it was.
        for call in every() {
            let (mut line, _, mut heard) = line_advertising((Does::Drops, SPECS), (Does::Answers, SPECS)).await;
            line.member = None;
            assert_eq!(within(&line, call.clone()).await, Ok(BoardReply::Heard), "{call:?}");
            let sent = all(&mut heard);
            assert_eq!(sent.len(), 2, "{call:?}");
            assert_eq!(sent[0], sent[1], "{call:?}: the same call, the same op_id");
        }
    }

    /// A spec's body read from stdin or a file is what is sent; read empty, nothing is sent.
    #[test]
    fn a_specs_body_from_stdin_or_a_file_is_what_is_sent() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("body.md"), "## Design\n\n```mermaid\ngraph TD; A-->B\n```\n").unwrap();
        let read = |line: &[&str], stdin: &str| -> Result<BoardCall, String> {
            let words: Vec<String> = line.iter().map(|w| (*w).to_owned()).collect();
            let mut invocation = args::parse(&words, tmp.path())?;
            apply_text_source(&mut invocation, tmp.path(), &mut std::io::Cursor::new(stdin.as_bytes().to_vec()))?;
            match invocation.command {
                Command::Call(call) => Ok(call),
                other => Err(format!("{other:?}")),
            }
        };
        let created = read(&["spec", "create", "native-specs", "--title", "T", "--file", "body.md"], "").unwrap();
        assert!(
            matches!(&created, BoardCall::NativeSpecCreate { body_md, .. } if body_md == "## Design\n\n```mermaid\ngraph TD; A-->B\n```"),
            "{created:?}"
        );
        let updated = read(&["spec", "update", "native-specs", "--body", "-"], "Line one.\nLine two.\n").unwrap();
        assert!(
            matches!(&updated, BoardCall::NativeSpecUpdate { body_md: Some(body), .. } if body == "Line one.\nLine two."),
            "{updated:?}"
        );
        assert!(read(&["spec", "update", "native-specs", "--body", "-"], " \n").unwrap_err().contains("empty"));
    }

    /// One call on `line`, failing the test rather than hanging it; a failure as its words.
    async fn within(line: &Line, call: BoardCall) -> Result<BoardReply, String> {
        within_typed(line, call).await.map_err(|why| why.message().to_owned())
    }

    /// As [`within`], its failure as it is.
    async fn within_typed(line: &Line, call: BoardCall) -> Result<BoardReply, CallError> {
        tokio::time::timeout(std::time::Duration::from_secs(5), line.call(call)).await.unwrap()
    }

    fn all(heard: &mut tokio::sync::mpsc::UnboundedReceiver<HostRequest>) -> Vec<HostRequest> {
        std::iter::from_fn(|| heard.try_recv().ok()).collect()
    }

    /// `BC-04`: a member's own line sends the board nothing before its connection is Ready, and
    /// no call with no pass: `cf4` keeps it back itself, typed, with no frame on the wire. Once
    /// Ready, its call goes.
    #[tokio::test]
    async fn a_member_line_sends_nothing_until_ready_nor_with_no_pass() {
        let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let client = made_up_host(Does::Answers, tell).await.unwrap();
        let bound: member_mcp::Bound = Rc::new(std::cell::Cell::new(None));
        let mut line =
            Line { member: Some("rg-pass".to_owned()), bound: Some(Rc::clone(&bound)), ..Line::new(client, None) };
        for call in [BoardCall::Inbox, BoardCall::Show { tasks: None }] {
            let kept = within_typed(&line, call).await.unwrap_err();
            assert_eq!((kept.code(), kept.host_code()), ("LINK_NOT_READY", None), "{kept}");
            assert_eq!(kept.kind, CallErrorKind::Local { code: "LINK_NOT_READY" });
        }
        bound.set(Some(7));
        line.member = None;
        let kept = within_typed(&line, BoardCall::Inbox).await.unwrap_err();
        assert_eq!((kept.code(), kept.host_code()), ("MEMBER_CONTEXT_MISSING", None), "{kept}");
        line.member = Some("rg-pass".to_owned());
        within_typed(&line, BoardCall::Inbox).await.unwrap();
        let asked = all(&mut heard);
        assert_eq!(asked.len(), 1, "only the call made once Ready, with its pass: {asked:?}");
        assert!(matches!(&asked[0], HostRequest::Board { member: Some(pass), .. } if pass == "rg-pass"));
    }

    /// `TEAM-4`, `QM-05`..`QM-10`: a team member's line, on the command line or over MCP, sends no
    /// named task, assignment, or recovery call: each is refused locally,
    /// with no frame on the wire. The person's line sends each of them, and a member's by role and
    /// tier goes as ever.
    #[tokio::test]
    async fn a_members_line_never_sends_person_only_calls() {
        let key = cf_proto::RetryKey { incident: 7, version: 3 };
        let name = || "w1".to_owned();
        let new = |assignee: Option<&str>| BoardCall::TaskNew {
            title: "t".to_owned(),
            brief: "b".to_owned(),
            assignee: assignee.map(str::to_owned),
            tier: assignee.is_none().then_some(Tier::Light),
            role: None,
            needs: None,
            after: None,
            checks: None,
            specs: None,
            blind: false,
        };
        let assign = |member: Option<&str>| BoardCall::TaskAssign {
            task_id: "T-1".to_owned(),
            member: member.map(str::to_owned),
            role: None,
            tier: member.is_none().then_some(Tier::Light),
        };
        let persons = [
            new(Some("w1")),
            assign(Some("w1")),
            assign(None),
            BoardCall::TaskAssign { task_id: "T-1".into(), member: None, role: Some(MemberRole::Designer), tier: None },
            BoardCall::TaskAssign { task_id: "T-1".into(), member: None, role: None, tier: None },
            BoardCall::MemberRetry { name: name(), key },
            BoardCall::MemberVerifyAccess { name: name(), key },
            BoardCall::MemberRetrySchedule { name: name(), key, at_ms: Some(1) },
            BoardCall::MemberRetryCancel { name: name(), key },
            BoardCall::ProjectRetryQuota,
        ];
        let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let client = made_up_host(Does::Answers, tell).await.unwrap();
        let mut line = Line { member: Some("rg-pass".to_owned()), ..Line::new(client, None) };
        for bound in [None, Some(Rc::new(std::cell::Cell::new(Some(7))))] {
            line.bound = bound;
            for call in &persons {
                let kept = within_typed(&line, call.clone()).await.unwrap_err();
                assert_eq!(kept.kind, CallErrorKind::Local { code: catalog::CatalogError::BOARD_REFUSED }, "{call:?}");
                assert!(kept.message().starts_with("only the user ") && kept.message().ends_with("Nothing was sent."));
            }
        }
        line.bound = None;
        assert!(all(&mut heard).is_empty(), "no frame on the wire");
        within_typed(&line, new(None)).await.unwrap();
        assert_eq!(all(&mut heard).len(), 1, "by role and tier, a member's new task goes");
        // The person's own line sends each.
        line.member = None;
        for call in &persons {
            within_typed(&line, call.clone()).await.unwrap();
        }
        assert_eq!(all(&mut heard).len(), persons.len());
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
        assert_eq!(within(&line, BoardCall::Show { tasks: None }).await, Ok(BoardReply::Heard));
        assert_eq!(made.get(), 1);
        assert!(matches!(&all(&mut heard)[..], [HostRequest::Board { call: BoardCall::Show { .. }, op_id: None, .. }]));
    }

    #[tokio::test]
    async fn a_durable_call_closed_under_twice_is_not_sent_a_third_time() {
        let (line, made, mut heard) = line_on(Does::Drops, Does::Drops).await;
        let failed = within(&line, BoardCall::MemberTier { name: "w1".to_owned(), tier: Tier::Complex }).await;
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
        assert_eq!(within(&line, BoardCall::Show { tasks: None }).await, Ok(BoardReply::Heard));
        assert_eq!(made.get(), 1);
        let asked = all(&mut heard);
        assert!(
            matches!(
                &asked[..],
                [
                    HostRequest::Board { call: BoardCall::Show { .. }, op_id: None, .. },
                    HostRequest::Board { call: BoardCall::Show { .. }, op_id: None, .. }
                ]
            ),
            "{asked:?}"
        );
        assert_eq!(asked[0], asked[1]);
        // Closed under twice: not asked a third time.
        let (line, made, mut heard) = line_on(Does::Drops, Does::Drops).await;
        assert!(within(&line, BoardCall::Show { tasks: None }).await.unwrap_err().contains("host connection closed"));
        assert_eq!(made.get(), 1);
        assert_eq!(all(&mut heard).len(), 2);
    }

    #[tokio::test]
    async fn a_call_that_changes_the_board_with_no_op_id_or_is_refused_is_never_sent_again() {
        // Closed under a call that changes the board and keeps no receipt: not asked again.
        let (line, made, mut heard) = line_on(Does::Drops, Does::Answers).await;
        assert!(within(&line, BoardCall::MemberStop { name: "w1".into() })
            .await
            .unwrap_err()
            .contains("host connection closed"));
        assert_eq!(made.get(), 0);
        assert!(matches!(
            &all(&mut heard)[..],
            [HostRequest::Board { call: BoardCall::MemberStop { .. }, op_id: None, .. }]
        ));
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

    const TEAM_NEWS: &str = "The team changed since you last saw it:\n+ @w2: worker";

    /// `BCC-05`: a turn's hook asks for its team news with its session, prints it as its harness
    /// reads it, and only then says it was handed on, by the revision it was given.
    #[tokio::test]
    async fn a_turns_hook_prints_its_team_news_and_then_says_it_was_handed_on() {
        let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let client = made_up_host(Does::News { news: TEAM_NEWS }, tell).await.unwrap();
        let line = Line {
            member: Some("rg-chief".to_owned()),
            project: Some("demo".to_owned()),
            session: Some("s-1".to_owned()),
            ..Line::new(client, None)
        };
        let event = br#"{"hook_event_name":"UserPromptSubmit","session_id":"s-1","prompt":"hi"}"#;
        let mut out = Vec::new();
        let answer = |news: &str| cf_harness::session_role::turn_answer(event, news);
        let asks = BoardCall::TeamNews { told: None, compacted: false, role_given: false };
        let handed = team_news_handed(&line, asks.clone(), answer, &mut out);
        let handed = tokio::time::timeout(std::time::Duration::from_secs(5), handed);
        assert_eq!(handed.await.unwrap(), Some(()));
        assert_eq!(String::from_utf8(out).unwrap(), cf_harness::session_role::turn_answer(event, TEAM_NEWS).unwrap());
        let asked: Vec<(BoardCall, Option<String>)> = all(&mut heard)
            .into_iter()
            .map(|request| match request {
                HostRequest::Board { call, session, op_id: None, .. } => (call, session),
                other => panic!("{other:?}"),
            })
            .collect();
        let session = Some("s-1".to_owned());
        assert_eq!(
            asked,
            [
                (BoardCall::TeamNews { told: None, compacted: false, role_given: false }, session.clone()),
                (BoardCall::TeamNews { told: Some("r-1".to_owned()), compacted: false, role_given: false }, session)
            ]
        );
        // No news: nothing printed, and nothing said back.
        let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let client = made_up_host(Does::Answers, tell).await.unwrap();
        let line = Line { member: Some("rg-chief".to_owned()), ..Line::new(client, None) };
        let mut out = Vec::new();
        assert_eq!(team_news_handed(&line, asks, answer, &mut out).await, None);
        assert!(out.is_empty());
        assert_eq!(all(&mut heard).len(), 1);
    }

    /// `BCC-05`, as each harness runs it: `cf4 session-role --turn` prints Claude Code's (and
    /// Muse Code's, and Pi's door's) `UserPromptSubmit` answer, and agy's `PreInvocation` one for
    /// the first model call of a turn; a later model call of an agy turn, a helper agent's event,
    /// no news and no host each print nothing, the first two asking nothing at all. Never an
    /// error, nothing on stderr.
    #[cfg(unix)]
    #[test]
    fn session_role_turn_prints_each_harnesses_answer_and_nothing_where_there_is_none() {
        let turn = |does: Does, event: &str| {
            let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
            let host = socket_host_telling(does, 1, tell);
            let ran = cf4_on(&host, Some("rg-chief"), &["session-role", "--turn"], event);
            let calls: Vec<BoardCall> = all(&mut heard)
                .into_iter()
                .map(|request| match request {
                    HostRequest::Board { call, .. } => call,
                    other => panic!("{other:?}"),
                })
                .collect();
            (ran, calls)
        };
        let news = Does::News { news: TEAM_NEWS };
        let asked_and_told = [
            BoardCall::TeamNews { told: None, compacted: false, role_given: false },
            BoardCall::TeamNews { told: Some("r-1".to_owned()), compacted: false, role_given: false },
        ];
        let claude = r#"{"hook_event_name":"UserPromptSubmit","session_id":"s-1","prompt":"hi"}"#;
        let ((code, out, err), calls) = turn(news, claude);
        assert_eq!((code, err.as_str()), (0, ""));
        let said: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(said["hookSpecificOutput"]["additionalContext"], TEAM_NEWS);
        assert_eq!(said["hookSpecificOutput"]["hookEventName"], "UserPromptSubmit");
        assert_eq!(calls, asked_and_told);
        let agy = |number: u32| {
            format!(r#"{{"hookEventName":"PreInvocation","conversationId":"c-1","invocationNum":{number}}}"#)
        };
        let ((code, out, err), calls) = turn(news, &agy(0));
        assert_eq!((code, err.as_str()), (0, ""));
        let said: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(said, serde_json::json!({ "injectSteps": [{ "systemMessage": { "systemMessage": TEAM_NEWS } }] }));
        assert_eq!(calls, asked_and_told);
        // Asked nothing at all.
        let helper = r#"{"hook_event_name":"UserPromptSubmit","session_id":"s-2","agent_id":"a-1"}"#;
        for event in [agy(2).as_str(), helper] {
            assert_eq!(turn(news, event), ((0, String::new(), String::new()), Vec::new()), "{event}");
        }
        // No news: asked, nothing printed, nothing said back.
        assert_eq!(
            turn(Does::Answers, claude),
            (
                (0, String::new(), String::new()),
                vec![BoardCall::TeamNews { told: None, compacted: false, role_given: false }]
            )
        );
        // No host there: nothing, at once.
        let home = tempfile::tempdir().unwrap();
        let env = Env::from_pairs([
            ("CF4_SOCKET", home.path().join("none.sock").to_string_lossy().into_owned()),
            ("HOME", home.path().to_string_lossy().into_owned()),
            ("CF4_MEMBER", "rg-chief".to_owned()),
        ]);
        let args = ["session-role".to_owned(), "--turn".to_owned()];
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let started = std::time::Instant::now();
        assert_eq!(run(&args, &env, home.path(), &mut claude.as_bytes(), &mut out, &mut err), 0);
        assert!(out.is_empty() && err.is_empty());
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }

    /// A `SessionStart` hook after a compaction hands the whole team again, and only then says it was
    /// handed on: a quiet hook (Claude Code's) the team alone, its event naming a session or not, one
    /// that tells the role (Codex's, Muse Code's) both in its one answer, the host told that it
    /// gives the role. Where they are too long together the role goes alone and the team is not said
    /// to have been handed on, for the next turn to give; where the role alone is too long, the host
    /// is told it was not given; without a host, the role kept on disk. Any other start asks for no team, and a quiet hook then prints
    /// nothing, as it does for a helper agent's compaction, asking nothing at all.
    #[cfg(unix)]
    #[test]
    fn a_compacted_sessions_start_hook_hands_the_team_again_with_the_role_where_it_tells_it() {
        const BRIEF: &str = "You are **@chief**.";
        let folder = tempfile::tempdir().unwrap();
        let role = folder.path().join("role.md");
        std::fs::write(&role, "The role kept on disk.").unwrap();
        let role = role.to_string_lossy().into_owned();
        let start =
            |source: &str| format!(r#"{{"hook_event_name":"SessionStart","source":"{source}","session_id":"s-1"}}"#);
        let ran = |does: Does, hook: &str, event: &str| {
            let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
            let host = socket_host_telling(does, 1, tell);
            let (code, out, err) = cf4_on(&host, Some("rg-chief"), &["session-role", hook], event);
            let named = event.contains("session_id").then_some("s-1");
            assert_eq!((code, err.as_str()), (0, ""), "{event}");
            let calls: Vec<BoardCall> = all(&mut heard)
                .into_iter()
                .map(|request| match request {
                    HostRequest::Board { call, session, .. } => {
                        assert_eq!(session.as_deref(), named);
                        call
                    }
                    other => panic!("{other:?}"),
                })
                .collect();
            (out, calls)
        };
        let added = |out: &str| {
            let said: serde_json::Value = serde_json::from_str(out).unwrap();
            assert_eq!(said["hookSpecificOutput"]["hookEventName"], "SessionStart");
            said["hookSpecificOutput"]["additionalContext"].as_str().unwrap().to_owned()
        };
        let asks = BoardCall::TeamNews { told: None, compacted: true, role_given: false };
        let with_role = BoardCall::TeamNews { told: None, compacted: true, role_given: true };
        let handed_on = BoardCall::TeamNews { told: Some("r-1".to_owned()), compacted: false, role_given: false };
        let host = Does::Briefs { brief: BRIEF, news: TEAM_NEWS };

        let (out, calls) = ran(host, "--quiet", &start("compact"));
        assert_eq!(added(&out), TEAM_NEWS);
        assert_eq!(calls, [BoardCall::Started, asks.clone(), handed_on.clone()]);
        for source in ["startup", "resume", "clear"] {
            assert_eq!(ran(host, "--quiet", &start(source)), (String::new(), vec![BoardCall::Started]), "{source}");
        }
        let helper = start("compact").replace('}', r#","agent_id":"a-1"}"#);
        assert_eq!(ran(host, "--quiet", &helper), (String::new(), Vec::new()));
        // Devin gives its model nothing this hook prints: the board is told, and the team is not said
        // to have been handed on, for the next turn to give.
        let devin = r#"{"hook_event_name":"PostCompaction","summary":"So far.","session_id":"s-1"}"#;
        assert_eq!(ran(host, "--quiet", devin), (String::new(), vec![BoardCall::Started, asks.clone()]));
        // An event that names no session: the board is told of the compaction all the same, and of
        // no session; and nothing at all of another start.
        let unnamed = |event: &str| event.replace(r#","session_id":"s-1""#, "");
        let (out, calls) = ran(host, "--quiet", &unnamed(&start("compact")));
        assert_eq!((added(&out).as_str(), calls), (TEAM_NEWS, vec![asks.clone(), handed_on.clone()]));
        assert_eq!(ran(host, "--quiet", &unnamed(devin)), (String::new(), vec![asks.clone()]));
        assert_eq!(ran(host, "--quiet", &unnamed(&start("startup"))), (String::new(), Vec::new()));
        // A member that takes tasks is given no news: nothing is printed.
        let (out, calls) = ran(Does::Answers, "--quiet", &start("compact"));
        assert_eq!((out.as_str(), calls), ("", vec![BoardCall::Started, asks.clone()]));

        let (out, calls) = ran(host, &role, &start("compact"));
        assert_eq!(added(&out), format!("{BRIEF}\n\n{TEAM_NEWS}"));
        assert_eq!(calls, [BoardCall::RoleBrief, with_role.clone(), handed_on]);
        let (out, calls) = ran(host, &role, &start("startup"));
        assert_eq!((added(&out).as_str(), calls), (BRIEF, vec![BoardCall::RoleBrief]));

        let long: &'static str = "x".repeat(cf_harness::session_role::ANSWER_MOST - 200).leak();
        let (out, calls) = ran(Does::Briefs { brief: long, news: long }, &role, &start("compact"));
        assert_eq!(added(&out), long, "the role alone");
        assert_eq!(calls, [BoardCall::RoleBrief, with_role], "not said to have been handed on");
        let past: &'static str = "x".repeat(cf_harness::session_role::ANSWER_MOST).leak();
        let (out, calls) = ran(Does::Briefs { brief: past, news: TEAM_NEWS }, &role, &start("compact"));
        let instead = cf_engine::text::role_brief_too_long_for_a_hook(cf_engine::text::Channel::Mcp);
        assert_eq!((added(&out).as_str(), calls), (instead, vec![BoardCall::RoleBrief, asks]));
        let (out, _) = ran(Does::Refuses, &role, &start("compact"));
        assert_eq!(added(&out), "The role kept on disk.");
    }

    /// `m-8191`: `cf4 session-role --mid-turn` prints how many messages wait as its harness adds it
    /// to the agent's context. Nothing where none do, for a turn's first model call or a helper
    /// agent's step (asking nothing), and with a host that refuses, fails, is slow or is not
    /// there: never an error, and nothing on stderr.
    #[cfg(unix)]
    #[test]
    fn session_role_mid_turn_says_what_waits_and_is_silent_whatever_else_happens() {
        const TWO: &str = "2 new messages wait for you. End your turn at the next safe step to read them.";
        const SILENT: (u8, String, String) = (0, String::new(), String::new());
        let hook = ["session-role", "--mid-turn"];
        let ran = |does: Does, event: &str| {
            let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
            let host = socket_host_telling(does, 1, tell);
            let ran = cf4_on(&host, Some("rg-w1"), &hook, event);
            (ran, all(&mut heard))
        };
        let after_a_call = r#"{"hook_event_name":"PostToolUse","session_id":"s-1","tool_name":"Bash"}"#;
        let agy = |number: u32| {
            format!(r#"{{"hookEventName":"PreInvocation","conversationId":"c-1","invocationNum":{number}}}"#)
        };
        for event in [after_a_call, &agy(3)] {
            let ((code, out, err), asked) = ran(Does::Waits { count: 2 }, event);
            assert_eq!((code, err.as_str()), (0, ""), "{event}");
            assert_eq!(out, cf_harness::session_role::mid_turn_answer(event.as_bytes(), 2).unwrap());
            assert!(out.contains(TWO), "{out}");
            // It tells no session: that is for the hooks of a turn's start.
            assert!(
                matches!(&asked[..], [HostRequest::Board { call: BoardCall::MidTurnCheck, session: None, .. }]),
                "{asked:?}"
            );
        }
        let helper = r#"{"hook_event_name":"PostToolUse","session_id":"s-1","agent_id":"a-1"}"#;
        for event in [agy(0).as_str(), helper, "", "not json"] {
            assert_eq!(ran(Does::Waits { count: 2 }, event), (SILENT, Vec::new()), "{event}");
        }
        for does in [
            Does::Waits { count: 0 },
            Does::Refuses,
            Does::Errs { code: "store-failed", message: "board store failed" },
            Does::Answers,
            Does::Pongs,
            Does::Drops,
        ] {
            assert_eq!(ran(does, after_a_call).0, SILENT);
        }
        let started = std::time::Instant::now();
        assert_eq!(ran(Does::Hangs, after_a_call).0, SILENT);
        assert!(started.elapsed() < HOOK_WITHIN * 2, "{:?}", started.elapsed());
        let home = tempfile::tempdir().unwrap();
        assert_eq!(cf4_with(&home.path().join("none.sock"), &[("CF4_MEMBER", "rg-w1")], &hook, after_a_call), SILENT);
        // A sub-agent known by its session alone.
        let named = [
            ("CF4_MEMBER", "rg-w1"),
            ("CF4_SESSION_FROM", "OWN"),
            ("CF4_ROOT_SESSION_FROM", "ROOT"),
            ("OWN", "s-2"),
            ("ROOT", "s-1"),
        ];
        let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let host = socket_host_telling(Does::Waits { count: 2 }, 1, tell);
        assert_eq!(cf4_with(&host.socket, &named, &hook, after_a_call), SILENT);
        assert!(all(&mut heard).is_empty());
    }

    /// `m-8191`: what the host says waits stands after a command's own words; beside JSON, on
    /// stderr, so that stdout stays whole.
    #[cfg(unix)]
    #[test]
    fn a_commands_reply_is_followed_by_what_the_host_says_waits() {
        const ONE: &str = "---\n1 new message waits for you. End your turn at the next safe step to read it.\n";
        let ran = |does: Does, args: &[&str]| {
            let (tell, _heard) = tokio::sync::mpsc::unbounded_channel();
            cf4_on(&socket_host_telling(does, 1, tell), Some("rg-w1"), args, "")
        };
        for args in [&["board"][..], &["--json", "board"]] {
            let (code, plain, err) = ran(Does::Answers, args);
            assert_eq!((code, err.as_str()), (0, ""), "{args:?}");
            let beside = if args.len() == 1 { (0, plain + ONE, String::new()) } else { (0, plain, ONE.to_owned()) };
            assert_eq!(ran(Does::Waits { count: 1 }, args), beside, "{args:?}");
        }
        // A failure stands on stderr, what waits after it: not after one that is JSON.
        let (code, out, err) = ran(Does::Waits { count: 1 }, &["browser", "inspect"]);
        assert!((code, out.as_str()) == (1, "") && err.ends_with(ONE) && err.len() > ONE.len(), "{err}");
        let (code, out, err) = ran(Does::Waits { count: 1 }, &["--json", "browser", "inspect"]);
        assert_eq!((code, out.as_str()), (1, ""));
        assert!(serde_json::from_str::<serde_json::Value>(&err).is_ok(), "{err}");
    }

    /// Devin runs the hook for its sub-agents' tool calls too: its wire log tells whose each is.
    #[cfg(unix)]
    #[test]
    fn session_role_mid_turn_asks_nothing_for_a_step_devins_wire_log_does_not_call_the_members_own() {
        let home = tempfile::tempdir().unwrap();
        let log = home.path().join("devin-wire.jsonl");
        let ran = |event: &str| {
            let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
            let host = socket_host_telling(Does::Waits { count: 1 }, 1, tell);
            let pairs = [("CF4_MEMBER", "rg-w1"), (cf_harness::devin::WIRE_LOG_IN_ENV, log.to_str().unwrap())];
            let (code, out, err) = cf4_with(&host.socket, &pairs, &["session-role", "--mid-turn"], event);
            assert_eq!((code, err.as_str()), (0, ""), "{event}");
            (out.contains("1 new message waits for you."), all(&mut heard).len())
        };
        let call = |id: &str| format!(r#"{{"hook_event_name":"PostToolUse","session_id":"s-1","tool_use_id":"{id}"}}"#);
        // No log there to tell by.
        assert_eq!(ran(&call("own")), (false, 0));
        std::fs::write(
            &log,
            concat!(
                r#"{"update":{"toolCallId":"own","_meta":{}}}"#,
                "\n",
                r#"{"update":{"toolCallId":"its","_meta":{"cognition.ai/subagent_context":{"parentAgentId":"a-1"}}}}"#,
                "\n",
            ),
        )
        .unwrap();
        assert_eq!(ran(&call("own")), (true, 1));
        for event in [&call("its"), &call("unsaid"), r#"{"hook_event_name":"PostToolUse","session_id":"s-1"}"#] {
            assert_eq!(ran(event), (false, 0), "{event}");
        }
    }

    /// A harness writes its hook the whole event: a hook that stopped reading it would break its pipe.
    #[test]
    fn a_hook_reads_an_event_past_what_it_takes_to_its_end_and_says_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let env = Env::from_pairs([("CF4_MEMBER", "rg-w1".to_owned()), ("HOME", dir.path().to_string_lossy().into())]);
        let output = "x".repeat(3 << 20);
        let event = format!(r#"{{"hook_event_name":"PostToolUse","tool_name":"Bash","tool_response":"{output}"}}"#);
        for mode in ["--mid-turn", "--turn", "--guard", "--stop-failure", "--status-line"] {
            let args = ["session-role", mode].map(str::to_owned);
            let (mut unread, mut out, mut err) = (event.as_bytes(), Vec::new(), Vec::new());
            assert_eq!(run(&args, &env, dir.path(), &mut unread, &mut out, &mut err), 0, "{mode}");
            assert_eq!((unread.len(), out.len(), err.len()), (0, 0, 0), "{mode}");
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
            needs: None,
            continue_from: None,
            slot_wait: None,
            answer_queued: false,
            refusal: None,
            cancelled_needs: Vec::new(),
            owner: None,
            caller_owns: false,
            outcome: None,
            outcome_needs: Vec::new(),
            result: Some("A LONG RESULT".to_owned()),
            changed_at_ms: 0,
            checks: Vec::new(),
            blind: false,
        };
        let board = BoardReply::Board {
            board: BoardView {
                project: ProjectView {
                    auto_quota_recovery: None,
                    slug: "demo".to_owned(),
                    name: "Demo".to_owned(),
                    dir: "/work/demo".to_owned(),
                    description: None,
                    paused: false,
                    specs: None,
                    inbox_for_you: None,
                    archived: false,
                    closed: false,
                    workspace: None,
                    forked_from: None,
                },
                members: Vec::new(),
                tasks: vec![task.clone()],
                unread_for_you: 0,
                change: 0,
                pending_approvals: None,
                default_team_differing: Vec::new(),
                consensus: None,
                routines_attention: None,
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

    /// What a host or a connection may carry that no failure may show.
    const SECRETS: &[&str] = &["rg-SECRET", "/Users/someone", "s-SECRET", "board.db", "os error", "Pong"];
    const SECRET: &str = "grant rg-SECRET of /Users/someone/.consensflow4/board.db, session s-SECRET";

    fn assert_no_secret(said: &str) {
        for secret in SECRETS {
            assert!(!said.contains(secret), "{secret} shown: {said}");
        }
    }

    /// `BC-01`: the host's code reaches the caller of the line, typed. Only a genuine board
    /// refusal keeps the board's words and gives its host code; a route, store or unknown code
    /// is said in fixed words; an answer that is not the board's reply is a protocol failure,
    /// not shown. None of them is sent again.
    #[tokio::test]
    async fn a_host_code_reaches_the_caller_typed_and_only_a_refusal_keeps_its_words() {
        let cases = [
            ("refused", "not yours", Some("refused"), "BOARD_REFUSED", Some("refused")),
            ("not-allowed", "only the person may ask it", Some("not-allowed"), "BOARD_REFUSED", Some("not-allowed")),
            ("grant-invalid", SECRET, Some("grant-invalid"), "GRANT_INVALID", None),
            ("scope-mismatch", SECRET, Some("scope-mismatch"), "SCOPE_MISMATCH", None),
            ("store-failed", SECRET, Some("store-failed"), "BOARD_FAILED", None),
            ("no-board", SECRET, Some("no-board"), "NO_BOARD", None),
            ("teapot", SECRET, None, "BOARD_FAILED", None),
            ("Refused", SECRET, None, "BOARD_FAILED", None),
        ];
        for (code, message, kept, served, host_code) in cases {
            let (line, made, mut heard) = line_on(Does::Errs { code, message }, Does::Answers).await;
            let failed = within_typed(&line, BoardCall::Inbox).await.unwrap_err();
            assert_eq!(failed.kind, CallErrorKind::Host { code: kept }, "{code}");
            assert_eq!((failed.code(), failed.host_code()), (served, host_code), "{code}");
            if host_code.is_some() {
                assert_eq!(failed.message(), message);
            } else {
                assert_no_secret(failed.message());
                assert_no_secret(&format!("{failed:?}"));
            }
            assert_eq!((made.get(), all(&mut heard).len()), (0, 1), "{code}: not sent again");
        }
        let (line, made, _) = line_on(Does::Pongs, Does::Answers).await;
        let failed = within_typed(&line, BoardCall::Inbox).await.unwrap_err();
        assert_eq!((failed.kind, failed.code()), (CallErrorKind::Transport(TransportKind::Protocol), "HOST_PROTOCOL"));
        assert_no_secret(&format!("{failed:?}"));
        assert_eq!(made.get(), 0);
    }

    /// `BC-01`: a connection that fails is typed by what happened to it, said in `cf4`'s fixed
    /// words, and never with the error's own text; the retry and the draft guard are as they were.
    #[tokio::test]
    async fn a_connection_that_fails_is_typed_and_said_in_fixed_words() {
        // Closed under twice: closed, said as asked once more.
        let (line, made, _) = line_on(Does::Drops, Does::Drops).await;
        let failed = within_typed(&line, BoardCall::Inbox).await.unwrap_err();
        assert_eq!((failed.kind, failed.code()), (CallErrorKind::Transport(TransportKind::Closed), "HOST_CLOSED"));
        assert!(failed.message().contains("asked once more"), "{failed}");
        assert_eq!(made.get(), 1);
        // Closed under, and not reached again: of the kind it was not reached with.
        let (tell, _heard) = tokio::sync::mpsc::unbounded_channel();
        let client = made_up_host(Does::Drops, tell).await.unwrap();
        let reconnect: Reconnect = Box::new(|| {
            Box::pin(async {
                let gone = cf_host::ClientError::Io(std::io::Error::other("/Users/someone/host.sock (os error 2)"));
                let (kind, what) = TransportKind::of(&gone);
                Err(CallError::transport(kind, what))
            })
        });
        let line = Line { member: Some("rg-SECRET".to_owned()), ..Line::new(client, Some(reconnect)) };
        let failed = within_typed(&line, BoardCall::Inbox).await.unwrap_err();
        assert_eq!(failed.kind, CallErrorKind::Transport(TransportKind::Unavailable));
        assert!(failed.message().contains("could not be reached again"), "{failed}");
        assert_no_secret(&format!("{failed:?}"));
        // The draft guard, and a host that does not take revised drafts.
        let (mut line, _, _) = line_between(
            (Does::Drops, "h1", "b1", &["message-revise"]),
            (Does::Answers, "h2", "b2", &["message-revise"]),
        )
        .await;
        line.member = None;
        let failed = within_typed(&line, approve(None)).await.unwrap_err();
        assert_eq!(failed.code(), "HOST_CLOSED");
        assert!(failed.message().contains("cf4 history --message m-7"), "{failed}");
        let (line, _, _) = line_advertising((Does::Answers, &[]), (Does::Answers, &[])).await;
        assert_eq!(within_typed(&line, approve(Some(1))).await.unwrap_err().code(), "HOST_UNSUPPORTED");
        // Each failure of a connection, in fixed words.
        let json = serde_json::from_str::<serde_json::Value>("{\"rg-SECRET\": ").unwrap_err();
        for (e, kind) in [
            (cf_host::ClientError::Io(std::io::Error::other(SECRET)), TransportKind::Unavailable),
            (cf_host::ClientError::Json(json), TransportKind::Protocol),
            (cf_host::ClientError::Closed, TransportKind::Closed),
            (cf_host::ClientError::Timeout(std::time::Duration::from_secs(30)), TransportKind::Timeout),
            (cf_host::ClientError::Protocol(SECRET.to_owned()), TransportKind::Protocol),
        ] {
            let failed = CallError::no_answer(&e, "");
            assert_eq!(failed.kind, CallErrorKind::Transport(kind), "{e}");
            assert!(failed.message().starts_with("the host did not answer: "), "{failed}");
            assert_no_secret(&format!("{failed:?}"));
        }
    }

    /// `BC-01`: as `cf4 mcp` serves it, on one thread as `run` does: a made-up host's refusal
    /// and failure reach the tool's error through the line with their codes.
    #[test]
    fn a_host_failure_reaches_mcp_typed_through_the_line() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let call = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"inbox_read","arguments":{}}});
        for (does, code, host_code, says) in [
            (Does::Refuses, "BOARD_REFUSED", Some("refused"), "[BOARD_REFUSED] not yours"),
            (
                Does::Errs { code: "store-failed", message: SECRET },
                "BOARD_FAILED",
                None,
                "[BOARD_FAILED] the board could not",
            ),
            (
                Does::Errs { code: "link-not-ready", message: SECRET },
                "LINK_NOT_READY",
                None,
                "[LINK_NOT_READY] this board",
            ),
            (Does::Pongs, "HOST_PROTOCOL", None, "[HOST_PROTOCOL] the host answered something other"),
        ] {
            let (line, _, _) = runtime.block_on(line_on(does, Does::Answers));
            let mut out = Vec::new();
            mcp::serve_typed(
                &mut format!("{call}\n").as_bytes(),
                &mut out,
                &mcp::Served::default(),
                &mut |request, session| {
                    runtime
                        .block_on(line.call_from(request.call, session))
                        .map(|_| mcp::ToolOutput::default())
                        .map_err(|why| why.tool_error())
                },
            );
            let written = String::from_utf8(out).unwrap();
            assert_no_secret(&written);
            let answer: serde_json::Value = serde_json::from_str(written.trim()).unwrap();
            assert_eq!(answer["result"]["_meta"]["errorCode"], code, "{answer}");
            assert_eq!(answer["result"]["_meta"].get("hostCode").and_then(|c| c.as_str()), host_code, "{answer}");
            assert!(answer["result"]["content"][0]["text"].as_str().unwrap().starts_with(says), "{answer}");
        }
    }

    /// A made-up host on a socket of its own, in a folder of its own, that serves `connections`
    /// connections, one after another, as `does` says.
    #[cfg(unix)]
    struct SocketHost {
        _folder: tempfile::TempDir,
        socket: PathBuf,
        serving: std::thread::JoinHandle<()>,
    }

    #[cfg(unix)]
    fn socket_host(does: Does, connections: usize) -> SocketHost {
        socket_host_telling(does, connections, tokio::sync::mpsc::unbounded_channel().0)
    }

    /// As [`socket_host`], handing each board call it reads to `heard`.
    #[cfg(unix)]
    fn socket_host_telling(
        does: Does,
        connections: usize,
        heard: tokio::sync::mpsc::UnboundedSender<HostRequest>,
    ) -> SocketHost {
        use std::io::Write as _;
        let folder = tempfile::tempdir().unwrap();
        let socket = folder.path().join("h.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let serving = std::thread::spawn(move || {
            for _ in 0..connections {
                let Ok((stream, _)) = listener.accept() else { return };
                let mut write = stream.try_clone().unwrap();
                for line in std::io::BufReader::new(stream).lines() {
                    let Ok(line) = line else { break };
                    let Some(frame) =
                        made_up_answer(&line, does, "h1", "b1", &[cf_proto::BROWSER_USE_CAPABILITY], &heard)
                    else {
                        break;
                    };
                    if write.write_all(frame.as_bytes()).is_err() {
                        break;
                    }
                }
            }
        });
        SocketHost { _folder: folder, socket, serving }
    }

    /// `cf4 <args>` on `host`'s socket, as the person or, given a `member` pass, a team member:
    /// its exit code, stdout and stderr.
    #[cfg(unix)]
    fn cf4_on(host: &SocketHost, member: Option<&str>, args: &[&str], stdin: &str) -> (u8, String, String) {
        let mut pairs = Vec::new();
        if let Some(member) = member {
            pairs.extend([("CF4_MEMBER", member), ("CF4_ROLE", "worker")]);
        }
        cf4_with(&host.socket, &pairs, args, stdin)
    }

    /// `cf4 <args>` with `socket` for its host and `pairs` in its environment: its exit code,
    /// stdout and stderr.
    fn cf4_with(socket: &Path, pairs: &[(&str, &str)], args: &[&str], stdin: &str) -> (u8, String, String) {
        let home = socket.parent().unwrap();
        let mut env =
            vec![("CF4_SOCKET", socket.to_string_lossy().into_owned()), ("HOME", home.to_string_lossy().into_owned())];
        env.extend(pairs.iter().map(|(name, value)| (*name, (*value).to_owned())));
        let env = Env::from_pairs(env);
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(&args, &env, home, &mut stdin.as_bytes(), &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    #[test]
    fn member_help_uses_only_the_launch_role_even_if_it_is_not_known_yet() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("no-host");
        for args in [&[][..], &["help"], &["--help"], &["task", "new", "-h"]] {
            let (code, help, _) = cf4_with(&socket, &[], args, "");
            assert_eq!(code, 0);
            assert!(help.contains("cf4 task assign") && help.contains("--to <name>"));
            for role in cf_proto::MemberRole::ALL {
                let (code, help, err) =
                    cf4_with(&socket, &[("CF4_MEMBER", "pass"), ("CF4_ROLE", role.word())], args, "");
                assert_eq!(code, 0, "{err}");
                assert!(help.contains("cf4 inbox"));
                assert_eq!(help.contains("cf4 task new"), role == cf_proto::MemberRole::Chief);
                assert_eq!(help.contains("cf4 task finish"), role.takes_tasks());
                for forbidden in
                    ["cf4 task assign", "--to ", "cf4 task check", "cf4 team remove", "cf4 host stop", "--for "]
                {
                    assert!(!help.contains(forbidden), "{role:?} {forbidden}");
                }
            }
            for vars in [&[("CF4_MEMBER", "pass")][..], &[("CF4_MEMBER", ""), ("CF4_ROLE", "unknown")]] {
                let (code, help, err) = cf4_with(&socket, vars, args, "");
                assert_eq!(code, 0, "{err}");
                assert!(help.starts_with("cf4 inbox") && !help.contains("task"), "{help}");
            }
        }
    }

    #[test]
    fn only_owner_spec_usage_errors_offer_export() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("no-host");
        for args in [&["spec"][..], &["spec", "unknown"]] {
            for vars in [
                &[][..],
                &[("CF4_MEMBER", "pass"), ("CF4_ROLE", "chief")],
                &[("CF4_MEMBER", "pass")],
                &[("CF4_MEMBER", "")],
            ] {
                let (code, out, err) = cf4_with(&socket, vars, args, "");
                assert_eq!(code, 2, "{err}");
                assert!(out.is_empty() && err.contains("status, accept, link"), "{err}");
                assert_eq!(err.contains("export"), vars.is_empty(), "{err}");
            }
        }
    }

    #[test]
    fn member_owner_only_calls_are_refused_before_local_or_remote_connection() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("no-host");
        for vars in [
            &[("CF4_MEMBER", "pass")][..],
            &[("CF4_MEMBER", "pass"), ("CF4_ROLE", "chief")],
            &[("CF4_MEMBER", "pass"), ("CF4_ROLE", "counsel")],
            &[("CF4_MEMBER", "pass"), ("CF4_ROLE", "worker")],
            &[("CF4_MEMBER", "pass"), ("CF4_MACHINE", "unconfigured")],
        ] {
            for args in [
                &["task", "assign", "T-1"][..],
                &["task", "assign", "T-1", "w1"],
                &["task", "assign", "T-1", "--tier", "light"],
                &["task", "assign", "T-1", "--role", "designer"],
                &["task", "new", "Named", "--to", "w1"],
                &["--machine", "unconfigured", "task", "assign", "T-1"],
                &["models", "unknown", "--refresh"],
                &["harnesses"],
                &["spec", "export"],
                &["spec", "export", "--out", "dir"],
            ] {
                let (code, out, err) = cf4_with(&socket, vars, args, "");
                assert_eq!(code, 1, "{args:?} {err}");
                assert!(
                    out.is_empty() && err.contains("only the user") && err.contains("Nothing was sent"),
                    "{args:?} {err}"
                );
            }
        }
    }
    /// The two variables each harness names sessions in, as its launch tells `cf4` of them
    /// (`CF4_SESSION_FROM`, then `CF4_ROOT_SESSION_FROM`). Muse Code's first is the terminal's own
    /// in a sub-agent's shell too, and its second the sub-agent's.
    const AGY: [&str; 2] = ["ANTIGRAVITY_CONVERSATION_ID", "ANTIGRAVITY_ROOT_CONVERSATION_ID"];
    const CODEX: [&str; 2] = ["CODEX_THREAD_ID", "CODEX_SESSION_ID"];
    const MUSE: [&str; 2] = ["MUSE_SESSION_ID", "MUSE_THREAD_ID"];

    /// The shell of a command in a team member's terminal, its harness's two variables holding
    /// `sessions`.
    fn member_shell(named: [&'static str; 2], sessions: [&'static str; 2]) -> Vec<(&'static str, &'static str)> {
        vec![
            ("CF4_MEMBER", "rg-w1"),
            ("CF4_ROLE", "worker"),
            ("CF4_SESSION_FROM", named[0]),
            ("CF4_ROOT_SESSION_FROM", named[1]),
            (named[0], sessions[0]),
            (named[1], sessions[1]),
        ]
    }

    /// A sub-agent's `cf4` (`T-1102`): each board command and the board's MCP servers are refused
    /// before any host is looked for (none is there), and a hook's `session-role` says nothing, not
    /// even the role kept for a host that is gone.
    #[test]
    fn a_sub_agents_command_is_refused_before_the_host_is_reached() {
        let folder = tempfile::tempdir().unwrap();
        let socket = folder.path().join("none.sock");
        let role = folder.path().join("role.md");
        std::fs::write(&role, "You are a worker.").unwrap();
        let refused = format!("cf4: [BOARD_REFUSED] {}\n", cf_harness::session_role::SUB_AGENT_REFUSED);
        for child in [
            member_shell(AGY, ["child", "root"]),
            member_shell(CODEX, ["child", "root"]),
            member_shell(MUSE, ["root", "child"]),
        ] {
            for args in [&["inbox"][..], &["task", "finish", "done"], &["board"], &["mcp"], &["mcp", "member"]] {
                assert_eq!(cf4_with(&socket, &child, args, ""), (1, String::new(), refused.clone()), "{args:?}");
            }
        }
        let child = member_shell(AGY, ["child", "root"]);
        let (code, out, err) = cf4_with(&socket, &child, &["--json", "inbox"], "");
        assert_eq!((code, out.as_str()), (1, ""));
        let said: serde_json::Value = serde_json::from_str(&err).unwrap();
        assert_eq!(said["error"]["code"], "BOARD_REFUSED");
        let start = r#"{"hook_event_name":"SessionStart"}"#;
        let role = role.to_string_lossy();
        for args in [&["session-role", &*role][..], &["session-role", "--quiet"], &["session-role", "--turn"]] {
            assert_eq!(cf4_with(&socket, &child, args, start), (0, String::new(), String::new()), "{args:?}");
        }
        // The guide and the version are no part of the board.
        assert_eq!(cf4_with(&socket, &child, &["help"], "").0, 0);
        // The team member itself, with the same host gone, is told of that.
        assert_eq!(cf4_with(&socket, &member_shell(AGY, ["root", "root"]), &["inbox"], "").0, 2);
    }

    /// The terminal's own agent goes through, its session with its call: where the two names are
    /// the same, and where its harness names only one (an older one, without the other variable) or
    /// an empty one. The person's command, with no pass, is no team member's.
    #[cfg(unix)]
    #[test]
    fn the_terminals_own_agent_and_the_person_are_not_taken_for_a_sub_agent() {
        let without = |mut shell: Vec<(&'static str, &'static str)>, gone: &str| {
            shell.retain(|(name, _)| *name != gone);
            shell
        };
        for (shell, session) in [
            (member_shell(AGY, ["root", "root"]), "root"),
            (member_shell(CODEX, ["root", "root"]), "root"),
            (member_shell(MUSE, ["root", "root"]), "root"),
            (member_shell(AGY, ["root", " root "]), "root"),
            (member_shell(AGY, ["root", ""]), "root"),
            (without(member_shell(AGY, ["root", "root"]), AGY[1]), "root"),
            (without(member_shell(MUSE, ["root", "root"]), MUSE[1]), "root"),
            (without(member_shell(AGY, ["child", "root"]), "CF4_MEMBER"), "child"),
        ] {
            let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
            let host = socket_host_telling(Does::Answers, 1, tell);
            let (code, _, err) = cf4_with(&host.socket, &shell, &["inbox"], "");
            assert_eq!((code, err.as_str()), (0, ""), "{shell:?}");
            match &all(&mut heard)[..] {
                [HostRequest::Board { call: BoardCall::Inbox, session: Some(told), .. }] => assert_eq!(told, session),
                other => panic!("{shell:?}: {other:?}"),
            }
        }
    }

    /// `cf4 session-role --guard`, as Claude Code and Muse Code run it before a call of one of
    /// the board's tools: a deny for a sub-agent's, nothing for the terminal's own agent's and for
    /// what cannot be read, never an error. No host is needed: none is there.
    #[test]
    fn the_guard_hook_denies_a_sub_agents_board_call_with_no_host() {
        let folder = tempfile::tempdir().unwrap();
        let none = folder.path().join("none.sock");
        let guard = |event: &str| {
            cf4_with(&none, &[("CF4_MEMBER", "rg-w1"), ("CF4_ROLE", "worker")], &["session-role", "--guard"], event)
        };
        for tool in ["mcp__cf-board__inbox_read", "mcp__cf_board__inbox_read"] {
            let parent = format!(r#"{{"hook_event_name":"PreToolUse","session_id":"s-1","tool_name":"{tool}"}}"#);
            assert_eq!(guard(&parent), (0, String::new(), String::new()), "{parent}");
            let child = parent.replace('}', r#","agent_id":"a-1"}"#);
            let (code, out, err) = guard(&child);
            assert_eq!((code, err.as_str()), (0, ""), "{child}");
            let said: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!(said["hookSpecificOutput"]["permissionDecision"], "deny");
        }
        for event in ["", "not json"] {
            assert_eq!(guard(event), (0, String::new(), String::new()), "{event:?}");
        }
    }

    /// `m-5570`: `cf4 session-role --permission-timeout` handles both main-session and
    /// background-subagent (`agent_id`) Claude `PermissionRequest` tool prompts without asking
    /// the host, immediately passes through for `AskUserQuestion`, `ExitPlanMode`, `EnterPlanMode`,
    /// and non-`PermissionRequest` events (0ms wait), and returns a non-interrupting `deny` after
    /// the configured timeout (`CF4_CLAUDE_PERMISSION_TIMEOUT_SECS`).
    #[test]
    fn the_permission_timeout_hook_denies_main_and_subagent_tools_and_skips_non_tool_prompts() {
        let folder = tempfile::tempdir().unwrap();
        let none = folder.path().join("none.sock");
        let run_hook = |timeout: &str, event: &str| {
            cf4_with(
                &none,
                &[
                    ("CF4_MEMBER", "rg-r1"),
                    ("CF4_ROLE", "reviewer"),
                    (cf_harness::session_role::PERMISSION_TIMEOUT_ENV, timeout),
                ],
                &["session-role", "--permission-timeout"],
                event,
            )
        };

        // Non-tool prompts and invalid events must exit immediately (no sleep!) even under default 120s.
        let t0 = std::time::Instant::now();
        for skipped in [
            r#"{"hook_event_name":"PermissionRequest","tool_name":"AskUserQuestion","session_id":"s-1"}"#,
            r#"{"hook_event_name":"PermissionRequest","tool_name":"ExitPlanMode","permission_mode":"plan"}"#,
            r#"{"hook_event_name":"PermissionRequest","tool_name":"EnterPlanMode"}"#,
            r#"{"hook_event_name":"PreToolUse","tool_name":"Bash"}"#,
            "not json",
            "",
        ] {
            assert_eq!(run_hook("120", skipped), (0, String::new(), String::new()), "{skipped}");
        }
        assert!(t0.elapsed() < std::time::Duration::from_secs(2), "skipped events must not sleep: {:?}", t0.elapsed());

        // Both main session and background subagent (with `agent_id`) receive a non-interrupting deny
        // after the configured 1s test timeout, with zero host connection required.
        for (label, event) in [
            (
                "main",
                r#"{"hook_event_name":"PermissionRequest","session_id":"s-1","permission_mode":"bypassPermissions","tool_name":"Bash","tool_input":{"command":"rm -rf ."}}"#,
            ),
            (
                "subagent",
                r#"{"hook_event_name":"PermissionRequest","session_id":"s-1","agent_id":"ab16ab572b37bcbfb","agent_type":"general-purpose","permission_mode":"bypassPermissions","tool_name":"Bash","tool_input":{"command":"rm -rf ."}}"#,
            ),
        ] {
            let start = std::time::Instant::now();
            let (code, out, err) = run_hook("1", event);
            let elapsed = start.elapsed();
            assert_eq!((code, err.as_str()), (0, ""), "{label}");
            assert!(elapsed >= std::time::Duration::from_millis(900), "{label} did not wait: {elapsed:?}");
            let said: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!(said["hookSpecificOutput"]["hookEventName"], "PermissionRequest", "{label}");
            assert_eq!(said["hookSpecificOutput"]["decision"]["behavior"], "deny", "{label}");
            assert_eq!(said["hookSpecificOutput"]["decision"]["interrupt"], false, "{label}");
            assert!(
                said["hookSpecificOutput"]["decision"]["message"].as_str().unwrap().contains("timed out after 1s"),
                "{label}: {said}"
            );
        }
    }

    /// `ITR-04`: `cf4 session-role --stop`, as agy runs it as a turn ends: the turn goes on, once,
    /// where the model service's 404 ended the terminal's own agent's. Nothing for any other end
    /// and for what cannot be read, never an error. The host is asked nothing, and hears nothing
    /// of the session.
    #[cfg(unix)]
    #[test]
    fn the_stop_hook_has_agy_go_on_after_a_404_and_asks_the_host_nothing() {
        let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let host = socket_host_telling(Does::Answers, 1, tell);
        let stop = |event: &str| {
            // As agy runs its hooks: its conversation in the environment, and not the root's.
            let shell = [
                ("CF4_MEMBER", "rg-w1"),
                ("CF4_SESSION_FROM", "ANTIGRAVITY_CONVERSATION_ID"),
                ("CF4_ROOT_SESSION_FROM", "ANTIGRAVITY_ROOT_CONVERSATION_ID"),
                ("ANTIGRAVITY_CONVERSATION_ID", "c-1"),
            ];
            cf4_with(&host.socket, &shell, &["session-role", "--stop"], event)
        };
        let nothing = (0, String::new(), String::new());
        let ended = r#"{"hookEventName":"Stop","conversationId":"c-1","rootConversationId":"c-1","terminationReason":"ERROR","continuationActive":false,"fullyIdle":true,"error":"generating and executing: NOT_FOUND (code 404): Requested entity was not found."}"#;
        assert_eq!(stop(ended), (0, r#"{"decision":"continue"}"#.to_owned(), String::new()));
        for (was, is) in [
            (r#""continuationActive":false"#, r#""continuationActive":true"#),
            (r#""fullyIdle":true"#, r#""fullyIdle":false"#),
            (r#""conversationId":"c-1""#, r#""conversationId":"child""#),
            (r#""rootConversationId":"c-1","#, ""),
            ("ERROR", "USER_CANCELED"),
            ("NOT_FOUND (code 404)", "UNAUTHENTICATED (code 401)"),
            ("NOT_FOUND (code 404)", "RESOURCE_EXHAUSTED (code 429)"),
            ("NOT_FOUND (code 404)", "INTERNAL (code 500)"),
        ] {
            let event = ended.replacen(was, is, 1);
            assert_ne!(event, ended);
            assert_eq!(stop(&event), nothing, "{event}");
        }
        for event in ["", "not json", "{}"] {
            assert_eq!(stop(event), nothing, "{event:?}");
        }
        assert!(all(&mut heard).is_empty());
    }

    /// `BC-01`: on the command line a call that fails keeps its exit code (1). The person reads
    /// its words as ever; a team member reads its code before them; `--json` gives one object
    /// with its code and, for a genuine refusal, the host's. A route, store or unknown failure
    /// shows no grant, path or session, to anyone. `cf4 mcp` serves the same codes.
    #[cfg(unix)]
    #[test]
    fn a_call_that_fails_on_the_command_line_keeps_its_exit_code_and_says_its_code() {
        let pass = Some("rg-SECRET-pass");
        let host = socket_host(Does::Refuses, 5);
        assert_eq!(cf4_on(&host, None, &["inbox"], ""), (1, String::new(), "cf4: not yours\n".to_owned()));
        assert_eq!(
            cf4_on(&host, pass, &["inbox"], ""),
            (1, String::new(), "cf4: [BOARD_REFUSED] not yours\n".to_owned())
        );
        for member in [None, pass] {
            let (code, out, err) = cf4_on(&host, member, &["--json", "inbox"], "");
            assert_eq!((code, out.as_str()), (1, ""), "{err}");
            let said: serde_json::Value = serde_json::from_str(&err).unwrap();
            assert_eq!(
                said,
                serde_json::json!({"error": {"code": "BOARD_REFUSED", "hostCode": "refused", "message": "not yours"}})
            );
        }
        let mcp_in = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"inbox_read","arguments":{}}}"#,
            "\n",
        );
        let (code, out, err) = cf4_on(&host, pass, &["mcp"], mcp_in);
        assert_eq!((code, err.as_str()), (0, ""), "{out}");
        let answer: serde_json::Value = serde_json::from_str(out.lines().nth(1).unwrap()).unwrap();
        assert_eq!(answer["result"]["_meta"], serde_json::json!({"errorCode": "BOARD_REFUSED", "hostCode": "refused"}));
        assert_eq!(answer["result"]["content"][0]["text"], "[BOARD_REFUSED] not yours");
        host.serving.join().unwrap();

        for (does, code) in [
            (Does::Errs { code: "store-failed", message: SECRET }, "BOARD_FAILED"),
            (Does::Errs { code: "grant-invalid", message: SECRET }, "GRANT_INVALID"),
            (Does::Errs { code: "x-secret", message: SECRET }, "BOARD_FAILED"),
            (Does::Pongs, "HOST_PROTOCOL"),
        ] {
            let host = socket_host(does, 4);
            let (exit, out, person) = cf4_on(&host, None, &["inbox"], "");
            assert_eq!((exit, out.as_str()), (1, ""), "{person}");
            assert!(person.starts_with("cf4: ") && !person.contains(&format!("[{code}]")), "{person}");
            let (exit, _, member) = cf4_on(&host, pass, &["inbox"], "");
            assert_eq!(exit, 1, "{member}");
            assert!(member.starts_with(&format!("cf4: [{code}] ")), "{member}");
            let (exit, _, json) = cf4_on(&host, pass, &["--json", "inbox"], "");
            assert_eq!(exit, 1, "{json}");
            let said: serde_json::Value = serde_json::from_str(&json).unwrap();
            assert_eq!(said["error"]["code"], code, "{said}");
            assert!(said["error"].get("hostCode").is_none(), "{said}");
            let (exit, mcp_out, mcp_err) = cf4_on(&host, pass, &["mcp"], mcp_in);
            assert_eq!((exit, mcp_err.as_str()), (0, ""));
            for said in [&person, &member, &json, &mcp_out] {
                assert_no_secret(said);
                assert!(!said.contains("x-secret"), "{said}");
            }
            host.serving.join().unwrap();
        }

        // Done: as before.
        let host = socket_host(Does::Answers, 1);
        let (exit, _, err) = cf4_on(&host, pass, &["inbox"], "");
        assert_eq!((exit, err.as_str()), (0, ""));
        host.serving.join().unwrap();
    }

    /// `BC-01` (m-2092): a durable call whose first try reached the host and whose reply was
    /// lost is sent once more, as it was. When that try meets a route, store or other refusal of
    /// the host's (not the board's own answer), its code stays, its words are of that try alone,
    /// and the call's outcome is said to be not known, with the board to be looked at first: no
    /// "nothing was done", no restart, no call again. Nothing more is sent. The board's genuine
    /// refusal, of the call's `op_id`, is given as it is; a call that only looks says nothing of
    /// a first try.
    #[tokio::test]
    async fn a_lost_reply_then_a_refused_try_says_the_calls_outcome_is_not_known() {
        let truthful = |failed: &CallError, unknown: bool| {
            let said = failed.tool_error().display_text();
            assert_no_secret(&said);
            assert_eq!(said.contains("Whether the call was done is not known"), unknown, "{said}");
            if unknown {
                assert!(said.contains("Look at the board before sending it again."), "{said}");
            }
            for wrong in ["Nothing was done", "started again", "restart", "call again", "calling again", "made again"] {
                assert!(!said.contains(wrong), "{said}");
            }
        };
        for (code, served) in [
            ("grant-invalid", "GRANT_INVALID"),
            ("link-not-ready", "LINK_NOT_READY"),
            ("pane-gone", "PANE_GONE"),
            ("no-board", "NO_BOARD"),
            ("store-failed", "BOARD_FAILED"),
            ("teapot", "BOARD_FAILED"),
        ] {
            let (line, made, mut heard) = line_on(Does::Drops, Does::Errs { code, message: SECRET }).await;
            let failed = within_typed(&line, BoardCall::Inbox).await.unwrap_err();
            assert_eq!(failed.code(), served, "{code}");
            assert_eq!(failed.host_code(), None, "{code}");
            assert!(failed.message().contains("asked once more, on a new connection"), "{failed}");
            truthful(&failed, true);
            // Sent twice, as it was, its `op_id` with it; never a third time.
            let asked = all(&mut heard);
            assert_eq!((made.get(), asked.len()), (1, 2), "{code}: {asked:?}");
            assert!(matches!(&asked[0], HostRequest::Board { op_id: Some(_), .. }) && asked[0] == asked[1]);
            assert_eq!(
                within_typed(&line, BoardCall::Show { tasks: None }).await.map(|_| ()).unwrap_err().code(),
                served
            );
            assert_eq!(all(&mut heard).len(), 1, "a later call goes on the new connection, once");
        }
        // The board's genuine refusal of the call sent once more: as it is.
        let (line, _, mut heard) = line_on(Does::Drops, Does::Refuses).await;
        let refused = within_typed(&line, BoardCall::Inbox).await.unwrap_err();
        assert_eq!((refused.message(), refused.host_code()), ("not yours", Some("refused")));
        assert_eq!(all(&mut heard).len(), 2);
        // A call that only looks: refused on the new connection, said of that try alone.
        let (line, _, mut heard) = line_on(Does::Drops, Does::Errs { code: "grant-invalid", message: SECRET }).await;
        let failed = within_typed(&line, BoardCall::Show { tasks: None }).await.unwrap_err();
        assert_eq!(failed.code(), "GRANT_INVALID");
        truthful(&failed, false);
        assert_eq!(all(&mut heard).len(), 2);

        // Not reached again, refused or failing at the new connection itself: nothing more is sent.
        for (again, served) in [
            (CallError::from_host("connection-replaced", SECRET.to_owned()), "CONNECTION_REPLACED"),
            (CallError::from_host("grant-invalid", SECRET.to_owned()), "GRANT_INVALID"),
            (CallError::transport(TransportKind::Unavailable, "the connection to the host failed"), "HOST_UNAVAILABLE"),
        ] {
            for (call, durable) in [(BoardCall::Inbox, true), (BoardCall::Show { tasks: None }, false)] {
                let (tell, mut heard) = tokio::sync::mpsc::unbounded_channel();
                let client = made_up_host(Does::Drops, tell).await.unwrap();
                let tried = Rc::new(std::cell::Cell::new(0));
                let counted = Rc::clone(&tried);
                let again = again.clone();
                let reconnect: Reconnect = Box::new(move || {
                    counted.set(counted.get() + 1);
                    let again = again.clone();
                    Box::pin(async move { Err(again) })
                });
                let line = Line { member: Some("rg-SECRET".to_owned()), ..Line::new(client, Some(reconnect)) };
                let failed = within_typed(&line, call.clone()).await.unwrap_err();
                assert_eq!((failed.code(), failed.host_code()), (served, None), "{call:?}");
                truthful(&failed, durable);
                assert_eq!((tried.get(), all(&mut heard).len()), (1, 1), "{served} {call:?}: sent once only");
            }
        }
    }

    /// `BC-01` (m-2092): `cf4 messages --all --full` on a host whose page names an id cf4
    /// cannot read back: refused with its code, naming nothing the host gave.
    #[cfg(unix)]
    #[test]
    fn a_page_with_an_unreadable_id_is_refused_naming_nothing_the_host_gave() {
        let host = socket_host(Does::Pages { id: "rg-SECRET /Users/someone/board.db" }, 3);
        let full = ["messages", "--all", "--full"];
        let (exit, out, person) = cf4_on(&host, None, &full, "");
        assert_eq!(
            (exit, out.as_str(), person.as_str()),
            (1, "", "cf4: the host gave a message id cf4 cannot read back from; the log was not read whole\n")
        );
        let (exit, _, member) = cf4_on(&host, Some("rg-pass"), &full, "");
        assert_eq!(exit, 1);
        assert!(member.starts_with("cf4: [HOST_PROTOCOL] the host gave a message id"), "{member}");
        let (exit, _, json) = cf4_on(&host, None, &["--json", "messages", "--all", "--full"], "");
        assert_eq!(exit, 1);
        let said: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(said["error"]["code"], "HOST_PROTOCOL", "{said}");
        for said in [&person, &member, &json] {
            assert_no_secret(said);
        }
        host.serving.join().unwrap();
    }

    #[test]
    fn project_add_matrix_routes_lookup_refusals_and_atomic_start_without_writes() {
        let project = |slug: &str| ProjectView {
            auto_quota_recovery: None,
            slug: slug.to_owned(),
            name: slug.to_owned(),
            dir: "/work/demo".to_owned(),
            description: None,
            paused: false,
            specs: None,
            inbox_for_you: None,
            archived: false,
            closed: false,
            workspace: None,
            forked_from: None,
        };
        let req = || ProjectAddArgs {
            dir: "/work/demo".to_owned(),
            name: None,
            new_project: false,
            harness: None,
            model: None,
            effort: None,
            chief_name: None,
            chief_args: Vec::new(),
        };

        // 1. Existing-folder lookup: read-only ProjectLookup, zero writes.
        let mut seen = Vec::new();
        let (call, reply) = run_project_add(req(), |call| {
            seen.push(call);
            Ok(BoardReply::Project { project: project("demo") })
        })
        .unwrap();
        assert_eq!(seen, [BoardCall::ProjectLookup { dir: "/work/demo".to_owned() }]);
        assert_eq!(call, BoardCall::ProjectLookup { dir: "/work/demo".to_owned() });
        assert!(matches!(reply, BoardReply::Project { .. }));

        // 2. Chief creation flags without --new on an existing folder: refused before any write.
        for bad in [
            ProjectAddArgs { harness: Some("pi".to_owned()), ..req() },
            ProjectAddArgs { model: Some("m".to_owned()), ..req() },
            ProjectAddArgs { effort: Some("low".to_owned()), ..req() },
            ProjectAddArgs { chief_name: Some("boss".to_owned()), ..req() },
            ProjectAddArgs { chief_args: vec!["--flag".to_owned()], ..req() },
        ] {
            let mut calls = Vec::new();
            let err = run_project_add(bad, |call| {
                calls.push(call);
                Ok(BoardReply::Project { project: project("demo") })
            })
            .unwrap_err();
            assert_eq!(calls, [BoardCall::ProjectLookup { dir: "/work/demo".to_owned() }]);
            assert_eq!(
                err.message(),
                "project already exists in /work/demo; pass --new to create another project here, or omit Chief \
                 options to look it up"
            );
        }

        // 3. Ambiguous folder (>1 projects): lookup refusal passes straight through, zero writes.
        let mut calls = Vec::new();
        let err = run_project_add(ProjectAddArgs { harness: Some("pi".to_owned()), ..req() }, |call| {
            calls.push(call);
            Err(CallError::from_host(
                "refused",
                "multiple projects already share /work/demo: a, b — pass --new --harness <harness> to create another \
                 project here, or use --project <slug>"
                    .to_owned(),
            ))
        })
        .unwrap_err();
        assert_eq!(calls.len(), 1);
        assert!(err.message().contains("multiple projects already share /work/demo: a, b"), "{err}");

        // 4. Empty folder without --harness: refused before any ProjectStart.
        let mut calls = Vec::new();
        let err = run_project_add(ProjectAddArgs { model: Some("m".to_owned()), ..req() }, |call| {
            calls.push(call);
            Err(CallError::from_host(
                "not-found",
                "no project is in /work/demo; a new project requires a Chief: pass --harness <harness>".to_owned(),
            ))
        })
        .unwrap_err();
        assert_eq!(calls.len(), 1);
        assert!(err.message().contains("a new project requires a Chief: pass --harness <harness>"), "{err}");

        // 5. Empty folder with --harness: Lookup -> not-found -> atomic ProjectStart with Chief.
        let mut calls = Vec::new();
        let (call, reply) = run_project_add(
            ProjectAddArgs {
                name: Some("App".to_owned()),
                harness: Some("codex".to_owned()),
                model: Some("gpt-6".to_owned()),
                effort: Some("high".to_owned()),
                chief_name: Some("boss".to_owned()),
                chief_args: vec!["--flag".to_owned()],
                ..req()
            },
            |call| {
                calls.push(call.clone());
                match call {
                    BoardCall::ProjectLookup { .. } => Err(CallError::from_host("not-found", "none".to_owned())),
                    BoardCall::ProjectStart { .. } => Ok(BoardReply::ProjectStarted {
                        project: project("app"),
                        chief_failed: Some("not installed".to_owned()),
                        not_started: Vec::new(),
                    }),
                    other => panic!("unexpected call: {other:?}"),
                }
            },
        )
        .unwrap();
        assert_eq!(calls.len(), 2);
        assert!(matches!(
            call,
            BoardCall::ProjectStart {
                ref sessions,
                ref dir,
                ref name,
                ref members,
                specs: None,
            } if sessions.is_empty() && dir == "/work/demo"
                && name.as_deref() == Some("App")
                && members.len() == 1
                && members[0].name == "boss"
                && members[0].role == MemberRole::Chief
                && members[0].harness == "codex"
                && members[0].model.as_deref() == Some("gpt-6")
                && members[0].effort.as_deref() == Some("high")
                && members[0].args == ["--flag"]
        ));
        assert!(matches!(reply, BoardReply::ProjectStarted { chief_failed: Some(_), .. }));

        // 6. --new skips lookup and sends ProjectStart directly (defaulting chief name to "chief").
        let mut calls = Vec::new();
        let (call, _) =
            run_project_add(ProjectAddArgs { new_project: true, harness: Some("pi".to_owned()), ..req() }, |call| {
                calls.push(call);
                Ok(BoardReply::ProjectStarted {
                    project: project("demo-2"),
                    chief_failed: None,
                    not_started: Vec::new(),
                })
            })
            .unwrap();
        assert_eq!(calls.len(), 1);
        assert!(matches!(call, BoardCall::ProjectStart { ref members, .. } if members[0].name == "chief"));
    }

    #[tokio::test]
    async fn alpha36_desktop_capability_gate_and_op_id_policy() {
        const CU: &[&str] = &[cf_proto::COMPUTER_USE_CAPABILITY];

        let desktop_calls = [
            BoardCall::DesktopRun { op: cf_proto::DesktopOp::ListApps },
            BoardCall::DesktopStatus,
            BoardCall::DesktopDone,
        ];
        // Without `computer-use`, nothing is sent.
        let (line, _, mut heard) = line_advertising((Does::Answers, &[]), (Does::Answers, &[])).await;
        for call in &desktop_calls {
            let err = within_typed(&line, call.clone()).await.unwrap_err();
            assert_eq!(err.code(), "HOST_UNSUPPORTED", "{call:?}");
        }
        assert!(all(&mut heard).is_empty());

        // With `computer-use`: sent with no `op_id`; `DesktopRun`/`DesktopDone` never replay on drop.
        let (line, _, mut heard) = line_advertising((Does::Answers, CU), (Does::Answers, CU)).await;
        for call in &desktop_calls {
            assert_eq!(within(&line, call.clone()).await, Ok(BoardReply::Heard), "{call:?}");
            let sent = all(&mut heard);
            let [HostRequest::Board { call: sent, op_id, .. }] = &sent[..] else { panic!("{sent:?}") };
            assert_eq!(sent, call);
            assert!(op_id.is_none(), "{call:?} must not carry op_id");
        }
        for call in [BoardCall::DesktopRun { op: cf_proto::DesktopOp::ListApps }, BoardCall::DesktopDone] {
            let (line, _, mut heard) = line_advertising((Does::Drops, CU), (Does::Answers, CU)).await;
            assert!(within_typed(&line, call.clone()).await.is_err(), "{call:?} must not replay after drop");
            assert_eq!(all(&mut heard).len(), 1, "{call:?} must only be sent once");
        }
    }

    /// `T-1929` §4.1: an extended desktop action, or an inspection with a root or a surface, goes
    /// only to a host advertising both `computer-use` and `computer-use-v2`: an older host is sent
    /// nothing (it could read an inspection without its scope, and inspect the wrong one), and the
    /// caller is told it needs updating. The original actions, a plain inspection, `status` and
    /// `done` need `computer-use` alone, as ever.
    #[tokio::test]
    async fn extended_desktop_actions_go_only_to_a_host_with_computer_use_v2() {
        use cf_proto::{DesktopGesture, DesktopKey, DesktopModifier, DesktopOp, DesktopSurface};
        const CU: &[&str] = &[cf_proto::COMPUTER_USE_CAPABILITY];
        const V2_ALONE: &[&str] = &[cf_proto::COMPUTER_USE_EXTENDED_CAPABILITY];
        const BOTH: &[&str] = &[cf_proto::COMPUTER_USE_CAPABILITY, cf_proto::COMPUTER_USE_EXTENDED_CAPABILITY];
        let window = || "win-1".to_owned();
        let element = || "el-1".to_owned();
        let inspect = |root_handle: Option<String>, surface: Option<DesktopSurface>| DesktopOp::InspectWindow {
            window_handle: window(),
            max_depth: Some(8),
            max_nodes: None,
            root_handle,
            surface,
        };
        let run = |op| BoardCall::DesktopRun { op };
        let legacy = [
            run(DesktopOp::ListApps),
            run(DesktopOp::ListWindows { app: None }),
            run(inspect(None, None)),
            run(DesktopOp::InvokeControl { element_handle: element() }),
            run(DesktopOp::SetText { element_handle: element(), text: "x".into(), mode: Default::default() }),
            run(DesktopOp::Scroll {
                element_handle: element(),
                direction: cf_proto::DesktopScrollDirection::Up,
                amount: None,
            }),
            BoardCall::DesktopStatus,
            BoardCall::DesktopDone,
        ];
        let extended = [
            run(inspect(Some(element()), None)),
            run(inspect(None, Some(DesktopSurface::Window))),
            run(DesktopOp::Find {
                window_handle: window(),
                root_handle: None,
                surface: None,
                role: Some("button".into()),
                name: None,
                exact: None,
                limit: None,
            }),
            run(DesktopOp::FocusControl { element_handle: element() }),
            run(DesktopOp::FocusWindow { window_handle: window() }),
            run(DesktopOp::PressKey { window_handle: window(), key: DesktopKey::Tab }),
            run(DesktopOp::Hotkey {
                window_handle: window(),
                modifiers: vec![DesktopModifier::Cmd],
                key: DesktopKey::Comma,
            }),
            run(DesktopOp::Screenshot { window_handle: window() }),
            run(DesktopOp::Pointer {
                window_handle: window(),
                frame_handle: "f-1".into(),
                gesture: DesktopGesture::Click,
                x: 1,
                y: 2,
                to_x: None,
                to_y: None,
            }),
        ];
        for call in &extended {
            let BoardCall::DesktopRun { op } = call else { unreachable!() };
            assert!(op.needs_extended_capability(), "{call:?}");
        }

        // A host of Computer Use v1: the original calls go; no extended one is sent.
        let (line, _, mut heard) = line_advertising((Does::Answers, CU), (Does::Answers, CU)).await;
        for call in &extended {
            let err = within_typed(&line, call.clone()).await.unwrap_err();
            assert_eq!(err.code(), "HOST_UNSUPPORTED", "{call:?}");
            assert!(err.message().contains("before Computer Use v2"), "{err}");
            assert!(err.message().contains("Update ConsensFlow and restart its host"), "{err}");
            assert!(err.message().contains("nothing was sent"), "{err}");
        }
        assert!(all(&mut heard).is_empty());
        for call in &legacy {
            assert_eq!(within(&line, call.clone()).await, Ok(BoardReply::Heard), "{call:?}");
            assert_eq!(all(&mut heard).len(), 1, "{call:?}");
        }

        // `computer-use-v2` alone is no Computer Use: nothing desktop goes.
        let (line, _, mut heard) = line_advertising((Does::Answers, V2_ALONE), (Does::Answers, V2_ALONE)).await;
        for call in legacy.iter().chain(&extended) {
            let err = within_typed(&line, call.clone()).await.unwrap_err();
            assert!(err.message().contains("does not support CF4 computer use"), "{call:?}: {err}");
        }
        assert!(all(&mut heard).is_empty());

        // Both: every call goes, as it is, with no `op_id`.
        let (line, _, mut heard) = line_advertising((Does::Answers, BOTH), (Does::Answers, BOTH)).await;
        for call in legacy.iter().chain(&extended) {
            assert_eq!(within(&line, call.clone()).await, Ok(BoardReply::Heard), "{call:?}");
            let sent = all(&mut heard);
            let [HostRequest::Board { call: sent, op_id: None, .. }] = &sent[..] else { panic!("{sent:?}") };
            assert_eq!(sent, call);
        }
    }

    /// `T-1929` §3.4: a screenshot's reply is answered over MCP with its words, which say its
    /// frame and never its bytes, and its PNG as an image beside them; a failed one, or any other
    /// reply, with words alone.
    #[test]
    fn a_screenshot_reply_goes_to_mcp_as_words_and_an_image() {
        const DATA: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAAB";
        let call = BoardCall::DesktopRun { op: cf_proto::DesktopOp::Screenshot { window_handle: "win-1".into() } };
        let image =
            cf_proto::DesktopImage { mime_type: cf_proto::DesktopImageMime::ImagePng, data_base64: DATA.into() };
        let result = cf_proto::DesktopReply {
            ok: true,
            target_label: "Desktop · Studio".into(),
            disposition: cf_proto::DesktopActionDisposition::DeliveredVerified,
            apps: Vec::new(),
            windows: Vec::new(),
            root: None,
            matches: None,
            frame: Some(cf_proto::DesktopFrame { handle: "f-1".into(), width: 640, height: 480 }),
            image: Some(image.clone()),
            truncated: false,
            incomplete_reason: None,
            message: String::new(),
            error_code: None,
        };
        let role = cf_proto::MemberRole::Worker;
        let request = |call| catalog::ToolCall { call, spec_body: specs_cmd::SpecBodyMode::Compact };
        let screenshot = request(call);
        let output = tool_output(role, &screenshot, BoardReply::DesktopRun { result: result.clone() }, 0).unwrap();
        assert_eq!(output.image, Some(image));
        assert!(output.text.contains("Frame: f-1 (640x480, image/png attached)"), "{}", output.text);
        assert!(!output.text.contains(DATA), "{}", output.text);

        let failed = cf_proto::DesktopReply {
            ok: false,
            error_code: Some(cf_proto::DesktopErrorCode::Permission),
            disposition: cf_proto::DesktopActionDisposition::NotDelivered,
            ..result
        };
        let refused = tool_output(role, &screenshot, BoardReply::DesktopRun { result: failed }, 0).unwrap_err();
        assert_eq!(refused.code, catalog::CatalogError::BOARD_REFUSED);
        assert!(!refused.message.contains(DATA), "{}", refused.message);
        assert_eq!(
            tool_output(role, &request(BoardCall::Show { tasks: None }), BoardReply::Heard, 0).unwrap().image,
            None
        );
    }

    #[test]
    fn desktop_cli_pre_routing_rejects_remote_flags_socket_override_and_missing_member_env() {
        let cwd = Path::new("/work/demo");
        let run = |argv: &[&str], vars: &[(&str, &str)]| -> (u8, String) {
            let args: Vec<String> = argv.iter().map(|s| (*s).to_owned()).collect();
            let env = Env::from_pairs(vars.iter().copied());
            let mut input = std::io::Cursor::new(Vec::<u8>::new());
            let mut out = Vec::<u8>::new();
            let mut err = Vec::<u8>::new();
            let code = run(&args, &env, cwd, &mut input, &mut out, &mut err);
            (code, String::from_utf8(err).unwrap())
        };
        for (argv, vars, expected) in [
            (
                &["--machine", "devbox", "desktop", "status"][..],
                &[("CF4_SOCKET", "/tmp/x.sock"), ("CF4_MEMBER", "g-1")][..],
                "INVALID_ARGUMENT",
            ),
            (
                &["desktop", "status"][..],
                &[("CF4_SOCKET", "/tmp/x.sock"), ("CF4_MEMBER", "g-1"), ("CF4_MACHINE", "devbox")][..],
                "INVALID_ARGUMENT",
            ),
            (
                &["--socket", "/tmp/other.sock", "desktop", "status"][..],
                &[("CF4_SOCKET", "/tmp/x.sock"), ("CF4_MEMBER", "g-1")][..],
                "INVALID_ARGUMENT",
            ),
            (&["desktop", "status"][..], &[("CF4_SOCKET", "/tmp/x.sock")][..], "MEMBER_CONTEXT_MISSING"),
            (&["desktop", "done"][..], &[("CF4_MEMBER", "g-1")][..], "MEMBER_CONTEXT_MISSING"),
            // The concise aliases are the same commands, refused the same way.
            (
                &["--machine", "devbox", "desktop", "inspect", "win-1"][..],
                &[("CF4_SOCKET", "/tmp/x.sock"), ("CF4_MEMBER", "g-1")][..],
                "INVALID_ARGUMENT",
            ),
            (
                &["desktop", "invoke", "el-1"][..],
                &[("CF4_SOCKET", "/tmp/x.sock"), ("CF4_MEMBER", "g-1"), ("CF4_MACHINE", "devbox")][..],
                "INVALID_ARGUMENT",
            ),
            (
                &["--socket", "/tmp/other.sock", "desktop", "inspect", "win-1"][..],
                &[("CF4_SOCKET", "/tmp/x.sock"), ("CF4_MEMBER", "g-1")][..],
                "INVALID_ARGUMENT",
            ),
            (&["desktop", "invoke", "el-1"][..], &[("CF4_SOCKET", "/tmp/x.sock")][..], "MEMBER_CONTEXT_MISSING"),
            // A screenshot's PNG is a desktop call like any other.
            (
                &["--machine", "devbox", "desktop", "screenshot", "win-1", "--png"][..],
                &[("CF4_SOCKET", "/tmp/x.sock"), ("CF4_MEMBER", "g-1")][..],
                "INVALID_ARGUMENT",
            ),
            (&["desktop", "screenshot", "win-1", "--png"][..], &[("CF4_MEMBER", "g-1")][..], "MEMBER_CONTEXT_MISSING"),
        ] {
            let (code, stderr) = run(argv, vars);
            assert_eq!(code, 1, "{argv:?} {vars:?}: {stderr}");
            assert!(stderr.contains(expected), "{argv:?} {vars:?}: {stderr}");
        }
        // A screenshot with no output named is not understood, and nothing is sent.
        let (code, stderr) =
            run(&["desktop", "screenshot", "win-1"], &[("CF4_SOCKET", "/tmp/x.sock"), ("CF4_MEMBER", "g-1")]);
        assert_eq!(code, 2, "{stderr}");
        assert!(stderr.contains("--png") && stderr.contains("--json"), "{stderr}");
    }
}
