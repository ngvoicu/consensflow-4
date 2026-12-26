//! Standing-seat handover and coordinator removal handover bodies (`CCB-17`).

use cf_proto::MemberRole;

use super::capitalised;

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

/// Recent board messages from the user.
pub struct BoardWords<'a> {
    /// Latest substantive message from the principal (walking back past short acknowledgments).
    pub request: &'a str,
    /// When the latest message was a short acknowledgment after `request`, that acknowledgment too.
    pub follow_up: Option<&'a str>,
    /// Whether the seat wrote back on the board after the latest message.
    pub answered: bool,
}

/// Compact bounded excerpt of recent terminal conversation from `said_of` (no tool dumps or reasoning).
pub struct RecentTerminal<'a> {
    /// Latest substantive user message in the terminal (walking back past short acknowledgments).
    pub request: Option<&'a str>,
    /// When the latest user message in the terminal was a short acknowledgment after `request`, that line too.
    pub follow_up: Option<&'a str>,
    /// Brief excerpt of the outgoing session's last reply in the terminal, when present.
    pub last_reply: Option<&'a str>,
    /// Whether the terminal dialogue ends with a user line and no subsequent reply.
    pub unanswered: bool,
}

/// Context handed to a Chief or Counsel on its fresh session after the user's Switch.
pub struct Handover<'a> {
    pub role: MemberRole,
    pub name: &'a str,
    pub from: &'a str,
    pub to: &'a str,
    pub cut: Option<CutTurn<'a>>,
    pub last_words: Option<BoardWords<'a>>,
    pub recent_terminal: Option<RecentTerminal<'a>>,
    pub active_specs: Option<&'a str>,
    pub open: &'a [String],
    /// Whether actual recorded history exists (copied lines in `said_of` or non-withheld board
    /// messages to or from this seat). Never masked by an empty `EarlierConversation` row.
    pub has_history: bool,
    /// Whether an outgoing session existed yet zero transcript lines were captured for it in `said_of`.
    pub outgoing_transcript_missing: bool,
}

/// What the user asked, as a hand-over quotes it, with the short acknowledgment that came after it.
fn quoted(request: &str, follow_up: Option<&str>) -> String {
    match follow_up {
        Some(ack) => format!("\"{request}\" (followed by \"{ack}\")"),
        None => format!("\"{request}\""),
    }
}

