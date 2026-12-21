//! Role brief assembly (`roles/*.md`), the staffed roles a coordinator is told of, and the user's
//! global rules.

use cf_proto::MemberRole;

use super::{commands::render_task_commands, Channel};

pub(super) fn route(channel: Channel) -> &'static str {
    match channel {
        Channel::Cli => "Route by role and tier. Use `--needs` only for start dependencies. Reuse sessions via `--after` for related work and fixes. Never continue a blind task for informed work.",
        Channel::Mcp => {
            "Route by role and tier. Use `specs` for links and `needs` only for start dependencies. Reuse sessions via `after` for related work and fixes. Never continue a blind task for informed work."
        }
    }
}

/// Builds a member's standing role brief for its exact transport (`Channel::Cli` or `Channel::Mcp`).
///
/// Each role file opens with its own `You are **@{name}**` line and may hold `{name}`, `{ask}` and
/// `{commands}`. The Chief's file includes `{route}` and is followed by the staffed roles and commands. Task takers get the
/// shared workflow (`roles/shared-taking.md`). Every brief then includes the shared rule common to
/// all roles (`roles/shared-all.md`) and ends with the sub-agent rule.
pub fn role_brief(name: &str, role: MemberRole, held: &[MemberRole], channel: Channel) -> String {
    role_brief_for_capabilities(name, role, held, channel, false, false)
}

/// Builds a member's standing role brief for its exact transport (`Channel::Cli` or `Channel::Mcp`),
/// conditionally including the `browser` command when `browser_enabled` is `true` and `role` is not
/// `Counsel`.
pub fn role_brief_for(
    name: &str,
    role: MemberRole,
    held: &[MemberRole],
    channel: Channel,
    browser_enabled: bool,
) -> String {
    role_brief_for_capabilities(name, role, held, channel, browser_enabled, false)
}

/// Builds a member's standing role brief for its exact transport (`Channel::Cli` or `Channel::Mcp`),
/// conditionally including `browser` and/or `desktop` commands strictly when enabled and `role` is
/// not `Counsel`.
pub fn role_brief_for_capabilities(
    name: &str,
    role: MemberRole,
    held: &[MemberRole],
    channel: Channel,
    browser_enabled: bool,
    computer_enabled: bool,
) -> String {
    task_role_brief(name, role, held, channel, browser_enabled, computer_enabled, false)
}

/// Applies the task's visibility rules to both launch and live role briefs.
pub fn task_role_brief(
    name: &str,
    role: MemberRole,
    held: &[MemberRole],
    channel: Channel,
    browser_enabled: bool,
    computer_enabled: bool,
    blind_task: bool,
) -> String {
    let parts = Parts {
        ask: match channel {
            Channel::Cli => r#"run `cf4 ask "<question>"`"#,
            Channel::Mcp => "call the board's `ask` tool",
        },
        available_roles: available_roles(held),
        route: route(channel),
        commands: render_task_commands(role, channel, browser_enabled, computer_enabled, blind_task),
        guard: match channel {
            Channel::Cli => {
                "- If a team member's own sub-agent started you (your prompt did not come from the user or the board), \
                 you have no board identity: never run `cf4` commands; answer your parent directly."
            }
            Channel::Mcp => {
                "- If a team member's own sub-agent started you (your prompt did not come from the user or the board), \
                 you have no board identity: never call the board tools listed above (`cf-board` / `mcp__cf_board__*` \
                 / `mcp__cf-board__*`); answer your parent directly."
            }
        },
    };
    assemble(name, role, &parts, true)
}

/// What differs per project, member or channel, for a real brief or for Settings.
struct Parts {
    route: &'static str,
    ask: &'static str,
    available_roles: String,
    commands: String,
    guard: &'static str,
}

/// One role's brief: its role file filled in, what its kind of role shares, optionally the shared
/// rule given to all roles (`include_shared_all`: true for live briefs, false for Settings per-role
/// previews where `builtIn.all` already displays it once), then the sub-agent rule under its own
/// heading, after the commands it names.
fn assemble(name: &str, role: MemberRole, parts: &Parts, include_shared_all: bool) -> String {
    let mut brief = fill(role_template(role), name, parts).trim_end().to_owned();
    if role.coordinates() {
        push_part(&mut brief, &format!("## Available roles\n{}", parts.available_roles));
        push_part(&mut brief, &format!("## Commands\n{}", parts.commands));
    }
    if role.takes_tasks() {
        push_part(&mut brief, &fill(SHARED_TAKING, name, parts));
    }
    if include_shared_all {
        push_part(&mut brief, &fill(SHARED_ALL, name, parts));
    }
    push_part(&mut brief, &format!("## Sub-agents\n{}", parts.guard));
    brief.push('\n');
    brief
}

/// Adds `part` to `brief` after a blank line.
fn push_part(brief: &mut String, part: &str) {
    brief.push_str("\n\n");
    brief.push_str(part.trim_end());
}

/// `template` with its placeholders filled. Its line ends are made LF: a Windows checkout may embed
/// the role files with CRLF.
fn fill(template: &str, name: &str, parts: &Parts) -> String {
    template
        .replace("\r\n", "\n")
        .replace("{name}", name)
        .replace("{route}", parts.route)
        .replace("{ask}", parts.ask)
        .replace("{commands}", &parts.commands)
}

