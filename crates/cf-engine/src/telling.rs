//! Telling one member's pane that it has something to read, from the first key to the receipt.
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
/// How many times Enter is pressed again for a typed line that started no turn. Muse Code
/// now and then takes a line and not its Enter; with three, no live run has ended with the
/// member told and not started. Each is pressed only into a pane that may be told at that
/// moment. Fewer would be safer where the screen is not what the board takes it for, and
/// would leave a member held more often, with no way out of that hold from the command line.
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
    Command { enter_after_ms: u64, taken_within_ms: u64 },
}

/// What the host is to do now. After each, it says so with the matching call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Nothing,
    /// Write the board's line into the pane, with no Enter; then [`Telling::line_typed`].
    TypeLine {
        upto: i64,
    },
    /// Write Enter alone; then [`Telling::enter_pressed`].
    PressEnter,
    /// Write the door's file; then [`Telling::handed_in`].
    HandIn {
        upto: i64,
    },
    /// Run the harness's own command for this session; then [`Telling::handed_in`], or
    /// [`Telling::failed`] when the command did not end well.
    Run {
        session: String,
        upto: i64,
    },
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

/// Whether these keys close a screen the person opened in a harness: Esc alone, as a key or
/// as a terminal that reports keys sends it, or Ctrl+C alone. Moving about in a list and
/// picking from it with Enter do not: some screens stay open after it.
fn closes_a_screen(bytes: &[u8]) -> bool {
    matches!(bytes, b"\x1b" | b"\x1b\x1b" | b"\x1b[27u" | b"\x03")
}

#[derive(Debug, Clone)]
pub struct Telling {
    way: Way,
    settle_ms: u64,
    enter_again: u32,
    idle_seen: bool,
    /// A turn of the agent's is under way: it began when work was reported after idle,
    /// done or nothing, and goes on through a question the harness asks in the middle of it
    /// (it waits, then works again) and through an error it reports.
    in_turn: bool,
    state: Option<ProgramState>,
    changed_at_ms: u64,
    draft: UnsentInput,
    keys_at_ms: Option<u64>,
    session: Option<String>,
    told: Option<Told>,
    /// The message this pane was last told of: the one its member is to be brought. What a
    /// pane was told is known here and nowhere else: it ends with the pane.
    told_upto: Option<i64>,
    /// How often the pane was told again of messages it had been told of and did not read.
    told_again: u32,
    /// Enter was pressed as often as the board does and no turn started.
    not_started: bool,
    command_failed: bool,
    /// The person pressed Enter in the pane since the board's line went into its prompt.
    person_entered: bool,
    /// The person ran a command of the harness's own, and nothing has said since that the
    /// screen it may have opened is closed.
    screen_open: bool,
    /// The door's file has lain there longer than a harness takes to pick it up.
    door_stuck: bool,
    /// The harness's own command was stopped at its limit: whether it handed the line in is
    /// not known.
    unsure: bool,
    /// The harness's error has stood (not a retry in the middle of a turn, and the host's
    /// look at it is done): `Some(true)` when the pane may be told of a new message (a harness
    /// such as Devin stays in `error` at its prompt until the next message is sent);
    /// `Some(false)` when its provider refused the turn for quota or credit, until whoever
    /// leads the member writes to it.
    error_stood: Option<bool>,
}

impl Telling {
    pub fn new(way: Way, settle_ms: u64, now_ms: u64) -> Self {
        Self::with_enter_again(way, settle_ms, ENTER_AGAIN, now_ms)
    }

    /// Creates a `Telling` state machine with an explicit per-harness Enter retry budget (`ARCH-13`).
    pub fn with_enter_again(way: Way, settle_ms: u64, enter_again: u32, now_ms: u64) -> Self {
        Self {
            way,
            settle_ms,
            enter_again,
            idle_seen: false,
            in_turn: false,
            state: None,
            changed_at_ms: now_ms,
            draft: UnsentInput::default(),
            keys_at_ms: None,
            session: None,
            told: None,
            told_upto: None,
            told_again: 0,
            not_started: false,
            command_failed: false,
            person_entered: false,
            screen_open: false,
            door_stuck: false,
            unsure: false,
            error_stood: None,
        }
    }

    /// What the harness reports now; `None` when it took its report back. Says whether a
    /// turn of the agent's ended with this.
    pub fn status(&mut self, now_ms: u64, state: Option<ProgramState>) -> bool {
        let before = self.state;
        if before != state {
            self.state = state;
            self.changed_at_ms = now_ms;
            // The harness is doing something else now: no screen of the person's is up.
            self.screen_open = false;
            self.error_stood = None;
        }
        match state {
            Some(ProgramState::Idle | ProgramState::Done) => self.idle_seen = true,
            Some(ProgramState::Working) => {
                // A turn began, and what was sent went with it. A line of the board's that
                // nobody pressed Enter on was not sent: the harness started this turn by
                // itself (a background task that ended, a hook, Codex's moment of work as it
                // starts), and the line is in the prompt still, owed its Enter.
                if !self.line_waits_for_enter() {
                    self.told = None;
                }
                self.not_started = false;
                self.door_stuck = false;
                self.unsure = false;
                // What the person typed and did not send is in the prompt still, by the same
                // reasoning: only Enter sends, and their own Enter ends the draft by itself.
            }
            Some(ProgramState::Blocked | ProgramState::Error) | None => {}
        }
        // A turn ends when its end is reported while it was under way, whatever came just
        // before: also when the person dismissed a question the harness had asked, and the
        // turn ended there (working, waiting, done).
        let was_in_turn = self.in_turn;
        self.in_turn = match state {
            Some(ProgramState::Working) => true,
            Some(ProgramState::Blocked | ProgramState::Error) => was_in_turn,
            Some(ProgramState::Idle | ProgramState::Done) | None => false,
        };
        state.is_some_and(|now| turn_ended(was_in_turn, now))
    }

    /// Whether a turn of the agent's is under way: see the field.
    pub fn in_turn(&self) -> bool {
        self.in_turn
    }

    /// The harness's error has stood: it did not recover by itself, and the host's look at it
    /// (refusal, backup) is done. If a turn was under way when the error came, that turn is
    /// over (`true` returned). `may_tell`: whether the pane may be told of a new message while
    /// it still reports this error (`false` when its provider refused the turn for quota or
    /// credit).
    pub fn error_stood(&mut self, may_tell: bool) -> bool {
        if self.state != Some(ProgramState::Error) {
            return false;
        }
        self.error_stood = Some(may_tell);
        std::mem::take(&mut self.in_turn)
    }

