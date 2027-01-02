//! The one table of the board operations a team member is offered (`ARCH-18`, `CCB-17`): who is
//! offered each, its MCP tool, its CLI verb, and how a brief says it to each who is.
//!
//! The role briefs ([`super::commands`]) and `cf4`'s tool catalog both read it, so no operation is
//! briefed that is not served, or served that is not briefed.

use cf_proto::MemberRole;

use super::{BriefRole, Command};
use Visibility::{
    All, AskedCounsel, ChiefOnly, ConsensusCoordinator, ConsensusParticipant, CounselOnly, Holders, NotCounsel,
    Standing,
};

/// Which team members a form of an operation is for.
#[derive(Debug, Clone, Copy)]
enum Visibility {
    /// Every classified member.
    All,
    /// Chief only.
    ChiefOnly,
    /// Standing persistent seats (Chief and Counsel).
    Standing,
    /// Counsel only (read-only advisor: paged message history, its own drafts to the Chief, and
    /// routines drafted for the user).
    CounselOnly,
    /// All task-taking roles.
    Holders,
    /// Everyone except Counsel.
    NotCounsel,
    /// The Consensus Coordinator only.
    ConsensusCoordinator,
    /// A Counsel that takes part in the Consensus Group only.
    ConsensusParticipant,
    /// Every Counsel but the Consensus Coordinator: a round, or a routine, may ask it.
    AskedCounsel,
}

impl Visibility {
    fn allows(self, seat: BriefRole) -> bool {
        let role = seat.role();
        match self {
            Self::All => true,
            Self::ChiefOnly => role == MemberRole::Chief,
            Self::Standing => role.outlives_tasks(),
            Self::CounselOnly => role.is_counsel(),
            Self::Holders => role.takes_tasks(),
            Self::NotCounsel => !role.is_counsel(),
            Self::ConsensusCoordinator => seat == BriefRole::ConsensusCoordinator,
            Self::ConsensusParticipant => seat == BriefRole::ConsensusParticipant,
            Self::AskedCounsel => role.is_counsel() && seat != BriefRole::ConsensusCoordinator,
        }
    }
}

/// How an operation is said to those `offered_to` it.
#[derive(Debug, Clone, Copy)]
struct Form {
    offered_to: Visibility,
    cli: &'static str,
    what: &'static str,
}

const fn form(offered_to: Visibility, cli: &'static str, what: &'static str) -> Form {
    Form { offered_to, cli, what }
}

/// One board operation of a team member's.
#[derive(Debug, Clone, Copy)]
pub struct Operation {
    /// Its name, which is also its exact MCP tool name.
    pub mcp_name: &'static str,
    /// The words that name it on the command line, after `cf4`.
    pub cli_verb: &'static [&'static str],
    /// Whoever has a form here is offered the operation, and nobody else. No two are for one seat.
    forms: &'static [Form],
}

impl Operation {
    /// The operation as `seat` is told of it; none where its role is not offered it.
    fn command_for(&self, seat: BriefRole) -> Option<Command> {
        let form = self.forms.iter().find(|form| form.offered_to.allows(seat))?;
        Some(Command { op: self.mcp_name, cli: form.cli, what: form.what })
    }

    /// Whether the session has what it takes: `browser` and `desktop` only where they are enabled.
    fn is_enabled(&self, browser_enabled: bool, computer_enabled: bool) -> bool {
        match self.mcp_name {
            "browser" => browser_enabled,
            "desktop" => computer_enabled,
            _ => true,
        }
    }
}

