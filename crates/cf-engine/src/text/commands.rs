//! Single-source command list per role and channel-aware inbox guidance (`CCB-17`).
//!
//! `cf4`'s parity test verifies `commands(role, has_leads)` stays aligned with
//! `catalog::OPERATIONS` for every role and both `has_leads` values.

use cf_proto::board::HeldWhy;
use cf_proto::{BoardLinkAction, BoardLinkState, BoardLinkView, Coverage, MemberRole, MessageKind};

use super::Channel;

/// One member-facing board operation rendered inside `{commands}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command {
    /// Canonical operation name matching `catalog::Operation::mcp_name`: also the exact MCP
    /// tool name shown on `Channel::Mcp`.
    pub op: &'static str,
    /// Exact CLI form for `Channel::Cli`.
    pub cli: &'static str,
    /// Concise plain-English summary tailored to the caller's role.
    pub what: &'static str,
}

/// Canonical ordered command list visible to `role` (matching `catalog::OPERATIONS` order).
/// For `Chief`, `task_check` is included only when `has_leads` is `true`.
pub fn commands(role: MemberRole, has_leads: bool) -> Vec<Command> {
    commands_for(role, has_leads, false)
}

/// Canonical ordered command list visible to `role`, appending the `browser` command strictly when
/// `browser_enabled` is `true` and `role` is not `Counsel`.
pub fn commands_for(role: MemberRole, has_leads: bool, browser_enabled: bool) -> Vec<Command> {
    commands_for_capabilities(role, has_leads, browser_enabled, false)
}

