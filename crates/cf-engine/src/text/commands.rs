//! Single-source command list per role and channel-aware inbox guidance (`CCB-17`).
//!
//! `cf4`'s parity test verifies `commands(role)` stays aligned with
//! `catalog::OPERATIONS` for every role.

use cf_proto::{BoardLinkAction, BoardLinkState, BoardLinkView, MemberRole, MessageKind};

use super::{BriefRole, Channel};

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
pub fn commands(role: MemberRole) -> Vec<Command> {
    commands_for(role, false)
}

/// Canonical ordered command list visible to `role`, appending the `browser` command strictly when
/// `browser_enabled` is `true`.
pub(crate) fn commands_for(role: MemberRole, browser_enabled: bool) -> Vec<Command> {
    commands_for_capabilities(role, browser_enabled, false)
}

/// Canonical ordered command list visible to `role`, appending `browser` and/or `desktop` strictly
/// when enabled.
pub fn commands_for_capabilities(
    role: impl Into<BriefRole>,
    browser_enabled: bool,
    computer_enabled: bool,
) -> Vec<Command> {
    let place = role.into();
    let role = place.role();
    let mut out = vec![
        Command {
            op: "inbox_read",
            cli: "cf4 inbox",
            what: "Read once per turn. Notes and result may be grouped by task.",
        },
        Command { op: "role_read", cli: "cf4 role", what: "Reread your role and team." },
    ];
    if role.outlives_tasks() {
        out.push(Command { op: "board_show", cli: "cf4 board", what: "See team status and tasks." });
        out.push(if role.is_counsel() {
            Command {
                op: "history",
                cli: "cf4 history [--of <name>] [--page <n>] [--find \"<words>\"] [--tools] | --message <m-n>",
                what: "Read transcripts (other Counsels hidden) or read a message by ID.",
            }
        } else {
            Command {
                op: "history",
                cli: "cf4 history [--page <n>] [--find \"<words>\"] [--tools] | --message <m-n>",
                what: "Search your conversations or read a message by ID.",
            }
        });
    }
    if role.is_counsel() {
        out.push(Command {
            op: "messages_log",
            cli: "cf4 messages --all [--task <T-n>] [--before <m-n>] [--limit <n>] [--find \"<words>\"]",
            what: "Search messages excluding other Counsels.",
        });
    }
    if role.coordinates() {
        out.push(Command {
            op: "task_new",
            cli: "cf4 task new \"<title>\" --brief \"<text>\" [--tier <t>] [--role <r>] [--needs <T-12,T-19>] [--after <T-n>] [--checks <T-1,T-2>] [--spec <slug[,slug...]>] [--blind]",
            what: "Create a task. Unrouted tasks stay in backlog. Checks never block. Blind isolates CF4 board and memory.",
        });
        out.push(Command {
            op: "task_edit",
            cli: "cf4 task edit <T-n> [--brief \"<text>\"] [--needs <T-12,T-19|none>] [--checks <T-1,T-2|none>]",
            what: "Edit brief, needs, or checks before dispatch (lists replace whole).",
        });
    }
    out.push(match role {
        MemberRole::Chief | MemberRole::Counsel => {
            Command { op: "task_show", cli: "cf4 task show <T-n>", what: "Inspect a task." }
        }
        _ => Command { op: "task_show", cli: "cf4 task show [T-n]", what: "Read task details." },
    });
    if role.takes_tasks() {
        out.push(Command {
            op: "task_finish",
            cli: "cf4 task finish [T-n] [--outcome success|partial|blocked] \
                  [--memory decision|finding|verification --topic requirement|choice|change|risk|test|gap \
                  [--summary \"...\"] [--limitation ...] [--verdict ...] \
                  [--supersedes M-n]] \"<result>\"",
            what: "Report results with optional memory.",
        });
    }
    if role.coordinates() {
        out.push(Command {
            op: "task_accept",
            cli: "cf4 task accept <T-n> [--outcome success|partial|blocked]",
            what: "Accept work and confirm outcome.",
        });
        out.push(Command {
            op: "task_rework",
            cli: "cf4 task rework <T-n> \"<what to change>\"",
            what: "Return work for changes.",
        });
        out.push(Command {
            op: "task_cancel",
            cli: "cf4 task cancel <T-n> [\"<reason>\"]",
            what: "Cancel work. Dependents stay blocked.",
        });
        out.push(Command { op: "answer", cli: "cf4 answer <m-n> \"<answer>\"", what: "Answer a blocking question." });
    }
    if !role.is_counsel() {
        out.push(match role {
            MemberRole::Chief => Command { op: "ask", cli: "cf4 ask \"<question>\"", what: "Ask the user a question." },
            _ => Command { op: "ask", cli: "cf4 ask \"<question>\"", what: "Ask your delegator when blocked." },
        });
    }
    out.push(match role {
        MemberRole::Chief => Command {
            op: "say",
            cli: "cf4 say <name|person|T-n> [--task <T-n>] \"<text>\"",
            what: with_say_person_inbox!(
                "Message a teammate (include task ID for workers) or person.",
                "Before first read, T-n amends the brief."
            ),
        },
        MemberRole::Counsel => Command {
            op: "say",
            cli: "cf4 say <person|chief> \"<text>\"",
            what: with_say_person_inbox!("Message person, or draft a message to the Chief (held for user approval)."),
        },
        _ => Command { op: "say", cli: "cf4 say <name> \"<text>\"", what: super::NOTES_GO },
    });
    if role.is_counsel() {
        out.push(Command {
            op: "message_revise",
            cli: "cf4 message revise <m-n> \"<text>\"",
            what: "Revise a pending Chief draft.",
        });
    }
    out.extend(consensus_commands(place));
    if role.is_counsel() {
        out.push(Command {
            op: "routine_list",
            cli: "cf4 routine list",
            what: "List the project's routines, on and off.",
        });
        out.push(Command {
            op: "routine_draft",
            cli: "cf4 routine draft --name \"<name>\" --prompt \"<text>\"|-|--file <path> --members <c1[,c2...]> [--days <mon,thu...> --times <HH:MM[,...]> --timezone <IANA>] [--coordinated] [--timeout <min>]",
            what: "Draft a routine for the user. It is always saved off: the user reviews it and turns it on. Without days, times and timezone it is on demand: it runs only when the user presses Run now.",
        });
    }
    out.push(Command {
        op: "memory_search",
        cli: "cf4 memory search [query] [--task T-n] [--kind decision|finding|verification] \
              [--topic requirement|choice|change|risk|test|gap] [--id M-n] [--history] [--limit N]",
        what: "Find memory by ID, task, topic or kind.",
    });
    if !role.is_counsel() {
        out.push(Command {
            op: "memory_save",
            cli: "cf4 memory save --kind decision|finding|verification \
                  --topic requirement|choice|change|risk|test|gap [--summary \"<text>\" | --summary - | --file <path>] \
                  [--limitation <l>] [--verdict <v>] [--task T-n] [--supersedes M-n]",
            what:
                "Save one lesson, stated first. Tasks see only about 200 characters. Exclude secrets and diagnostics.",
        });
        out.push(Command {
            op: "memory_withdraw",
            cli: "cf4 memory withdraw <M-n>",
            what: "Hide from search, retain history.",
        });
    }
    // Native Specs: every member reads them on demand; the Chief keeps them.
    out.push(Command {
        op: "spec_list",
        cli: "cf4 spec list [--status active|paused|completed|archived]",
        what: "List specs and progress.",
    });
    out.push(Command {
        op: "spec_get",
        cli: "cf4 spec get <slug> [--section \"<heading>\" | --full]",
        what: "Target a section. Read all only if needed.",
    });
    if role.coordinates() {
        out.extend([
            Command {
                op: "spec_create",
                cli: "cf4 spec create <slug> --title \"<t>\" [--priority high|medium|low] [--objective \"<t>\"] [--body \"<md>\"|-|--file <p>] [--criterion \"<t>\"...] [--milestone \"<id>:<t>[:<st>[:<s>]]\"...]",
                what: "Create a native spec.",
            },
            Command {
                op: "spec_update",
                cli: "cf4 spec update <slug> [--title...] [--priority...] [--objective...] [--body...|--file <p>] [--criterion \"[<n>:]<t>\"...] [--milestone...] [--recheck <n,n>]",
                what: "Update a spec (criteria/milestones replace whole; changed criteria need recheck).",
            },
            Command {
                op: "spec_status",
                cli: "cf4 spec status <slug> <active|paused|completed|archived>",
                what: "Paused holds unstarted linked tasks.",
            },
            Command {
                op: "spec_accept",
                cli: "cf4 spec accept <slug> <n[,n...]> [--undo]",
                what: "Batch accept verified criteria or undo.",
            },
            Command {
                op: "spec_link",
                cli: "cf4 spec link <slug> <T-n|M-n[,...]> [--remove]",
                what: "Link or unlink tasks and memory.",
            },
        ]);
    }
    if browser_enabled {
        out.push(Command {
            op: "browser",
            cli: "cf4 browser <open|inspect|screenshot|click|hover|scroll|fill|fill-fields|upload|download|press|wait|select-tab|close-tab|close-session|request-login|diagnose> ...",
            what: "Control the CF4 browser (isolated by default) or run diagnostics. Use it instead of your harness's own browser tools. For sign-in, request login, await the board note, then verify access with open and inspect.",
        });
    }
    // The live actions are the host's to say (`cf4 desktop status`): no operation list here, so a
    // launch's argv stays within its bound (`T-1929` §4.3).
    if computer_enabled {
        out.push(Command {
            op: "desktop",
            cli: "cf4 desktop status",
            what: "Host desktop only. See status for actions. Use done to release.",
        });
    }
    out
}

