//! Role brief assembly (`roles/*.md`), team capability summaries, and Specmint rule blocks.

use cf_proto::MemberRole;

use super::{render_commands, Channel};

/// Builds a member's standing role brief for its exact transport (`Channel::Cli` or `Channel::Mcp`).
///
/// Role files use `{name}`, `{commands}`, `{ask}`, `{team}`, and `{own_hands}`
/// (in `chief.md` only). Shared opening and sub-agent identity rules are assembled once here.
pub fn role_brief(name: &str, role: MemberRole, own_hands: bool, held: &[MemberRole], channel: Channel) -> String {
    let has_leads = held.contains(&MemberRole::Lead);
    let cmds = render_commands(role, channel, has_leads);
    let ask = match channel {
        Channel::Cli => r#"run `cf4 ask "<question>"`"#,
        Channel::Mcp => "call the board's `ask` tool",
    };
    let opening = role_opening(name, role);
    let subagent_guard = match channel {
        Channel::Cli => {
            "- If a team member's own sub-agent started you (your prompt did not come from the user or the board), \
             you have no board identity: never run `cf4` commands; answer your parent directly."
        }
        Channel::Mcp => {
            "- If a team member's own sub-agent started you (your prompt did not come from the user or the board), \
             you have no board identity: never call the board tools listed above (`cf-board` / `mcp__cf_board__*` / `mcp__cf-board__*`); answer your parent directly."
        }
    };
    let template = role_template(role);
    if role.coordinates() {
        let effective_own = role.has_own_hands() && own_hands;
        let team = coordinator_team(role, effective_own, held, has_leads, channel);
        let own = if role.has_own_hands() { own_hands_brief(effective_own, channel) } else { String::new() };
        let body = template
            .replace("{name}", name)
            .replace("{ask}", ask)
            .replace("{own_hands}", &own)
            .replace("{commands}", &cmds)
            .replace("{team}", &team);
        let folder = ONE_FOLDER.trim();
        format!("{opening}\n\n{}\n\n## Shared folder\n{folder}\n{subagent_guard}\n", body.trim())
    } else if role.is_counsel() {
        // The sub-agent rule is not a command: it goes under its own heading, after the list.
        let body = template.replace("{name}", name).replace("{commands}", &cmds);
        format!("{opening}\n\n{}\n\n## Sub-agents\n{subagent_guard}\n", body.trim())
    } else {
        let body = template.replace("{name}", name);
        let shared = SHARED_TAKING.replace("{ask}", ask).replace("{commands}", &cmds);
        let folder = ONE_FOLDER.trim();
        format!("{opening}\n\n{}\n\n{}\n\n## Shared folder\n{folder}\n{subagent_guard}\n", body.trim(), shared.trim())
    }
}

/// The shared-folder rule every role but Counsel is given, under `## Shared folder`.
const ONE_FOLDER: &str = include_str!("../../roles/one-folder.md");

/// The workflow and commands every task-taking role is given after its own role file.
const SHARED_TAKING: &str = include_str!("../../roles/shared-taking.md");

/// `role`'s own role file (`roles/<role>.md`), placeholders unfilled.
fn role_template(role: MemberRole) -> &'static str {
    match role {
        MemberRole::Chief => include_str!("../../roles/chief.md"),
        MemberRole::Lead => include_str!("../../roles/lead.md"),
        MemberRole::Counsel => include_str!("../../roles/counsel.md"),
        MemberRole::Worker => include_str!("../../roles/worker.md"),
        MemberRole::Frontend => include_str!("../../roles/frontend.md"),
        MemberRole::Architect => include_str!("../../roles/architect.md"),
        MemberRole::Researcher => include_str!("../../roles/researcher.md"),
        MemberRole::Advisor => include_str!("../../roles/advisor.md"),
        MemberRole::Reviewer => include_str!("../../roles/reviewer.md"),
        MemberRole::Tester => include_str!("../../roles/tester.md"),
        MemberRole::Integrator => include_str!("../../roles/integrator.md"),
        MemberRole::Designer => include_str!("../../roles/designer.md"),
    }
}

