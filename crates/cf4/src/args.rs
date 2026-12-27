//! What a `cf4` command line asks for: each command is read by the module of what it is about.

use std::path::{Path, PathBuf};

use cf_proto::{BoardCall, BoardTaskFilter};

pub use crate::command_line::TextSource;
use crate::command_line::{looks_like_a_task, no_more, one, unknown_command, Line, Shape};
use crate::rules_cmd::{RulesBlock, RulesOf};
pub use crate::usage::USAGE;
use crate::{
    browser_cmd, consensus_cmd, desktop_cmd, memory_cmd, messages_cmd, projects_cmd, routines_cmd, rules_cmd,
    specs_cmd, tasks_cmd, team_cmd,
};

/// What `cf4 session-role` is run for ([`Command::SessionRole`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionRoleMode {
    /// As a session starts: print the member's role.
    Role,
    /// `--quiet`: tell the host the session the hook names, and print nothing.
    Quiet,
    /// `--notify <payload>`: as `--quiet`, its event given as an argument (Codex's `notify`).
    Notify,
    /// `--turn`: as a turn starts, tell the host the session and print what changed of the team
    /// since the terminal was last told (`BCC-05`).
    Turn,
    /// `--mid-turn`: between the tool calls of a turn, print how many messages wait (`m-8191`).
    MidTurn,
    /// `--guard`: before a call of one of the board's tools, print that it is denied where a
    /// sub-agent makes it, and nothing where the terminal's own agent does. Asks no host.
    Guard,
    /// `--stop`: as an agy turn ends, print that it goes on where the model service's 404 ended
    /// it, and nothing otherwise (`ITR-04`). Asks no host.
    Stop,
    /// `--permission-timeout`: Claude Code `PermissionRequest` hook (`m-5570`); skips non-tool
    /// interactive prompts immediately, otherwise waits up to 120s (or test override in `1..=120s`)
    /// and prints a non-interrupting `deny` decision if still unattended. Asks no host.
    PermissionTimeout,
    StatusLine,
    StopFailure,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help,
    Mcp,
    /// `cf4 mcp member`: a team member's own board MCP server, as an opted-in terminal starts it
    /// (`BC-04`). Its host, pass and role come from the terminal's launch alone
    /// (`CF4_SOCKET`, `CF4_MEMBER`, `CF4_ROLE`): never the person, a default socket, a project or
    /// a remote machine.
    McpMember,
    /// Run by a harness's own hook, and by nobody else: as a session starts it prints the
    /// member's live role (falling back to this file if offline) for a session of the terminal's
    /// own; or does what `mode` says. Never an error.
    SessionRole {
        role: Option<PathBuf>,
        mode: SessionRoleMode,
        payload: Option<String>,
    },
    Board {
        watch: bool,
        tasks: Option<BoardTaskFilter>,
    },
    /// What a member's terminal shows now: its oldest task's, or the one of the task named
    /// (`T-<n>`).
    Screen {
        member: String,
        task: Option<String>,
    },
    /// CLI-only full-log read walking every page back to the start.
    MessagesFull,
    /// `cf4 project add [dir] [--name <name>] [--new] [--harness <harness>] [--model <model>]
    /// [--effort <effort>] [--chief-name <name>] [-- <chief-args...>]`: look up the one project
    /// in `dir` when no `--new` and no Chief creation options are passed, or create a new project
    /// with its mandatory Chief atomically and start the Chief's terminal.
    ProjectAdd {
        dir: String,
        name: Option<String>,
        new_project: bool,
        harness: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        chief_name: Option<String>,
        chief_args: Vec<String>,
    },
    /// `cf4 rules (--project <slug>|--default) [show [<all|role>]]`: every block, or one.
    RulesShow {
        of: RulesOf,
        block: Option<RulesBlock>,
    },
    /// `cf4 rules (--project <slug>|--default) set|clear <all|role>`: one block's text, none to clear it.
    RulesSet {
        of: RulesOf,
        block: RulesBlock,
        text: String,
    },
    HostStop,
    /// Content-free diagnostic report of host, SQLite store, logs, and harnesses (`ARCH-10`).
    Doctor,
    /// `cf4 --version`, `cf4 -V`: this program's version, and the local host's when it answers.
    Version,
    /// Run on the host's computer by ssh: this program's input and output joined to the host.
    Relay,
    /// Serves a saved remote machine from `machines.json` over one persistent multiplexed SSH
    /// session (`RM-05`). Works on macOS, Linux, and Windows.
    RemoteStart {
        machine: String,
    },
    /// `cf4 spec export [<slug>] --out <dir>`: the portable bundle, written under `dir` (relative
    /// to the folder `cf4` runs in) once every path in it is checked, never over what is there.
    SpecExport {
        slug: Option<String>,
        dir: PathBuf,
    },
    /// `cf4 spec accept|link <slug> <a,b,...>` with two
    /// or more items: one call each, sent in turn, stopping at the first that fails.
    SpecBatch {
        calls: Vec<BoardCall>,
    },
    /// `cf4 desktop screenshot <window> --png` and `cf4 browser screenshot --png`: the PNG bytes to
    /// stdout, never a terminal, with what they show on stderr (`T-1929` §3.4).
    Png(BoardCall),
    Call(BoardCall),
}

