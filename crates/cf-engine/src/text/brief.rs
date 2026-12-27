//! Role brief assembly (`roles/*.md`), the roles a coordinator may delegate to, and the user's
//! rules for the thread.

use cf_ledger::Member;
use cf_proto::{GlobalRules, MemberRole, CONSENSUS_COORDINATOR};

use super::{commands::render_task_commands, Channel};

pub(super) fn route(channel: Channel) -> &'static str {
    match channel {
        Channel::Cli => "Use `--needs` only for start dependencies. Reuse sessions via `--after` for related work and fixes. Never continue a blind task for informed work.",
        Channel::Mcp => {
            "Use `specs` for links and `needs` only for start dependencies. Reuse sessions via `after` for related work and fixes. Never continue a blind task for informed work."
        }
    }
}

/// Whose brief, commands and tools they are: a role's, or those of a Counsel with a place in the
/// Consensus Group. The Coordinator has a brief and rules of its own; one who takes part has
/// a Counsel's, with its Consensus commands beside the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BriefRole {
    Member(MemberRole),
    ConsensusCoordinator,
    ConsensusParticipant,
}

impl Default for BriefRole {
    fn default() -> Self {
        MemberRole::default().into()
    }
}

impl From<MemberRole> for BriefRole {
    fn from(role: MemberRole) -> Self {
        Self::Member(role.effective())
    }
}

impl BriefRole {
    /// What `member` is briefed as where it works as `role`.
    pub fn of(member: &Member, role: MemberRole) -> Self {
        if member.is_consensus_coordinator {
            Self::ConsensusCoordinator
        } else if member.in_consensus {
            Self::ConsensusParticipant
        } else {
            role.into()
        }
    }

    /// The word a terminal is told its member's place in the Consensus Group by (`CF4_CONSENSUS`);
    /// none for a member that has none.
    pub fn consensus_word(self) -> Option<&'static str> {
        match self {
            Self::Member(_) => None,
            Self::ConsensusCoordinator => Some("coordinator"),
            Self::ConsensusParticipant => Some("participant"),
        }
    }

    /// What a member of `role` is whose terminal was told `word` ([`BriefRole::consensus_word`]).
    pub fn with_consensus_word(role: MemberRole, word: Option<&str>) -> Self {
        [Self::ConsensusCoordinator, Self::ConsensusParticipant]
            .into_iter()
            .find(|place| role.is_counsel() && word.is_some() && place.consensus_word() == word)
            .unwrap_or_else(|| role.into())
    }

    /// The role whose commands and place on the board it has.
    pub fn role(self) -> MemberRole {
        match self {
            Self::Member(role) => role,
            Self::ConsensusCoordinator | Self::ConsensusParticipant => MemberRole::Counsel,
        }
    }

    /// The word its rules are changed by (`cf4 rules set <word>`).
    pub fn word(self) -> &'static str {
        match self {
            Self::Member(_) | Self::ConsensusParticipant => self.role().word(),
            Self::ConsensusCoordinator => CONSENSUS_COORDINATOR,
        }
    }

    /// The two blocks of its thread's rules it is given: the one for all roles, and its own.
    pub fn rules(self, rules: &GlobalRules) -> (&str, &str) {
        match self {
            Self::Member(_) | Self::ConsensusParticipant => rules.for_role(self.role()),
            Self::ConsensusCoordinator => rules.for_consensus_coordinator(),
        }
    }

    /// Its own role file (`roles/<role>.md`), placeholders unfilled.
    fn template(self) -> &'static str {
        match self {
            Self::ConsensusCoordinator => include_str!("../../roles/consensus-coordinator.md"),
            Self::Member(_) | Self::ConsensusParticipant => match self.role() {
                MemberRole::Chief => include_str!("../../roles/chief.md"),
                MemberRole::Counsel => include_str!("../../roles/counsel.md"),
                MemberRole::Worker => include_str!("../../roles/worker.md"),
                MemberRole::Frontend => include_str!("../../roles/frontend.md"),
                MemberRole::Architect | MemberRole::Advisor => include_str!("../../roles/architect.md"),
                MemberRole::Reviewer => include_str!("../../roles/reviewer.md"),
                MemberRole::Tester => include_str!("../../roles/tester.md"),
                MemberRole::Designer => include_str!("../../roles/designer.md"),
                MemberRole::Video => include_str!("../../roles/video.md"),
            },
        }
    }
}