/// What stands for the member's handle in [`built_in_role_prompts`].
pub const BUILT_IN_NAME: &str = "<name>";
/// What stands for the Chief's own-hands operating rule in [`built_in_role_prompts`].
const BUILT_IN_OWN_HANDS: &str = "[Operating rule from this project's \"Do with your own hands\" setting: \
     on, the Chief does the work itself and delegates only when asked; off, it delegates every project change \
     on the board.]";
/// What stands for a coordinator's routing and staffed roles in [`built_in_role_prompts`].
const BUILT_IN_TEAM: &str =
    "[How to route tasks by tier and role, and this project's staffed roles: filled in per project.]";
/// The board question in either channel, as Settings shows it.
const BUILT_IN_ASK: &str = "use the board's `ask` command (`ask` tool or `cf4 ask`)";
/// What stands for a role's board commands in [`built_in_role_prompts`].
const BUILT_IN_COMMANDS: &str =
    "[This role's board commands: MCP tools or `cf4` commands, whichever its harness is given.]";

/// ConsensFlow's own instructions as every member is given them before the user's global rules,
/// for Settings to show read-only: `all` is what every role is given in common (the shared-folder
/// and sub-agent rules, and the precedence the user's rules stand under), and `roles` each role's
/// own part (its opening, its `roles/<role>.md`, and for a task-taking role the shared workflow),
/// every role in [`MemberRole::ALL`] order.
///
/// Built from the same role files and texts as [`role_brief`] and [`with_global_rules`]; what
/// differs per project or per member (the handle, the own-hands rule, the team, the commands) is
/// said in brackets in its place, so no placeholder is left.
pub fn built_in_role_prompts() -> cf_proto::GlobalRules {
    let all = format!(
        "## Shared folder\n{}\n\
         - If a team member's own sub-agent started you (your prompt did not come from the user or the board), \
         you have no board identity: never run `cf4` commands or call the board's tools; answer your parent directly.\n\n\
         [Counsel is not given the shared-folder rule: its own read-only rules stand in for it, and the \
         sub-agent rule comes under `## Sub-agents`.]\n\n\
         ## User's global rules (precedence)\n{GLOBAL_RULES_PREAMBLE}\n\n\
         [Added at the end of each brief only while global rules are set: this preamble, then the block for all \
         roles and the block for the member's role.]",
        ONE_FOLDER.trim()
    );
    let roles = MemberRole::ALL
        .into_iter()
        .map(|role| cf_proto::RoleRules { role, text: built_in_role_prompt(role) })
        .collect();
    cf_proto::GlobalRules { all, roles }
}

/// One role's own part of its brief, as [`built_in_role_prompts`] shows it.
fn built_in_role_prompt(role: MemberRole) -> String {
    let opening = role_opening(BUILT_IN_NAME, role);
    let own_hands = if role.has_own_hands() { BUILT_IN_OWN_HANDS } else { "" };
    let body = role_template(role)
        .replace("{name}", BUILT_IN_NAME)
        .replace("{ask}", BUILT_IN_ASK)
        .replace("{own_hands}", own_hands)
        .replace("{commands}", BUILT_IN_COMMANDS)
        .replace("{team}", BUILT_IN_TEAM);
    if role.coordinates() {
        format!(
            "{opening}\n\n{}\n\n[When this project's specs are on (Specmint), a `## This project's specs` \
             section is added after the shared-folder rule.]",
            body.trim()
        )
    } else if role.is_counsel() {
        format!(
            "{opening}\n\n{}\n\n[Counsel is not given the shared-folder rule: its brief ends with the sub-agent \
             rule, under `## Sub-agents`.]",
            body.trim()
        )
    } else {
        let shared = SHARED_TAKING.replace("{ask}", BUILT_IN_ASK).replace("{commands}", BUILT_IN_COMMANDS);
        format!("{opening}\n\n{}\n\n{}", body.trim(), shared.trim())
    }
}

