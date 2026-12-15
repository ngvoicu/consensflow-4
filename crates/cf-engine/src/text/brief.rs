//! Role brief assembly (`roles/*.md`), the staffed roles a coordinator is told of, the Specmint
//! section, and the user's global rules.

use cf_proto::MemberRole;

use super::{render_commands, Channel};

/// Builds a member's standing role brief for its exact transport (`Channel::Cli` or `Channel::Mcp`).
///
/// Each role file opens with its own `You are **@{name}**` line and may hold `{name}`,
/// `{own_hands}` (Chief), `{ask}`, `{available_roles}`, `{commands}` and `{specmint}` (left empty
/// here: [`with_project_specs`] adds it). A task-taking role's file is followed by the shared
/// workflow (`roles/shared-taking.md`), and every brief ends with the sub-agent rule.
pub fn role_brief(name: &str, role: MemberRole, own_hands: bool, held: &[MemberRole], channel: Channel) -> String {
    let has_leads = held.contains(&MemberRole::Lead);
    let parts = Parts {
        own_hands: if own_hands { OWN_HANDS_ON } else { OWN_HANDS_OFF }.to_owned(),
        leads: if has_leads { LEADS_LINE } else { "" }.to_owned(),
        ask: match channel {
            Channel::Cli => r#"run `cf4 ask "<question>"`"#,
            Channel::Mcp => "call the board's `ask` tool",
        },
        available_roles: available_roles(held),
        commands: render_commands(role, channel, has_leads),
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
    assemble(name, role, &parts)
}

/// What fills a role file's placeholders, for a real brief or for Settings.
struct Parts {
    own_hands: String,
    /// What stands in for [`LEADS_LINE`] in the Chief's file.
    leads: String,
    ask: &'static str,
    available_roles: String,
    commands: String,
    guard: &'static str,
}

/// One role's brief: its role file filled in, the shared workflow for a task-taking role, then
/// the sub-agent rule under its own heading, after the commands it names.
fn assemble(name: &str, role: MemberRole, parts: &Parts) -> String {
    let mut brief = fill(role_template(role), name, parts).trim_end().to_owned();
    if role.takes_tasks() {
        brief.push_str("\n\n");
        brief.push_str(fill(SHARED_TAKING, name, parts).trim_end());
    }
    brief.push_str("\n\n## Sub-agents\n");
    brief.push_str(parts.guard);
    brief.push('\n');
    brief
}

/// `template` with its placeholders filled. Its line ends are made LF first: a Windows checkout
/// may embed the role files with CRLF, which [`LEADS_LINE`] would not match.
fn fill(template: &str, name: &str, parts: &Parts) -> String {
    template
        .replace("\r\n", "\n")
        .replace(LEADS_LINE, &parts.leads)
        .replace("{name}", name)
        .replace("{own_hands}", &parts.own_hands)
        .replace("{ask}", parts.ask)
        .replace("{available_roles}", &parts.available_roles)
        .replace("{commands}", &parts.commands)
        .replace("{specmint}", "")
}

/// The workflow and commands every task-taking role is given after its own role file.
const SHARED_TAKING: &str = include_str!("../../roles/shared-taking.md");

/// The Chief's operating sentence with "do with your own hands" off.
const OWN_HANDS_OFF: &str = "Delegate project implementation, releases and deployments to your team through the \
     ConsensFlow board. You may investigate, review and verify work directly.";
/// The Chief's operating sentence with "do with your own hands" on.
const OWN_HANDS_ON: &str = "Perform the work yourself. Delegate only when explicitly requested by the user.";

/// The Chief's line on Leads in `roles/chief.md`, given only while the team has Leads.
const LEADS_LINE: &str = "- Delegate larger features to Leads for end-to-end delivery. Assign smaller, \
     self-contained tasks directly to the appropriate team members.\n";

/// `role`'s own role file (`roles/<role>.md`), placeholders unfilled.
fn role_template(role: MemberRole) -> &'static str {
    match role {
        MemberRole::Chief => include_str!("../../roles/chief.md"),
        MemberRole::Lead => include_str!("../../roles/lead.md"),
        MemberRole::Counsel => include_str!("../../roles/counsel.md"),
        MemberRole::Worker => include_str!("../../roles/worker.md"),
        MemberRole::Frontend => include_str!("../../roles/frontend.md"),
        MemberRole::Architect => include_str!("../../roles/architect.md"),
        MemberRole::Advisor => include_str!("../../roles/advisor.md"),
        MemberRole::Reviewer => include_str!("../../roles/reviewer.md"),
        MemberRole::Tester => include_str!("../../roles/tester.md"),
        MemberRole::Designer => include_str!("../../roles/designer.md"),
    }
}

/// The staffed task-taking roles of `held`, one line each, for a coordinator's `{available_roles}`.
fn available_roles(held: &[MemberRole]) -> String {
    let lines: Vec<String> = MemberRole::TAKING
        .iter()
        .filter(|role| held.contains(role))
        .map(|role| format!("- {}", role_description(*role)))
        .collect();
    if lines.is_empty() {
        "No task-taking roles are staffed yet.".to_owned()
    } else {
        lines.join("\n")
    }
}

