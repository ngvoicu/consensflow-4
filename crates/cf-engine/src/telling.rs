//! Telling one seat's pane that it has something to read, from the first key to the receipt.
//!
//! Everything that decides is here, and nothing here touches a terminal, a file or a clock:
//! the host says what happened and what time it is, asks what to do next, does it, and says
//! that it did. So each rule is a test with no terminal and no waiting.
//!
//! The receipt is the agent's own inbox read. Until then a telling is under way, and the
//! pane is not told a second time on top of it.

use cf_proto::ProgramState;

use crate::delivery::{may_point, turn_ended, Hold, PaneFacts};
use crate::unsent::UnsentInput;

/// How long a pane that was handed its line by a file has to start a turn.
pub const DOOR_GRACE_MS: u64 = 10_000;
/// How long a harness has to start a turn after Enter. All six report work within a second
/// or two; one that has not by now did not take the Enter.
pub const TYPED_GRACE_MS: u64 = 4_000;
/// How many times Enter is pressed again for a typed line that started no turn.
pub const ENTER_AGAIN: u32 = 3;
/// How long after the person's last key in a pane the board keeps its hands off it. A
/// screen the person has opened there (a model list, a session list) reports nothing.
pub const PERSON_QUIET_MS: u64 = 10_000;
/// How many times a pane is told again about messages it was told of and did not read.
pub const TOLD_AGAIN: u32 = 1;

/// How the board's line gets into this harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// Typed, then Enter after a pause.
    Typed { enter_after_ms: u64 },
    /// A file the harness's own extension hands in.
    File,
    /// A command of the harness's own, once its session is known; typed until then, and
    /// after the command has failed.
    Command {
        enter_after_ms: u64,
        taken_within_ms: u64,
    },
}