fn role_opening(name: &str, role: MemberRole) -> String {
    match role {
        MemberRole::Chief => format!(
            "You are **@{name}**, the Chief of this project on a ConsensFlow board. The user works through you."
        ),
        MemberRole::Lead => format!(
            "You are **@{name}**, a **lead** on a ConsensFlow board. You own one feature at a time end-to-end in this project folder and report to the Chief."
        ),
        MemberRole::Counsel => format!(
            "You are **@{name}**, the user's private read-only **Counsel** on this project."
        ),
        other => {
            let article = if other.name().starts_with(['a', 'e', 'i', 'o', 'u']) { "an" } else { "a" };
            format!(
                "You are {article} {} (**@{name}**) on a ConsensFlow board. Each task runs in its own terminal in this project folder; your delegator only sees what you send on the board.",
                other.name()
            )
        }
    }
}

/// Appends the `## This project's specs` section when Specmint is enabled for a coordinator.
pub fn with_project_specs(mut brief: String, variant: cf_proto::SpecVariant, folder: &str, skill_path: &str) -> String {
    if !brief.ends_with('\n') {
        brief.push('\n');
    }
    brief.push_str(&format!(
        "\n## This project's specs\n\n\
         Specs are on in this project. Plan big work as specs with the Specmint skill `{}` ({}): \
         its SKILL.md is at {skill_path}, and the files it names are beside it; read it before you plan. \
         Your specs and their registry are in `{folder}`: use this copy of the skill and no other; \
         its paths name it. Check existing specs before creating a new one, and avoid editing the \
         same spec file simultaneously with another coordinator. Spec files in `{folder}` are exempt \
         from any rule above against editing project files directly: edit them yourself. The exemption \
         does not extend to your harness's sub-agents.\n",
        variant.skill_name(),
        variant.about(),
    ));
    brief
}

/// Whether `role` receives the project's Specmint skill and section (Chief and all Leads).
pub fn receives_project_specs(role: MemberRole) -> bool {
    role.coordinates()
}

/// Says how the user's global rules stand to everything the board said before them: the built-in
/// role, board and sub-agent rules win, and a task brief or the user's direct word is more specific.
const GLOBAL_RULES_PREAMBLE: &str = "The user set these standing rules for every project on this machine. \
     Follow them as the user's own instructions, in addition to everything above. They never change who you \
     are on the board, what your role may edit, run, or delegate (a read-only role stays read-only, a lead \
     still delegates instead of editing project code directly), the board commands you have, or the sub-agent \
     rule: where a rule below conflicts with one of those, the instruction above wins, and you say so instead \
     of following the rule. A task brief or a direct instruction from the user is more specific and wins over \
     these rules. They can change while you run: a board note telling you to re-read your role brief replaces \
     this section.";

/// Appends the `## User's global rules` section last: the user's rules `all` for every role, then
/// `role_text` for `role`, each in its own `<user_rules>` block after the precedence preamble.
///
/// A block with no text is left out; with neither, `brief` is returned byte for byte, so a host
/// without global rules gives every member the brief it gave before (no `brief_revision` change).
pub fn with_global_rules(mut brief: String, role: MemberRole, all: &str, role_text: &str) -> String {
    let (all, role_text) = (all.trim(), role_text.trim());
    if all.is_empty() && role_text.is_empty() {
        return brief;
    }
    if !brief.ends_with('\n') {
        brief.push('\n');
    }
    brief.push_str("\n## User's global rules\n\n");
    brief.push_str(GLOBAL_RULES_PREAMBLE);
    brief.push('\n');
    if !all.is_empty() {
        brief.push_str(&format!("\n### For all roles\n<user_rules>\n{all}\n</user_rules>\n"));
    }
    if !role_text.is_empty() {
        brief.push_str(&format!("\n### For your role ({})\n<user_rules>\n{role_text}\n</user_rules>\n", role.word()));
    }
    brief
}

