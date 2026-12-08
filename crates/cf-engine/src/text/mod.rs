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
                            assert!(rendered.contains("No worktrees"), "{rendered}");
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

    #[test]
    fn role_labels_and_own_hands_note_are_accurate() {
        let chief_note = own_hands_note(MemberRole::Chief, true);
        assert!(!chief_note.contains("feature open"), "{chief_note}");

        let rework = feature_rework_body("T-1", "chief", "bug", None);
        assert!(!rework.contains("yourself or with") && rework.contains("Delegate"), "{rework}");
        let rework_beside = feature_rework_body("T-1", "chief", "bug", Some("T-2"));
        assert!(rework_beside.contains("Delegate") && rework_beside.contains("T-2"), "{rework_beside}");

        let unread = unread_body("lead1", MemberRole::Lead, "stopped", GaveUp::Stopped, true);
        assert!(unread.starts_with("Lead lead1 has not read") && !unread.contains("Worker lead1"), "{unread}");

        let read_back = read_after_all_body("r1", MemberRole::Reviewer, Some("T-4"));
        assert!(read_back.starts_with("Reviewer r1 has now read"), "{read_back}");

        let trouble = trouble_body(
            &TroubleWith {
                task: "T-3",
                worker: "r1",
                role: MemberRole::Reviewer,
                unread: Unread::Given,
                for_the_person: false,
                reported_before: false,
            },
            &Trouble::HarnessError { said: Some("boom") },
        );
        assert!(trouble.starts_with("Reviewer r1's harness reported"), "{trouble}");
        assert!(trouble.contains("cf4 say r1 --task T-3"), "{trouble}");
        assert!(trouble.contains("cf4 say person"), "{trouble}");

        let counsel_ho = handover_body(&Handover {
            role: MemberRole::Counsel,
            name: "c1",
            from: "claude",
            to: "codex",
            cause: None,
            cut: None,
            last_words: None,
            open: &[],
        });
        assert!(counsel_ho.contains("You are Counsel @c1 now.") && !counsel_ho.contains("lead"), "{counsel_ho}");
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
