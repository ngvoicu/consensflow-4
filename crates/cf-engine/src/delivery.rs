//! When a pane may be told that it has something to read.
//!
//! One rule for every harness and every door: only a pane whose program has reported idle
//! since it started, is still idle, has stayed so for the harness's settle time, and holds
//! none of the person's unsent input. Otherwise the message is held, and the reason is shown.

use cf_proto::ProgramState;

/// What the host knows about a member's pane, none of it read from the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaneFacts {
    pub alive: bool,
    /// Whether the program has reported idle, or the end of a turn, since it started.
    pub idle_since_launch: bool,
    /// Whether the program's first report is overdue: it has reported nothing at all since it
    /// started, for longer than the host waits for it.
    pub never_reported: bool,
    /// What the program reports now.
    pub state: Option<ProgramState>,
    /// How long ago that report last changed.
    pub unchanged_for_ms: u64,
    /// How long this harness must stay idle before it is taken to be idle.
    pub settle_ms: u64,
    /// Whether the person has typed something into the pane and not sent it.
    pub unsent_input: bool,
}

/// Why a message is being held back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    NoPane,
    Starting,
    /// Its harness has reported nothing since it started, for longer than one that is starting
    /// takes. The host says so ([`crate::Telling::give_up_on_first_report`]); any report ends it.
    NeverReported,
    /// It reported, and has since taken its report back.
    Silent,
    Working,
    Blocked,
    /// Its harness reports an error of its own: not a question that waits for an answer.
    Errored,
    Settling,
    UnsentInput,
    /// A deletion reached pasted text (or history was recalled), so the tracker can no longer
    /// tell whether text or an attachment still sits in the input (`CID-03`).
    DraftUnsure,
    /// The person typed in the pane a moment ago.
    PersonAtIt,
    /// The person ran a command of the harness's own there, and nothing has said since that
    /// the screen it may have opened is closed.
    ScreenOpen,
    /// This run has not proven its current root conversation (after a key of the person's, a
    /// sent command, a session change, or a new link connection) (`CID-03`).
    ThreadUnconfirmed,
    /// A reminder was sent for this member and task and has not been confirmed by a read or
    /// proven never started (`CID-03`).
    ReminderUnresolved,
    /// The harness's own delivery command could not be started (`CID-03`).
    DoorFailed,
    /// The message was handed to the harness's own extension, which has not taken it.
    DoorNotTaken,
    /// Its line was typed and Enter pressed as often as the board does; no turn started.
    ToldNotStarted,
    /// It was told, and told once more, and did not read.
    ToldNotRead,
}

impl Hold {
    /// The reason, as a member's agent reads it on the board: what the person did in a
    /// terminal is said of the person, not of the reader.
    pub fn reason_for_a_member(self) -> &'static str {
        match self {
            Hold::UnsentInput => "the user has unsent text in the terminal",
            Hold::DraftUnsure => "the user's terminal input may still hold unsent text",
            Hold::PersonAtIt => "the user is typing in the terminal",
            Hold::ScreenOpen => "the user opened a harness menu or command in the terminal",
            Hold::ThreadUnconfirmed => "the conversation in its terminal is not confirmed yet",
            Hold::ReminderUnresolved => "notified once; waiting for it to read its inbox",
            other => other.reason(),
        }
    }

    /// The reason, as the person reads it beside the member.
    pub fn reason(self) -> &'static str {
        match self {
            Hold::NoPane => "terminal has not started yet",
            Hold::Starting => "waiting for harness to become ready",
            Hold::NeverReported => "its harness has not reported its status since it started",
            Hold::Silent => "harness stopped reporting status",
            Hold::Working => "working",
            Hold::Blocked => "waiting for input in its terminal",
            Hold::Errored => "harness reported an error",
            Hold::Settling => "just became idle; waiting to settle",
            Hold::UnsentInput => "you have unsent text in the terminal; send it, or clear it and press Enter",
            Hold::DraftUnsure => {
                "the terminal's input may still hold text or an attachment; press Enter there to send it, or to confirm it is empty"
            }
            Hold::PersonAtIt => "you are typing in the terminal",
            Hold::ScreenOpen => "a harness menu or command may still be open in the terminal; press Esc",
            Hold::ThreadUnconfirmed => {
                "the conversation in this terminal is not confirmed; it is told after its next turn there, or after a stop and start"
            }
            Hold::ReminderUnresolved => {
                "notified once, and that notice is not confirmed; nothing more is sent until it reads its inbox, or after a stop and start"
            }
            Hold::DoorFailed => "its harness's own delivery command could not be started",
            Hold::DoorNotTaken => "harness has not picked up the queued message",
            Hold::ToldNotStarted => "notified, but no turn started",
            Hold::ToldNotRead => "notified twice without reading its inbox",
        }
    }
}

