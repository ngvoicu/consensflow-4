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
mod consensus;
mod handover;
mod routines;

pub use bodies::*;
pub use brief::*;
pub use commands::*;
pub use consensus::*;
pub use handover::*;
pub use routines::*;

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

/// First read for a new or imported session whose harness could not supply its role.
pub fn role_boot(supports_mcp: bool) -> &'static str {
    if supports_mcp {
        "Call inbox_read once to load your role and team. Act on any messages. Only if the inbox is empty, briefly confirm you are ready and wait."
    } else {
        "Run cf4 inbox once to load your role and team. Act on any messages. Only if the inbox is empty, briefly confirm you are ready and wait."
    }
}

/// Whether `line` (already trimmed) is one of the board's inbox pointer lines.
pub fn is_pointer(line: &str) -> bool {
    line == POINTER || line == POINTER_MCP || line == role_boot(false) || line == role_boot(true)
}

/// Delivery transport wired to an agent (`ARCH-18`, single-interface role briefs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Cli,
    Mcp,
}

/// Where a taking member's notes go ([`crate::Board::say`]), shared with the `say` tool description.
pub const NOTES_GO: &str = "Your notes go to whoever assigned the task, regardless of the recipient name.";

/// Maximum characters kept from an agent's terminal output when forwarding it in a board note.
pub const SAID_MOST: usize = 1000;

