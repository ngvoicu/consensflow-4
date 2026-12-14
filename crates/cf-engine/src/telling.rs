//! Telling one member's pane that it has something to read, from the first key to the receipt.
//!
//! Everything that decides is here, and nothing here touches a terminal, a file or a clock:
//! the host says what happened and what time it is, asks what to do next, does it, and says
//! that it did. So each rule is a test with no terminal and no waiting.
//!
//! The receipt is the agent's own inbox read. Until then a telling is under way, and the
//! pane is not told a second time on top of it.

use cf_proto::ProgramState;

use crate::delivery::{may_point, turn_ended, GaveUp, Hold, PaneFacts};
use crate::unsent::UnsentInput;

/// How long a pane that was handed its line by a file has to start a turn.
pub const DOOR_GRACE_MS: u64 = 10_000;
/// How long a harness has to start a turn after Enter. All six report work within a second
/// or two once they have had a turn; one that has not by now did not take the Enter. A first
/// turn may take longer where the harness says so ([`Telling::with_first_turn_within_ms`]).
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
    /// Reserve with [`Telling::file_write_started`], then report [`Telling::file_write_ended`].
    HandIn {
        upto: i64,
    },
    /// Run the harness's own command for this session. Report [`Telling::command_started`]
    /// and [`Telling::command_ended`], or [`Telling::failed`] if it could not be started.
    Run {
        session: String,
        upto: i64,
    },
}

/// Explicit state machine for one delivery attempt (`ARCH-26`), making invalid flag
/// combinations (such as `not_started` during `LineInPrompt` or stale `person_entered`
/// after submission) unrepresentable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum DeliveryPhase {
    /// No telling attempt is currently in flight.
    #[default]
    Idle,
    /// The board's line is in the prompt; Enter has not yet been pressed by the board.
    /// `person_entered` records whether the person pressed Enter (plain `\r` or Kitty
    /// `\x1b[13u`/`\x1b[13;1u`, never inside paste) after the line went in.
    LineInPrompt { upto: i64, at_ms: u64, person_entered: bool },
    /// Enter was pressed `attempts` times, the last at `at_ms` and the first at `first_at_ms`;
    /// waiting `TYPED_GRACE_MS` for a turn to start (a first turn: up to `first_turn_within_ms`
    /// after the first Enter).
    Entered { upto: i64, at_ms: u64, first_at_ms: u64, attempts: u32 },
    /// Reserved while the host writes the file. Only a successful rename spends an attempt.
    WritingFile { upto: i64, at_ms: u64 },
    /// Handed in via a file or command door; waiting `grace_ms` for a turn to start.
    HandedIn { upto: i64, at_ms: u64, grace_ms: u64, unsure: bool, stuck: bool },
    /// Exhausted Enter retries with no turn started; waiting for person intervention.
    NotStarted,
}