/// Canonical ordered command list visible to `role`, conditionally appending `browser` and/or
/// `desktop` strictly when enabled and `role` is not `Counsel`.
pub fn commands_for_capabilities(
    role: MemberRole,
    has_leads: bool,
    browser_enabled: bool,
    computer_enabled: bool,
) -> Vec<Command> {
    let mut out = vec![
        Command {
            op: "inbox_read",
            cli: "cf4 inbox",
            // A coordinator's read may bring one member's notes and result on one task together.
            what: if role.coordinates() {
                "Read your inbox when notified (one read per turn; same-task notes and result may arrive together)."
            } else {
                "Read your next unread message (one per turn)."
            },
        },
        Command { op: "role_read", cli: "cf4 role", what: "Re-read your live role brief and team roles." },
    ];
    if role.outlives_tasks() {
        out.push(Command { op: "board_show", cli: "cf4 board", what: "Inspect team members, live status, and tasks." });
        out.push(if role.is_counsel() {
            Command {
                op: "history",
                cli: "cf4 history [--of <name>] [--page <n>] [--find \"<words>\"] [--tools] | --message <m-n>",
                what: "Read your own or a teammate's transcript (other Counsels hidden), or read a message in full by ID.",
            }
        } else {
            Command {
                op: "history",
                cli: "cf4 history [--page <n>] [--find \"<words>\"] [--tools] | --message <m-n>",
                what: "Read or search your past conversations, or read a message in full by ID.",
            }
        });
    }
    if role.is_counsel() {
        out.push(Command {
            op: "messages_log",
            cli: "cf4 messages --all [--task <T-n>] [--before <m-n>] [--limit <n>] [--find \"<words>\"]",
            what: "Read one page of the project's message history, default 50 (read-only; sibling Counsel messages hidden). --find filters by case-insensitive substring search of message bodies.",
        });
    }
    if role.coordinates() {
        out.push(Command {
            op: "task_new",
            // A lead holding two or more features names the one a task is for.
            cli: if role == MemberRole::Lead {
                "cf4 task new \"<title>\" --brief \"<text>\" [--tier <t>] [--role <r>] [--to <name>] [--needs <T-12,T-19>] [--after <T-n>] [--checks <T-1,T-2>] [--blind] [--for <T-n>]"
            } else {
                "cf4 task new \"<title>\" --brief \"<text>\" [--tier <t>] [--role <r>] [--to <name>] [--needs <T-12,T-19>] [--after <T-n>] [--checks <T-1,T-2>] [--blind]"
            },
            what: if role == MemberRole::Chief && has_leads {
                "Create and route a task by tier/role, a feature to leads (role lead, no tier), or directly to one member. Optional checks link non-blocking review target IDs; blind mode enforces CF4 host/board/memory isolation only (shared workspace files, external tools, and personal harness memory lie outside CF4's host boundary)."
            } else {
                "Create and route a task by tier/role or assign directly to one member. Optional checks link non-blocking review target IDs; blind mode enforces CF4 host/board/memory isolation only (shared workspace files, external tools, and personal harness memory lie outside CF4's host boundary)."
            },
        });
        out.push(Command {
            op: "task_assign",
            cli: "cf4 task assign <T-n> <name>",
            what: "Assign a backlog or lined task, or reassign a held or exhausted unread queued task to another eligible worker.",
        });
        out.push(Command {
            op: "task_edit",
            cli: "cf4 task edit <T-n> [--brief \"<text>\"] [--needs <T-12,T-19|none>] [--checks <T-1,T-2|none>]",
            what: "Correct the brief, needs, or non-blocking checks of a task you own before it is given out (backlog or in line); needs and checks are replaced whole.",
        });
    }
    out.push(match role {
        MemberRole::Chief | MemberRole::Counsel => Command {
            op: "task_show",
            cli: "cf4 task show <T-n>",
            what: "Read a task's brief, state, dependencies, and result.",
        },
        MemberRole::Lead => Command {
            op: "task_show",
            cli: "cf4 task show [T-n]",
            what: "Read a task or your open feature (omit id for the feature you hold).",
        },
        _ => Command {
            op: "task_show",
            cli: "cf4 task show [T-n]",
            what: "Re-read the task you hold (or another task by id).",
        },
    });
    if role.holds_work() {
        out.push(if role == MemberRole::Lead {
            Command {
                op: "task_finish",
                cli: "cf4 task finish [T-n] [--outcome success|partial|blocked] [--memory <kind> --topic <t> [--summary \"...\"] [--basis ...] [--limitation ...] [--verdict ...] [--attempt ...] [--supersedes M-n]] \"<result>\"",
                what: "Finish your feature and send its single result to the Chief (name T-n when finishing a reworked feature; optional outcome and optional atomic project-memory entry).",
            }
        } else {
            Command {
                op: "task_finish",
                cli: "cf4 task finish [--outcome success|partial|blocked] [--memory <kind> --topic <t> [--summary \"...\"] [--basis ...] [--limitation ...] [--verdict ...] [--attempt ...] [--supersedes M-n]] \"<result>\"",
                what: "Report your finished result to your delegator (optional outcome and optional atomic project-memory entry).",
            }
        });
    }
    if role.coordinates() {
        out.push(Command {
            op: "task_accept",
            cli: "cf4 task accept <T-n> [--outcome success|partial|blocked]",
            what: "Accept a done worker task (files are already in this folder; optional outcome override: success, partial, or blocked).",
        });
        out.push(Command {
            op: "task_rework",
            cli: "cf4 task rework <T-n> \"<what to change>\"",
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
            cli: "cf4 task check <T-n> [--outcome success|partial|blocked] [--memory <kind> --topic <t> [--summary \"...\"] [--basis ...] [--limitation ...] [--verdict ...] [--attempt ...] [--supersedes M-n]] \"<what you verified>\"",
            what: "Record what you verified of a lead's finished feature (optional outcome override and optional atomic project-memory entry).",
        });
    }
    if role.coordinates() {
        out.push(Command {
            op: "task_cancel",
            cli: "cf4 task cancel <T-n> [\"<reason>\"]",
            what: "Cancel an unfinished task and free its slot. A feature's unfinished tasks go with it; any other task that needs it waits until its needs are edited or it is cancelled.",
        });
        out.push(Command {
            op: "team_use_backup",
            cli: "cf4 team use-backup <name> [--now]",
            what: if role == MemberRole::Chief {
                "Switch a lead or worker to its backup after the current turn (or immediately with now)."
            } else {
                "Switch a worker holding one of your open tasks to its backup."
            },
        });
        out.push(Command { op: "answer", cli: "cf4 answer <m-n> \"<answer>\"", what: "Answer a blocking question." });
    }
    if !role.is_counsel() {
        out.push(match role {
            MemberRole::Chief => Command { op: "ask", cli: "cf4 ask \"<question>\"", what: "Ask the user a question." },
            MemberRole::Lead => Command {
                op: "ask",
                cli: "cf4 ask [T-n] \"<question>\"",
                what: "Ask the Chief a blocking question about a feature.",
            },
            _ => Command {
                op: "ask",
                cli: "cf4 ask \"<question>\"",
                what: "Ask your delegator when blocked, then end your turn to wait for the answer.",
            },
        });
    }
    out.push(match role {
        MemberRole::Chief => Command {
            op: "say",
            cli: "cf4 say <name|person|T-n> [--task <T-n>] \"<text>\"",
            what: with_say_person_inbox!(
                "Message a team member (include task id for a worker task) or `person` (the user).",
                "To `T-n`: added to its brief until its member reads it."
            ),
        },
        MemberRole::Lead => Command {
            op: "say",
            cli: "cf4 say <name|T-n> [--task <T-n>] \"<text>\"",
            what: "Message the Chief or a worker holding your task. To `T-n` you gave: added to its brief until its member reads it.",
        },
        MemberRole::Counsel => Command {
            op: "say",
            cli: "cf4 say <person|chief> \"<text>\"",
            what: with_say_person_inbox!(
                "Message `person` immediately, or draft a message to the Chief (held for user approval)."
            ),
        },
        _ => Command { op: "say", cli: "cf4 say <name> \"<text>\"", what: super::NOTES_GO },
    });
    if role.is_counsel() {
        out.push(Command {
            op: "message_revise",
            cli: "cf4 message revise <m-n> \"<text>\"",
            what: "Rewrite your own draft to the Chief in place while it awaits user approval (same id, still held; refused once approved or declined).",
        });
    }
    out.push(Command {
        op: "memory_search",
        cli: "cf4 memory search [query] [--task T-n] [--kind <k>] [--topic <t>] [--id M-n] [--history] [--limit N]",
        what: "Search this project's CF4 Memory for prior decisions, conventions, failure causes, or earlier findings \
               when relevant to your current work (lexical search with strict filters; history includes superseded, \
               withdrawn, and cancelled memory entries alongside current memory, never raw board history; denied on \
               blind or unclassified tasks).",
    });
    if !role.is_counsel() {
        out.push(Command {
            op: "memory_save",
            cli: "cf4 memory save --kind <k> --topic <t> [--summary \"<text>\" | --summary - | --file <path>] [--basis reported|observed] [--limitation <l>] [--verdict <v>] [--attempt <a>] [--task T-n] [--supersedes M-n]",
            what: "Save a project-scoped CF4 Memory entry for reusable decisions, verified findings, constraints, or \
                   failed attempts worth remembering across tasks (plain-text summary <= 1024 bytes; keep secrets and \
                   diagnostics out).",
        });
        out.push(Command {
            op: "memory_withdraw",
            cli: "cf4 memory withdraw <M-n>",
            what: "Withdraw an outdated or mistaken CF4 Memory entry from default search while keeping it auditable \
                   in history (never deletes history; denied on blind or unclassified tasks).",
        });
    }
    // Native Specs: every member reads them on demand; the Chief and leads keep them.
    out.push(Command {
        op: "spec_list",
        cli: "cf4 spec list [--status active|paused|completed|archived]",
        what: "List specs with progress from criteria and linked tasks.",
    });
    out.push(Command {
        op: "spec_get",
        cli: "cf4 spec get <slug>",
        what: "Read one spec: objective, milestones, criteria, body, links.",
    });
    if role.coordinates() {
        out.extend([
            Command {
                op: "spec_create",
                cli: "cf4 spec create <slug> --title \"<t>\" [--priority high|medium|low] [--objective \"<t>\"] [--body \"<md>\"|-|--file <p>] [--criterion \"<t>\"...] [--milestone \"<id>:<t>[:<st>[:<s>]]\"...]",
                what: "Create a spec when helpful; several may be active at once.",
            },
            Command {
                op: "spec_update",
                cli: "cf4 spec update <slug> [--title...] [--priority...] [--objective...] [--body...|--file <p>] [--criterion \"[<n>:]<t>\"...] [--milestone...] [--recheck <n,n>]",
                what: "Change a spec; criteria/milestones replace the list (keep by number); changed/--recheck criteria are flagged.",
            },
            Command {
                op: "spec_pause",
                cli: "cf4 spec pause <slug>",
                what: "Pause a spec: hold unstarted linked tasks.",
            },
            Command {
                op: "spec_resume",
                cli: "cf4 spec resume <slug>",
                what: "Resume a spec: start held linked tasks when ready.",
            },
            Command {
                op: "spec_status",
                cli: "cf4 spec status <slug> <active|paused|completed|archived>",
                what: "Set a spec's status.",
            },
            Command {
                op: "spec_accept",
                cli: "cf4 spec accept <slug> <n[,n...]> [--undo]",
                what: "Accept/withdraw a criterion (task finish never accepts).",
            },
            Command {
                op: "spec_link_task",
                cli: "cf4 spec link-task <slug> <T-n[,T-n...]>",
                what: "Link a task to a spec (a paused spec holds it).",
            },
            Command {
                op: "spec_unlink_task",
                cli: "cf4 spec unlink-task <slug> <T-n[,T-n...]>",
                what: "Unlink a task from a spec.",
            },
            Command {
                op: "spec_link_memory",
                cli: "cf4 spec link-memory <slug> <M-n[,M-n...]>",
                what: "Link a CF4 Memory entry to a spec.",
            },
            Command {
                op: "spec_unlink_memory",
                cli: "cf4 spec unlink-memory <slug> <M-n[,M-n...]>",
                what: "Unlink a CF4 Memory entry from a spec.",
            },
            Command {
                op: "spec_export",
                cli: "cf4 spec export [<slug>] [--out <dir>]",
                what: "Export specs as portable Markdown.",
            },
        ]);
    }
    if !role.is_counsel() && browser_enabled {
        out.push(Command {
            op: "browser",
            cli: "cf4 browser <open|inspect|click|fill|fill-fields|press|wait|select-tab|close-tab|close-session|request-login|diagnose> ...",
            what: "Control the host's CF4-managed browser (isolated by default, or authenticated when opened by the user) and run allowlisted diagnostics; when a site needs the user's sign-in, request login (opens the CF4 browser for the user and returns at once; after the board note arrives, verify access with open and inspect before reporting success).",
        });
    }
    // The live actions are the host's to say (`cf4 desktop status`): no operation list here, so a
    // launch's argv stays within its bound (`T-1929` §4.3).
    if !role.is_counsel() && computer_enabled {
        out.push(Command {
            op: "desktop",
            cli: "cf4 desktop status",
            what: "Host desktop only. See status for actions. Use done to release.",
        });
    }
    out
}