/// How the board stopped trying to get what is unread to a member, told by what would get it
/// going again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GaveUp {
    /// Told as often as the board tells, and not read. A newer line is told to it once more.
    NotRead,
    /// Told, and no turn began; or handed to its harness and not taken. Nothing more is
    /// told until the person has had a hand in its terminal.
    Stuck,
    /// A reminder was sent and not confirmed, its delivery command could not be started
    /// (`CID-03`), or its harness never reported its status: nothing more is sent by the board.
    Unconfirmed,
    /// Its terminal could not be started. The person starts it.
    NotStarted,
    /// The person stopped its member, and the board starts no member the person stopped.
    Stopped,
}

impl Hold {
    /// How the board stopped trying by itself, when it did: it told the pane, as often as
    /// it does, and nothing came of it, or its harness never reported that it may be told. The
    /// other reasons wait on the person, on work under way or on a moment passing, and end by
    /// themselves: `Starting` with the harness's first idle, or else as `NeverReported`.
    pub fn gave_up(self) -> Option<GaveUp> {
        match self {
            Hold::ToldNotRead => Some(GaveUp::NotRead),
            Hold::ToldNotStarted | Hold::DoorNotTaken => Some(GaveUp::Stuck),
            Hold::ReminderUnresolved | Hold::DoorFailed | Hold::NeverReported => Some(GaveUp::Unconfirmed),
            _ => None,
        }
    }
}

/// Whether a status report ends a turn of the agent's: `in_turn` says whether one was under
/// way (it began with work, and went on through a question or an error in the middle).
///
/// Every harness reports `done` when a turn ends. Going from working back to idle is not a turn:
/// Codex does it by itself each time it starts, and Grok Build as it compacts.
pub fn turn_ended(in_turn: bool, now: ProgramState) -> bool {
    in_turn && now == ProgramState::Done
}