/// The commands of a Consensus round. A Counsel outside the group has those a routine's round takes.
fn consensus_commands(place: BriefRole) -> Vec<Command> {
    let asked = [
        Command { op: "consensus_show", cli: "cf4 consensus show [<n>]", what: "Reread a round you were asked in." },
        Command {
            op: "consensus_reply",
            cli: "cf4 consensus reply \"<text>\" [--round <n>]",
            what: "Reply to what the board asked you in a round. A routine asks in one as well.",
        },
    ];
    match place {
        BriefRole::Member(role) if role.is_counsel() => asked.into(),
        BriefRole::Member(_) => Vec::new(),
        BriefRole::ConsensusCoordinator => vec![
            Command {
                op: "consensus_ask",
                cli: "cf4 consensus ask \"<question>\" [--title \"<t>\"] [--context \"<text>\"] [--to <c1,c2>] [--round <n>] [--parent <n>] [--replace] | --followup|--verify \"<question>\" [--to <c1,c2>]",
                what: "Ask the group, or start a noted round. A follow-up or a claim to verify goes on with the open round.",
            },
            Command {
                op: "consensus_amend",
                cli: "cf4 consensus amend \"<text>\" [--round <n>]",
                what: "Add to the active question. Only those who have not replied are told.",
            },
            Command {
                op: "consensus_note",
                cli: "cf4 consensus note \"<title>\" --question \"<question>\" [--context \"<text>\"]",
                what: "Note a topic for later. Starts nothing.",
            },
            Command {
                op: "consensus_close",
                cli: "cf4 consensus close \"<synthesis>\" [--round <n>]",
                what: "End the active round and save its synthesis.",
            },
            Command {
                op: "consensus_list",
                cli: "cf4 consensus list [--find \"<words>\"] [--before <n>] [--limit <n>]",
                what: "List rounds and noted topics.",
            },
            Command {
                op: "consensus_show",
                cli: "cf4 consensus show [<n>]",
                what: "Read a round, its status and what is open of it.",
            },
        ],
        BriefRole::ConsensusParticipant => {
            let clarify = Command {
                op: "consensus_clarify",
                cli: "cf4 consensus clarify \"<question>\" [--round <n>]",
                what: "Ask the user what you need to know before you can reply. Not in a routine round.",
            };
            asked.into_iter().chain([clarify]).collect()
        }
    }
}