/// Renders `{commands}` strictly for `channel` (never mixing CLI and MCP in the same brief).
pub fn render_commands(role: MemberRole, channel: Channel, has_leads: bool) -> String {
    render_commands_for_capabilities(role, channel, has_leads, false, false)
}

/// Renders `{commands}` strictly for `channel`, appending the `browser` command strictly when
/// `browser_enabled` is `true` and `role` is not `Counsel`.
pub fn render_commands_for(role: MemberRole, channel: Channel, has_leads: bool, browser_enabled: bool) -> String {
    render_commands_for_capabilities(role, channel, has_leads, browser_enabled, false)
}

/// Renders `{commands}` strictly for `channel`, conditionally appending `browser` and/or
/// `desktop` strictly when enabled and `role` is not `Counsel`.
pub fn render_commands_for_capabilities(
    role: MemberRole,
    channel: Channel,
    has_leads: bool,
    browser_enabled: bool,
    computer_enabled: bool,
) -> String {
    let mut lines: Vec<String> = commands_for_capabilities(role, has_leads, browser_enabled, computer_enabled)
        .into_iter()
        .map(|cmd| match channel {
            Channel::Cli => format!("- `{}` — {}", cmd.cli, cmd.what),
            Channel::Mcp => format!("- `{}` — {}", cmd.op, cmd.what),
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

/// How a member re-reads its role brief, in its own `channel`: said on read under the board's note
/// that the user's global rules changed ([`super::global_rules_changed_body`]), never stored.
pub fn reread_role_brief(channel: Channel) -> &'static str {
    match channel {
        Channel::Cli => "Re-read your role brief with: cf4 role.",
        Channel::Mcp => "Re-read your role brief by calling `role_read`.",
    }
}

/// What a turn's hook tells a terminal whose session was not given its role brief as it is now (one
/// begun anew after the brief changed, a seat that has not read yet), in its own `channel`: where to
/// read it, before anything else. What the brief replaces is said with the brief itself
/// ([`BRIEF_REPLACES_EARLIER`]).
pub fn read_role_brief_first(channel: Channel) -> &'static str {
    match channel {
        Channel::Cli => {
            "This session has not been given your role brief as it is now. Read it now, before anything else, with: \
             cf4 role."
        }
        Channel::Mcp => {
            "This session has not been given your role brief as it is now. Read it now, before anything else, by \
             calling `role_read`."
        }
    }
}

/// The first line of a role brief given to a session that may still hold an older one: its
/// harness's, from the launch, or its conversation's, taken up.
pub const BRIEF_REPLACES_EARLIER: &str = "This role brief replaces the role text and rules this terminal started \
    with. Any section no longer here, such as removed global rules, no longer applies.";

/// What a session-start hook gives, in the member's own `channel`, in place of a live role brief
/// too long for its harness to take from a hook (`GR-06`): where to read it, before anything else.
pub fn role_brief_too_long_for_a_hook(channel: Channel) -> &'static str {
    match channel {
        Channel::Cli => {
            "You are a team member on a ConsensFlow board, and your role brief is too long to give as this \
             session starts. Read it now, before anything else, with: cf4 role."
        }
        Channel::Mcp => {
            "You are a team member on a ConsensFlow board, and your role brief is too long to give as this \
             session starts. Read it now, before anything else, by calling `role_read`."
        }
    }
}

