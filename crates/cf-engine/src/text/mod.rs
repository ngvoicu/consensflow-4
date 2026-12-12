//! Board-authored text and role briefs. Single source of truth shared by CLI and MCP.

mod bodies;
mod brief;
mod commands;
mod handover;

pub use bodies::*;
pub use brief::*;
pub use commands::*;
pub use handover::*;

use cf_proto::MemberRole;

/// Short inbox pointer for CLI-only harnesses (`supports_mcp == false`).
pub const POINTER: &str = "Read your board inbox with cf4 inbox.";

/// Short inbox pointer for MCP-enabled harnesses (`supports_mcp == true`, `ARCH-19`).
pub const POINTER_MCP: &str = "Read your board inbox with inbox_read.";

/// Returns the inbox pointer line matching whether the harness receives `cf-board` MCP (`ARCH-19`).
pub fn pointer(supports_mcp: bool) -> &'static str {
    if supports_mcp {
        POINTER_MCP
    } else {
        POINTER
    }
}

/// Whether `line` (already trimmed) is one of the board's inbox pointer lines.
pub fn is_pointer(line: &str) -> bool {
    line == POINTER || line == POINTER_MCP
}

/// Delivery transport wired to an agent (`ARCH-18`, single-interface role briefs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Cli,
    Mcp,
}

/// Where a taking member's notes go ([`crate::Board::say`]), shared with the `say` tool description.
pub const NOTES_GO: &str =
    "Your notes always go to whoever assigned your task (the Chief or a lead), regardless of the recipient name.";

/// Maximum characters kept from an agent's terminal output when forwarding it in a board note.
pub const SAID_MOST: usize = 1000;

/// Strips terminal control/escape sequences from `text`, caps length at [`SAID_MOST`], and
/// returns `None` if nothing remains.
pub fn said_clean(text: &str) -> Option<String> {
    let mut plain = String::with_capacity(text.len().min(4 * SAID_MOST));
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']' | 'P' | '^' | '_') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' {
                            chars.next_if_eq(&'\\');
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\n' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}' => plain.push('\n'),
            '\t' => plain.push(' '),
            c if c.is_control() => {}
            c => plain.push(c),
        }
    }
    let plain = plain.trim();
    if plain.is_empty() {
        return None;
    }
    let all = plain.chars().count();
    if all <= SAID_MOST {
        return Some(plain.to_owned());
    }
    let kept: String = plain.chars().take(SAID_MOST).collect();
    let kept = kept.trim_end();
    if plain.ends_with('…') {
        return Some(format!("{}\n… (cut)", kept.trim_end_matches('…').trim_end()));
    }
    Some(format!("{kept}\n… (cut: {all} characters in all)"))
}

/// Joins items as `a`, `a and b`, or `a, b and c`.
pub fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

pub(super) fn quoted(said: &str) -> String {
    said.lines().map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n")
}