pub(crate) fn may_point(facts: &PaneFacts) -> Result<(), Hold> {
    if !facts.alive {
        return Err(Hold::NoPane);
    }
    if !facts.idle_since_launch {
        return Err(if facts.never_reported { Hold::NeverReported } else { Hold::Starting });
    }
    match facts.state {
        None => return Err(Hold::Silent),
        Some(ProgramState::Working) => return Err(Hold::Working),
        Some(ProgramState::Blocked) => return Err(Hold::Blocked),
        Some(ProgramState::Error) => return Err(Hold::Errored),
        Some(ProgramState::Idle | ProgramState::Done) => {}
    }
    if facts.unchanged_for_ms < facts.settle_ms {
        return Err(Hold::Settling);
    }
    if facts.unsent_input {
        return Err(Hold::UnsentInput);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle() -> PaneFacts {
        PaneFacts {
            alive: true,
            idle_since_launch: true,
            never_reported: false,
            state: Some(ProgramState::Idle),
            unchanged_for_ms: 5_000,
            settle_ms: 1_500,
            unsent_input: false,
        }
    }

    #[test]
    fn a_turn_ends_with_done_and_not_with_the_idle_a_harness_shows_while_it_starts() {
        use ProgramState::{Blocked, Done, Error, Idle, Working};
        assert!(turn_ended(true, Done));
        // What the board gave up on, and what only waits.
        assert_eq!(Hold::ToldNotRead.gave_up(), Some(GaveUp::NotRead));
        for hold in [Hold::ToldNotStarted, Hold::DoorNotTaken] {
            assert_eq!(hold.gave_up(), Some(GaveUp::Stuck), "{hold:?}");
        }
        for hold in [Hold::ReminderUnresolved, Hold::DoorFailed, Hold::NeverReported] {
            assert_eq!(hold.gave_up(), Some(GaveUp::Unconfirmed), "{hold:?}");
        }
        for hold in [
            Hold::NoPane,
            Hold::Starting,
            Hold::Silent,
            Hold::Working,
            Hold::Blocked,
            Hold::Errored,
            Hold::Settling,
            Hold::UnsentInput,
            Hold::DraftUnsure,
            Hold::PersonAtIt,
            Hold::ScreenOpen,
            Hold::ThreadUnconfirmed,
        ] {
            assert_eq!(hold.gave_up(), None, "{hold:?}");
        }
        // Codex at startup: idle, working for a second, idle again. No turn was run.
        assert!(!turn_ended(true, Idle));
        // With no turn under way, a report of its end ends nothing; nor does anything but
        // that report.
        assert!(!turn_ended(false, Done));
        for state in [Idle, Working, Blocked, Error] {
            assert!(!turn_ended(true, state), "{state:?}");
        }
    }

    #[test]
    fn an_idle_settled_pane_with_no_draft_may_be_told() {
        assert_eq!(may_point(&idle()), Ok(()));
        let ended = PaneFacts { state: Some(ProgramState::Done), ..idle() };
        assert_eq!(may_point(&ended), Ok(()));
    }

    #[test]
    fn a_pane_that_never_reported_idle_is_never_typed_into() {
        // A startup screen that reports nothing (a trust or update chooser) looks like this.
        let silent = PaneFacts { idle_since_launch: false, state: None, ..idle() };
        assert_eq!(may_point(&silent), Err(Hold::Starting));
        // Silent for longer than a start takes: said as that, and typed into no more than before.
        assert_eq!(may_point(&PaneFacts { never_reported: true, ..silent }), Err(Hold::NeverReported));
        let asking = PaneFacts { idle_since_launch: false, state: Some(ProgramState::Blocked), ..idle() };
        assert_eq!(may_point(&asking), Err(Hold::Starting));
    }

    #[test]
    fn each_other_reason_holds_the_message() {
        let cases = [
            (PaneFacts { alive: false, ..idle() }, Hold::NoPane),
            (PaneFacts { state: Some(ProgramState::Working), ..idle() }, Hold::Working),
            (PaneFacts { state: Some(ProgramState::Blocked), ..idle() }, Hold::Blocked),
            (PaneFacts { state: Some(ProgramState::Error), ..idle() }, Hold::Errored),
            // Codex reports idle, works for a second, and reports idle again at startup.
            (PaneFacts { unchanged_for_ms: 300, ..idle() }, Hold::Settling),
            (PaneFacts { unsent_input: true, ..idle() }, Hold::UnsentInput),
        ];
        for (facts, hold) in cases {
            assert_eq!(may_point(&facts), Err(hold), "{facts:?}");
            assert!(!hold.reason().is_empty());
            // What a member's agent reads never calls the reader "you".
            assert!(!hold.reason_for_a_member().contains("you"), "{hold:?}");
        }
        // Every hold, including those produced by `Telling`, has both wordings and never says
        // "you" to a member's agent (`CID-03`).
        for hold in [
            Hold::NoPane,
            Hold::Starting,
            Hold::NeverReported,
            Hold::Silent,
            Hold::Working,
            Hold::Blocked,
            Hold::Errored,
            Hold::Settling,
            Hold::UnsentInput,
            Hold::DraftUnsure,
            Hold::PersonAtIt,
            Hold::ScreenOpen,
            Hold::ThreadUnconfirmed,
            Hold::ReminderUnresolved,
            Hold::DoorFailed,
            Hold::DoorNotTaken,
            Hold::ToldNotStarted,
            Hold::ToldNotRead,
        ] {
            assert!(!hold.reason().is_empty(), "{hold:?}");
            assert!(!hold.reason_for_a_member().is_empty(), "{hold:?}");
            assert!(!hold.reason_for_a_member().contains("you"), "{hold:?}: {}", hold.reason_for_a_member());
        }
    }
}