/// A board link's state in a word, and why where the word does not say it (`BC-12`, `BC-13`). A
/// lost link never says its terminal ended, and a held first line never says that it is still in
/// the prompt: neither is known.
pub fn board_link_state(state: BoardLinkState) -> (&'static str, Option<&'static str>) {
    match state {
        BoardLinkState::Connecting => ("connecting", None),
        BoardLinkState::AwaitingReceipt => ("connected", Some("its first message is not read yet")),
        BoardLinkState::PromptHeld => ("held", Some("the board typed its first message but did not enter it")),
        BoardLinkState::Unverified => {
            ("unverified", Some("its board tools have not connected since its first message (not proof of failure)"))
        }
        BoardLinkState::Lost => ("lost", None),
        BoardLinkState::Restarting => ("restarting", Some("its terminal is being started again")),
        BoardLinkState::EndUnconfirmed => {
            ("restart held", Some("its previous terminal could not be confirmed stopped"))
        }
        BoardLinkState::RestartFailed => ("restart failed", None),
    }
}

/// What is to be done about a terminal's board link of `member`'s, and by whom, as its typed
/// action says: nothing when it says none. The board's restart is promised only of a lost link,
/// the one it ever starts again; what only the person can do is told to the person with its
/// commands, and to a team member as the user's. A stop is the whole member's, and says so; it
/// may leave an end unconfirmed again, so the start after it waits for the board to confirm it.
/// With no `screen` to look at of that very terminal (a pane of its own, running or kept as it
/// ended), nobody is sent to one: what there is to see is on the Board.
pub fn board_link_action(link: &BoardLinkView, member: &str, person: bool, screen: bool) -> Option<String> {
    match link.action {
        BoardLinkAction::None => None,
        BoardLinkAction::BoardRestartsWhenSafe => (link.state == BoardLinkState::Lost)
            .then(|| "the board starts its terminal again on the same task once, when nothing is in flight".to_owned()),
        BoardLinkAction::PersonStopThenStart if person => Some(format!(
            "run cf4 team stop {member} to stop all its terminals. Run cf4 team start {member} only after the board \
             confirms all have stopped"
        )),
        BoardLinkAction::PersonStopThenStart => Some(
            "only the user can stop all its terminals and start it again after the board confirms all have stopped"
                .to_owned(),
        ),
        BoardLinkAction::PersonInspect if !screen => {
            let only = if person { "" } else { "only the user can " };
            Some(format!("no screen is available; {only}check this member's status and holds on the Board"))
        }
        BoardLinkAction::PersonInspect if person => {
            let look = if link.state == BoardLinkState::PromptHeld { "check its prompt" } else { "see" };
            let task = link.task.as_ref().map_or_else(String::new, |task| format!(" {task}"));
            Some(format!("{look}: cf4 screen {member}{task}"))
        }
        BoardLinkAction::PersonInspect => Some("only the user can inspect the terminal".to_owned()),
    }
}

