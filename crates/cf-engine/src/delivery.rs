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
    /// It reported, and has since taken its report back.
    Silent,
    Working,
    Blocked,
    /// Its harness reports an error of its own: not a question that waits for an answer.
    Errored,
    Settling,
    UnsentInput,
    /// The person typed in the pane a moment ago.
    PersonAtIt,
    /// The person ran a command of the harness's own there, and nothing has said since that
    /// the screen it may have opened is closed.
    ScreenOpen,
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
            Hold::UnsentInput => "the person has unsent text in its terminal",
            Hold::PersonAtIt => "the person is typing in its terminal",
            Hold::ScreenOpen => {
                "the person ran a command of its harness's own in its terminal, and its \
                 screen may still be open"
            }
            other => other.reason(),
        }
    }

    /// The reason, as the person reads it beside the member.
    pub fn reason(self) -> &'static str {
        match self {
            Hold::NoPane => "its terminal is not running",
            Hold::Starting => "its harness has not reported idle yet",
            Hold::Silent => "its harness reports nothing now",
            Hold::Working => "it is working",
            Hold::Blocked => "it waits for an answer in its terminal",
            Hold::Errored => "its harness reports an error",
            Hold::Settling => "it has only just become idle",
            Hold::UnsentInput => {
                "you have unsent text in its terminal; send it, or clear it and press Enter there"
            }
            Hold::PersonAtIt => "you are typing in its terminal",
            Hold::ScreenOpen => {
                "you ran a command of its harness's own in its terminal, and its screen may \
                 still be open; press Esc there"
            }
            Hold::DoorNotTaken => "its harness has not taken the message handed to it",
            Hold::ToldNotStarted => "it was told and has not started",
            Hold::ToldNotRead => "it was told twice and has not read",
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
    /// Its terminal could not be started. The person starts it.
    NotStarted,
    /// The person stopped its member, and the board starts no member the person stopped.
    Stopped,
}

impl Hold {
    /// How the board stopped trying by itself, when it did: it told the pane, as often as
    /// it does, and nothing came of it. The other reasons wait on the person, on work under
    /// way or on a moment passing, and end by themselves.
    pub fn gave_up(self) -> Option<GaveUp> {
        match self {
            Hold::ToldNotRead => Some(GaveUp::NotRead),
            Hold::ToldNotStarted | Hold::DoorNotTaken => Some(GaveUp::Stuck),
            _ => None,
        }
    }
}

/// Whether a status report ends a turn of the agent's: `in_turn` says whether one was under
/// way (it began with work, and went on through a question or an error in the middle).
///
/// All six harnesses report `done` when a turn ends. Going from working back to idle is not
/// a turn: Codex does it by itself each time it starts.
pub fn turn_ended(in_turn: bool, now: ProgramState) -> bool {
    in_turn && now == ProgramState::Done
}

pub fn may_point(facts: &PaneFacts) -> Result<(), Hold> {
    if !facts.alive {
        return Err(Hold::NoPane);
    }
    if !facts.idle_since_launch {
        return Err(Hold::Starting);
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
        for hold in [
            Hold::NoPane,
            Hold::Starting,
            Hold::Silent,
            Hold::Working,
            Hold::Blocked,
            Hold::Errored,
            Hold::Settling,
            Hold::UnsentInput,
            Hold::PersonAtIt,
            Hold::ScreenOpen,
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
        let ended = PaneFacts {
            state: Some(ProgramState::Done),
            ..idle()
        };
        assert_eq!(may_point(&ended), Ok(()));
    }

    #[test]
    fn a_pane_that_never_reported_idle_is_never_typed_into() {
        // A startup screen that reports nothing (a trust or update chooser) looks like this.
        let silent = PaneFacts {
            idle_since_launch: false,
            state: None,
            ..idle()
        };
        assert_eq!(may_point(&silent), Err(Hold::Starting));
        let asking = PaneFacts {
            idle_since_launch: false,
            state: Some(ProgramState::Blocked),
            ..idle()
        };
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
    }
}