    /// Whether the pane may be ended and started again now with nothing cut: its harness has
    /// reported idle and stayed so for its settle time, no turn is under way, nothing of the
    /// board's is being told to it, the person has nothing in its prompt and has left it
    /// alone, and no screen of the harness's own is open. A coordinator whose model was
    /// changed within its harness is started again on its conversation then.
    pub fn at_rest(&self, now_ms: u64) -> bool {
        self.idle_seen
            && !self.in_turn
            && self.told.is_none()
            && self.may_write_with(now_ms, self.error_stood.is_some()).is_ok()
    }

    /// Keys the person typed into the pane.
    pub fn keys(&mut self, now_ms: u64, bytes: &[u8]) {
        self.keys_at_ms = Some(now_ms);
        // While the harness reports a question of its own (may it run this, which of these,
        // sign in), the keys go to the question and not to the prompt: the key that answers
        // it is no draft, and an Enter there is not the Enter for a line in the prompt. The
        // question takes them with it when it closes. A screen the person opened is another
        // matter: nothing says it is really there, so what is typed then stays a draft.
        if self.state == Some(ProgramState::Blocked) {
            self.draft.feed_elsewhere(bytes);
        } else {
            self.draft.feed(bytes);
            if bytes.contains(&b'\r') {
                self.person_entered = true;
            }
        }
        if self.draft.take_command_sent() {
            self.screen_open = true;
        } else if closes_a_screen(bytes) {
            self.screen_open = false;
        }
        if self.not_started {
            // The person has had a hand in the pane: whatever kept the line from starting a
            // turn, they have seen it. The pane is told afresh once they leave it alone.
            self.not_started = false;
            self.told = None;
            self.told_upto = None;
            self.told_again = 0;
        }
    }

    /// Something more was written to the member. That is a new reason to tell it of what it
    /// is to be brought next, and once more: a member that was told and did not read gets
    /// another try when somebody writes to it. A telling under way is left as it is, and
    /// so is one that waits on the person (no turn began; its harness did not take it).
    pub fn more_arrived(&mut self) {
        if self.told.is_none() {
            self.told_upto = None;
            self.told_again = 0;
        }
        // Whoever leads the member wrote to it after a standing refusal: try once more.
        if self.error_stood == Some(false) {
            self.error_stood = Some(true);
        }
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
        // A line nobody pressed Enter on is in the prompt still, whoever read meanwhile: it
        // is owed its Enter, and is not forgotten for another line to be typed on top of it.
        if !self.line_waits_for_enter() {
            self.told = None;
        }
        self.told_again = 0;
        // What it was told of, it has read: whatever comes to the head next is told anew,
        // one that was the head before something went ahead of it too.
        self.told_upto = None;
        self.not_started = false;
        self.door_stuck = false;
        // Whatever was in doubt about how the line got there: it got there.
        self.unsure = false;
    }

    /// Whether the board's line is in the prompt with no Enter pressed on it, by the board
    /// or by the person.
    fn line_waits_for_enter(&self) -> bool {
        !self.person_entered && matches!(self.told, Some(Told { how: How::LineInPrompt, .. }))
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
        self.may_write_with(now_ms, self.error_stood == Some(true))
    }

    fn may_write_with(&self, now_ms: u64, allow_stood_error: bool) -> Result<(), Hold> {
        let mut facts = self.facts(now_ms);
        // Once an error has stood (not a retry in the middle of a turn), harnesses such as
        // Devin stay in `error` at their prompt until the next message is sent.
        if facts.state == Some(ProgramState::Error) && allow_stood_error {
            facts.state = Some(ProgramState::Done);
        }
        may_point(&facts)?;
        if self.keys_at_ms.is_some_and(|at| now_ms.saturating_sub(at) < PERSON_QUIET_MS) {
            return Err(Hold::PersonAtIt);
        }
        if self.screen_open {
            return Err(Hold::ScreenOpen);
        }
        Ok(())
    }

    /// The message the member is brought next, when this pane was not told of it. A member is
    /// brought one message at a time, and not always the newest: what the person wrote
    /// goes ahead of what waited. So it is told of each as that one comes to the head,
    /// whichever number it has.
    fn owed(&self, next: Option<i64>) -> Option<i64> {
        next.filter(|next| self.told_upto != Some(*next))
    }