/// Whether a Start of a member with these board links is not to be advised by itself: the end of
/// one of its terminals is still awaited, or that terminal is being started again. A Start is of
/// the whole member, so this is of all its terminals; what to do is said by that link's own
/// [`board_link_action`]. The window goes by the same two (`restartPending` in `words.ts`).
pub fn start_waits_for_an_end(links: &[BoardLinkView]) -> bool {
    links.iter().any(|link| matches!(link.state, BoardLinkState::EndUnconfirmed | BoardLinkState::Restarting))
}

/// The reason a terminal's `held` leads with for its board link, for clients that do not read
/// the typed entry. `cf4` takes the same words off again beside the entry, and the window keeps
/// a copy of them (`linkInHeld` in `apps/ui/src/app/words.ts`): all three change together.
pub fn board_link_reason(link: &BoardLinkView, member: &str, person: bool, screen: bool) -> String {
    let (word, why) = board_link_state(link.state);
    let reason = match (link.state, why) {
        (BoardLinkState::PromptHeld | BoardLinkState::Unverified, Some(why)) => why.to_owned(),
        (_, Some(why)) => format!("board link {word}; {why}"),
        (_, None) => format!("board link {word}"),
    };
    match board_link_action(link, member, person, screen) {
        Some(action) => format!("{reason}; {action}"),
        None => reason,
    }
}