impl Command {
    /// Whether it drives this host's desktop: run strictly on the terminal's own local host.
    pub fn is_desktop(&self) -> bool {
        matches!(
            self,
            Self::Png(BoardCall::DesktopRun { .. })
                | Self::Call(BoardCall::DesktopRun { .. } | BoardCall::DesktopStatus | BoardCall::DesktopDone)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub socket: Option<PathBuf>,
    pub project: Option<String>,
    pub machine: Option<String>,
    pub json: bool,
    pub spec_body: specs_cmd::SpecBodyMode,
    pub command: Command,
    pub text_source: Option<TextSource>,
}

fn shape_of(verb: &[&str]) -> Shape {
    match verb {
        [] => Shape { switches: &["--version"], ..Shape::default() },
        ["board" | "status", ..] => Shape { switches: &["--watch", "--active", "--waiting"], ..Shape::default() },
        ["session-role", ..] => Shape {
            switches: &[
                "--quiet",
                "--notify",
                "--turn",
                "--mid-turn",
                "--guard",
                "--stop",
                "--status-line",
                "--stop-failure",
                "--permission-timeout",
            ],
            ..Shape::default()
        },
        ["models", ..] => Shape { switches: &["--refresh"], ..Shape::default() },
        ["project" | "specs", ..] => projects_cmd::shape(verb),
        ["team", ..] => team_cmd::shape(verb),
        ["task", ..] => tasks_cmd::shape(verb),
        ["ask" | "say" | "answer" | "message" | "messages" | "history", ..] => messages_cmd::shape(verb),
        ["memory", ..] => memory_cmd::shape(verb),
        ["consensus", ..] => consensus_cmd::shape(verb),
        ["routine", ..] => routines_cmd::shape(verb),
        ["rules", ..] => rules_cmd::shape(verb),
        ["spec", ..] => specs_cmd::shape(verb),
        ["browser", ..] => browser_cmd::shape(verb),
        ["desktop", ..] => desktop_cmd::shape(verb),
        _ => Shape::default(),
    }
}

pub fn parse(args: &[String], cwd: &Path) -> Result<Invocation, String> {
    parse_for(args, cwd, false)
}

pub(crate) fn parse_for(args: &[String], cwd: &Path, member: bool) -> Result<Invocation, String> {
    let mut line = Line::read(args, shape_of)?;
    let socket = line.option("--socket").map(PathBuf::from);
    let project = line.option("--project");
    let machine = line.option("--machine");
    let json = line.switch("--json");
    let mut spec_body = specs_cmd::SpecBodyMode::Compact;
    if line.asks_for_help() {
        return Ok(Invocation { socket, project, machine, json, spec_body, command: Command::Help, text_source: None });
    }

    let named: Vec<String> = line.all.iter().take(2).cloned().collect();
    let mut verb: Vec<&str> = named.iter().map(String::as_str).collect();
    if let ["desktop", command] = verb.as_mut_slice() {
        *command = desktop_cmd::subcommand_of(command);
    }
    let command = match verb.as_slice() {
        [] if line.switch("--version") => Command::Version,
        ["-V", ..] => {
            no_more(&line.all, 1, "-V")?;
            Command::Version
        }
        [] | ["help" | "--help" | "-h", ..] => Command::Help,
        // A harness's hook is never an error, whatever it is handed.
        ["session-role", ..] => {
            let mode = if line.switch("--notify") {
                SessionRoleMode::Notify
            } else if line.switch("--turn") {
                SessionRoleMode::Turn
            } else if line.switch("--mid-turn") {
                SessionRoleMode::MidTurn
            } else if line.switch("--quiet") {
                SessionRoleMode::Quiet
            } else if line.switch("--guard") {
                SessionRoleMode::Guard
            } else if line.switch("--status-line") {
                SessionRoleMode::StatusLine
            } else if line.switch("--stop-failure") {
                SessionRoleMode::StopFailure
            } else if line.switch("--stop") {
                SessionRoleMode::Stop
            } else if line.switch("--permission-timeout") {
                SessionRoleMode::PermissionTimeout
            } else {
                SessionRoleMode::Role
            };
            let notify = mode == SessionRoleMode::Notify;
            let first = line.words.get(1).or_else(|| line.after.first()).cloned();
            return Ok(Invocation {
                socket,
                project,
                machine,
                json,
                spec_body,
                command: Command::SessionRole {
                    role: (!notify).then(|| first.as_ref().map(PathBuf::from)).flatten(),
                    mode,
                    payload: notify.then_some(first).flatten(),
                },
                text_source: None,
            });
        }
        // Exactly these two words, before any `--`: read before the plain server, which a
        // member's own must never become. Where its host and project are is the launch's to say.
        ["mcp", "member"] if line.words.len() == 2 && line.after.is_empty() => {
            if let Some(routed) =
                [("--socket", socket.is_some()), ("--project", project.is_some()), ("--machine", machine.is_some())]
                    .into_iter()
                    .find_map(|(name, given)| given.then_some(name))
            {
                return Err(format!(
                    "cf4 mcp member takes no {routed}: its host is CF4_SOCKET alone, as its terminal was started"
                ));
            }
            Command::McpMember
        }
        ["mcp", ..] => {
            no_more(&line.all, 1, "mcp")?;
            Command::Mcp
        }
        ["host", "stop"] => {
            no_more(&line.all, 2, &line.written)?;
            Command::HostStop
        }
        ["doctor", ..] => {
            no_more(&line.all, 1, "doctor")?;
            Command::Doctor
        }
        ["relay", ..] => {
            no_more(&line.all, 1, "relay")?;
            Command::Relay
        }
        ["remote", "start"] => {
            no_more(&line.all, 3, "remote start")?;
            Command::RemoteStart { machine: one(&line.all, 2, "the saved machine's name or id")?.to_owned() }
        }
        ["board" | "status", ..] => {
            no_more(&line.all, 1, verb[0])?;
            let watch = line.switch("--watch");
            let active = line.switch("--active");
            let waiting = line.switch("--waiting");
            if active && waiting {
                return Err("choose either --active or --waiting, not both".to_owned());
            }
            let tasks = if active {
                Some(BoardTaskFilter::Active)
            } else if waiting {
                Some(BoardTaskFilter::Waiting)
            } else {
                None
            };
            Command::Board { watch, tasks }
        }
        ["screen", ..] => {
            no_more(&line.all, 3, "screen")?;
            let task = line.all.get(2).map(|task| {
                if looks_like_a_task(task) {
                    Ok(task.to_uppercase())
                } else {
                    Err(format!("cf4 screen <name> [<T-n>]: {task:?} does not name a task"))
                }
            });
            Command::Screen { member: one(&line.all, 1, "which team member")?.to_owned(), task: task.transpose()? }
        }
        ["inbox", ..] => {
            no_more(&line.all, 1, "inbox")?;
            Command::Call(BoardCall::Inbox)
        }
        ["role", ..] => {
            no_more(&line.all, 1, "role")?;
            Command::Call(BoardCall::RoleBrief)
        }
        ["harnesses", ..] => {
            no_more(&line.all, 1, "harnesses")?;
            Command::Call(BoardCall::Harnesses)
        }
        ["models", ..] => {
            no_more(&line.all, 2, "models")?;
            Command::Call(BoardCall::Models {
                harness: one(&line.all, 1, "which harness")?.to_owned(),
                refresh: line.switch("--refresh"),
            })
        }
        ["project" | "specs", ..] => projects_cmd::parse(&mut line, &verb, cwd, machine.is_some())?,
        ["team", ..] => team_cmd::parse(&mut line, &verb)?,
        ["task", ..] => tasks_cmd::parse(&mut line, &verb)?,
        ["ask" | "say" | "answer" | "message" | "messages" | "history", ..] => messages_cmd::parse(&mut line, &verb)?,
        ["memory", ..] => memory_cmd::parse(&mut line, &verb)?,
        ["consensus", ..] => consensus_cmd::parse(&mut line, &verb)?,
        ["routine", ..] => routines_cmd::parse(&mut line, &verb)?,
        ["rules", ..] => rules_cmd::parse(&mut line, &verb, project.is_some())?,
        ["spec", ..] => {
            let (command, shown) = specs_cmd::parse(&mut line, &verb, member)?;
            spec_body = shown;
            command
        }
        ["browser", ..] => browser_cmd::parse(&mut line, &verb, cwd, json)?,
        ["desktop", ..] => desktop_cmd::parse(&mut line, &verb, json)?,
        other => return Err(unknown_command(other)),
    };
    // Every option a command lists is taken above. One left here is a slip in the module that
    // reads it, and it is said rather than dropped.
    if let Some(unread) = line.unread() {
        let written = line.written;
        return Err(format!("cf4 {written} takes no {unread}. To write {unread} as text, put it after --"));
    }
    Ok(Invocation { socket, project, machine, json, spec_body, command, text_source: line.text_source })
}

#[cfg(test)]
#[path = "args_tests.rs"]
mod tests;