/// Renders `{commands}` strictly for `channel` (never mixing CLI and MCP in the same brief).
#[cfg(test)]
pub(crate) fn render_commands(role: MemberRole, channel: Channel) -> String {
    render_commands_for_capabilities(role, channel, false, false)
}

/// Renders `{commands}` strictly for `channel`, appending the `browser` command strictly when
/// `browser_enabled` is `true`.
#[cfg(test)]
pub(crate) fn render_commands_for(role: MemberRole, channel: Channel, browser_enabled: bool) -> String {
    render_commands_for_capabilities(role, channel, browser_enabled, false)
}

/// Renders `{commands}` strictly for `channel`, appending `browser` and/or `desktop` strictly when
/// enabled.
pub fn render_commands_for_capabilities(
    role: impl Into<BriefRole>,
    channel: Channel,
    browser_enabled: bool,
    computer_enabled: bool,
) -> String {
    render_task_commands(role.into(), channel, browser_enabled, computer_enabled, false)
}

/// Filter only the rendered brief. The catalog still describes all operations for this role.
pub(super) fn render_task_commands(
    role: BriefRole,
    channel: Channel,
    browser_enabled: bool,
    computer_enabled: bool,
    blind_task: bool,
) -> String {
    let mut lines = Vec::new();
    for cmd in commands_for_capabilities(role, browser_enabled, computer_enabled) {
        let blind_cli;
        let (cli, what) = match (blind_task, cmd.op) {
            (true, "memory_search" | "memory_withdraw" | "spec_list") => continue,
            (true, "task_finish" | "memory_save") if channel == Channel::Cli => {
                blind_cli = cmd.cli.replace(" [--supersedes M-n]", "");
                (blind_cli.as_str(), cmd.what)
            }
            (false, "spec_accept") if channel == Channel::Mcp => (cmd.cli, "Accept a verified criterion or undo."),
            (true, "spec_get") => ("cf4 spec get <slug>", "Read linked spec's neutral objective and criteria."),
            _ => (cmd.cli, cmd.what),
        };
        let name = match channel {
            Channel::Cli => cli,
            Channel::Mcp => cmd.op,
        };
        lines.push(format!("- `{name}` — {what}"));
    }
    if channel == Channel::Cli {
        lines.push("- For multiline or shell-sensitive text use `- <<'EOF'` or `--file <path>`.".to_owned());
    }
    lines.join("\n")
}