/// The same reason as an older host has it, where its words were others: what to do of an end
/// that is not confirmed. Nobody is told these any more: `cf4`, like the window, only takes them
/// off beside the entry, so they stay as that host sends them, word for word.
pub fn older_board_link_reason(link: &BoardLinkView, member: &str, person: bool) -> Option<String> {
    if (link.state, link.action) != (BoardLinkState::EndUnconfirmed, BoardLinkAction::PersonStopThenStart) {
        return None;
    }
    let state_alone = BoardLinkView { action: BoardLinkAction::None, ..link.clone() };
    let reason = board_link_reason(&state_alone, member, person, false);
    Some(if person {
        format!(
            "{reason}; stop it, then start it: cf4 team stop {member}, then cf4 team start {member} (this stops all \
             its terminals)"
        )
    } else {
        format!("{reason}; only the user can stop it and start it")
    })
}

/// How a task holder finishes `task` or asks when blocked, in its own `channel`.
pub(super) fn finish_or_ask(channel: Channel, task: &str) -> String {
    match channel {
        Channel::Cli => {
            format!(
                "When done, run: cf4 task finish {task} \"<result>\". If blocked, run: cf4 ask \"<question>\" and end your turn to wait for the answer."
            )
        }
        Channel::Mcp => {
            format!("When done, call `task_finish` (for {task}). If blocked, call `ask` and end your turn to wait for the answer.")
        }
    }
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
        (_, MessageKind::Task, Some(task)) => Some(format!(
            "Work in this project folder now — reading the brief does not finish it. {}",
            finish_or_ask(channel, task)
        )),
        // A reminder stores what is wrong in plain words; how to finish or ask is said here,
        // in the reader's own channel (`T-123 F12`).
        (_, MessageKind::Nudge, Some(task)) => Some(finish_or_ask(channel, task)),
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

/// Non-diagnostic backup clause `[B]` for a task on hold (`T-1393 §4.2` / `§4.3`), never
/// exposing another team member's cooldown kind.
pub fn held_backup_clause(why: &HeldWhy) -> String {
    match why {
        HeldWhy::NoBackup => "it has no backup".to_owned(),
        HeldWhy::BackupLeft => "its backup left the team".to_owned(),
        HeldWhy::BackupStopped => "its backup is stopped".to_owned(),
        HeldWhy::BackupBusy { task } => format!("its backup is busy with {task}"),
        HeldWhy::BackupHeld { .. } => "its backup cannot take it now".to_owned(),
        HeldWhy::AlreadyMoved | HeldWhy::AlreadySwapped => "it already moved to a backup once".to_owned(),
        HeldWhy::MoveNotCommitted { to } => {
            if to.is_empty() {
                "its move was interrupted".to_owned()
            } else {
                format!("its move to @{to} was interrupted")
            }
        }
    }
}

/// Per-channel action calls for a coordinator reading a refused/held task line (`T-1393 §4.3`).
///
/// Never mixes CLI `cf4` syntax into `Channel::Mcp` or MCP tool names into `Channel::Cli`.
/// Emits a Retry call ONLY for states where a note actually retries the task (never for
/// `MoveNotCommitted`, `Blocked`, `Moving`, `Moved`, or `Swapped`).
pub fn held_task_actions(channel: Channel, task: &str, member: &str, coverage: &Coverage) -> Option<String> {
    let (reassign, cancel) = match channel {
        Channel::Cli => {
            (format!("Reassign: cf4 task assign {task} <name>."), format!("Cancel: cf4 task cancel {task}."))
        }
        Channel::Mcp => (
            format!("Reassign: call `task_assign` with `task_id: \"{task}\"` and `member`."),
            format!("Cancel: call `task_cancel` with `task_id: \"{task}\"`."),
        ),
    };
    match coverage {
        Coverage::Held { why: HeldWhy::MoveNotCommitted { .. } } => Some(format!("{reassign} {cancel}")),
        Coverage::Held { .. } => {
            if member.is_empty() {
                Some(format!("{reassign} {cancel}"))
            } else {
                let retry = match channel {
                    Channel::Cli => format!("Retry: cf4 say {member} --task {task} \"<text>\"."),
                    Channel::Mcp => {
                        format!("Retry: call `say` with `to: \"{member}\"`, `task_id: \"{task}\"` and `body`.")
                    }
                };
                Some(format!("{retry} {reassign} {cancel}"))
            }
        }
        Coverage::Blocked { .. } => Some(if member.is_empty() {
            "Only the user can stop it.".to_owned()
        } else {
            format!("Only the user can stop {member}.")
        }),
        Coverage::Moving { .. } | Coverage::Moved { .. } | Coverage::Swapped { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// BC-12 (`.specs/board-connection`): the words a terminal's `held` leads with for its board
    /// link, literally, for every state as the host sends it, of a task's terminal and of a
    /// standing seat's, to the person and to a team member, with a screen to look at and with
    /// none. The window's own copy (`apps/ui/src/app/words.ts`) and older clients go by them.
    #[test]
    fn board_link_reasons_are_these_words() {
        use BoardLinkAction as Action;
        use BoardLinkState as State;
        const INSPECT: &str = "only the user can inspect the terminal";
        let cases = [
            (State::Connecting, Action::None, "board link connecting", "", ""),
            (State::AwaitingReceipt, Action::None, "board link connected; its first message is not read yet", "", ""),
            (
                State::PromptHeld,
                Action::PersonInspect,
                "the board typed its first message but did not enter it",
                "; check its prompt: cf4 screen w3",
                INSPECT,
            ),
            (
                State::Unverified,
                Action::PersonInspect,
                "its board tools have not connected since its first message (not proof of failure)",
                "; see: cf4 screen w3",
                INSPECT,
            ),
            (State::Lost, Action::PersonInspect, "board link lost", "; see: cf4 screen w3", INSPECT),
            (State::Restarting, Action::None, "board link restarting; its terminal is being started again", "", ""),
            (
                State::EndUnconfirmed,
                Action::PersonStopThenStart,
                "board link restart held; its previous terminal could not be confirmed stopped",
                "; run cf4 team stop w3 to stop all its terminals. Run cf4 team start w3 only after the board confirms \
                 all have stopped",
                "only the user can stop all its terminals and start it again after the board confirms all have stopped",
            ),
            (State::RestartFailed, Action::PersonInspect, "board link restart failed", "; see: cf4 screen w3", INSPECT),
        ];
        for (state, action, reason, person, member) in cases {
            for task in [Some("T-9"), None] {
                let link = BoardLinkView { task: task.map(str::to_owned), state, since_ms: 1, action };
                let screen = if action == Action::PersonInspect { task.map_or("", |_| " T-9") } else { "" };
                assert_eq!(board_link_reason(&link, "w3", true, true), format!("{reason}{person}{screen}"));
                let member = if member.is_empty() { String::new() } else { format!("; {member}") };
                assert_eq!(board_link_reason(&link, "w3", false, true), format!("{reason}{member}"));
                // With no screen of that terminal's nobody is sent to one, whatever its state;
                // anything else that is to be done is as it was.
                if action == Action::PersonInspect {
                    let person = "; no screen is available; check this member's status and holds on the Board";
                    let member = "; no screen is available; only the user can check this member's status and holds on \
                                  the Board";
                    assert_eq!(board_link_reason(&link, "w3", true, false), format!("{reason}{person}"));
                    assert_eq!(board_link_reason(&link, "w3", false, false), format!("{reason}{member}"));
                } else {
                    for for_person in [true, false] {
                        assert_eq!(
                            board_link_reason(&link, "w3", for_person, false),
                            board_link_reason(&link, "w3", for_person, true)
                        );
                    }
                }
            }
        }
        // An older host's words are known for the one entry that had others, and are not today's.
        for (state, ..) in cases {
            for action in
                [Action::None, Action::BoardRestartsWhenSafe, Action::PersonStopThenStart, Action::PersonInspect]
            {
                for task in [Some("T-9"), None] {
                    let link = BoardLinkView { task: task.map(str::to_owned), state, since_ms: 1, action };
                    let older = [true, false].map(|person| older_board_link_reason(&link, "w3", person));
                    if (state, action) == (State::EndUnconfirmed, Action::PersonStopThenStart) {
                        let held = "board link restart held; its previous terminal could not be confirmed stopped";
                        assert_eq!(
                            older,
                            [
                                "stop it, then start it: cf4 team stop w3, then cf4 team start w3 (this stops all its \
                                 terminals)",
                                "only the user can stop it and start it",
                            ]
                            .map(|said| Some(format!("{held}; {said}")))
                        );
                    } else {
                        assert_eq!(older, [None, None], "{state:?} {action:?}");
                    }
                }
            }
        }
        // The board's restart is promised of a lost link alone.
        for (state, ..) in cases {
            let link = BoardLinkView { task: None, state, since_ms: 1, action: Action::BoardRestartsWhenSafe };
            let promised = board_link_action(&link, "w3", true, true);
            assert_eq!(promised.is_some(), state == State::Lost, "{state:?}: {promised:?}");
            for (person, screen) in [(true, false), (false, true), (false, false)] {
                assert_eq!(promised, board_link_action(&link, "w3", person, screen));
            }
        }
    }

    /// `T-1929` §4.3: the desktop hint is these short words on either channel, listing no action
    /// (the host's status says which it runs), and is given to no Counsel and to no terminal
    /// launched without Computer Use.
    #[test]
    fn desktop_hint_is_short_and_lists_no_operation() {
        const HINT: &str = "Host desktop only. See status for actions. Use done to release.";
        for role in [MemberRole::Chief, MemberRole::Lead, MemberRole::Worker, MemberRole::Counsel] {
            assert!(commands_for_capabilities(role, true, true, false).iter().all(|cmd| cmd.op != "desktop"));
            let mcp = render_commands_for_capabilities(role, Channel::Mcp, true, false, true);
            let cli = render_commands_for_capabilities(role, Channel::Cli, true, false, true);
            if role.is_counsel() {
                assert!(!mcp.contains("desktop") && !cli.contains("desktop"), "{role:?}");
                continue;
            }
            assert!(mcp.lines().any(|line| line == format!("- `desktop` — {HINT}")), "{mcp}");
            assert!(cli.lines().any(|line| line == format!("- `cf4 desktop status` — {HINT}")), "{cli}");
            for action in ["list-apps", "inspect", "invoke", "set-text", "screenshot", "pointer", "hotkey"] {
                assert!(!cli.contains(action) && !mcp.contains(action), "{role:?} lists {action}");
            }
        }
    }
}