/// What the host is to do now. After each, it says so with the matching call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Nothing,
    /// Write the board's line into the pane, with no Enter; then [`Telling::line_typed`].
    TypeLine { upto: i64 },
    /// Write Enter alone; then [`Telling::enter_pressed`].
    PressEnter,
    /// Write the door's file; then [`Telling::handed_in`].
    HandIn { upto: i64 },
    /// Run the harness's own command for this session; then [`Telling::handed_in`], or
    /// [`Telling::failed`] when the command did not end well.
    Run { session: String, upto: i64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    /// The line is in the prompt; Enter has not been pressed.
    LineInPrompt,
    /// Enter was pressed, this many times.
    Entered(u32),
    /// A file or a command handed it in.
    Door { grace_ms: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Told {
    /// The newest message this telling is for.
    upto: i64,
    at_ms: u64,
    how: How,
}

/// What the store says of a seat's unread messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Unread {
    /// The newest unread message no pane was told of.
    pub owed_upto: Option<i64>,
    /// The newest unread message, told of or not.
    pub newest: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct Telling {
    way: Way,
    settle_ms: u64,
    idle_seen: bool,
    state: Option<ProgramState>,
    changed_at_ms: u64,
    draft: UnsentInput,
    keys_at_ms: Option<u64>,
    session: Option<String>,
    told: Option<Told>,
    /// How often the pane was told again of messages it had been told of and did not read.
    told_again: u32,
    /// Enter was pressed as often as the board does and no turn started.
    not_started: bool,
    command_failed: bool,
}

impl Telling {
    pub fn new(way: Way, settle_ms: u64, now_ms: u64) -> Self {
        Self {
            way,
            settle_ms,
            idle_seen: false,
            state: None,
            changed_at_ms: now_ms,
            draft: UnsentInput::default(),
            keys_at_ms: None,
            session: None,
            told: None,
            told_again: 0,
            not_started: false,
            command_failed: false,
        }
    }

    /// What the harness reports now; `None` when it took its report back. Says whether a
    /// turn of the agent's ended with this.
    pub fn status(&mut self, now_ms: u64, state: Option<ProgramState>) -> bool {
        let before = self.state;
        if before != state {
            self.state = state;
            self.changed_at_ms = now_ms;
        }
        match state {
            Some(ProgramState::Idle | ProgramState::Done) => self.idle_seen = true,
            Some(ProgramState::Working) => {
                // A turn began: what was in the prompt went with it, the board's line and
                // any text of the person's.
                self.told = None;
                self.not_started = false;
                self.draft = UnsentInput::default();
            }
            Some(ProgramState::Blocked | ProgramState::Error) | None => {}
        }
        state.is_some_and(|now| turn_ended(before, now))
    }

    /// Keys the person typed into the pane.
    pub fn keys(&mut self, now_ms: u64, bytes: &[u8]) {
        self.draft.feed(bytes);
        self.keys_at_ms = Some(now_ms);
    }

    /// What the harness calls the agent's session, as the agent's own call said.
    pub fn session(&mut self, session: &str) {
        if self.session.as_deref() != Some(session) {
            self.session = Some(session.to_owned());
            // A new session of the same harness: its own command is worth one more try.
            self.command_failed = false;
        }
    }

    /// The agent read its inbox: the receipt.
    pub fn read(&mut self) {
        self.told = None;
        self.told_again = 0;
        self.not_started = false;
    }

    /// Whether the harness has reported idle, or the end of a turn, since it started.
    pub fn idle_seen(&self) -> bool {
        self.idle_seen
    }

    pub fn is_working(&self) -> bool {
        self.state == Some(ProgramState::Working)
    }

    pub fn state(&self) -> Option<ProgramState> {
        self.state
    }

    fn facts(&self, now_ms: u64) -> PaneFacts {
        PaneFacts {
            alive: true,
            idle_since_launch: self.idle_seen,
            state: self.state,
            unchanged_for_ms: now_ms.saturating_sub(self.changed_at_ms),
            settle_ms: self.settle_ms,
            unsent_input: self.draft.pending(),
        }
    }

    /// Whether a key of the board's may go into the pane now.
    fn may_write(&self, now_ms: u64) -> Result<(), Hold> {
        may_point(&self.facts(now_ms))?;
        if self
            .keys_at_ms
            .is_some_and(|at| now_ms.saturating_sub(at) < PERSON_QUIET_MS)
        {
            return Err(Hold::PersonAtIt);
        }
        Ok(())
    }

    /// What to do now. `door_full` says the door's file is still there, not yet taken.
    pub fn next(&mut self, now_ms: u64, unread: Unread, door_full: bool) -> Step {
        if let Some(told) = self.told {
            let since = now_ms.saturating_sub(told.at_ms);
            match told.how {
                How::LineInPrompt => {
                    let (Way::Typed { enter_after_ms } | Way::Command { enter_after_ms, .. }) =
                        self.way
                    else {
                        return Step::Nothing;
                    };
                    // Looked at again just before the key: a question may have opened, or
                    // the person may have typed, since the line went in.
                    if since >= enter_after_ms && self.may_write(now_ms).is_ok() {
                        return Step::PressEnter;
                    }
                    return Step::Nothing;
                }
                How::Entered(times) => {
                    if since < TYPED_GRACE_MS {
                        return Step::Nothing;
                    }
                    if times > ENTER_AGAIN {
                        self.not_started = true;
                        return Step::Nothing;
                    }
                    if self.may_write(now_ms).is_ok() {
                        return Step::PressEnter;
                    }
                    return Step::Nothing;
                }
                How::Door { grace_ms } => {
                    if door_full || since < grace_ms {
                        return Step::Nothing;
                    }
                    // Handed in, and no turn started: this telling is over, unread.
                    self.told = None;
                }
            }
        }
        if self.not_started {
            return Step::Nothing;
        }

        // What there is to tell: something no pane was told of, or, once more, something
        // this pane was told of and did not read.
        let upto = match (unread.owed_upto, unread.newest) {
            (Some(owed), _) => owed,
            (None, Some(newest)) if self.told_again < TOLD_AGAIN => newest,
            _ => return Step::Nothing,
        };
        if self.may_write(now_ms).is_err() {
            return Step::Nothing;
        }
        let again = unread.owed_upto.is_none();
        match self.way {
            Way::Typed { .. } => Step::TypeLine { upto },
            Way::File => {
                if door_full {
                    Step::Nothing
                } else {
                    Step::HandIn { upto }
                }
            }
            Way::Command { .. } => match &self.session {
                // Told again, it is typed: the command may have gone to a session the
                // person has since left.
                Some(session) if !self.command_failed && !again => Step::Run {
                    session: session.clone(),
                    upto,
                },
                _ => Step::TypeLine { upto },
            },
        }
    }

    fn began(&mut self, now_ms: u64, upto: i64, how: How, unread: Unread) {
        if unread.owed_upto.is_none() {
            self.told_again += 1;
        }
        self.told = Some(Told {
            upto,
            at_ms: now_ms,
            how,
        });
    }

    /// The line is in the prompt.
    pub fn line_typed(&mut self, now_ms: u64, upto: i64, unread: Unread) {
        self.began(now_ms, upto, How::LineInPrompt, unread);
    }

    pub fn enter_pressed(&mut self, now_ms: u64) {
        if let Some(told) = &mut self.told {
            told.at_ms = now_ms;
            told.how = match told.how {
                How::Entered(times) => How::Entered(times + 1),
                How::LineInPrompt | How::Door { .. } => How::Entered(1),
            };
        }
    }

    /// The door's file is written, or the harness's command ended well.
    pub fn handed_in(&mut self, now_ms: u64, upto: i64, unread: Unread) {
        let grace_ms = match self.way {
            Way::Command { taken_within_ms, .. } => taken_within_ms,
            Way::Typed { .. } | Way::File => DOOR_GRACE_MS,
        };
        self.began(now_ms, upto, How::Door { grace_ms }, unread);
    }

    /// The harness's own command did not end well: from now on the line is typed.
    pub fn failed(&mut self) {
        self.command_failed = true;
        self.told = None;
    }

    /// Why the seat's unread messages are not getting to it, when they are not.
    pub fn held(&self, now_ms: u64, unread: Unread) -> Option<Hold> {
        unread.newest?;
        if self.not_started {
            return Some(Hold::ToldNotStarted);
        }
        if self.told.is_some() {
            // Under way; a line that waits for its Enter says what it waits for.
            return match self.told.map(|told| told.how) {
                Some(How::LineInPrompt | How::Entered(_)) => self.may_write(now_ms).err(),
                _ => None,
            };
        }
        if unread.owed_upto.is_none() && self.told_again >= TOLD_AGAIN {
            return Some(Hold::ToldNotRead);
        }
        self.may_write(now_ms).err()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProgramState::{Blocked, Done, Idle, Working};

    const TYPED: Way = Way::Typed { enter_after_ms: 300 };
    const SETTLE: u64 = 500;

    fn owed(upto: i64) -> Unread {
        Unread {
            owed_upto: Some(upto),
            newest: Some(upto),
        }
    }

    fn told_of(newest: i64) -> Unread {
        Unread {
            owed_upto: None,
            newest: Some(newest),
        }
    }

    const NOTHING: Unread = Unread {
        owed_upto: None,
        newest: None,
    };

    /// A pane that reported idle at 0 and has been idle long enough at 1000.
    fn idle(way: Way) -> Telling {
        let mut telling = Telling::new(way, SETTLE, 0);
        telling.status(0, Some(Idle));
        telling
    }

    #[test]
    fn a_line_is_typed_then_enter_after_the_pause_and_the_turn_is_the_end_of_it() {
        let mut t = idle(TYPED);
        // Not before the harness has stayed idle for its settle time.
        assert_eq!(t.next(300, owed(1), false), Step::Nothing);
        assert_eq!(t.next(1000, owed(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1000, 1, owed(1));
        assert_eq!(t.next(1200, told_of(1), false), Step::Nothing);
        assert_eq!(t.next(1300, told_of(1), false), Step::PressEnter);
        t.enter_pressed(1300);
        assert_eq!(t.next(1400, told_of(1), false), Step::Nothing);
        assert_eq!(t.held(1400, told_of(1)), None);

        assert!(!t.status(1500, Some(Working)));
        t.read();
        assert!(t.status(9000, Some(Done)));
        assert_eq!(t.next(20_000, NOTHING, false), Step::Nothing);
        assert_eq!(t.held(20_000, NOTHING), None);
    }

    #[test]
    fn enter_is_not_pressed_into_a_question_that_opened_after_the_line_went_in() {
        let mut t = idle(TYPED);
        assert_eq!(t.next(1000, owed(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1000, 1, owed(1));
        // The harness asks the person something in the 300 ms between line and Enter.
        t.status(1100, Some(Blocked));
        assert_eq!(t.next(1300, told_of(1), false), Step::Nothing);
        assert_eq!(t.next(5000, told_of(1), false), Step::Nothing);
        assert_eq!(t.held(5000, told_of(1)), Some(Hold::Blocked));
        // Answered, and at rest again for its settle time: now the Enter.
        t.status(6000, Some(Idle));
        assert_eq!(t.next(6100, told_of(1), false), Step::Nothing);
        assert_eq!(t.next(6500, told_of(1), false), Step::PressEnter);
    }

    #[test]
    fn enter_is_not_pressed_after_the_person_typed_behind_the_boards_line() {
        let mut t = idle(TYPED);
        assert_eq!(t.next(1000, owed(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1000, 1, owed(1));
        t.keys(1100, b"wait");
        assert_eq!(t.next(1300, told_of(1), false), Step::Nothing);
        assert_eq!(t.next(60_000, told_of(1), false), Step::Nothing);
        assert_eq!(t.held(60_000, told_of(1)), Some(Hold::UnsentInput));
        // The person sends it all themselves; the turn that follows is the end of it.
        t.keys(61_000, b"\r");
        t.status(61_100, Some(Working));
        assert_eq!(t.held(61_200, told_of(1)), Some(Hold::Working));
    }

    #[test]
    fn enter_is_pressed_again_three_times_at_most_whatever_arrives_meanwhile() {
        let mut t = idle(TYPED);
        t.next(1000, owed(1), false);
        t.line_typed(1000, 1, owed(1));
        assert_eq!(t.next(1300, told_of(1), false), Step::PressEnter);
        t.enter_pressed(1300);

        let mut presses = 0;
        let mut now = 1300;
        // A long while, with new messages arriving all the time.
        for round in 0..200 {
            now += 500;
            if t.next(now, owed(2 + round), false) == Step::PressEnter {
                presses += 1;
                t.enter_pressed(now);
            }
        }
        assert_eq!(presses, ENTER_AGAIN);
        // The line was never typed a second time, and the seat says where it stands.
        assert_eq!(t.held(now, owed(999)), Some(Hold::ToldNotStarted));

        // The person looks, presses Enter, and it reads: everything starts afresh.
        t.status(now + 10, Some(Working));
        t.read();
        t.status(now + 5000, Some(Done));
        assert_eq!(t.next(now + 6000, owed(1000), false), Step::TypeLine { upto: 1000 });
    }

    #[test]
    fn a_message_that_arrives_behind_a_telling_is_told_after_it_and_not_on_top_of_it() {
        let mut t = idle(TYPED);
        assert_eq!(t.next(1000, owed(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1000, 1, owed(1));
        // Message 2 arrives while the line for message 1 waits for its Enter.
        assert_eq!(t.next(1300, owed(2), false), Step::PressEnter);
        t.enter_pressed(1300);
        assert_eq!(t.next(1400, owed(2), false), Step::Nothing);
        // The turn reads message 1 only: message 2 came after its read.
        t.status(1500, Some(Working));
        t.read();
        t.status(8000, Some(Done));
        assert_eq!(t.next(8100, owed(2), false), Step::Nothing, "not settled yet");
        assert_eq!(t.next(8600, owed(2), false), Step::TypeLine { upto: 2 });
    }

    #[test]
    fn a_report_that_was_taken_back_holds_the_message_and_is_not_work() {
        let mut t = idle(TYPED);
        t.status(100, Some(Working));
        assert!(t.is_working());
        // The harness clears its report: what it does now is not known.
        assert!(!t.status(200, None));
        assert!(!t.is_working());
        assert_eq!(t.next(60_000, owed(1), false), Step::Nothing);
        assert_eq!(t.held(60_000, owed(1)), Some(Hold::Silent));
        t.status(61_000, Some(Idle));
        assert_eq!(t.next(62_000, owed(1), false), Step::TypeLine { upto: 1 });
    }

    #[test]
    fn a_draft_is_forgotten_when_a_turn_starts() {
        let mut t = idle(TYPED);
        t.keys(100, b"half a thought");
        assert_eq!(t.next(60_000, owed(1), false), Step::Nothing);
        assert_eq!(t.held(60_000, owed(1)), Some(Hold::UnsentInput));
        // The harness starts a turn by itself (a queued message, a hook): the prompt went
        // with it. The draft the board remembers is no longer there.
        t.status(60_100, Some(Working));
        t.status(70_000, Some(Done));
        assert_eq!(t.next(71_000, owed(1), false), Step::TypeLine { upto: 1 });
    }

    #[test]
    fn the_board_keeps_its_hands_off_a_pane_the_person_is_typing_in() {
        let mut t = idle(TYPED);
        // The person opens a list in the harness and picks with the arrow keys: nothing is
        // left in the prompt, and the screen they are in reports nothing.
        t.keys(5000, b"/model\r");
        t.keys(6000, b"\x1b[B");
        assert_eq!(t.next(7000, owed(1), false), Step::Nothing);
        assert_eq!(t.held(7000, owed(1)), Some(Hold::PersonAtIt));
        assert_eq!(t.next(6000 + PERSON_QUIET_MS, owed(1), false), Step::TypeLine { upto: 1 });
    }

    #[test]
    fn a_file_door_hands_in_once_and_waits_for_the_file_to_be_taken() {
        let mut t = idle(Way::File);
        assert_eq!(t.next(1000, owed(1), false), Step::HandIn { upto: 1 });
        t.handed_in(1000, 1, owed(1));
        // Not taken yet: nothing more, however long it takes.
        assert_eq!(t.next(60_000, told_of(1), true), Step::Nothing);
        assert_eq!(t.next(60_000, owed(2), true), Step::Nothing);
        // Taken, and the turn starts.
        t.status(60_100, Some(Working));
        t.read();
        t.status(70_000, Some(Done));
        assert_eq!(t.next(71_000, NOTHING, false), Step::Nothing);
    }

    #[test]
    fn a_line_that_was_told_and_not_read_is_told_once_more_and_then_shown() {
        // The door's file was taken and nothing came of it: the hand-in failed inside the
        // harness. No turn started.
        let mut t = idle(Way::File);
        assert_eq!(t.next(1000, owed(1), false), Step::HandIn { upto: 1 });
        t.handed_in(1000, 1, owed(1));
        assert_eq!(t.next(1000 + DOOR_GRACE_MS - 1, told_of(1), false), Step::Nothing);
        assert_eq!(t.next(1000 + DOOR_GRACE_MS, told_of(1), false), Step::HandIn { upto: 1 });
        t.handed_in(11_000, 1, told_of(1));
        // Once more was all: now it is shown, and nothing is handed in a third time.
        assert_eq!(t.next(40_000, told_of(1), false), Step::Nothing);
        assert_eq!(t.held(40_000, told_of(1)), Some(Hold::ToldNotRead));

        // The same for an agent that took its line, ran a turn, and did not read.
        let mut t = idle(TYPED);
        t.next(1000, owed(1), false);
        t.line_typed(1000, 1, owed(1));
        t.next(1300, told_of(1), false);
        t.enter_pressed(1300);
        t.status(1400, Some(Working));
        t.status(5000, Some(Done));
        assert_eq!(t.next(5600, told_of(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(5600, 1, told_of(1));
        t.next(5900, told_of(1), false);
        t.enter_pressed(5900);
        t.status(6000, Some(Working));
        t.status(9000, Some(Done));
        assert_eq!(t.next(20_000, told_of(1), false), Step::Nothing);
        assert_eq!(t.held(20_000, told_of(1)), Some(Hold::ToldNotRead));
        // A new message is a new reason to tell it.
        assert_eq!(t.next(20_000, owed(2), false), Step::TypeLine { upto: 2 });
    }

    #[test]
    fn a_command_door_is_typed_until_the_session_is_known_and_after_it_fails() {
        let way = Way::Command {
            enter_after_ms: 300,
            taken_within_ms: 30_000,
        };
        let mut t = idle(way);
        assert_eq!(t.next(1000, owed(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1000, 1, owed(1));
        t.next(1300, told_of(1), false);
        t.enter_pressed(1300);
        t.status(1400, Some(Working));
        // The agent's first call names its session.
        t.session("thread-1");
        t.read();
        t.status(5000, Some(Done));

        // From then on the harness's own command hands the line in.
        let run = Step::Run {
            session: "thread-1".to_owned(),
            upto: 2,
        };
        assert_eq!(t.next(6000, owed(2), false), run);
        t.handed_in(6000, 2, owed(2));
        // Codex takes several seconds to pick a queued message up: not told again meanwhile.
        assert_eq!(t.next(20_000, told_of(2), false), Step::Nothing);
        t.status(21_000, Some(Working));
        t.read();
        t.status(25_000, Some(Done));

        // A command that fails is not tried over and over: the line is typed.
        assert_eq!(
            t.next(26_000, owed(3), false),
            Step::Run {
                session: "thread-1".to_owned(),
                upto: 3
            }
        );
        t.failed();
        assert_eq!(t.next(26_100, owed(3), false), Step::TypeLine { upto: 3 });
        assert_eq!(t.next(26_200, owed(3), false), Step::TypeLine { upto: 3 });
    }

    #[test]
    fn a_queued_line_that_started_no_turn_is_typed_the_second_time() {
        let way = Way::Command {
            enter_after_ms: 300,
            taken_within_ms: 30_000,
        };
        let mut t = idle(way);
        t.session("thread-1");
        assert!(matches!(t.next(1000, owed(1), false), Step::Run { .. }));
        t.handed_in(1000, 1, owed(1));
        // The person has started a new session in that pane since: the queue went to the
        // old one, and nothing happens here.
        assert_eq!(t.next(30_999, told_of(1), false), Step::Nothing);
        assert_eq!(t.next(31_000, told_of(1), false), Step::TypeLine { upto: 1 });
    }

    #[test]
    fn nothing_is_typed_into_a_pane_that_never_reported_idle() {
        let mut t = Telling::new(TYPED, SETTLE, 0);
        assert_eq!(t.next(60_000, owed(1), false), Step::Nothing);
        assert_eq!(t.held(60_000, owed(1)), Some(Hold::Starting));
        t.status(100, Some(Blocked));
        assert_eq!(t.next(60_000, owed(1), false), Step::Nothing);
        assert_eq!(t.held(60_000, owed(1)), Some(Hold::Starting));
    }
}
