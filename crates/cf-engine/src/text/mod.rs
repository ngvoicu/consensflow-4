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
mod operations;
mod routines;
mod rule_sets;

pub use bodies::*;
pub use brief::*;
pub use commands::*;
pub use consensus::*;
pub use handover::*;
pub use operations::*;
pub use routines::*;
pub use rule_sets::*;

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
mod tests;