/// Builds a member's standing role brief for its exact transport (`Channel::Cli` or `Channel::Mcp`).
///
/// Each role file opens with its own `You are **@{name}**` line and may hold `{name}`, `{ask}` and
/// `{commands}`. The Chief's file includes `{route}` and is followed by the roles it may delegate to
/// and its commands. Task takers get the shared workflow (`roles/shared-taking.md`). Every brief then
/// includes the shared rule common to all roles (`roles/shared-all.md`) and ends with the sub-agent
/// rule.
///
/// It says nothing of who is on the team now: most harnesses keep it for as long as they run, while
/// the team changes. That is told apart (`team_now_body`, `team_changed_body`).
pub fn role_brief(name: &str, role: MemberRole, channel: Channel) -> String {
    role_brief_for_capabilities(name, role, channel, false, false)
}

/// Builds a member's standing role brief for its exact transport (`Channel::Cli` or `Channel::Mcp`),
/// including the `browser` command when `browser_enabled` is `true`.
pub fn role_brief_for(name: &str, role: MemberRole, channel: Channel, browser_enabled: bool) -> String {
    role_brief_for_capabilities(name, role, channel, browser_enabled, false)
}

/// Builds a member's standing role brief for its exact transport (`Channel::Cli` or `Channel::Mcp`),
/// including the `browser` and/or `desktop` commands strictly when enabled.
pub(crate) fn role_brief_for_capabilities(
    name: &str,
    role: MemberRole,
    channel: Channel,
    browser_enabled: bool,
    computer_enabled: bool,
) -> String {
    task_role_brief(name, role, channel, browser_enabled, computer_enabled, false)
}