fn role_description(role: MemberRole) -> &'static str {
    match role {
        MemberRole::Worker => "Worker — General implementation, bug fixes, integration, scripts and documentation.",
        MemberRole::Frontend => "Frontend — UI/UX implementation, visual design, styling and interactions.",
        MemberRole::Architect => {
            "Architect — Software architecture, system design, technical specifications, interfaces and design reviews."
        }
        MemberRole::Advisor => {
            "Advisor — Research and investigation across codebases, documentation and external sources. Independent \
             opinions, critical analysis, evaluation of alternatives and recommendations."
        }
        MemberRole::Reviewer => {
            "Reviewer — Independent review of code, design, correctness, quality and compliance with requirements."
        }
        MemberRole::Tester => {
            "Tester — Test design, implementation, execution, regression testing and bug reproduction."
        }
        MemberRole::Designer => {
            "Image Designer — Image generation from detailed instructions, reference images or creative briefs."
        }
        MemberRole::Chief | MemberRole::Lead | MemberRole::Counsel => "",
    }
}

/// What stands for the member's handle in [`built_in_role_prompts`].
pub const BUILT_IN_NAME: &str = "<name>";

/// ConsensFlow's own instructions for each role, for Settings to show read-only beside the user's
/// global rules. `all` is empty: no role is given built-in instructions in common. `roles` holds
/// every role in [`MemberRole::ALL`] order, assembled as [`role_brief`] assembles it, with what
/// differs per project, member or channel said in brackets in its place, so no placeholder is left.
pub fn built_in_role_prompts() -> cf_proto::GlobalRules {
    let roles = MemberRole::ALL
        .into_iter()
        .map(|role| cf_proto::RoleRules { role, text: built_in_role_prompt(role) })
        .collect();
    cf_proto::GlobalRules { all: String::new(), roles }
}

/// One role's brief as [`built_in_role_prompts`] shows it.
fn built_in_role_prompt(role: MemberRole) -> String {
    let parts = Parts {
        own_hands: format!("[\"Do with your own hands\" off: {OWN_HANDS_OFF} On: {OWN_HANDS_ON}]"),
        leads: format!("{LEADS_LINE}[Given only while the team has Leads.]\n"),
        ask: "use the board's `ask` command (`ask` tool or `cf4 ask`)",
        available_roles: format!(
            "[Only the roles staffed in this project; with none: \"No task-taking roles are staffed yet.\"]\n{}",
            available_roles(&MemberRole::TAKING)
        ),
        commands: "[This role's board commands: MCP tools or `cf4` commands, whichever its harness is given.]"
            .to_owned(),
        guard: "- If a team member's own sub-agent started you (your prompt did not come from the user or the board), \
                you have no board identity: never run `cf4` commands or call the board's tools; answer your parent \
                directly.",
    };
    let brief = assemble(BUILT_IN_NAME, role, &parts);
    if receives_project_specs(role) {
        format!(
            "{brief}\n[While this project's specs are on (Specmint): a `## Project specifications` section, with the \
             skill's and the specs' paths.]"
        )
    } else {
        brief.trim_end().to_owned()
    }
}

/// Appends the `## Project specifications` section to a coordinator's brief while its project's
/// specs are on (Specmint): the Chief's or the Lead's text, with the skill's and the specs' paths.
///
/// Which coordinator it is, is read from the brief's own opening line ([`role_brief`]'s). The
/// skill's path names its variant, so `_variant` adds nothing to the text.
pub fn with_project_specs(
    mut brief: String,
    _variant: cf_proto::SpecVariant,
    folder: &str,
    skill_path: &str,
) -> String {
    let lead = brief.lines().next().is_some_and(|line| line.starts_with("You are **@") && line.contains(LEAD_OPENING));
    let decide = if lead {
        "Decide when a specification would benefit your assigned feature. Use the provided Specmint skill and \
         check existing specifications before creating new ones. Manage specifications directly."
    } else {
        "Decide when a specification would benefit the project. Use the provided Specmint skill and check \
         existing specifications before creating new ones. Manage specifications directly, regardless of the Own \
         hands setting."
    };
    if !brief.ends_with('\n') {
        brief.push('\n');
    }
    brief.push_str(&format!(
        "\n## Project specifications\n\n{decide}\n\nSkill: {skill_path}\nSpecifications: {folder}\n"
    ));
    brief
}

/// What a Lead's opening line in `roles/lead.md` says after its handle.
const LEAD_OPENING: &str = "**, a Lead on this project.";

/// Whether `role` receives the project's Specmint skill and section (Chief and all Leads).
pub fn receives_project_specs(role: MemberRole) -> bool {
    role.coordinates()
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

/// Notice sent to the Chief when the user toggles "do with your own hands" (`ARCH-20`, `A2-06`):
/// the operating sentence its brief now gives. `specs`: the project's spec folder, when its specs
/// are on: its files stay the Chief's to manage either way.
pub fn own_hands_note(on: bool, specs: Option<&str>) -> String {
    if on {
        format!("The user turned \"do with your own hands\" on: {OWN_HANDS_ON}")
    } else {
        let specs = specs
            .map(|folder| format!(" Manage specifications in `{folder}` directly, regardless of this setting."))
            .unwrap_or_default();
        format!("The user turned \"do with your own hands\" off: {OWN_HANDS_OFF}{specs}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_files_checked_out_with_crlf_fill_as_they_do_with_lf() {
        let parts = Parts {
            own_hands: OWN_HANDS_OFF.to_owned(),
            leads: String::new(),
            ask: "ask",
            available_roles: "- Worker".to_owned(),
            commands: "- `ask`".to_owned(),
            guard: "",
        };
        for template in MemberRole::ALL.into_iter().map(role_template).chain([SHARED_TAKING]) {
            let lf = template.replace("\r\n", "\n");
            let crlf = lf.replace('\n', "\r\n");
            assert_ne!(crlf, lf);
            let filled = fill(&crlf, "w1", &parts);
            assert_eq!(filled, fill(&lf, "w1", &parts));
            assert!(!filled.contains('\r') && !filled.contains(LEADS_LINE), "{filled}");
        }
    }
}
