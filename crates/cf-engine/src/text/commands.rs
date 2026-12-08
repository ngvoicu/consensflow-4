//! Single-source command list per role and channel-aware inbox guidance (`CCB-17`).
//!
//! `cf4`'s parity test verifies `commands(role, has_leads)` stays aligned with
//! `catalog::OPERATIONS` for every role and both `has_leads` values.

use cf_proto::{MemberRole, MessageKind};

use super::Channel;

/// One member-facing board operation rendered inside `{commands}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command {
    /// Canonical operation name matching `catalog::Operation::mcp_name`.
    pub op: &'static str,
    /// Exact CLI form for `Channel::Cli`.
    pub cli: &'static str,
    /// Exact MCP tool name for `Channel::Mcp`.
    pub mcp: &'static str,
    /// Concise plain-English summary tailored to the caller's role.
    pub what: &'static str,
}

/// Canonical ordered command list visible to `role` (matching `catalog::OPERATIONS` order).
/// For `Chief`, `task_check` is included only when `has_leads` is `true`.
pub fn commands(role: MemberRole, has_leads: bool) -> Vec<Command> {
    let mut out = vec![
        Command {
            op: "inbox_read",
            cli: "cf4 inbox",
            mcp: "inbox_read",
            what: "Read your next unread message (one per turn).",
        },
        Command {
            op: "role_read",
            cli: "cf4 role",
            mcp: "role_read",
            what: "Re-read your live role brief and team roles.",
        },
    ];
    if role.outlives_tasks() {
        out.push(Command {
            op: "board_show",
            cli: "cf4 board",
            mcp: "board_show",
            what: "Inspect team members, live status, and tasks.",
        });
        out.push(if role.is_counsel() {
            Command {
                op: "history",
                cli: "cf4 history [--of <name>] [--page <n>] [--find \"<words>\"] [--tools]",
                mcp: "history",
                what: "Read your own or a teammate's saved transcript (newest first; other Counsels blocked).",
            }
        } else {
            Command {
                op: "history",
                cli: "cf4 history [--page <n>] [--find \"<words>\"] [--tools]",
                mcp: "history",
                what: "Read or search your past conversations (newest first).",
            }
        });
    }
    if role.is_counsel() {
        out.push(Command {
            op: "messages_log",
            cli: "cf4 messages --all",
            mcp: "messages_log",
            what: "Read the project's message history (read-only; sibling Counsel messages hidden).",
        });
        out.push(Command {
            op: "screen_read",
            cli: "cf4 screen <name> [<T-n>]",
            mcp: "screen_read",
            what: "Read a teammate's live terminal screen snapshot (other Counsels blocked).",
        });
    }
    if role.coordinates() {
        out.push(Command {
            op: "task_new",
            cli: "cf4 task new \"<title>\" --brief \"<text>\" [--tier <t>] [--role <r>] [--to <name>] [--needs <T-1,T-2>] [--after <T-n>]",
            mcp: "task_new",
            what: if role == MemberRole::Chief && has_leads {
                "Create and route a task by tier/role, a feature to leads (`role: \"lead\"`), or directly to one member."
            } else {
                "Create and route a task by tier/role or assign directly to one member."
            },
        });
        out.push(Command {
            op: "task_assign",
            cli: "cf4 task assign <T-n> <name>",
            mcp: "task_assign",
            what: "Assign a backlog or waiting task manually.",
        });
    }
    out.push(match role {
        MemberRole::Chief | MemberRole::Counsel => Command {
            op: "task_show",
            cli: "cf4 task show <T-n>",
            mcp: "task_show",
            what: "Read a task's brief, state, dependencies, and result.",
        },
        MemberRole::Lead => Command {
            op: "task_show",
            cli: "cf4 task show [T-n]",
            mcp: "task_show",
            what: "Read a task or your open feature (omit id for the feature you hold).",
        },
        _ => Command {
            op: "task_show",
            cli: "cf4 task show [T-n]",
            mcp: "task_show",
            what: "Re-read the task you hold (or another task by id).",
        },
    });
    if role.holds_work() {
        out.push(if role == MemberRole::Lead {
            Command {
                op: "task_finish",
                cli: "cf4 task finish [T-n] \"<result>\"",
                mcp: "task_finish",
                what: "Finish your feature and send its single result to the Chief (name T-n when finishing a reworked feature).",
            }
        } else {
            Command {
                op: "task_finish",
                cli: "cf4 task finish \"<result>\"",
                mcp: "task_finish",
                what: "Report your finished result to your delegator.",
            }
        });
    }
    if role.coordinates() {
        out.push(Command {
            op: "task_accept",
            cli: "cf4 task accept <T-n>",
            mcp: "task_accept",
            what: "Accept a done worker task (files are already in this folder).",
        });
        out.push(Command {
            op: "task_rework",
            cli: "cf4 task rework <T-n> \"<what to change>\"",
            mcp: "task_rework",
            what: if role == MemberRole::Chief && has_leads {
                "Send a done task back for changes, or reopen a lead's finished feature with a defect."
            } else {
                "Send a done task back for changes."
            },
        });
    }
    if role == MemberRole::Chief && has_leads {
        out.push(Command {
            op: "task_check",
            cli: "cf4 task check <T-n> \"<what you verified>\"",
            mcp: "task_check",
            what: "Record what you verified of a lead's finished feature (notifies the user).",
        });
    }
    if role.coordinates() {
        out.push(Command {
            op: "task_cancel",
            cli: "cf4 task cancel <T-n> [\"<reason>\"]",
            mcp: "task_cancel",
            what: "Cancel an unfinished task and free its slot.",
        });
        out.push(Command {
            op: "team_use_backup",
            cli: "cf4 team use-backup <name> [--now]",
            mcp: "team_use_backup",
            what: if role == MemberRole::Chief {
                "Switch a lead or worker to its backup after the current turn (or immediately with now)."
            } else {
                "Switch a worker holding one of your open tasks to its backup."
            },
        });
        out.push(Command {
            op: "answer",
            cli: "cf4 answer <m-n> \"<answer>\"",
            mcp: "answer",
            what: "Answer a blocking question.",
        });
    }
    if !role.is_counsel() {
        out.push(match role {
            MemberRole::Chief => {
                Command { op: "ask", cli: "cf4 ask \"<question>\"", mcp: "ask", what: "Ask the user a question." }
            }
            MemberRole::Lead => Command {
                op: "ask",
                cli: "cf4 ask [T-n] \"<question>\"",
                mcp: "ask",
                what: "Ask the Chief a blocking question about a feature.",
            },
            _ => Command {
                op: "ask",
                cli: "cf4 ask \"<question>\"",
                mcp: "ask",
                what: "Ask your delegator when blocked.",
            },
        });
    }
    out.push(match role {
        MemberRole::Chief => Command {
            op: "say",
            cli: "cf4 say <name|person> [--task <T-n>] \"<text>\"",
            mcp: "say",
            what: "Message a team member (include task id for a worker task) or `person` (the user).",
        },
        MemberRole::Lead => Command {
            op: "say",
            cli: "cf4 say <name> [--task <T-n>] \"<text>\"",
            mcp: "say",
            what: "Message the Chief or a worker holding your task.",
        },
        MemberRole::Counsel => Command {
            op: "say",
            cli: "cf4 say <person|chief> \"<text>\"",
            mcp: "say",
            what: "Message `person` immediately, or draft a message to the Chief (held for user approval).",
        },
        _ => Command { op: "say", cli: "cf4 say <name> \"<text>\"", mcp: "say", what: super::NOTES_GO },
    });
    out
}

