//! Standing-seat handover and coordinator removal handover bodies (`CCB-17`).

use cf_proto::MemberRole;

use super::{capitalised, role_object};

/// What ended a terminal in the middle of its turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutBy {
    /// ConsensFlow's host stopped or crashed.
    Host,
    /// The switch itself ended the turn immediately (`--now`).
    Switch,
    /// The user stopped the member or closed the project.
    Person,
}

impl CutBy {
    pub fn code(self) -> i64 {
        match self {
            Self::Host => 0,
            Self::Switch => 1,
            Self::Person => 2,
        }
    }

    pub fn from_code(code: i64) -> Self {
        match code {
            1 => Self::Switch,
            2 => Self::Person,
            _ => Self::Host,
        }
    }
}

/// Details about an in-flight turn cut short before handover.
pub struct CutTurn<'a> {
    pub began: Option<&'a str>,
    pub by: CutBy,
    pub brief: Option<(&'a str, &'a str, &'a str)>,
}

/// Context handed to a Chief, lead, or Counsel on its fresh session after a switch or failover.
pub struct Handover<'a> {
    pub role: MemberRole,
    pub name: &'a str,
    pub from: &'a str,
    pub to: &'a str,
    /// Short clause describing a backup switch or failover; `None` for a plain switch by the user.
    pub cause: Option<&'a str>,
    pub cut: Option<CutTurn<'a>>,
    pub last_words: Option<(&'a str, bool)>,
    pub open: &'a [String],
    /// Whether anything earlier is on record for it: a conversation, a cut turn, or a board
    /// message to or from it. Without, it is not sent to look for one.
    pub has_history: bool,
}

/// First message of a Chief's, lead's, or Counsel's new session after a switch or backup exchange.
pub fn handover_body(h: &Handover<'_>) -> String {
    let (who, whose, earlier) = match h.role {
        MemberRole::Chief => ("the Chief".to_owned(), "this project's Chief".to_owned(), "the earlier Chief"),
        MemberRole::Counsel => (format!("Counsel @{}", h.name), format!("Counsel @{}", h.name), "the earlier Counsel"),
        _ => (format!("lead @{}", h.name), format!("lead @{}", h.name), "the earlier lead"),
    };
    let action = match h.cause {
        Some(why) => format!("{} was {why}, moving from {} to {}.", capitalised(&whose), h.from, h.to),
        // A Switch onto what it runs on now: a new session on the same runs.
        None if h.from == h.to => format!("The user started a new session for {whose} on {}.", h.to),
        None => format!("The user switched {whose} from {} to you, {}.", h.from, h.to),
    };
    let mut out = format!(
        "You are {who} now. {action} You take over the same board, team, and work; your role instructions are loaded as usual.\n\n"
    );
    if h.has_history {
        out.push_str(
            "Before you act, check your earlier conversations in your board history (newest page first; older pages and a word search are there too). It is a record, not new requests: do not redo completed work. \
             But if it ends with a message the user typed in the terminal and no reply, that message is still open.\n",
        );
    } else {
        out.push_str("No earlier conversation was recorded before this switch.\n");
    }
    if let Some(cut) = &h.cut {
        let which = cut.began.map(|began| format!(" (the turn that began {began})")).unwrap_or_default();
        match cut.by {
            CutBy::Host => out.push_str(&format!(
                "\n{} was in the middle of a turn{which} when ConsensFlow's host ended, and that turn was cut off: check what it left half done.",
                capitalised(earlier)
            )),
            CutBy::Person => out.push_str(&format!(
                "\n{} was in the middle of a turn{which} when the user stopped or closed it, and that turn was cut off: check what it left half done.",
                capitalised(earlier)
            )),
            CutBy::Switch => out.push_str(&format!(
                "\n{} was cut off in the middle of a turn{which}: check what it left half done.",
                capitalised(earlier)
            )),
        }
        match cut.brief {
            Some((label, from, first)) => out.push_str(&format!(
                " The brief it was working on still needs your attention: {label} from {from}, \"{first}\". You are brought it again after this."
            )),
            None => out.push_str(" What it was working on is not on the board: read the end of its conversation in your board history."),
        }
        out.push('\n');
    }
    if let Some((said, answered)) = h.last_words {
        let not_yet = if answered { "" } else { ", not answered on the board" };
        let principal = if h.role == MemberRole::Lead { "The Chief's" } else { "The user's" };
        out.push_str(&format!("\n{principal} last message to {earlier} on the board{not_yet}: \"{said}\"\n"));
    }
    if h.open.is_empty() {
        // An empty board is not all that may wait: what the user typed in the terminal is
        // in its history, not on the board, and a Chief or Counsel is told to look there
        // still, so as not to be told one thing above and another here.
        if h.has_history && h.role != MemberRole::Lead {
            out.push_str(
                "\nNothing on the board waits on you — still check the end of your history for any unanswered message the user typed in the terminal.\n",
            );
        } else {
            out.push_str("\nNothing on the board waits on you.\n");
        }
    } else {
        out.push_str("\nWhat is open on the board now:\n");
        for line in h.open {
            out.push_str(&format!("- {line}\n"));
        }
    }
    let report_to = if h.role == MemberRole::Lead { "the Chief" } else { "the user" };
    out.push_str(&format!("\nThen tell {report_to} that you have taken over and what you see as next."));
    out
}

/// Handover message delivered to the inheriting coordinator when a coordinator is removed (`LEAD-15`).
pub fn coordinator_removal_handover(
    removed_role: MemberRole,
    removed_name: &str,
    features: &[String],
    delegated: &[String],
    messages: &[String],
) -> String {
    let who = role_object(removed_role, removed_name);
    let mut out = format!(
        "The user removed {who} from the team and handed its open work over to you. You now own \
         what is listed below and receive all results, questions, and follow-ups for it.\n"
    );
    if !features.is_empty() {
        out.push_str("\nFeatures now assigned to you:\n");
        for line in features {
            out.push_str(&format!("- {line}\n"));
        }
    }
    if !delegated.is_empty() {
        out.push_str("\nDelegated tasks now owned by you:\n");
        for line in delegated {
            out.push_str(&format!("- {line}\n"));
        }
    }
    if !messages.is_empty() {
        out.push_str("\nPending messages and unanswered questions moved to your inbox:\n");
        for line in messages {
            out.push_str(&format!("- {line}\n"));
        }
    }
    out.push_str("\nInspect the board and continue or answer each item in order.");
    out
}