/// Footer under a message written by the user (CLI default).
pub(crate) const FROM_THE_PERSON: &str =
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
pub fn guidance_for(channel: Channel, kind: MessageKind, task: Option<&str>, message: &str) -> Option<String> {
    match (channel, kind, task) {
        (_, MessageKind::Task, Some(task)) => Some(format!(
            "Work in this project folder now — reading the brief does not finish it. {}",
            finish_or_ask(channel, task)
        )),
        // A reminder stores what is wrong in plain words; how to finish or ask is said here,
        // in the reader's own channel (`T-123 F12`).
        (_, MessageKind::Nudge, Some(task)) => Some(finish_or_ask(channel, task)),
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
    /// (the host's status says which it runs), and is given to every role, only where its terminal
    /// was launched with Computer Use.
    #[test]
    fn desktop_hint_is_short_and_lists_no_operation() {
        const HINT: &str = "Host desktop only. See status for actions. Use done to release.";
        for role in [MemberRole::Chief, MemberRole::Worker, MemberRole::Counsel] {
            assert!(commands_for_capabilities(role, true, false).iter().all(|cmd| cmd.op != "desktop"));
            let mcp = render_commands_for_capabilities(role, Channel::Mcp, false, true);
            let cli = render_commands_for_capabilities(role, Channel::Cli, false, true);
            assert!(mcp.lines().any(|line| line == format!("- `desktop` — {HINT}")), "{mcp}");
            assert!(cli.lines().any(|line| line == format!("- `cf4 desktop status` — {HINT}")), "{cli}");
            for action in ["list-apps", "inspect", "invoke", "set-text", "screenshot", "pointer", "hotkey"] {
                assert!(!cli.contains(action) && !mcp.contains(action), "{role:?} lists {action}");
            }
        }
    }
}