/// The shared built-in rule given to all roles (shown once under `builtIn.all` in Settings).
const SHARED_ALL: &str = include_str!("../../roles/shared-all.md");

/// The workflow and commands every task-taking role is given after its own role file.
const SHARED_TAKING: &str = include_str!("../../roles/shared-taking.md");

/// `role`'s own role file (`roles/<role>.md`), placeholders unfilled.
fn role_template(role: MemberRole) -> &'static str {
    match role {
        MemberRole::Chief => include_str!("../../roles/chief.md"),
        MemberRole::Counsel => include_str!("../../roles/counsel.md"),
        MemberRole::Worker => include_str!("../../roles/worker.md"),
        MemberRole::Frontend => include_str!("../../roles/frontend.md"),
        MemberRole::Architect | MemberRole::Advisor => include_str!("../../roles/architect.md"),
        MemberRole::Reviewer => include_str!("../../roles/reviewer.md"),
        MemberRole::Tester => include_str!("../../roles/tester.md"),
        MemberRole::Designer => include_str!("../../roles/designer.md"),
    }
}

fn available_roles(held: &[MemberRole]) -> String {
    let lines: Vec<String> = MemberRole::TAKING
        .into_iter()
        .filter(|available| held.iter().any(|h| h.effective() == *available))
        .map(|available| format!("- {}", role_description(available)))
        .collect();
    if lines.is_empty() {
        NO_AVAILABLE_ROLES.to_owned()
    } else {
        lines.join("\n")
    }
}

const NO_AVAILABLE_ROLES: &str = "No delegatable team roles are staffed yet — handle work directly.";

fn role_description(role: MemberRole) -> &'static str {
    match role {
        MemberRole::Worker => "Worker — Implementation, fixes, integration and docs.",
        MemberRole::Frontend => "Frontend — UI design and implementation.",
        MemberRole::Architect | MemberRole::Advisor => {
            "Architect / Advisor — Research and advice are read-only by default. May write design artifacts unless restricted."
        }
        MemberRole::Reviewer => {
            "Reviewer — Independent code and spec review."
        }
        MemberRole::Tester => {
            "Tester — Integration, regression and verification."
        }
        MemberRole::Designer => {
            "Image Designer — Native image generation from briefs and references."
        }
        MemberRole::Chief | MemberRole::Counsel => "",
    }
}

/// What stands for the member's handle in [`built_in_role_prompts`].
pub const BUILT_IN_NAME: &str = "<name>";

/// ConsensFlow's own instructions for all roles and for each role, for Settings to show read-only
/// beside the user's global rules. `all` holds the shared built-in rule (`roles/shared-all.md`)
/// once so it is not repeated in any role's own preview. `roles` holds every role in
/// [`MemberRole::ALL`] order, assembled as [`role_brief`] assembles it (without `SHARED_ALL`), with
/// what differs per project, member or channel said in brackets in its place, so no placeholder is
/// left.
pub fn built_in_role_prompts() -> cf_proto::GlobalRules {
    let all = SHARED_ALL.replace("\r\n", "\n").trim().to_owned();
    let roles = MemberRole::ALL
        .into_iter()
        .map(|role| cf_proto::RoleRules { role, text: built_in_role_prompt(role) })
        .collect();
    cf_proto::GlobalRules { all, roles }
}

/// One role's brief as [`built_in_role_prompts`] shows it.
fn built_in_role_prompt(role: MemberRole) -> String {
    let parts = Parts {
        route: route(Channel::Mcp),
        ask: "use the board's `ask` command (`ask` tool or `cf4 ask`)",
        available_roles: format!(
            "[Only the roles staffed in this project; with none: \"{}\"]\n{}",
            NO_AVAILABLE_ROLES,
            available_roles(&MemberRole::ALL)
        ),
        commands: "[This role's board commands: MCP tools or `cf4` commands, whichever its harness is given.]"
            .to_owned(),
        guard: "- If a team member's own sub-agent started you (your prompt did not come from the user or the board), \
                you have no board identity: never run `cf4` commands or call the board's tools; answer your parent \
                directly.",
    };
    assemble(BUILT_IN_NAME, role, &parts, false).trim_end().to_owned()
}

/// Appends the `## User's global rules` section last: the user's rules `all` for every role, then
/// `role_text` for `role`, each as saved in its own `<user_rules>` block, with nothing added.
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
    brief.push_str("\n## User's global rules\n");
    if !all.is_empty() {
        brief.push_str(&format!("\n### For all roles\n<user_rules>\n{all}\n</user_rules>\n"));
    }
    if !role_text.is_empty() {
        brief.push_str(&format!("\n### For your role ({})\n<user_rules>\n{role_text}\n</user_rules>\n", role.word()));
    }
    brief
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_files_checked_out_with_crlf_fill_as_they_do_with_lf() {
        let parts = Parts {
            route: "route",
            ask: "ask",
            available_roles: "- Worker".to_owned(),
            commands: "- `ask`".to_owned(),
            guard: "",
        };
        for template in MemberRole::ALL.into_iter().map(role_template).chain([SHARED_ALL, SHARED_TAKING]) {
            let lf = template.replace("\r\n", "\n");
            let crlf = lf.replace('\n', "\r\n");
            assert_ne!(crlf, lf);
            let filled = fill(&crlf, "w1", &parts);
            assert_eq!(filled, fill(&lf, "w1", &parts));
            assert!(!filled.contains('\r'), "{filled}");
        }
    }
}