pub(super) fn capitalised(words: &str) -> String {
    let mut chars = words.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

pub(super) fn role_subject(role: MemberRole, name: &str) -> String {
    match role {
        MemberRole::Chief => format!("The Chief ({name})"),
        other => format!("{} {name}", capitalised(other.name())),
    }
}

pub(super) fn role_object(role: MemberRole, name: &str) -> String {
    match role {
        MemberRole::Chief => format!("the Chief ({name})"),
        other => format!("{} {name}", other.name()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delivery::GaveUp;
    use crate::Trouble;
    use cf_proto::MessageKind;

    /// Full rendered-prompt matrix covering every role × channel × `own_hands` × team shape
    /// (`ARCH-20`, `ARCH-22`, `CCB-19`, single-interface A3).
    #[test]
    fn prompt_matrix_renders_cleanly_for_every_role_and_configuration() {
        let team_shapes: &[(&str, &[MemberRole])] = &[
            ("empty", &[]),
            ("chief_only", &[MemberRole::Chief]),
            ("chief_and_lead", &[MemberRole::Chief, MemberRole::Lead]),
            (
                "full_team_with_designer",
                &[MemberRole::Chief, MemberRole::Lead, MemberRole::Worker, MemberRole::Reviewer, MemberRole::Designer],
            ),
        ];
        let all_roles = [MemberRole::Chief, MemberRole::Lead, MemberRole::Counsel]
            .into_iter()
            .chain(MemberRole::TAKING.iter().copied());
        for role in all_roles {
            for channel in [Channel::Cli, Channel::Mcp] {
                for own_hands in [false, true] {
                    for &(shape, held) in team_shapes {
                        let handle = match role {
                            MemberRole::Chief => "chief",
                            MemberRole::Lead => "lead1",
                            other => other.word(),
                        };
                        let rendered = role_brief(handle, role, own_hands, held, channel);
                        assert!(!rendered.is_empty(), "{role:?}/{channel:?}/{own_hands}/{shape}");
                        assert!(rendered.contains(&format!("@{handle}")), "{role:?} missing @{handle}:\n{rendered}");
                        for bad in [
                            "{",
                            "}",
                            "in one line",
                            "one task at a time",
                            "cf4 say you",
                            "cf4 role brief",
                            "feature open",
                            "feature_open",
                            "or the person",
                        ] {
                            assert!(
                                !rendered.contains(bad),
                                "{role:?}/{channel:?} (own_hands={own_hands}, {shape}) contained {bad:?}:\n{rendered}"
                            );
                        }
                        // Single-interface guarantee (A3): CLI briefs never mention `cf-board`
                        // MCP; MCP briefs never tell the agent to run `cf4 ` commands.
                        match channel {
                            Channel::Cli => {
                                assert!(
                                    !rendered.contains("cf-board") && !rendered.contains("inbox_read"),
                                    "{role:?} CLI brief leaked MCP:\n{rendered}"
                                );
                                assert!(
                                    rendered.contains("cf4 inbox") && rendered.contains("--file <path>"),
                                    "{role:?} CLI brief missing cf4/stdin guidance:\n{rendered}"
                                );
                            }
                            Channel::Mcp => {
                                assert!(
                                    !rendered.contains("cf4 "),
                                    "{role:?} MCP brief leaked CLI command:\n{rendered}"
                                );
                                assert!(
                                    rendered.contains("`inbox_read`"),
                                    "{role:?} MCP brief missing inbox_read:\n{rendered}"
                                );
                            }
                        }
                        // Role-specific forbidden phrases (`CCB-19`).
                        if role == MemberRole::Lead || role.takes_tasks() {
                            assert!(
                                !rendered.contains("the person"),
                                "{role:?} must not mention 'the person':\n{rendered}"
                            );
                        }
                        if role == MemberRole::Counsel {
                            assert!(
                                !rendered.contains("a Lead") && !rendered.contains("or a lead"),
                                "counsel must draft only to Chief:\n{rendered}"
                            );
                            assert!(
                                !rendered.contains("`ask`") && !rendered.contains("cf4 ask"),
                                "counsel must not be given ask:\n{rendered}"
                            );
                            assert!(rendered.contains("~/Music") && rendered.contains("~/Pictures"), "{rendered}");
                            // Counsel stays strictly read-only: no git permission, no shared-folder commit rule.
                            assert!(
                                rendered.contains("strictly **read-only**")
                                    && rendered.contains("never run mutating version-control commands")
                                    && !rendered.contains("normal git operations")
                                    && !rendered.contains("When committing"),
                                "counsel must stay strictly read-only:\n{rendered}"
                            );
                        } else {
                            // One shared-folder rule for every other role (the single place for git safety).
                            for clause in [
                                "per-task worktrees unless explicitly asked",
                                "Do not switch branches while another teammate is actively editing this folder",
                                "When committing, leave out files a teammate is still changing",
                                "resetting, stashing, or cleaning",
                            ] {
                                assert!(
                                    rendered.contains(clause),
                                    "{role:?} missing shared-folder {clause:?}:\n{rendered}"
                                );
                            }
                        }
                        if role.coordinates() {
                            let effective_own = role.has_own_hands() && own_hands;
                            if !effective_own {
                                assert!(
                                    !rendered.contains("yourself or with"),
                                    "{role:?} must never say 'yourself or with':\n{rendered}"
                                );
                                let rule_pos = rendered.find("OPERATING RULE").expect("missing OPERATING RULE");
                                let cmd_pos = rendered.find("## Commands").expect("missing ## Commands");
                                assert!(rule_pos < cmd_pos, "OPERATING RULE must precede ## Commands:\n{rendered}");
                            }
                            // Normal git operations are the coordinator's call (do or delegate), never banned.
                            assert!(
                                !rendered.contains("commit, push")
                                    && !rendered.contains("No worktrees")
                                    && !rendered.contains("branches, or merges"),
                                "{role:?} must not forbid normal git operations:\n{rendered}"
                            );
                            if !effective_own {
                                assert!(
                                    rendered.contains("normal git operations (branch, commit, merge, push)"),
                                    "{role:?} must leave normal git operations to its own judgement:\n{rendered}"
                                );
                            }
                            let has_leads = held.contains(&MemberRole::Lead);
                            if role == MemberRole::Chief {
                                let needle = match channel {
                                    Channel::Cli => "cf4 task check",
                                    Channel::Mcp => "`task_check`",
                                };
                                assert_eq!(rendered.contains(needle), has_leads, "chief task_check ({shape})");
                            }
                            if role == MemberRole::Lead {
                                assert!(!rendered.contains("own hands is on"), "{rendered}");
                                assert!(rendered.contains("the Chief"), "lead must report to Chief:\n{rendered}");
                            }
                        }
                        if let Some(after) = rendered.split("--role <").nth(1) {
                            if let Some(inside) = after.split('>').next() {
                                assert!(
                                    !inside.contains("designer"),
                                    "designer leaked into --tier --role for {role:?} ({shape}): {inside}"
                                );
                            }
                        }
                        if role == MemberRole::Reviewer {
                            assert!(rendered.contains("numbered"), "reviewer missing numbered findings:\n{rendered}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn staffed_roles_heading_says_this_team_only_and_points_cli_to_help() {
        let held = &[MemberRole::Chief, MemberRole::Worker];
        let cli = role_brief("chief", MemberRole::Chief, false, held, Channel::Cli);
        assert!(cli.contains("Staffed roles (this team only; other roles in --help are not staffed here):"), "{cli}");
        let mcp = role_brief("chief", MemberRole::Chief, false, held, Channel::Mcp);
        assert!(mcp.contains("Staffed roles (this team only):"), "{mcp}");
        assert!(!mcp.contains("--help"), "{mcp}");
    }

    #[test]
    fn channel_aware_guidance_and_pointers_match_cli_vs_mcp() {
        assert_eq!(pointer(false), POINTER);
        assert_eq!(pointer(true), POINTER_MCP);
        assert!(is_pointer(POINTER) && is_pointer(POINTER_MCP) && !is_pointer("hello"));

        let cli_task = guidance_for(Channel::Cli, MessageKind::Task, Some("T-1"), "m-1", false).unwrap();
        assert!(cli_task.contains("cf4 task finish") && cli_task.contains("cf4 ask"), "{cli_task}");
        let mcp_task = guidance_for(Channel::Mcp, MessageKind::Task, Some("T-1"), "m-1", false).unwrap();
        assert!(
            mcp_task.contains("`task_finish`") && mcp_task.contains("`ask`") && !mcp_task.contains("cf4 "),
            "{mcp_task}"
        );

        let mcp_result = guidance_for(Channel::Mcp, MessageKind::Result, Some("T-2"), "m-2", false).unwrap();
        assert!(mcp_result.contains("`task_accept`") && mcp_result.contains("`task_rework`"), "{mcp_result}");
        let mcp_lead_result = guidance_for(Channel::Mcp, MessageKind::Result, Some("T-2"), "m-2", true).unwrap();
        assert!(
            mcp_lead_result.contains("`task_check`") && mcp_lead_result.contains("`task_rework`"),
            "{mcp_lead_result}"
        );

        assert!(from_the_person(Channel::Cli).contains("cf4 say person"));
        assert!(from_the_person(Channel::Mcp).contains("`say`") && !from_the_person(Channel::Mcp).contains("cf4 "));
    }

    /// A brief told more since is still the brief it was written with (`BFR-07`): with words, empty,
    /// or with `brief_told`'s heading in it already; and no other brief.
    #[test]
    fn a_brief_told_more_is_still_written_with_its_original_brief() {
        for written in ["Do it.", ""] {
            let once = brief_told(written, "@chief", "and this");
            let twice = brief_told(&once, "the user", "then that");
            for stored in [written, once.as_str(), twice.as_str()] {
                assert_eq!(original_brief(stored), written, "{stored}");
                assert!(written_with(stored, written), "{stored}");
                assert!(!written_with(stored, "Do it"), "{stored}");
            }
        }
        // Its heading written in it already (a brief copied from a task told before): no second one.
        let copied = brief_told("Do it.", "@chief", "and this");
        let told = brief_told(&copied, "the user", "then that");
        assert_eq!(told.matches("Since it was written").count(), 1, "{told}");
        assert!(written_with(&copied, &copied) && written_with(&told, &copied), "{told}");
        assert!(!written_with("Do it. Since it was written, it was told, the latest last:", "Do it."));
    }

    #[test]
    fn role_labels_and_own_hands_note_are_accurate() {
        let chief_note = own_hands_note(true, None);
        assert!(!chief_note.contains("feature open"), "{chief_note}");

        let rework = feature_rework_body("T-1", "chief", "bug", None);
        assert!(!rework.contains("yourself or with") && rework.contains("Delegate"), "{rework}");
        let rework_beside = feature_rework_body("T-1", "chief", "bug", Some("T-2"));
        assert!(rework_beside.contains("Delegate") && rework_beside.contains("T-2"), "{rework_beside}");

        let unread = unread_body("lead1", MemberRole::Lead, "stopped", GaveUp::Stopped, Reader::Person);
        assert!(unread.starts_with("Lead lead1 has not read") && !unread.contains("Worker lead1"), "{unread}");

        let read_back = read_after_all_body("r1", MemberRole::Reviewer, Some("T-4"));
        assert!(read_back.starts_with("Reviewer r1 has now read"), "{read_back}");

        let trouble = trouble_body(
            &TroubleWith {
                task: "T-3",
                worker: "r1",
                role: MemberRole::Reviewer,
                unread: Unread::Given,
                reader: Reader::Chief,
                reported_before: false,
            },
            &Trouble::HarnessError { said: Some("boom") },
        );
        assert!(trouble.starts_with("Reviewer r1's harness reported"), "{trouble}");
        assert!(trouble.contains("write to @r1 on the board about T-3"), "{trouble}");
        assert!(trouble.contains("Only the user can inspect its terminal: tell the user what you need"), "{trouble}");

        // A lead cannot write to the user: it is told to report to the Chief, by name (`T-125 F-09`).
        let to_lead = trouble_body(
            &TroubleWith {
                task: "T-3",
                worker: "r1",
                role: MemberRole::Reviewer,
                unread: Unread::Given,
                reader: Reader::Lead { chief: Some("boss") },
                reported_before: false,
            },
            &Trouble::NotReached { why: "not read", gave_up: GaveUp::NotStarted },
        );
        assert!(to_lead.contains("report it to @boss, or reassign or cancel T-3"), "{to_lead}");
        assert!(!to_lead.contains("person") && !to_lead.contains("tell the user"), "{to_lead}");

        // The user is told the exact commands.
        let to_person = trouble_body(
            &TroubleWith {
                task: "T-3",
                worker: "r1",
                role: MemberRole::Reviewer,
                unread: Unread::Given,
                reader: Reader::Person,
                reported_before: false,
            },
            &Trouble::HarnessError { said: None },
        );
        assert!(to_person.contains("cf4 say r1 --task T-3") && to_person.contains("cf4 screen r1 T-3"), "{to_person}");

        let counsel_ho = handover_body(&Handover {
            role: MemberRole::Counsel,
            name: "c1",
            from: "claude",
            to: "codex",
            cause: None,
            cut: None,
            last_words: None,
            open: &[],
            has_history: true,
        });
        assert!(counsel_ho.contains("You are Counsel @c1 now.") && !counsel_ho.contains("lead"), "{counsel_ho}");
        assert!(counsel_ho.contains("Before you act, check your earlier conversations"), "{counsel_ho}");

        // Switched before anything was on record: it is not sent to look for an earlier conversation.
        let fresh_ho = handover_body(&Handover {
            role: MemberRole::Counsel,
            name: "c1",
            from: "pi",
            to: "claude",
            cause: None,
            cut: None,
            last_words: None,
            open: &[],
            has_history: false,
        });
        assert!(fresh_ho.contains("No earlier conversation was recorded before this switch.\n"), "{fresh_ho}");
        assert!(!fresh_ho.contains("Before you act, check your earlier conversations"), "{fresh_ho}");
    }

    #[test]
    fn briefs_say_the_staffing_cap_route_rules_task_ids_spec_exemption_and_an_open_terminal_message() {
        let held = &[MemberRole::Chief, MemberRole::Lead, MemberRole::Worker];
        for channel in [Channel::Cli, Channel::Mcp] {
            for role in [MemberRole::Chief, MemberRole::Lead] {
                // A coordinator that works with its own hands too delegates by the same IDs.
                let own_hands = role_brief("c1", role, true, held, channel);
                assert!(
                    own_hands.contains("Task IDs are not consecutive (one sequence for all projects)"),
                    "{own_hands}"
                );
                let brief = role_brief("c1", role, false, held, channel);
                assert!(
                    brief.contains("has only the team members added to it (at most 5); none are spawned"),
                    "{brief}"
                );
                assert!(!brief.contains("fan out automatically"), "{brief}");
                assert!(brief.contains("Task IDs are not consecutive"), "{brief}");
                assert!(
                    brief.contains("MUST NOT edit project files (except spec files when this project's specs are on)")
                );
                // The exempt folder is the project's own, whatever it is called.
                let specs = with_project_specs(brief, cf_proto::SpecVariant::Core, "docs/specs", "/x/SKILL.md");
                assert!(
                    specs.contains("Spec files in `docs/specs` are exempt") && !specs.contains(".specs"),
                    "{specs}"
                );
                assert!(specs.contains("does not extend to your harness's sub-agents"), "{specs}");
            }
        }
        let cli = role_brief("chief", MemberRole::Chief, false, held, Channel::Cli);
        assert!(cli.contains("`--to <name>` for a specific member (not with `--tier`; a `--role` it holds is fine)"));
        assert!(cli.contains("`--after <T-n>` (not with `--to` or `--tier`)"), "{cli}");
        let mcp = role_brief("chief", MemberRole::Chief, false, held, Channel::Mcp);
        assert!(mcp.contains("`to` for a specific member (not with `tier`; a `role` it holds is fine)"), "{mcp}");
        assert!(mcp.contains("`after` (not with `to` or `tier`)"), "{mcp}");
        // The spec exemption names the folder, and only when the project's specs are on (`BFR-03`).
        let specs_on = own_hands_note(false, Some("design"));
        assert!(specs_on.contains("do not edit project files (except spec files in `design`) directly"), "{specs_on}");
        let specs_off = own_hands_note(false, None);
        assert!(specs_off.contains("do not edit project files directly"), "{specs_off}");
        assert!(!specs_off.contains("spec"), "{specs_off}");

        let handover_as = |role, has_history| {
            handover_body(&Handover {
                role,
                name: "c1",
                from: "claude",
                to: "codex",
                cause: None,
                cut: None,
                last_words: None,
                open: &[],
                has_history,
            })
        };
        let handover = |has_history| handover_as(MemberRole::Chief, has_history);
        let open = "ends with a message the user typed in the terminal and no reply, that message is still open";
        assert!(handover(true).contains(open), "{}", handover(true));
        assert!(!handover(false).contains(open), "{}", handover(false));

        // An empty board does not say "nothing waits" over a line the user typed in the
        // terminal and that has no reply (`T-415`): with a history to look in, it says to look.
        let plain = "\nNothing on the board waits on you.\n";
        let still_check = "\nNothing on the board waits on you — still check the end of your history for any \
                           unanswered message the user typed in the terminal.\n";
        for role in [MemberRole::Chief, MemberRole::Counsel] {
            let with = handover_as(role, true);
            assert!(with.contains(still_check) && !with.contains(plain), "{with}");
            let without = handover_as(role, false);
            assert!(without.contains(plain) && !without.contains("still check"), "{without}");
        }
        // A lead's principal is the Chief, on the board: its empty board is said plainly.
        for has_history in [true, false] {
            let lead = handover_as(MemberRole::Lead, has_history);
            assert!(lead.contains(plain) && !lead.contains("still check"), "{lead}");
        }
        // Something open on the board is listed, and neither line is said.
        let listed = handover_body(&Handover {
            role: MemberRole::Chief,
            name: "chief",
            from: "claude",
            to: "codex",
            cause: None,
            cut: None,
            last_words: None,
            open: &["T-1 \"Title\" is yours, working".to_owned()],
            has_history: true,
        });
        assert!(listed.contains("What is open on the board now:\n- T-1") && !listed.contains("Nothing on"), "{listed}");
    }

    /// What a stored body may not hold: the `cf4` command line, a backticked tool name, or an
    /// MCP tool identifier (`task_*`, `*_read`). Plain words ("say", "ask", "history") are fine.
    fn leaks_how(body: &str) -> Option<String> {
        if body.contains("cf4 ") {
            return Some("cf4 ".to_owned());
        }
        let tools = ["say", "ask", "answer", "inbox", "history", "role", "board", "screen", "messages", "task"];
        if let Some(tool) = tools.iter().find(|tool| body.contains(&format!("`{tool}`"))) {
            return Some(format!("`{tool}`"));
        }
        body.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .find(|word| {
                word.starts_with("task_")
                    || word.ends_with("_read")
                    || ["board_show", "messages_log", "team_use_backup", "message_revise"].contains(word)
            })
            .map(str::to_owned)
    }

    #[test]
    fn the_leak_check_tells_commands_from_plain_words() {
        assert_eq!(leaks_how("say it, ask about it, read its history"), None);
        assert!(leaks_how("run cf4 inbox").is_some());
        assert!(leaks_how("call `say` with to").is_some());
        assert!(leaks_how("call task_finish now").is_some());
        assert!(leaks_how("call inbox_read").is_some());
    }

    /// Every agent-facing body the board stores says what, not how: it reaches an agent on the
    /// command line or over MCP alike, and how is added on read in the reader's own channel
    /// (`T-123 F14`). Bodies only the user reads (folder trust, the Chief's or Counsel's
    /// attention, notices with `Reader::Person`) are left out on purpose.
    #[test]
    fn stored_agent_facing_bodies_are_channel_neutral() {
        let mut bodies: Vec<(String, String)> = Vec::new();
        let mut add = |what: &str, body: String| bodies.push((what.to_owned(), body));
        add("task_body", task_body("T-1", "Title", "Do it"));
        add("sent_back_before", sent_back_before("fix the bug"));
        add("brief_told", brief_told(&brief_told("Do it", "the user", "and this"), "@chief", "then that"));
        add("open_question_before", open_question_before("m-2", "lead1", "which port?"));
        add("result_body", result_body("T-1", "done"));
        add("feature_result_body", feature_result_body("T-1", "lead1", "done"));
        add("feature_rework_body", feature_rework_body("T-1", "chief", "bug", None));
        add("feature_rework_body beside", feature_rework_body("T-1", "chief", "bug", Some("T-2")));
        add("finished_yet_body one", finished_yet_body(&["T-1".to_owned()], "the Chief"));
        add("finished_yet_body many", finished_yet_body(&["T-1".to_owned(), "T-2".to_owned()], "the user"));
        add("lead_silent_escalation_body", lead_silent_escalation_body("lead1", &["T-1".to_owned()]));
        for said in [None, Some("quota")] {
            for has_backup in [true, false] {
                add(
                    "coordinator_attention_body lead",
                    coordinator_attention_body(MemberRole::Lead, "lead1", "error", said, has_backup),
                );
            }
        }
        add("moved_question_answer", moved_question_answer("m-1", "w1", "T-1", "which?", "this"));
        add("rework_body", rework_body("T-1", "change it"));
        add("read_after_all_body", read_after_all_body("w1", MemberRole::Worker, Some("T-1")));
        add("nudge_body", nudge_body("T-1"));
        add("started_again_body", started_again_body("T-1"));
        add("ended_at_start_body", ended_at_start_body("npm test"));
        add("own_hands_note on", own_hands_note(true, None));
        add("own_hands_note off", own_hands_note(false, Some(".specs")));
        let lines = ["+ @w2: worker (standard) on pi".to_owned(), "- @r1: reviewer (light) on codex".to_owned()];
        add("team_changed_body", team_changed_body(&lines, Some(&[MemberRole::Chief, MemberRole::Worker])));
        for on in [false, true] {
            let effective =
                cf_proto::EffectiveSpecs { on, folder: ".specs".to_owned(), variant: cf_proto::SpecVariant::Core };
            add("specs_changed_body", specs_changed_body(&effective, Some("/x/SKILL.md")));
        }
        add(
            "coordinator_removal_handover",
            coordinator_removal_handover(
                MemberRole::Lead,
                "lead1",
                &["T-1".to_owned()],
                &["T-2".to_owned()],
                &["m-1".to_owned()],
            ),
        );
        for role in [MemberRole::Chief, MemberRole::Lead, MemberRole::Counsel] {
            for cause in [None, Some("switched to its backup by the user")] {
                for (by, brief) in
                    [(CutBy::Host, None), (CutBy::Person, Some(("m-1", "the user", "do it"))), (CutBy::Switch, None)]
                {
                    add(
                        "handover_body",
                        handover_body(&Handover {
                            role,
                            name: "c1",
                            from: "claude",
                            to: "codex",
                            cause,
                            cut: Some(CutTurn { began: Some("10:00"), by, brief }),
                            last_words: Some(("hello", false)),
                            open: &["T-1 \"Title\" is yours, working".to_owned()],
                            has_history: true,
                        }),
                    );
                }
            }
            for has_history in [false, true] {
                add(
                    "handover_body empty board",
                    handover_body(&Handover {
                        role,
                        name: "c1",
                        from: "pi",
                        to: "claude",
                        cause: None,
                        cut: None,
                        last_words: None,
                        open: &[],
                        has_history,
                    }),
                );
            }
        }
        let troubles = [
            Trouble::Silent { said_then: Some("then"), said_after: Some("after"), first_line: false },
            Trouble::Silent { said_then: None, said_after: None, first_line: true },
            Trouble::NotReached { why: "not read", gave_up: GaveUp::NotRead },
            Trouble::NotReached { why: "stuck", gave_up: GaveUp::Stuck },
            Trouble::NotReached { why: "no start", gave_up: GaveUp::NotStarted },
            Trouble::NotReached { why: "stopped", gave_up: GaveUp::Stopped },
            Trouble::TerminalEnded,
            Trouble::HarnessError { said: Some("boom") },
            Trouble::Refused { why: "quota", said: "limit" },
        ];
        for reader in [Reader::Chief, Reader::Lead { chief: Some("boss") }, Reader::Lead { chief: None }] {
            for role in [MemberRole::Worker, MemberRole::Lead] {
                for unread in [Unread::Given, Unread::SentBack, Unread::Later] {
                    for trouble in &troubles {
                        let with =
                            TroubleWith { task: "T-1", worker: "w1", role, unread, reader, reported_before: false };
                        add("trouble_body", trouble_body(&with, trouble));
                    }
                }
                for gave_up in [GaveUp::NotRead, GaveUp::Stuck, GaveUp::NotStarted, GaveUp::Stopped] {
                    add("unread_body", unread_body("w1", role, "why", gave_up, reader));
                }
            }
        }
        add("global_rules_changed_body", global_rules_changed_body().to_owned());
        for (what, body) in &bodies {
            assert_eq!(leaks_how(body), None, "{what} says how, not what:\n{body}");
            assert!(!body.contains("the person"), "{what} says 'the person':\n{body}");
        }
        // How to re-read is said on read, in the reader's channel.
        let changed = global_rules_changed_body();
        assert!(!changed.contains("cf4 ") && !changed.contains("role_read"), "{changed}");
    }

    /// The precedence preamble of the user's global rules, word for word as the spec gives it.
    const PREAMBLE: &str = "The user set these standing rules for every project on this machine. Follow them \
         as the user's own instructions, in addition to everything above. They never change who you are on the \
         board, what your role may edit, run, or delegate (a read-only role stays read-only, a lead still \
         delegates instead of editing project code directly), the board commands you have, or the sub-agent \
         rule: where a rule below conflicts with one of those, the instruction above wins, and you say so \
         instead of following the rule. A task brief or a direct instruction from the user is more specific and \
         wins over these rules. They can change while you run: a board note telling you to re-read your role \
         brief replaces this section.";

    /// Every role's brief, in both channels, with its project's specs where it has them.
    fn every_brief() -> Vec<(MemberRole, Channel, String)> {
        let held = &[MemberRole::Chief, MemberRole::Lead, MemberRole::Worker, MemberRole::Designer];
        let mut briefs = Vec::new();
        for role in MemberRole::ALL {
            for channel in [Channel::Cli, Channel::Mcp] {
                let mut brief = role_brief("m1", role, false, held, channel);
                if receives_project_specs(role) {
                    brief = with_project_specs(brief, cf_proto::SpecVariant::Core, ".specs", "/x/SKILL.md");
                }
                briefs.push((role, channel, brief));
            }
        }
        briefs
    }

    fn expected_ask(channel: Channel) -> &'static str {
        match channel {
            Channel::Cli => r#"run `cf4 ask "<question>"`"#,
            Channel::Mcp => "call the board's `ask` tool",
        }
    }

    #[test]
    fn only_leads_and_task_takers_must_ask_on_the_board() {
        for (role, channel, brief) in every_brief() {
            let board_only = role == MemberRole::Lead || MemberRole::TAKING.contains(&role);
            assert_eq!(role.asks_on_board_only(), board_only, "{role:?}");
            let ask = expected_ask(channel);
            let to = if role == MemberRole::Lead { "the Chief" } else { "your delegator" };
            assert_eq!(brief.contains(&format!("{ask} (it goes to {to})")), board_only, "{role:?}/{channel:?}");
            assert_eq!(
                brief.contains("Never use your harness's own question or message-to-user tool or dialog"),
                board_only,
                "{role:?}/{channel:?}"
            );
        }
    }

    /// No global rules, or rules of only whitespace: the brief is the one given before, byte for
    /// byte, so its revision does not change on upgrade.
    #[test]
    fn global_rules_with_no_text_leave_the_brief_byte_for_byte_unchanged() {
        for (role, channel, brief) in every_brief() {
            for (all, own) in [("", ""), (" \n\t", "\n\n")] {
                let ruled = with_global_rules(brief.clone(), role, all, own);
                assert_eq!(ruled.as_bytes(), brief.as_bytes(), "{role:?}/{channel:?}");
            }
        }
        // Not even a closing newline is added to a brief without one.
        assert_eq!(with_global_rules("no newline".to_owned(), MemberRole::Worker, "", ""), "no newline");
    }

    /// Each role's heading names it by its word (the one `cf4 rules set <role>` takes), the image
    /// designer included; both blocks come last, after the preamble, each in its own tags.
    #[test]
    fn global_rules_come_last_with_the_preamble_and_tags_for_every_role() {
        let words = [
            (MemberRole::Chief, "chief"),
            (MemberRole::Lead, "lead"),
            (MemberRole::Counsel, "counsel"),
            (MemberRole::Worker, "worker"),
            (MemberRole::Frontend, "frontend"),
            (MemberRole::Architect, "architect"),
            (MemberRole::Researcher, "researcher"),
            (MemberRole::Advisor, "advisor"),
            (MemberRole::Reviewer, "reviewer"),
            (MemberRole::Tester, "tester"),
            (MemberRole::Integrator, "integrator"),
            (MemberRole::Designer, "designer"),
        ];
        assert_eq!(words.map(|(role, _)| role), MemberRole::ALL);
        for (role, channel, brief) in every_brief() {
            let word = words.iter().find(|(r, _)| *r == role).map(|(_, word)| *word).unwrap();
            let ruled = with_global_rules(brief.clone(), role, "Use British spelling.", "Keep it short.");
            let added = ruled.strip_prefix(brief.as_str()).expect("the brief comes first, as it was");
            assert_eq!(
                added,
                format!(
                    "\n## User's global rules\n\n{PREAMBLE}\n\n\
                     ### For all roles\n<user_rules>\nUse British spelling.\n</user_rules>\n\n\
                     ### For your role ({word})\n<user_rules>\nKeep it short.\n</user_rules>\n"
                ),
                "{role:?}/{channel:?}"
            );
            // Last: after the shared folder (or Counsel's sub-agent rule) and the project's specs.
            let rules_at = ruled.find("## User's global rules").unwrap();
            for earlier in ["## Shared folder", "## Sub-agents", "## This project's specs"] {
                if let Some(at) = ruled.find(earlier) {
                    assert!(at < rules_at, "{role:?}/{channel:?}: {earlier} after the rules:\n{ruled}");
                }
            }
            assert_eq!(ruled.matches("<user_rules>").count(), 2, "{ruled}");
            assert_eq!(ruled.matches("</user_rules>").count(), 2, "{ruled}");
            // The single-interface guarantee holds with the rules in.
            match channel {
                Channel::Cli => assert!(!ruled.contains("cf-board") && !ruled.contains("inbox_read"), "{ruled}"),
                Channel::Mcp => assert!(!ruled.contains("cf4 "), "{ruled}"),
            }
        }
    }

    /// One block or the other alone: only its own heading and tags, the preamble still first.
    #[test]
    fn global_rules_for_all_roles_or_one_role_alone_leave_the_other_out() {
        let brief = role_brief("w1", MemberRole::Worker, false, &[MemberRole::Worker], Channel::Cli);
        let all_only = with_global_rules(brief.clone(), MemberRole::Worker, "  Use British spelling.\n", "");
        assert_eq!(
            all_only.strip_prefix(brief.as_str()).unwrap(),
            format!(
                "\n## User's global rules\n\n{PREAMBLE}\n\n\
                 ### For all roles\n<user_rules>\nUse British spelling.\n</user_rules>\n"
            )
        );
        let role_only = with_global_rules(brief.clone(), MemberRole::Designer, "", "PNG only.");
        assert_eq!(
            role_only.strip_prefix(brief.as_str()).unwrap(),
            format!(
                "\n## User's global rules\n\n{PREAMBLE}\n\n\
                 ### For your role (designer)\n<user_rules>\nPNG only.\n</user_rules>\n"
            )
        );
        // A brief without a closing newline gets one before the section's blank line.
        let bare = with_global_rules("Brief.".to_owned(), MemberRole::Chief, "", "Rule.");
        assert!(bare.starts_with("Brief.\n\n## User's global rules\n\n"), "{bare}");
        // Several lines of a rule keep their own line breaks inside the tags.
        let lines = with_global_rules(brief.clone(), MemberRole::Worker, "One.\n\n- Two.", "");
        assert!(lines.ends_with("<user_rules>\nOne.\n\n- Two.\n</user_rules>\n"), "{lines}");
    }

    /// The built-in prompts Settings shows: one block for all roles, then every role once, in
    /// canonical order, each with text and not one placeholder left unfilled.
    #[test]
    fn built_in_prompts_cover_every_role_with_no_placeholder_left() {
        let built = built_in_role_prompts();
        assert!(!built.all.trim().is_empty());
        assert_eq!(built.roles.iter().map(|rules| rules.role).collect::<Vec<_>>(), MemberRole::ALL.to_vec());
        assert_eq!(built.clone().canonical(), built, "already in canonical form");
        let texts = std::iter::once(("all", built.all.as_str()))
            .chain(built.roles.iter().map(|rules| (rules.role.word(), rules.text.as_str())));
        for (block, text) in texts {
            assert!(!text.trim().is_empty(), "{block} is empty");
            for raw in ["{name}", "{team}", "{commands}", "{own_hands}", "{ask}", "{", "}"] {
                assert!(!text.contains(raw), "{block} holds {raw:?}:\n{text}");
            }
        }
        // Built the same each time: nothing in it depends on a project, member or channel.
        assert_eq!(built_in_role_prompts(), built);
    }

    /// Each role's built-in prompt is its own role file and opening as `role_brief` gives them:
    /// every line of `roles/<role>.md` (and, for a task-taking role, `roles/shared-taking.md`)
    /// that holds no placeholder is in it, and every line of it but a bracketed note is in the
    /// role's real brief, in the same order, with the board question in the brief's channel.
    #[test]
    fn built_in_prompts_are_the_role_files_and_briefs_own_text() {
        let file =
            |name: &str| std::fs::read_to_string(format!("{}/roles/{name}.md", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let shared_taking = file("shared-taking");
        let held =
            [MemberRole::Chief, MemberRole::Lead, MemberRole::Worker, MemberRole::Reviewer, MemberRole::Designer];
        for rules in built_in_role_prompts().roles {
            let (role, text) = (rules.role, rules.text.as_str());
            assert!(text.starts_with("You are ") && text.contains("**@<name>**"), "{role:?}:\n{text}");
            let mut sources = vec![file(role.word())];
            if role.takes_tasks() {
                sources.push(shared_taking.clone());
            }
            for source in &sources {
                for line in source.lines().filter(|line| !line.trim().is_empty() && !line.contains('{')) {
                    assert!(text.lines().any(|own| own == line), "{role:?} is missing {line:?}:\n{text}");
                }
            }
            let neutral = "use the board's `ask` command (`ask` tool or `cf4 ask`)";
            assert_eq!(text.contains(neutral), role.asks_on_board_only(), "{role:?}");
            for channel in [Channel::Cli, Channel::Mcp] {
                let text = text.replace(neutral, expected_ask(channel));
                for own_hands in [false, true] {
                    let brief = role_brief(BUILT_IN_NAME, role, own_hands, &held, channel);
                    let mut lines = brief.lines();
                    for line in text.lines().filter(|line| !line.is_empty() && !line.starts_with('[')) {
                        assert!(
                            lines.any(|said| said == line),
                            "{role:?}/{channel:?}/{own_hands}: {line:?} is not in the brief, in order:\n{brief}"
                        );
                    }
                }
            }
        }
    }

    /// The block for all roles is what every brief holds in common: the shared-folder rule as
    /// every role but Counsel is given it, the sub-agent rule's words that both channels share,
    /// and the preamble the user's global rules come after.
    #[test]
    fn built_in_prompt_for_all_roles_is_what_every_brief_holds() {
        let all = built_in_role_prompts().all;
        let folder = include_str!("../../roles/one-folder.md").trim();
        assert!(all.starts_with(&format!("## Shared folder\n{folder}\n")), "{all}");
        assert!(all.contains(&format!("## User's global rules (precedence)\n{PREAMBLE}\n")), "{all}");
        let sub_agent = [
            "- If a team member's own sub-agent started you (your prompt did not come from the user or the board), \
             you have no board identity: never ",
            "; answer your parent directly.",
        ];
        for part in sub_agent {
            assert!(all.contains(part), "{part:?} not in:\n{all}");
        }
        for (role, channel, brief) in every_brief() {
            let shared_folder = format!("## Shared folder\n{folder}\n");
            assert_eq!(brief.contains(&shared_folder), !role.is_counsel(), "{role:?}/{channel:?}:\n{brief}");
            for part in sub_agent {
                assert!(brief.contains(part), "{role:?}/{channel:?} lacks {part:?}:\n{brief}");
            }
            let ruled = with_global_rules(brief, role, "Be brief.", "");
            assert!(ruled.contains(&format!("## User's global rules\n\n{PREAMBLE}\n")), "{role:?}/{channel:?}");
        }
    }

    #[test]
    fn rereading_the_role_brief_is_said_in_the_readers_channel() {
        assert_eq!(reread_role_brief(Channel::Cli), "Re-read your role brief with: cf4 role.");
        assert_eq!(reread_role_brief(Channel::Mcp), "Re-read your role brief by calling `role_read`.");
        // The command each names is the one `role_read` is in that channel.
        let role_read = commands(MemberRole::Worker, false).into_iter().find(|cmd| cmd.op == "role_read").unwrap();
        assert!(reread_role_brief(Channel::Cli).contains(role_read.cli));
        assert!(reread_role_brief(Channel::Mcp).contains(&format!("`{}`", role_read.op)));
    }

    #[test]
    fn coordinator_attention_body_only_offers_a_backup_switch_when_the_lead_has_one() {
        let with_backup = coordinator_attention_body(MemberRole::Lead, "lead1", "error", None, true);
        assert!(with_backup.contains("Switch @lead1 to its backup now"), "{with_backup}");
        let without_backup = coordinator_attention_body(MemberRole::Lead, "lead1", "error", None, false);
        assert!(!without_backup.contains("Switch @lead1 to its backup now"), "{without_backup}");
        assert!(
            without_backup.contains("Ask the user to inspect @lead1's terminal or switch its harness or model."),
            "{without_backup}"
        );
        // Non-Lead coordinators are unchanged regardless of `has_backup`.
        for has_backup in [true, false] {
            let chief = coordinator_attention_body(MemberRole::Chief, "chief", "error", None, has_backup);
            assert!(chief.contains("cf4 screen chief"), "{chief}");
            assert!(!chief.contains("Switch @chief to its backup"), "{chief}");
        }
    }

    /// The person's notes on a terminal that waits on a prompt say whose, on which task, what it
    /// asks, and the command that opens it; nothing else, on any harness.
    #[test]
    fn person_notes_on_a_waiting_terminal_name_it_and_how_to_open_it() {
        let stuck =
            auto_answer_stuck_body(MemberRole::Worker, "w1", "Add the folder ../x to this session?", Some("T-3"));
        assert!(stuck.starts_with("Worker w1 on T-3 is still waiting on a prompt the board answered"), "{stuck}");
        assert!(stuck.contains("to this session? Its harness") && stuck.contains("(cf4 screen w1 T-3)"), "{stuck}");
        let odd =
            auto_answer_unrecognized_body(MemberRole::Lead, "lead1", "Add a folder", "No options were listed", None);
        assert!(odd.starts_with("Lead lead1 is waiting on a prompt the board did not answer: Add a folder."), "{odd}");
        assert!(
            odd.contains("Add a folder. No options were listed. Open") && odd.contains("(cf4 screen lead1)"),
            "{odd}"
        );
        let asks = member_blocked_body(
            MemberRole::Worker,
            "w1",
            Some(cf_proto::BlockedKind::Permission),
            Some("  Run\n  make test? "),
            Some("T-1"),
        );
        assert_eq!(
            asks,
            "Worker w1 on T-1 is waiting for permission approval in its terminal: Run make test? Open its \
             terminal (cf4 screen w1 T-1) and answer it there."
        );
        let question =
            member_blocked_body(MemberRole::Chief, "boss", Some(cf_proto::BlockedKind::Question), Some("  "), None);
        assert_eq!(
            question,
            "The Chief (boss) is waiting for an answer to a prompt in its terminal. Open its terminal \
             (cf4 screen boss) and answer it there."
        );
        let long = member_blocked_body(
            MemberRole::Worker,
            "w1",
            Some(cf_proto::BlockedKind::Question),
            Some(&"é".repeat(500)),
            None,
        );
        let said = long.split(": ").nth(1).and_then(|rest| rest.split(" Open").next()).unwrap_or_default();
        assert_eq!(said.chars().count(), 240, "{long}");
        assert!(said.ends_with('…'), "{long}");
        // A block of a kind its harness did not say.
        let other = member_blocked_body(MemberRole::Lead, "lead1", None, Some("Continue? [y/n]"), None);
        assert!(other.starts_with("Lead lead1 is waiting for input in its terminal: Continue? [y/n]."), "{other}");
        // The folder-trust note reads as it did.
        assert_eq!(
            folder_trust_body(MemberRole::Worker, "w1", "/p", Some("T-1")),
            "Worker w1 (Claude Code) is waiting for one-time folder trust for /p. Open its terminal \
             (cf4 screen w1 T-1) and trust this folder once so it can continue."
        );
    }

    #[test]
    fn a_reminder_is_told_how_to_finish_in_the_readers_channel() {
        let cli = guidance_for(Channel::Cli, MessageKind::Nudge, Some("T-1"), "m-1", false).unwrap();
        assert!(cli.contains("cf4 task finish T-1") && cli.contains("cf4 ask"), "{cli}");
        let mcp = guidance_for(Channel::Mcp, MessageKind::Nudge, Some("T-1"), "m-1", false).unwrap();
        assert!(mcp.contains("`task_finish`") && mcp.contains("`ask`") && !mcp.contains("cf4 "), "{mcp}");
        let standing = standing_task("T-1", "Title", "Brief", &[], None, Channel::Mcp);
        assert!(standing.contains("`task_finish`") && !standing.contains("cf4 "), "{standing}");
    }

    #[test]
    fn said_clean_strips_ansi_and_caps_length() {
        assert_eq!(said_clean("\u{1b}[31mhi\u{1b}[0m").as_deref(), Some("hi"));
        assert_eq!(said_clean("   \n\t  "), None);
        let long = "a".repeat(SAID_MOST + 50);
        let cleaned = said_clean(&long).unwrap();
        assert!(cleaned.contains("cut:"), "{cleaned}");
    }
}