fn own_hands_brief(on: bool, channel: Channel) -> String {
    let delegate_tool = match channel {
        Channel::Cli => "`cf4 task new`",
        Channel::Mcp => "`task_new`",
    };
    let live = "This setting can change live mid-session; a board notice toggling it immediately overrides this rule.";
    if on {
        format!(
            "OPERATING RULE — Do with your own hands is on: do the work yourself in this project folder, \
             including deep reviews and full test suites. Only delegate a task on the board when the user \
             asks you to; this rule overrides any advice below to send work to the board. {live}"
        )
    } else {
        format!(
            "OPERATING RULE — Do with your own hands is off: you MUST NOT edit project files (except spec \
             files when this project's specs are on), write code, release, or deploy directly, and MUST NOT \
             delegate project work to your harness's own sub-agents unless the user explicitly asks you to. \
             Delegate every project change on this board with {delegate_tool}. Reading files, running targeted \
             verification checks, and normal git operations (branch, commit, merge, push) remain yours to handle \
             directly or delegate. {live}"
        )
    }
}

/// Notice sent to the Chief when the user toggles "do with your own hands" (`ARCH-20`, `A2-06`).
/// `specs`: the project's spec folder, when its specs are on: its files stay the Chief's to edit.
pub fn own_hands_note(on: bool, specs: Option<&str>) -> String {
    if on {
        "The user turned \"do with your own hands\" on: do the work yourself in this project folder. \
         Only delegate tasks on the board when asked."
            .to_owned()
    } else {
        let except = specs.map(|folder| format!(" (except spec files in `{folder}`)")).unwrap_or_default();
        format!(
            "The user turned \"do with your own hands\" off: do not edit project files{except} directly or use \
             your harness's own sub-agents unless explicitly asked. Delegate every project change as a board \
             task; reading files and running verification checks remains your job."
        )
    }
}

fn coordinator_team(
    role: MemberRole,
    own_hands: bool,
    held: &[MemberRole],
    has_leads: bool,
    channel: Channel,
) -> String {
    let roles = roles_asked(held);
    let leads_line = if role == MemberRole::Chief && has_leads {
        match channel {
            Channel::Cli => {
                "\n- **Leads:** delegate end-to-end features to the shared Lead queue with `--role lead` (no tier), \
                 or directly to one lead with `--to <lead>`. Each lead delegates subtasks to the team and sends one \
                 result back to you. Verify it yourself, then run `cf4 task check <T-n> \"<what you verified>\"` \
                 (or `cf4 task rework <T-n> \"<defect>\"` — the lead fixes it alongside current work)."
            }
            Channel::Mcp => {
                "\n- **Leads:** delegate end-to-end features to the shared Lead queue with `role: \"lead\"` (no tier), \
                 or directly to one lead with `to: \"<lead>\"`. Each lead delegates subtasks to the team and sends one \
                 result back to you. Verify it yourself, then call `task_check` (or `task_rework` — the lead fixes it \
                 alongside current work)."
            }
        }
    } else {
        ""
    };
    if own_hands {
        return match channel {
            Channel::Cli => format!(
                "- When asked to delegate, run `cf4 task new \"<title>\" --brief \"<text>\" \
                 --tier <critical|complex|standard|light> --role <{roles}>` (or `--to <name>` and `--needs <T-12,T-19>`). \
                 Task IDs are not consecutive (one sequence for all projects): always use the ID returned.{leads_line}"
            ),
            Channel::Mcp => format!(
                "- When asked to delegate, call `task_new` with `tier` (`critical|complex|standard|light`) and \
                 `role` (`{roles}`), or `to` and `needs`. Task IDs are not consecutive (one sequence for all projects): \
                 always use the ID returned.{leads_line}"
            ),
        };
    }
    let route_line = match channel {
        Channel::Cli => format!(
            "- Route tasks by tier and role: `--tier <critical|complex|standard|light> --role <{roles}>` \
             (defaults to `worker`). Nearest non-critical tier matches first; ask for `critical` directly when needed. \
             Use `--to <name>` for a specific member (not with `--tier`; a `--role` it holds is fine), `--needs <T-12,T-19>` \
             for prerequisites, and `--after <T-n>` (not with `--to` or `--tier`) to continue a worker's archived session \
             (start fresh after ~3 rounds or when switching areas). Task IDs are not consecutive (one sequence for all \
             projects): always use the ID returned."
        ),
        Channel::Mcp => format!(
            "- Route tasks with `task_new` using `tier` (`critical|complex|standard|light`) and `role` (`{roles}`, \
             default `worker`). Nearest non-critical tier matches first; request `critical` directly when needed. \
             Use `to` for a specific member (not with `tier`; a `role` it holds is fine), `needs` for prerequisites, and \
             `after` (not with `to` or `tier`) to continue a worker's archived session (start fresh after ~3 rounds or \
             when switching areas). Task IDs are not consecutive (one sequence for all projects): always use the ID \
             returned."
        ),
    };
    let shared = if role == MemberRole::Lead { "Team members are shared across all leads. " } else { "" };
    let cap_line = format!(
        "- {shared}Each `(role, tier)` slot has only the team members added to it (at most 5); none are spawned on \
         demand. A task goes to a free member of its slot and starts automatically, or waits in FIFO order while all \
         are busy."
    );
    let brief_line = "- Write each brief for a teammate with zero memory of this conversation: include context, \
         constraints, allowed files, expected output, and note which facts you verified (ask it to verify unchecked facts).";
    let uses = role_uses(held, channel);
    format!("{route_line}\n{cap_line}\n{brief_line}{leads_line}{uses}")
}