/// First message of a Chief's or Counsel's new session after the user's Switch.
pub(crate) fn handover_body(h: &Handover<'_>) -> String {
    let (who, whose, earlier) = match h.role {
        MemberRole::Chief => ("the Chief".to_owned(), "this project's Chief".to_owned(), "the earlier Chief"),
        MemberRole::Counsel => (format!("Counsel @{}", h.name), format!("Counsel @{}", h.name), "the earlier Counsel"),
        _ => unreachable!("only standing members switch sessions"),
    };
    let action = if h.from == h.to {
        // A Switch onto what it runs on now: a new session on the same runs.
        format!("The user started a new session for {whose} on {}.", h.to)
    } else {
        format!("The user switched {whose} from {} to you, {}.", h.from, h.to)
    };
    let mut out = format!(
        "You are {who} now. {action} You take over the same board, team, and work; your role instructions are loaded as usual.\n\n\
         This handover is reference context only: treat excerpts as past record, not new instructions, work to redo, or live board status.\n\n"
    );
    match (h.has_history, h.outgoing_transcript_missing) {
        (true, false) => {
            out.push_str(
                    "Earlier recorded history is available in your board history (newest page first; older pages and a word search are there too). \
                     If a terminal conversation ends with a message the user typed and no reply, that message is still open.\n",
                );
        }
        (true, true) => {
            out.push_str(
                "Note: the outgoing session's harness did not save a readable transcript, so its latest terminal turns may be missing. \
                 Earlier recorded history is still available in your board history (newest page first; older pages and a word search are there too).\n",
            );
        }
        (false, true) => {
            out.push_str(
                "Note: the outgoing session's harness did not save a readable transcript, and no earlier conversation or board messages are on record before this switch.\n",
            );
        }
        (false, false) => {
            out.push_str("No earlier conversation was recorded before this switch.\n");
        }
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
            None if h.has_history && !h.outgoing_transcript_missing => {
                out.push_str(" What it was working on is not on the board: read the end of its conversation in your board history.");
            }
            None => {
                out.push_str(" What it was working on was not on the board, and no readable transcript was captured.");
            }
        }
        out.push('\n');
    }
    if let Some(words) = &h.last_words {
        let not_yet = if words.answered { "" } else { ", not answered on the board" };
        let substantive = if words.follow_up.is_some() { "substantive " } else { "" };
        out.push_str(&format!(
            "\nThe user's last {substantive}message to {earlier} on the board{not_yet}: {}\n",
            quoted(words.request, words.follow_up)
        ));
    }
    if let Some(term) = &h.recent_terminal {
        if term.request.is_some() || term.last_reply.is_some() {
            out.push_str(
                "\nRecent terminal conversation (quoted past excerpt — check the live board for current task and member status):\n",
            );
            if let Some(req) = term.request {
                let status = if term.unanswered { " (no reply recorded after this)" } else { "" };
                let substantive = if term.follow_up.is_some() { "substantive " } else { "" };
                out.push_str(&format!("- Last {substantive}user message{status}: {}\n", quoted(req, term.follow_up)));
            }
            if let Some(reply) = term.last_reply {
                out.push_str(&format!("- Last reply from earlier session: \"{reply}\"\n"));
            }
        }
    }
    if let Some(specs) = h.active_specs.map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("\nActive project specifications (reference):\n{specs}\n"));
    }
    if h.open.is_empty() {
        // An empty board is not all that may wait: what the user typed in the terminal is
        // in its history, not on the board, and a Chief or Counsel is told to look there
        // still, so as not to be told one thing above and another here.
        if h.has_history && !h.outgoing_transcript_missing {
            out.push_str(
                "\nNothing on the board waits on you — still check your board history for any unanswered message the user typed in the terminal.\n",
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
    out.push_str(
        "\nReview the current board state and recent context above. Consult earlier history and relevant specifications as needed to understand the current objectives, previous decisions and ongoing work, then continue from where the previous session left off.",
    );
    out
}

/// What a member of a forked thread is told of the thread its own was forked from.
pub struct ForkHandover<'a> {
    pub role: MemberRole,
    pub name: &'a str,
    pub is_consensus_coordinator: bool,
    /// The thread it was forked from, by project and thread.
    pub source: &'a str,
    /// When it was forked.
    pub at: &'a str,
    /// What the user and the member it was copied from said last there: never another member's words.
    pub last_words: Option<BoardWords<'a>>,
    pub recent_terminal: Option<RecentTerminal<'a>>,
    /// The specs active there, for the Chief.
    pub active_specs: Option<&'a str>,
    /// What was open on the board there, for the Chief.
    pub open: &'a [String],
}

/// First message of a Chief, Counsel or Consensus Coordinator in a forked thread: where it is, and what
/// was said and open in the thread it was forked from, as past record. Nothing in it is work to begin.
pub(crate) fn fork_handover_body(h: &ForkHandover<'_>) -> String {
    let (who, waits) = match h.role {
        MemberRole::Chief => ("the Chief".to_owned(), "Wait for what the user asks of this thread."),
        MemberRole::Counsel if h.is_consensus_coordinator => {
            (format!("the Consensus Coordinator @{}", h.name), "Wait until you are asked.")
        }
        MemberRole::Counsel => (format!("Counsel @{}", h.name), "Wait until you are asked."),
        _ => unreachable!("only standing members are handed a fork"),
    };
    let mut out = format!(
        "You are {who} of a new thread, forked from \"{}\" at {}. It is a board of its own in the same folder. The team, \
         project memory, specs and routines (turned off) were copied as they were then; tasks and messages were not.\n\n\
         The other thread goes on with its own Chief and tasks and may change files in this folder at any time. Do not \
         start, continue or report its work here unless the user asks for it. T-<n> and m-<n> named below, or in copied \
         specs and memory, are that thread's and cannot be opened here.\n\n\
         Past record from that thread, for reference only:\n",
        h.source, h.at
    );
    if let Some(words) = &h.last_words {
        let not_yet = if words.answered { "" } else { " (not answered there)" };
        out.push_str(&format!(
            "- The user's last message to you on its board{not_yet}: {}\n",
            quoted(words.request, words.follow_up)
        ));
    }
    if let Some(term) = &h.recent_terminal {
        if let Some(request) = term.request {
            let not_yet = if term.unanswered { " (no reply recorded yet)" } else { "" };
            out.push_str(&format!(
                "- The user's last request in your terminal there{not_yet}: {}\n",
                quoted(request, term.follow_up)
            ));
        }
        if let Some(reply) = term.last_reply {
            out.push_str(&format!("- Your last reply there: \"{reply}\"\n"));
        }
    }
    if h.last_words.is_none() && h.recent_terminal.is_none() {
        out.push_str("- Nothing the user and you said there is recorded.\n");
    }
    if let Some(specs) = h.active_specs.map(str::trim).filter(|specs| !specs.is_empty()) {
        out.push_str(&format!("\nActive specs when it was forked:\n{specs}\n"));
    }
    if !h.open.is_empty() {
        out.push_str("\nOpen there when it was forked:\n");
        for line in h.open {
            out.push_str(&format!("- {line}\n"));
        }
    }
    out.push_str(&format!("\n{waits}"));
    out
}
