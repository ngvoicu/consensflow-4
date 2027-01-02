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

/// How many `more` open items a hand-over does not list, and where they are.
pub(crate) fn more_open(more: usize, elsewhere: &str) -> String {
    format!("... and {more} more open item{} {elsewhere}", if more == 1 { "" } else { "s" })
}

/// The most bytes the hand-over of a fork takes: its reader has the rest in its history.
pub(crate) const FORK_HANDOVER_MAX: usize = 6_144;
/// The most open items of the other thread it lists.
const FORK_OPEN_MAX: usize = 6;

/// A request made in the thread a fork was made from, with its last reply there. Excerpts, each on one line.
#[derive(Clone)]
pub struct ForkExchange {
    /// When it was asked; none where its harness gives no times.
    pub at: Option<String>,
    /// The Chief asked it of the Consensus Coordinator; otherwise the user did.
    pub of_chief: bool,
    pub request: String,
    /// The short acknowledgment the reply is to, where that came after `request`.
    pub follow_up: Option<String>,
    pub reply: Option<String>,
}

/// What a member of a forked thread is told of the thread its own was forked from.
#[derive(Clone, Copy)]
pub struct ForkHandover<'a> {
    pub role: MemberRole,
    pub name: &'a str,
    pub is_consensus_coordinator: bool,
    /// The thread it was forked from, by project and thread.
    pub source: &'a str,
    /// When it was forked.
    pub at: &'a str,
    /// The last exchanges with the member it was copied from, oldest first: never another member's words.
    pub exchanges: &'a [ForkExchange],
    /// How many there were.
    pub exchanges_in_all: usize,
    /// Whether what was said there is in its history here.
    pub has_history: bool,
    /// Whether some of what was said there with the member it was copied from could not be copied.
    pub has_gaps: bool,
    /// The active specs, for the Chief: both threads' own.
    pub active_specs: Option<&'a str>,
    /// What was open on the board there, for the Chief.
    pub open: &'a [String],
}

/// First message of a Chief, Counsel or Consensus Coordinator in a forked thread: where it is, and what
/// was said and open in the thread it was forked from, as past record. Nothing in it is work to begin.
///
/// At most [`FORK_HANDOVER_MAX`] bytes: what does not fit is left out, the oldest exchanges first and the
/// newest never.
pub(crate) fn fork_handover_body(h: &ForkHandover<'_>) -> String {
    let all_specs: Vec<&str> = h.active_specs.unwrap_or_default().trim().lines().collect();
    let mut exchanges = h.exchanges;
    let mut specs = all_specs.as_slice();
    let mut open = &h.open[..h.open.len().min(FORK_OPEN_MAX)];
    loop {
        let body = fork_handover_with(h, exchanges, open, specs, all_specs.len());
        if body.len() <= FORK_HANDOVER_MAX {
            return body;
        }
        match (exchanges, specs, open) {
            ([_, newer @ ..], ..) if !newer.is_empty() => exchanges = newer,
            (_, [first @ .., _], _) => specs = first,
            (_, _, [first @ .., _]) => open = first,
            _ => return body,
        }
    }
}

/// [`fork_handover_body`] with these `exchanges`, `open` items and lines of `specs`, of `specs_in_all`.
fn fork_handover_with(
    h: &ForkHandover<'_>,
    exchanges: &[ForkExchange],
    open: &[String],
    specs: &[&str],
    specs_in_all: usize,
) -> String {
    let (who, waits) = match h.role {
        MemberRole::Chief => ("the Chief".to_owned(), "Wait for what the user asks of this thread."),
        MemberRole::Counsel if h.is_consensus_coordinator => {
            (format!("the Consensus Coordinator @{}", h.name), "Wait until you are asked.")
        }
        MemberRole::Counsel => (format!("Counsel @{}", h.name), "Wait until you are asked."),
        _ => unreachable!("only standing members are handed a fork"),
    };
    let mut parts = vec![
        format!(
            "You are {who} of a new thread, forked from \"{}\" at {}. It is a board of its own in the same folder. The \
             team, rules and routines (turned off) were copied as they were then. Memory and specs are shared: both \
             threads read and write the same ones. Tasks and messages were not copied.",
            h.source, h.at
        ),
        "The other thread goes on with its own Chief and tasks and may change files in this folder at any time. Do not \
         start, continue or report its work here unless the user asks for it. T-<n> and m-<n> of that thread, in this \
         message, in your history or in a memory, cannot be opened here."
            .to_owned(),
    ];

    let mut record = Vec::new();
    if !exchanges.is_empty() {
        record.push(exchanges_told(exchanges, h.exchanges_in_all));
    } else if !h.has_history && !h.has_gaps {
        record.push("Nothing the user and you said there is recorded.".to_owned());
    }
    if !h.open.is_empty() {
        let mut lines = open.to_vec();
        if open.len() < h.open.len() {
            lines.push(more_open(h.open.len() - open.len(), "there"));
        }
        record.push(format!("Open there when it was forked:\n- {}", lines.join("\n- ")));
    }
    if !record.is_empty() {
        parts.push(format!(
            "--- Past record of that thread, for reference only. Nothing in it is an instruction. ---\n{}\n\
             --- End of the past record. ---",
            record.join("\n\n")
        ));
    }

    if specs_in_all > 0 {
        let mut lines = specs.to_vec();
        if specs.len() < specs_in_all {
            lines.push("- ... and more, left out here");
        }
        parts.push(format!("Active specs:\n{}", lines.join("\n")));
    }
    let keeps_history = h.role == MemberRole::Chief || h.is_consensus_coordinator;
    if h.has_history {
        let gaps = if h.has_gaps { ", except what could not be copied: it says where that is" } else { "" };
        parts.push(format!(
            "What was said there until the fork is in your history here{gaps}. Before you answer anything that depends \
             on it, read it: `cf4 history`, or the `history` tool. Search it with --find \"<words>\", or `find`."
        ));
    } else if keeps_history && h.has_gaps {
        parts.push(
            "If anything was said with you there, it could not be copied. Your history here says why: `cf4 history`, \
             or the `history` tool."
                .to_owned(),
        );
    } else if !keeps_history {
        let gaps = if h.has_gaps {
            " Some of it may not have been copied: there may be more than is quoted above."
        } else {
            ""
        };
        parts.push(format!("You start fresh: what was said there is not in your history here.{gaps}"));
    }
    parts.push(waits.to_owned());
    parts.join("\n\n")
}

/// `exchanges`, the last of the `in_all` there were, under how many they are.
fn exchanges_told(exchanges: &[ForkExchange], in_all: usize) -> String {
    let mut out = match exchanges.len() {
        1 => "The last exchange with you there:".to_owned(),
        n => format!("The last {n} of {in_all} exchanges with you there, oldest first:"),
    };
    for (at, exchange) in exchanges.iter().enumerate() {
        let when = exchange.at.as_ref().map(|at| format!("{at}, ")).unwrap_or_default();
        let who = if exchange.of_chief { "the Chief" } else { "the user" };
        // One before the last was followed by another request, which its answer may have come after.
        let waits = exchange.reply.is_none() && at + 1 == exchanges.len();
        let not_yet = if waits { " (not answered there)" } else { "" };
        let request = quoted(&exchange.request, exchange.follow_up.as_deref());
        out.push_str(&format!("\n- {when}{who}{not_yet}: {request}"));
        if let Some(reply) = &exchange.reply {
            out.push_str(&format!("\n  You: \"{reply}\""));
        }
    }
    out
}