/// Strips terminal control/escape sequences from `text`, caps length at [`SAID_MOST`], and
/// returns `None` if nothing remains.
pub(crate) fn said_clean(text: &str) -> Option<String> {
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

    #[test]
    fn standard_cli_briefs_stay_compact() {
        // Keep CLI briefs within their byte budgets.
        for (name, role, limit) in [("chief", MemberRole::Chief, 5_792), ("w1", MemberRole::Worker, 2_959)] {
            let brief = role_brief(name, role, Channel::Cli);
            assert!(brief.len() <= limit, "{name} brief is {} bytes", brief.len());
            println!("{name} brief is {} bytes", brief.len());
        }
    }

    #[test]
    fn blind_briefs_describe_only_allowed_operations_and_options() {
        for channel in [Channel::Cli, Channel::Mcp] {
            for role in MemberRole::TAKING {
                let brief = task_role_brief("m1", role, channel, true, true, true);
                for cmd in commands_for_capabilities(role, true, true) {
                    let name = match (channel, cmd.op) {
                        (Channel::Mcp, _) => cmd.op,
                        (Channel::Cli, "task_finish") => "cf4 task finish",
                        (Channel::Cli, "memory_save") => "cf4 memory save",
                        (Channel::Cli, "spec_get") => "cf4 spec get <slug>`",
                        (Channel::Cli, "browser") => "cf4 browser <open|inspect|",
                        (Channel::Cli, _) => cmd.cli,
                    };
                    let allowed = !matches!(cmd.op, "memory_search" | "memory_withdraw" | "spec_list");
                    assert_eq!(brief.contains(&format!("- `{name}")), allowed, "{brief}");
                }
                for denied in [
                    "memory_search",
                    "memory_withdraw",
                    "spec_list",
                    "cf4 memory search",
                    "cf4 memory withdraw",
                    "cf4 spec list",
                    "supersedes",
                    "--section",
                    "--full",
                ] {
                    assert!(!brief.contains(denied), "unexpected {denied}: {brief}");
                }
                assert!(brief.contains("Read linked spec's neutral objective and criteria."), "{brief}");
                // A blind task's browser and desktop are the same as any other task's.
                let informed = task_role_brief("m1", role, channel, true, true, false);
                for tool in ["browser", "desktop"] {
                    let line = |of: &str| {
                        of.lines()
                            .find(|line| {
                                line.contains(&format!("`{tool}`")) || line.starts_with(&format!("- `cf4 {tool} "))
                            })
                            .map(str::to_owned)
                    };
                    assert!(line(&brief).is_some(), "{brief}");
                    assert_eq!(line(&brief), line(&informed), "{role:?}/{channel:?}");
                }
            }
        }
    }

    /// Full rendered-prompt matrix covering every role × channel
    /// (`ARCH-20`, `ARCH-22`, `CCB-19`, single-interface A3).
    #[test]
    fn prompt_matrix_renders_cleanly_for_every_role_and_configuration() {
        let all_roles = [MemberRole::Chief, MemberRole::Counsel].into_iter().chain(MemberRole::TAKING.iter().copied());
        for role in all_roles {
            for channel in [Channel::Cli, Channel::Mcp] {
                let handle = match role {
                    MemberRole::Chief => "chief",
                    other => other.word(),
                };
                let rendered = role_brief(handle, role, channel);
                assert!(!rendered.is_empty(), "{role:?}/{channel:?}");
                assert!(rendered.contains(&format!("@{handle}")), "{role:?} missing @{handle}:\n{rendered}");
                for bad in
                    ["{", "}", "in one line", "one task at a time", "cf4 say you", "cf4 role brief", "or the person"]
                {
                    assert!(!rendered.contains(bad), "{role:?}/{channel:?} contained {bad:?}:\n{rendered}");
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
                        for cli_flag in ["--find", "--recheck", "--section", "--full", "--memory", "--after"] {
                            assert!(
                                !rendered.contains(cli_flag),
                                "{role:?} MCP brief leaked CLI flag {cli_flag:?}:\n{rendered}"
                            );
                        }
                        assert!(
                            rendered.contains("`inbox_read`"),
                            "{role:?} MCP brief missing inbox_read:\n{rendered}"
                        );
                    }
                }
                // Role-specific forbidden phrases (`CCB-19`).
                if role.takes_tasks() {
                    assert!(!rendered.contains("the person"), "{role:?} must not mention 'the person':\n{rendered}");
                }
                if role == MemberRole::Counsel {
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
                    "{role:?} holds a folder or Git rule:\n{rendered}"
                );
                if role.coordinates() {
                    assert!(!rendered.contains("yourself or with"), "{role:?} said 'yourself or with':\n{rendered}");
                    let rule_pos = rendered.find("\n\n## How you work").expect("missing How you work");
                    assert!(rule_pos < rendered.find("## Commands").unwrap(), "{rendered}");
                }
            }
        }
    }

    #[test]
    fn channel_aware_guidance_and_pointers_match_cli_vs_mcp() {
        assert_eq!(pointer(false), POINTER);
        assert_eq!(pointer(true), POINTER_MCP);
        assert!(is_pointer(POINTER) && is_pointer(POINTER_MCP) && !is_pointer("hello"));
        assert!(is_pointer(role_boot(false)) && role_boot(false).starts_with("Run cf4 inbox once"));
        assert!(is_pointer(role_boot(true)) && role_boot(true).starts_with("Call inbox_read once"));
        for line in [role_boot(false), role_boot(true)] {
            assert!(line.contains("Act on any messages. Only if the inbox is empty, briefly confirm"));
        }

        let cli_task = guidance_for(Channel::Cli, MessageKind::Task, Some("T-1"), "m-1").unwrap();
        assert!(cli_task.contains("cf4 task finish") && cli_task.contains("cf4 ask"), "{cli_task}");
        let mcp_task = guidance_for(Channel::Mcp, MessageKind::Task, Some("T-1"), "m-1").unwrap();
        assert!(
            mcp_task.contains("`task_finish`") && mcp_task.contains("`ask`") && !mcp_task.contains("cf4 "),
            "{mcp_task}"
        );

        let mcp_result = guidance_for(Channel::Mcp, MessageKind::Result, Some("T-2"), "m-2").unwrap();
        assert!(mcp_result.contains("`task_accept`") && mcp_result.contains("`task_rework`"), "{mcp_result}");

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
            cut: None,
            last_words: None,
            recent_terminal: None,
            active_specs: None,
            open: &[],
            has_history: true,
            outgoing_transcript_missing: false,
        });
        assert!(counsel_ho.contains("You are Counsel @c1 now."), "{counsel_ho}");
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
    fn member_commands_match_the_role_visibility_matrix() {
        let common = [
            "inbox_read",
            "role_read",
            "task_show",
            "say",
            "memory_search",
            "spec_list",
            "spec_get",
            "browser",
            "desktop",
        ];
        let standing = ["board_show", "history"];
        let counsel =
            ["messages_log", "message_revise", "consensus_show", "consensus_reply", "routine_list", "routine_draft"];
        let chief = [
            "task_new",
            "task_edit",
            "task_accept",
            "task_rework",
            "task_cancel",
            "answer",
            "spec_create",
            "spec_update",
            "spec_status",
            "spec_accept",
            "spec_link",
        ];
        let contributors = ["ask", "memory_save", "memory_withdraw"];
        let mut all = std::collections::BTreeSet::new();
        for role in MemberRole::ALL {
            let mut expected = common.to_vec();
            match role {
                MemberRole::Chief => {
                    expected.extend(standing);
                    expected.extend(chief);
                    expected.extend(contributors);
                }
                MemberRole::Counsel => {
                    expected.extend(standing);
                    expected.extend(counsel);
                }
                _ => {
                    expected.push("task_finish");
                    expected.extend(contributors);
                }
            }
            let mut ops: Vec<_> = commands_for_capabilities(role, true, true).iter().map(|c| c.op).collect();
            ops.sort_unstable();
            expected.sort_unstable();
            assert_eq!(ops, expected, "{role:?}");
            all.extend(ops);
        }
        assert_eq!(all.len(), 32);
    }

    #[test]
    fn coordinators_route_by_their_commands_and_handovers_mention_an_open_terminal_message() {
        for channel in [Channel::Cli, Channel::Mcp] {
            let role = MemberRole::Chief;
            let brief = role_brief("c1", role, channel);
            assert!(brief.contains(&render_commands(role, channel)), "{brief}");
            for gone in ["at most 5", "FIFO", "~3 rounds", "Nearest non-critical", "## Team & routing"] {
                assert!(!brief.contains(gone), "{role:?}/{channel:?} holds {gone:?}:\n{brief}");
            }
            assert!(brief.contains("Reuse sessions via"));
        }
        // A coordinator routes by role and tier, and continues by --after: only the person names a
        // member (`TEAM-4`), and no backup command is left.
        let cli = role_brief("chief", MemberRole::Chief, Channel::Cli);
        assert!(cli.contains("[--tier <t>] [--role <r>] [--needs <T-12,T-19>] [--after <T-n>]"), "{cli}");
        let mcp = role_brief("chief", MemberRole::Chief, Channel::Mcp);
        assert!(cli.contains("Link tasks before dispatch"));
        assert!(cli.contains("Reuse sessions via `--after`"));
        assert!(mcp.contains("Reuse sessions via `after`"));
        assert!(cli.contains("Batch accept verified criteria or undo."));
        assert!(mcp.contains("Accept a verified criterion or undo."));
        assert!(cli.contains("[--spec <slug[,slug...]>]"));
        assert!(mcp.contains("`specs` for links and `needs` only for start dependencies"));
        assert!(!mcp.contains("--spec"));
        assert!(mcp.contains("- `task_new` — "), "{mcp}");
        for brief in [&cli, &mcp] {
            for gone in [
                "--to ",
                "--for ",
                "task assign",
                "task_assign",
                "task check",
                "task_check",
                "<name>]",
                "use-backup",
                "use_backup",
                "backup",
            ] {
                assert!(!brief.contains(gone), "holds {gone:?}:\n{brief}");
            }
        }

        let handover_as = |role, has_history| {
            handover_body(&Handover {
                role,
                name: "c1",
                from: "claude",
                to: "codex",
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
        // Something open on the board is listed, and neither line is said.
        let listed = handover_body(&Handover {
            role: MemberRole::Chief,
            name: "chief",
            from: "claude",
            to: "codex",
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
                    || ["board_show", "messages_log", "message_revise"].contains(word)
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
        add("result_body", result_body("T-1", "done"));
        for outcome in cf_proto::TaskOutcome::ALL {
            let body = result_body_with_outcome("T-1", "done", outcome);
            assert_eq!(result_notice("T-1", "done", outcome, &[]), body);
            add("result_body_with_outcome", body);
            add("result_notice", result_notice("T-1", "done", outcome, &[1, 3]));
        }
        add(
            "outcome_still_needed_body partial",
            outcome_still_needed_body("T-1", cf_proto::TaskOutcome::Partial, &["T-2".to_owned()]),
        );
        add(
            "outcome_still_needed_body blocked",
            outcome_still_needed_body("T-1", cf_proto::TaskOutcome::Blocked, &["T-2".to_owned(), "T-3".to_owned()]),
        );
        add("cancelled_body", cancelled_body("T-1", Some("no longer needed")));
        for said in [None, Some("quota")] {
            let refusal_cause = crate::board::Cause::ProviderRefusal {
                kind: crate::board::RefusalCause::Usage,
                detail: "quota reached",
                said,
            };
            let reader = Reader::Chief;
            for not_moved_to in [None, Some("w2")] {
                add("task_held_body", task_held_body("T-1", "w1", not_moved_to, &refusal_cause, reader));
            }
        }
        add("moved_question_answer", moved_question_answer("m-1", "w1", "T-1", "which?", "this"));
        add("rework_body", rework_body("T-1", "change it"));
        add("read_after_all_body", read_after_all_body("w1", MemberRole::Worker, Some("T-1")));
        add("nudge_body", nudge_body("T-1"));
        add("started_again_body", started_again_body("T-1"));
        add("ended_at_start_body", ended_at_start_body("npm test"));
        let lines = ["+ @w2: worker (standard) on pi".to_owned(), "- @r1: reviewer (light) on codex".to_owned()];
        add("team_changed_body", team_changed_body(&lines, Some(&[MemberRole::Worker]), true));
        let team = ["@chief: chief on claude".to_owned(), "@w2: worker (standard) on pi".to_owned()];
        add("team_now_body", team_now_body(&team, Some(&[]), false));
        for role in [MemberRole::Chief, MemberRole::Counsel] {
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
            for has_history in [false, true] {
                for outgoing_transcript_missing in [false, true] {
                    add(
                        "handover_body empty board",
                        handover_body(&Handover {
                            role,
                            name: "c1",
                            from: "pi",
                            to: "claude",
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
        for (role, is_consensus_coordinator) in
            [(MemberRole::Chief, false), (MemberRole::Counsel, false), (MemberRole::Counsel, true)]
        {
            add(
                "fork_handover_body",
                fork_handover_body(&ForkHandover {
                    role,
                    name: "c1",
                    is_consensus_coordinator,
                    source: "Demo / Billing",
                    at: "2026-12-02 10:01 UTC",
                    last_words: Some(BoardWords { request: "Design it", follow_up: Some("OK"), answered: false }),
                    recent_terminal: None,
                    active_specs: Some("- auth (active, 1/3): Auth"),
                    open: &["T-1 \"Title\" is with @w1, working".to_owned()],
                }),
            );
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
            }),
            Trouble::Refused(crate::board::Cause::ProviderRefusal {
                kind: crate::board::RefusalCause::ModelUnavailable,
                detail: "model unavailable or moved",
                said: Some("limit"),
            }),
        ];
        {
            let reader = Reader::Chief;
            for role in MemberRole::TAKING {
                for unread in [Unread::Given, Unread::SentBack, Unread::Later, Unread::Nothing] {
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
        let mut briefs = Vec::new();
        for role in MemberRole::ALL {
            for channel in [Channel::Cli, Channel::Mcp] {
                briefs.push((role, channel, role_brief("m1", role, channel)));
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
    fn only_task_takers_must_ask_on_the_board() {
        for (role, channel, brief) in every_brief() {
            let board_only = MemberRole::TAKING.contains(&role);
            assert_eq!(role.asks_on_board_only(), board_only, "{role:?}");
            let ask = expected_ask(channel);
            let when = "When blocked or in need of a decision";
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
        let brief = role_brief("w1", MemberRole::Worker, Channel::Cli);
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
        let role_read = commands(MemberRole::Worker).into_iter().find(|cmd| cmd.op == "role_read").unwrap();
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
    fn coordinator_attention_body_offers_only_the_users_switch_and_retry() {
        let model = crate::board::Cause::ProviderRefusal {
            kind: crate::board::RefusalCause::ModelUnavailable,
            detail: "model unavailable",
            said: None,
        };
        for kind in [crate::board::RefusalCause::Usage, crate::board::RefusalCause::Credit] {
            let quota = crate::board::Cause::ProviderRefusal { kind, detail: "Fable limit reached", said: None };
            let person = coordinator_attention_body(MemberRole::Chief, "chief", &quota);
            assert!(person.contains("cannot continue (Fable limit reached)."));
            assert!(person.contains("cf4 team retry chief") && person.contains("cf4 team switch chief"), "{person}");
        }
        let chief = coordinator_attention_body(MemberRole::Chief, "chief", &model);
        assert!(chief.contains("cf4 screen chief"), "{chief}");
        assert!(!chief.to_lowercase().contains("backup"));
    }

    #[test]
    fn a_failed_turn_keeps_the_harness_error_and_says_how_to_have_it_continue() {
        let said = "API Error: 404 {\"type\":\"error\",\"error\":{\"type\":\"not_found_error\"}}";
        let err_cause = crate::board::Cause::HarnessError { said: Some(said), rested_note: None };
        let quota_cause = crate::board::Cause::ProviderRefusal {
            kind: crate::board::RefusalCause::Usage,
            detail: "quota reached",
            said: Some("429"),
        };
        for role in [MemberRole::Chief, MemberRole::Counsel] {
            let failed = coordinator_turn_failed_body(role, "c1", &err_cause);
            assert!(failed.contains(&format!("What its harness said:\n> {said}\n")), "{failed}");
            assert!(failed.contains(" hit a harness error, and its work may be stalled.\n"), "{failed}");
            assert!(failed.contains(" continue or retry") && failed.contains("If the error persists, "));
            assert!(!failed.contains("cannot continue") && !failed.contains("may go through"), "{failed}");
            let blocked = coordinator_attention_body(role, "c1", &quota_cause);
            assert!(blocked.contains("cannot continue (quota reached)."), "{blocked}");
            assert!(!blocked.contains("If the error persists"), "{blocked}");
        }
        let empty = crate::board::Cause::HarnessError { said: None, rested_note: None };
        let chief = coordinator_turn_failed_body(MemberRole::Chief, "chief", &empty);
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
            auto_answer_unrecognized_body(MemberRole::Counsel, "c1", "Add a folder", "No options were listed", None);
        assert!(odd.starts_with("Counsel c1 is waiting on a prompt the board did not answer: Add a folder."), "{odd}");
        assert!(odd.contains("Add a folder. No options were listed. Open") && odd.contains("(cf4 screen c1)"), "{odd}");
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
        let other = member_blocked_body(MemberRole::Counsel, "c1", None, Some("Continue? [y/n]"), None);
        assert!(other.starts_with("Counsel c1 is waiting for input in its terminal: Continue? [y/n]."), "{other}");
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
        let cli = guidance_for(Channel::Cli, MessageKind::Nudge, Some("T-1"), "m-1").unwrap();
        assert!(cli.contains("cf4 task finish T-1") && cli.contains("cf4 ask"), "{cli}");
        let mcp = guidance_for(Channel::Mcp, MessageKind::Nudge, Some("T-1"), "m-1").unwrap();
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
            let brief = role_brief("ad1", role, Channel::Cli);
            for kept in [
                "You are **@ad1**, an Architect / Advisor on this project.",
                "Research independently.",
                "Compare options and recommend a design with evidence, trade-offs and risks.",
                "Focus on decisions, invariants and pitfalls.",
            ] {
                assert!(brief.contains(kept), "{role:?} missing {kept:?}:\n{brief}");
            }
        }
    }

    #[test]
    fn chief_delegates_directly_and_reviews_done_results() {
        for channel in [Channel::Cli, Channel::Mcp] {
            let brief = role_brief("chief", MemberRole::Chief, channel);
            for phrase in [
                "Handle simple, low-risk work directly",
                "Give each feature, tests included, to one Worker or Frontend end to end.",
                "name one member to run the full checks once.",
                "Use Architect only for a decision you cannot settle yourself.",
                "Use critical when a mistake would be costly or the work is unusually hard.",
                "Point informed tasks to spec sections and memory IDs without copying the spec",
                "Give blind tasks neutral criteria and spec slugs only.",
                "Linked tasks contribute memory automatically. Save only new lessons, one per entry",
                "Before deleting data that cannot be recreated, tell the user so and wait for their OK.",
                "Withdraw or supersede entries the work made wrong.",
                "Follow non-trivial work with a blind review",
                "Add a Tester only for risks their tests cannot cover.",
                "Never continue a blind task for informed work.",
                "Check each Done result, diff and evidence",
                "Accept or request specific rework",
                "Batch spec updates. Accept only verified criteria.",
            ] {
                assert_eq!(brief.matches(phrase).count(), 1, "{brief}");
            }
        }
    }

    /// Any member's read may bring the notes on one task together (`T-415`).
    #[test]
    fn approved_inbox_help_tells_every_role_of_grouped_reads() {
        for role in MemberRole::ALL {
            let what = "Read once per turn. Notes and result may be grouped by task.";
            for (channel, how) in [(Channel::Cli, "cf4 inbox"), (Channel::Mcp, "inbox_read")] {
                let commands = render_commands(role, channel);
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

    /// The Chief is told of every role it may delegate to, and where to see which are staffed:
    /// never which are, as the team changes under a brief its harness keeps.
    #[test]
    fn approved_available_roles_are_every_role_and_where_to_see_who_is_staffed() {
        let told = |board: &str| {
            format!(
                "## Available roles\n\
                 Delegate only to roles currently staffed on your team (shown in team updates or {board}); if none \
                 are staffed, handle work directly.\n\
                 - Worker — Implementation, fixes, integration and docs.\n\
                 - Frontend — UI design and implementation.\n\
                 - Architect / Advisor — Research and advice are read-only by default. Writes design files only when \
                 asked.\n\
                 - Reviewer — Independent code and spec review.\n\
                 - Tester — Integration, regression and verification.\n\
                 - Image Designer — Native image generation from briefs and references."
            )
        };
        let preview = built_in_role_prompts().roles.into_iter().find(|rules| rules.role == MemberRole::Chief);
        for (prompt, board) in [
            (role_brief("c1", MemberRole::Chief, Channel::Cli), "`cf4 board`"),
            (role_brief("c1", MemberRole::Chief, Channel::Mcp), "`board_show`"),
            (preview.unwrap().text, "`board_show` / `cf4 board`"),
        ] {
            assert_eq!(section(&prompt, "## Available roles"), Some(told(board)), "{prompt}");
        }
    }

    /// The team news names the roles staffed where it is given them, says so where there are none,
    /// and tells of the brief only where it changed.
    #[test]
    fn approved_team_news_names_the_staffed_roles_and_a_changed_brief_apart() {
        let lines = ["+ @w1: worker (standard)".to_owned()];
        let changed = "The team changed since you last saw it:\n+ @w1: worker (standard)";
        let staffed = "Staffed delegatable roles now: architect, worker.";
        let none = "No delegatable roles are staffed right now — handle work directly.";
        let brief = "Your role brief changed: read it again.";
        let two = [MemberRole::Architect, MemberRole::Worker];
        assert_eq!(team_changed_body(&lines, None, false), changed);
        assert_eq!(team_changed_body(&lines, Some(&two), false), format!("{changed}\n{staffed}"));
        assert_eq!(team_changed_body(&lines, Some(&[]), false), format!("{changed}\n{none}"));
        assert_eq!(team_changed_body(&lines, None, true), format!("{changed}\n{brief}"));
        let now = "Your team as it stands:\n@chief: chief";
        let team = ["@chief: chief".to_owned()];
        assert_eq!(team_now_body(&team, Some(&[]), true), format!("{now}\n{none}\n{brief}"));
        assert_eq!(team_now_body(&team, Some(&two), false), format!("{now}\n{staffed}"));
    }

    #[test]
    fn approved_task_taking_roles_open_with_their_prompt_then_the_shared_workflow() {
        for role in MemberRole::TAKING {
            for channel in [Channel::Cli, Channel::Mcp] {
                let brief = role_brief("m1", role, channel);
                let blocked = format!(
                    "\n- When blocked or in need of a decision, {} and end your turn.\n",
                    expected_ask(channel)
                );
                assert_eq!(brief.matches(&blocked).count(), 1, "{role:?}/{channel:?}:\n{brief}");
                assert!(
                    brief.contains(
                        "\n\n## Workflow\n- Read your inbox when notified. Read every note, then act. The latest \
                         wins. End your turn.\n- The board tells you when a new message waits: then stop at \
                         a safe step and end your turn, so that you can read it.\n"
                    ),
                    "{role:?}/{channel:?}:\n{brief}"
                );
                assert!(brief.contains(&format!("\n## Commands\n{}\n", render_commands(role, channel))), "{brief}");
                assert!(!brief.contains("Never use your harness's own question"), "{role:?}/{channel:?}:\n{brief}");
                assert!(!brief.contains("on a ConsensFlow board. Each task runs"), "{brief}");
            }
        }
        for role in [MemberRole::Worker, MemberRole::Frontend] {
            let brief = role_brief("m1", role, Channel::Cli);
            assert!(brief.contains("- Own implementation and tests. Run targeted checks as you work and the full checks once at the end, unless the brief names another verifier."), "{brief}");
        }
        let reviewer = role_brief("r1", MemberRole::Reviewer, Channel::Cli);
        assert!(reviewer.contains("Run slow suites only to reproduce a specific suspected issue."));
        assert!(reviewer.contains(
            "Check every requirement against code and tests, then look for failures and regressions beyond it."
        ));
        let tester = role_brief("t1", MemberRole::Tester, Channel::Cli);
        assert!(tester.contains("Coordinate full verification of the final code."));
        assert!(tester.contains("Start when the interface is testable."));
    }

    /// In either channel and in the Settings preview.
    #[test]
    fn approved_image_designer_prompt_requires_the_harness_own_image_generation() {
        let preview = built_in_role_prompts().roles.into_iter().find(|rules| rules.role == MemberRole::Designer);
        let mut prompts = vec![(BUILT_IN_NAME, preview.unwrap().text)];
        for channel in [Channel::Cli, Channel::Mcp] {
            prompts.push(("img", role_brief("img", MemberRole::Designer, channel)));
        }
        for (name, prompt) in prompts {
            assert!(prompt.starts_with(&format!("You are **@{name}**, the Image Designer")), "{prompt}");
            for required in [
                "Use only native image generation",
                "stop, report why and ask your delegator",
                "Never claim success or substitute code, SVG, canvas or browser rendering on failure",
                "Save or copy results to the requested paths (default `images/`)",
                "including WebP. Report saved paths",
            ] {
                assert!(prompt.contains(required), "missing {required:?}: {prompt}");
            }
            for gone in ["Codex", "Antigravity", "drawing order", "appends file type"] {
                assert!(!prompt.contains(gone), "{gone:?}:\n{prompt}");
            }
        }
    }

    const BRIEF_BULLET: &str = "Keep briefs short. Name the responsibility, paths, constraints and expected output.";
    const FINISH_BULLET: &str = "\n- Lead with outcome, blockers and decisions. Summarize checks and risks. \
        Give a scratch path for long logs, tables or contracts.\n";

    #[test]
    fn approved_briefs_are_concise_and_reports_lead_with_the_outcome() {
        let previews = built_in_role_prompts().roles;
        for role in MemberRole::ALL {
            let mut prompts = vec![previews.iter().find(|rules| rules.role == role).unwrap().text.clone()];
            for channel in [Channel::Cli, Channel::Mcp] {
                prompts.push(role_brief("m1", role, channel));
            }
            let coordinates = matches!(role, MemberRole::Chief);
            for prompt in prompts {
                assert_eq!(prompt.matches(BRIEF_BULLET).count(), usize::from(coordinates), "{role:?}:\n{prompt}");
                for cue in [
                    "Route by role and the lowest tier",
                    "Reuse sessions via",
                    "Create a Native Spec only when work spans several tasks or sessions",
                ] {
                    assert_eq!(prompt.matches(cue).count(), usize::from(coordinates), "{role:?}:\n{prompt}");
                }
                let finishes = usize::from(role.takes_tasks());
                assert_eq!(prompt.matches(FINISH_BULLET).count(), finishes, "{role:?}:\n{prompt}");
                for cue in [
                    "On informed tasks, use attached context first",
                    "Save one reusable lesson per entry",
                    "which conventions deserve project-wide memory.",
                ] {
                    assert_eq!(prompt.matches(cue).count(), finishes, "{role:?}:\n{prompt}");
                }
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

    const COUNSEL_NEVER_MODIFIES: &str =
        "\n- Never modify the project's files, implementation, repository state, tasks or team configuration.\n";

    #[test]
    fn approved_counsel_prompt_ends_communication_with_the_approval_bullet() {
        let built = built_in_role_prompts();
        assert_eq!(built.all, role_file("shared-all").trim_end(), "Shared → All roles holds the single shared rule");
        let preview = built.roles.iter().find(|rules| rules.role == MemberRole::Counsel).unwrap().text.clone();
        let mut prompts = vec![(BUILT_IN_NAME, None, preview)];
        for channel in [Channel::Cli, Channel::Mcp] {
            prompts.push(("c1", Some(channel), role_brief("c1", MemberRole::Counsel, channel)));
        }
        for (name, channel, prompt) in prompts {
            assert!(
                prompt.starts_with(&format!(
                    "You are **@{name}**, the user's private and independent advisor on this project.\n\n\
                     ## How you work\n\n- Check Native Specs and CF4 Memory"
                )),
                "{prompt}"
            );
            assert!(prompt.contains("Challenge assumptions") && prompt.contains(COUNSEL_NEVER_MODIFIES));
            assert!(!prompt.contains("synchronize your knowledge sources"));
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
                    "## Communication\n\n- Evaluate the Chief's messages independently and flag relevant information to the user.\n\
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
                    prompt.contains(&format!("\n## Commands\n\n{}\n", render_commands(MemberRole::Counsel, channel))),
                    "{prompt}"
                );
                assert!(
                    !prompt.contains("`ask`") && !prompt.contains("cf4 ask"),
                    "counsel is not given ask:\n{prompt}"
                );
            }
        }
    }

    fn coordinator_brief(channel: Channel) -> String {
        task_role_brief("lead", BriefRole::ConsensusCoordinator, channel, false, false, false)
    }

    /// The Coordinator is a Counsel with a role file of its own: a Counsel's commands and its own,
    /// the shared rule and the sub-agent guard, in the same order.
    #[test]
    fn the_consensus_coordinators_brief_is_its_own_with_a_counsels_commands() {
        let role_file = role_file("consensus-coordinator");
        let preview = built_in_role_prompts().consensus_coordinator;
        for channel in [Channel::Cli, Channel::Mcp] {
            let brief = coordinator_brief(channel);
            assert!(brief.starts_with("You are **@lead**, the Consensus Coordinator: "), "{brief}");
            let own = ["## How you work", "## Synthesis", "## Routine rounds", "## Boundaries", "## Commands"];
            assert_eq!(headings(&brief), [&own[..], &["## Facts & evidence", "## Sub-agents"]].concat(), "{brief}");
            assert_eq!(with_consensus_commands_dropped(&brief), role_commands(MemberRole::Counsel, channel));
            assert_eq!(consensus_ops(&brief, channel), COORDINATOR_OPS);
            assert_eq!(brief.matches(SHARED_ALL_RULE).count(), 1, "{brief}");
            assert_eq!(brief.matches(guard(channel)).count(), 1, "{brief}");
            assert!(!brief.contains(['{', '}']) && !brief.to_lowercase().contains("git"), "{brief}");
            match channel {
                Channel::Cli => assert!(!brief.contains("cf-board") && !brief.contains("inbox_read"), "{brief}"),
                Channel::Mcp => assert!(!brief.contains("cf4 "), "{brief}"),
            }
            for text in [&brief, &preview] {
                for line in role_file.lines().filter(|line| !line.trim().is_empty() && !line.contains('{')) {
                    assert!(text.lines().any(|said| said == line), "{line:?} is not in:\n{text}");
                }
            }
        }
        assert!(preview.starts_with("You are **@<name>**, the Consensus Coordinator: "), "{preview}");
        assert!(preview.ends_with(NEUTRAL_GUARD) && !preview.contains(['{', '}']), "{preview}");
        assert!(!preview.contains(SHARED_ALL_RULE), "{preview}");
    }

    const COORDINATOR_OPS: [&str; 6] = ["ask", "amend", "note", "close", "list", "show"];
    const PARTICIPANT_OPS: [&str; 3] = ["show", "reply", "clarify"];
    /// A routine may ask any Counsel.
    const COUNSEL_OPS: [&str; 2] = ["show", "reply"];

    fn role_commands(role: MemberRole, channel: Channel) -> Vec<String> {
        with_consensus_commands_dropped(&role_brief("lead", role, channel))
    }

    fn is_consensus_command(line: &str) -> bool {
        line.starts_with("- `consensus_") || line.starts_with("- `cf4 consensus ")
    }

    /// The lines of a brief's commands but those of a Consensus round.
    fn with_consensus_commands_dropped(brief: &str) -> Vec<String> {
        let commands = section(brief, "## Commands").unwrap();
        commands.lines().filter(|line| !is_consensus_command(line)).map(str::to_owned).collect()
    }

    /// The Consensus commands a brief names, in order.
    fn consensus_ops(brief: &str, channel: Channel) -> Vec<String> {
        let start = match channel {
            Channel::Cli => "- `cf4 consensus ",
            Channel::Mcp => "- `consensus_",
        };
        let named = brief.lines().filter_map(|line| line.strip_prefix(start));
        named.map(|rest| rest.split([' ', '`']).next().unwrap().to_owned()).collect()
    }

    /// A Counsel that takes part in the group has a Counsel's brief and rules, and may ask the user
    /// for its round; what a round asks of it comes with the round.
    #[test]
    fn a_consensus_participants_brief_is_a_counsels_with_its_consensus_commands() {
        for channel in [Channel::Cli, Channel::Mcp] {
            let brief = task_role_brief("c1", BriefRole::ConsensusParticipant, channel, false, false, false);
            let counsel = role_brief("c1", MemberRole::Counsel, channel);
            assert_eq!(consensus_ops(&brief, channel), PARTICIPANT_OPS);
            assert_eq!(consensus_ops(&counsel, channel), COUNSEL_OPS);
            let clarify = |line: &str| is_consensus_command(line) && line.contains("clarify");
            let rest: Vec<_> = brief.lines().filter(|line| !clarify(line)).collect();
            assert_eq!(rest, counsel.lines().collect::<Vec<_>>());
        }
        assert_eq!(BriefRole::ConsensusParticipant.word(), "counsel");
    }

    /// A terminal is told its member's place by a word, which makes nobody but a Counsel one.
    #[test]
    fn a_place_in_the_group_is_read_back_from_its_word() {
        for place in [BriefRole::ConsensusCoordinator, BriefRole::ConsensusParticipant] {
            let word = place.consensus_word();
            assert_eq!(BriefRole::with_consensus_word(MemberRole::Counsel, word), place);
            assert_eq!(BriefRole::with_consensus_word(MemberRole::Chief, word), MemberRole::Chief.into());
        }
        for word in [None, Some(""), Some("chief")] {
            assert_eq!(BriefRole::with_consensus_word(MemberRole::Counsel, word), MemberRole::Counsel.into());
        }
    }

    #[test]
    fn approved_consensus_coordinator_prompt_holds_every_rule_of_its_role() {
        let brief = coordinator_brief(Channel::Cli);
        for rule in [
            "you have no vote",
            "Never add an opinion of your own",
            "never average the positions into a diplomatic middle",
            "Preserve the user's intent",
            "quoted faithfully and without your view",
            "Never split it into roles or sub-tasks",
            "2 of 3 is not proof. Verify contradictions, shared assumptions and unique findings directly in the code",
            "at most once per user turn, and only with the Counsels concerned",
            "Account for every numbered point of every Counsel",
            "Show participation, agreement, the recommendation and the user's decision apart",
            "Never write CF4 Memory",
            "never assign work",
        ] {
            assert!(brief.contains(rule), "lacks {rule:?}:\n{brief}");
        }
        assert!(brief.contains(COUNSEL_NEVER_MODIFIES.trim_matches('\n').trim_end_matches('.')), "{brief}");
        let approval = "- All messages to the Chief, including replies, require user approval. Never report a draft \
                        as delivered before approval.";
        assert!(brief.contains(approval), "{brief}");
    }

    /// The Coordinator's instructions and rules reach no other member, a regular Counsel least: it has
    /// the commands a routine's round takes, and no word of the group beside them.
    #[test]
    fn no_other_brief_or_preview_says_a_word_of_the_consensus_group() {
        for (role, channel, brief) in every_brief() {
            let ops: &[&str] = if role.is_counsel() { &COUNSEL_OPS } else { &[] };
            assert_eq!(consensus_ops(&brief, channel), ops, "{role:?}/{channel:?}");
            let mut rest = brief.lines().filter(|line| !is_consensus_command(line));
            assert!(!rest.any(|line| line.to_lowercase().contains("consensus")), "{role:?}/{channel:?}:\n{brief}");
        }
        for rules in built_in_role_prompts().roles {
            assert!(!rules.text.to_lowercase().contains("consensus"), "{:?}:\n{}", rules.role, rules.text);
        }
        let rules = cf_proto::GlobalRules {
            all: "Be brief.".to_owned(),
            roles: vec![cf_proto::RoleRules { role: MemberRole::Counsel, text: "Name the risk.".to_owned() }],
            consensus_coordinator: "Say who agreed.".to_owned(),
        };
        assert_eq!(BriefRole::from(MemberRole::Counsel).rules(&rules), ("Be brief.", "Name the risk."));
        let (all, own) = BriefRole::ConsensusCoordinator.rules(&rules);
        let ruled = with_global_rules(coordinator_brief(Channel::Cli), BriefRole::ConsensusCoordinator, all, own);
        assert!(
            ruled.ends_with(
                "\n## User's global rules\n\n### For all roles\n<user_rules>\nBe brief.\n</user_rules>\n\n\
                 ### For your role (consensus-coordinator)\n<user_rules>\nSay who agreed.\n</user_rules>\n"
            ),
            "{ruled}"
        );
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
            let shared = role.takes_tasks().then_some("shared-taking");
            for source in [role.word()].into_iter().chain(shared).map(role_file) {
                for line in source.lines().filter(|line| !line.trim().is_empty() && !line.contains('{')) {
                    assert!(text.lines().any(|own| own == line), "{role:?} preview lacks {line:?}:\n{text}");
                }
            }
            assert_eq!(text.contains(NEUTRAL_ASK), role.asks_on_board_only(), "{role:?}:\n{text}");
            for (channel, board) in [(Channel::Cli, "`cf4 board`"), (Channel::Mcp, "`board_show`")] {
                let text = text
                    .replace("`board_show` / `cf4 board`", board)
                    .replace(NEUTRAL_ASK, expected_ask(channel))
                    .replace(NEUTRAL_GUARD, guard(channel))
                    .replace(brief::route(Channel::Mcp), brief::route(channel));
                let brief = role_brief(BUILT_IN_NAME, role, channel);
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
    /// channel makes of it: the commands.
    #[test]
    fn approved_previews_say_in_brackets_what_differs_in_a_real_brief() {
        for rules in built_in_role_prompts().roles {
            let (role, text) = (rules.role, rules.text.as_str());
            let bracketed: Vec<&str> = text.lines().filter(|line| line.starts_with('[')).collect();
            let commands = "[This role's board commands: MCP tools or `cf4` commands, whichever its harness is given.]";
            assert_eq!(bracketed, [commands], "{role:?}:\n{text}");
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
        for role in MemberRole::ALL {
            assert!(!crate::board::reads_diagnostics(Some(role)), "{role:?} must not receive diagnostics");
        }
    }

    #[test]
    fn coordinator_notice_bodies_strip_diagnostics_and_match_retry_semantics() {
        use crate::board::{Cause, RefusalCause};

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
        };
        let credit = Cause::ProviderRefusal {
            kind: RefusalCause::Credit,
            detail: "credit balance empty",
            said: Some("ZIRCON_MARKER_991 402 credit"),
        };
        let rate = Cause::ProviderRefusal {
            kind: RefusalCause::Rate,
            detail: "rate limited, resets at 19:00 UTC",
            said: Some("ZIRCON_MARKER_991 429 rate limit"),
        };
        let model = Cause::ProviderRefusal {
            kind: RefusalCause::ModelUnavailable,
            detail: "model unavailable or moved",
            said: Some("ZIRCON_MARKER_991 404 model_not_found"),
        };
        let harness_err = Cause::HarnessError {
            said: Some("ZIRCON_MARKER_991 harness boom"),
            rested_note: Some("rested for 15 minutes after repeated harness errors"),
        };

        let reader = Reader::Chief;

        // Row 1: Task held by its member's block — NO retry promise, zero leaks (`QM-03`, `QM-05`).
        for not_moved_to in [None, Some("w2")] {
            for cause in [&usage, &credit] {
                {
                    let body = task_held_body("T-7", "w1", not_moved_to, cause, reader);
                    assert_no_leaks(&format!("held/chief/{not_moved_to:?}"), &body);
                    assert!(body.starts_with("T-7 is on hold with @w1: @w1 cannot run now and is blocked"), "{body}");
                    assert!(body.contains("A note does not retry it."), "{body}");
                    assert!(!body.contains("tries it again") && !body.contains("may recover"), "{body}");
                    assert_eq!(body.contains("Its move to @w2 was not made."), not_moved_to.is_some(), "{body}");
                    assert!(
                        body.ends_with(
                            "Keep assigning work by role and tier as usual: other available members take it, and \
                             work bound to @w1 waits for it."
                        ),
                        "{body}"
                    );
                    assert!(!body.to_lowercase().contains("backup"), "{body}");
                    assert!(body.contains("tell the user") && body.contains("cancel T-7"));
                    assert!(!body.to_lowercase().contains("reassign"));
                }
                let person = task_held_body("T-7", "w1", not_moved_to, cause, Reader::Person);
                assert!(person.contains(MARKER), "Person keeps quoted diagnostic: {person}");
                assert!(person.contains("a message does not retry it") && person.contains("cf4 team retry w1"));
                assert!(!person.to_lowercase().contains("backup"), "{person}");
            }
        }

        // Row 2: Reassignment held on an unconfirmed stop (`BCC-01`) — NO retry promise.
        {
            let body = reassignment_blocked_body("T-7", "w1", "w2", &usage, reader);
            assert_no_leaks("reassignment_blocked/chief", &body);
            assert!(body.contains("A note does not retry it."), "{body}");
            assert!(body.contains("work bound to @w1 waits for it."), "{body}");
            assert!(!body.contains("tries it again"), "{body}");
        }
        let person_blocked = reassignment_blocked_body("T-7", "w1", "w2", &usage, Reader::Person);
        assert!(person_blocked.contains(MARKER) && person_blocked.contains("resets at 19:00 UTC"), "{person_blocked}");

        // Row 3: A worker's usage or credit refusal with no block holding its task (the trouble
        // note): its diagnostic copy for the person never promises that a message resumes it.
        for cause in [usage, credit] {
            let person = trouble_body_with_hold(
                &TroubleWith {
                    task: "T-7",
                    worker: "w1",
                    role: MemberRole::Worker,
                    unread: Unread::Later,
                    reader: Reader::Person,
                    reported_before: false,
                },
                &Trouble::Refused(cause),
                None,
            );
            assert!(person.contains("A message does not retry it"), "{person}");
            assert!(!person.contains("send a message to resume"), "{person}");
        }

        // Row 5: Rate limit on worker — retry promise present, zero leaks.
        {
            let with = TroubleWith {
                task: "T-7",
                worker: "w1",
                role: MemberRole::Worker,
                unread: Unread::Given,
                reader,
                reported_before: false,
            };
            let body = trouble_body_with_hold(&with, &Trouble::Refused(rate), None);
            assert_no_leaks("rate/chief", &body);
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
        {
            let with = TroubleWith {
                task: "T-7",
                worker: "w1",
                role: MemberRole::Worker,
                unread: Unread::Given,
                reader,
                reported_before: false,
            };
            let body = trouble_body_with_hold(&with, &Trouble::Refused(model), None);
            assert_no_leaks("model/chief", &body);
            assert!(body.contains("T-7 cannot run on @w1 now."), "{body}");
            assert!(!body.contains("tries it again"), "{body}");
        }

        // Row 7: Worker harness error — NO retry promise, zero leaks.
        {
            let with = TroubleWith {
                task: "T-7",
                worker: "w1",
                role: MemberRole::Worker,
                unread: Unread::Given,
                reader,
                reported_before: false,
            };
            let body = trouble_body_with_hold(&with, &Trouble::HarnessError(harness_err), None);
            assert_no_leaks("harness_err/chief", &body);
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

        let person_tf = coordinator_turn_failed_body(MemberRole::Chief, "chief", &harness_err);
        assert!(person_tf.contains(MARKER), "{person_tf}");
    }

    #[test]
    fn architect_advisor_brief_limits_design_files_to_explicit_requests() {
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
                surfaces.push(("rendered", role_brief("ar1", role, channel)));
            }
        }
        for (label, text) in surfaces {
            assert!(
                text.contains("Keep research and advice read-only by default."),
                "{label} missing read-only default:\n{text}"
            );
            assert!(
                text.contains("Write design files only when the brief asks."),
                "{label} missing design file guidance:\n{text}"
            );
            assert!(
                text.contains("Leave implementation to Worker or Frontend"),
                "{label} missing implementation boundary:\n{text}"
            );
        }
        // Coordinator `Available roles` summary stays in sync.
        let coord = role_brief("chief", MemberRole::Chief, Channel::Cli);
        let available = section(&coord, "## Available roles").expect("Available roles section");
        assert!(
            available.contains("read-only by default") && available.contains("Writes design files only when asked"),
            "coordinator Available roles out of sync:\n{available}"
        );
    }

    /// `m-5029` & Wave 2C Part A: concise CF4 Memory when-to-use cues and `browser_enabled`
    /// command scoping render accurately across roles and both CLI and MCP channels.
    #[test]
    fn memory_when_to_use_cues_and_browser_command_scoping_across_roles_and_channels() {
        const SEARCH_CUE: &str = "Find memory by ID, task, topic or kind.";
        const SAVE_CUE: &str =
            "Save one lesson, stated first. Tasks see only about 200 characters. Exclude secrets and diagnostics.";
        const BROWSER_CLI: &str = "cf4 browser \
            <open|inspect|screenshot|click|hover|scroll|fill|fill-fields|upload|download|press|wait|select-tab|close-tab|close-session|request-login|diagnose> ...";
        const BROWSER_WHAT: &str =
            "Control the CF4 browser (isolated by default) or run diagnostics. Use it instead of your harness's own browser tools. For sign-in, request login, await the board note, then verify access with open and inspect.";

        let roles = [
            MemberRole::Chief,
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
            {
                assert_eq!(commands(role), commands_for(role, false));
                let cmds_off = commands_for(role, false);
                let cmds_on = commands_for(role, true);
                assert!(!cmds_off.iter().any(|c| c.op == "browser"), "{role:?} off must omit browser");
                assert_eq!(cmds_on.len(), cmds_off.len() + 1, "{role:?} on must append exactly one browser entry");
                let last = cmds_on.last().unwrap();
                assert_eq!(last.op, "browser");
                assert_eq!(last.cli, BROWSER_CLI);
                assert_eq!(last.what, BROWSER_WHAT);
            }

            for channel in [Channel::Cli, Channel::Mcp] {
                assert_eq!(
                    render_commands(role, channel),
                    render_commands_for(role, channel, false),
                    "{role:?}/{channel:?}"
                );
                assert_eq!(
                    role_brief("m1", role, channel),
                    role_brief_for("m1", role, channel, false),
                    "{role:?}/{channel:?}"
                );

                for browser_enabled in [false, true] {
                    let brief = role_brief_for("m1", role, channel, browser_enabled);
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
                    if !is_counsel {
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
                    if channel == Channel::Cli && (role.takes_tasks() || role == MemberRole::Chief) {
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
                    let browser_line = match channel {
                        Channel::Cli => format!("- `{BROWSER_CLI}` — {BROWSER_WHAT}"),
                        Channel::Mcp => format!("- `browser` — {BROWSER_WHAT}"),
                    };
                    assert_eq!(
                        brief.matches(&browser_line).count(),
                        usize::from(browser_enabled),
                        "{role:?}/{channel:?}/browser={browser_enabled}:\n{brief}"
                    );
                    assert_eq!(
                        brief.contains(BROWSER_WHAT),
                        browser_enabled,
                        "{role:?}/{channel:?}/browser={browser_enabled}:\n{brief}"
                    );
                    match channel {
                        Channel::Cli => {
                            assert!(
                                !brief.contains("cf-board") && !brief.contains("inbox_read"),
                                "{role:?} CLI brief leaked MCP:\n{brief}"
                            );
                            assert_eq!(brief.contains("cf4 browser"), browser_enabled, "{role:?}:\n{brief}");
                        }
                        Channel::Mcp => {
                            assert!(!brief.contains("cf4 "), "{role:?} MCP brief leaked CLI:\n{brief}");
                            assert_eq!(brief.contains("- `browser` — "), browser_enabled, "{role:?}:\n{brief}");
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