/// Every operation, in the order the briefs and the tool list give them.
pub const OPERATIONS: &[Operation] = &[
    Operation {
        mcp_name: "inbox_read",
        cli_verb: &["inbox"],
        forms: &[form(All, "cf4 inbox", "Read once per turn. Notes and result may be grouped by task.")],
    },
    Operation {
        mcp_name: "role_read",
        cli_verb: &["role"],
        forms: &[form(All, "cf4 role", "Reread your role and team.")],
    },
    Operation {
        mcp_name: "board_show",
        cli_verb: &["board"],
        forms: &[form(Standing, "cf4 board", "See team status and tasks.")],
    },
    Operation {
        mcp_name: "history",
        cli_verb: &["history"],
        forms: &[
            form(
                CounselOnly,
                "cf4 history [--of <name>] [--page <n>] [--find \"<words>\"] [--tools] | --message <m-n>",
                "Read transcripts (other Counsels hidden) or read a message by ID.",
            ),
            form(
                ChiefOnly,
                "cf4 history [--page <n>] [--find \"<words>\"] [--tools] | --message <m-n>",
                "Search your conversations or read a message by ID.",
            ),
        ],
    },
    Operation {
        mcp_name: "messages_log",
        cli_verb: &["messages", "--all"],
        forms: &[form(
            CounselOnly,
            "cf4 messages --all [--task <T-n>] [--before <m-n>] [--limit <n>] [--find \"<words>\"]",
            "Search messages excluding other Counsels.",
        )],
    },
    Operation {
        mcp_name: "task_new",
        cli_verb: &["task", "new"],
        forms: &[form(
            ChiefOnly,
            "cf4 task new \"<title>\" --brief \"<text>\" [--tier <t>] [--role <r>] [--needs <T-12,T-19>] [--after <T-n>] [--checks <T-1,T-2>] [--spec <slug[,slug...]>] [--blind]",
            "Create a task. Unrouted tasks stay in backlog. Checks never block. Blind isolates CF4 board and memory.",
        )],
    },
    Operation {
        mcp_name: "task_edit",
        cli_verb: &["task", "edit"],
        forms: &[form(
            ChiefOnly,
            "cf4 task edit <T-n> [--brief \"<text>\"] [--needs <T-12,T-19|none>] [--checks <T-1,T-2|none>]",
            "Edit brief, needs, or checks before dispatch (lists replace whole).",
        )],
    },
    Operation {
        mcp_name: "task_show",
        cli_verb: &["task", "show"],
        forms: &[
            form(Standing, "cf4 task show <T-n>", "Inspect a task."),
            form(Holders, "cf4 task show [T-n]", "Read task details."),
        ],
    },
    Operation {
        mcp_name: "task_finish",
        cli_verb: &["task", "finish"],
        forms: &[form(
            Holders,
            "cf4 task finish [T-n] [--outcome success|partial|blocked] \
             [--memory decision|finding|verification --topic requirement|choice|change|risk|test|gap \
             [--summary \"...\"] [--limitation ...] [--verdict ...] \
             [--supersedes M-n]] \"<result>\"",
            "Report results with optional memory.",
        )],
    },
    Operation {
        mcp_name: "task_accept",
        cli_verb: &["task", "accept"],
        forms: &[form(
            ChiefOnly,
            "cf4 task accept <T-n> [--outcome success|partial|blocked]",
            "Accept work and confirm outcome.",
        )],
    },
    Operation {
        mcp_name: "task_rework",
        cli_verb: &["task", "rework"],
        forms: &[form(ChiefOnly, "cf4 task rework <T-n> \"<what to change>\"", "Return work for changes.")],
    },
    Operation {
        mcp_name: "task_cancel",
        cli_verb: &["task", "cancel"],
        forms: &[form(ChiefOnly, "cf4 task cancel <T-n> [\"<reason>\"]", "Cancel work. Dependents stay blocked.")],
    },
    Operation {
        mcp_name: "answer",
        cli_verb: &["answer"],
        forms: &[form(ChiefOnly, "cf4 answer <m-n> \"<answer>\"", "Answer a blocking question.")],
    },
    Operation {
        mcp_name: "ask",
        cli_verb: &["ask"],
        forms: &[
            form(ChiefOnly, "cf4 ask \"<question>\"", "Ask the user a question."),
            form(Holders, "cf4 ask \"<question>\"", "Ask your delegator when blocked."),
        ],
    },
    Operation {
        mcp_name: "say",
        cli_verb: &["say"],
        forms: &[
            form(
                ChiefOnly,
                "cf4 say <name|person|T-n> [--task <T-n>] \"<text>\"",
                with_say_person_inbox!(
                    "Message a teammate (include task ID for workers) or person.",
                    "Before first read, T-n amends the brief."
                ),
            ),
            form(
                CounselOnly,
                "cf4 say <person|chief> \"<text>\"",
                with_say_person_inbox!("Message person, or draft a message to the Chief (held for user approval)."),
            ),
            form(Holders, "cf4 say <name> \"<text>\"", super::NOTES_GO),
        ],
    },
    Operation {
        mcp_name: "message_revise",
        cli_verb: &["message", "revise"],
        forms: &[form(CounselOnly, "cf4 message revise <m-n> \"<text>\"", "Revise a pending Chief draft.")],
    },
    // Consensus rounds: the group's Coordinator asks, its participants reply. A routine asks any Counsel.
    Operation {
        mcp_name: "consensus_ask",
        cli_verb: &["consensus", "ask"],
        forms: &[form(
            ConsensusCoordinator,
            "cf4 consensus ask \"<question>\" [--title \"<t>\"] [--context \"<text>\"] [--to <c1,c2>] [--round <n>] [--parent <n>] [--replace] | --followup|--verify \"<question>\" [--to <c1,c2>]",
            "Ask the group, or start a noted round. A follow-up or a claim to verify goes on with the open round.",
        )],
    },
    Operation {
        mcp_name: "consensus_amend",
        cli_verb: &["consensus", "amend"],
        forms: &[form(
            ConsensusCoordinator,
            "cf4 consensus amend \"<text>\" [--round <n>]",
            "Add to the active question. Only those who have not replied are told.",
        )],
    },
    Operation {
        mcp_name: "consensus_note",
        cli_verb: &["consensus", "note"],
        forms: &[form(
            ConsensusCoordinator,
            "cf4 consensus note \"<title>\" --question \"<question>\" [--context \"<text>\"]",
            "Note a topic for later. Starts nothing.",
        )],
    },
    Operation {
        mcp_name: "consensus_close",
        cli_verb: &["consensus", "close"],
        forms: &[form(
            ConsensusCoordinator,
            "cf4 consensus close \"<synthesis>\" [--round <n>]",
            "End the active round and save its synthesis.",
        )],
    },
    Operation {
        mcp_name: "consensus_list",
        cli_verb: &["consensus", "list"],
        forms: &[form(
            ConsensusCoordinator,
            "cf4 consensus list [--find \"<words>\"] [--before <n>] [--limit <n>]",
            "List rounds and noted topics.",
        )],
    },
    Operation {
        mcp_name: "consensus_show",
        cli_verb: &["consensus", "show"],
        forms: &[
            form(ConsensusCoordinator, "cf4 consensus show [<n>]", "Read a round, its status and what is open of it."),
            form(AskedCounsel, "cf4 consensus show [<n>]", "Reread a round you were asked in."),
        ],
    },
    Operation {
        mcp_name: "consensus_reply",
        cli_verb: &["consensus", "reply"],
        forms: &[form(
            AskedCounsel,
            "cf4 consensus reply \"<text>\" [--round <n>]",
            "Reply to what the board asked you in a round. A routine asks in one as well.",
        )],
    },
    Operation {
        mcp_name: "consensus_clarify",
        cli_verb: &["consensus", "clarify"],
        forms: &[form(
            ConsensusParticipant,
            "cf4 consensus clarify \"<question>\" [--round <n>]",
            "Ask the user what you need to know before you can reply. Not in a routine round.",
        )],
    },
    Operation {
        mcp_name: "routine_list",
        cli_verb: &["routine", "list"],
        forms: &[form(CounselOnly, "cf4 routine list", "List the project's routines, on and off.")],
    },
    Operation {
        mcp_name: "routine_draft",
        cli_verb: &["routine", "draft"],
        forms: &[form(
            CounselOnly,
            "cf4 routine draft --name \"<name>\" --prompt \"<text>\"|-|--file <path> --members <c1[,c2...]> [--days <mon,thu...> --times <HH:MM[,...]> --timezone <IANA>] [--coordinated] [--timeout <min>]",
            "Draft a routine for the user. It is always saved off: the user reviews it and turns it on. Without days, times and timezone it is on demand: it runs only when the user presses Run now.",
        )],
    },
    Operation {
        mcp_name: "memory_search",
        cli_verb: &["memory", "search"],
        forms: &[form(
            All,
            "cf4 memory search [query] [--task T-n] [--kind decision|finding|verification] \
             [--topic requirement|choice|change|risk|test|gap] [--id M-n] [--history] [--limit N]",
            "Find memory by ID, task, topic or kind.",
        )],
    },
    Operation {
        mcp_name: "memory_save",
        cli_verb: &["memory", "save"],
        forms: &[
            form(
                CounselOnly,
                "cf4 memory save --kind decision|finding \
                 --topic requirement|choice|change|risk|test|gap [--summary \"<text>\" | --summary - | --file <path>] \
                 [--limitation <l>] [--supersedes M-n]",
                "Save one shared project lesson. Exclude secrets and diagnostics.",
            ),
            form(
                NotCounsel,
                "cf4 memory save --kind decision|finding|verification \
                 --topic requirement|choice|change|risk|test|gap [--summary \"<text>\" | --summary - | --file <path>] \
                 [--limitation <l>] [--verdict <v>] [--task T-n] [--supersedes M-n]",
                "Save one lesson, stated first. Tasks see only about 200 characters. Exclude secrets and diagnostics.",
            ),
        ],
    },
    Operation {
        mcp_name: "memory_withdraw",
        cli_verb: &["memory", "withdraw"],
        forms: &[form(All, "cf4 memory withdraw <M-n>", "Hide from search, retain history.")],
    },
    // Native Specs: every member reads them on demand; the Chief keeps them.
    Operation {
        mcp_name: "spec_list",
        cli_verb: &["spec", "list"],
        forms: &[form(
            All,
            "cf4 spec list [--status active|paused|completed|archived]",
            "List specs and progress.",
        )],
    },
    Operation {
        mcp_name: "spec_get",
        cli_verb: &["spec", "get"],
        forms: &[form(
            All,
            "cf4 spec get <slug> [--section \"<heading>\" | --full]",
            "Target a section. Read all only if needed.",
        )],
    },
    Operation {
        mcp_name: "spec_create",
        cli_verb: &["spec", "create"],
        forms: &[form(
            ChiefOnly,
            "cf4 spec create <slug> --title \"<t>\" [--priority high|medium|low] [--objective \"<t>\"] [--body \"<md>\"|-|--file <p>] [--criterion \"<t>\"...] [--milestone \"<id>:<t>[:<st>[:<s>]]\"...]",
            "Create a native spec.",
        )],
    },
    Operation {
        mcp_name: "spec_update",
        cli_verb: &["spec", "update"],
        forms: &[form(
            ChiefOnly,
            "cf4 spec update <slug> --revision <n> [--title...] [--priority...] [--objective...] [--body...|--file <p>] [--criterion \"[<n>:]<t>\"...] [--milestone...] [--recheck <n,n>]",
            "Update a spec (criteria/milestones replace whole; changed criteria need recheck).",
        )],
    },
    Operation {
        mcp_name: "spec_status",
        cli_verb: &["spec", "status"],
        forms: &[form(
            ChiefOnly,
            "cf4 spec status <slug> <active|paused|completed|archived>",
            "Paused holds unstarted linked tasks in every thread that shares it.",
        )],
    },
    Operation {
        mcp_name: "spec_accept",
        cli_verb: &["spec", "accept"],
        forms: &[form(
            ChiefOnly,
            "cf4 spec accept <slug> <n[,n...]> [--undo]",
            "Batch accept verified criteria or undo.",
        )],
    },
    Operation {
        mcp_name: "spec_link",
        cli_verb: &["spec", "link"],
        forms: &[form(
            ChiefOnly,
            "cf4 spec link <slug> <T-n|M-n[,...]> [--remove]",
            "Link or unlink tasks and memory.",
        )],
    },
    // The one ConsensFlow Browser interface (`BCU-08`): only with `CF4_BROWSER_USE=consensflow`.
    Operation {
        mcp_name: "browser",
        cli_verb: &["browser"],
        forms: &[form(
            All,
            "cf4 browser <open|inspect|screenshot|click|hover|scroll|fill|fill-fields|upload|download|press|wait|select-tab|close-tab|close-session|request-login|diagnose> ...",
            "Control the CF4 browser (isolated by default) or run diagnostics. Use it instead of your harness's own browser tools. For sign-in, request login, await the board note, then verify access with open and inspect.",
        )],
    },
    // The one ConsensFlow Computer Use interface (`BCU-09`): only with `CF4_COMPUTER_USE=consensflow`.
    // The live actions are the host's to say (`cf4 desktop status`): no operation list here, so a
    // launch's argv stays within its bound (`T-1929` §4.3).
    Operation {
        mcp_name: "desktop",
        cli_verb: &["desktop"],
        forms: &[form(
            All,
            "cf4 desktop status",
            "Host desktop only. See status for actions. Use done to release.",
        )],
    },
];

/// The operations `role` is offered, in order, each as it is told of it: `browser` and `desktop`
/// only where they are enabled.
pub fn commands_for_capabilities(
    role: impl Into<BriefRole>,
    browser_enabled: bool,
    computer_enabled: bool,
) -> Vec<Command> {
    let seat = role.into();
    OPERATIONS
        .iter()
        .filter(|op| op.is_enabled(browser_enabled, computer_enabled))
        .filter_map(|op| op.command_for(seat))
        .collect()
}
