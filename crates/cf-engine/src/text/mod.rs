//! Board-authored text and role briefs. Single source of truth shared by CLI and MCP.

/// Expands to `concat!` with the single shared Chief/Counsel `say` Inbox clarification (`m-4331`).
macro_rules! with_say_person_inbox {
    () => {
        "Use `person` to leave a note in the user's Inbox."
    };
    ($before:literal) => {
        concat!($before, " Use `person` to leave a note in the user's Inbox.")
    };
    ($before:literal, $after:literal) => {
        concat!($before, " Use `person` to leave a note in the user's Inbox. ", $after)
    };
}

/// Shared clarification for Chief and Counsel `say` descriptions (CLI & MCP, `m-4331`).
pub const SAY_PERSON_INBOX: &str = with_say_person_inbox!();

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
    match role.effective() {
        MemberRole::Chief => format!("The Chief ({name})"),
        other => format!("{} {name}", capitalised(other.name())),
    }
}

pub(super) fn role_object(role: MemberRole, name: &str) -> String {
    match role.effective() {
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

    /// Full rendered-prompt matrix covering every role × channel × team shape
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
                for &(shape, held) in team_shapes {
                    let handle = match role {
                        MemberRole::Chief => "chief",
                        MemberRole::Lead => "lead1",
                        other => other.word(),
                    };
                    let rendered = role_brief(handle, role, held, channel);
                    assert!(!rendered.is_empty(), "{role:?}/{channel:?}/{shape}");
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
                            "{role:?}/{channel:?} ({shape}) contained {bad:?}:\n{rendered}"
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
                            assert!(!rendered.contains("cf4 "), "{role:?} MCP brief leaked CLI command:\n{rendered}");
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
                        assert!(
                            rendered.contains(COUNSEL_NEVER_MODIFIES) && !rendered.contains("Remain read-only"),
                            "counsel must never modify the project:\n{rendered}"
                        );
                    }
                    // No role is given a shared-folder or Git rule (the shared paragraph is gone).
                    assert!(
                        !rendered.contains("## Shared folder") && !rendered.to_lowercase().contains("git"),
                        "{role:?} ({shape}) holds a folder or Git rule:\n{rendered}"
                    );
                    if role.coordinates() {
                        assert!(
                            !rendered.contains("yourself or with"),
                            "{role:?} said 'yourself or with':\n{rendered}"
                        );
                        let has_leads = held.contains(&MemberRole::Lead);
                        if role == MemberRole::Chief {
                            let needle = match channel {
                                Channel::Cli => "cf4 task check",
                                Channel::Mcp => "`task_check`",
                            };
                            assert_eq!(rendered.contains(needle), has_leads, "chief task_check ({shape})");
                            let rule_pos = rendered.find("\n\n## How you work").expect("missing How you work");
                            assert!(rule_pos < rendered.find("## Commands").unwrap(), "{rendered}");
                        }
                        if role == MemberRole::Lead {
                            assert!(rendered.contains("You report to the Chief."), "{rendered}");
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
    fn role_labels_are_accurate() {
        let rework = feature_rework_body("T-1", "chief", "bug", None);
        assert!(
            !rework.contains("Delegate the defect fix")
                && rework.contains(
                    "Address and verify the fixes (directly or by delegating to a team member on this board)"
                ),
            "{rework}"
        );
        let rework_beside = feature_rework_body("T-1", "chief", "bug", Some("T-2"));
        assert!(
            !rework_beside.contains("Delegate the defect fix")
                && rework_beside.contains("Address and verify the fixes")
                && rework_beside.contains("T-2"),
            "{rework_beside}"
        );

        let reminder_one = finished_yet_body(&["T-1".to_owned()]);
        assert!(
            !reminder_one.contains("continue delegating") && reminder_one.contains("otherwise continue working on it."),
            "{reminder_one}"
        );
        let reminder_many = finished_yet_body(&["T-1".to_owned(), "T-2".to_owned()]);
        assert!(
            !reminder_many.contains("continue delegating")
                && reminder_many.contains("otherwise continue working on each."),
            "{reminder_many}"
        );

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
            &Trouble::HarnessError(crate::board::Cause::HarnessError { said: Some("boom"), rested_note: None }),
        );
        assert!(trouble.starts_with("Reviewer r1's harness reported"), "{trouble}");
        assert!(!trouble.contains("boom"), "Chief must not see harness quote: {trouble}");
        assert!(!trouble.contains("send a message to start a turn"), "no unverified retry sentence: {trouble}");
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
            &Trouble::HarnessError(crate::board::Cause::HarnessError { said: None, rested_note: None }),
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
            recent_terminal: None,
            active_specs: None,
            open: &[],
            has_history: true,
            outgoing_transcript_missing: false,
        });
        assert!(counsel_ho.contains("You are Counsel @c1 now.") && !counsel_ho.contains("lead"), "{counsel_ho}");
        assert!(counsel_ho.contains("This handover is reference context only"), "{counsel_ho}");
        assert!(counsel_ho.contains("Earlier recorded history is available in your board history"), "{counsel_ho}");
        assert!(!counsel_ho.contains("Then tell "), "{counsel_ho}");
        assert!(counsel_ho.contains("continue from where the previous session left off"), "{counsel_ho}");

        // Switched before anything was on record: it is not sent to look for an earlier conversation.
        let fresh_ho = handover_body(&Handover {
            role: MemberRole::Counsel,
            name: "c1",
            from: "pi",
            to: "claude",
            cause: None,
            cut: None,
            last_words: None,
            recent_terminal: None,
            active_specs: None,
            open: &[],
            has_history: false,
            outgoing_transcript_missing: false,
        });
        assert!(fresh_ho.contains("No earlier conversation was recorded before this switch.\n"), "{fresh_ho}");
        assert!(!fresh_ho.contains("Earlier recorded history is available"), "{fresh_ho}");

        // Missing transcript on an outgoing session with no other history: explicitly reported,
        // never sent to search empty board history.
        let missing_ho = handover_body(&Handover {
            role: MemberRole::Chief,
            name: "chief",
            from: "claude",
            to: "codex",
            cause: None,
            cut: None,
            last_words: None,
            recent_terminal: None,
            active_specs: None,
            open: &[],
            has_history: false,
            outgoing_transcript_missing: true,
        });
        assert!(missing_ho.contains("outgoing session's harness did not save a readable transcript"), "{missing_ho}");
        assert!(!missing_ho.contains("Earlier recorded history is available"), "{missing_ho}");

        // Missing outgoing transcript even when earlier history exists: never tell the incoming
        // session to look in board history for the missing outgoing terminal turn (`NB-2`).
        for role in [MemberRole::Chief, MemberRole::Counsel] {
            let partial_missing_ho = handover_body(&Handover {
                role,
                name: "seat",
                from: "claude",
                to: "codex",
                cause: None,
                cut: Some(CutTurn { by: CutBy::Switch, began: None, brief: None }),
                last_words: None,
                recent_terminal: None,
                active_specs: None,
                open: &[],
                has_history: true,
                outgoing_transcript_missing: true,
            });
            assert!(
                partial_missing_ho.contains("outgoing session's harness did not save a readable transcript"),
                "{role:?}: {partial_missing_ho}"
            );
            assert!(
                partial_missing_ho.contains("Earlier recorded history is still available"),
                "{role:?}: {partial_missing_ho}"
            );
            assert!(
                partial_missing_ho.contains("no readable transcript was captured"),
                "{role:?}: {partial_missing_ho}"
            );
            assert!(
                !partial_missing_ho.contains("read the end of its conversation in your board history"),
                "{role:?}: {partial_missing_ho}"
            );
            assert!(
                partial_missing_ho.contains("\nNothing on the board waits on you.\n"),
                "{role:?}: {partial_missing_ho}"
            );
            assert!(
                !partial_missing_ho
                    .contains("still check your board history for any unanswered message the user typed"),
                "{role:?}: {partial_missing_ho}"
            );
        }
    }

    #[test]
    fn coordinators_route_by_their_commands_and_handovers_mention_an_open_terminal_message() {
        let held = &[MemberRole::Chief, MemberRole::Lead, MemberRole::Worker];
        for channel in [Channel::Cli, Channel::Mcp] {
            for role in [MemberRole::Chief, MemberRole::Lead] {
                // How to route is said once, by the generated commands, with no slot limit, queue
                // order or round count around it.
                let brief = role_brief("c1", role, held, channel);
                let has_leads = held.contains(&MemberRole::Lead);
                assert!(brief.contains(&render_commands(role, channel, has_leads)), "{brief}");
                for gone in ["at most 5", "FIFO", "~3 rounds", "Nearest non-critical", "## Team & routing"] {
                    assert!(!brief.contains(gone), "{role:?}/{channel:?} holds {gone:?}:\n{brief}");
                }
                assert_eq!(brief.matches("Use `needs` for genuine dependencies").count(), 1, "{brief}");
            }
        }
        let cli = role_brief("chief", MemberRole::Chief, held, Channel::Cli);
        assert!(cli.contains("[--to <name>] [--needs <T-12,T-19>] [--after <T-n>]"), "{cli}");
        let mcp = role_brief("chief", MemberRole::Chief, held, Channel::Mcp);
        assert!(mcp.contains("- `task_new` — ") && !mcp.contains("--to"), "{mcp}");

        let handover_as = |role, has_history| {
            handover_body(&Handover {
                role,
                name: "c1",
                from: "claude",
                to: "codex",
                cause: None,
                cut: None,
                last_words: None,
                recent_terminal: None,
                active_specs: None,
                open: &[],
                has_history,
                outgoing_transcript_missing: false,
            })
        };
        let handover = |has_history| handover_as(MemberRole::Chief, has_history);
        let open = "ends with a message the user typed and no reply, that message is still open";
        assert!(handover(true).contains(open), "{}", handover(true));
        assert!(!handover(false).contains(open), "{}", handover(false));

        // An empty board does not say "nothing waits" over a line the user typed in the
        // terminal and that has no reply (`T-415`): with a history to look in, it says to look.
        let plain = "\nNothing on the board waits on you.\n";
        let still_check = "\nNothing on the board waits on you — still check your board history for any \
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
            recent_terminal: None,
            active_specs: None,
            open: &["T-1 \"Title\" is yours, working".to_owned()],
            has_history: true,
            outgoing_transcript_missing: false,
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
        for outcome in cf_proto::TaskOutcome::ALL {
            add("result_body_with_outcome", result_body_with_outcome("T-1", "done", outcome));
            add("feature_result_body_with_outcome", feature_result_body_with_outcome("T-1", "lead1", "done", outcome));
        }
        add(
            "outcome_still_needed_body partial",
            outcome_still_needed_body("T-1", cf_proto::TaskOutcome::Partial, &["T-2".to_owned()]),
        );
        add(
            "outcome_still_needed_body blocked",
            outcome_still_needed_body("T-1", cf_proto::TaskOutcome::Blocked, &["T-2".to_owned(), "T-3".to_owned()]),
        );
        add("feature_result_body", feature_result_body("T-1", "lead1", "done"));
        add("feature_rework_body", feature_rework_body("T-1", "chief", "bug", None));
        add("feature_rework_body beside", feature_rework_body("T-1", "chief", "bug", Some("T-2")));
        add("finished_yet_body one", finished_yet_body(&["T-1".to_owned()]));
        add("finished_yet_body many", finished_yet_body(&["T-1".to_owned(), "T-2".to_owned()]));
        add("lead_silent_escalation_body", lead_silent_escalation_body("lead1", &["T-1".to_owned()]));
        for said in [None, Some("quota")] {
            let err_cause = crate::board::Cause::HarnessError { said, rested_note: None };
            let refusal_cause = crate::board::Cause::ProviderRefusal {
                kind: crate::board::RefusalCause::Usage,
                detail: "quota reached",
                said,
                backup_why: None,
            };
            let model_cause = crate::board::Cause::ProviderRefusal {
                kind: crate::board::RefusalCause::ModelUnavailable,
                detail: "model unavailable",
                said,
                backup_why: None,
            };
            for has_backup in [true, false] {
                for cause in [refusal_cause, model_cause, crate::board::Cause::SignIn] {
                    add(
                        "coordinator_attention_body lead",
                        coordinator_attention_body(MemberRole::Lead, "lead1", &cause, has_backup, Reader::Chief),
                    );
                }
                add(
                    "coordinator_turn_failed_body lead",
                    coordinator_turn_failed_body(MemberRole::Lead, "lead1", &err_cause, has_backup, Reader::Chief),
                );
            }
        }
        add("coordinator_later_turn_line lead", coordinator_later_turn_line(MemberRole::Lead, "lead1"));
        add("moved_question_answer", moved_question_answer("m-1", "w1", "T-1", "which?", "this"));
        add("rework_body", rework_body("T-1", "change it"));
        add("read_after_all_body", read_after_all_body("w1", MemberRole::Worker, Some("T-1")));
        add("nudge_body", nudge_body("T-1"));
        add("started_again_body", started_again_body("T-1"));
        add("ended_at_start_body", ended_at_start_body("npm test"));
        let lines = ["+ @w2: worker (standard) on pi".to_owned(), "- @r1: reviewer (light) on codex".to_owned()];
        add("team_changed_body", team_changed_body(&lines, Some(&[MemberRole::Chief, MemberRole::Worker])));
        let team = ["@chief: chief on claude".to_owned(), "@w2: worker (standard) on pi".to_owned()];
        add("team_now_body", team_now_body(&team, Some(&[MemberRole::Chief, MemberRole::Worker])));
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
                            last_words: Some(BoardWords {
                                request: "Design the auth layer",
                                follow_up: Some("OK"),
                                answered: false,
                            }),
                            recent_terminal: Some(RecentTerminal {
                                request: Some("Add Redis caching"),
                                follow_up: Some("proceed"),
                                last_reply: Some("Drafted the Redis plan."),
                                unanswered: true,
                            }),
                            active_specs: Some("Registry: .specs/registry.md\n- auth (active, 1/3): Auth"),
                            open: &[
                                "T-1 \"Title\" is yours, working".to_owned(),
                                "... and 2 more open items on the board (check the board to see all)".to_owned(),
                            ],
                            has_history: true,
                            outgoing_transcript_missing: false,
                        }),
                    );
                }
            }
            for has_history in [false, true] {
                for outgoing_transcript_missing in [false, true] {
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
                            recent_terminal: None,
                            active_specs: None,
                            open: &[],
                            has_history,
                            outgoing_transcript_missing,
                        }),
                    );
                }
            }
        }
        let troubles = [
            Trouble::Silent { said_then: Some("then"), said_after: Some("after"), first_line: false },
            Trouble::Silent { said_then: None, said_after: None, first_line: true },
            Trouble::NotReached { why: "not read", gave_up: GaveUp::NotRead },
            Trouble::NotReached { why: "stuck", gave_up: GaveUp::Stuck },
            Trouble::NotReached { why: "unconfirmed", gave_up: GaveUp::Unconfirmed },
            Trouble::NotReached { why: "no start", gave_up: GaveUp::NotStarted },
            Trouble::NotReached { why: "stopped", gave_up: GaveUp::Stopped },
            Trouble::TerminalEnded,
            Trouble::HarnessError(crate::board::Cause::HarnessError { said: Some("boom"), rested_note: None }),
            Trouble::Refused(crate::board::Cause::ProviderRefusal {
                kind: crate::board::RefusalCause::Rate,
                detail: "temporary rate limit",
                said: Some("Too many requests"),
                backup_why: None,
            }),
            Trouble::Refused(crate::board::Cause::ProviderRefusal {
                kind: crate::board::RefusalCause::ModelUnavailable,
                detail: "model unavailable or moved",
                said: Some("limit"),
                backup_why: None,
            }),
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
                for gave_up in
                    [GaveUp::NotRead, GaveUp::Stuck, GaveUp::Unconfirmed, GaveUp::NotStarted, GaveUp::Stopped]
                {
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

    /// Every role's brief, in both channels.
    fn every_brief() -> Vec<(MemberRole, Channel, String)> {
        let held = &[MemberRole::Chief, MemberRole::Lead, MemberRole::Worker, MemberRole::Designer];
        let mut briefs = Vec::new();
        for role in MemberRole::ALL {
            for channel in [Channel::Cli, Channel::Mcp] {
                briefs.push((role, channel, role_brief("m1", role, held, channel)));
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
            let when = if role == MemberRole::Lead {
                "Resolve issues independently within your scope. When blocked or a decision from the Chief is needed"
            } else {
                "When blocked or in need of a decision"
            };
            let blocked = format!("\n- {when}, {ask} and end your turn.\n");
            assert_eq!(brief.matches(&blocked).count(), usize::from(board_only), "{role:?}/{channel:?}:\n{brief}");
            // No blanket ban on the harness's own questions or messages to the user.
            assert!(!brief.contains("Never use your harness's own question"), "{role:?}/{channel:?}:\n{brief}");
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
    /// designer included; both blocks come last, each in its own tags, with no preamble before them.
    #[test]
    fn global_rules_come_last_in_their_tags_for_every_role() {
        let words = [
            (MemberRole::Chief, "chief"),
            (MemberRole::Lead, "lead"),
            (MemberRole::Counsel, "counsel"),
            (MemberRole::Worker, "worker"),
            (MemberRole::Frontend, "frontend"),
            (MemberRole::Architect, "architect"),
            (MemberRole::Reviewer, "reviewer"),
            (MemberRole::Tester, "tester"),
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
                    "\n## User's global rules\n\n\
                     ### For all roles\n<user_rules>\nUse British spelling.\n</user_rules>\n\n\
                     ### For your role ({word})\n<user_rules>\nKeep it short.\n</user_rules>\n"
                ),
                "{role:?}/{channel:?}"
            );
            // Last: after the sub-agent rule.
            let rules_at = ruled.find("## User's global rules").unwrap();
            assert!(ruled.find("## Sub-agents").unwrap() < rules_at, "{role:?}/{channel:?}:\n{ruled}");
            assert_eq!(ruled.matches("<user_rules>").count(), 2, "{ruled}");
            assert_eq!(ruled.matches("</user_rules>").count(), 2, "{ruled}");
            // The single-interface guarantee holds with the rules in.
            match channel {
                Channel::Cli => assert!(!ruled.contains("cf-board") && !ruled.contains("inbox_read"), "{ruled}"),
                Channel::Mcp => assert!(!ruled.contains("cf4 "), "{ruled}"),
            }
        }
    }

    /// One block or the other alone: only its own heading and tags.
    #[test]
    fn global_rules_for_all_roles_or_one_role_alone_leave_the_other_out() {
        let brief = role_brief("w1", MemberRole::Worker, &[MemberRole::Worker], Channel::Cli);
        let all_only = with_global_rules(brief.clone(), MemberRole::Worker, "  Use British spelling.\n", "");
        assert_eq!(
            all_only.strip_prefix(brief.as_str()).unwrap(),
            format!(
                "\n## User's global rules\n\n\
                 ### For all roles\n<user_rules>\nUse British spelling.\n</user_rules>\n"
            )
        );
        let role_only = with_global_rules(brief.clone(), MemberRole::Designer, "", "PNG only.");
        assert_eq!(
            role_only.strip_prefix(brief.as_str()).unwrap(),
            format!(
                "\n## User's global rules\n\n\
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

    /// The built-in prompts Settings shows: the single shared rule in `all`, then every role once,
    /// in canonical order, each with text and not one placeholder left unfilled.
    #[test]
    fn built_in_prompts_cover_every_role_with_no_placeholder_left() {
        let built = built_in_role_prompts();
        assert_eq!(built.all, role_file("shared-all").trim_end(), "{}", built.all);
        assert!(!built.all.contains(['{', '}']), "shared holds a placeholder:\n{}", built.all);
        assert_eq!(built.roles.iter().map(|rules| rules.role).collect::<Vec<_>>(), MemberRole::ALL.to_vec());
        assert_eq!(built.clone().canonical(), built, "already in canonical form");
        for rules in &built.roles {
            let (block, text) = (rules.role.word(), rules.text.as_str());
            assert!(!text.trim().is_empty(), "{block} is empty");
            assert!(!text.contains(['{', '}']), "{block} holds a placeholder:\n{text}");
        }
        // Built the same each time: nothing in it depends on a project, member or channel.
        assert_eq!(built_in_role_prompts(), built);
    }

    #[test]
    fn rereading_the_role_brief_is_said_in_the_readers_channel() {
        assert_eq!(reread_role_brief(Channel::Cli), "Re-read your role brief with: cf4 role.");
        assert_eq!(reread_role_brief(Channel::Mcp), "Re-read your role brief by calling `role_read`.");
        // The command each names is the one `role_read` is in that channel.
        let role_read = commands(MemberRole::Worker, false).into_iter().find(|cmd| cmd.op == "role_read").unwrap();
        assert!(reread_role_brief(Channel::Cli).contains(role_read.cli));
        assert!(reread_role_brief(Channel::Mcp).contains(&format!("`{}`", role_read.op)));
        // So is where to read it before a turn. Neither says anything of rules that are gone: only
        // the brief's own first line does, in no channel's words.
        assert!(read_role_brief_first(Channel::Cli).ends_with(&format!("with: {}.", role_read.cli)));
        assert!(read_role_brief_first(Channel::Mcp).ends_with(&format!("by calling `{}`.", role_read.op)));
        assert!(!read_role_brief_first(Channel::Mcp).contains("cf4"));
        for channel in [Channel::Cli, Channel::Mcp] {
            assert!(!read_role_brief_first(channel).contains("no longer"));
        }
        assert!(BRIEF_REPLACES_EARLIER.contains("replaces") && BRIEF_REPLACES_EARLIER.contains("no longer applies"));
        assert!(!BRIEF_REPLACES_EARLIER.contains("cf4") && !BRIEF_REPLACES_EARLIER.contains("role_read"));
    }

    #[test]
    fn coordinator_attention_body_only_offers_a_backup_switch_when_the_lead_has_one() {
        let model = crate::board::Cause::ProviderRefusal {
            kind: crate::board::RefusalCause::ModelUnavailable,
            detail: "model unavailable",
            said: None,
            backup_why: None,
        };
        let with_backup = coordinator_attention_body(MemberRole::Lead, "lead1", &model, true, Reader::Chief);
        assert!(with_backup.contains("Switch @lead1 to its backup now"), "{with_backup}");
        let without_backup = coordinator_attention_body(MemberRole::Lead, "lead1", &model, false, Reader::Chief);
        assert!(!without_backup.contains("Switch @lead1 to its backup now"), "{without_backup}");
        assert!(
            without_backup.contains("Ask the user to inspect @lead1's terminal or switch its harness or model."),
            "{without_backup}"
        );
        // Non-Lead coordinators (Person reader) are unchanged regardless of `has_backup`.
        for has_backup in [true, false] {
            let chief = coordinator_attention_body(MemberRole::Chief, "chief", &model, has_backup, Reader::Person);
            assert!(chief.contains("cf4 screen chief"), "{chief}");
            assert!(!chief.contains("Switch @chief to its backup"), "{chief}");
        }
    }

    /// A failed turn is said as one: diagnostic readers keep what the harness said; non-diagnostic
    /// readers (Chief reading about a Lead) omit the harness quote (`m-4431`). A block still says
    /// it cannot continue. A later turn is told as no more than that.
    #[test]
    fn a_failed_turn_keeps_the_harness_error_and_says_how_to_have_it_continue() {
        let said = "API Error: 404 {\"type\":\"error\",\"error\":{\"type\":\"not_found_error\"}}";
        let err_cause = crate::board::Cause::HarnessError { said: Some(said), rested_note: None };
        let quota_cause = crate::board::Cause::ProviderRefusal {
            kind: crate::board::RefusalCause::Usage,
            detail: "quota reached",
            said: Some("429"),
            backup_why: None,
        };
        for role in [MemberRole::Chief, MemberRole::Counsel, MemberRole::Lead] {
            let reader = if role == MemberRole::Lead { Reader::Chief } else { Reader::Person };
            for has_backup in [true, false] {
                let failed = coordinator_turn_failed_body(role, "c1", &err_cause, has_backup, reader);
                if reader.reads_diagnostics() {
                    assert!(failed.contains(&format!("What its harness said:\n> {said}\n")), "{failed}");
                    assert!(failed.contains(" hit a harness error, and its work may be stalled.\n"), "{failed}");
                } else {
                    assert!(!failed.contains(said), "Chief must not see harness quote: {failed}");
                    assert!(failed.contains(" hit a harness error, and its work may be stalled. "), "{failed}");
                }
                assert!(failed.contains(" continue or retry") && failed.contains("If the error persists, "));
                assert!(!failed.contains("cannot continue") && !failed.contains("may go through"), "{failed}");
                let blocked = coordinator_attention_body(role, "c1", &quota_cause, has_backup, reader);
                if reader.reads_diagnostics() {
                    assert!(blocked.contains("cannot continue (quota reached)."), "{blocked}");
                } else {
                    assert!(blocked.contains("@c1 cannot continue now."), "{blocked}");
                    assert!(!blocked.contains("quota") && !blocked.contains("429"), "{blocked}");
                }
                assert!(!blocked.contains("If the error persists"), "{blocked}");
            }
        }
        let empty = crate::board::Cause::HarnessError { said: None, rested_note: None };
        let lead = coordinator_turn_failed_body(MemberRole::Lead, "lead1", &empty, true, Reader::Chief);
        assert_eq!(
            lead,
            "Coordinator needs attention: Lead lead1 hit a harness error, and its work may be stalled. Write to \
             @lead1 on the board to have it continue or retry, or ask the user to inspect its terminal. If the \
             error persists, switch @lead1 to its backup, or ask the user to switch its harness or model."
        );
        let chief = coordinator_turn_failed_body(MemberRole::Chief, "chief", &empty, false, Reader::Person);
        assert_eq!(
            chief,
            "Coordinator needs attention: The Chief (chief) hit a harness error, and its work may be stalled. \
             Open its terminal (cf4 screen chief) and tell it to continue or retry. If the error persists, switch \
             its harness/model with: cf4 team switch chief --harness <harness> --model <model>."
        );
        assert_eq!(
            coordinator_later_turn_line(MemberRole::Chief, "chief"),
            "Update: The Chief (chief) later completed a turn."
        );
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
        // Deferred auto-answer because input is held in the terminal.
        let deferred =
            auto_answer_deferred_body(MemberRole::Worker, "w1", "Add the folder ../x to this session?", Some("T-4"));
        assert_eq!(
            deferred,
            "Worker w1 on T-4 is waiting on a prompt the board did not answer because input is held in its \
             terminal: Add the folder ../x to this session? Open its terminal (cf4 screen w1 T-4) and answer it there."
        );
        // Child/sub-agent OSC blocked wait with attribution & sanitization.
        let child = member_child_blocked_body(
            MemberRole::Worker,
            "w1",
            "agent-1\n\x07",
            Some(cf_proto::BlockedKind::Permission),
            Some("Approve Bash: rm -rf ."),
            Some("T-1"),
        );
        assert_eq!(
            child,
            "Worker w1 on T-1 has a sub-agent (agent-1) waiting for permission approval in its terminal: Approve \
             Bash: rm -rf . Open its terminal (cf4 screen w1 T-1) and answer it there."
        );
        let child_long_id = member_child_blocked_body(
            MemberRole::Chief,
            "boss",
            &"x".repeat(80),
            Some(cf_proto::BlockedKind::Question),
            None,
            None,
        );
        assert!(child_long_id.contains(&format!("a sub-agent ({}…)", "x".repeat(63))), "{child_long_id}");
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

    // The approved built-in prompts (`.specs/built-in-prompts`, Alpha.30: m-3057, m-3058).

    /// The board question in either channel, as Settings shows it.
    const NEUTRAL_ASK: &str = "use the board's `ask` command (`ask` tool or `cf4 ask`)";
    /// The sub-agent rule in either channel, as Settings shows it.
    const NEUTRAL_GUARD: &str = "- If a team member's own sub-agent started you (your prompt did not come from the \
        user or the board), you have no board identity: never run `cf4` commands or call the board's tools; answer \
        your parent directly.";

    fn guard(channel: Channel) -> &'static str {
        match channel {
            Channel::Cli => {
                "- If a team member's own sub-agent started you (your prompt did not come from the user or the board), \
                 you have no board identity: never run `cf4` commands; answer your parent directly."
            }
            Channel::Mcp => {
                "- If a team member's own sub-agent started you (your prompt did not come from the user or the board), \
                 you have no board identity: never call the board tools listed above (`cf-board` / `mcp__cf_board__*` \
                 / `mcp__cf-board__*`); answer your parent directly."
            }
        }
    }

    /// The section of `brief` that `heading` opens, up to the next `## ` heading, trimmed.
    fn section(brief: &str, heading: &str) -> Option<String> {
        let start = brief.find(&format!("{heading}\n"))?;
        let rest = &brief[start..];
        let end = rest[heading.len()..].find("\n## ").map_or(rest.len(), |at| heading.len() + at);
        Some(rest[..end].trim_end().to_owned())
    }

    /// The role file `roles/<name>.md` as it is kept, its line ends LF.
    fn role_file(name: &str) -> String {
        let path = format!("{}/roles/{name}.md", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(path).unwrap().replace("\r\n", "\n")
    }

    /// The `## ` headings of `brief`, in order.
    fn headings(brief: &str) -> Vec<&str> {
        brief.lines().filter(|line| line.starts_with("## ")).collect()
    }

    /// The single shared built-in rule given to all 10 roles (from `roles/shared-all.md`).
    const SHARED_ALL_RULE: &str = "Distinguish verified facts from assumptions and inferences. Check claims about \
        causes, behavior, progress and results against available evidence. State what remains uncertain and correct \
        mistakes explicitly.";

    #[test]
    fn approved_built_in_shared_holds_single_rule_and_not_in_role_previews() {
        let built = built_in_role_prompts();
        let expected_shared = role_file("shared-all").trim_end().to_owned();
        assert_eq!(built.all, expected_shared, "Shared → All roles holds the single shared built-in rule");
        assert_eq!(built.all.matches(SHARED_ALL_RULE).count(), 1, "{}", built.all);
        assert_eq!(built.roles.iter().map(|rules| rules.role).collect::<Vec<_>>(), MemberRole::ALL.to_vec());
        for rules in &built.roles {
            let (role, text) = (rules.role, rules.text.as_str());
            assert!(text.starts_with("You are **@<name>**, "), "{role:?}:\n{text}");
            assert!(!text.contains('{') && !text.contains('}'), "{role:?} holds a placeholder:\n{text}");
            assert!(
                !text.contains(SHARED_ALL_RULE) && !text.contains("## Facts & evidence"),
                "{role:?} Settings preview must not duplicate Built-in Shared:\n{text}"
            );
            for gone in [
                "## Shared folder",
                "User's global rules",
                "precedence",
                "OPERATING RULE",
                "Others work in",
                "Verify relevant evidence before drawing conclusions. Clearly distinguish facts, assumptions and opinions.",
                "Verify information and distinguish facts from assumptions.",
            ] {
                assert!(!text.contains(gone), "{role:?} holds {gone:?}:\n{text}");
            }
        }
        // Every effective brief across all 10 roles and both channels includes the shared rule
        // exactly once, including when user Global Rules are empty.
        for (role, channel, brief) in every_brief() {
            assert_eq!(
                brief.matches(SHARED_ALL_RULE).count(),
                1,
                "{role:?}/{channel:?} must include shared rule once:\n{brief}"
            );
            assert_eq!(
                brief.matches(&expected_shared).count(),
                1,
                "{role:?}/{channel:?} must include shared section once:\n{brief}"
            );
            let with_empty_rules = with_global_rules(brief.clone(), role, "", "");
            assert_eq!(with_empty_rules.matches(SHARED_ALL_RULE).count(), 1, "{role:?}/{channel:?}");
            let with_user_rules = with_global_rules(brief, role, "User shared.", "User own.");
            assert_eq!(with_user_rules.matches(SHARED_ALL_RULE).count(), 1, "{role:?}/{channel:?}");
        }
        // Both Architect and legacy Advisor resolve to the single unified Architect / Advisor brief.
        for role in [MemberRole::Architect, MemberRole::Advisor] {
            let brief = role_brief("ad1", role, &[], Channel::Cli);
            for kept in [
                "You are **@ad1**, an Architect / Advisor on this project.",
                "Research the request independently using relevant code, documentation and external sources.",
                "Compare options, challenge assumptions when warranted, and recommend a design with supporting evidence, trade-offs and risks.",
                "Keep research, analysis, and advice read-only by default.",
                "When assigned architectural or system design work, you may write design documents, schemas, contracts, and module skeletons where useful.",
                "Explicit task restrictions always win, and Worker or Frontend handle implementation.",
            ] {
                assert!(brief.contains(kept), "{role:?} missing {kept:?}:\n{brief}");
            }
        }
    }

    /// A Chief's and a Lead's brief, whole: the role's own file, the shared coordination guidance
    /// once, the staffed roles, its commands, the shared all-roles rule, the sub-agent rule, then
    /// the user's global rules where there are any.
    #[test]
    fn approved_chief_and_lead_are_their_file_then_the_shared_coordination_once() {
        let held = [MemberRole::Chief, MemberRole::Lead, MemberRole::Worker];
        let shared = role_file("shared-coordination");
        let shared_all = role_file("shared-all");
        for role in [MemberRole::Chief, MemberRole::Lead] {
            for channel in [Channel::Cli, Channel::Mcp] {
                let brief = role_brief("c1", role, &held, channel);
                let own = role_file(role.word()).replace("{name}", "c1").replace("{ask}", expected_ask(channel));
                assert_eq!(
                    brief,
                    format!(
                        "{own}\n{shared}\n{}\n\n## Commands\n{}\n\n{shared_all}\n## Sub-agents\n{}\n",
                        section(&brief, "## Available roles").unwrap(),
                        render_commands(role, channel, true),
                        guard(channel)
                    ),
                    "{role:?}/{channel:?}"
                );
                let whole = with_global_rules(brief, role, "Use British spelling.", "");
                assert_eq!(
                    headings(&whole),
                    [
                        "## How you work",
                        "## Problem solving & decision making",
                        "## Coordination & execution",
                        "## Quality & verification",
                        "## Available roles",
                        "## Commands",
                        "## Facts & evidence",
                        "## Sub-agents",
                        "## User's global rules",
                    ],
                    "{whole}"
                );
            }
        }
        // The Chief's and the Lead's alone.
        for (role, _, brief) in every_brief() {
            let given = usize::from(role.coordinates());
            assert_eq!(brief.matches(shared.trim_end()).count(), given, "{role:?}:\n{brief}");
            assert_eq!(brief.matches("## Coordination & execution").count(), given, "{role:?}:\n{brief}");
        }
    }

    /// The Chief and a Lead own what they deliver and decide themselves when to work directly: no
    /// prompt, live or in Settings, tells either to delegate, or names a switch that says which.
    #[test]
    fn approved_chief_and_lead_decide_when_to_work_directly() {
        let held = [MemberRole::Chief, MemberRole::Lead, MemberRole::Worker];
        for channel in [Channel::Cli, Channel::Mcp] {
            let chief = role_brief("chief", MemberRole::Chief, &held, channel);
            assert!(
                chief.starts_with(
                    "You are **@chief**, the Chief of this project.\nYou are responsible for delivering the user's \
                     objectives end to end, coordinating the team and making decisions.\n\n## How you work\n\n"
                ),
                "{chief}"
            );
            let lead = role_brief("lead1", MemberRole::Lead, &held, channel);
            assert!(
                lead.starts_with(
                    "You are **@lead1**, a Lead on this project.\nYou are responsible for delivering assigned \
                     features end to end. You report to the Chief.\n\n## How you work\n\n"
                ),
                "{lead}"
            );
            for brief in [&chief, &lead] {
                assert!(brief.contains("\n- Decide when to work directly, delegate or combine both."), "{brief}");
            }
        }
        let live = every_brief().into_iter().map(|(role, _, brief)| (role, brief));
        let previews = built_in_role_prompts().roles.into_iter().map(|rules| (rules.role, rules.text));
        for (role, prompt) in live.chain(previews) {
            let lower = prompt.to_lowercase();
            for gone in [
                "own hands",
                "delegate project implementation",
                "delegate implementation",
                "delegate larger features",
                "delegate and verify the fixes",
                "you may investigate, review and verify work directly",
                "operating rule",
                "must not",
                "worktree",
                "branch",
                "at most 5",
                "fifo",
                "~3 rounds",
                "sub-agents unless",
            ] {
                assert!(!lower.contains(gone), "{role:?} holds {gone:?}:\n{prompt}");
            }
        }
    }

    /// A coordinator's read may bring one member's notes and result on one task together; every
    /// other role reads one message a turn.
    #[test]
    fn approved_inbox_help_tells_coordinators_of_grouped_reads() {
        for role in MemberRole::ALL {
            let what = if role.coordinates() {
                "Read your inbox when notified (one read per turn; same-task notes and result may arrive together)."
            } else {
                "Read your next unread message (one per turn)."
            };
            for (channel, how) in [(Channel::Cli, "cf4 inbox"), (Channel::Mcp, "inbox_read")] {
                let commands = render_commands(role, channel, true);
                assert_eq!(commands.lines().next(), Some(format!("- `{how}` — {what}").as_str()), "{role:?}");
            }
        }
    }

    /// Bundled Specmint is retired (`[NS-05]`): no brief and no Settings preview names it, its
    /// skill, or a `## Project specifications` section. Specs are the board's Native Specs.
    #[test]
    fn no_brief_or_preview_names_specmint() {
        let previews = built_in_role_prompts().roles.into_iter().map(|rules| (rules.role, rules.text));
        let briefs = every_brief().into_iter().map(|(role, _, brief)| (role, brief));
        for (role, text) in briefs.chain(previews) {
            for gone in ["Specmint", "specmint", "SKILL.md", "## Project specifications"] {
                assert!(!text.contains(gone), "{role:?} names {gone:?}:\n{text}");
            }
        }
    }

    /// The Chief clarifies substantial work and keeps a specification or plan that adds value as a
    /// Native Spec; a Lead follows its feature's. Both files say so in plain words: how is each
    /// channel's own, under `## Commands`.
    #[test]
    fn approved_chief_and_lead_keep_native_specs_in_plain_words() {
        const CHIEF_CLARIFY: &str = "\n- Clarify ambiguous requirements and constraints with the user and research \
            code and options before locking a design.\n";
        const CHIEF_SPECS: &str = "\n- Keep valuable specs as Native Specs (objective, verifiable criteria, \
            milestones, decisions, Mermaid where helpful); link tasks and CF4 Memory, keep them current, and accept \
            criteria only after verification.\n";
        const LEAD_SPECS: &str = "\n- When a feature belongs to a Native Spec, follow it and link its tasks and \
            relevant CF4 Memory. When scope or key decisions change, update the spec or tell the Chief.\n";
        for name in ["chief", "lead"] {
            let file = role_file(name);
            for how in ["cf4", "spec_", "`"] {
                assert!(!file.contains(how), "roles/{name}.md names a command ({how:?}):\n{file}");
            }
        }
        let live = every_brief().into_iter().map(|(role, channel, brief)| (role, Some(channel), brief));
        let previews = built_in_role_prompts().roles.into_iter().map(|rules| (rules.role, None, rules.text));
        for (role, channel, text) in live.chain(previews) {
            let chief = role == MemberRole::Chief;
            for (line, told) in [(CHIEF_CLARIFY, chief), (CHIEF_SPECS, chief), (LEAD_SPECS, role == MemberRole::Lead)] {
                assert_eq!(text.contains(line), told, "{role:?}/{channel:?}:\n{text}");
            }
            if role.coordinates() {
                match channel {
                    Some(Channel::Cli) => assert!(text.contains("- `cf4 spec create "), "{role:?}:\n{text}"),
                    Some(Channel::Mcp) => {
                        assert!(text.contains("- `spec_create` — ") && !text.contains("cf4 "), "{role:?}:\n{text}");
                    }
                    None => {}
                }
            }
        }
    }

    /// What a Chief and a Lead are told while nobody they can give work to is staffed.
    const CHIEF_ALONE: &str = "No delegatable team roles are staffed yet — handle work directly.";
    const LEAD_ALONE: &str = "No task-taking roles are staffed yet — deliver your assigned features directly.";
    const LEADS: &str = "- Lead — Feature ownership and end-to-end delivery (reports to the Chief).";

    #[test]
    fn approved_available_roles_name_only_the_staffed_roles_with_their_descriptions() {
        let approved = [
            "- Worker — General implementation, bug fixes, integration, scripts and documentation.",
            "- Frontend — UI/UX implementation, visual design, styling and interactions.",
            "- Architect / Advisor — Research, option analysis, architecture, system design, technical specifications, \
             and design recommendations (research, analysis, and advice stay read-only by default; may write design \
             documents, schemas, contracts, and module skeletons on design work unless restricted; Worker or Frontend \
             handle implementation).",
            "- Reviewer — Independent review of code, design, correctness, quality and compliance with requirements.",
            "- Tester — Test design, implementation, execution, regression testing and bug reproduction.",
            "- Image Designer — Image generation from detailed instructions, reference images or creative briefs.",
        ];
        let (worker, architect, tester) = (approved[0], approved[2], approved[4]);
        let full = approved.join("\n");
        let some = [worker, architect, tester].join("\n");
        use MemberRole::{Advisor, Architect, Chief, Counsel, Lead, Tester, Worker};
        // Who is staffed, then what the Chief is told, then what a Lead is.
        let teams: [(&[MemberRole], String, String); 7] = [
            (&MemberRole::ALL, format!("{LEADS}\n{full}"), full),
            (&[Chief, Lead, Worker, Advisor, Tester], format!("{LEADS}\n{some}"), some.clone()),
            (&[Chief, Worker, Advisor, Tester], some.clone(), some.clone()),
            (&[Chief, Worker, Architect, Advisor, Tester], some.clone(), some),
            (&[Chief, Lead], LEADS.to_owned(), LEAD_ALONE.to_owned()),
            (&[Chief, Counsel], CHIEF_ALONE.to_owned(), LEAD_ALONE.to_owned()),
            (&[Chief], CHIEF_ALONE.to_owned(), LEAD_ALONE.to_owned()),
        ];
        for (held, chief, lead) in &teams {
            for (role, told) in [(Chief, chief), (Lead, lead)] {
                for channel in [Channel::Cli, Channel::Mcp] {
                    let brief = role_brief("c1", role, held, channel);
                    assert_eq!(
                        section(&brief, "## Available roles"),
                        Some(format!("## Available roles\n{told}")),
                        "{role:?}/{channel:?} of {held:?}:\n{brief}"
                    );
                }
            }
        }
    }

    #[test]
    fn approved_task_taking_roles_open_with_their_prompt_then_the_shared_workflow() {
        let held = [MemberRole::Chief, MemberRole::Worker];
        for role in MemberRole::TAKING {
            for channel in [Channel::Cli, Channel::Mcp] {
                let brief = role_brief("m1", role, &held, channel);
                let blocked = format!(
                    "\n- When blocked or in need of a decision, {} and end your turn.\n",
                    expected_ask(channel)
                );
                assert_eq!(brief.matches(&blocked).count(), 1, "{role:?}/{channel:?}:\n{brief}");
                assert!(
                    brief.contains(
                        "\n\n## Workflow\n- Read your inbox when notified, one message per turn. Act on it and end \
                         your turn.\n"
                    ),
                    "{role:?}/{channel:?}:\n{brief}"
                );
                assert!(
                    brief.contains(&format!("\n## Commands\n{}\n", render_commands(role, channel, false))),
                    "{brief}"
                );
                assert!(!brief.contains("Never use your harness's own question"), "{role:?}/{channel:?}:\n{brief}");
                assert!(!brief.contains("on a ConsensFlow board. Each task runs"), "{brief}");
            }
        }
        let worker = role_brief("w1", MemberRole::Worker, &[], Channel::Cli);
        assert!(
            worker.starts_with(
                "You are **@w1**, a Worker on this project.\n\
                 - Complete the assigned task according to its requirements.\n\
                 - Favor simple, maintainable solutions.\n\
                 - Verify your work and report what changed, how you verified it and any remaining issues.\n\n\
                 ## Workflow\n"
            ),
            "{worker}"
        );
    }

    /// The Image Designer's approved prompt, its line breaks as approved. It names each harness's own
    /// image generation and what to do without it: a shorter prompt that named neither had
    /// Antigravity draw with code instead (m-3709).
    const DESIGNER_PROMPT: &str = "the Image Designer on this project.\n\n\
        Generate images according to the brief and provided references.\n\
        Use your creative judgment for unspecified details.\n\n\
        Use Codex's built-in image generation tool on Codex and the built-in\n\
        `image-generator` subagent on Antigravity.\n\n\
        If native generation is unavailable or fails, stop, report the reason and\n\
        ask your delegator how to proceed. Do not silently substitute code, SVG,\n\
        canvas or browser rendering, and never report success on failure.\n\n\
        Save images to the requested paths or under `images/`\n\
        by default. If the generator saves elsewhere, copy the result to the\n\
        requested path. Converting the native result to a requested format\n\
        (including WebP) is permitted. Report the saved file paths.\n\n## Workflow\n";

    /// In either channel and in the Settings preview.
    #[test]
    fn approved_image_designer_prompt_requires_the_harness_own_image_generation() {
        let preview = built_in_role_prompts().roles.into_iter().find(|rules| rules.role == MemberRole::Designer);
        let mut prompts = vec![(BUILT_IN_NAME, preview.unwrap().text)];
        for channel in [Channel::Cli, Channel::Mcp] {
            prompts.push(("img", role_brief("img", MemberRole::Designer, &[], channel)));
        }
        for (name, prompt) in prompts {
            assert!(prompt.starts_with(&format!("You are **@{name}**, {DESIGNER_PROMPT}")), "{prompt}");
            for gone in ["drawing order", "appends file type"] {
                assert!(!prompt.contains(gone), "{gone:?}:\n{prompt}");
            }
        }
    }

    /// The Chief's and Lead's task-brief bullet.
    const BRIEF_BULLET: &str = "\n- Keep task briefs concise and self-contained. State the objective, essential \
        context, constraints and success criteria. Leave room for better solutions.\n";
    /// The Lead's feature report bullet.
    const LEAD_REPORT_BULLET: &str = "\n- When a feature is complete, report the outcome, significant findings, \
        verification and remaining risks to the Chief.\n";
    /// Every task-taking role's finish bullet (updated per m-4330).
    const FINISH_BULLET: &str = "\n- Keep the board result short and self-contained. Lead with the outcome, \
        blockers and any decision needed. Include key evidence, what you verified and remaining risks. Put lengthy \
        analysis, logs or tables in a scratch file accessible to the recipient and include its path. Keep everything \
        needed for a decision in the message.\n";

    /// The Chief and Lead brief concisely, the Lead reports its feature outcome first and every
    /// task-taking role finishes outcome first: in either channel and in the Settings preview.
    #[test]
    fn approved_briefs_are_concise_and_reports_lead_with_the_outcome() {
        let held = [MemberRole::Chief, MemberRole::Lead, MemberRole::Worker];
        let previews = built_in_role_prompts().roles;
        for role in MemberRole::ALL {
            let mut prompts = vec![previews.iter().find(|rules| rules.role == role).unwrap().text.clone()];
            for channel in [Channel::Cli, Channel::Mcp] {
                prompts.push(role_brief("m1", role, &held, channel));
            }
            let coordinates = matches!(role, MemberRole::Chief | MemberRole::Lead);
            for prompt in prompts {
                assert_eq!(prompt.matches(BRIEF_BULLET).count(), usize::from(coordinates), "{role:?}:\n{prompt}");
                let lead_reports = usize::from(role == MemberRole::Lead);
                assert_eq!(prompt.matches(LEAD_REPORT_BULLET).count(), lead_reports, "{role:?}:\n{prompt}");
                let finishes = usize::from(role.takes_tasks());
                assert_eq!(prompt.matches(FINISH_BULLET).count(), finishes, "{role:?}:\n{prompt}");
                for gone in [
                    "Make each task brief self-contained",
                    "report what changed, what you verified and any remaining issues to the Chief",
                    "Begin your finish result",
                    "followed by details and evidence",
                    "long logs, tables or listings",
                ] {
                    assert!(!prompt.contains(gone), "{role:?} holds {gone:?}:\n{prompt}");
                }
                let says_inbox = matches!(role, MemberRole::Chief | MemberRole::Counsel);
                if prompt.contains("`say`") || prompt.contains("`cf4 say") {
                    assert_eq!(
                        prompt.matches(SAY_PERSON_INBOX).count(),
                        usize::from(says_inbox),
                        "{role:?}:\n{prompt}"
                    );
                } else {
                    // Settings preview omits generated commands; role prompts themselves must not duplicate SAY_PERSON_INBOX.
                    assert_eq!(prompt.matches(SAY_PERSON_INBOX).count(), 0, "{role:?}:\n{prompt}");
                }
            }
        }
    }

    /// Counsel's last "How you work" bullets, as approved (m-3215): it keeps its own sources up to
    /// date, and never changes the project.
    const COUNSEL_NEVER_MODIFIES: &str =
        "\n- Never modify the project's files, implementation, repository state, tasks or team configuration.\n";

    /// Counsel's approved prompt in the Settings preview and in its real brief in either channel: its
    /// opening, its own sources but never the project, the approval bullet last in Communication and
    /// one sub-agent guard; with the shared rule in `built.all` (and in live briefs once, not in
    /// Counsel's Settings preview).
    #[test]
    fn approved_counsel_prompt_ends_communication_with_the_approval_bullet() {
        let built = built_in_role_prompts();
        assert_eq!(built.all, role_file("shared-all").trim_end(), "Shared → All roles holds the single shared rule");
        let preview = built.roles.iter().find(|rules| rules.role == MemberRole::Counsel).unwrap().text.clone();
        let mut prompts = vec![(BUILT_IN_NAME, None, preview)];
        for channel in [Channel::Cli, Channel::Mcp] {
            let held = [MemberRole::Chief, MemberRole::Counsel];
            prompts.push(("c1", Some(channel), role_brief("c1", MemberRole::Counsel, &held, channel)));
        }
        for (name, channel, prompt) in prompts {
            assert!(
                prompt.starts_with(&format!(
                    "You are **@{name}**, the user's private and independent advisor on this project.\n\n\
                     ## How you work\n\n- Help the user understand, evaluate and improve the project and the team's work.\n"
                )),
                "{prompt}"
            );
            assert!(
                prompt.contains(&format!(
                    "\n- Proactively identify overlooked problems, risks and opportunities for improvement.\n\
                     - Be candid, concise and constructive.\n\
                     - You may independently maintain and synchronize your knowledge sources, reference repositories \
                     and indexes as needed.{COUNSEL_NEVER_MODIFIES}\n## Communication\n"
                )),
                "{prompt}"
            );
            assert_eq!(
                prompt.matches(SHARED_ALL_RULE).count(),
                usize::from(channel.is_some()),
                "shared rule only in live Counsel brief, not per-role Settings preview:\n{prompt}"
            );
            for gone in ["read-only advisor", "Remain read-only", "Do not modify project files"] {
                assert!(!prompt.contains(gone), "{gone:?}:\n{prompt}");
            }
            assert_eq!(
                section(&prompt, "## Communication").as_deref(),
                Some(
                    "## Communication\n\n- Communicate directly with the user.\n\
                     - The Chief may send you messages directly. Evaluate them independently and bring relevant \
                     information to the user's attention.\n\
                     - All messages to the Chief, including replies, require user approval. Never report a draft as \
                     delivered before approval."
                ),
                "{prompt}"
            );
            let guard = channel.map_or(NEUTRAL_GUARD, guard);
            assert_eq!(prompt.matches(guard).count(), 1, "{prompt}");
            assert!(prompt.contains(&format!("\n\n## Sub-agents\n{guard}")), "{prompt}");
            if let Some(channel) = channel {
                assert!(
                    prompt.contains(&format!(
                        "\n## Commands\n\n{}\n",
                        render_commands(MemberRole::Counsel, channel, false)
                    )),
                    "{prompt}"
                );
                assert!(
                    !prompt.contains("`ask`") && !prompt.contains("cf4 ask"),
                    "counsel is not given ask:\n{prompt}"
                );
            }
        }
    }

    #[test]
    fn approved_briefs_keep_the_sub_agent_guard_and_no_shared_folder_rule() {
        for (role, channel, brief) in every_brief() {
            let guard = guard(channel);
            assert_eq!(brief.matches(guard).count(), 1, "{role:?}/{channel:?}:\n{brief}");
            assert!(brief.contains(&format!("\n\n## Sub-agents\n{guard}\n")), "{role:?}/{channel:?}:\n{brief}");
            let commands = brief.find("## Commands").unwrap();
            assert!(commands < brief.find("## Sub-agents").unwrap(), "the guard follows the commands:\n{brief}");
            for gone in
                ["## Shared folder", "Others work in this folder", "worktree", "switch branches", "When committing"]
            {
                assert!(!brief.contains(gone), "{role:?}/{channel:?} holds {gone:?}:\n{brief}");
            }
            assert!(!brief.to_lowercase().contains("git"), "{role:?}/{channel:?} names git:\n{brief}");
        }
        // Settings shows it last in each role's own part, not in Shared.
        for rules in built_in_role_prompts().roles {
            let (role, text) = (rules.role, rules.text.as_str());
            let guarded = format!("\n\n## Sub-agents\n{NEUTRAL_GUARD}");
            assert_eq!(text.matches(&guarded).count(), 1, "{role:?}:\n{text}");
            assert!(text.ends_with(&guarded), "{role:?}:\n{text}");
        }
    }

    /// Each role's Settings preview is its assembled brief with what differs per project, member or
    /// channel in brackets: the same sections in the same order; every other line of it is in the
    /// role's real brief, in order, in either channel; and every line of its role files without a
    /// placeholder is in it.
    #[test]
    fn approved_previews_follow_the_assembled_briefs_line_for_line() {
        for rules in built_in_role_prompts().roles {
            let (role, text) = (rules.role, rules.text.as_str());
            let shared = if role.coordinates() {
                Some("shared-coordination")
            } else {
                role.takes_tasks().then_some("shared-taking")
            };
            for source in [role.word()].into_iter().chain(shared).map(role_file) {
                for line in source.lines().filter(|line| !line.trim().is_empty() && !line.contains('{')) {
                    assert!(text.lines().any(|own| own == line), "{role:?} preview lacks {line:?}:\n{text}");
                }
            }
            assert_eq!(text.contains(NEUTRAL_ASK), role.asks_on_board_only(), "{role:?}:\n{text}");
            for channel in [Channel::Cli, Channel::Mcp] {
                let text = text.replace(NEUTRAL_ASK, expected_ask(channel)).replace(NEUTRAL_GUARD, guard(channel));
                let brief = role_brief(BUILT_IN_NAME, role, &MemberRole::ALL, channel);
                let mut expected_headings = headings(&text);
                let sub_agents_at = expected_headings.iter().position(|h| *h == "## Sub-agents").unwrap();
                expected_headings.insert(sub_agents_at, "## Facts & evidence");
                assert_eq!(headings(&brief), expected_headings, "{role:?}/{channel:?}");
                let mut lines = brief.lines();
                for line in text.lines().filter(|line| !line.is_empty() && !line.starts_with('[')) {
                    assert!(
                        lines.any(|said| said == line),
                        "{role:?}/{channel:?}: {line:?} is not in the brief, in order:\n{brief}"
                    );
                }
            }
        }
    }

    /// What a Settings preview says in brackets, where a real brief has what its project, member or
    /// channel makes of it: the staffed roles (and what is said with none), the commands.
    #[test]
    fn approved_previews_say_in_brackets_what_differs_in_a_real_brief() {
        for rules in built_in_role_prompts().roles {
            let (role, text) = (rules.role, rules.text.as_str());
            let bracketed: Vec<&str> = text.lines().filter(|line| line.starts_with('[')).collect();
            let commands =
                "[This role's board commands: MCP tools or `cf4` commands, whichever its harness is given.]".to_owned();
            let expected = if role.coordinates() {
                let alone = if role == MemberRole::Chief { CHIEF_ALONE } else { LEAD_ALONE };
                vec![format!("[Only the roles staffed in this project; with none: \"{alone}\"]"), commands]
            } else {
                vec![commands]
            };
            assert_eq!(bracketed, expected, "{role:?}:\n{text}");
            assert_eq!(text.lines().any(|line| line == LEADS), role == MemberRole::Chief, "{role:?}:\n{text}");
        }
    }

    #[test]
    fn approved_global_rules_are_the_users_text_with_no_added_prose() {
        let all = "Use British spelling.\n\n- Keep  two  spaces.";
        for (role, channel, brief) in every_brief() {
            let ruled = with_global_rules(brief.clone(), role, all, "Keep it short.");
            assert_eq!(
                ruled.strip_prefix(brief.as_str()).map(str::to_owned),
                Some(format!(
                    "\n## User's global rules\n\n### For all roles\n<user_rules>\n{all}\n</user_rules>\n\n\
                     ### For your role ({})\n<user_rules>\nKeep it short.\n</user_rules>\n",
                    role.word()
                )),
                "{role:?}/{channel:?}"
            );
            let alone = with_global_rules(brief.clone(), role, "", "Only mine.");
            assert_eq!(
                alone.strip_prefix(brief.as_str()).map(str::to_owned),
                Some(format!(
                    "\n## User's global rules\n\n### For your role ({})\n<user_rules>\nOnly mine.\n</user_rules>\n",
                    role.word()
                )),
                "{role:?}/{channel:?}"
            );
        }
    }

    #[test]
    fn reads_diagnostics_classifies_every_role_exhaustively() {
        assert!(crate::board::reads_diagnostics(None), "Party::Person reads diagnostics");
        let mut diagnostic_roles = Vec::new();
        let mut non_diagnostic_roles = Vec::new();
        for role in MemberRole::ALL {
            if crate::board::reads_diagnostics(Some(role)) {
                diagnostic_roles.push(role);
            } else {
                non_diagnostic_roles.push(role);
            }
        }
        assert_eq!(diagnostic_roles, vec![MemberRole::Counsel]);
        assert_eq!(non_diagnostic_roles.len(), MemberRole::ALL.len() - 1);
    }

    #[test]
    fn coordinator_notice_bodies_strip_diagnostics_and_match_retry_semantics() {
        use crate::board::{Cause, RefusalCause};
        use cf_ledger::{BackupHold, HeldWhy};

        const MARKER: &str = "ZIRCON_MARKER_991";
        let leak_terms = [
            MARKER,
            "resets at",
            "19:00",
            "quota",
            "credit",
            "provider",
            "rate limit",
            "15 minutes",
            "24 hours",
            "model is unavailable",
            "repeated harness errors",
            "cf4 ",
            "task_assign",
            "task assign",
        ];
        let assert_no_leaks = |label: &str, body: &str| {
            for term in leak_terms {
                assert!(
                    !body.to_ascii_lowercase().contains(&term.to_ascii_lowercase()),
                    "{label}: leaked {term:?} in:\n{body}"
                );
            }
        };

        let usage = Cause::ProviderRefusal {
            kind: RefusalCause::Usage,
            detail: "quota reached, resets at 19:00 UTC",
            said: Some("ZIRCON_MARKER_991 usage limit exceeded"),
            backup_why: None,
        };
        let credit = Cause::ProviderRefusal {
            kind: RefusalCause::Credit,
            detail: "credit balance empty",
            said: Some("ZIRCON_MARKER_991 402 credit"),
            backup_why: None,
        };
        let rate = Cause::ProviderRefusal {
            kind: RefusalCause::Rate,
            detail: "rate limited, resets at 19:00 UTC",
            said: Some("ZIRCON_MARKER_991 429 rate limit"),
            backup_why: None,
        };
        let model = Cause::ProviderRefusal {
            kind: RefusalCause::ModelUnavailable,
            detail: "model unavailable or moved",
            said: Some("ZIRCON_MARKER_991 404 model_not_found"),
            backup_why: None,
        };
        let harness_err = Cause::HarnessError {
            said: Some("ZIRCON_MARKER_991 harness boom"),
            rested_note: Some("rested for 15 minutes after repeated harness errors"),
        };

        let non_diag_readers = [
            ("chief", Reader::Chief),
            ("lead_named", Reader::Lead { chief: Some("chief") }),
            ("lead_unnamed", Reader::Lead { chief: None }),
        ];

        // Row 1: Task held after refusal (non-interrupted) — retry promise present, zero leaks.
        for why in [
            HeldWhy::NoBackup,
            HeldWhy::BackupLeft,
            HeldWhy::BackupStopped,
            HeldWhy::BackupBusy(9),
            HeldWhy::BackupHeld(BackupHold::Model),
            HeldWhy::BackupHeld(BackupHold::Errors),
            HeldWhy::BackupHeld(BackupHold::Other),
            HeldWhy::AlreadyMoved,
            HeldWhy::AlreadySwapped,
        ] {
            for cause in [&usage, &credit] {
                for (tag, reader) in non_diag_readers {
                    let body = task_held_body("T-7", "w1", why, None, cause, reader);
                    assert_no_leaks(&format!("held/{tag}/{why:?}"), &body);
                    assert!(body.contains("@w1 may recover at any time"), "{body}");
                    assert!(body.contains("tries it again once; the reply says whether it was taken"), "{body}");
                    assert!(
                        body.contains(
                            "Keep assigning work by role and tier as usual. Work given to @w1 by name waits while T-7 is held."
                        ),
                        "{body}"
                    );
                    assert!(!body.contains("waits behind"), "{body}");
                }
                let person = task_held_body("T-7", "w1", why, None, cause, Reader::Person);
                assert!(person.contains(MARKER), "Person keeps quoted diagnostic: {person}");
                assert!(person.contains("New tasks for this slot wait while T-7 is held."), "{person}");
            }
        }

        // Row 2: Task held because move was interrupted — NO retry promise.
        for (tag, reader) in non_diag_readers {
            let body = task_held_body("T-7", "w1", HeldWhy::MoveNotCommitted, Some("w1-b"), &usage, reader);
            assert_no_leaks(&format!("interrupted/{tag}"), &body);
            assert!(body.contains("its move to @w1-b was interrupted. A note does not retry it."), "{body}");
            assert!(body.contains("Work given to @w1 by name waits while T-7 is held."), "{body}");
            assert!(!body.contains("waits behind"), "{body}");
            assert!(!body.contains("tries it again"), "{body}");
            match reader {
                Reader::Lead { chief: Some(name) } => {
                    assert!(body.contains(&format!("report it to @{name}")), "{body}")
                }
                Reader::Lead { chief: None } => assert!(body.contains("report it to the Chief"), "{body}"),
                Reader::Chief => assert!(body.contains("tell the user"), "{body}"),
                Reader::Person => unreachable!(),
            }
        }

        // Row 3: Failover blocked (stop unconfirmed) — NO retry promise.
        for (tag, reader) in non_diag_readers {
            let body = failover_blocked_body("T-7", "w1", "w1-b", &usage, reader);
            assert_no_leaks(&format!("blocked/{tag}"), &body);
            assert!(body.contains("A note does not retry it."), "{body}");
            assert!(body.contains("Work given to @w1 by name waits while T-7 is held."), "{body}");
            assert!(!body.contains("waits behind"), "{body}");
            assert!(!body.contains("tries it again"), "{body}");
        }
        let person_blocked = failover_blocked_body("T-7", "w1", "w1-b", &usage, Reader::Person);
        assert!(person_blocked.contains(MARKER) && person_blocked.contains("resets at 19:00 UTC"), "{person_blocked}");

        // Row 4: Moved to backup — no cause for non-diagnostic readers.
        for manual in [false, true] {
            for (tag, reader) in non_diag_readers {
                let body = moved_to_backup_body("T-7", "w1", "w1-b", &usage, manual, reader);
                assert_no_leaks(&format!("moved/{tag}/{manual}"), &body);
                assert_eq!(body, "T-7 is moved to @w1-b, @w1's backup. It finishes there.");
            }
            let person_moved = moved_to_backup_body("T-7", "w1", "w1-b", &usage, manual, Reader::Person);
            assert!(person_moved.contains("quota reached"), "{person_moved}");
        }

        // Row 5: Rate limit on worker — retry promise present, zero leaks.
        for (tag, reader) in non_diag_readers {
            let with = TroubleWith {
                task: "T-7",
                worker: "w1",
                role: MemberRole::Worker,
                unread: Unread::Given,
                reader,
                reported_before: false,
            };
            let body = trouble_body_with_hold(&with, &Trouble::Refused(rate), None);
            assert_no_leaks(&format!("rate/{tag}"), &body);
            assert!(
                body.contains("T-7 did not run on @w1 just now.")
                    && body.contains("A new note from you to @w1 about T-7 tries it again once."),
                "{body}"
            );
        }
        let person_rate = trouble_body_with_hold(
            &TroubleWith {
                task: "T-7",
                worker: "w1",
                role: MemberRole::Worker,
                unread: Unread::Given,
                reader: Reader::Person,
                reported_before: false,
            },
            &Trouble::Refused(rate),
            None,
        );
        assert!(person_rate.contains(MARKER) && person_rate.contains("resets at 19:00 UTC"), "{person_rate}");

        // Row 6: Model unavailable (not moved) — NO retry promise, zero leaks.
        for (tag, reader) in non_diag_readers {
            let with = TroubleWith {
                task: "T-7",
                worker: "w1",
                role: MemberRole::Worker,
                unread: Unread::Given,
                reader,
                reported_before: false,
            };
            let body = trouble_body_with_hold(&with, &Trouble::Refused(model), None);
            assert_no_leaks(&format!("model/{tag}"), &body);
            assert!(body.contains("T-7 cannot run on @w1 now."), "{body}");
            assert!(!body.contains("tries it again"), "{body}");
        }

        // Row 7: Worker harness error — NO retry promise, zero leaks.
        for (tag, reader) in non_diag_readers {
            let with = TroubleWith {
                task: "T-7",
                worker: "w1",
                role: MemberRole::Worker,
                unread: Unread::Given,
                reader,
                reported_before: false,
            };
            let body = trouble_body_with_hold(&with, &Trouble::HarnessError(harness_err), None);
            assert_no_leaks(&format!("harness_err/{tag}"), &body);
            assert!(body.contains("harness reported an error while holding T-7"), "{body}");
            assert!(!body.contains("tries it again"), "{body}");
        }
        let person_err = trouble_body_with_hold(
            &TroubleWith {
                task: "T-7",
                worker: "w1",
                role: MemberRole::Worker,
                unread: Unread::Given,
                reader: Reader::Person,
                reported_before: false,
            },
            &Trouble::HarnessError(harness_err),
            None,
        );
        assert!(person_err.contains(MARKER) && person_err.contains("15 minutes"), "{person_err}");

        // Row 8: Lead refusal (usage/credit/rate) — retry promise present, zero leaks.
        for has_backup in [true, false] {
            for cause in [&usage, &credit, &rate] {
                for (tag, reader) in non_diag_readers {
                    let body = coordinator_attention_body(MemberRole::Lead, "lead1", cause, has_backup, reader);
                    assert_no_leaks(&format!("lead_refusal/{tag}/{has_backup}"), &body);
                    assert!(body.contains("a new message to @lead1 tries it again once."), "{body}");
                    assert_eq!(body.contains("switch @lead1 to its backup now"), has_backup, "{body}");
                }
            }
        }

        // Row 9: Lead non-refusal Blocked (HarnessError / SignIn / ModelUnavailable) — NO retry promise.
        for cause in [&harness_err, &Cause::SignIn, &model] {
            for (tag, reader) in non_diag_readers {
                let body = coordinator_attention_body(MemberRole::Lead, "lead1", cause, false, reader);
                assert_no_leaks(&format!("lead_blocked/{tag}"), &body);
                assert!(body.contains("cannot continue"), "{body}");
                assert!(!body.contains("tries it again"), "{body}");
            }
        }

        // Row 10: Lead TurnFailed — NO raw quote, zero leaks.
        for has_backup in [true, false] {
            for (tag, reader) in non_diag_readers {
                let body = coordinator_turn_failed_body(MemberRole::Lead, "lead1", &harness_err, has_backup, reader);
                assert_no_leaks(&format!("lead_turn_failed/{tag}/{has_backup}"), &body);
                assert!(body.contains("hit a harness error"), "{body}");
            }
        }
        let person_tf = coordinator_turn_failed_body(MemberRole::Lead, "lead1", &harness_err, false, Reader::Person);
        assert!(person_tf.contains(MARKER), "{person_tf}");

        // Row 11: Handover failed cause.
        assert_eq!(handover_failed_cause(&usage, false), "automatically moved to its backup");
        assert!(handover_failed_cause(&usage, true).contains("quota reached"));
    }

    #[test]
    fn held_task_actions_respect_channel_and_retry_eligibility() {
        use cf_proto::board::{BackupHold, Coverage, HeldWhy};

        let retryable_cases = [
            Coverage::Held { why: HeldWhy::NoBackup },
            Coverage::Held { why: HeldWhy::BackupLeft },
            Coverage::Held { why: HeldWhy::BackupStopped },
            Coverage::Held { why: HeldWhy::BackupBusy { task: "T-9".to_owned() } },
            Coverage::Held { why: HeldWhy::BackupHeld { hold: BackupHold::Model } },
            Coverage::Held { why: HeldWhy::BackupHeld { hold: BackupHold::Errors } },
            Coverage::Held { why: HeldWhy::BackupHeld { hold: BackupHold::Other } },
            Coverage::Held { why: HeldWhy::AlreadyMoved },
            Coverage::Held { why: HeldWhy::AlreadySwapped },
        ];
        for cov in &retryable_cases {
            let cli = held_task_actions(Channel::Cli, "T-7", "w1", cov).expect("retryable CLI actions");
            assert!(cli.contains("cf4 say w1 --task T-7 \"<text>\""), "{cli}");
            assert!(cli.contains("cf4 task assign T-7 <name>"), "{cli}");
            assert!(cli.contains("cf4 task cancel T-7"), "{cli}");
            assert!(!cli.contains("say T-7"), "must never teach say T-n for retry: {cli}");
            assert!(!cli.contains("task_assign") && !cli.contains("task_cancel") && !cli.contains("task_id:"), "{cli}");

            let mcp = held_task_actions(Channel::Mcp, "T-7", "w1", cov).expect("retryable MCP actions");
            assert!(mcp.contains("`say` with `to: \"w1\"`, `task_id: \"T-7\"`"), "{mcp}");
            assert!(mcp.contains("`task_assign`"), "{mcp}");
            assert!(mcp.contains("`task_cancel`"), "{mcp}");
            assert!(!mcp.contains("cf4"), "MCP actions must never contain cf4 syntax: {mcp}");
        }

        // MoveNotCommitted: Reassign & Cancel ONLY, NO retry call.
        {
            let cov = Coverage::Held { why: HeldWhy::MoveNotCommitted { to: "w1-b".to_owned() } };
            let cli = held_task_actions(Channel::Cli, "T-7", "w1", &cov).expect("interrupted CLI actions");
            assert!(!cli.contains("say "), "must not offer retry call: {cli}");
            assert!(cli.contains("cf4 task assign T-7 <name>") && cli.contains("cf4 task cancel T-7"), "{cli}");
            assert!(!cli.contains("task_assign") && !cli.contains("task_cancel"), "{cli}");

            let mcp = held_task_actions(Channel::Mcp, "T-7", "w1", &cov).expect("interrupted MCP actions");
            assert!(!mcp.contains("`say`"), "must not offer retry call: {mcp}");
            assert!(mcp.contains("`task_assign`") && mcp.contains("`task_cancel`"), "{mcp}");
            assert!(!mcp.contains("cf4"), "{mcp}");
        }

        // Blocked: "Only the user can stop w1." — NO call at all (`T-1393 §4.3`).
        {
            let cov = Coverage::Blocked { to: "w1-b".to_owned() };
            for channel in [Channel::Cli, Channel::Mcp] {
                let text = held_task_actions(channel, "T-7", "w1", &cov).expect("blocked text");
                assert_eq!(text, "Only the user can stop w1.");
            }
        }

        // Moving / Moved / Swapped: no coordinator action suffix.
        for cov in [
            Coverage::Moving { to: "w1-b".to_owned() },
            Coverage::Moved { to: "w1-b".to_owned(), by: None },
            Coverage::Swapped { runs_on: "other".to_owned() },
        ] {
            assert_eq!(held_task_actions(Channel::Cli, "T-7", "w1", &cov), None);
            assert_eq!(held_task_actions(Channel::Mcp, "T-7", "w1", &cov), None);
        }

        // BackupHeld clause never exposes Model vs Errors distinction.
        for hold in [BackupHold::Model, BackupHold::Errors, BackupHold::Other] {
            assert_eq!(held_backup_clause(&HeldWhy::BackupHeld { hold }), "its backup cannot take it now");
        }
    }

    /// `m-5019`: Architect / Advisor brief (`roles/architect.md`, rendered CLI/MCP briefs,
    /// Settings preview, and coordinator `Available roles` summary) keeps research, analysis, and
    /// advice read-only by default, authorizes design-artifact writing (design documents, schemas,
    /// contracts, module skeletons) on architectural/system design work, states that explicit task
    /// restrictions always win, and leaves implementation to Worker or Frontend.
    #[test]
    fn architect_advisor_brief_covers_read_only_default_design_artifacts_restrictions_and_implementation_boundary() {
        let source = role_file("architect");
        let preview = built_in_role_prompts()
            .roles
            .into_iter()
            .find(|r| r.role == MemberRole::Architect)
            .expect("architect preview")
            .text;
        let mut surfaces = vec![("architect.md", source), ("settings_preview", preview)];
        for role in [MemberRole::Architect, MemberRole::Advisor] {
            for channel in [Channel::Cli, Channel::Mcp] {
                surfaces.push(("rendered", role_brief("ar1", role, &[], channel)));
            }
        }
        for (label, text) in surfaces {
            assert!(
                text.contains("Keep research, analysis, and advice read-only by default."),
                "{label} missing read-only default:\n{text}"
            );
            assert!(
                text.contains("architectural or system design work")
                    && text.contains("design documents")
                    && text.contains("schemas")
                    && text.contains("contracts")
                    && text.contains("module skeletons"),
                "{label} missing design-artifact authoring guidance:\n{text}"
            );
            assert!(
                text.contains("Explicit task restrictions always win"),
                "{label} missing explicit task restrictions rule:\n{text}"
            );
            assert!(
                text.contains("Worker or Frontend handle implementation"),
                "{label} missing implementation boundary:\n{text}"
            );
        }
        // Coordinator `Available roles` summary stays in sync.
        let coord = role_brief("chief", MemberRole::Chief, &[MemberRole::Chief, MemberRole::Architect], Channel::Cli);
        let available = section(&coord, "## Available roles").expect("Available roles section");
        assert!(
            available.contains("read-only by default")
                && available.contains("design documents, schemas, contracts, and module skeletons")
                && available.contains("unless restricted")
                && available.contains("Worker or Frontend handle implementation"),
            "coordinator Available roles out of sync:\n{available}"
        );
    }

    /// `m-5029` & Wave 2C Part A: concise CF4 Memory when-to-use cues and `browser_enabled`
    /// command scoping render accurately across roles and both CLI and MCP channels.
    #[test]
    fn memory_when_to_use_cues_and_browser_command_scoping_across_roles_and_channels() {
        const SEARCH_CUE: &str = "Search this project's CF4 Memory for prior decisions, conventions, failure causes, \
            or earlier findings when relevant to your current work";
        const SAVE_CUE: &str = "Save a project-scoped CF4 Memory entry for reusable decisions, verified findings, \
            constraints, or failed attempts worth remembering across tasks";
        const BROWSER_CLI: &str = "cf4 browser \
            <open|inspect|click|fill|fill-fields|press|wait|select-tab|close-tab|close-session|request-login|diagnose> ...";
        const BROWSER_WHAT: &str = "Control the host's CF4-managed browser (isolated by default, or authenticated \
            when opened by the user) and run allowlisted diagnostics; when a site needs the user's sign-in, request \
            login (opens the CF4 browser for the user and returns at once; after the board note arrives, verify \
            access with open and inspect before reporting success).";

        let held = &[MemberRole::Chief, MemberRole::Lead, MemberRole::Worker, MemberRole::Architect];
        let roles = [
            MemberRole::Chief,
            MemberRole::Lead,
            MemberRole::Worker,
            MemberRole::Architect,
            MemberRole::Reviewer,
            MemberRole::Counsel,
            MemberRole::Frontend,
            MemberRole::Tester,
            MemberRole::Designer,
            MemberRole::Advisor,
        ];
        for role in roles {
            let is_counsel = role.is_counsel();
            for has_leads in [false, true] {
                assert_eq!(commands(role, has_leads), commands_for(role, has_leads, false));
                let cmds_off = commands_for(role, has_leads, false);
                let cmds_on = commands_for(role, has_leads, true);
                assert!(!cmds_off.iter().any(|c| c.op == "browser"), "{role:?} off must omit browser");
                if is_counsel {
                    assert_eq!(cmds_on, cmds_off, "Counsel must never receive browser command");
                } else {
                    assert_eq!(cmds_on.len(), cmds_off.len() + 1, "{role:?} on must append exactly one browser entry");
                    let last = cmds_on.last().unwrap();
                    assert_eq!(last.op, "browser");
                    assert_eq!(last.cli, BROWSER_CLI);
                    assert_eq!(last.what, BROWSER_WHAT);
                }
            }

            for channel in [Channel::Cli, Channel::Mcp] {
                assert_eq!(
                    render_commands(role, channel, true),
                    render_commands_for(role, channel, true, false),
                    "{role:?}/{channel:?}"
                );
                assert_eq!(
                    role_brief("m1", role, held, channel),
                    role_brief_for("m1", role, held, channel, false),
                    "{role:?}/{channel:?}"
                );

                for browser_enabled in [false, true] {
                    let brief = role_brief_for("m1", role, held, channel, browser_enabled);
                    // Memory cues: search once for every role; save once for non-Counsel, zero for Counsel.
                    assert_eq!(
                        brief.matches(SEARCH_CUE).count(),
                        1,
                        "{role:?}/{channel:?}/browser={browser_enabled} search cue count:\n{brief}"
                    );
                    assert_eq!(
                        brief.matches(SAVE_CUE).count(),
                        usize::from(!is_counsel),
                        "{role:?}/{channel:?}/browser={browser_enabled} save cue count:\n{brief}"
                    );
                    assert!(
                        brief.contains("lexical search with strict filters")
                            && brief.contains("superseded, withdrawn, and cancelled")
                            && brief.contains("never raw board history")
                            && brief.contains("denied on blind or unclassified tasks"),
                        "{role:?}/{channel:?} lost memory_search facts:\n{brief}"
                    );
                    if !is_counsel {
                        assert!(
                            brief.contains("plain-text summary <= 1024 bytes; keep secrets and diagnostics out"),
                            "{role:?}/{channel:?} lost memory_save facts:\n{brief}"
                        );
                        let withdraw_marker = match channel {
                            Channel::Cli => "cf4 memory withdraw <M-n>",
                            Channel::Mcp => "- `memory_withdraw` — ",
                        };
                        assert!(
                            brief.contains(withdraw_marker),
                            "{role:?}/{channel:?} missing memory_withdraw:\n{brief}"
                        );
                    } else {
                        assert!(
                            !brief.contains("memory withdraw") && !brief.contains("memory_withdraw"),
                            "Counsel must never receive memory_withdraw:\n{brief}"
                        );
                    }
                    if channel == Channel::Cli && (role.holds_work() || role == MemberRole::Chief) {
                        assert!(
                            brief.contains("[--supersedes M-n]"),
                            "{role:?} CLI brief missing [--supersedes M-n]:\n{brief}"
                        );
                    }
                    // Guardrails: never mandate searching before acting or skipping verification.
                    let lower = brief.to_lowercase();
                    for forbidden in ["always search", "must search", "skip verification", "instead of verifying"] {
                        assert!(!lower.contains(forbidden), "{role:?}/{channel:?} contained {forbidden:?}:\n{brief}");
                    }

                    // Browser command scoping & single-interface guarantee.
                    let expect_browser = browser_enabled && !is_counsel;
                    let browser_line = match channel {
                        Channel::Cli => format!("- `{BROWSER_CLI}` — {BROWSER_WHAT}"),
                        Channel::Mcp => format!("- `browser` — {BROWSER_WHAT}"),
                    };
                    assert_eq!(
                        brief.matches(&browser_line).count(),
                        usize::from(expect_browser),
                        "{role:?}/{channel:?}/browser={browser_enabled}:\n{brief}"
                    );
                    assert_eq!(
                        brief.contains(BROWSER_WHAT),
                        expect_browser,
                        "{role:?}/{channel:?}/browser={browser_enabled}:\n{brief}"
                    );
                    match channel {
                        Channel::Cli => {
                            assert!(
                                !brief.contains("cf-board") && !brief.contains("inbox_read"),
                                "{role:?} CLI brief leaked MCP:\n{brief}"
                            );
                            assert_eq!(brief.contains("cf4 browser"), expect_browser, "{role:?}:\n{brief}");
                        }
                        Channel::Mcp => {
                            assert!(!brief.contains("cf4 "), "{role:?} MCP brief leaked CLI:\n{brief}");
                            assert_eq!(brief.contains("- `browser` — "), expect_browser, "{role:?}:\n{brief}");
                        }
                    }
                }
            }
        }

        // Settings built-in prompts never include the dynamic browser command.
        let built = built_in_role_prompts();
        assert!(!built.all.contains(BROWSER_WHAT));
        for entry in &built.roles {
            assert!(!entry.text.contains("cf4 browser") && !entry.text.contains(BROWSER_WHAT), "{:?}", entry.role);
        }
    }
}