/// Renders `{commands}` strictly for `channel` (never mixing CLI and MCP in the same brief).
pub fn render_commands(role: MemberRole, channel: Channel, has_leads: bool) -> String {
    let mut lines: Vec<String> = commands(role, has_leads)
        .into_iter()
        .map(|cmd| match channel {
            Channel::Cli => format!("- `{}` — {}", cmd.cli, cmd.what),
            Channel::Mcp => format!("- `{}` — {}", cmd.mcp, cmd.what),
        })
        .collect();
    if channel == Channel::Cli {
        lines.push(
            "- For multi-line text or text with backticks/`$`, pass `-` with a quoted heredoc (`<<'EOF'`) or `--file <path>`."
                .to_owned(),
        );
    }
    lines.join("\n")
}

/// Footer under a message written by the user (CLI default).
pub const FROM_THE_PERSON: &str =
    "The user sent this message directly. Act on it now. Reply with: cf4 say person \"<text>\".";

/// Channel-aware footer under a note from the user (`ARCH-18`).
pub fn from_the_person(channel: Channel) -> &'static str {
    match channel {
        Channel::Cli => FROM_THE_PERSON,
        Channel::Mcp => {
            "The user sent this message directly. Act on it now. To reply, call `say` with `to: \"person\"`."
        }
    }
}

/// CLI default action guidance after reading a message.
pub fn guidance(kind: MessageKind, task: Option<&str>, message: &str, from_lead: bool) -> Option<String> {
    guidance_for(Channel::Cli, kind, task, message, from_lead)
}

/// Channel-aware action guidance (`ARCH-18`): MCP tools on `Channel::Mcp`, `cf4` commands on `Channel::Cli`.
pub fn guidance_for(
    channel: Channel,
    kind: MessageKind,
    task: Option<&str>,
    message: &str,
    from_lead: bool,
) -> Option<String> {
    match (channel, kind, task) {
        (Channel::Cli, MessageKind::Task, Some(task)) => Some(format!(
            "Work in this project folder now — reading the brief does not finish it. When done, run: \
             cf4 task finish {task} \"<result>\". If blocked, run: cf4 ask \"<question>\"."
        )),
        (Channel::Mcp, MessageKind::Task, Some(task)) => Some(format!(
            "Work in this project folder now — reading the brief does not finish it. When done, call \
             `task_finish` (for {task}). If blocked, call `ask`."
        )),
        (Channel::Cli, MessageKind::Result, Some(task)) if from_lead => Some(format!(
            "Once verified yourself, record it with: cf4 task check {task} \"<what you verified>\". \
             To send a defect back: cf4 task rework {task} \"<defect>\"."
        )),
        (Channel::Mcp, MessageKind::Result, Some(task)) if from_lead => Some(format!(
            "Once verified yourself, call `task_check` with `task_id: \"{task}\"`. \
             To send a defect back, call `task_rework` with `task_id: \"{task}\"`."
        )),
        (Channel::Cli, MessageKind::Result, Some(task)) => Some(format!(
            "Accept with: cf4 task accept {task}, or request changes with: cf4 task rework {task} \"<what to change>\"."
        )),
        (Channel::Mcp, MessageKind::Result, Some(task)) => Some(format!(
            "Accept by calling `task_accept` with `task_id: \"{task}\"`, or request changes with `task_rework`."
        )),
        (Channel::Cli, MessageKind::Question, _) => {
            Some(format!("Answer with: cf4 answer {message} \"<your answer>\"."))
        }
        (Channel::Mcp, MessageKind::Question, _) => {
            Some(format!("Answer by calling `answer` with `message_id: \"{message}\"`."))
        }
        _ => None,
    }
}