    /// What to do now. `newest` is the message the member is brought next (the head of what
    /// waits for it; the name is from when a member read everything at once), `None` when it
    /// has read everything. `door_full` says the door's file is still there, not yet taken.
    pub fn next(&mut self, now_ms: u64, newest: Option<i64>, door_full: bool) -> Step {
        if let Some(told) = self.told {
            let since = now_ms.saturating_sub(told.at_ms);
            match told.how {
                How::LineInPrompt => {
                    let (Way::Typed { enter_after_ms } | Way::Command { enter_after_ms, .. }) = self.way else {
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
                    if times > self.enter_again {
                        self.not_started = true;
                        return Step::Nothing;
                    }
                    if self.may_write(now_ms).is_ok() {
                        return Step::PressEnter;
                    }
                    return Step::Nothing;
                }
                How::Door { grace_ms } => {
                    if door_full {
                        // Not taken: nothing more can be handed in. Past the time a harness
                        // takes over it, the member says so.
                        self.door_stuck = since >= grace_ms;
                        return Step::Nothing;
                    }
                    self.door_stuck = false;
                    if since < grace_ms {
                        return Step::Nothing;
                    }
                    // Handed in, and no turn started: this telling is over, unread. A command
                    // that was stopped at its limit and started no turn did not hand it in:
                    // it is not run again for this session.
                    if std::mem::take(&mut self.unsure) {
                        self.command_failed = true;
                    }
                    self.told = None;
                }
            }
        }
        if self.not_started {
            return Step::Nothing;
        }

        // What there is to tell: something no pane was told of, or, once more, something
        // this pane was told of and did not read. A message whose turn ended in an error is
        // not told again on its own: whoever leads the member hears of the error, and writing
        // to it tries again.
        let owed = self.owed(newest);
        let upto = match (owed, newest) {
            (Some(owed), _) => owed,
            (None, Some(newest)) if self.told_again < TOLD_AGAIN && self.state != Some(ProgramState::Error) => newest,
            _ => return Step::Nothing,
        };
        if self.may_write(now_ms).is_err() {
            return Step::Nothing;
        }
        let again = owed.is_none();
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
                Some(session) if !self.command_failed && !again => Step::Run { session: session.clone(), upto },
                _ => Step::TypeLine { upto },
            },
        }
    }

    fn began(&mut self, now_ms: u64, upto: i64, how: How) {
        if self.told_upto == Some(upto) {
            // Told of this one before, and not read.
            self.told_again += 1;
        } else {
            // Something new to tell is a new reason to tell it, and once more.
            self.told_upto = Some(upto);
            self.told_again = 0;
        }
        self.told = Some(Told { upto, at_ms: now_ms, how });
    }

    /// The line is in the prompt.
    pub fn line_typed(&mut self, now_ms: u64, upto: i64) {
        self.person_entered = false;
        self.began(now_ms, upto, How::LineInPrompt);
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
    pub fn handed_in(&mut self, now_ms: u64, upto: i64) {
        let grace_ms = match self.way {
            Way::Command { taken_within_ms, .. } => taken_within_ms,
            Way::Typed { .. } | Way::File => DOOR_GRACE_MS,
        };
        self.began(now_ms, upto, How::Door { grace_ms });
    }

    /// The harness's own command was stopped at its limit. It may have handed the line in
    /// before that, so the line is not typed on top; a turn that does not follow is what
    /// says it did not, and from then on the line is typed.
    pub fn handed_in_unsure(&mut self, now_ms: u64, upto: i64) {
        self.handed_in(now_ms, upto);
        self.unsure = true;
    }

    /// The harness's own command did not end well: from now on the line is typed.
    pub fn failed(&mut self) {
        self.command_failed = true;
        self.told = None;
        self.door_stuck = false;
    }

    /// Why the member's unread messages are not getting to it, when they are not.
    pub fn held(&self, now_ms: u64, newest: Option<i64>) -> Option<Hold> {
        newest?;
        if self.not_started {
            return Some(Hold::ToldNotStarted);
        }
        if self.door_stuck {
            return Some(Hold::DoorNotTaken);
        }
        if self.told.is_some() {
            // Under way; a line that waits for its Enter says what it waits for.
            return match self.told.map(|told| told.how) {
                Some(How::LineInPrompt | How::Entered(_)) => self.may_write(now_ms).err(),
                _ => None,
            };
        }
        if self.owed(newest).is_none() {
            if self.state == Some(ProgramState::Error) {
                return Some(Hold::Errored);
            }
            if self.told_again >= TOLD_AGAIN {
                return Some(Hold::ToldNotRead);
            }
        }
        self.may_write(now_ms).err()
    }

    /// Earliest future monotonic timestamp (`> now_ms`) at which a time-based transition could
    /// become eligible without any external event (`ARCH-23` — replaces 10 Hz idle polling).
    /// Returns `None` when the pane can sleep indefinitely until woken by an event (`Notify`).
    pub fn next_deadline_ms(&self, now_ms: u64) -> Option<u64> {
        let mut earliest: Option<u64> = None;
        let mut consider = |at: u64| {
            if at > now_ms {
                earliest = Some(earliest.map_or(at, |cur| cur.min(at)));
            }
        };
        if let Some(told) = self.told {
            match told.how {
                How::LineInPrompt => {
                    if let Way::Typed { enter_after_ms } | Way::Command { enter_after_ms, .. } = self.way {
                        consider(told.at_ms.saturating_add(enter_after_ms));
                    }
                }
                How::Entered(_) => {
                    if !self.not_started {
                        consider(told.at_ms.saturating_add(TYPED_GRACE_MS));
                    }
                }
                How::Door { grace_ms } => {
                    consider(told.at_ms.saturating_add(grace_ms));
                }
            }
        }
        if matches!(self.state, Some(ProgramState::Idle | ProgramState::Done))
            || (self.state == Some(ProgramState::Error) && self.error_stood.is_some())
        {
            consider(self.changed_at_ms.saturating_add(self.settle_ms));
        }
        if let Some(at) = self.keys_at_ms {
            consider(at.saturating_add(PERSON_QUIET_MS));
        }
        earliest
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProgramState::{Blocked, Done, Idle, Working};

    const TYPED: Way = Way::Typed { enter_after_ms: 300 };
    const SETTLE: u64 = 500;

    /// A pane that reported idle at 0 and has been idle long enough at 1000.
    fn idle(way: Way) -> Telling {
        let mut telling = Telling::new(way, SETTLE, 0);
        telling.status(0, Some(Idle));
        telling
    }

    #[test]
    fn a_turn_goes_on_through_a_question_and_ends_when_its_end_is_reported() {
        use ProgramState::{Blocked, Done, Error, Idle, Working};
        let ended = |reports: &[Option<ProgramState>]| {
            let mut telling = Telling::new(Way::Typed { enter_after_ms: 50 }, 100, 0);
            reports.iter().map(|state| telling.status(1, *state)).collect::<Vec<bool>>()
        };
        // Working, then done: the turn ended.
        assert_eq!(ended(&[Some(Idle), Some(Working), Some(Done)]), [false, false, true]);
        // A question in the middle, answered: the same turn, ended once.
        assert_eq!(ended(&[Some(Working), Some(Blocked), Some(Working), Some(Done)]), [false, false, false, true]);
        // A question the person dismissed, and the turn ended there.
        assert_eq!(ended(&[Some(Working), Some(Blocked), Some(Done)]), [false, false, true]);
        assert_eq!(ended(&[Some(Working), Some(Error), Some(Done)]), [false, false, true]);
        // A question before any work (a trust prompt as it starts) is no turn, and its end none.
        assert_eq!(ended(&[Some(Blocked), Some(Done)]), [false, false]);
        assert_eq!(ended(&[Some(Blocked), Some(Idle), Some(Done)]), [false, false, false]);
        // Codex as it starts: working for a moment, idle again. No turn; and a "done" after
        // that ends none.
        assert_eq!(ended(&[Some(Idle), Some(Working), Some(Idle), Some(Done)]), [false, false, false, false]);
        // The report taken back in the middle: the turn is over, unreported.
        assert_eq!(ended(&[Some(Working), None, Some(Done)]), [false, false, false]);
        // Its end reported twice ends it once.
        assert_eq!(ended(&[Some(Working), Some(Done), Some(Done)]), [false, true, false]);
        let mut telling = Telling::new(Way::Typed { enter_after_ms: 50 }, 100, 0);
        for (state, in_turn) in
            [(Working, true), (Blocked, true), (Working, true), (Error, true), (Done, false), (Blocked, false)]
        {
            telling.status(1, Some(state));
            assert_eq!(telling.in_turn(), in_turn, "{state:?}");
        }
    }

    #[test]
    fn a_pane_is_at_rest_only_between_turns_with_nothing_being_told_and_the_person_away() {
        let mut t = Telling::new(TYPED, SETTLE, 0);
        // Not before its harness has reported idle, and stayed so for its settle time.
        assert!(!t.at_rest(1000));
        t.status(0, Some(Idle));
        assert!(!t.at_rest(300));
        assert!(t.at_rest(1000));
        // A line of the board's in its prompt, then sent: being told.
        t.line_typed(1000, 1);
        assert!(!t.at_rest(1200));
        t.enter_pressed(1300);
        assert!(!t.at_rest(1400));
        // A turn under way, through a question in the middle of it.
        t.status(1500, Some(Working));
        t.read();
        assert!(!t.at_rest(5000));
        t.status(5000, Some(Blocked));
        assert!(!t.at_rest(9000));
        t.status(9000, Some(Done));
        assert!(t.at_rest(10_000));
        // The person typing in its prompt, and a draft they left there.
        t.keys(10_000, b"half a thought");
        assert!(!t.at_rest(11_000));
        assert!(!t.at_rest(600_000));
    }

    #[test]
    fn a_line_is_typed_then_enter_after_the_pause_and_the_turn_is_the_end_of_it() {
        let mut t = idle(TYPED);
        // Not before the harness has stayed idle for its settle time.
        assert_eq!(t.next(300, Some(1), false), Step::Nothing);
        assert_eq!(t.next(1000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1000, 1);
        assert_eq!(t.next(1200, Some(1), false), Step::Nothing);
        assert_eq!(t.next(1300, Some(1), false), Step::PressEnter);
        t.enter_pressed(1300);
        assert_eq!(t.next(1400, Some(1), false), Step::Nothing);
        assert_eq!(t.held(1400, Some(1)), None);

        assert!(!t.status(1500, Some(Working)));
        t.read();
        assert!(t.status(9000, Some(Done)));
        assert_eq!(t.next(20_000, None, false), Step::Nothing);
        assert_eq!(t.held(20_000, None), None);
    }

    #[test]
    fn enter_is_not_pressed_into_a_question_that_opened_after_the_line_went_in() {
        let mut t = idle(TYPED);
        assert_eq!(t.next(1000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1000, 1);
        // The harness asks the person something in the 300 ms between line and Enter.
        t.status(1100, Some(Blocked));
        assert_eq!(t.next(1300, Some(1), false), Step::Nothing);
        assert_eq!(t.next(5000, Some(1), false), Step::Nothing);
        assert_eq!(t.held(5000, Some(1)), Some(Hold::Blocked));
        // Answered, and at rest again for its settle time: now the Enter.
        t.status(6000, Some(Idle));
        assert_eq!(t.next(6100, Some(1), false), Step::Nothing);
        assert_eq!(t.next(6500, Some(1), false), Step::PressEnter);
    }

    #[test]
    fn enter_is_not_pressed_after_the_person_typed_behind_the_boards_line() {
        let mut t = idle(TYPED);
        assert_eq!(t.next(1000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1000, 1);
        t.keys(1100, b"wait");
        assert_eq!(t.next(1300, Some(1), false), Step::Nothing);
        assert_eq!(t.next(60_000, Some(1), false), Step::Nothing);
        assert_eq!(t.held(60_000, Some(1)), Some(Hold::UnsentInput));
        // The person sends it all themselves; the turn that follows is the end of it.
        t.keys(61_000, b"\r");
        t.status(61_100, Some(Working));
        assert_eq!(t.held(61_200, Some(1)), Some(Hold::Working));
    }

    #[test]
    fn enter_is_pressed_again_only_as_often_as_the_board_does_whatever_arrives_meanwhile() {
        let mut t = idle(TYPED);
        t.next(1000, Some(1), false);
        t.line_typed(1000, 1);
        assert_eq!(t.next(1300, Some(1), false), Step::PressEnter);
        t.enter_pressed(1300);

        let mut presses = 0;
        let mut now = 1300;
        // A long while, with new messages arriving all the time.
        for round in 0..200 {
            now += 500;
            if t.next(now, Some(2 + round), false) == Step::PressEnter {
                presses += 1;
                t.enter_pressed(now);
            }
        }
        assert_eq!(presses, ENTER_AGAIN);
        // The line was never typed a second time, and the member says where it stands.
        assert_eq!(t.held(now, Some(999)), Some(Hold::ToldNotStarted));

        // The person looks, presses Enter, and it reads: everything starts afresh.
        t.status(now + 10, Some(Working));
        t.read();
        t.status(now + 5000, Some(Done));
        assert_eq!(t.next(now + 6000, Some(1000), false), Step::TypeLine { upto: 1000 });
    }

    #[test]
    fn a_message_that_arrives_behind_a_telling_is_told_after_it_and_not_on_top_of_it() {
        let mut t = idle(TYPED);
        assert_eq!(t.next(1000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1000, 1);
        // Message 2 arrives while the line for message 1 waits for its Enter.
        assert_eq!(t.next(1300, Some(2), false), Step::PressEnter);
        t.enter_pressed(1300);
        assert_eq!(t.next(1400, Some(2), false), Step::Nothing);
        // The turn reads message 1 only: message 2 came after its read.
        t.status(1500, Some(Working));
        t.read();
        t.status(8000, Some(Done));
        assert_eq!(t.next(8100, Some(2), false), Step::Nothing, "not settled yet");
        assert_eq!(t.next(8600, Some(2), false), Step::TypeLine { upto: 2 });
    }

    #[test]
    fn a_report_that_was_taken_back_holds_the_message_and_is_not_work() {
        let mut t = idle(TYPED);
        t.status(100, Some(Working));
        assert!(t.is_working());
        // The harness clears its report: what it does now is not known.
        assert!(!t.status(200, None));
        assert!(!t.is_working());
        assert_eq!(t.next(60_000, Some(1), false), Step::Nothing);
        assert_eq!(t.held(60_000, Some(1)), Some(Hold::Silent));
        t.status(61_000, Some(Idle));
        assert_eq!(t.next(62_000, Some(1), false), Step::TypeLine { upto: 1 });
    }

    #[test]
    fn a_draft_stays_a_draft_through_a_turn_nobody_pressed_enter_for() {
        let mut t = idle(TYPED);
        t.keys(100, b"half a thought");
        assert_eq!(t.next(60_000, Some(1), false), Step::Nothing);
        assert_eq!(t.held(60_000, Some(1)), Some(Hold::UnsentInput));
        // The harness starts a turn by itself (a background task that ended, a hook). Nobody
        // pressed Enter: what the person typed is in the prompt still, and the board's line
        // with its Enter would send it.
        t.status(60_100, Some(Working));
        t.status(70_000, Some(Done));
        assert_eq!(t.next(71_000, Some(1), false), Step::Nothing);
        assert_eq!(t.held(71_000, Some(1)), Some(Hold::UnsentInput));
        // The person sends it: that is the end of the draft.
        t.keys(80_000, b"\r");
        t.status(80_100, Some(Working));
        t.status(85_000, Some(Done));
        assert_eq!(t.next(80_000 + PERSON_QUIET_MS, Some(1), false), Step::TypeLine { upto: 1 });
    }

    #[test]
    fn the_persons_text_behind_the_boards_line_is_never_sent_by_the_board() {
        let mut t = idle(TYPED);
        assert_eq!(t.next(1000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1000, 1);
        // The person types behind the line: the Enter is held.
        t.keys(1100, b"delete the old");
        assert_eq!(t.next(1400, Some(1), false), Step::Nothing);
        assert_eq!(t.held(1400, Some(1)), Some(Hold::UnsentInput));
        // A turn the harness starts by itself: line and draft both stay in the prompt.
        t.status(2000, Some(Working));
        t.status(6000, Some(Done));
        let later = 1100 + PERSON_QUIET_MS + 1;
        assert_eq!(t.next(later, Some(1), false), Step::Nothing);
        assert_eq!(t.held(later, Some(1)), Some(Hold::UnsentInput));
    }

    #[test]
    fn a_read_in_a_turn_nobody_pressed_enter_for_does_not_put_a_second_line_on_top() {
        // The line stays in the prompt through a turn the harness started by itself, and the
        // agent reads its inbox in that turn. The line is in the prompt still: what the next
        // message needs is its Enter, not a second line.
        let mut t = idle(TYPED);
        assert_eq!(t.next(1000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1000, 1);
        t.status(1100, Some(Working));
        t.read();
        t.status(3000, Some(Done));
        assert_eq!(t.next(4000, Some(2), false), Step::PressEnter);
    }

    #[test]
    fn the_board_keeps_its_hands_off_a_pane_the_person_is_typing_in() {
        let mut t = idle(TYPED);
        // The person moves about in the pane with the arrow keys: nothing is left in the
        // prompt, and whatever they are looking at reports nothing.
        t.keys(6000, b"\x1b[B");
        assert_eq!(t.next(7000, Some(1), false), Step::Nothing);
        assert_eq!(t.held(7000, Some(1)), Some(Hold::PersonAtIt));
        assert_eq!(t.next(6000 + PERSON_QUIET_MS, Some(1), false), Step::TypeLine { upto: 1 });
    }

    #[test]
    fn a_screen_the_person_opened_with_a_command_is_not_typed_into() {
        // The person runs a command of the harness's own (a session list, a model list, its
        // settings) and looks away. The screen it opened reports nothing, and a line typed
        // there, with its Enter, would pick whatever the list offers.
        let mut t = idle(TYPED);
        t.keys(5000, b"/resume");
        t.keys(5000, b"\r");
        let later = 5000 + PERSON_QUIET_MS;
        assert_eq!(t.next(later, Some(1), false), Step::Nothing);
        assert_eq!(t.held(later, Some(1)), Some(Hold::ScreenOpen));
        // Moving about in it and picking with Enter do not say it is closed.
        t.keys(later + 100, b"\x1b[B");
        t.keys(later + 200, b"\r");
        assert_eq!(t.next(later + 600_000, Some(1), false), Step::Nothing);
        assert_eq!(t.held(later + 600_000, Some(1)), Some(Hold::ScreenOpen));
        // Esc closes it; after the person's ten seconds the line goes in.
        t.keys(700_000, b"\x1b");
        assert_eq!(t.next(700_100, Some(1), false), Step::Nothing);
        assert_eq!(t.next(700_000 + PERSON_QUIET_MS, Some(1), false), Step::TypeLine { upto: 1 });

        // A command that starts a turn has opened no screen: the turn says so.
        let mut t = idle(TYPED);
        t.keys(5000, b"/compact");
        t.keys(5000, b"\r");
        t.status(5100, Some(Working));
        t.status(9000, Some(Done));
        assert_eq!(t.next(5000 + PERSON_QUIET_MS, Some(1), false), Step::TypeLine { upto: 1 });

        // An ordinary message is not a command, whatever is inside it.
        let mut t = idle(TYPED);
        t.keys(5000, b"see src/main.rs");
        t.keys(5000, b"\r");
        assert_eq!(t.next(5000 + PERSON_QUIET_MS, Some(1), false), Step::TypeLine { upto: 1 });
    }

    #[test]
    fn a_turn_the_harness_starts_by_itself_between_line_and_enter_does_not_get_a_second_line() {
        // A background task that ended, a hook, or Codex's start-up moment of work when it
        // comes later than its settle time: no Enter was pressed, by the board or by the
        // person, so the line is in the prompt still. What the pane is owed is its Enter.
        let mut t = idle(TYPED);
        assert_eq!(t.next(1000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1000, 1);
        t.status(1100, Some(Working));
        t.status(3000, Some(Done));
        assert_eq!(t.next(4000, Some(1), false), Step::PressEnter);

        // When the person pressed Enter on it, the line went with that turn.
        let mut t = idle(TYPED);
        t.next(1000, Some(1), false);
        t.line_typed(1000, 1);
        t.keys(1100, b"\r");
        t.status(1200, Some(Working));
        t.read();
        t.status(3000, Some(Done));
        assert_eq!(t.next(60_000, None, false), Step::Nothing);
    }

    #[test]
    fn a_file_that_is_never_taken_is_shown_as_held() {
        // The harness's extension never takes the file: it did not load, or the harness is
        // in a screen where it is never idle. The member says so.
        let mut t = idle(Way::File);
        assert_eq!(t.next(1000, Some(1), false), Step::HandIn { upto: 1 });
        t.handed_in(1000, 1);
        assert_eq!(t.next(1000 + DOOR_GRACE_MS - 1, Some(1), true), Step::Nothing);
        assert_eq!(t.held(1000 + DOOR_GRACE_MS - 1, Some(1)), None);
        assert_eq!(t.next(600_000, Some(2), true), Step::Nothing);
        assert_eq!(t.held(600_000, Some(2)), Some(Hold::DoorNotTaken));
        // Taken after all: no longer held for that.
        assert_eq!(t.next(600_100, Some(2), false), Step::HandIn { upto: 2 });
        assert_eq!(t.held(600_100, Some(2)), None);
    }

    #[test]
    fn the_persons_hand_in_the_pane_ends_told_not_started() {
        // Enter was pressed as often as the board does and no turn started. The person looks
        // and closes what was in the way, which starts no turn either. The member is told
        // afresh once they have left it alone.
        let mut t = idle(TYPED);
        t.next(1000, Some(1), false);
        t.line_typed(1000, 1);
        t.next(1300, Some(1), false);
        t.enter_pressed(1300);
        let mut now = 1300;
        for _ in 0..10 {
            now += TYPED_GRACE_MS;
            if t.next(now, Some(1), false) == Step::PressEnter {
                t.enter_pressed(now);
            }
        }
        assert_eq!(t.held(now, Some(1)), Some(Hold::ToldNotStarted));
        t.keys(now + 1, b"\x1b");
        let later = now + 1 + PERSON_QUIET_MS;
        assert_eq!(t.next(later, Some(1), false), Step::TypeLine { upto: 1 });
    }

    #[test]
    fn each_new_message_is_told_once_more_when_it_is_not_read() {
        let mut t = idle(TYPED);
        // One telling that starts a turn in which nothing is read.
        let told = |t: &mut Telling, at: u64, newest: i64| -> bool {
            let Step::TypeLine { upto } = t.next(at, Some(newest), false) else {
                return false;
            };
            t.line_typed(at, upto);
            assert_eq!(t.next(at + 300, Some(newest), false), Step::PressEnter);
            t.enter_pressed(at + 300);
            t.status(at + 400, Some(Working));
            t.status(at + 2000, Some(Done));
            true
        };
        assert!(told(&mut t, 1000, 1));
        assert!(told(&mut t, 5000, 1), "once more");
        assert!(!told(&mut t, 9000, 1), "and no more than that");
        // A second message is told, and once more too.
        assert!(told(&mut t, 13_000, 2));
        assert!(told(&mut t, 17_000, 2), "the second telling was spent on the first message");
        assert!(!told(&mut t, 21_000, 2));
        assert_eq!(t.held(21_000, Some(2)), Some(Hold::ToldNotRead));
    }

    #[test]
    fn a_member_is_told_of_each_message_as_it_comes_to_the_head_whatever_its_number() {
        // Told of one, the turn starts, and it reads: one message, as a member does.
        let turn = |t: &mut Telling, at: u64, next: i64, reads: bool| -> bool {
            let Step::TypeLine { upto } = t.next(at, Some(next), false) else {
                return false;
            };
            assert_eq!(upto, next);
            t.line_typed(at, upto);
            assert_eq!(t.next(at + 300, Some(next), false), Step::PressEnter);
            t.enter_pressed(at + 300);
            t.status(at + 400, Some(Working));
            if reads {
                t.read();
            }
            t.status(at + 2000, Some(Done));
            true
        };
        let mut t = idle(TYPED);
        // The person's line (9) went ahead of a result (5): it is brought first. Then the
        // result comes to the head, with a lower number than what was told last.
        assert!(turn(&mut t, 1000, 9, true));
        assert!(turn(&mut t, 5000, 5, true), "the one behind is told when it comes to the head");
        assert!(turn(&mut t, 9000, 6, true));
        assert_eq!(t.next(13_000, None, false), Step::Nothing);

        // One that is not read is told once more, and no more: what arrives behind it
        // does not make it the head again, and by itself changes nothing.
        let mut t = idle(TYPED);
        assert!(turn(&mut t, 1000, 5, false));
        assert!(turn(&mut t, 5000, 5, false), "once more");
        assert!(!turn(&mut t, 9000, 5, false));
        assert_eq!(t.held(9000, Some(5)), Some(Hold::ToldNotRead));
        // Somebody writes to the member: a new reason to tell it, of the same head, and
        // once more.
        t.more_arrived();
        assert!(turn(&mut t, 13_000, 5, false));
        assert!(turn(&mut t, 17_000, 5, false));
        assert!(!turn(&mut t, 21_000, 5, false));

        // More arriving leaves a telling under way as it is: no second line on top.
        let mut t = idle(TYPED);
        assert_eq!(t.next(1000, Some(5), false), Step::TypeLine { upto: 5 });
        t.line_typed(1000, 5);
        t.more_arrived();
        assert_eq!(t.next(1300, Some(5), false), Step::PressEnter);
    }

    #[test]
    fn a_file_door_hands_in_once_and_waits_for_the_file_to_be_taken() {
        let mut t = idle(Way::File);
        assert_eq!(t.next(1000, Some(1), false), Step::HandIn { upto: 1 });
        t.handed_in(1000, 1);
        // Not taken yet: nothing more, however long it takes.
        assert_eq!(t.next(60_000, Some(1), true), Step::Nothing);
        assert_eq!(t.next(60_000, Some(2), true), Step::Nothing);
        // Taken, and the turn starts.
        t.status(60_100, Some(Working));
        t.read();
        t.status(70_000, Some(Done));
        assert_eq!(t.next(71_000, None, false), Step::Nothing);
    }

    #[test]
    fn a_line_that_was_told_and_not_read_is_told_once_more_and_then_shown() {
        // The door's file was taken and nothing came of it: the hand-in failed inside the
        // harness. No turn started.
        let mut t = idle(Way::File);
        assert_eq!(t.next(1000, Some(1), false), Step::HandIn { upto: 1 });
        t.handed_in(1000, 1);
        assert_eq!(t.next(1000 + DOOR_GRACE_MS - 1, Some(1), false), Step::Nothing);
        assert_eq!(t.next(1000 + DOOR_GRACE_MS, Some(1), false), Step::HandIn { upto: 1 });
        t.handed_in(11_000, 1);
        // Once more was all: now it is shown, and nothing is handed in a third time.
        assert_eq!(t.next(40_000, Some(1), false), Step::Nothing);
        assert_eq!(t.held(40_000, Some(1)), Some(Hold::ToldNotRead));

        // The same for an agent that took its line, ran a turn, and did not read.
        let mut t = idle(TYPED);
        t.next(1000, Some(1), false);
        t.line_typed(1000, 1);
        t.next(1300, Some(1), false);
        t.enter_pressed(1300);
        t.status(1400, Some(Working));
        t.status(5000, Some(Done));
        assert_eq!(t.next(5600, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(5600, 1);
        t.next(5900, Some(1), false);
        t.enter_pressed(5900);
        t.status(6000, Some(Working));
        t.status(9000, Some(Done));
        assert_eq!(t.next(20_000, Some(1), false), Step::Nothing);
        assert_eq!(t.held(20_000, Some(1)), Some(Hold::ToldNotRead));
        // A new message is a new reason to tell it.
        assert_eq!(t.next(20_000, Some(2), false), Step::TypeLine { upto: 2 });
    }

    #[test]
    fn a_command_door_is_typed_until_the_session_is_known_and_after_it_fails() {
        let way = Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 };
        let mut t = idle(way);
        assert_eq!(t.next(1000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1000, 1);
        t.next(1300, Some(1), false);
        t.enter_pressed(1300);
        t.status(1400, Some(Working));
        // The agent's first call names its session.
        t.session("thread-1");
        t.read();
        t.status(5000, Some(Done));

        // From then on the harness's own command hands the line in.
        let run = Step::Run { session: "thread-1".to_owned(), upto: 2 };
        assert_eq!(t.next(6000, Some(2), false), run);
        t.handed_in(6000, 2);
        // Codex takes several seconds to pick a queued message up: not told again meanwhile.
        assert_eq!(t.next(20_000, Some(2), false), Step::Nothing);
        t.status(21_000, Some(Working));
        t.read();
        t.status(25_000, Some(Done));

        // A command that fails is not tried over and over: the line is typed.
        assert_eq!(t.next(26_000, Some(3), false), Step::Run { session: "thread-1".to_owned(), upto: 3 });
        t.failed();
        assert_eq!(t.next(26_100, Some(3), false), Step::TypeLine { upto: 3 });
        assert_eq!(t.next(26_200, Some(3), false), Step::TypeLine { upto: 3 });
    }

    #[test]
    fn a_command_that_hangs_is_waited_for_once_and_not_run_for_every_message() {
        let way = Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 };
        let mut t = idle(way);
        t.session("thread-1");
        assert!(matches!(t.next(1000, Some(1), false), Step::Run { .. }));
        // Stopped at its limit: it may have handed the line in, so nothing is typed on top.
        t.handed_in_unsure(6000, 1);
        assert_eq!(t.next(35_999, Some(1), false), Step::Nothing);
        // No turn followed: it did not. The line is typed, and so is the next message's.
        assert_eq!(t.next(36_000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(36_000, 1);
        t.next(36_300, Some(1), false);
        t.enter_pressed(36_300);
        t.status(36_400, Some(Working));
        t.read();
        t.status(40_000, Some(Done));
        assert_eq!(t.next(100_000, Some(2), false), Step::TypeLine { upto: 2 });

        // One that was stopped at its limit and did start a turn had handed it in: the
        // command is used again.
        let mut t = idle(way);
        t.session("thread-1");
        assert!(matches!(t.next(1000, Some(1), false), Step::Run { .. }));
        t.handed_in_unsure(6000, 1);
        t.status(7000, Some(Working));
        t.read();
        t.status(9000, Some(Done));
        assert!(matches!(t.next(20_000, Some(2), false), Step::Run { .. }));
    }

    #[test]
    fn a_queued_line_that_started_no_turn_is_typed_the_second_time() {
        let way = Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 };
        let mut t = idle(way);
        t.session("thread-1");
        assert!(matches!(t.next(1000, Some(1), false), Step::Run { .. }));
        t.handed_in(1000, 1);
        // The person has started a new session in that pane since: the queue went to the
        // old one, and nothing happens here.
        assert_eq!(t.next(30_999, Some(1), false), Step::Nothing);
        assert_eq!(t.next(31_000, Some(1), false), Step::TypeLine { upto: 1 });
    }

    #[test]
    fn a_key_that_answers_the_harnesss_own_question_is_not_a_draft() {
        // In the middle of a turn the harness asks whether it may run a command, and the
        // person answers with the question's own key (Codex: y; Claude Code: 1). The key went
        // to the question, never to the prompt: the turn goes on and ends, and the prompt is
        // as empty as it was.
        let codex = Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 };
        for answer in [&b"y"[..], &b"1"[..], &b"no, use the other file"[..]] {
            let mut t = idle(codex);
            t.status(1000, Some(Working));
            t.status(2000, Some(Blocked));
            t.keys(3000, answer);
            t.status(3100, Some(Working));
            t.status(9000, Some(Done));
            let later = 3000 + PERSON_QUIET_MS + 1;
            assert_eq!(t.held(later, Some(1)), None, "answered with {answer:?}");
            assert_eq!(t.next(later, Some(1), false), Step::TypeLine { upto: 1 });
        }
        // The person is still left alone for their ten seconds after such a key.
        let mut t = idle(TYPED);
        t.status(1000, Some(Working));
        t.status(2000, Some(Blocked));
        t.keys(3000, b"y");
        t.status(3100, Some(Working));
        t.status(4000, Some(Done));
        assert_eq!(t.held(5000, Some(1)), Some(Hold::PersonAtIt));
    }

    #[test]
    fn what_was_a_draft_before_the_question_opened_is_a_draft_after_it() {
        // Half a thought in the prompt, then a turn the harness starts by itself asks a
        // question, and the person answers it with its key. The half thought is still there.
        let mut t = idle(TYPED);
        t.keys(100, b"half a thought");
        t.status(1000, Some(Working));
        t.status(2000, Some(Blocked));
        t.keys(3000, b"y");
        t.status(3100, Some(Working));
        t.status(9000, Some(Done));
        let later = 3000 + PERSON_QUIET_MS + 1;
        assert_eq!(t.held(later, Some(1)), Some(Hold::UnsentInput));
        assert_eq!(t.next(later, Some(1), false), Step::Nothing);
    }

    #[test]
    fn enter_that_answers_a_question_is_not_the_enter_for_the_boards_line() {
        // The board's line is in the prompt when a turn the harness starts by itself asks a
        // question. The person answers it with Enter (the first choice). That Enter went to
        // the question: the line is in the prompt still, and gets its own Enter, not a
        // second line on top of it.
        let mut t = idle(TYPED);
        assert_eq!(t.next(1000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1000, 1);
        t.status(1100, Some(Working));
        t.status(1200, Some(Blocked));
        t.keys(2000, b"\r");
        t.status(2100, Some(Working));
        t.status(5000, Some(Done));
        let later = 2000 + PERSON_QUIET_MS + 1;
        assert_eq!(t.next(later, Some(1), false), Step::PressEnter);
    }

    #[test]
    fn a_paste_cut_by_the_question_does_not_leave_the_draft_in_a_paste_for_good() {
        // A paste into the prompt that a question interrupts: its start went to the prompt,
        // its end to the question. The draft must not believe a paste is open for good: an
        // Enter would then count as a new line in it, and the way out the reason gives
        // would never work.
        let mut t = idle(TYPED);
        t.status(1000, Some(Working));
        t.keys(2000, b"\x1b[200~some pasted text");
        t.status(2001, Some(Blocked));
        t.keys(2002, b"\x1b[201~");
        t.status(3000, Some(Working));
        t.status(9000, Some(Done));
        let later = 9000 + PERSON_QUIET_MS + 1;
        assert_eq!(t.held(later, Some(1)), Some(Hold::UnsentInput));
        // The person sends what is in the prompt.
        t.keys(20_000, b"\r");
        let later = 20_000 + PERSON_QUIET_MS + 1;
        assert_eq!(t.held(later, Some(1)), None, "held for unsent text that Enter cannot clear");
    }

    #[test]
    fn a_paste_after_esc_is_a_draft_whatever_the_esc_was_for() {
        // Esc answers a question ("No"), or stops a turn. The next thing the person does in
        // that terminal is paste a block whose lines end in line ends, and leave it there to
        // write more. The Esc was a key by itself: it does not swallow the beginning of the
        // paste, and the line ends in the paste send nothing.
        let paste = b"\x1b[200~error: build failed\rat src/main.rs:12\r\x1b[201~";
        for asked in [true, false] {
            let mut t = idle(TYPED);
            t.status(1000, Some(Working));
            if asked {
                t.status(2000, Some(Blocked));
            }
            t.keys(3000, b"\x1b");
            t.status(3030, Some(Done));
            t.keys(5000, paste);
            let later = 5000 + PERSON_QUIET_MS + 1;
            assert_eq!(t.held(later, Some(1)), Some(Hold::UnsentInput), "asked: {asked}");
            assert_eq!(t.next(later, Some(1), false), Step::Nothing, "the paste would be sent");
        }
    }

    #[test]
    fn a_short_reply_typed_after_esc_is_a_draft() {
        // The first key after an Esc is not taken for the rest of a sequence: "OK" typed
        // after Esc is two characters in the prompt.
        for reply in [&b"ok"[..], &b"OK"[..], &b"y"[..]] {
            let mut t = idle(TYPED);
            t.status(1000, Some(Working));
            t.status(2000, Some(Blocked));
            t.keys(3000, b"\x1b");
            t.status(3030, Some(Done));
            for (i, key) in reply.iter().enumerate() {
                t.keys(5000 + i as u64 * 100, std::slice::from_ref(key));
            }
            let later = 6000 + PERSON_QUIET_MS;
            assert_eq!(t.held(later, Some(1)), Some(Hold::UnsentInput), "{:?}", String::from_utf8_lossy(reply));
        }
    }

    #[test]
    fn a_block_pasted_without_brackets_is_a_draft_and_is_never_sent_by_the_board() {
        // A terminal that had not learnt the harness wants pastes in brackets sends a pasted
        // block as it is, its lines ended by line ends. Those are not Enter.
        let mut t = idle(TYPED);
        t.keys(1000, b"error: build failed\rat src/main.rs:12\r");
        let later = 1000 + PERSON_QUIET_MS + 1;
        assert_eq!(t.held(later, Some(1)), Some(Hold::UnsentInput));
        assert_eq!(t.next(later, Some(1), false), Step::Nothing, "the board would send the paste");
    }

    #[test]
    fn a_read_ends_the_doubt_about_a_command_stopped_at_its_limit() {
        // `unsure` says a command was stopped before it was known to have handed the line
        // in. The agent read: it was handed in. A watcher that saw only the end of that turn
        // must not leave the doubt standing for the next hand-in to be judged by.
        let codex = Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 };
        let mut t = idle(codex);
        t.session("thread-1");
        assert!(matches!(t.next(1000, Some(1), false), Step::Run { .. }));
        t.handed_in_unsure(6000, 1);
        t.read();
        t.status(9000, Some(Done));
        assert!(matches!(t.next(20_000, Some(2), false), Step::Run { .. }));
        t.handed_in(20_100, 2);
        // Codex is slow to pick this one up; the wait runs out and the line is typed.
        assert_eq!(t.next(50_100, Some(2), false), Step::TypeLine { upto: 2 });
        t.line_typed(50_100, 2);
        t.enter_pressed(50_400);
        t.status(50_500, Some(Working));
        t.read();
        t.status(55_000, Some(Done));
        // The command ended well every time it was run: it is still used.
        assert!(
            matches!(t.next(100_000, Some(3), false), Step::Run { .. }),
            "switched off by a doubt a read had ended"
        );
    }

    #[test]
    fn nothing_is_typed_into_a_pane_that_never_reported_idle() {
        let mut t = Telling::new(TYPED, SETTLE, 0);
        assert_eq!(t.next(60_000, Some(1), false), Step::Nothing);
        assert_eq!(t.held(60_000, Some(1)), Some(Hold::Starting));
        t.status(100, Some(Blocked));
        assert_eq!(t.next(60_000, Some(1), false), Step::Nothing);
        assert_eq!(t.held(60_000, Some(1)), Some(Hold::Starting));
        // An error before the harness has ever reported idle stays held at startup even once it stands.
        t.status(200, Some(ProgramState::Error));
        t.error_stood(true);
        assert_eq!(t.next(60_000, Some(1), false), Step::Nothing);
        assert_eq!(t.held(60_000, Some(1)), Some(Hold::Starting));
    }

    #[test]
    fn a_new_message_reaches_a_pane_whose_earlier_turn_ended_in_a_standing_error() {
        // Devin stays in `error` at its prompt after an empty response until the next message is
        // sent. Once the error has stood, the turn it was in is over and a new message (such as a
        // reopened feature) is typed and sent; a message whose own turn errored without being read
        // is not retried on its own.
        use ProgramState::Error;
        let mut t = idle(TYPED);
        assert_eq!(t.next(1000, Some(4), false), Step::TypeLine { upto: 4 });
        t.line_typed(1000, 4);
        assert_eq!(t.next(1300, Some(4), false), Step::PressEnter);
        t.enter_pressed(1300);
        t.status(1400, Some(Working));
        t.read();
        // Turn ends in `error` after reading m-4.
        assert!(!t.status(5000, Some(Error)));
        assert!(t.in_turn());
        assert!(!t.at_rest(6000));
        // Before the error has stood, a new message waits (the harness may still retry).
        assert_eq!(t.next(6000, Some(6), false), Step::Nothing);
        assert_eq!(t.held(6000, Some(6)), Some(Hold::Errored));
        // Once the error stands, the turn is over, the pane is at rest, and m-6 is told.
        assert!(t.error_stood(true));
        assert!(!t.in_turn());
        assert!(t.at_rest(7500));
        assert_eq!(t.held(7500, Some(6)), None);
        assert_eq!(t.next(7500, Some(6), false), Step::TypeLine { upto: 6 });
        t.line_typed(7500, 6);
        assert_eq!(t.next(7800, Some(6), false), Step::PressEnter);
        t.enter_pressed(7800);
        // The harness accepts the line and begins a fresh turn.
        assert!(!t.status(8000, Some(Working)));
        assert!(t.in_turn());
        t.read();
        assert!(t.status(12_000, Some(Done)));
        assert!(!t.in_turn());

        // Same message whose turn errored BEFORE reading: not retried on its own, held as errored,
        // until whoever leads the member writes to it.
        let mut t = idle(TYPED);
        assert_eq!(t.next(1000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1000, 1);
        t.enter_pressed(1300);
        t.status(1400, Some(Working));
        t.status(2000, Some(Error));
        assert!(t.error_stood(true));
        assert_eq!(t.next(5000, Some(1), false), Step::Nothing);
        assert_eq!(t.held(5000, Some(1)), Some(Hold::Errored));
        t.more_arrived();
        assert_eq!(t.next(5100, Some(1), false), Step::TypeLine { upto: 1 });

        // A standing provider refusal (quota/credit): the turn is over and the pane is at rest
        // (so Switch does not wait), but an already-queued message waits until whoever leads it
        // writes to it.
        let mut t = idle(TYPED);
        t.status(1000, Some(Working));
        t.read();
        t.status(2000, Some(Error));
        assert!(t.error_stood(false));
        assert!(!t.in_turn());
        assert!(t.at_rest(5000));
        assert_eq!(t.next(5000, Some(2), false), Step::Nothing);
        assert_eq!(t.held(5000, Some(2)), Some(Hold::Errored));
        t.more_arrived();
        assert_eq!(t.next(5100, Some(2), false), Step::TypeLine { upto: 2 });
    }
}