/// Whether these keys close a screen the person opened in a harness: Esc alone, as a key or
/// as a terminal that reports keys sends it, or Ctrl+C alone. Moving about in a list and
/// picking from it with Enter do not: some screens stay open after it.
fn closes_a_screen(bytes: &[u8]) -> bool {
    matches!(bytes, b"\x1b" | b"\x1b\x1b" | b"\x1b[27u" | b"\x03")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Telling {
    way: Way,
    settle_ms: u64,
    idle_seen: bool,
    /// A turn of the agent's is under way: it began when work was reported after idle,
    /// done or nothing, and goes on through a question the harness asks in the middle of it
    /// (it waits, then works again) and through an error it reports.
    in_turn: bool,
    /// The turn under way began with what the board told the pane: its line was entered, or
    /// handed in (or being handed in). Not a turn the person or the harness began with nothing
    /// of the board's in hand. Decided as the turn begins.
    turn_took_telling: bool,
    state: Option<ProgramState>,
    changed_at_ms: u64,
    draft: UnsentInput,
    keys_at_ms: Option<u64>,
    session: Option<String>,
    /// Current phase of the delivery attempt (`ARCH-26`).
    phase: DeliveryPhase,
    /// Identifies a line in this prompt. A replacement line or session invalidates it.
    prompt_revision: u64,
    /// The line may have been edited or partially written. Only the person may finish it.
    prompt_held: bool,
    /// The message this pane was last told of: the one its member is to be brought. What a
    /// pane was told is known here and nowhere else: it ends with the pane.
    told_upto: Option<i64>,
    /// How often the pane was told again of messages it had been told of and did not read.
    told_again: u32,
    /// The one running command still awaiting a receipt in this session.
    /// A status report can belong to the previous turn and leaves this intact.
    pending_command: Option<i64>,
    command_failed: bool,
    /// The person ran a command of the harness's own, and nothing has said since that the
    /// screen it may have opened is closed.
    screen_open: bool,
    /// The harness's error has stood (not a retry in the middle of a turn, and the host's
    /// look at it is done): `Some(true)` when the pane may be told of a new message (a harness
    /// such as Devin stays in `error` at its prompt until the next message is sent);
    /// `Some(false)` when its provider refused the turn for quota or credit, until whoever
    /// leads the member writes to it.
    error_stood: Option<bool>,
    /// How long after the board's first Enter a pane that has had no turn yet may take to
    /// begin one (`0`: no longer than later turns). See [`Telling::with_first_turn_within_ms`].
    first_turn_within_ms: u64,
    /// The harness has reported work since the pane started: its first turn has begun.
    turn_seen: bool,
}

impl Telling {
    pub fn new(way: Way, settle_ms: u64, now_ms: u64) -> Self {
        Self {
            way,
            settle_ms,
            idle_seen: false,
            in_turn: false,
            turn_took_telling: false,
            state: None,
            changed_at_ms: now_ms,
            draft: UnsentInput::default(),
            keys_at_ms: None,
            session: None,
            phase: DeliveryPhase::Idle,
            prompt_revision: 0,
            prompt_held: false,
            told_upto: None,
            told_again: 0,
            pending_command: None,
            command_failed: false,
            screen_open: false,
            error_stood: None,
            first_turn_within_ms: 0,
            turn_seen: false,
        }
    }

    /// How long after the board's first Enter a pane that has had no turn yet may take to
    /// begin one, before it is taken to have not started (`0`, the default: no longer than
    /// later turns). Codex 0.177.x reports idle while its thread is still starting, keeps the
    /// line typed meanwhile and runs it once the thread is up: inside this while, nothing more
    /// is typed or pressed, and the member is shown as starting, not as stuck.
    pub fn with_first_turn_within_ms(mut self, ms: u64) -> Self {
        self.first_turn_within_ms = ms;
        self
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
        // Something of the board's was entered or handed in, and no turn has taken it yet.
        let told_not_taken = self.phase != DeliveryPhase::Idle && !self.line_waits_for_enter();
        match state {
            Some(ProgramState::Idle | ProgramState::Done) => self.idle_seen = true,
            Some(ProgramState::Working) => {
                self.turn_seen = true;
                // A turn began, and what was sent went with it. A line of the board's that
                // nobody pressed Enter on was not sent: the harness started this turn by
                // itself (a background task that ended, a hook, Codex's moment of work as it
                // starts), and the line is in the prompt still, owed its Enter.
                // A report during a file write can belong to the previous turn.
                if !self.line_waits_for_enter() && !matches!(self.phase, DeliveryPhase::WritingFile { .. }) {
                    self.phase = DeliveryPhase::Idle;
                }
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
        if self.in_turn && !was_in_turn {
            self.turn_took_telling = told_not_taken;
        }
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
            && !self.prompt_held
            && !self.in_turn
            && matches!(self.phase, DeliveryPhase::Idle | DeliveryPhase::NotStarted)
            && self.may_write_with(now_ms, self.error_stood.is_some()).is_ok()
    }

    /// Keys the person typed into the pane.
    pub fn keys(&mut self, now_ms: u64, bytes: &[u8]) {
        self.keys_at_ms = Some(now_ms);
        // While the harness reports a question of its own (may it run this, which of these,
        // sign in), the keys go to the question and not to the prompt: the key that answers
        // it is no draft, and an Enter there is not the Enter for a line in the prompt.
        // A held board line may have no tracked text. Only a standalone Ctrl+C
        // outside a paste or escape sequence clears it. The parser accepts a lone
        // CR in precisely those states, even after a completed CSI with parameters.
        // Query a copy so no Enter is recorded on the real draft.
        let blocked = self.state == Some(ProgramState::Blocked);
        let cleared = self.prompt_held && !blocked && bytes == b"\x03" && {
            let mut probe = self.draft.clone();
            probe.feed(b"\r");
            probe.take_enter_sent()
        };
        let enter_sent = if blocked {
            self.draft.feed_elsewhere(bytes);
            false
        } else {
            self.draft.feed(bytes);
            // Recognizes both plain `\r` and Kitty `\x1b[13u`/`\x1b[13;1u`, and ignores
            // `\r` inside bracketed or multi-byte pastes (`ARCH-26`).
            self.draft.take_enter_sent()
        };
        if self.prompt_held && (enter_sent || cleared) {
            self.prompt_held = false;
            if self.line_waits_for_enter() {
                self.phase = DeliveryPhase::Idle;
            }
        }
        if enter_sent {
            if let DeliveryPhase::LineInPrompt { person_entered, at_ms, .. } = &mut self.phase {
                *person_entered = true;
                *at_ms = now_ms;
            }
        }
        if self.draft.take_command_sent() {
            self.screen_open = true;
        } else if closes_a_screen(bytes) {
            self.screen_open = false;
        }
        if self.phase == DeliveryPhase::NotStarted {
            // The person has had a hand in the pane: whatever kept the line from starting a
            // turn, they have seen it. The pane is told afresh once they leave it alone.
            self.phase = DeliveryPhase::Idle;
            self.told_upto = None;
            self.told_again = 0;
        }
    }

    /// Reopen the missed-read budget without dropping any in-flight delivery or refusal.
    pub fn link_restored(&mut self) {
        self.told_again = 0;
        if self.phase == DeliveryPhase::Idle {
            self.told_upto = None;
        }
    }

    /// The head and number of repeat tellings already charged to it.
    pub fn told(&self) -> (Option<i64>, u32) {
        (self.told_upto, self.told_again)
    }

    /// Something more was written to the member. That is a new reason to tell it of what it
    /// is to be brought next, and once more: a member that was told and did not read gets
    /// another try when somebody writes to it. A telling under way is left as it is, and
    /// so is one that waits on the person (no turn began; its harness did not take it).
    pub fn more_arrived(&mut self) {
        if self.phase == DeliveryPhase::Idle {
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
            self.prompt_revision = self.prompt_revision.wrapping_add(1);
            // Another session than the one known: the person's command that began it (`/clear`,
            // `/new` typed in the pane, which reports no work and no idle again) opened no
            // screen that stays.
            if self.session.is_some() {
                self.screen_open = false;
                if matches!(self.phase, DeliveryPhase::WritingFile { .. }) {
                    self.phase = DeliveryPhase::Idle;
                }
            }
            self.session = Some(session.to_owned());
            self.pending_command = None;
            // A new session of the same harness: its own command is worth one more try.
            self.command_failed = false;
        }
    }

    /// The pane left the session it was in for `session`, another of the same harness
    /// (`/clear`, `/new`, `/resume`, `/fork` typed in it), whether or not one was known before:
    /// the command that did it opened no screen that stays, and what the pane was told in the
    /// session it left is no telling of the new one's, which is told afresh. A line of the
    /// board's in the prompt still owed its Enter, and a turn under way, keep their telling; the
    /// person's last key still keeps the board's hands off it for its while.
    pub fn session_switched(&mut self, session: &str) {
        if self.session.as_deref() == Some(session) {
            self.prompt_revision = self.prompt_revision.wrapping_add(1);
        }
        self.session(session);
        self.pending_command = None;
        self.screen_open = false;
        self.told_upto = None;
        self.told_again = 0;
        if matches!(self.phase, DeliveryPhase::WritingFile { .. }) || (!self.in_turn && !self.line_waits_for_enter()) {
            self.phase = DeliveryPhase::Idle;
        }
    }

    /// How long to allow for a delayed Working after a receipt. Use the
    /// door that delivered the line, including a command's typed fallback.
    pub fn turn_start_grace_ms(&self) -> u64 {
        match self.phase {
            DeliveryPhase::HandedIn { grace_ms, .. } => grace_ms,
            DeliveryPhase::Entered { .. } | DeliveryPhase::LineInPrompt { .. } => TYPED_GRACE_MS,
            _ => match self.way {
                Way::File => DOOR_GRACE_MS,
                Way::Command { taken_within_ms, .. } if self.session.is_some() && !self.command_failed => {
                    taken_within_ms
                }
                _ => TYPED_GRACE_MS,
            },
        }
    }

    /// The agent read its inbox: the receipt.
    pub fn read(&mut self) {
        self.pending_command = None;
        // A line nobody pressed Enter on is in the prompt still, whoever read meanwhile: it
        // is owed its Enter, and is not forgotten for another line to be typed on top of it.
        if !self.line_waits_for_enter() {
            self.phase = DeliveryPhase::Idle;
        }
        self.told_again = 0;
        // What it was told of, it has read: whatever comes to the head next is told anew,
        // one that was the head before something went ahead of it too.
        self.told_upto = None;
    }

    /// Whether an automated reply to an interactive harness prompt may be written to the pane
    /// right now: never over a human's unsent draft, open slash-command screen, an already-typed
    /// board line awaiting Enter, or recent human keystrokes (`PERSON_QUIET_MS`).
    pub fn may_auto_answer(&self, now_ms: u64) -> bool {
        !self.prompt_held
            && !self.draft.pending()
            && !self.screen_open
            && !self.line_waits_for_enter()
            && self.keys_at_ms.is_none_or(|at| now_ms.saturating_sub(at) >= PERSON_QUIET_MS)
    }

    /// Stable through a background turn, different after another line or a session change.
    pub fn prompt_revision(&self) -> u64 {
        self.prompt_revision
    }

    /// Keep automated input away even if a write failed ambiguously and was rolled back.
    pub fn hold_prompt(&mut self) {
        self.prompt_held = true;
    }

    pub fn prompt_held(&self) -> bool {
        self.prompt_held
    }

    /// Whether the board's line is in the prompt with no Enter pressed on it, by the board
    /// or by the person.
    pub fn line_waits_for_enter(&self) -> bool {
        matches!(self.phase, DeliveryPhase::LineInPrompt { person_entered: false, .. })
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
        match self.phase {
            DeliveryPhase::Idle => {}
            DeliveryPhase::WritingFile { .. } | DeliveryPhase::NotStarted => return Step::Nothing,
            DeliveryPhase::LineInPrompt { at_ms, person_entered, .. } => {
                let since = now_ms.saturating_sub(at_ms);
                if person_entered {
                    // The person already pressed Enter on the board's line (`ARCH-26`): do NOT
                    // send a duplicate Enter. Wait `TYPED_GRACE_MS` for the turn to start; if
                    // nothing started, clear back to Idle so normal telling can resume once the
                    // person leaves the pane alone.
                    if since < TYPED_GRACE_MS {
                        return Step::Nothing;
                    }
                    self.phase = DeliveryPhase::Idle;
                } else {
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
            }
            DeliveryPhase::Entered { at_ms, attempts, .. } => {
                let since = now_ms.saturating_sub(at_ms);
                if since < TYPED_GRACE_MS {
                    return Step::Nothing;
                }
                if attempts > ENTER_AGAIN {
                    // A first turn that may still begin: the line is in the harness's hands,
                    // and nothing more is typed or pressed until its while is over.
                    if self.first_turn_until_ms().is_some_and(|until| now_ms < until) {
                        return Step::Nothing;
                    }
                    self.phase = DeliveryPhase::NotStarted;
                    return Step::Nothing;
                }
                if self.may_write(now_ms).is_ok() {
                    return Step::PressEnter;
                }
                return Step::Nothing;
            }
            DeliveryPhase::HandedIn { at_ms, grace_ms, unsure, .. } => {
                let since = now_ms.saturating_sub(at_ms);
                if door_full {
                    // Not taken: nothing more can be handed in. Past the time a harness
                    // takes over it, the member says so.
                    if let DeliveryPhase::HandedIn { stuck, .. } = &mut self.phase {
                        *stuck = since >= grace_ms;
                    }
                    return Step::Nothing;
                }
                if let DeliveryPhase::HandedIn { stuck, .. } = &mut self.phase {
                    *stuck = false;
                }
                if since < grace_ms {
                    return Step::Nothing;
                }
                // Handed in, and no turn started: this telling is over, unread. A command
                // that was stopped at its limit and started no turn did not hand it in:
                // it is not run again for this session.
                if unsure {
                    self.command_failed = true;
                }
                self.phase = DeliveryPhase::Idle;
            }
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

    fn record_told(&mut self, upto: i64) {
        if self.told_upto == Some(upto) {
            // Told of this one before, and not read.
            self.told_again += 1;
        } else {
            // Something new to tell is a new reason to tell it, and once more.
            self.told_upto = Some(upto);
            self.told_again = 0;
        }
    }

    /// The line is in the prompt.
    pub fn line_typed(&mut self, now_ms: u64, upto: i64) {
        self.prompt_revision = self.prompt_revision.wrapping_add(1);
        self.record_told(upto);
        self.phase = DeliveryPhase::LineInPrompt { upto, at_ms: now_ms, person_entered: false };
    }

    pub fn enter_pressed(&mut self, now_ms: u64) {
        self.phase = match self.phase {
            DeliveryPhase::Entered { upto, first_at_ms, attempts, .. } => {
                DeliveryPhase::Entered { upto, at_ms: now_ms, first_at_ms, attempts: attempts + 1 }
            }
            DeliveryPhase::LineInPrompt { upto, .. } | DeliveryPhase::HandedIn { upto, .. } => {
                DeliveryPhase::Entered { upto, at_ms: now_ms, first_at_ms: now_ms, attempts: 1 }
            }
            other => other,
        };
    }

    /// The pane's input gate serializes file writes. Keep the reservation time for pickup grace.
    pub fn file_write_started(&mut self, now_ms: u64, upto: i64) {
        self.phase = DeliveryPhase::WritingFile { upto, at_ms: now_ms };
    }

    /// A read, sibling rearm or session switch may already have cancelled this reservation.
    /// Return true only when this write handed in the line.
    pub fn file_write_ended(&mut self, written: bool) -> bool {
        let DeliveryPhase::WritingFile { upto, at_ms } = self.phase else { return false };
        if written {
            self.handed_in(at_ms, upto);
        } else {
            self.phase = DeliveryPhase::Idle;
        }
        written
    }

    /// The host runs at most one command for this pane at a time.
    pub fn command_started(&mut self, upto: i64) {
        self.pending_command = Some(upto);
    }

    /// Returns true if the line was or may have been submitted. An intervening
    /// read, sibling rearm or session change makes this completion obsolete.
    pub fn command_ended(&mut self, now_ms: u64, ended_well: Option<bool>) -> bool {
        let Some(upto) = self.pending_command.take() else { return false };
        match ended_well {
            Some(true) => self.handed_in(now_ms, upto),
            None => self.handed_in_unsure(now_ms, upto),
            Some(false) => {
                self.failed();
                return false;
            }
        }
        true
    }

    /// The door's file is written, or the harness's command ended well.
    pub fn handed_in(&mut self, now_ms: u64, upto: i64) {
        let grace_ms = match self.way {
            Way::Command { taken_within_ms, .. } => taken_within_ms,
            Way::Typed { .. } | Way::File => DOOR_GRACE_MS,
        };
        self.record_told(upto);
        self.phase = DeliveryPhase::HandedIn { upto, at_ms: now_ms, grace_ms, unsure: false, stuck: false };
    }

    /// The harness's own command was stopped at its limit. It may have handed the line in
    /// before that, so the line is not typed on top; a turn that does not follow is what
    /// says it did not, and from then on the line is typed.
    pub fn handed_in_unsure(&mut self, now_ms: u64, upto: i64) {
        let grace_ms = match self.way {
            Way::Command { taken_within_ms, .. } => taken_within_ms,
            Way::Typed { .. } | Way::File => DOOR_GRACE_MS,
        };
        self.record_told(upto);
        self.phase = DeliveryPhase::HandedIn { upto, at_ms: now_ms, grace_ms, unsure: true, stuck: false };
    }

    /// The harness's own command did not end well: from now on the line is typed.
    pub fn failed(&mut self) {
        self.command_failed = true;
        self.phase = DeliveryPhase::Idle;
    }

    /// Until when the board waits for the pane's first turn to begin, its Enters used up: set
    /// only while Enter was pressed as often as the board does, no turn has been seen since the
    /// pane started, and its harness allows a first turn longer ([`Self::with_first_turn_within_ms`]).
    fn first_turn_until_ms(&self) -> Option<u64> {
        match self.phase {
            DeliveryPhase::Entered { first_at_ms, attempts, .. }
                if attempts > ENTER_AGAIN && !self.turn_seen && self.first_turn_within_ms > 0 =>
            {
                Some(first_at_ms.saturating_add(self.first_turn_within_ms))
            }
            _ => None,
        }
    }

    /// Why the member's unread messages are not getting to it, when they are not.
    pub fn held(&self, now_ms: u64, newest: Option<i64>) -> Option<Hold> {
        newest?;
        match self.phase {
            DeliveryPhase::NotStarted => return Some(Hold::ToldNotStarted),
            DeliveryPhase::HandedIn { stuck: true, .. } => return Some(Hold::DoorNotTaken),
            DeliveryPhase::WritingFile { .. } | DeliveryPhase::HandedIn { stuck: false, .. } => return None,
            // Its first turn may still begin: starting, not stuck (whatever else holds it, a
            // question or the person at it, is said first).
            DeliveryPhase::Entered { .. } if self.first_turn_until_ms().is_some() => {
                return self.may_write(now_ms).err().or(Some(Hold::Starting));
            }
            DeliveryPhase::LineInPrompt { .. } | DeliveryPhase::Entered { .. } => {
                return self.may_write(now_ms).err();
            }
            DeliveryPhase::Idle => {}
        }
        if self.owed(newest).is_none() {
            if self.state == Some(ProgramState::Error) {
                return Some(Hold::Errored);
            }
            // Told once more, it is not given up on while the turn that telling began is under
            // way: it may still read in it. That turn is shown as what it is. Any other turn,
            // however soon it began after, hides nothing.
            if self.told_again >= TOLD_AGAIN && !(self.in_turn && self.turn_took_telling) {
                return Some(Hold::ToldNotRead);
            }
        }
        self.may_write(now_ms).err()
    }

    /// Whether this pane is quiet and unprotected enough for `BCC-01` reassignment: no active
    /// turn, no held prompt or board line awaiting Enter, idle and settled (never `Blocked` or
    /// `Error`), no pending draft, no recent human typing, and no open harness screen.
    /// Returns `Err(reason)` explaining why reassignment is held back right now.
    pub fn calm_for_reassignment(&self, now_ms: u64) -> Result<(), &'static str> {
        if self.in_turn {
            return Err("it has an active turn under way");
        }
        if self.prompt_held || self.line_waits_for_enter() {
            return Err("its terminal prompt has held or unsubmitted input");
        }
        if let Err(hold) = self.may_write_with(now_ms, false) {
            return Err(hold.reason_for_a_member());
        }
        Ok(())
    }

    /// Whether this pane has proven-exhausted automatic delivery for an unread message (`BCC-01`):
    /// passes [`Self::calm_for_reassignment`] with delivery stuck or told twice without a read.
    pub fn exhausted_unread(&self, now_ms: u64, newest: Option<i64>) -> Option<GaveUp> {
        self.calm_for_reassignment(now_ms).ok()?;
        match self.held(now_ms, newest)? {
            Hold::ToldNotStarted | Hold::DoorNotTaken => Some(GaveUp::Stuck),
            Hold::ToldNotRead => Some(GaveUp::NotRead),
            _ => None,
        }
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
        match self.phase {
            DeliveryPhase::LineInPrompt { at_ms, person_entered: false, .. } => {
                if let Way::Typed { enter_after_ms } | Way::Command { enter_after_ms, .. } = self.way {
                    consider(at_ms.saturating_add(enter_after_ms));
                }
            }
            DeliveryPhase::LineInPrompt { at_ms, person_entered: true, .. } => {
                consider(at_ms.saturating_add(TYPED_GRACE_MS));
            }
            DeliveryPhase::Entered { at_ms, .. } => {
                consider(at_ms.saturating_add(TYPED_GRACE_MS));
                // Woken when a first turn's while is over, to take the pane to have not started.
                if let Some(until) = self.first_turn_until_ms() {
                    consider(until);
                }
            }
            DeliveryPhase::HandedIn { at_ms, grace_ms, .. } => {
                consider(at_ms.saturating_add(grace_ms));
            }
            DeliveryPhase::Idle | DeliveryPhase::WritingFile { .. } | DeliveryPhase::NotStarted => {}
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

    #[test]
    fn held_prompt_requires_an_actual_enter_or_clear() {
        let mut t = Telling::new(Way::Typed { enter_after_ms: 300 }, 0, 0);
        t.status(0, Some(Idle));
        t.line_typed(1, 4);
        t.hold_prompt();
        t.read();
        t.status(2, Some(Blocked));
        t.keys(2, b"\x03");
        t.keys(2, b"\r");
        assert!(t.prompt_held());
        t.status(2, Some(Idle));
        t.keys(2, b"\x1b[200~");
        t.keys(3, b"\x03");
        t.keys(4, b"\r");
        t.keys(5, b"\x1b[201~");
        assert!(t.prompt_held());
        assert!(!t.may_auto_answer(30_000));
        t.keys(30_100, b"\x03");
        assert!(!t.prompt_held() && !t.line_waits_for_enter());
        assert!(t.may_auto_answer(50_000));

        // A completed escape sequence can leave parameters buffered even though
        // there is no draft. A subsequent Ctrl+C still clears this prompt.
        for keys in [b"\x1b[3~".as_slice(), b"\x1b[200~\x1b[201~"] {
            t.line_typed(60_000, 5);
            t.hold_prompt();
            t.keys(60_001, keys);
            assert!(t.prompt_held());
            t.keys(60_002, b"\x03");
            assert!(!t.prompt_held() && !t.line_waits_for_enter(), "{keys:?}");
        }
    }

    #[test]
    fn link_restored_rearms_idle_head() {
        use DeliveryPhase::*;
        for phase in [
            Idle,
            LineInPrompt { upto: 4, at_ms: 10, person_entered: false },
            LineInPrompt { upto: 4, at_ms: 10, person_entered: true },
            Entered { upto: 4, at_ms: 500, first_at_ms: 10, attempts: 2 },
            WritingFile { upto: 4, at_ms: 10 },
            HandedIn { upto: 4, at_ms: 10, grace_ms: 500, unsure: true, stuck: false },
            NotStarted,
        ] {
            for state in [ProgramState::Idle, Working] {
                let mut t = Telling::new(Way::Typed { enter_after_ms: 300 }, 0, 0);
                t.status(0, Some(state));
                t.phase = phase;
                t.told_upto = Some(4);
                t.told_again = 1;
                t.session("one");
                t.command_started(4);
                t.keys(2, b"draft");
                t.error_stood = Some(false);
                let mut expected = t.clone();
                expected.told_again = 0;
                if phase == Idle {
                    expected.told_upto = None;
                }
                t.link_restored();
                assert_eq!(t, expected);
            }
        }
        let mut t = Telling::new(Way::Typed { enter_after_ms: 300 }, 0, 0);
        t.status(0, Some(ProgramState::Idle));
        t.line_typed(0, 4);
        t.line_typed(10, 4);
        t.link_restored();
        assert_eq!(t.next(309, Some(4), false), Step::Nothing);
        assert_eq!(t.next(310, Some(4), false), Step::PressEnter);
    }

    const TYPED: Way = Way::Typed { enter_after_ms: 300 };
    const SETTLE: u64 = 500;

    /// A pane that reported idle at 0 and has been idle long enough at 1000.
    fn idle(way: Way) -> Telling {
        let mut telling = Telling::new(way, SETTLE, 0);
        telling.status(0, Some(Idle));
        telling
    }

    #[test]
    fn a_receipt_uses_the_grace_of_the_actual_door() {
        assert_eq!(idle(TYPED).turn_start_grace_ms(), TYPED_GRACE_MS);
        assert_eq!(idle(Way::File).turn_start_grace_ms(), DOOR_GRACE_MS);
        let mut command = idle(Way::Command { enter_after_ms: 0, taken_within_ms: 30_000 });
        assert_eq!(command.turn_start_grace_ms(), TYPED_GRACE_MS);
        command.session("session");
        assert_eq!(command.turn_start_grace_ms(), 30_000);
        command.handed_in(0, 1);
        assert_eq!(command.turn_start_grace_ms(), 30_000);
        command.failed();
        assert_eq!(command.turn_start_grace_ms(), TYPED_GRACE_MS);
    }

    /// A `/clear` or `/new` typed in the pane begins with `/`, which is taken for a screen the
    /// person opened, and reports no work: another session heard closes it, and a session
    /// switched also forgets what was told in the one left (`ARCH-13`).
    #[test]
    fn another_session_closes_the_screen_its_command_was_taken_for_and_a_switch_tells_afresh() {
        // `session`: only another session than one known closes it.
        let mut t = idle(TYPED);
        t.session("A");
        t.keys(100, b"/clear");
        t.keys(100, b"\r");
        assert!(t.screen_open);
        t.session("A");
        assert!(t.screen_open, "the same session again");
        t.session("B");
        assert!(!t.screen_open);
        let mut first = idle(TYPED);
        first.keys(100, b"/new");
        first.keys(100, b"\r");
        first.session("A");
        assert!(first.screen_open, "the first session known is no switch");

        // `session_switched`: from no session known too; what was told is forgotten, and the
        // telling, done and not read, is over; the person's last key still holds the board off.
        let mut t = idle(TYPED);
        assert_eq!(t.next(1_000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1_000, 1);
        assert_eq!(t.next(1_300, Some(1), false), Step::PressEnter);
        t.enter_pressed(1_300);
        t.told_again = 1;
        t.keys(2_000, b"/new");
        t.keys(2_000, b"\r");
        assert!(t.screen_open && t.told_upto == Some(1) && t.phase != DeliveryPhase::Idle);
        t.session_switched("B");
        assert!(!t.screen_open);
        assert_eq!((t.told_upto, t.told_again, t.phase), (None, 0, DeliveryPhase::Idle));
        assert_eq!(t.keys_at_ms, Some(2_000), "the person's last key is kept");
        assert_eq!(t.session.as_deref(), Some("B"));
        assert_eq!(t.next(5_000, Some(1), false), Step::Nothing, "the person was at it a moment ago");
        assert_eq!(t.next(2_000 + PERSON_QUIET_MS, Some(1), false), Step::TypeLine { upto: 1 });

        // A turn under way keeps its telling, and so does a line in the prompt owed its Enter.
        let mut t = idle(TYPED);
        t.line_typed(1_000, 1);
        t.session_switched("B");
        assert!(t.line_waits_for_enter());
        let mut t = idle(TYPED);
        t.line_typed(1_000, 1);
        t.enter_pressed(1_300);
        t.status(1_500, Some(Working));
        t.line_typed(1_600, 2);
        t.enter_pressed(1_700);
        t.session_switched("B");
        assert!(t.in_turn());
        assert!(matches!(t.phase, DeliveryPhase::Entered { upto: 2, .. }), "{:?}", t.phase);
        assert_eq!(t.told_upto, None);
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

    /// An answer to a harness's own prompt goes in only where nothing of the person's or the
    /// board's is in the way: no draft, no screen the person opened, no line of the board's
    /// waiting for its Enter, and the person away for [`PERSON_QUIET_MS`].
    #[test]
    fn a_prompt_is_answered_only_where_nothing_is_in_the_way() {
        let t = Telling::new(TYPED, SETTLE, 0);
        assert!(t.may_auto_answer(0));
        assert!(idle(TYPED).may_auto_answer(1000));
        // A draft the person left in the prompt, whenever.
        let mut t = idle(TYPED);
        t.keys(1000, b"half a thought");
        assert!(!t.may_auto_answer(1000 + 10 * PERSON_QUIET_MS));
        // A screen the person opened with a command of the harness's.
        let mut t = idle(TYPED);
        t.keys(1000, b"/resume");
        t.keys(1000, b"\r");
        assert!(!t.may_auto_answer(1000 + 10 * PERSON_QUIET_MS));
        // The board's line in the prompt, its Enter not pressed yet.
        let mut t = idle(TYPED);
        t.line_typed(1000, 1);
        assert!(!t.may_auto_answer(1000 + 10 * PERSON_QUIET_MS));
        t.enter_pressed(1300);
        assert!(t.may_auto_answer(1400));
        // The person's keys a moment ago, with nothing left in the prompt.
        let mut t = idle(TYPED);
        t.keys(1000, b"\x1b[B");
        assert!(!t.may_auto_answer(1000 + PERSON_QUIET_MS - 1));
        assert!(t.may_auto_answer(1000 + PERSON_QUIET_MS));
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
    fn a_file_reservation_survives_prior_reports_but_a_submitted_file_yields_to_working() {
        let mut t = idle(Way::File);
        t.file_write_started(1_000, 2);
        t.status(1_100, Some(Working));
        t.status(1_200, Some(Done));
        t.more_arrived();
        assert!(!t.at_rest(1_700));
        assert!(t.file_write_ended(true));
        assert!(!t.file_write_ended(true));
        // Even a new head waits through pickup grace once the pane has settled.
        assert_eq!(t.next(1_700, Some(3), false), Step::Nothing);
        assert_eq!(t.next_deadline_ms(1_700), Some(11_000));
        assert_eq!(t.next(10_999, Some(3), false), Step::Nothing);
        assert_eq!(t.next(11_000, Some(3), false), Step::HandIn { upto: 3 });
        t.file_write_started(11_000, 3);
        assert!(t.file_write_ended(true));
        t.status(11_100, Some(Working));
        t.status(11_200, Some(Done));
        assert_eq!(t.next(11_699, Some(3), false), Step::Nothing);
        assert_eq!(t.next(11_700, Some(3), false), Step::HandIn { upto: 3 });
    }

    #[test]
    fn a_session_change_cancels_the_file_reservation_even_during_a_turn() {
        for switch in [false, true] {
            let mut t = idle(Way::File);
            t.session("one");
            t.file_write_started(1_000, 2);
            t.status(1_100, Some(Working));
            if switch {
                t.session_switched("one");
            } else {
                t.session("two");
            }
            assert!(!t.file_write_ended(true));
            t.status(1_200, Some(Done));
            assert_eq!(t.next(1_700, Some(2), false), Step::HandIn { upto: 2 });
        }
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

    /// Told of `upto` by a typed line at `at`, and a turn starts.
    fn tell(t: &mut Telling, at: u64, upto: i64) {
        assert_eq!(t.next(at, Some(upto), false), Step::TypeLine { upto });
        t.line_typed(at, upto);
        assert_eq!(t.next(at + 300, Some(upto), false), Step::PressEnter);
        t.enter_pressed(at + 300);
        t.status(at + 400, Some(Working));
    }

    /// A first turn that does not read, and the telling once more whose turn is under way (from
    /// 4400 on).
    fn told_once_more() -> Telling {
        let mut t = idle(TYPED);
        tell(&mut t, 1000, 1);
        t.status(3000, Some(Done));
        tell(&mut t, 4000, 1);
        t
    }

    /// Told once more, the member is not given up on while the turn that telling began is
    /// under way: it may still read in it. Given up on only when that turn ends unread.
    #[test]
    fn a_member_told_once_more_is_not_given_up_on_while_that_turn_is_under_way() {
        // It reads in that turn: never given up on, through a question in the middle of it.
        let mut t = told_once_more();
        assert_eq!(t.held(4500, Some(1)), Some(Hold::Working));
        t.status(5000, Some(Blocked));
        assert_eq!(t.held(5000, Some(1)), Some(Hold::Blocked));
        t.status(5500, Some(Working));
        assert_eq!(t.held(5500, Some(1)), Some(Hold::Working));
        t.read();
        t.status(7000, Some(Done));
        assert_eq!(t.held(7000 + SETTLE, None), None);
        assert_eq!(t.next(7000 + SETTLE, None, false), Step::Nothing);
        // What comes next is told, and once more, as anything new is.
        assert_eq!(t.next(7000 + SETTLE, Some(2), false), Step::TypeLine { upto: 2 });

        // That turn ends and it did not read: given up on now, and not told a third time.
        let mut t = told_once_more();
        assert_eq!(t.held(4500, Some(1)), Some(Hold::Working));
        t.status(6000, Some(Done));
        assert_eq!(t.held(6000, Some(1)), Some(Hold::ToldNotRead));
        assert_eq!(t.held(6000 + SETTLE, Some(1)), Some(Hold::ToldNotRead));
        assert_eq!(t.next(6000 + SETTLE, Some(1), false), Step::Nothing);

        // An error in the middle of that turn is said as the error, before it stands and after.
        let mut t = told_once_more();
        t.status(5000, Some(ProgramState::Error));
        assert_eq!(t.held(5000, Some(1)), Some(Hold::Errored));
        assert!(t.error_stood(true), "the turn ended in the error");
        assert_eq!(t.held(6000, Some(1)), Some(Hold::Errored));

        // The same where the line is handed in by a file.
        let mut t = idle(Way::File);
        assert_eq!(t.next(1000, Some(1), false), Step::HandIn { upto: 1 });
        t.handed_in(1000, 1);
        t.status(1400, Some(Working));
        t.status(3000, Some(Done));
        assert_eq!(t.next(3000 + SETTLE, Some(1), false), Step::HandIn { upto: 1 });
        t.handed_in(3000 + SETTLE, 1);
        t.status(3800, Some(Working));
        assert_eq!(t.held(3900, Some(1)), Some(Hold::Working));
        t.status(6000, Some(Done));
        assert_eq!(t.held(6000, Some(1)), Some(Hold::ToldNotRead));
        assert_eq!(t.next(6000 + SETTLE, Some(1), false), Step::Nothing);
    }

    /// Once the telling once more has had its chance and the message was not read, a turn that
    /// begins right after (the person's, or one its harness starts by itself) hides nothing,
    /// whether or not anybody looked in between: given up on until it is read or told anew.
    #[test]
    fn a_miss_is_not_hidden_by_a_turn_that_begins_right_after_it() {
        // The person writes in the pane; the turn the board's line began ends unread, and the
        // person's begins at once, with nobody asking in between.
        let mut t = told_once_more();
        t.keys(5000, b"Something else.");
        t.keys(5000, b"\r");
        t.status(6000, Some(Done));
        t.status(6000, Some(Working));
        assert_eq!(t.held(6000, Some(1)), Some(Hold::ToldNotRead));
        // Another message at the head is told of in its own time: nothing is given up on for it.
        assert_eq!(t.held(6000, Some(2)), Some(Hold::Working));
        // An error it reports is said first; then the miss again. Nothing is told a third time.
        t.status(6500, Some(ProgramState::Error));
        assert_eq!(t.held(6500, Some(1)), Some(Hold::Errored));
        t.status(7000, Some(Working));
        assert_eq!(t.held(7000, Some(1)), Some(Hold::ToldNotRead));
        t.status(8000, Some(Done));
        assert_eq!(t.next(5000 + PERSON_QUIET_MS, Some(1), false), Step::Nothing);
        assert_eq!(t.held(5000 + PERSON_QUIET_MS, Some(1)), Some(Hold::ToldNotRead));
        // Read at last: what comes next is told, and its own telling once more is not held
        // against it while its turn is under way.
        t.read();
        tell(&mut t, 20_000, 2);
        t.status(22_000, Some(Done));
        tell(&mut t, 23_000, 2);
        assert_eq!(t.held(23_500, Some(2)), Some(Hold::Working));

        // In another session, what the pane was told is told afresh: nothing is given up on.
        let mut t = told_once_more();
        t.status(6000, Some(Done));
        t.status(6000, Some(Working));
        t.session_switched("B");
        assert_eq!(t.held(6000, Some(1)), Some(Hold::Working));

        // The turn it began ends in an error that stands, and another begins: given up on.
        let mut t = told_once_more();
        t.status(5000, Some(ProgramState::Error));
        assert!(t.error_stood(true));
        t.status(6000, Some(Working));
        assert_eq!(t.held(6000, Some(1)), Some(Hold::ToldNotRead));

        // Written to after a miss, the same message is told afresh, and once more: that telling
        // once more is not given up on before its own turn ends.
        let mut t = told_once_more();
        t.status(6000, Some(Done));
        t.status(6000, Some(Working));
        t.status(7000, Some(Done));
        t.more_arrived();
        tell(&mut t, 8000, 1);
        t.status(9000, Some(Done));
        tell(&mut t, 10_000, 1);
        assert_eq!(t.held(10_500, Some(1)), Some(Hold::Working));
        t.status(11_000, Some(Done));
        t.status(11_000, Some(Working));
        assert_eq!(t.held(11_000, Some(1)), Some(Hold::ToldNotRead));

        // Handed in by a file once more, taken, and no turn began in its time: a turn after
        // that hides nothing either.
        let mut t = idle(Way::File);
        assert_eq!(t.next(1000, Some(1), false), Step::HandIn { upto: 1 });
        t.handed_in(1000, 1);
        t.status(1400, Some(Working));
        t.status(3000, Some(Done));
        assert_eq!(t.next(3000 + SETTLE, Some(1), false), Step::HandIn { upto: 1 });
        t.handed_in(3000 + SETTLE, 1);
        assert_eq!(t.next(3000 + SETTLE + DOOR_GRACE_MS, Some(1), false), Step::Nothing);
        t.status(14_000, Some(Working));
        assert_eq!(t.held(14_000, Some(1)), Some(Hold::ToldNotRead));
    }

    #[test]
    fn pending_command_survives_the_previous_turn_and_charges_one_attempt_at_completion() {
        for result in [Some(true), None, Some(false)] {
            let mut t = idle(Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 });
            t.session("one");
            t.command_started(2);
            t.status(1_100, Some(Working));
            t.status(1_200, Some(Done));
            t.session("one");
            assert_eq!(t.command_ended(2_000, result), result != Some(false));
            let after = t.clone();
            assert!(!t.command_ended(2_001, Some(true)));
            assert_eq!(t, after);
            if result == Some(false) {
                assert_eq!(t.next(2_001, Some(2), false), Step::TypeLine { upto: 2 });
                continue;
            }
            assert_eq!(t.next(31_999, Some(2), false), Step::Nothing);
            assert_eq!(t.next(32_000, Some(2), false), Step::TypeLine { upto: 2 });
            assert_eq!(t.command_failed, result.is_none());
        }
    }

    #[test]
    fn pending_command_is_obsolete_after_a_read_or_session_change() {
        for change in ["read", "session", "switch"] {
            let mut t = idle(Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 });
            t.session("one");
            t.command_started(2);
            match change {
                "read" => {
                    t.read();
                    t.status(1_200, Some(Done));
                }
                "session" => t.session("two"),
                _ => t.session_switched("one"),
            }
            let before = t.clone();
            assert!(!t.command_ended(2_000, Some(true)));
            assert_eq!(t, before, "{change}");
            assert!(matches!(t.next(2_001, Some(3), false), Step::Run { upto: 3, .. }));
        }
    }

    #[test]
    fn pending_command_keeps_its_grace_when_a_message_goes_ahead() {
        let mut t = idle(Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 });
        t.session("one");
        t.command_started(2);
        t.more_arrived();
        assert!(t.command_ended(2_000, Some(true)));
        assert_eq!(t.next(31_999, Some(3), false), Step::Nothing);
        assert_eq!(t.next(32_000, Some(3), false), Step::Run { session: "one".into(), upto: 3 });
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

    #[test]
    fn kitty_enter_and_bracketed_paste_work_properly_during_line_in_prompt() {
        // Kitty keyboard Enter (`\x1b[13u`) counts as person_entered and suppresses duplicate Enter.
        let mut t = idle(TYPED);
        assert_eq!(t.next(1000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1000, 1);
        t.keys(1100, b"\x1b[13u");
        // Even if the harness is slow to emit Working past enter_after_ms, no duplicate Enter is sent.
        assert_eq!(t.next(1100 + 300, Some(1), false), Step::Nothing);
        assert_eq!(t.next(1100 + TYPED_GRACE_MS - 1, Some(1), false), Step::Nothing);
        t.status(1200, Some(Working));
        t.read();
        t.status(3000, Some(Done));
        assert_eq!(t.next(60_000, None, false), Step::Nothing);

        // A bracketed paste containing `\r` is NOT Enter: draft stays pending and board holds off.
        let mut t = idle(TYPED);
        assert_eq!(t.next(1000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1000, 1);
        t.keys(1100, b"\x1b[200~foo\rbar\x1b[201~");
        assert_eq!(t.held(1100 + PERSON_QUIET_MS, Some(1)), Some(Hold::UnsentInput));
        // Even if the harness starts a background turn, line_waits_for_enter stays true (not cleared).
        t.status(1200, Some(Working));
        t.status(2000, Some(Done));
        assert_eq!(t.held(2000 + PERSON_QUIET_MS, Some(1)), Some(Hold::UnsentInput));
    }

    /// Codex as `cf-harness` starts it: its line typed until its session is known.
    const CODEX: Way = Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 };
    /// Codex's first-turn while (`StatusSource::first_turn_within_ms`).
    const FIRST_TURN: u64 = 180_000;

    /// Runs a pane as the delivery loop does, with `newest` waiting for it: woken at `from_ms`,
    /// then at each deadline it gives and no sooner, while that is before `until_ms`; each
    /// step done and said. The steps, with their times.
    fn run_until(t: &mut Telling, from_ms: u64, until_ms: u64, newest: i64) -> Vec<(u64, Step)> {
        let mut now = from_ms;
        let mut steps = Vec::new();
        loop {
            let step = t.next(now, Some(newest), false);
            match &step {
                Step::Nothing => match t.next_deadline_ms(now) {
                    Some(at) if at < until_ms => now = at,
                    _ => return steps,
                },
                Step::TypeLine { upto } => t.line_typed(now, *upto),
                Step::PressEnter => t.enter_pressed(now),
                other => panic!("{other:?}"),
            }
            if step != Step::Nothing {
                steps.push((now, step));
            }
        }
    }

    /// `T-417`: Codex 0.177.x reports idle while its thread is still starting, keeps the line,
    /// and runs it once the thread is up (67 s after the board's Enter in a live run). A pane
    /// that has had no turn yet is waited for: nothing is typed or pressed again, the member is
    /// shown as starting, and the board does not give up on it.
    #[test]
    fn a_first_turn_that_begins_a_minute_late_is_waited_for_with_nothing_typed_again() {
        let mut t = idle(CODEX).with_first_turn_within_ms(FIRST_TURN);
        let first_enter = 1_300;
        let late = first_enter + 67_000;
        let steps = run_until(&mut t, 1_000, late, 1);
        let enters: Vec<u64> = steps.iter().filter(|(_, step)| *step == Step::PressEnter).map(|(at, _)| *at).collect();
        assert_eq!(steps[0], (1_000, Step::TypeLine { upto: 1 }));
        assert_eq!(enters, [first_enter, 5_300, 9_300, 13_300], "Enter as often as the board presses it");
        assert_eq!(steps.len(), 5, "{steps:?}");
        // Woken next when the first turn's while is over, and not before.
        assert_eq!(t.next_deadline_ms(17_300), Some(first_enter + FIRST_TURN));

        // Whenever it is woken meanwhile, and whatever arrives: nothing, and starting.
        for now in (17_300..late).step_by(1_000) {
            let newest = if now < 40_000 { 1 } else { 2 };
            if now == 40_300 {
                t.more_arrived();
            }
            assert_eq!(t.next(now, Some(newest), false), Step::Nothing, "at {now}");
            let held = t.held(now, Some(newest));
            assert_eq!(held, Some(Hold::Starting), "at {now}");
            assert_eq!(held.and_then(Hold::gave_up), None, "no alert at {now}");
        }

        // The thread is up: the turn runs the line it kept, and reads.
        assert!(!t.status(late, Some(Working)));
        t.read();
        assert_eq!(t.held(late + 100, Some(2)), Some(Hold::Working));
        assert!(t.status(late + 9_000, Some(Done)));
        assert_eq!(t.next(late + 9_500, Some(2), false), Step::TypeLine { upto: 2 });
    }

    /// A first turn that never begins is still given up on, when its while is over.
    #[test]
    fn a_first_turn_that_never_begins_is_given_up_on_when_its_while_is_over() {
        let mut t = idle(CODEX).with_first_turn_within_ms(FIRST_TURN);
        let until = 1_300 + FIRST_TURN;
        let steps = run_until(&mut t, 1_000, until, 1);
        assert_eq!(steps.len(), 2 + ENTER_AGAIN as usize, "{steps:?}");
        assert_eq!(t.next_deadline_ms(until - 1), Some(until));
        assert_eq!(t.next(until - 1, Some(1), false), Step::Nothing);
        assert_eq!(t.held(until - 1, Some(1)), Some(Hold::Starting));

        assert_eq!(t.next(until, Some(1), false), Step::Nothing);
        assert_eq!(t.held(until, Some(1)), Some(Hold::ToldNotStarted));
        assert_eq!(Hold::ToldNotStarted.gave_up(), Some(crate::delivery::GaveUp::Stuck));
        // Nothing more until the person has a hand in it.
        assert_eq!(t.next_deadline_ms(until), None);
        assert_eq!(t.next(until + 600_000, Some(2), false), Step::Nothing);
    }

    /// Once the pane has had a turn, a later one that does not begin is given up on after the
    /// board's Enters, as with any harness: 16.3 s after its line was typed.
    #[test]
    fn after_its_first_turn_a_pane_is_given_up_on_after_the_boards_enters() {
        let mut t = idle(CODEX).with_first_turn_within_ms(FIRST_TURN);
        assert_eq!(run_until(&mut t, 1_000, 1_301, 1).len(), 2);
        t.status(1_500, Some(Working));
        t.read();
        assert!(t.status(9_000, Some(Done)));

        let typed = 10_000;
        let given_up = typed + 300 + (1 + u64::from(ENTER_AGAIN)) * TYPED_GRACE_MS;
        assert_eq!(given_up - typed, 16_300);
        let steps = run_until(&mut t, typed, given_up, 2);
        assert_eq!(steps[0], (typed, Step::TypeLine { upto: 2 }));
        assert_eq!(steps.len(), 2 + ENTER_AGAIN as usize, "{steps:?}");
        assert_eq!(t.next_deadline_ms(given_up - 1), Some(given_up), "no first-turn while");
        assert_eq!(t.held(given_up - 1, Some(2)), None);
        assert_eq!(t.next(given_up, Some(2), false), Step::Nothing);
        assert_eq!(t.held(given_up, Some(2)), Some(Hold::ToldNotStarted));
    }

    /// With no first-turn while (every harness but Codex), a first turn is given up on as before.
    #[test]
    fn with_no_first_turn_while_a_first_turn_is_given_up_on_as_before() {
        let mut before = idle(CODEX);
        let mut now = idle(CODEX).with_first_turn_within_ms(0);
        assert_eq!(before, now);
        let given_up = 1_000 + 16_300;
        let steps = run_until(&mut before, 1_000, u64::MAX, 1);
        assert_eq!(steps, run_until(&mut now, 1_000, u64::MAX, 1));
        assert_eq!(steps.len(), 2 + ENTER_AGAIN as usize, "{steps:?}");
        assert_eq!(before, now);
        assert_eq!(now.held(given_up, Some(1)), Some(Hold::ToldNotStarted));
        // Given up on at the time it always was: still waiting a moment before.
        let mut again = idle(CODEX).with_first_turn_within_ms(0);
        run_until(&mut again, 1_000, given_up, 1);
        assert_eq!(again.held(given_up - 1, Some(1)), None);
        assert_eq!(again.next(given_up, Some(1), false), Step::Nothing);
        assert_eq!(again, now);
    }

    /// The three doors, the command door with its session not known.
    const DOORS: [Way; 3] = [TYPED, Way::File, CODEX];
    const HOUR: u64 = 3_600_000;

    /// What each door does for message 1 when nothing holds it.
    fn tells(way: Way) -> Step {
        match way {
            Way::File => Step::HandIn { upto: 1 },
            Way::Typed { .. } | Way::Command { .. } => Step::TypeLine { upto: 1 },
        }
    }

    /// A path pasted as a terminal sends it, then `deletions` DEL, each a key of its own.
    fn paste_a_path_less(t: &mut Telling, at: u64, deletions: u64) {
        t.keys(at, b"\x1b[200~/Users/a/shot.png\x1b[201~");
        for n in 1..=deletions {
            t.keys(at + n * 100, b"\x7f");
        }
    }

    #[test]
    fn a_pasted_path_two_deletions_may_have_emptied_is_held_until_enter_alone_and_opens_no_screen() {
        // T-624, Codex 0.177.1: the pasted path became an image, and two DEL emptied the
        // input; the tracker keeps the rest of the path. Held for as long as the person is
        // away. Their Enter alone ends it, and the path it sends is no command.
        for way in DOORS {
            let mut t = idle(way);
            paste_a_path_less(&mut t, 5000, 2);
            assert!(t.draft.unsure(), "{way:?}");
            for later in [5300, 5200 + PERSON_QUIET_MS, HOUR, 8 * HOUR] {
                assert_eq!(t.held(later, Some(1)), Some(Hold::UnsentInput), "{way:?} at {later}");
                assert_eq!(t.next(later, Some(1), false), Step::Nothing, "{way:?} at {later}");
            }
            let enter = 8 * HOUR + 1000;
            t.keys(enter, b"\r");
            assert_eq!(t.held(enter + PERSON_QUIET_MS - 1, Some(1)), Some(Hold::PersonAtIt), "{way:?}");
            assert_eq!(t.next(enter + PERSON_QUIET_MS - 1, Some(1), false), Step::Nothing, "{way:?}");
            for later in [enter + PERSON_QUIET_MS, enter + HOUR] {
                assert_eq!(t.held(later, Some(1)), None, "{way:?} at {later}");
            }
            assert_eq!(t.next(enter + HOUR, Some(1), false), tells(way), "{way:?}");
        }
    }

    #[test]
    fn a_pasted_path_one_deletion_left_an_image_of_is_held_until_enter_and_told_after_that_turn() {
        // T-624: one DEL leaves a genuine image, which Enter sends.
        for way in DOORS {
            let mut t = idle(way);
            paste_a_path_less(&mut t, 5000, 1);
            assert!(t.draft.unsure(), "{way:?}");
            for later in [5200, 5100 + PERSON_QUIET_MS, HOUR, 8 * HOUR] {
                assert_eq!(t.held(later, Some(1)), Some(Hold::UnsentInput), "{way:?} at {later}");
                assert_eq!(t.next(later, Some(1), false), Step::Nothing, "{way:?} at {later}");
            }
            let enter = 8 * HOUR + 1000;
            t.keys(enter, b"\r");
            t.status(enter + 200, Some(Working));
            let working = enter + 200 + PERSON_QUIET_MS;
            assert_eq!(t.held(working, Some(1)), Some(Hold::Working), "{way:?}");
            assert_eq!(t.next(working, Some(1), false), Step::Nothing, "{way:?}");
            let done = enter + 60_000;
            t.status(done, Some(Done));
            assert_eq!(t.held(done, Some(1)), Some(Hold::Settling), "{way:?}");
            assert_eq!(t.held(done + SETTLE, Some(1)), None, "{way:?}");
            assert_eq!(t.next(done + SETTLE, Some(1), false), tells(way), "{way:?}");
        }
    }

    #[test]
    fn a_draft_typed_key_by_key_is_held_unchanged_for_hours_and_told_after_its_turn() {
        for way in DOORS {
            let mut t = idle(way);
            for (n, ch) in "half a thought".chars().enumerate() {
                t.keys(5000 + n as u64 * 100, ch.to_string().as_bytes());
            }
            let draft = t.draft.clone();
            assert!(!draft.unsure(), "{way:?}");
            for later in [7000, 7000 + PERSON_QUIET_MS, HOUR, 24 * HOUR] {
                assert_eq!(t.held(later, Some(1)), Some(Hold::UnsentInput), "{way:?} at {later}");
                assert_eq!(t.next(later, Some(1), false), Step::Nothing, "{way:?} at {later}");
            }
            assert_eq!(t.draft, draft, "{way:?}");
            let enter = 24 * HOUR + 1000;
            t.keys(enter, b"\r");
            t.status(enter + 200, Some(Working));
            assert_eq!(t.next(enter + 30_000, Some(1), false), Step::Nothing, "{way:?}");
            t.status(enter + 40_000, Some(Done));
            assert_eq!(t.held(enter + 40_000 + SETTLE, Some(1)), None, "{way:?}");
            assert_eq!(t.next(enter + 40_000 + SETTLE, Some(1), false), tells(way), "{way:?}");
        }
    }

    #[test]
    fn a_sent_path_opens_no_screen_and_a_sent_command_does_until_esc_on_every_door() {
        for way in DOORS {
            // A path, pasted whole or typed a key at a time with words after it, is a message.
            let mut pasted = idle(way);
            paste_a_path_less(&mut pasted, 5000, 0);
            let mut typed = idle(way);
            for ch in "/Users/a/shot.png what is in it".chars() {
                typed.keys(5000, ch.to_string().as_bytes());
            }
            for mut t in [pasted, typed] {
                t.keys(5100, b"\r");
                let later = 5100 + PERSON_QUIET_MS;
                assert_eq!(t.held(later, Some(1)), None, "{way:?}");
                assert_eq!(t.next(later, Some(1), false), tells(way), "{way:?}");
            }
            // A command of the harness's own may have opened a screen: held until Esc.
            for command in ["/model", "/", "/prompts:name", "/model fast"] {
                let mut t = idle(way);
                t.keys(5000, command.as_bytes());
                t.keys(5000, b"\r");
                for later in [5000 + PERSON_QUIET_MS, HOUR] {
                    assert_eq!(t.held(later, Some(1)), Some(Hold::ScreenOpen), "{way:?} {command}");
                    assert_eq!(t.next(later, Some(1), false), Step::Nothing, "{way:?} {command}");
                }
                t.keys(HOUR + 1000, b"\x1b");
                let later = HOUR + 1000 + PERSON_QUIET_MS;
                assert_eq!(t.held(later, Some(1)), None, "{way:?} {command}");
                assert_eq!(t.next(later, Some(1), false), tells(way), "{way:?} {command}");
            }
        }
    }

    /// Drives a typed `Telling` all the way to `DeliveryPhase::NotStarted` (`Hold::ToldNotStarted`).
    fn stuck_typed(msg: i64) -> (Telling, u64) {
        let mut t = idle(Way::Typed { enter_after_ms: 250 });
        let mut now = 5_000;
        assert_eq!(t.next(now, Some(msg), false), Step::TypeLine { upto: msg });
        t.line_typed(now, msg);
        now += 250;
        assert_eq!(t.next(now, Some(msg), false), Step::PressEnter);
        t.enter_pressed(now);
        for _ in 0..ENTER_AGAIN {
            now += TYPED_GRACE_MS;
            assert_eq!(t.next(now, Some(msg), false), Step::PressEnter);
            t.enter_pressed(now);
        }
        now += TYPED_GRACE_MS;
        assert_eq!(t.next(now, Some(msg), false), Step::Nothing);
        assert_eq!(t.held(now, Some(msg)), Some(Hold::ToldNotStarted));
        (t, now)
    }

    /// Drives a typed `Telling` through `TOLD_AGAIN + 1` completed turns without an inbox read
    /// (`Hold::ToldNotRead`), leaving it settled and idle at the returned timestamp.
    fn not_read_typed(msg: i64) -> (Telling, u64) {
        let mut t = idle(Way::Typed { enter_after_ms: 250 });
        let mut now = 5_000;
        for _ in 0..=TOLD_AGAIN {
            assert_eq!(t.next(now, Some(msg), false), Step::TypeLine { upto: msg });
            t.line_typed(now, msg);
            now += 250;
            assert_eq!(t.next(now, Some(msg), false), Step::PressEnter);
            t.enter_pressed(now);
            now += 100;
            t.status(now, Some(Working));
            now += 100;
            t.status(now, Some(Done));
            now += SETTLE;
        }
        assert_eq!(t.held(now, Some(msg)), Some(Hold::ToldNotRead));
        (t, now)
    }

    #[test]
    fn exhausted_unread_only_reports_stuck_or_not_read_when_idle_settled_and_unprotected() {
        // Before exhaustion: fresh idle pane, in-flight line/enter, first telling without retry.
        let mut fresh = idle(Way::Typed { enter_after_ms: 250 });
        assert_eq!(fresh.exhausted_unread(5_000, Some(1)), None);
        fresh.line_typed(5_000, 1);
        assert_eq!(fresh.exhausted_unread(5_000, Some(1)), None);
        fresh.enter_pressed(5_250);
        assert_eq!(fresh.exhausted_unread(5_300, Some(1)), None);
        fresh.status(5_400, Some(Working));
        fresh.status(5_500, Some(Done));
        assert_eq!(fresh.exhausted_unread(5_500 + SETTLE, Some(1)), None);

        // Stuck via typed Enter retries: reports Stuck when clean at rest, None with no unread.
        let (stuck, now) = stuck_typed(1);
        assert_eq!(stuck.exhausted_unread(now, Some(1)), Some(GaveUp::Stuck));
        assert_eq!(stuck.exhausted_unread(now, None), None);

        // Stuck via File door not picked up past DOOR_GRACE_MS.
        let mut file = idle(Way::File);
        assert_eq!(file.next(5_000, Some(1), false), Step::HandIn { upto: 1 });
        file.handed_in(5_000, 1);
        assert_eq!(file.exhausted_unread(5_000 + DOOR_GRACE_MS - 1, Some(1)), None);
        assert_eq!(file.next(5_000 + DOOR_GRACE_MS, Some(1), true), Step::Nothing);
        assert_eq!(file.held(5_000 + DOOR_GRACE_MS, Some(1)), Some(Hold::DoorNotTaken));
        assert_eq!(file.exhausted_unread(5_000 + DOOR_GRACE_MS, Some(1)), Some(GaveUp::Stuck));

        // NotRead after TOLD_AGAIN + 1 turns without read: reports NotRead only when settled & clean.
        let (not_read, nr_now) = not_read_typed(1);
        assert_eq!(not_read.exhausted_unread(nr_now, Some(1)), Some(GaveUp::NotRead));
        // A newer message arrived -> owed(Some(2)) is Some, so not exhausted for msg 2.
        assert_eq!(not_read.exhausted_unread(nr_now, Some(2)), None);
    }

    #[test]
    fn exhausted_unread_refuses_active_turns_protected_input_errors_and_recovery() {
        // 1. Active turn while NotRead (an independent turn started by the user/harness):
        // `held()` still returns `Hold::ToldNotRead` because `!turn_took_telling`, but
        // `exhausted_unread` MUST return `None` while `in_turn == true`!
        let (mut nr, now) = not_read_typed(1);
        nr.status(now + 100, Some(Working));
        assert!(nr.in_turn());
        assert_eq!(nr.held(now + 100, Some(1)), Some(Hold::ToldNotRead));
        assert_eq!(nr.exhausted_unread(now + 100, Some(1)), None);
        // Settling right after Done: still None until settle_ms elapses.
        nr.status(now + 200, Some(Done));
        assert_eq!(nr.exhausted_unread(now + 200, Some(1)), None);
        assert_eq!(nr.exhausted_unread(now + 200 + SETTLE, Some(1)), Some(GaveUp::NotRead));

        // 2. Prompt held on a stuck pane: held() returns ToldNotStarted, exhausted_unread returns None.
        let (mut held, now) = stuck_typed(1);
        held.hold_prompt();
        assert_eq!(held.held(now, Some(1)), Some(Hold::ToldNotStarted));
        assert_eq!(held.exhausted_unread(now, Some(1)), None);

        // 3. Pending draft / recent human typing on a stuck pane resets NotStarted -> Idle,
        // and on a NotRead pane blocks via draft.pending() / keys_at_ms.
        let (mut typed_on_stuck, now) = stuck_typed(1);
        typed_on_stuck.keys(now + 100, b"hi");
        assert_eq!(typed_on_stuck.exhausted_unread(now + 100, Some(1)), None);
        assert_eq!(typed_on_stuck.exhausted_unread(now + 100 + PERSON_QUIET_MS, Some(1)), None);

        let (mut draft_nr, now) = not_read_typed(1);
        draft_nr.keys(now + 100, b"draft");
        assert_eq!(draft_nr.exhausted_unread(now + 100, Some(1)), None);
        assert_eq!(draft_nr.exhausted_unread(now + 100 + PERSON_QUIET_MS, Some(1)), None);
        // Even after Enter clears the draft, recent typing holds for PERSON_QUIET_MS.
        draft_nr.keys(now + 200, b"\r");
        assert_eq!(draft_nr.exhausted_unread(now + 200 + PERSON_QUIET_MS - 1, Some(1)), None);
        assert_eq!(draft_nr.exhausted_unread(now + 200 + PERSON_QUIET_MS, Some(1)), Some(GaveUp::NotRead));

        // 4. Open harness slash-command screen on NotRead: None until Esc + quiet window.
        let (mut screen_nr, now) = not_read_typed(1);
        screen_nr.keys(now + 100, b"/model");
        screen_nr.keys(now + 100, b"\r");
        assert_eq!(screen_nr.exhausted_unread(now + 100 + PERSON_QUIET_MS, Some(1)), None);
        screen_nr.keys(now + 20_000, b"\x1b");
        assert_eq!(screen_nr.exhausted_unread(now + 20_000 + PERSON_QUIET_MS, Some(1)), Some(GaveUp::NotRead));

        // 5. Blocked and Error (even stood error!) on stuck File door and NotStarted:
        // held() returns DoorNotTaken/ToldNotStarted first, but exhausted_unread MUST return None!
        for state in [Blocked, ProgramState::Error] {
            let (mut s, now) = stuck_typed(1);
            s.status(now + 100, Some(state));
            if state == ProgramState::Error {
                s.error_stood(true);
            }
            assert_eq!(s.held(now + 100 + SETTLE, Some(1)), Some(Hold::ToldNotStarted));
            assert_eq!(s.exhausted_unread(now + 100 + SETTLE, Some(1)), None);

            let mut file = idle(Way::File);
            file.handed_in(5_000, 1);
            file.next(5_000 + DOOR_GRACE_MS, Some(1), true);
            file.status(5_000 + DOOR_GRACE_MS + 100, Some(state));
            if state == ProgramState::Error {
                file.error_stood(true);
            }
            assert_eq!(file.held(5_000 + DOOR_GRACE_MS + 100 + SETTLE, Some(1)), Some(Hold::DoorNotTaken));
            assert_eq!(file.exhausted_unread(5_000 + DOOR_GRACE_MS + 100 + SETTLE, Some(1)), None);
        }
    }
}