/// Applies the task's visibility rules to both launch and live role briefs.
pub fn task_role_brief(
    name: &str,
    role: impl Into<BriefRole>,
    channel: Channel,
    browser_enabled: bool,
    computer_enabled: bool,
    blind_task: bool,
) -> String {
    let role = role.into();
    let parts = Parts {
        ask: match channel {
            Channel::Cli => r#"run `cf4 ask "<question>"`"#,
            Channel::Mcp => "call the board's `ask` tool",
        },
        available_roles: available_roles(match channel {
            Channel::Cli => "`cf4 board`",
            Channel::Mcp => "`board_show`",
        }),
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
fn assemble(name: &str, brief_role: BriefRole, parts: &Parts, include_shared_all: bool) -> String {
    let role = brief_role.role();
    let mut brief = fill(brief_role.template(), name, parts).trim_end().to_owned();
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

/// Every role that takes tasks, whoever is staffed, and where to see who is: `board`, the reader's
/// own command for it.
fn available_roles(board: &str) -> String {
    let mut section = format!(
        "Delegate only to roles currently staffed on your team (shown in team updates or {board}); if none are \
         staffed, handle work directly."
    );
    for role in MemberRole::TAKING {
        section.push_str("\n- ");
        section.push_str(role_description(role));
    }
    section
}

fn role_description(role: MemberRole) -> &'static str {
    match role {
        MemberRole::Worker => "Worker — Implementation, fixes, integration and docs.",
        MemberRole::Frontend => "Frontend — UI design and implementation.",
        MemberRole::Architect | MemberRole::Advisor => {
            "Architect / Advisor — Research and advice are read-only by default. Writes design files only when asked."
        }
        MemberRole::Reviewer => "Reviewer — Independent code and spec review.",
        MemberRole::Tester => "Tester — Integration, regression and verification.",
        MemberRole::Designer => "Image Designer — Native image generation from briefs and references.",
        MemberRole::Video => "Video Designer — Native video generation from briefs and references.",
        MemberRole::Chief | MemberRole::Counsel => "",
    }
}

/// What stands for the member's handle in [`built_in_role_prompts`].
pub(crate) const BUILT_IN_NAME: &str = "<name>";

/// ConsensFlow's own instructions for all roles and for each role, for Settings to show read-only
/// beside the user's rules. `all` holds the shared built-in rule (`roles/shared-all.md`)
/// once so it is not repeated in any role's own preview. `roles` holds every role in
/// [`MemberRole::ALL`] order, assembled as [`role_brief`] assembles it (without `SHARED_ALL`), with
/// what differs per project, member or channel said in brackets in its place, so no placeholder is
/// left. The Consensus Coordinator's stands beside them, as its rules do.
pub fn built_in_role_prompts() -> GlobalRules {
    let all = SHARED_ALL.replace("\r\n", "\n").trim().to_owned();
    let roles = MemberRole::ALL
        .into_iter()
        .map(|role| cf_proto::RoleRules { role, text: built_in_role_prompt(role.into()) })
        .collect();
    GlobalRules { all, roles, consensus_coordinator: built_in_role_prompt(BriefRole::ConsensusCoordinator) }
}

/// One role's brief as [`built_in_role_prompts`] shows it.
fn built_in_role_prompt(role: BriefRole) -> String {
    let parts = Parts {
        route: route(Channel::Mcp),
        ask: "use the board's `ask` command (`ask` tool or `cf4 ask`)",
        available_roles: available_roles("`board_show` / `cf4 board`"),
        commands: "[This role's board commands: MCP tools or `cf4` commands, whichever its harness is given.]"
            .to_owned(),
        guard: "- If a team member's own sub-agent started you (your prompt did not come from the user or the board), \
                you have no board identity: never run `cf4` commands or call the board's tools; answer your parent \
                directly.",
    };
    assemble(BUILT_IN_NAME, role, &parts, false).trim_end().to_owned()
}

/// What the user's rules are to the brief they follow.
const RULES_PRECEDENCE: &str =
    "Where these differ from the brief above, follow these. They never change what the board allows.";

/// Appends the `## User's rules` section last: how they stand to the brief, the user's rules `all` for
/// every role, then `role_text` for `role`, each as saved in its own `<user_rules>` block.
///
/// A block with no text is left out; with neither, `brief` is returned byte for byte, so a thread
/// without rules gives every member the brief alone.
pub fn with_user_rules(brief: String, role: impl Into<BriefRole>, all: &str, role_text: &str) -> String {
    with_rules_section(brief, &user_rules_section(role, all, role_text))
}

/// The `## User's rules` section of `role` ([`with_user_rules`]): empty where neither block has text.
pub fn user_rules_section(role: impl Into<BriefRole>, all: &str, role_text: &str) -> String {
    let (all, role_text) = (all.trim(), role_text.trim());
    if all.is_empty() && role_text.is_empty() {
        return String::new();
    }
    let mut section = format!("## User's rules\n{RULES_PRECEDENCE}\n");
    if !all.is_empty() {
        section.push_str(&format!("\n### For all roles\n<user_rules>\n{all}\n</user_rules>\n"));
    }
    if !role_text.is_empty() {
        let word = role.into().word();
        section.push_str(&format!("\n### For your role ({word})\n<user_rules>\n{role_text}\n</user_rules>\n"));
    }
    section
}

/// `brief` with its rules' `section` last ([`user_rules_section`]); as it is where that is empty.
pub fn with_rules_section(mut brief: String, section: &str) -> String {
    if section.is_empty() {
        return brief;
    }
    if !brief.ends_with('\n') {
        brief.push('\n');
    }
    brief.push('\n');
    brief.push_str(section);
    brief
}

/// What a session that has its role is told when the user's rules for it changed: their `section` as it
/// is now ([`user_rules_section`]), in place of any it was given before.
pub fn rules_now_body(section: &str) -> String {
    if section.is_empty() {
        return "No user's rules apply to you now. Any you were given before no longer apply.".to_owned();
    }
    format!(
        "The user changed the rules that apply to you. These replace any user's rules you were given before. Follow \
         them from here on.\n\n{}",
        section.trim_end()
    )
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
        let roles = MemberRole::ALL.into_iter().map(BriefRole::from).chain([BriefRole::ConsensusCoordinator]);
        for template in roles.map(BriefRole::template).chain([SHARED_ALL, SHARED_TAKING]) {
            let lf = template.replace("\r\n", "\n");
            let crlf = lf.replace('\n', "\r\n");
            assert_ne!(crlf, lf);
            let filled = fill(&crlf, "w1", &parts);
            assert_eq!(filled, fill(&lf, "w1", &parts));
            assert!(!filled.contains('\r'), "{filled}");
        }
    }
}