fn roles_asked(held: &[MemberRole]) -> String {
    let words: Vec<&str> = MemberRole::TAKING
        .iter()
        .filter(|role| **role != MemberRole::Designer && held.contains(role))
        .map(|role| role.word())
        .collect();
    if words.is_empty() {
        "worker".to_owned()
    } else {
        words.join("|")
    }
}

fn role_uses(held: &[MemberRole], channel: Channel) -> String {
    let uses: Vec<String> = MemberRole::TAKING
        .iter()
        .filter(|role| held.contains(role))
        .map(|role| format!("\n  - **{}:** {}", role.word(), role_use(*role, channel)))
        .collect();
    if uses.is_empty() {
        return "\n- Your team has no task-taking members yet (add them in Project settings).".to_owned();
    }
    let heading = match channel {
        Channel::Cli => "\n- **Staffed roles (this team only; other roles in --help are not staffed here):**",
        Channel::Mcp => "\n- **Staffed roles (this team only):**",
    };
    format!("{heading}{}", uses.concat())
}

fn role_use(role: MemberRole, channel: Channel) -> &'static str {
    match role {
        MemberRole::Worker => "standalone code changes, fixes, docs, scripts, or checks that return verified evidence.",
        MemberRole::Frontend => "UI layout, states, styling, and motion. Specify purpose and constraints, never the visual look; avoid giving it and another member the same files at once.",
        MemberRole::Architect => "system design, contracts, schemas, and module boundaries before large builds, plus design-compliance reviews.",
        MemberRole::Researcher => "read-only investigation across code, docs, or web returning sourced findings with file/line references.",
        MemberRole::Advisor => "read-only trade-off analysis for high-stakes decisions or stuck bugs (options, costs, recommendation).",
        MemberRole::Reviewer => "independent read-only review returning numbered findings before accept. Reopen for blockers only; if two reviews both find blockers, simplify, split, or escalate.",
        MemberRole::Tester => "running the built change or writing requested tests; returns exact commands and output.",
        MemberRole::Integrator => "combining accepted changes and running checks without altering product behavior.",
        MemberRole::Designer => match channel {
            Channel::Cli => "image generation from an exact drawing order (subject, style, colors, size, references, save path). Tier-less: `--role designer`.",
            Channel::Mcp => "image generation from an exact drawing order (subject, style, colors, size, references, save path). Tier-less: `role: \"designer\"`.",
        },
        MemberRole::Chief | MemberRole::Lead | MemberRole::Counsel => "",
    }
}
