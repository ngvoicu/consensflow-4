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

/// Message IDs are positive. Zero identifies the one-shot role request without an inbox message.
pub const ROLE_BOOT_HEAD: i64 = 0;

/// How long a pane that was handed its line by a file has to start a turn.
pub const DOOR_GRACE_MS: u64 = 10_000;
/// How long a harness has to start a turn after Enter. Each reports work within a second
/// or two once it has had a turn; one that has not by now did not take the Enter. A first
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
/// How long after a turn that the board's line began ended in an error, with nothing read, the
/// pane is told of the same message once more (`ITR-03`).
pub const ERROR_RETRY_DELAY_MS: u64 = 60_000;

/// How long a pane started to take a conversation up is typed nothing while the harness has not said
/// which one it is in ([`Telling::waiting_for_its_session`]). Grok Build said so within a second; past
/// this its hooks are taken not to run, and the pane is told as any other.
pub const SESSION_HEARD_WITHIN_MS: u64 = 30_000;

/// How the board's line gets into this harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// Typed, then Enter after a pause.
    Typed { enter_after_ms: u64 },
    /// A file the harness's own extension hands in.
    File,
    /// A command of the harness's own, once this run has proven its root conversation; typed
    /// only as the run's first line before any key of the person's (`CID-04`).
    Command { enter_after_ms: u64, taken_within_ms: u64 },
}

/// How this run proved its live root conversation (`CID-04`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proof {
    /// A board call on this run's bound member line while ready.
    Call,
    /// A hook its harness runs as it takes a prompt up, which names the conversation the prompt went
    /// into: taken only as [`Telling::thread_proved`] says.
    Prompt,
}

/// What became of one dispatched command-door invocation (`CID-04`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The program was never started: nothing was queued, so the durable reminder is cleared.
    NotStarted,
    /// The process started and exited (`true` for exit code 0, `false` otherwise or wait error).
    Exit(bool),
    /// The process was still running at its limit and was ended; its fate is unknown.
    TimedOut,
}

/// Why a pane is not yet at rest ([`Telling::rest_blocker`]): mirrors [`Telling::at_rest`] 1:1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestBlocker {
    /// Held by a standard pane or prompt hold (`Starting`, `Working`, `Blocked`, `Errored`,
    /// `Silent`, `Settling`, `UnsentInput`, `DraftUnsure`, `PersonAtIt`, or `ScreenOpen`).
    Hold(Hold),
    /// A held line sits in the prompt until the person submits or clears it.
    PromptHeld,
    /// A board message delivery is currently in flight.
    Delivering,
}

impl RestBlocker {
    /// The reason, as the person reads it beside a pending switch.
    pub fn reason(self) -> &'static str {
        match self {
            Self::Hold(hold) => hold.reason(),
            Self::PromptHeld => "the terminal prompt has held input",
            Self::Delivering => "a board message is being delivered",
        }
    }

    /// The reason, as a member's agent reads it on the board (never calls the reader "you").
    pub fn reason_for_a_member(self) -> &'static str {
        match self {
            Self::Hold(hold) => hold.reason_for_a_member(),
            Self::PromptHeld => "the terminal prompt has held input",
            Self::Delivering => "a board message is being delivered",
        }
    }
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
    /// Run the harness's own command for this proven session and selection. Report
    /// [`Telling::command_started`] and [`Telling::command_ended`].
    Run {
        session: String,
        upto: i64,
        selection: u64,
    },
    /// End the pane and start it again on its conversation, to be told of `upto` there: its harness
    /// may not be told in the error it stands in ([`Telling::never_telling_in_error`]), or nothing may
    /// be typed into it any more and it has had no turn that could prove its conversation. Where that
    /// may not be, [`Telling::not_started_again`].
    StartAgain {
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
    HandedIn { upto: i64, at_ms: u64, grace_ms: u64, stuck: bool },
    /// A role request was submitted. Wait for its turn, with no repeat line or Enter.
    RoleBootSubmitted { until_ms: u64 },
    /// Exhausted Enter retries with no turn started; waiting for person intervention.
    NotStarted,
}

/// What becomes of the message whose turn ended in an error before it was read (`ITR-03`): the
/// one the pane was last told of. While this stands, nothing else tells the pane of it again,
/// whatever its harness reports meanwhile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorRetry {
    /// Told once more at this time, by [`TOLD_AGAIN`].
    At(u64),
    /// The person had a hand in the pane, or something else came to the head: left to them.
    CalledOff,
}

/// What a pane's harness has been heard to report since the pane started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FirstReport {
    /// Nothing yet, since this time: the pane's start.
    Awaited { since_ms: u64 },
    /// Nothing for longer than the host waits for it ([`Telling::give_up_on_first_report`]).
    Overdue { since_ms: u64 },
    /// Any status at all, for as long as the pane runs.
    Heard,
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
    first_report: FirstReport,
    idle_seen: bool,
    /// A turn of the agent's is under way: it began when work was reported after idle,
    /// done or nothing, and goes on through a question the harness asks in the middle of it
    /// (it waits, then works again) and through an error it reports.
    in_turn: bool,
    /// The turn under way began with what the board told the pane: its line was entered, or
    /// handed in (or being handed in). Not a turn the person or the harness began with nothing
    /// of the board's in hand. Decided as the turn begins.
    turn_took_telling: bool,
    /// That turn has not asked for its inbox yet, as the line that began it says to.
    turn_to_read: bool,
    state: Option<ProgramState>,
    changed_at_ms: u64,
    /// When the prompt opened during background work. The pane may receive messages while
    /// `in_turn` still protects that work from a Switch or reassignment.
    prompt_open_since: Option<u64>,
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
    /// The one running command still awaiting completion in this session: `(token, upto)`.
    /// A status report can belong to the previous turn and leaves this intact.
    pending_command: Option<(u64, i64)>,
    /// Any key of the person's has reached this terminal since it started (`CID-I1`). Once set,
    /// a `Way::Command` pane never emits `TypeLine` or `PressEnter` for the rest of this run.
    person_touched: bool,
    /// Monotonic counter raised whenever the live conversation could have changed (another
    /// session heard, `session_switched`, a sent harness command, or a new link connection).
    selection: u64,
    /// The conversation named first in the turn under way, or the last one, by a prompt's hook or a call
    /// of its own (`CID-04`). `None` again once the person sent a command of the harness's own, or another
    /// board link came between turns: either may be of another conversation.
    turn_session: Option<String>,
    /// The conversations prompts' hooks named in a turn its harness has reported and [`Telling::status`]
    /// is yet to be told of, as they came. Two settle that neither is proven: no more are kept.
    early_prompts: Vec<String>,
    /// The person sent a prompt of theirs in this pane. Its harness may take it up only later.
    prompt_sent: bool,
    /// Since that turn began, or the pane started, another conversation may have come to be shown:
    /// the person sent a command of the harness's own.
    shown_unsure: bool,
    /// Another than `turn_session` named itself in its turn: which of them is shown is not known, and no
    /// word of either tells. It ends with `turn_session`, or as the next turn begins.
    turn_conflicted: bool,
    /// `selection` at which `self.session` was last proven by this run (`CID-04`).
    proved: Option<u64>,
    /// A durable reminder stands for this member and task (`CID-I5`); blocks all delivery on
    /// `Way::Command` until cleared by a fresh read or explicit start.
    reminder: bool,
    /// The last command-door dispatch never started (`Outcome::NotStarted`); held until the
    /// next event (`more_arrived`, status change, `keys`, `thread_proved`), never by timer.
    door_failed: bool,
    /// Monotonic dispatch token generator for [`Self::command_started`].
    dispatch: u64,
    /// The person ran a command of the harness's own, and nothing has said since that the
    /// screen it may have opened is closed.
    screen_open: bool,
    /// Where one is, that the harness opened it by itself ([`Self::screen_opened`]).
    screen_is_its_own: bool,
    /// The harness's error has stood (not a retry in the middle of a turn, and the host's
    /// look at it is done): `Some(true)` when the pane may be told of a new message (a harness
    /// such as Devin stays in `error` at its prompt until the next message is sent);
    /// `Some(false)` when its provider refused the turn for quota or credit, until whoever
    /// leads the member writes to it.
    error_stood: Option<bool>,
    /// Nothing is typed while the harness reports an error, also one that has stood
    /// ([`Self::never_telling_in_error`]).
    never_in_error: bool,
    /// The harness's commands that open no screen ([`Self::with_no_screen_commands`]).
    no_screen_commands: &'static [&'static str],
    /// The turn the board's line began ended in an error that stood, with nothing read.
    error_retry: Option<ErrorRetry>,
    /// How long after the board's first Enter a pane that has had no turn yet may take to
    /// begin one (`0`: no longer than later turns). See [`Telling::with_first_turn_within_ms`].
    first_turn_within_ms: u64,
    /// The harness has reported work since the pane started: its first turn has begun.
    turn_seen: bool,
    /// The pane is still to be asked, once, to read its role ([`Self::ask_for_role_boot`]).
    role_boot_due: bool,
    /// Until when nothing is typed for want of the session's name
    /// ([`Self::waiting_for_its_session`]).
    session_due_ms: Option<u64>,
}

impl Telling {
    pub fn new(way: Way, settle_ms: u64, now_ms: u64) -> Self {
        Self {
            way,
            settle_ms,
            first_report: FirstReport::Awaited { since_ms: now_ms },
            idle_seen: false,
            in_turn: false,
            turn_took_telling: false,
            turn_to_read: false,
            state: None,
            changed_at_ms: now_ms,
            prompt_open_since: None,
            draft: UnsentInput::default(),
            keys_at_ms: None,
            session: None,
            phase: DeliveryPhase::Idle,
            prompt_revision: 0,
            prompt_held: false,
            told_upto: None,
            told_again: 0,
            pending_command: None,
            person_touched: false,
            selection: 0,
            turn_session: None,
            early_prompts: Vec::new(),
            prompt_sent: false,
            shown_unsure: false,
            turn_conflicted: false,
            proved: None,
            reminder: false,
            door_failed: false,
            dispatch: 0,
            screen_open: false,
            screen_is_its_own: false,
            error_stood: None,
            never_in_error: false,
            no_screen_commands: &[],
            error_retry: None,
            first_turn_within_ms: 0,
            turn_seen: false,
            role_boot_due: false,
            session_due_ms: None,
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

    /// For a harness that may show choices in its error, which would take the board's keys: nothing
    /// is typed there until it reports something else. What it was told before the error is not tried
    /// again by a clock, and for a message it was not told of it is started again
    /// ([`Step::StartAgain`]).
    pub fn never_telling_in_error(mut self) -> Self {
        self.never_in_error = true;
        self
    }

    /// The harness's commands, whole lines, after which its prompt may be typed into: a screen is
    /// taken to be open after any other the person sends.
    pub fn with_no_screen_commands(mut self, commands: &'static [&'static str]) -> Self {
        self.no_screen_commands = commands;
        self
    }

    /// For a pane started to take a conversation up in a harness that opens a picker where it cannot,
    /// and reports idle before that is known: nothing is typed until it names the session it is in.
    pub fn waiting_for_its_session(mut self, now_ms: u64) -> Self {
        self.session_due_ms = Some(now_ms.saturating_add(SESSION_HEARD_WITHIN_MS));
        self
    }

    /// What the harness reports now; `None` when it took its report back. Says whether a
    /// turn of the agent's ended with this.
    pub fn status(&mut self, now_ms: u64, state: Option<ProgramState>) -> bool {
        self.first_report = FirstReport::Heard;
        let before = self.state;
        if before != state {
            self.state = state;
            self.changed_at_ms = now_ms;
            self.prompt_open_since = None;
            // The harness is doing something else now: no screen is up. Its first word that it is at
            // rest says no such thing of one it opened by itself.
            let comes_up = before.is_none() && state == Some(ProgramState::Idle);
            self.screen_open &= self.screen_is_its_own && comes_up;
            self.error_stood = None;
            self.door_failed = false;
            match state {
                // The harness got over its error, or the person went on.
                Some(ProgramState::Working) => self.error_retry = None,
                // An error of its own, no turn of the board's: nothing is told after it by a clock.
                Some(ProgramState::Error) => self.call_off_error_retry(),
                _ => {}
            }
        }
        let told_not_taken = self.told_not_taken();
        match state {
            Some(ProgramState::Idle | ProgramState::Done) => self.idle_seen = true,
            Some(ProgramState::Working) => {
                self.turn_seen = true;
                self.session_due_ms = None;
                // A turn began, and what was sent went with it. A line of the board's that
                // nobody pressed Enter on was not sent: the harness started this turn by
                // itself (a background task that ended, a hook, Codex's moment of work as it
                // starts), and the line is in the prompt still, owed its Enter.
                // A report during a file write can belong to the previous turn.
                // While the prompt is open a repeated Working report can be just a title update.
                // Only the next turn's hook can then say the line was taken.
                if self.prompt_open_since.is_none() {
                    self.sent_went_with_the_turn();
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
        // Any other report than that their turn began leaves them behind.
        let early_prompts = std::mem::take(&mut self.early_prompts);
        if self.in_turn && !was_in_turn {
            self.turn_took_telling = told_not_taken;
            self.turn_to_read = told_not_taken;
            self.forget_turn_session();
            self.shown_unsure = false;
            for session in &early_prompts {
                self.thread_proved(session, Proof::Prompt);
            }
        }
        state.is_some_and(|now| turn_ended(was_in_turn, now))
    }

    fn sent_went_with_the_turn(&mut self) {
        if !self.line_waits_for_enter() && !matches!(self.phase, DeliveryPhase::WritingFile { .. }) {
            self.phase = DeliveryPhase::Idle;
        }
    }

    /// The agent's turn ended while its harness still reports background work. Ignore a late
    /// hook if the harness has already moved on.
    pub fn prompt_opened(&mut self, now_ms: u64) -> bool {
        if !self.is_working() {
            return false;
        }
        self.sent_went_with_the_turn();
        self.prompt_open_since = Some(now_ms);
        true
    }

    /// Whether a hook began a new turn at the open prompt, without a change of harness status.
    pub fn turn_began(&mut self) -> bool {
        if self.prompt_open_since.take().is_none() {
            return false;
        }
        // A new turn also closes any screen the person opened.
        self.screen_open = false;
        self.turn_took_telling = self.told_not_taken();
        self.turn_to_read = self.turn_took_telling;
        self.sent_went_with_the_turn();
        true
    }

    /// Whether nothing went on in the pane yet: no turn, no conversation that named itself, and nothing
    /// the person sent, be it a prompt its harness has yet to take up or a command of its harness's own,
    /// which may have chosen another conversation.
    pub fn untried(&self) -> bool {
        !self.turn_seen && !self.prompt_sent && self.session.is_none() && !self.shown_unsure
    }

    /// Whether the person had a hand in a terminal told by a command: nothing is typed or pressed there
    /// any more (`CID-I1`).
    fn command_touched(&self) -> bool {
        matches!(self.way, Way::Command { .. }) && self.person_touched
    }

    /// Whether a turn of the agent's is under way: see the field.
    pub fn in_turn(&self) -> bool {
        self.in_turn
    }

    /// Whether the agent itself is busy, excluding work its last turn left running.
    pub fn at_work(&self) -> bool {
        self.in_turn && self.prompt_open_since.is_none()
    }

    /// Something of the board's was entered or handed in, and no turn has taken it yet.
    fn told_not_taken(&self) -> bool {
        self.phase != DeliveryPhase::Idle && !self.line_waits_for_enter()
    }

    /// Whether the agent has the board's line in hand and has not read its inbox by it yet: it is
    /// about to, and needs no other word of what waits. What is handed in during a turn is for the
    /// next one.
    pub fn about_to_read(&self) -> bool {
        if self.at_work() {
            self.turn_to_read
        } else {
            self.told_not_taken()
        }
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

    /// The turn [`Self::error_stood`] just ended was no provider's refusal, and read nothing.
    /// Where the board's line began it, the pane is told of the same message once more, after
    /// [`ERROR_RETRY_DELAY_MS`] (`ITR-03`). Never on [`Way::Command`] (`CID-04` rule 3), nor
    /// where the person has had a hand in the pane since the error.
    pub fn retry_after_error(&mut self, now_ms: u64) {
        if self.never_in_error {
            return self.suppress_error_retry();
        }
        if self.error_stood != Some(true)
            || !self.turn_took_telling
            || self.told_upto.is_none()
            || !self.told_again_left()
        {
            return;
        }
        let person_since = self.keys_at_ms.is_some_and(|at| at >= self.changed_at_ms);
        self.error_retry = Some(if person_since {
            ErrorRetry::CalledOff
        } else {
            ErrorRetry::At(now_ms.saturating_add(ERROR_RETRY_DELAY_MS))
        });
    }

    /// The turn [`Self::error_stood`] just ended must not be retried automatically (for example
    /// after a provider refusal or an error-streak rest), even if the harness later returns from
    /// `Error` to `Idle` or `Done` (`ITR-03`).
    pub fn suppress_error_retry(&mut self) {
        if self.told_upto.is_some() && !matches!(self.way, Way::Command { .. }) {
            self.error_retry = Some(ErrorRetry::CalledOff);
        }
    }

    fn call_off_error_retry(&mut self) {
        if let Some(retry) = &mut self.error_retry {
            *retry = ErrorRetry::CalledOff;
        }
    }

    /// Why this pane is not yet at rest, or `None` when [`Self::at_rest`] is `true`.
    /// Single source of truth: `self.at_rest(now_ms) == self.rest_blocker(now_ms).is_none()`.
    pub fn rest_blocker(&self, now_ms: u64) -> Option<RestBlocker> {
        if !self.idle_seen {
            let never_reported = self.never_reported();
            return Some(RestBlocker::Hold(if never_reported { Hold::NeverReported } else { Hold::Starting }));
        }
        if self.in_turn {
            return Some(RestBlocker::Hold(match self.state {
                Some(ProgramState::Blocked) => Hold::Blocked,
                Some(ProgramState::Error) => Hold::Errored,
                _ => Hold::Working,
            }));
        }
        if self.prompt_held {
            return Some(RestBlocker::PromptHeld);
        }
        if !matches!(self.phase, DeliveryPhase::Idle | DeliveryPhase::NotStarted) {
            return Some(RestBlocker::Delivering);
        }
        if let Err(hold) = self.may_write_with(now_ms, self.error_stood.is_some()) {
            return Some(RestBlocker::Hold(hold));
        }
        None
    }

    /// Whether the pane may be ended and started again now with nothing cut: its harness has
    /// reported idle and stayed so for its settle time, no turn is under way, nothing of the
    /// board's is being told to it, the person has nothing in its prompt and has left it
    /// alone, and no screen of the harness's own is open. A coordinator whose model was
    /// changed within its harness is started again on its conversation then.
    pub fn at_rest(&self, now_ms: u64) -> bool {
        self.rest_blocker(now_ms).is_none()
    }

    /// Keys the person typed into the pane. Says whether they sent the agent something of theirs.
    pub fn keys(&mut self, now_ms: u64, bytes: &[u8]) -> bool {
        self.person_touched = true;
        self.early_prompts.clear();
        self.door_failed = false;
        self.keys_at_ms = Some(now_ms);
        self.call_off_error_retry();
        // While the harness reports a question of its own (may it run this, which of these,
        // sign in), the keys go to the question and not to the prompt: the key that answers
        // it is no draft, and an Enter there is not the Enter for a line in the prompt.
        // A held board line may have no tracked text. Only a standalone Ctrl+C
        // outside a paste or escape sequence clears it. The parser accepts a lone
        // CR in precisely those states, even after a completed CSI with parameters.
        // Query a copy so no Enter is recorded on the real draft.
        let blocked = self.state == Some(ProgramState::Blocked);
        let standalone_ctrl_c = !blocked && bytes == b"\x03" && {
            let mut probe = self.draft.clone();
            probe.feed(b"\r");
            probe.take_enter_sent()
        };
        let cleared = self.prompt_held && standalone_ctrl_c;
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
            if let DeliveryPhase::LineInPrompt { upto, person_entered: false, .. } = self.phase {
                self.phase = DeliveryPhase::Idle;
                if matches!(self.way, Way::Command { .. }) && cleared && self.told_upto == Some(upto) {
                    self.forget_told();
                }
            }
        } else if !self.prompt_held && matches!(self.way, Way::Command { .. }) && standalone_ctrl_c {
            if let DeliveryPhase::LineInPrompt { upto, person_entered: false, .. } = self.phase {
                self.phase = DeliveryPhase::Idle;
                if self.told_upto == Some(upto) {
                    self.forget_told();
                }
            }
        }
        if enter_sent {
            if let DeliveryPhase::LineInPrompt { person_entered, at_ms, .. } = &mut self.phase {
                *person_entered = true;
                *at_ms = now_ms;
            }
        }
        if let Some(command) = self.draft.take_command_sent() {
            let opens_none = self.no_screen_commands.iter().any(|known| known.eq_ignore_ascii_case(&command));
            if !opens_none || self.state == Some(ProgramState::Error) {
                self.screen_open = true;
                self.screen_is_its_own = false;
            }
            // Any sent harness command (`/new`, `/resume`, `/fork`, `/model`, ...) may have
            // switched conversations without reporting anything; Esc never restores proof.
            self.shown_unsure = true;
            self.forget_turn_session();
            self.selection = self.selection.wrapping_add(1);
        } else if closes_a_screen(bytes) {
            self.screen_open = false;
        }
        if self.phase == DeliveryPhase::NotStarted {
            // The person has had a hand in the pane: whatever kept the line from starting a
            // turn, they have seen it. The pane is told afresh once they leave it alone.
            self.phase = DeliveryPhase::Idle;
            self.forget_told();
        }
        let wrote = self.draft.take_text_sent();
        self.prompt_sent |= wrote;
        wrote
    }

    /// Whether the person typed something into the prompt and did not send it.
    pub fn unsent_input(&self) -> bool {
        self.draft.pending()
    }

    /// Whatever comes to the head next is told anew, and once more.
    fn forget_told(&mut self) {
        self.told_upto = None;
        self.told_again = 0;
        self.error_retry = None;
    }

    /// Reopen the missed-read budget without dropping any in-flight delivery or refusal.
    pub fn link_restored(&mut self) {
        self.told_again = 0;
        if self.phase == DeliveryPhase::Idle {
            self.forget_told();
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
        self.door_failed = false;
        if self.phase == DeliveryPhase::Idle {
            self.forget_told();
        }
        // Whoever leads the member wrote to it after a standing refusal: try once more.
        if self.error_stood == Some(false) {
            self.error_stood = Some(true);
        }
    }

    /// The session it is in, as the harness last named it.
    pub fn known_session(&self) -> Option<&str> {
        self.session.as_deref()
    }

    /// The harness opened a screen by itself, which would take the board's keys: nothing is typed
    /// until the person closes it, or the harness reports something else.
    pub fn screen_opened(&mut self) {
        self.screen_open = true;
        self.screen_is_its_own = true;
    }

    /// Whether nothing is typed until something is heard that a session's name may be
    /// ([`Self::session`]): nothing else may follow it that would have the pane looked at again.
    pub fn held_for_a_session(&self) -> bool {
        self.session_due_ms.is_some() || self.screen_open
    }

    /// What the harness calls the agent's session, as heard (never proves the conversation on
    /// `Way::Command`: see [`Self::thread_proved`]).
    pub fn session(&mut self, session: &str) {
        self.session_due_ms = None;
        if self.session.as_deref() != Some(session) {
            // Another session than the one known: void any earlier proof, and the person's
            // command that began it (`/clear`, `/new` typed in the pane, which reports no work
            // and no idle again) opened no screen that stays.
            if self.session.is_some() {
                self.selection = self.selection.wrapping_add(1);
                self.screen_open = false;
                if matches!(self.phase, DeliveryPhase::WritingFile { .. }) {
                    self.phase = DeliveryPhase::Idle;
                }
            }
            self.prompt_revision = self.prompt_revision.wrapping_add(1);
            self.session = Some(session.to_owned());
            self.pending_command = None;
        }
    }

    /// The pane left the session it was in for `session`, another of the same harness
    /// (`/clear`, `/new`, `/resume`, `/fork` typed in it), whether or not one was known before:
    /// the command that did it opened no screen that stays, and what the pane was told in the
    /// session it left is no telling of the new one's, which is told afresh. A line of the
    /// board's in the prompt still owed its Enter, and a turn under way, keep their telling; the
    /// person's last key still keeps the board's hands off it for its while.
    pub fn session_switched(&mut self, session: &str) {
        self.early_prompts.clear();
        if self.session.is_none() || self.session.as_deref() == Some(session) {
            self.selection = self.selection.wrapping_add(1);
        }
        if self.session.as_deref() == Some(session) {
            self.prompt_revision = self.prompt_revision.wrapping_add(1);
        }
        self.session(session);
        self.pending_command = None;
        self.screen_open = false;
        self.forget_told();
        if matches!(self.phase, DeliveryPhase::WritingFile { .. }) || (!self.in_turn && !self.line_waits_for_enter()) {
            self.phase = DeliveryPhase::Idle;
        }
    }

    /// As [`Self::session_switched`], carrying forward a fresh proof recorded at `proved_at` for
    /// `session` when nothing has advanced `selection` in between (so archiving a left
    /// conversation right after proving the new one does not immediately void that very proof).
    pub fn session_switched_keeping_proof(&mut self, session: &str, proved_at: u64) {
        let keep =
            self.session.as_deref() == Some(session) && self.proved == Some(proved_at) && self.selection == proved_at;
        self.session_switched(session);
        if keep {
            self.proved = Some(self.selection);
        }
    }

    /// Current conversation-selection generation (`CID-04`).
    pub fn selection(&self) -> u64 {
        self.selection
    }

    /// Called by the host when a board-link connection after the run's first becomes ready: voids any
    /// earlier conversation proof (`CID-04`, `CID-06`).
    pub fn selection_changed(&mut self) {
        self.early_prompts.clear();
        if !self.in_turn {
            self.forget_turn_session();
        }
        self.selection = self.selection.wrapping_add(1);
    }

    fn forget_turn_session(&mut self) {
        self.turn_session = None;
        self.turn_conflicted = false;
    }

    /// Records a root conversation proven by this run itself (`CID-04`). A conversation left at work runs
    /// on: its hooks come late, and it calls on the board link of the one shown until that one has its own
    /// (Codex 0.180.0 starts a server for each as it needs it). So a prompt's hook proves one only in a turn
    /// under way, before the person sent a command there. Of two that name themselves in one turn, neither
    /// is proven, however often and in whichever way it does: the one left may have been the first. The next
    /// turn tells, or a call after a command of the person's or, between turns, on another link. Between turns
    /// another than the one named in the last proves nothing. What proves nothing is not heard either.
    pub fn thread_proved(&mut self, session: &str, how: Proof) -> bool {
        if self.turn_conflicted || (how == Proof::Prompt && (!self.in_turn || self.shown_unsure)) {
            return false;
        }
        if self.turn_session.as_deref().is_some_and(|named| named != session) {
            if self.in_turn {
                self.turn_conflicted = true;
                self.selection = self.selection.wrapping_add(1);
            }
            return false;
        }
        self.turn_session = Some(session.to_owned());
        self.session(session);
        self.proved = Some(self.selection);
        self.door_failed = false;
        true
    }

    /// A prompt's hook names `session` in a turn its harness has reported, and [`Self::status`] is yet to
    /// be told of (`T-3546`). It proves nothing until then, and is judged then as any in its turn
    /// ([`Self::thread_proved`]). A key of the person's, another conversation or any other report drops it.
    pub fn prompt_named_early(&mut self, session: &str) {
        if self.early_prompts.len() < 2 && !self.early_prompts.iter().any(|named| named == session) {
            self.early_prompts.push(session.to_owned());
        }
    }

    /// The conversation named first in the turn under way, or the last one, proven or not: see the field.
    pub fn turn_session(&self) -> Option<&str> {
        self.turn_session.as_deref()
    }

    /// Whether a session is known and its proof matches the current selection (`CID-04`).
    pub fn thread_fresh(&self) -> bool {
        self.session.is_some() && self.proved == Some(self.selection)
    }

    /// Sets whether a durable unresolved reminder stands for this member and task (`CID-04`).
    pub fn reminder_unresolved(&mut self, unresolved: bool) {
        let cleared = self.reminder && !unresolved;
        self.reminder = unresolved;
        if cleared && self.phase == DeliveryPhase::Idle {
            self.told_upto = None;
        }
    }

    /// Whether an unresolved reminder stands for this pane (`CID-04`).
    pub fn reminder(&self) -> bool {
        self.reminder
    }

    /// How long to allow for a delayed Working after a receipt. Use the
    /// door that delivered the line, including a command's typed first line.
    pub fn turn_start_grace_ms(&self) -> u64 {
        match self.phase {
            DeliveryPhase::HandedIn { grace_ms, .. } => grace_ms,
            DeliveryPhase::Entered { .. } | DeliveryPhase::LineInPrompt { .. } => TYPED_GRACE_MS,
            _ => match self.way {
                Way::File => DOOR_GRACE_MS,
                Way::Command { taken_within_ms, .. } if self.thread_fresh() => taken_within_ms,
                _ => TYPED_GRACE_MS,
            },
        }
    }

    /// The agent asked for its inbox and was given what it had read already: no receipt, but the
    /// line it was told by is answered.
    pub fn read_again(&mut self) {
        self.turn_to_read = false;
    }

    /// The agent read its inbox: the receipt.
    pub fn read(&mut self) {
        self.pending_command = None;
        self.reminder = false;
        self.turn_to_read = false;
        // A line nobody pressed Enter on is in the prompt still, whoever read meanwhile: it
        // is owed its Enter, and is not forgotten for another line to be typed on top of it.
        if !self.line_waits_for_enter() {
            self.phase = DeliveryPhase::Idle;
        }
        // What it was told of, it has read: whatever comes to the head next is told anew,
        // one that was the head before something went ahead of it too.
        self.forget_told();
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

    /// Its launch gave the pane no role: it is to be asked once to read it, until a line of the
    /// board's goes in, whichever it is.
    pub fn ask_for_role_boot(&mut self) {
        self.role_boot_due = true;
    }

    pub fn role_boot_due(&self) -> bool {
        self.role_boot_due
    }

    /// The line itself survives mail arriving and cancelling the need for a new role request.
    pub fn role_boot_in_prompt(&self) -> bool {
        matches!(self.phase, DeliveryPhase::LineInPrompt { upto: ROLE_BOOT_HEAD, person_entered: false, .. })
    }

    /// The harness was started on the role request as its initial prompt: nothing goes in until
    /// that turn begins, or the harness has had its time to begin it.
    pub fn role_boot_launched(&mut self, now_ms: u64) {
        let grace = DOOR_GRACE_MS.max(self.first_turn_within_ms);
        self.phase = DeliveryPhase::RoleBootSubmitted { until_ms: now_ms.saturating_add(grace) };
    }

    pub fn role_boot_submitted(&self) -> bool {
        matches!(self.phase, DeliveryPhase::RoleBootSubmitted { .. })
    }

    /// Expire even when the link is held. This retires only the wait for a turn, never
    /// the command door's durable reminder or the need for a verified first read.
    pub fn expire_role_boot(&mut self, now_ms: u64) {
        if matches!(self.phase, DeliveryPhase::RoleBootSubmitted { until_ms } if now_ms >= until_ms) {
            self.phase = DeliveryPhase::Idle;
            self.forget_told();
        }
    }

    /// Since when the pane's harness has reported no status at all: the pane's start. `None` once
    /// it has reported any.
    pub fn unreported_since(&self) -> Option<u64> {
        match self.first_report {
            FirstReport::Awaited { since_ms } | FirstReport::Overdue { since_ms } => Some(since_ms),
            FirstReport::Heard => None,
        }
    }

    /// The host has waited long enough for the harness's first report: the pane is held for that
    /// ([`Hold::NeverReported`]) until its harness reports anything. Says whether that is news:
    /// not where it was said before, nor where a report came meanwhile.
    pub fn give_up_on_first_report(&mut self) -> bool {
        let FirstReport::Awaited { since_ms } = self.first_report else { return false };
        self.first_report = FirstReport::Overdue { since_ms };
        true
    }

    pub fn never_reported(&self) -> bool {
        matches!(self.first_report, FirstReport::Overdue { .. })
    }

    /// Whether the harness has reported idle, or the end of a turn, since it started.
    pub fn idle_seen(&self) -> bool {
        self.idle_seen
    }

    /// Whether the harness has reported work since the pane started.
    pub fn turn_seen(&self) -> bool {
        self.turn_seen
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
            never_reported: self.never_reported(),
            state: self.state,
            unchanged_for_ms: now_ms.saturating_sub(self.changed_at_ms),
            settle_ms: self.settle_ms,
            unsent_input: self.draft.pending(),
        }
    }

    /// Whether a key of the board's may go into the pane now.
    fn may_write(&self, now_ms: u64) -> Result<(), Hold> {
        self.may_write_with(now_ms, self.error_stood == Some(true) && !self.never_in_error)
    }

    fn may_write_with(&self, now_ms: u64, allow_stood_error: bool) -> Result<(), Hold> {
        let mut facts = self.facts(now_ms);
        // Once an error has stood (not a retry in the middle of a turn), harnesses such as
        // Devin stay in `error` at their prompt until the next message is sent.
        if facts.state == Some(ProgramState::Error) && allow_stood_error {
            facts.state = Some(ProgramState::Done);
        }
        // Apply the usual prompt safeguards to typing alone. The terminal stays Working.
        if let Some(since) = self.prompt_open_since {
            facts.state = Some(ProgramState::Done);
            facts.unchanged_for_ms = now_ms.saturating_sub(since);
        }
        if let Err(hold) = may_point(&facts) {
            return Err(if hold == Hold::UnsentInput && self.draft.unsure() { Hold::DraftUnsure } else { hold });
        }
        if self.session_due_ms.is_some_and(|due| now_ms < due) {
            return Err(Hold::Starting);
        }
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

    /// Whether the board has yet to tell the pane once more of what it was told of. `TOLD_AGAIN`
    /// never applies to `Way::Command` (`CID-04` rule 3).
    fn told_again_left(&self) -> bool {
        !matches!(self.way, Way::Command { .. }) && self.told_again < TOLD_AGAIN
    }

    /// Whether the pane may be told once more now of what it was told of and did not read. After
    /// a turn that ended in an error, only once that turn's retry is due.
    fn may_tell_again(&self, now_ms: u64) -> bool {
        self.told_again_left()
            && match self.error_retry {
                Some(ErrorRetry::At(at)) => now_ms >= at,
                Some(ErrorRetry::CalledOff) => false,
                None => self.state != Some(ProgramState::Error),
            }
    }

    /// What to do now. `newest` is the message the member is brought next (the head of what
    /// waits for it; the name is from when a member read everything at once), `None` when it
    /// has read everything. `door_full` says the door's file is still there, not yet taken.
    pub fn next(&mut self, now_ms: u64, newest: Option<i64>, door_full: bool) -> Step {
        self.expire_role_boot(now_ms);
        if newest != self.told_upto {
            // Read, given to another, or behind something newer: no retry is owed for it.
            self.call_off_error_retry();
        }
        let command_touched = self.command_touched();
        match self.phase {
            DeliveryPhase::Idle => {}
            DeliveryPhase::WritingFile { .. } | DeliveryPhase::RoleBootSubmitted { .. } | DeliveryPhase::NotStarted => {
                return Step::Nothing;
            }
            DeliveryPhase::LineInPrompt { upto, at_ms, person_entered } => {
                let since = now_ms.saturating_sub(at_ms);
                if person_entered {
                    // The person already pressed Enter on the board's line (`ARCH-26`): do NOT
                    // send a duplicate Enter. Wait `TYPED_GRACE_MS` for the turn to start, or as
                    // long as a first one may take; if nothing started, clear back to Idle so
                    // normal telling can resume once the person leaves the pane alone.
                    if since < TYPED_GRACE_MS {
                        return Step::Nothing;
                    }
                    if command_touched && self.told_upto == Some(upto) {
                        self.forget_told();
                    }
                    if self.first_turn_may_begin(now_ms) {
                        return Step::Nothing;
                    }
                    self.phase = DeliveryPhase::Idle;
                } else if command_touched {
                    // `CID-I1`: after the person's first key in a Codex terminal, never press
                    // Enter again in this run.
                    if self.prompt_held {
                        return Step::Nothing;
                    }
                    self.phase = DeliveryPhase::Idle;
                    if self.told_upto == Some(upto) {
                        self.forget_told();
                    }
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
            DeliveryPhase::Entered { upto, at_ms, attempts, .. } => {
                let since = now_ms.saturating_sub(at_ms);
                if since < TYPED_GRACE_MS {
                    return Step::Nothing;
                }
                if command_touched && self.told_upto == Some(upto) {
                    // The next turn may be the line's or one of the person's: what it leaves unread is
                    // told anew.
                    self.forget_told();
                }
                // A first turn that may still begin: the line is in the harness's hands, and
                // nothing more is done to the pane until its while is over.
                if self.first_turn_may_begin(now_ms) {
                    return Step::Nothing;
                }
                if command_touched {
                    // `CID-I1`: never press Enter again once the person has touched the pane.
                    self.phase = DeliveryPhase::Idle;
                } else if attempts > ENTER_AGAIN {
                    self.phase = DeliveryPhase::NotStarted;
                    return Step::Nothing;
                } else if self.may_write(now_ms).is_ok() {
                    return Step::PressEnter;
                } else {
                    return Step::Nothing;
                }
            }
            DeliveryPhase::HandedIn { at_ms, grace_ms, .. } => {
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
                // Handed in, and no turn started: this wait is over. On `Way::Command`,
                // `reminder` stays standing so nothing is retried or typed (`CID-I5`, `CID-I6`).
                self.phase = DeliveryPhase::Idle;
            }
        }

        // What there is to tell: something no pane was told of, or (on typed/file doors only)
        // once more, something this pane was told of and did not read.
        let upto = match (self.owed(newest), newest) {
            (Some(owed), _) => owed,
            (None, Some(newest)) if self.may_tell_again(now_ms) => newest,
            _ => return Step::Nothing,
        };
        if self.may_write(now_ms).is_err() {
            let for_its_error_alone =
                self.never_in_error && self.may_write_with(now_ms, self.error_stood == Some(true)).is_ok();
            return if for_its_error_alone { Step::StartAgain { upto } } else { Step::Nothing };
        }
        match self.way {
            Way::Typed { .. } => Step::TypeLine { upto },
            Way::File => {
                if door_full {
                    Step::Nothing
                } else {
                    Step::HandIn { upto }
                }
            }
            Way::Command { .. } => {
                if self.reminder {
                    Step::Nothing
                } else if self.thread_fresh() {
                    if self.door_failed {
                        Step::Nothing
                    } else if let Some(session) = &self.session {
                        Step::Run { session: session.clone(), upto, selection: self.selection }
                    } else {
                        Step::Nothing
                    }
                } else if !self.person_touched {
                    Step::TypeLine { upto }
                } else if self.untried() {
                    // A key or a click of the person's and no turn: only a turn proves the conversation,
                    // and only the line would begin one. Started again, it is started on the line.
                    Step::StartAgain { upto }
                } else {
                    Step::Nothing
                }
            }
        }
    }

    fn record_told(&mut self, upto: i64) {
        self.error_retry = None;
        if self.told_upto == Some(upto) {
            // Told of this one before, and not read.
            self.told_again += 1;
        } else {
            // Something new to tell is a new reason to tell it, and once more.
            self.told_upto = Some(upto);
            self.told_again = 0;
        }
    }

    /// The pane may not be started again for `upto` ([`Step::StartAgain`]): that is not asked for again
    /// until something more arrives. Should the harness get over its error, it is told of it then.
    pub fn not_started_again(&mut self, upto: i64) {
        self.record_told(upto);
    }

    /// The line is in the prompt.
    pub fn line_typed(&mut self, now_ms: u64, upto: i64) {
        self.prompt_revision = self.prompt_revision.wrapping_add(1);
        self.record_told(upto);
        self.phase = DeliveryPhase::LineInPrompt { upto, at_ms: now_ms, person_entered: false };
    }

    pub fn enter_pressed(&mut self, now_ms: u64) {
        self.role_boot_due = false;
        self.phase = match self.phase {
            DeliveryPhase::LineInPrompt { upto: ROLE_BOOT_HEAD, .. } => {
                let grace = if self.turn_seen { TYPED_GRACE_MS } else { TYPED_GRACE_MS.max(self.first_turn_within_ms) };
                DeliveryPhase::RoleBootSubmitted { until_ms: now_ms.saturating_add(grace) }
            }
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
        self.role_boot_due = false;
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

    /// The host runs at most one command for this pane at a time; returns its dispatch token.
    pub fn command_started(&mut self, upto: i64) -> u64 {
        self.role_boot_due = false;
        self.dispatch = self.dispatch.wrapping_add(1);
        let token = self.dispatch;
        self.pending_command = Some((token, upto));
        token
    }

    /// Completes the pending command matching `token`. A mismatched or stale token returns
    /// `false` and changes nothing. `NotStarted` marks `door_failed` and returns `false`.
    /// `Exit(_)` and `TimedOut` wait `taken_within_ms` as `handed_in` does and never fall back
    /// to typing (`CID-04` rule 4).
    pub fn command_ended(&mut self, now_ms: u64, token: u64, outcome: Outcome) -> bool {
        let Some((pending, upto)) = self.pending_command else { return false };
        if pending != token {
            return false;
        }
        self.pending_command = None;
        match outcome {
            Outcome::NotStarted => {
                self.door_failed = true;
                self.phase = DeliveryPhase::Idle;
                false
            }
            Outcome::Exit(_) | Outcome::TimedOut => {
                self.handed_in(now_ms, upto);
                true
            }
        }
    }

    /// The door's file is written, or the harness's command was run.
    pub fn handed_in(&mut self, now_ms: u64, upto: i64) {
        let grace_ms = match self.way {
            Way::Command { taken_within_ms, .. } => {
                self.reminder = true;
                taken_within_ms
            }
            Way::Typed { .. } | Way::File => DOOR_GRACE_MS,
        };
        self.record_told(upto);
        self.phase = if upto == ROLE_BOOT_HEAD {
            DeliveryPhase::RoleBootSubmitted { until_ms: now_ms.saturating_add(grace_ms) }
        } else {
            DeliveryPhase::HandedIn { upto, at_ms: now_ms, grace_ms, stuck: false }
        };
    }

    /// Until when the board waits for the pane's first turn to begin, its Enters used up: set
    /// only while Enter was pressed as often as the board does, or may not be any more, or the
    /// person pressed it, no turn has been seen since the pane started, and its harness allows a
    /// first turn longer ([`Self::with_first_turn_within_ms`]).
    fn first_turn_until_ms(&self) -> Option<u64> {
        let entered_at_ms = match self.phase {
            DeliveryPhase::Entered { first_at_ms, attempts, .. }
                if attempts > ENTER_AGAIN || self.command_touched() =>
            {
                first_at_ms
            }
            DeliveryPhase::LineInPrompt { at_ms, person_entered: true, .. } => at_ms,
            _ => return None,
        };
        let longer = !self.turn_seen && self.first_turn_within_ms > 0;
        longer.then(|| entered_at_ms.saturating_add(self.first_turn_within_ms))
    }

    /// Whether that while is still on.
    fn first_turn_may_begin(&self, now_ms: u64) -> bool {
        self.first_turn_until_ms().is_some_and(|until| now_ms < until)
    }

    /// Why the member's unread messages are not getting to it, when they are not. A harness that
    /// never reported is said with nothing unread too: no message could get to it.
    pub fn held(&self, now_ms: u64, newest: Option<i64>) -> Option<Hold> {
        if self.never_reported() {
            return Some(Hold::NeverReported);
        }
        newest?;
        let command_touched = self.command_touched();
        match self.phase {
            DeliveryPhase::NotStarted => return Some(Hold::ToldNotStarted),
            DeliveryPhase::HandedIn { stuck: true, .. } => return Some(Hold::DoorNotTaken),
            DeliveryPhase::WritingFile { .. }
            | DeliveryPhase::HandedIn { stuck: false, .. }
            | DeliveryPhase::RoleBootSubmitted { .. } => return None,
            // Its first turn may still begin: starting, not stuck (whatever else holds it, a
            // question or the person at it, is said first).
            _ if self.first_turn_may_begin(now_ms) => {
                return self.may_write(now_ms).err().or(Some(Hold::Starting));
            }
            DeliveryPhase::LineInPrompt { person_entered: false, .. } if command_touched && !self.prompt_held => {}
            DeliveryPhase::LineInPrompt { .. } | DeliveryPhase::Entered { .. } => {
                return self.may_write(now_ms).err();
            }
            DeliveryPhase::Idle => {}
        }
        if self.owed(newest).is_none() {
            // The error stays the reason while its retry waits or is called off, also where the
            // harness has gone back to its prompt.
            match self.state {
                Some(ProgramState::Error) => return Some(Hold::Errored),
                Some(ProgramState::Idle | ProgramState::Done) if self.error_retry.is_some() => {
                    return Some(Hold::Errored);
                }
                _ => {}
            }
            // Told once more, it is not given up on while the turn that telling began is under
            // way: it may still read in it. That turn is shown as what it is. Any other turn,
            // however soon it began after, hides nothing. `TOLD_AGAIN` never applies to
            // `Way::Command`.
            if !matches!(self.way, Way::Command { .. })
                && self.told_again >= TOLD_AGAIN
                && !(self.at_work() && self.turn_took_telling)
            {
                return Some(Hold::ToldNotRead);
            }
        }
        if let Err(hold) = self.may_write(now_ms) {
            return Some(hold);
        }
        if matches!(self.way, Way::Command { .. }) {
            if self.reminder {
                // While its command still runs, what becomes of it is not known yet.
                return self.pending_command.is_none().then_some(Hold::ReminderUnresolved);
            }
            if self.door_failed {
                return Some(Hold::DoorFailed);
            }
            if self.phase == DeliveryPhase::Idle
                && self.owed(newest).is_none()
                && self.state != Some(ProgramState::Error)
                && !(self.at_work() && self.turn_took_telling)
            {
                return Some(Hold::ReminderUnresolved);
            }
            if self.person_touched && !self.thread_fresh() {
                return Some(Hold::ThreadUnconfirmed);
            }
        }
        None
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
        let command_touched = self.command_touched();
        match self.phase {
            DeliveryPhase::LineInPrompt { at_ms, person_entered: false, .. } if !command_touched => {
                if let Way::Typed { enter_after_ms } | Way::Command { enter_after_ms, .. } = self.way {
                    consider(at_ms.saturating_add(enter_after_ms));
                }
            }
            DeliveryPhase::LineInPrompt { person_entered: false, .. } => {}
            DeliveryPhase::LineInPrompt { at_ms, person_entered: true, .. } => {
                consider(at_ms.saturating_add(TYPED_GRACE_MS));
                if let Some(until) = self.first_turn_until_ms() {
                    consider(until);
                }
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
            DeliveryPhase::RoleBootSubmitted { until_ms } => consider(until_ms),
            DeliveryPhase::Idle | DeliveryPhase::WritingFile { .. } | DeliveryPhase::NotStarted => {}
        }
        if matches!(self.state, Some(ProgramState::Idle | ProgramState::Done))
            || (self.state == Some(ProgramState::Error) && self.error_stood.is_some())
        {
            consider(self.changed_at_ms.saturating_add(self.settle_ms));
        }
        if let Some(since) = self.prompt_open_since {
            consider(since.saturating_add(self.settle_ms));
        }
        if let Some(at) = self.keys_at_ms {
            consider(at.saturating_add(PERSON_QUIET_MS));
        }
        if let Some(ErrorRetry::At(at)) = self.error_retry {
            consider(at);
        }
        if let Some(due) = self.session_due_ms {
            consider(due);
        }
        earliest
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProgramState::{Blocked, Done, Idle, Working};

    /// agy 1.6.5's own order, as recorded (2026-12-29): `working` stays while a background command
    /// runs, and only its hooks tell of the turns that end and begin meanwhile.
    fn agy_waiting_on_its_background() -> Telling {
        let mut t = Telling::new(Way::Typed { enter_after_ms: 300 }, 1_500, 0);
        t.status(0, Some(Idle));
        t.status(2_000, Some(Working));
        assert!(!t.turn_began(), "the harness's own report began this one");
        t
    }

    #[test]
    fn a_pane_is_told_at_its_open_prompt_while_background_work_goes_on() {
        let mut t = agy_waiting_on_its_background();
        // Its turn is under way, or no hook said it is over: held as ever, however long.
        assert_eq!((t.next(60_000, Some(7), false), t.held(60_000, Some(7))), (Step::Nothing, Some(Hold::Working)));
        t.prompt_opened(60_000);
        assert_eq!((t.next(61_000, Some(7), false), t.held(61_000, Some(7))), (Step::Nothing, Some(Hold::Settling)));
        assert_eq!(t.next_deadline_ms(61_000), Some(61_500));
        assert_eq!((t.next(61_500, Some(7), false), t.held(61_500, Some(7))), (Step::TypeLine { upto: 7 }, None));
        t.line_typed(61_500, 7);
        assert_eq!(t.next(61_800, Some(7), false), Step::PressEnter);
        t.enter_pressed(61_800);
        t.status(61_820, Some(Working)); // a title update before the next hook
        assert!(t.about_to_read());
        // The turn that line began, by its hook alone: not pressed or typed again in it.
        assert!(t.turn_began() && t.about_to_read() && t.at_work());
        for now in [66_000, 90_000] {
            assert_eq!((t.next(now, Some(7), false), t.held(now, Some(7))), (Step::Nothing, Some(Hold::Working)));
        }
        t.read();
        // The next message is told as that turn is over too, the background still at work.
        assert_eq!(t.next(91_000, Some(8), false), Step::Nothing);
        t.prompt_opened(92_000);
        assert_eq!(t.next(93_500, Some(8), false), Step::TypeLine { upto: 8 });
    }

    #[test]
    fn background_work_keeps_a_pane_from_rest_and_from_being_given_up() {
        let mut t = agy_waiting_on_its_background();
        t.prompt_opened(10_000);
        for now in [10_000, 60_000, 4_800_000] {
            assert_eq!(t.rest_blocker(now), Some(RestBlocker::Hold(Hold::Working)));
            assert!(t.in_turn() && !t.at_rest(now) && t.calm_for_reassignment(now).is_err());
            assert_eq!(t.exhausted_unread(now, Some(7)), None);
        }
        // The background is over: agy has a turn of its own, then says so. That is the turn's end.
        assert!(t.turn_began());
        assert!(t.status(4_900_000, Some(Done)));
        assert!(t.at_rest(4_901_500));
    }

    #[test]
    fn the_person_at_an_open_prompt_holds_the_board_as_at_any_other() {
        let mut t = agy_waiting_on_its_background();
        t.prompt_opened(10_000);
        t.keys(12_000, b"a draft");
        assert_eq!(t.held(60_000, Some(7)), Some(Hold::UnsentInput));
        t.keys(60_000, b"\r");
        assert_eq!(t.held(60_500, Some(7)), Some(Hold::PersonAtIt));
        // A command of theirs may have opened a screen, until its turn begins.
        t.keys(61_000, b"/plan the rest");
        t.keys(61_000, b"\r");
        assert_eq!(t.held(90_000, Some(7)), Some(Hold::ScreenOpen));
        // Their message began a turn: at work, and none of the board's telling.
        assert!(t.turn_began() && !t.about_to_read());
        assert_eq!(t.held(90_000, Some(7)), Some(Hold::Working));
        t.prompt_opened(95_000);
        assert_eq!(t.next(96_500, Some(7), false), Step::TypeLine { upto: 7 });
    }

    #[test]
    fn a_turn_agy_begins_by_itself_leaves_a_typed_line_its_enter() {
        let mut t = agy_waiting_on_its_background();
        t.prompt_opened(10_000);
        t.line_typed(11_500, 7);
        // The background ended between the line and its Enter.
        assert!(t.turn_began() && !t.about_to_read() && t.line_waits_for_enter());
        assert_eq!(t.next(11_800, Some(7), false), Step::Nothing);
        t.status(12_000, Some(Done));
        assert_eq!(t.next(13_500, Some(7), false), Step::PressEnter);
        // The same where other work still runs, and only the hook says that turn is over.
        let mut t = agy_waiting_on_its_background();
        t.prompt_opened(10_000);
        t.line_typed(11_500, 7);
        t.turn_began();
        t.prompt_opened(12_000);
        assert_eq!(t.next(13_500, Some(7), false), Step::PressEnter);
    }

    #[test]
    fn a_missed_hook_costs_no_message() {
        // The start's: Enter alone is pressed again, never the line, until the read.
        let mut t = agy_waiting_on_its_background();
        t.prompt_opened(10_000);
        t.line_typed(11_500, 7);
        let mut now = 11_800;
        for _ in 0..=ENTER_AGAIN {
            assert_eq!(t.next(now, Some(7), false), Step::PressEnter);
            t.enter_pressed(now);
            now += TYPED_GRACE_MS;
        }
        assert_eq!((t.next(now, Some(7), false), t.held(now, Some(7))), (Step::Nothing, Some(Hold::ToldNotStarted)));
        t.read();
        assert_eq!(t.next(now, Some(8), false), Step::TypeLine { upto: 8 });
        // The end's: held until the harness itself reports done.
        let mut t = agy_waiting_on_its_background();
        assert_eq!(t.held(4_800_000, Some(7)), Some(Hold::Working));
        t.status(4_900_000, Some(Done));
        assert_eq!(t.next(4_901_500, Some(7), false), Step::TypeLine { upto: 7 });
    }

    #[test]
    fn told_twice_at_an_open_prompt_and_not_read_is_said() {
        let mut t = agy_waiting_on_its_background();
        let mut now = 10_000;
        for _ in 0..2 {
            t.prompt_opened(now);
            now += 1_500;
            assert_eq!(t.next(now, Some(7), false), Step::TypeLine { upto: 7 });
            t.line_typed(now, 7);
            t.enter_pressed(now + 300);
            assert!(t.turn_began());
            now += 10_000;
        }
        t.prompt_opened(now);
        now += 1_500;
        assert_eq!((t.next(now, Some(7), false), t.held(now, Some(7))), (Step::Nothing, Some(Hold::ToldNotRead)));
        t.more_arrived();
        assert_eq!(t.next(now, Some(7), false), Step::TypeLine { upto: 7 });
    }

    #[test]
    fn an_open_prompt_is_only_said_of_a_harness_at_work_and_any_other_report_ends_it() {
        let mut t = Telling::new(Way::Typed { enter_after_ms: 300 }, 1_500, 0);
        t.prompt_opened(0);
        assert!(!t.turn_began(), "it reported nothing yet");
        for state in [Idle, Done, Blocked, ProgramState::Error] {
            let mut t = agy_waiting_on_its_background();
            t.prompt_opened(10_000);
            // The same report heard again (a title, a lagged read) says nothing new.
            t.status(10_300, Some(Working));
            assert!(!t.at_work());
            t.status(11_000, Some(state));
            assert!(!t.turn_began(), "{state:?}");
            t.prompt_opened(12_000);
            assert!(!t.turn_began(), "{state:?}");
        }
    }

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
            HandedIn { upto: 4, at_ms: 10, grace_ms: 500, stuck: false },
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
    fn a_harness_that_never_reported_is_held_for_that_until_it_reports_anything() {
        let command = Way::Command { enter_after_ms: 300, taken_within_ms: 20_000 };
        for way in [TYPED, Way::File, command] {
            for state in [Idle, Working, Blocked, Done, ProgramState::Error] {
                let mut t = Telling::new(way, SETTLE, 100).with_first_turn_within_ms(180_000);
                // Handed its role as it was launched, and silent for longer than a start takes.
                t.role_boot_launched(100);
                assert_eq!((t.unreported_since(), t.held(60_000, Some(4))), (Some(100), None));
                assert!(t.give_up_on_first_report());
                assert!(!t.give_up_on_first_report(), "news once");
                for at in [60_000, 200_000, 10_000_000] {
                    for newest in [None, Some(4)] {
                        assert_eq!(t.held(at, newest), Some(Hold::NeverReported));
                        assert_eq!(t.next(at, newest, false), Step::Nothing);
                    }
                    assert_eq!(t.rest_blocker(at), Some(RestBlocker::Hold(Hold::NeverReported)));
                }
                assert_eq!(t.next_deadline_ms(200_000), None);

                // Any report at all ends it, for as long as this pane runs.
                t.status(10_000_001, Some(state));
                assert_eq!(t.unreported_since(), None);
                assert!(!t.give_up_on_first_report() && !t.never_reported());
                assert_ne!(t.held(10_001_000, Some(4)), Some(Hold::NeverReported), "{state:?}");
                t.status(10_001_001, None);
                assert!(!t.give_up_on_first_report());
            }
        }
    }

    #[test]
    fn a_silent_role_boot_expires_once_with_the_grace_of_its_door() {
        let command = Way::Command { enter_after_ms: 300, taken_within_ms: 20_000 };
        for (way, grace) in [(TYPED, 180_000), (Way::File, DOOR_GRACE_MS), (command, 20_000)] {
            let mut t = idle(way).with_first_turn_within_ms(180_000);
            match way {
                Way::Typed { .. } => {
                    t.line_typed(700, ROLE_BOOT_HEAD);
                    t.enter_pressed(1_000);
                }
                Way::File => {
                    t.file_write_started(1_000, ROLE_BOOT_HEAD);
                    assert!(t.file_write_ended(true));
                }
                Way::Command { .. } => {
                    let token = t.command_started(ROLE_BOOT_HEAD);
                    assert!(t.command_ended(1_000, token, Outcome::Exit(true)));
                }
            }
            let until = 1_000 + grace;
            assert_eq!(t.next_deadline_ms(1_000), Some(until));
            assert_eq!(t.next(until - 1, Some(1), false), Step::Nothing);
            assert!(!t.at_rest(until - 1));
            assert_eq!(t.next(until, None, false), Step::Nothing);
            assert!(t.at_rest(until));
            assert_eq!(t.next_deadline_ms(until), None);
            assert_eq!(t.reminder(), way == command);
            assert_eq!(t.next(until + 1, None, false), Step::Nothing);
        }
    }

    #[test]
    fn a_role_boot_at_launch_holds_everything_until_its_turn_or_its_grace_is_over() {
        for (first_turn, grace) in [(0, DOOR_GRACE_MS), (180_000, 180_000)] {
            let mut t = idle(TYPED).with_first_turn_within_ms(first_turn);
            t.role_boot_launched(0);
            assert_eq!(t.next(grace - 1, Some(1), false), Step::Nothing);
            assert!(!t.at_rest(grace - 1));
            let mut begun = t.clone();
            begun.status(grace - 1, Some(Working));
            begun.status(grace, Some(Done));
            assert_eq!(begun.next(grace + SETTLE, None, false), Step::Nothing);
            assert!(begun.at_rest(grace + SETTLE));
            assert_eq!(t.next_deadline_ms(SETTLE), Some(grace));
            assert_eq!(t.next(grace, Some(1), false), Step::TypeLine { upto: 1 });
        }
    }

    /// From the board's line going in to the read it asks for. Not in a turn begun without one,
    /// nor for what comes after the read.
    #[test]
    fn an_agent_told_to_read_its_inbox_is_about_to_until_it_does() {
        let mut t = idle(TYPED);
        t.status(100, Some(Working));
        assert!(!t.about_to_read());
        t.status(200, Some(Idle));
        assert!(!t.about_to_read());
        tell(&mut t, 1000, 1);
        assert!(t.about_to_read());
        t.read();
        t.more_arrived();
        assert!(!t.about_to_read());
        t.status(2000, Some(Idle));
        tell(&mut t, 3000, 2);
        assert!(t.about_to_read());
        // Given again what it had read: it did as it was told.
        t.read_again();
        assert!(!t.about_to_read());
        assert_eq!(t.told(), (Some(2), 0));
    }

    /// Nothing the board does during a turn that has read makes it look about to, by any door.
    #[test]
    fn a_turn_that_has_read_is_not_about_to_again_whatever_comes_meanwhile() {
        for way in [TYPED, Way::File, CODEX] {
            let mut t = idle(way);
            t.session("s-1");
            t.thread_proved("s-1", Proof::Call);
            let handed_in = |t: &mut Telling, at: u64, upto: i64| match t.next(at, Some(upto), false) {
                Step::TypeLine { upto } => {
                    t.line_typed(at, upto);
                    t.enter_pressed(at);
                }
                Step::HandIn { upto } => {
                    t.file_write_started(at, upto);
                    assert!(t.file_write_ended(true));
                }
                Step::Run { upto, .. } => {
                    let token = t.command_started(upto);
                    assert!(t.command_ended(at, token, Outcome::Exit(true)));
                }
                other => panic!("{way:?}: {other:?}"),
            };
            handed_in(&mut t, 1000, 1);
            assert!(t.about_to_read(), "{way:?}");
            t.status(1100, Some(Working));
            assert!(t.about_to_read(), "{way:?}");
            t.read();
            t.more_arrived();
            for at in (1200..200_000).step_by(1000) {
                assert_eq!(t.next(at, Some(2), false), Step::Nothing, "{way:?}");
                assert!(!t.about_to_read(), "{way:?} at {at}");
            }
        }
        // Queued by Codex's command as a turn of the person's goes on: for the turn after it.
        let mut t = idle(CODEX);
        let token = t.command_started(1);
        t.status(1010, Some(Working));
        assert!(t.command_ended(1020, token, Outcome::Exit(true)));
        assert!(!t.about_to_read());
    }

    #[test]
    fn a_receipt_uses_the_grace_of_the_actual_door() {
        assert_eq!(idle(TYPED).turn_start_grace_ms(), TYPED_GRACE_MS);
        assert_eq!(idle(Way::File).turn_start_grace_ms(), DOOR_GRACE_MS);
        let mut command = idle(Way::Command { enter_after_ms: 0, taken_within_ms: 30_000 });
        assert_eq!(command.turn_start_grace_ms(), TYPED_GRACE_MS);
        command.session("session");
        assert_eq!(command.turn_start_grace_ms(), TYPED_GRACE_MS, "heard only is not proven");
        assert!(command.thread_proved("session", Proof::Call));
        assert_eq!(command.turn_start_grace_ms(), 30_000);
        command.handed_in(0, 1);
        assert_eq!(command.turn_start_grace_ms(), 30_000);
        command.read();
        command.selection_changed();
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
    fn rest_blocker_mirrors_at_rest_across_every_blocker() {
        let mut t = Telling::new(TYPED, SETTLE, 0);
        assert_eq!(t.rest_blocker(1_000), Some(RestBlocker::Hold(Hold::Starting)));
        assert!(!t.at_rest(1_000));

        t.status(0, Some(Idle));
        assert_eq!(t.rest_blocker(300), Some(RestBlocker::Hold(Hold::Settling)));
        assert!(!t.at_rest(300));
        assert_eq!(t.rest_blocker(SETTLE), None);
        assert!(t.at_rest(SETTLE));

        // Delivery in flight.
        t.line_typed(SETTLE, 1);
        assert_eq!(t.rest_blocker(SETTLE + 100), Some(RestBlocker::Delivering));
        t.enter_pressed(SETTLE + 300);
        assert_eq!(t.rest_blocker(SETTLE + 400), Some(RestBlocker::Delivering));

        // Turn under way through Working, Blocked, Error, then settled after Done.
        t.status(2_000, Some(Working));
        assert_eq!(t.rest_blocker(2_100), Some(RestBlocker::Hold(Hold::Working)));
        t.status(2_500, Some(Blocked));
        assert_eq!(t.rest_blocker(2_600), Some(RestBlocker::Hold(Hold::Blocked)));
        t.status(3_000, Some(ProgramState::Error));
        assert_eq!(t.rest_blocker(3_100), Some(RestBlocker::Hold(Hold::Errored)));
        t.status(4_000, Some(Done));
        assert_eq!(t.rest_blocker(4_000 + SETTLE), None);
        assert!(t.at_rest(4_000 + SETTLE));

        // Prompt held.
        t.hold_prompt();
        assert_eq!(t.rest_blocker(5_000), Some(RestBlocker::PromptHeld));
        t.keys(5_000, b"\x03");
        assert_eq!(t.rest_blocker(5_000), Some(RestBlocker::Hold(Hold::PersonAtIt)));
        assert_eq!(t.rest_blocker(5_000 + PERSON_QUIET_MS), None);

        // Unsent draft and open screen.
        t.keys(20_000, b"draft");
        assert_eq!(t.rest_blocker(20_000 + PERSON_QUIET_MS), Some(RestBlocker::Hold(Hold::UnsentInput)));
        t.keys(40_000, b"\r");
        t.keys(40_000, b"/model");
        t.keys(40_000, b"\r");
        assert_eq!(t.rest_blocker(40_000 + PERSON_QUIET_MS), Some(RestBlocker::Hold(Hold::ScreenOpen)));
        t.keys(60_000, b"\x1b");
        assert_eq!(t.rest_blocker(60_000 + PERSON_QUIET_MS), None);

        // Stood error allows rest once settled; unstood error blocks.
        t.status(80_000, Some(ProgramState::Error));
        assert_eq!(t.rest_blocker(80_000 + SETTLE), Some(RestBlocker::Hold(Hold::Errored)));
        t.error_stood(false);
        assert_eq!(t.rest_blocker(80_000 + SETTLE), None);

        // Silent state blocks.
        t.status(90_000, None);
        assert_eq!(t.rest_blocker(90_000 + SETTLE), Some(RestBlocker::Hold(Hold::Silent)));

        // Every blocker has non-empty person/member wording and member wording never says "you".
        for blocker in [
            RestBlocker::PromptHeld,
            RestBlocker::Delivering,
            RestBlocker::Hold(Hold::Starting),
            RestBlocker::Hold(Hold::Working),
            RestBlocker::Hold(Hold::Blocked),
            RestBlocker::Hold(Hold::Errored),
            RestBlocker::Hold(Hold::Silent),
            RestBlocker::Hold(Hold::Settling),
            RestBlocker::Hold(Hold::UnsentInput),
            RestBlocker::Hold(Hold::DraftUnsure),
            RestBlocker::Hold(Hold::PersonAtIt),
            RestBlocker::Hold(Hold::ScreenOpen),
        ] {
            assert!(!blocker.reason().is_empty(), "{blocker:?}");
            assert!(!blocker.reason_for_a_member().is_empty(), "{blocker:?}");
            assert!(!blocker.reason_for_a_member().contains("you"), "{blocker:?}");
        }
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

    /// A command its harness is known to open no screen for holds the line for the person's while alone.
    /// It may have switched conversations as any other, and closes no screen that was open before it.
    #[test]
    fn a_command_known_to_open_no_screen_is_typed_after_and_voids_the_proof() {
        let sends = |t: &mut Telling, line: &str| {
            t.keys(5000, line.as_bytes());
            t.keys(5000, b"\r");
        };
        let later = 5000 + PERSON_QUIET_MS;
        for (line, opens) in [
            ("/new", false),
            ("/NEW", false),
            ("/new ", false),
            ("/new extra", true),
            ("/newer", true),
            ("/ne", true),
            ("/", true),
            ("/model", true),
            ("/resume", true),
            ("/dashboard", true),
        ] {
            let mut t = idle(TYPED).with_no_screen_commands(&["/new"]);
            assert!(t.thread_proved("one", Proof::Call));
            sends(&mut t, line);
            assert!(!t.thread_fresh(), "{line}");
            assert_eq!(t.held(later - 1, Some(1)), Some(Hold::PersonAtIt), "{line}");
            assert_eq!(t.held(later, Some(1)), opens.then_some(Hold::ScreenOpen), "{line}");
            let step = if opens { Step::Nothing } else { Step::TypeLine { upto: 1 } };
            assert_eq!(t.next(later, Some(1), false), step, "{line}");
        }
        let mut t = idle(TYPED).with_no_screen_commands(&["/new"]);
        sends(&mut t, "/model");
        sends(&mut t, "/new");
        assert_eq!(t.held(later, Some(1)), Some(Hold::ScreenOpen));
    }

    /// A pane started to take a conversation up reports idle before it is known to be in it. Nothing is
    /// typed until it names its session or begins a turn, and not for ever where it does neither.
    #[test]
    fn a_pane_taking_a_conversation_up_is_typed_nothing_until_it_names_its_session() {
        let waiting = || {
            let mut t = Telling::new(TYPED, SETTLE, 0).waiting_for_its_session(0);
            t.status(100, Some(Idle));
            t
        };
        let mut t = waiting();
        assert_eq!(t.next(20_000, Some(1), false), Step::Nothing);
        assert_eq!(t.held(20_000, Some(1)), Some(Hold::Starting));
        assert_eq!(t.next_deadline_ms(20_000), Some(SESSION_HEARD_WITHIN_MS));
        assert_eq!(t.next(SESSION_HEARD_WITHIN_MS, Some(1), false), Step::TypeLine { upto: 1 });

        let mut t = waiting();
        t.session("one");
        assert_eq!(t.known_session(), Some("one"));
        assert_eq!(t.next(20_000, Some(1), false), Step::TypeLine { upto: 1 });

        let mut t = waiting();
        assert!(!t.turn_seen());
        t.status(3000, Some(Working));
        t.status(9000, Some(Done));
        assert!(t.turn_seen());
        assert_eq!(t.next(20_000, Some(1), false), Step::TypeLine { upto: 1 });
    }

    /// Also one opened before the harness first reported idle.
    #[test]
    fn a_screen_the_harness_opened_itself_holds_the_line_until_esc_or_a_turn() {
        for opened_first in [true, false] {
            for closed_by_esc in [true, false] {
                let mut t = Telling::new(TYPED, SETTLE, 0);
                if opened_first {
                    t.screen_opened();
                }
                t.status(100, Some(Idle));
                if !opened_first {
                    t.screen_opened();
                }
                assert_eq!(t.held(600_000, Some(1)), Some(Hold::ScreenOpen), "{opened_first}");
                if closed_by_esc {
                    t.keys(600_000, b"\x1b");
                } else {
                    t.status(600_000, Some(Working));
                    t.status(600_100, Some(Done));
                }
                assert_eq!(t.next(700_000, Some(1), false), Step::TypeLine { upto: 1 }, "{opened_first}");
            }
        }
        // A turn is over any screen, also where it is the first the harness reports.
        let mut t = Telling::new(TYPED, SETTLE, 0);
        t.screen_opened();
        t.status(100, Some(Working));
        t.status(200, Some(Done));
        assert_eq!(t.held(20_000, Some(1)), None);
    }

    /// A command sent as the harness still comes up holds no line past its first report, whatever
    /// opened a screen before.
    #[test]
    fn the_first_report_is_over_a_screen_of_the_persons() {
        for one_before in [false, true] {
            let mut t = Telling::new(TYPED, SETTLE, 0);
            if one_before {
                t.screen_opened();
            }
            t.keys(0, b"/model");
            t.keys(0, b"\r");
            assert!(t.screen_open);
            t.status(100, Some(Idle));
            assert_eq!(t.next(20_000, Some(1), false), Step::TypeLine { upto: 1 }, "{one_before}");
        }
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
        for outcome in [Outcome::Exit(true), Outcome::Exit(false), Outcome::TimedOut, Outcome::NotStarted] {
            let mut t = idle(Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 });
            assert!(t.thread_proved("one", Proof::Call));
            let token = t.command_started(2);
            t.status(1_100, Some(Working));
            t.status(1_200, Some(Done));
            t.session("one");
            // Wrong token changes nothing.
            let before_wrong = t.clone();
            assert!(!t.command_ended(1_900, token + 1, outcome));
            assert_eq!(t, before_wrong);
            assert_eq!(t.command_ended(2_000, token, outcome), outcome != Outcome::NotStarted);
            let after = t.clone();
            assert!(!t.command_ended(2_001, token, Outcome::Exit(true)));
            assert_eq!(t, after);
            if outcome == Outcome::NotStarted {
                assert_eq!(t.next(2_001, Some(2), false), Step::Nothing);
                assert_eq!(t.held(2_001, Some(2)), Some(Hold::DoorFailed));
                assert_eq!(t.next_deadline_ms(2_001), None);
                continue;
            }
            // Exit(true), Exit(false), TimedOut all wait taken_within_ms, then hold as
            // ReminderUnresolved and never fall back to typing (CID-I5, CID-I6).
            assert_eq!(t.next(31_999, Some(2), false), Step::Nothing);
            assert_eq!(t.held(31_999, Some(2)), None);
            assert_eq!(t.next(32_000, Some(2), false), Step::Nothing);
            assert_eq!(t.held(32_000, Some(2)), Some(Hold::ReminderUnresolved));
            assert_eq!(t.next(32_001, Some(3), false), Step::Nothing);
        }
    }

    #[test]
    fn pending_command_is_obsolete_after_a_read_or_session_change() {
        for change in ["read", "session", "switch"] {
            let mut t = idle(Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 });
            assert!(t.thread_proved("one", Proof::Call));
            let token = t.command_started(2);
            match change {
                "read" => {
                    t.read();
                    t.status(1_200, Some(Done));
                }
                "session" => t.session("two"),
                _ => t.session_switched("one"),
            }
            let before = t.clone();
            assert!(!t.command_ended(2_000, token, Outcome::Exit(true)));
            assert_eq!(t, before, "{change}");
            if change == "read" {
                assert!(matches!(t.next(2_001, Some(3), false), Step::Run { upto: 3, .. }));
            } else {
                assert!(!t.thread_fresh(), "{change}");
                t.keys(2_001, b"\x1b[B");
                assert_eq!(t.next(2_001 + PERSON_QUIET_MS, Some(3), false), Step::Nothing);
                assert_eq!(t.held(2_001 + PERSON_QUIET_MS, Some(3)), Some(Hold::ThreadUnconfirmed));
            }
        }
    }

    #[test]
    fn pending_command_keeps_its_grace_when_a_message_goes_ahead() {
        let mut t = idle(Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 });
        assert!(t.thread_proved("one", Proof::Call));
        let token = t.command_started(2);
        t.more_arrived();
        assert!(t.command_ended(2_000, token, Outcome::Exit(true)));
        assert_eq!(t.next(31_999, Some(3), false), Step::Nothing);
        assert_eq!(t.held(31_999, Some(3)), None);
        // After grace runs out, the unconfirmed reminder still blocks even a newer head.
        assert_eq!(t.next(32_000, Some(3), false), Step::Nothing);
        assert_eq!(t.held(32_000, Some(3)), Some(Hold::ReminderUnresolved));
    }

    #[test]
    fn a_command_door_types_only_before_any_key_then_uses_proven_run_and_never_falls_back() {
        let way = Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 };
        let mut t = idle(way);
        // First line before any person key and before proof: typed once.
        assert_eq!(t.next(1000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1000, 1);
        assert_eq!(t.next(1300, Some(1), false), Step::PressEnter);
        t.enter_pressed(1300);
        t.status(1400, Some(Working));
        // The agent's bound call proves its root conversation.
        assert!(t.thread_proved("thread-1", Proof::Call));
        t.read();
        t.status(5000, Some(Done));

        // From then on the harness's own command hands the line in.
        let sel = t.selection();
        let run = Step::Run { session: "thread-1".to_owned(), upto: 2, selection: sel };
        assert_eq!(t.next(6000, Some(2), false), run);
        let token = t.command_started(2);
        assert!(t.command_ended(6000, token, Outcome::Exit(true)));
        // Codex takes several seconds to pick a queued message up: not told again meanwhile.
        assert_eq!(t.next(20_000, Some(2), false), Step::Nothing);
        t.status(21_000, Some(Working));
        t.read();
        t.status(25_000, Some(Done));

        // A command that never starts marks DoorFailed and never falls back to typing.
        assert_eq!(
            t.next(26_000, Some(3), false),
            Step::Run { session: "thread-1".to_owned(), upto: 3, selection: sel }
        );
        let token = t.command_started(3);
        assert!(!t.command_ended(26_050, token, Outcome::NotStarted));
        assert_eq!(t.next(26_100, Some(3), false), Step::Nothing);
        assert_eq!(t.held(26_100, Some(3)), Some(Hold::DoorFailed));
        assert_eq!(t.next_deadline_ms(26_100), None);
        // A new arrival retries natively (still never typed).
        t.more_arrived();
        assert_eq!(
            t.next(26_200, Some(3), false),
            Step::Run { session: "thread-1".to_owned(), upto: 3, selection: sel }
        );
        // Nonzero exit waits once and then holds as ReminderUnresolved; never typed.
        let token = t.command_started(3);
        assert!(t.command_ended(26_300, token, Outcome::Exit(false)));
        assert_eq!(t.next(56_299, Some(3), false), Step::Nothing);
        assert_eq!(t.next(56_300, Some(3), false), Step::Nothing);
        assert_eq!(t.held(56_300, Some(3)), Some(Hold::ReminderUnresolved));
        assert_eq!(t.next(100_000, Some(4), false), Step::Nothing);
    }

    #[test]
    fn a_command_stopped_at_its_limit_waits_once_and_holds_until_read() {
        let way = Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 };
        let mut t = idle(way);
        assert!(t.thread_proved("thread-1", Proof::Call));
        assert!(matches!(t.next(1000, Some(1), false), Step::Run { .. }));
        let token = t.command_started(1);
        // Stopped at its limit: may have queued the line; wait taken_within_ms, then hold.
        assert!(t.command_ended(6000, token, Outcome::TimedOut));
        assert_eq!(t.next(35_999, Some(1), false), Step::Nothing);
        assert_eq!(t.held(35_999, Some(1)), None);
        assert_eq!(t.next(36_000, Some(1), false), Step::Nothing);
        assert_eq!(t.held(36_000, Some(1)), Some(Hold::ReminderUnresolved));
        // A new message, an unrelated turn, or a day later changes nothing (CID-M09).
        t.more_arrived();
        assert_eq!(t.next(36_100, Some(2), false), Step::Nothing);
        t.status(37_000, Some(Working));
        t.status(38_000, Some(Done));
        assert_eq!(t.next(38_000 + SETTLE, Some(2), false), Step::Nothing);
        assert_eq!(t.held(38_000 + SETTLE, Some(2)), Some(Hold::ReminderUnresolved));
        assert_eq!(t.next(38_000 + 86_400_000, Some(2), false), Step::Nothing);

        // One that was stopped at its limit and did read clears the reminder and runs again.
        let mut t = idle(way);
        assert!(t.thread_proved("thread-1", Proof::Call));
        assert!(matches!(t.next(1000, Some(1), false), Step::Run { .. }));
        let token = t.command_started(1);
        assert!(t.command_ended(6000, token, Outcome::TimedOut));
        t.status(7000, Some(Working));
        t.read();
        t.status(9000, Some(Done));
        assert!(matches!(t.next(20_000, Some(2), false), Step::Run { upto: 2, .. }));
    }

    #[test]
    fn a_queued_line_that_started_no_turn_holds_as_unresolved_and_never_types() {
        let way = Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 };
        let mut t = idle(way);
        assert!(t.thread_proved("thread-1", Proof::Call));
        assert!(matches!(t.next(1000, Some(1), false), Step::Run { .. }));
        let token = t.command_started(1);
        assert!(t.command_ended(1000, token, Outcome::Exit(true)));
        assert_eq!(t.next(30_999, Some(1), false), Step::Nothing);
        assert_eq!(t.held(30_999, Some(1)), None);
        assert_eq!(t.next(31_000, Some(1), false), Step::Nothing);
        assert_eq!(t.held(31_000, Some(1)), Some(Hold::ReminderUnresolved));
        assert_eq!(t.next(60_000, Some(2), false), Step::Nothing);
    }

    #[test]
    fn a_key_that_answers_the_harnesss_own_question_is_not_a_draft() {
        // In the middle of a turn the harness asks whether it may run a command, and the
        // person answers with the question's own key (Codex: y; Claude Code: 1). The key went
        // to the question, never to the prompt: the turn goes on and ends, and the prompt is
        // as empty as it was.
        let codex = Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 };
        for answer in [&b"y"[..], &b"1"[..], &b"no, use the other file"[..]] {
            let mut t = idle(TYPED);
            t.status(1000, Some(Working));
            t.status(2000, Some(Blocked));
            t.keys(3000, answer);
            t.status(3100, Some(Working));
            t.status(9000, Some(Done));
            let later = 3000 + PERSON_QUIET_MS + 1;
            assert_eq!(t.held(later, Some(1)), None, "typed answered with {answer:?}");
            assert_eq!(t.next(later, Some(1), false), Step::TypeLine { upto: 1 });

            // On a proven Codex terminal, the answer is likewise no draft and delivery uses Run.
            let mut c = idle(codex);
            assert!(c.thread_proved("thread-1", Proof::Call));
            c.status(1000, Some(Working));
            c.status(2000, Some(Blocked));
            c.keys(3000, answer);
            c.status(3100, Some(Working));
            c.status(9000, Some(Done));
            assert_eq!(c.held(later, Some(1)), None, "codex answered with {answer:?}");
            assert!(matches!(c.next(later, Some(1), false), Step::Run { upto: 1, .. }));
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
        // A command stopped at its limit may have queued the line; a read confirms it and clears
        // the reminder so the next message runs natively. If the next reminder starts no turn,
        // it holds as ReminderUnresolved rather than falling back to typing, until a read clears it.
        let codex = Way::Command { enter_after_ms: 300, taken_within_ms: 30_000 };
        let mut t = idle(codex);
        assert!(t.thread_proved("thread-1", Proof::Call));
        assert!(matches!(t.next(1000, Some(1), false), Step::Run { .. }));
        let token = t.command_started(1);
        assert!(t.command_ended(6000, token, Outcome::TimedOut));
        t.read();
        t.status(9000, Some(Done));
        assert!(matches!(t.next(20_000, Some(2), false), Step::Run { upto: 2, .. }));
        let token = t.command_started(2);
        assert!(t.command_ended(20_100, token, Outcome::Exit(true)));
        // Codex does not pick this one up within taken_within_ms: holds as ReminderUnresolved.
        assert_eq!(t.next(50_100, Some(2), false), Step::Nothing);
        assert_eq!(t.held(50_100, Some(2)), Some(Hold::ReminderUnresolved));
        t.status(50_500, Some(Working));
        t.read();
        t.status(55_000, Some(Done));
        assert!(
            matches!(t.next(100_000, Some(3), false), Step::Run { upto: 3, .. }),
            "read clears the unresolved reminder so the native door runs again"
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
        // sent. Once the error has stood, the turn is over and a new message can be sent.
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

        // Same message whose turn errored BEFORE reading, with no retry of it owed: held as
        // errored, until whoever leads the member writes to it.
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

    /// The turn the board's line for `upto` begins at `at` ends in an error, unread; the error
    /// has stood at the time returned, and is no provider's refusal.
    fn fails_unread(t: &mut Telling, at: u64, upto: i64) -> u64 {
        match t.next(at, Some(upto), false) {
            Step::TypeLine { .. } => {
                t.line_typed(at, upto);
                t.enter_pressed(at + 300);
            }
            Step::HandIn { .. } => t.handed_in(at, upto),
            other => panic!("{other:?}"),
        }
        t.status(at + 400, Some(Working));
        t.status(at + 1_000, Some(ProgramState::Error));
        assert!(t.error_stood(true));
        t.retry_after_error(at + 3_000);
        at + 3_000
    }

    /// The steps a pane takes until `until_ms`, woken at `from_ms` and then only by its own
    /// deadlines, with no turn begun by any of them.
    fn told_until(t: &Telling, from_ms: u64, until_ms: u64, newest: i64) -> Vec<(u64, i64)> {
        let (mut t, mut now, mut told) = (t.clone(), from_ms, Vec::new());
        loop {
            if let Step::TypeLine { upto } | Step::HandIn { upto } = t.next(now, Some(newest), false) {
                told.push((now, upto));
                t.handed_in(now, upto);
            }
            match t.next_deadline_ms(now) {
                Some(at) if at < until_ms => now = at,
                _ => return told,
            }
        }
    }

    /// `ITR-03`: a turn of the board's that failed before its message was read is tried once more
    /// after a minute, to the millisecond, by the pane's own deadline, whether its harness stays
    /// in its error or goes back to its prompt; and never a third time.
    #[test]
    fn a_turn_that_failed_unread_is_told_once_more_after_a_minute_and_never_again() {
        for way in [TYPED, Way::File] {
            for back_to in [None, Some(Idle), Some(Done)] {
                let mut t = idle(way);
                let stood = fails_unread(&mut t, 1_000, 1);
                let due = stood + ERROR_RETRY_DELAY_MS;
                if back_to.is_some() {
                    t.status(stood + 5_000, back_to);
                }
                assert_eq!(t.next_deadline_ms(stood + 5_000 + SETTLE), Some(due), "{way:?} {back_to:?}");
                for now in [stood + 5_000, stood + 5_000 + SETTLE, due - 1] {
                    assert_eq!(t.next(now, Some(1), false), Step::Nothing, "{way:?} {back_to:?} at {now}");
                    assert_eq!(t.held(now, Some(1)), Some(Hold::Errored), "{way:?} {back_to:?} at {now}");
                    assert_eq!(t.exhausted_unread(now, Some(1)), None);
                }
                assert_eq!(told_until(&t, stood, due + 600_000, 1), [(due, 1)], "{way:?} {back_to:?}");

                // The retry reads: what comes next is told anew, and has a retry of its own.
                let mut reads = t.clone();
                assert_ne!(reads.next(due, Some(1), false), Step::Nothing);
                reads.handed_in(due, 1);
                reads.status(due + 400, Some(Working));
                reads.read();
                reads.status(due + 2_000, Some(Done));
                let stood = fails_unread(&mut reads, due + 5_000, 2);
                assert_eq!(told_until(&reads, stood, stood + 600_000, 2), [(stood + ERROR_RETRY_DELAY_MS, 2)]);

                // The retry fails too: that was all, and once its harness is at its prompt the
                // member is given up on.
                let stood = fails_unread(&mut t, due, 1);
                assert_eq!(t.told(), (Some(1), TOLD_AGAIN));
                assert_eq!(told_until(&t, stood, stood + 600_000, 1), []);
                assert_eq!(t.held(stood + 600_000, Some(1)), Some(Hold::Errored));
                t.status(stood + 600_000, Some(Idle));
                assert_eq!(told_until(&t, stood + 600_000, stood + 1_200_000, 1), []);
                assert_eq!(t.exhausted_unread(stood + 600_000 + SETTLE, Some(1)), Some(GaveUp::NotRead));
            }
        }
    }

    /// `ITR-03`: whatever says the pane or its message is in other hands calls the retry off for
    /// good, also where the harness goes back to its prompt after it.
    #[test]
    fn a_retry_after_an_error_is_called_off_and_never_comes_late() {
        use ProgramState::Error;
        type Happens = fn(&mut Telling, u64);
        let cases: [(&str, Happens); 8] = [
            ("a key", |t, at| {
                t.keys(at, b"\x1b[B");
            }),
            ("a draft", |t, at| {
                t.keys(at, b"half a");
            }),
            ("a draft cleared", |t, at| {
                t.keys(at, b"a");
                t.keys(at, b"\x03");
            }),
            ("a screen opened", |t, at| {
                t.keys(at, b"/model\r");
            }),
            ("something ahead of it, gone again", |t, at| {
                // The person is asked something just then, so it is not told of either.
                t.status(at, Some(Blocked));
                assert_eq!(t.next(at, Some(9), false), Step::Nothing);
                t.status(at, Some(Idle));
            }),
            ("not its to read any more", |t, at| assert_eq!(t.next(at, None, false), Step::Nothing)),
            ("another error, of no turn", |t, at| {
                t.status(at, Some(Idle));
                t.status(at, Some(Error));
                assert!(!t.error_stood(true));
                t.status(at, Some(Idle));
            }),
            ("a turn of the harness's own that fails", |t, at| {
                t.status(at, Some(Working));
                t.status(at, Some(Error));
                assert!(t.error_stood(true));
                t.retry_after_error(at);
            }),
        ];
        for way in [TYPED, Way::File] {
            for (name, happens) in cases {
                let mut t = idle(way);
                let stood = fails_unread(&mut t, 1_000, 1);
                happens(&mut t, stood + 30_000);
                assert_eq!(told_until(&t, stood + 30_000, stood + 600_000, 1), [], "{way:?}: {name}");
                assert!(t.held(stood + 600_000, Some(1)).is_some_and(|hold| hold.gave_up().is_none()), "{name}");
                // Its prompt cleared, and written to by whoever leads it: told anew.
                t.keys(stood + 600_000, b"\x03");
                t.more_arrived();
                assert_ne!(t.next(stood + 700_000, Some(1), false), Step::Nothing, "{way:?}: {name}");
            }
        }

        // The person's key called it off; the harness back at its prompt later brings nothing.
        let mut t = idle(TYPED);
        let stood = fails_unread(&mut t, 1_000, 1);
        t.keys(stood + 1_000, b"\x1b");
        t.status(stood + 2_000, Some(Idle));
        assert_eq!(told_until(&t, stood + 2_000, stood + 600_000, 1), []);
        assert_eq!(t.held(stood + 600_000, Some(1)), Some(Hold::Errored));
        // Their keys between the error and its having stood do as much.
        let mut t = idle(TYPED);
        tell(&mut t, 1_000, 1);
        t.status(2_000, Some(Error));
        t.keys(2_000, b"\x1b");
        assert!(t.error_stood(true));
        t.retry_after_error(4_000);
        t.status(5_000, Some(Idle));
        assert_eq!(told_until(&t, 5_000, 600_000, 1), []);

        // Read, or told anew for a reason of its own: nothing more at the minute.
        let mut t = idle(TYPED);
        let stood = fails_unread(&mut t, 1_000, 1);
        t.read();
        assert_eq!(told_until(&t, stood, stood + 600_000, 2), [(stood, 2)]);
        for (name, anew) in [
            ("written to", (|t| t.more_arrived()) as fn(&mut Telling)),
            ("another session", |t| t.session_switched("B")),
            ("its board link back", |t| t.link_restored()),
        ] {
            let mut t = idle(TYPED);
            let stood = fails_unread(&mut t, 1_000, 1);
            anew(&mut t);
            assert_eq!(t.next_deadline_ms(stood + SETTLE), None, "{name}");
            tell(&mut t, stood + 1_000, 1);
            t.read();
            t.status(stood + 5_000, Some(Done));
            assert_eq!(t.next_deadline_ms(stood + 6_000), None, "{name}");
        }

        // The harness recovers by itself, and that turn ends unread: told once more as after any
        // turn, then given up on.
        let mut t = idle(TYPED);
        let stood = fails_unread(&mut t, 1_000, 1);
        t.status(stood + 1_000, Some(Working));
        t.status(stood + 9_000, Some(Done));
        assert_eq!(told_until(&t, stood + 9_000, stood + 600_000, 1), [(stood + 9_000 + SETTLE, 1)]);
    }

    /// `ITR-03`: due while its harness asks something (a sign-in), it waits, and is told once the
    /// prompt is free.
    #[test]
    fn a_retry_after_an_error_waits_for_a_free_prompt() {
        let mut t = idle(TYPED);
        let stood = fails_unread(&mut t, 1_000, 1);
        let due = stood + ERROR_RETRY_DELAY_MS;
        t.status(stood + 1_000, Some(Blocked));
        assert_eq!(told_until(&t, stood + 1_000, due + 600_000, 1), []);
        assert_eq!(t.held(due, Some(1)), Some(Hold::Blocked));
        assert_eq!(t.next_deadline_ms(due), None, "nothing wakes it by a clock while it is asked");
        t.status(due + 9_000, Some(Idle));
        assert_eq!(told_until(&t, due + 9_000, due + 600_000, 1), [(due + 9_000 + SETTLE, 1)]);
    }

    /// `ITR-03`: only a turn that the board's line began, and that read nothing, is tried again;
    /// not one its provider refused, nor one already told twice.
    #[test]
    fn no_retry_after_an_error_of_another_kind() {
        use ProgramState::Error;
        let fails = |t: &mut Telling, may_tell: bool| {
            t.status(20_000, Some(Error));
            assert!(t.error_stood(may_tell));
            t.retry_after_error(22_000);
            assert_eq!(t.next_deadline_ms(22_000), None);
        };
        // The person's own turn, with the message told before it and not read.
        let mut t = idle(TYPED);
        tell(&mut t, 1_000, 1);
        t.keys(2_000, b"go on\r");
        t.status(3_000, Some(Done));
        t.status(3_000, Some(Working));
        fails(&mut t, true);
        assert_eq!(told_until(&t, 22_000, 600_000, 1), []);
        // After the read: nothing of it is told again; what waits behind it is, as ever.
        let mut t = idle(TYPED);
        tell(&mut t, 1_000, 1);
        t.read();
        fails(&mut t, true);
        assert_eq!(told_until(&t, 22_000, 600_000, 2), [(22_000, 2)]);
        // A provider's refusal.
        let mut t = idle(TYPED);
        tell(&mut t, 1_000, 1);
        fails(&mut t, false);
        assert_eq!(told_until(&t, 22_000, 600_000, 1), []);
        // Told once more already.
        let mut t = told_once_more();
        fails(&mut t, true);
        assert_eq!(told_until(&t, 22_000, 600_000, 1), []);
    }

    /// Where a harness may show choices in its error, nothing is typed there, and an Enter still owed is
    /// not pressed. No clock tells it again. For a message it was not told of it is started again, as
    /// soon as another pane would be typed to; where that may not be, once for that message.
    #[test]
    fn a_pane_never_told_in_its_error_is_started_again_for_what_it_was_not_told_of() {
        use ProgramState::Error;
        const LEAVES: u64 = 700_000;
        for back_to in [Idle, Done] {
            let mut t = idle(TYPED).never_telling_in_error();
            let stood = fails_unread(&mut t, 1_000, 1);
            for now in [stood, stood + ERROR_RETRY_DELAY_MS, LEAVES] {
                assert_eq!(t.next(now, Some(1), false), Step::Nothing, "{now}");
                assert_eq!(t.held(now, Some(1)), Some(Hold::Errored), "{now}");
            }
            assert_eq!(t.clone().next(stood, Some(2), false), Step::StartAgain { upto: 2 });
            t.more_arrived();
            assert_eq!(t.held(stood, Some(1)), Some(Hold::Errored));
            assert_eq!(t.next(stood, Some(1), false), Step::StartAgain { upto: 1 });
            t.not_started_again(1);
            assert_eq!(t.next(LEAVES, Some(1), false), Step::Nothing);
            t.status(LEAVES, Some(back_to));
            assert_eq!(told_until(&t, LEAVES, LEAVES + 1_000, 1), [(LEAVES + SETTLE, 1)], "{back_to:?}");
        }
        let never_told = |stands: Option<bool>| {
            let mut t = idle(TYPED).never_telling_in_error();
            t.status(1_000, Some(Working));
            t.status(2_000, Some(Error));
            stands.map(|may_tell| t.error_stood(may_tell));
            t
        };
        assert_eq!(never_told(Some(true)).next(5_000, Some(1), false), Step::StartAgain { upto: 1 });
        // Tried again by the harness itself still, or refused by its provider.
        for stands in [None, Some(false)] {
            assert_eq!(never_told(stands).next(LEAVES, Some(1), false), Step::Nothing, "{stands:?}");
        }
        // The person's keys, what they left in the prompt, and a screen of theirs would be lost.
        for (keys, then) in [
            (&[&b"\x1b[B"[..]][..], Step::StartAgain { upto: 1 }),
            (&[&b"half a thought"[..]][..], Step::Nothing),
            (&[&b"/model"[..], b"\r"][..], Step::Nothing),
        ] {
            let mut t = never_told(Some(true));
            for write in keys {
                t.keys(5_000, write);
            }
            assert_eq!(t.next(5_000 + PERSON_QUIET_MS - 1, Some(1), false), Step::Nothing);
            assert_eq!(t.next(5_000 + PERSON_QUIET_MS, Some(1), false), then);
        }

        let mut t = idle(TYPED).never_telling_in_error();
        t.line_typed(1_000, 1);
        t.status(1_100, Some(Error));
        t.error_stood(true);
        assert_eq!(t.next(LEAVES, Some(1), false), Step::Nothing);
        t.status(LEAVES, Some(Idle));
        assert_eq!(t.next(LEAVES + SETTLE, Some(1), false), Step::PressEnter);
    }

    /// `ITR-03`: a refused or rested turn whose retry was suppressed does not fall back to
    /// ordinary `TOLD_AGAIN` retry if the harness later returns from `Error` to `Idle`/`Done`.
    #[test]
    fn suppress_error_retry_prevents_ordinary_retry_after_error_to_idle() {
        for next_state in [Idle, Done] {
            let mut t = idle(TYPED);
            tell(&mut t, 1_000, 1);
            t.status(20_000, Some(ProgramState::Error));
            assert!(t.error_stood(true));
            t.suppress_error_retry();
            t.status(25_000, Some(next_state));
            assert_eq!(t.next_deadline_ms(25_000 + SETTLE), None, "{next_state:?}");
            assert_eq!(told_until(&t, 25_000, 600_000, 1), [], "{next_state:?}");
            assert_eq!(t.held(25_000 + SETTLE, Some(1)), Some(Hold::Errored), "{next_state:?}");
        }
    }

    /// `CID-04` rule 3: Codex's own door is never tried again by a clock, whether the failed turn
    /// began with its first line, typed, or with its command.
    #[test]
    fn a_command_door_has_no_retry_after_an_error() {
        let mut typed = idle(CODEX);
        tell(&mut typed, 1_000, 1);
        let mut ran = idle(CODEX);
        assert!(ran.thread_proved("thread-1", Proof::Call));
        let token = ran.command_started(1);
        assert!(ran.command_ended(1_000, token, Outcome::Exit(true)));
        ran.status(1_400, Some(Working));
        for mut t in [typed, ran] {
            t.status(2_000, Some(ProgramState::Error));
            assert!(t.error_stood(true));
            t.retry_after_error(4_000);
            assert_eq!(t.next_deadline_ms(4_000), None);
            assert_eq!(t.next(4_000 + ERROR_RETRY_DELAY_MS, Some(1), false), Step::Nothing);
            t.status(100_000, Some(Idle));
            assert_eq!(t.next(200_000, Some(1), false), Step::Nothing);
            assert_eq!(t.held(200_000, Some(1)), Some(Hold::ReminderUnresolved));
        }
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

    /// The three doors; `idle_door` proves the command door so delivery uses `Step::Run`.
    const DOORS: [Way; 3] = [TYPED, Way::File, CODEX];
    const HOUR: u64 = 3_600_000;

    fn idle_door(way: Way) -> Telling {
        let mut t = idle(way);
        if matches!(way, Way::Command { .. }) {
            assert!(t.thread_proved("thread-1", Proof::Call));
        }
        t
    }

    /// What each door does for message 1 when nothing holds it (command door proven on `thread-1`).
    fn tells(way: Way, t: &Telling) -> Step {
        match way {
            Way::File => Step::HandIn { upto: 1 },
            Way::Typed { .. } => Step::TypeLine { upto: 1 },
            Way::Command { .. } => Step::Run { session: "thread-1".to_owned(), upto: 1, selection: t.selection() },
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
        // T-624, CID-M01: the pasted path became an image, and two DEL emptied the input; the
        // tracker marks its draft unsure (`DraftUnsure`). Held for as long as the person is away.
        // Their Enter alone ends it, and the path it sends is no command.
        for way in DOORS {
            let mut t = idle_door(way);
            paste_a_path_less(&mut t, 5000, 2);
            assert!(t.draft.unsure(), "{way:?}");
            for later in [5300, 5200 + PERSON_QUIET_MS, HOUR, 8 * HOUR] {
                assert_eq!(t.held(later, Some(1)), Some(Hold::DraftUnsure), "{way:?} at {later}");
                assert_eq!(t.next(later, Some(1), false), Step::Nothing, "{way:?} at {later}");
            }
            let enter = 8 * HOUR + 1000;
            t.keys(enter, b"\r");
            assert_eq!(t.held(enter + PERSON_QUIET_MS - 1, Some(1)), Some(Hold::PersonAtIt), "{way:?}");
            assert_eq!(t.next(enter + PERSON_QUIET_MS - 1, Some(1), false), Step::Nothing, "{way:?}");
            for later in [enter + PERSON_QUIET_MS, enter + HOUR] {
                assert_eq!(t.held(later, Some(1)), None, "{way:?} at {later}");
            }
            let expected = tells(way, &t);
            assert_eq!(t.next(enter + HOUR, Some(1), false), expected, "{way:?}");
        }
    }

    #[test]
    fn a_pasted_path_one_deletion_left_an_image_of_is_held_until_enter_and_told_after_that_turn() {
        // T-624, CID-M02: one DEL leaves a genuine image (`DraftUnsure`), which Enter sends.
        for way in DOORS {
            let mut t = idle_door(way);
            paste_a_path_less(&mut t, 5000, 1);
            assert!(t.draft.unsure(), "{way:?}");
            for later in [5200, 5100 + PERSON_QUIET_MS, HOUR, 8 * HOUR] {
                assert_eq!(t.held(later, Some(1)), Some(Hold::DraftUnsure), "{way:?} at {later}");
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
            let expected = tells(way, &t);
            assert_eq!(t.next(done + SETTLE, Some(1), false), expected, "{way:?}");
        }
    }

    #[test]
    fn a_draft_typed_key_by_key_is_held_unchanged_for_hours_and_told_after_its_turn() {
        for way in DOORS {
            let mut t = idle_door(way);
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
            let expected = tells(way, &t);
            assert_eq!(t.next(enter + 40_000 + SETTLE, Some(1), false), expected, "{way:?}");
        }
    }

    #[test]
    fn a_sent_path_opens_no_screen_and_a_sent_command_does_until_esc_on_every_door() {
        for way in DOORS {
            // A path, pasted whole or typed a key at a time with words after it, is a message.
            let mut pasted = idle_door(way);
            paste_a_path_less(&mut pasted, 5000, 0);
            let mut typed = idle_door(way);
            for ch in "/Users/a/shot.png what is in it".chars() {
                typed.keys(5000, ch.to_string().as_bytes());
            }
            for mut t in [pasted, typed] {
                t.keys(5100, b"\r");
                let later = 5100 + PERSON_QUIET_MS;
                assert_eq!(t.held(later, Some(1)), None, "{way:?}");
                let expected = tells(way, &t);
                assert_eq!(t.next(later, Some(1), false), expected, "{way:?}");
            }
            // A command of the harness's own may have opened a screen: held until Esc.
            // On Way::Command (CID-M05), the command also voids conversation proof, so Esc leaves
            // ThreadUnconfirmed and sends nothing.
            for command in ["/model", "/", "/prompts:name", "/model fast"] {
                let mut t = idle_door(way);
                t.keys(5000, command.as_bytes());
                t.keys(5000, b"\r");
                for later in [5000 + PERSON_QUIET_MS, HOUR] {
                    assert_eq!(t.held(later, Some(1)), Some(Hold::ScreenOpen), "{way:?} {command}");
                    assert_eq!(t.next(later, Some(1), false), Step::Nothing, "{way:?} {command}");
                }
                t.keys(HOUR + 1000, b"\x1b");
                let later = HOUR + 1000 + PERSON_QUIET_MS;
                if matches!(way, Way::Command { .. }) {
                    assert!(!t.thread_fresh(), "{command}");
                    assert_eq!(t.held(later, Some(1)), Some(Hold::ThreadUnconfirmed), "{command}");
                    assert_eq!(t.next(later, Some(1), false), Step::Nothing, "{command}");
                } else {
                    assert_eq!(t.held(later, Some(1)), None, "{way:?} {command}");
                    let expected = tells(way, &t);
                    assert_eq!(t.next(later, Some(1), false), expected, "{way:?} {command}");
                }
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

    #[test]
    fn command_door_a_b_a_voids_proof_until_proved_again() {
        let mut t = idle(CODEX);
        assert!(t.thread_proved("A", Proof::Call));
        let sel_a = t.selection();
        assert!(t.thread_fresh());
        assert_eq!(t.next(1_000, Some(1), false), Step::Run { session: "A".into(), upto: 1, selection: sel_a });

        // Hearing B then A again leaves no fresh proof (CID-M08).
        t.session("B");
        assert!(!t.thread_fresh());
        t.session("A");
        assert!(!t.thread_fresh());
        assert!(t.selection() > sel_a);
        // Once the person has touched the pane, nothing is typed either.
        t.keys(2_000, b"\x1b[B");
        let after_quiet = 2_000 + PERSON_QUIET_MS;
        assert_eq!(t.next(after_quiet, Some(1), false), Step::Nothing);
        assert_eq!(t.held(after_quiet, Some(1)), Some(Hold::ThreadUnconfirmed));

        // Proving A again gives Step::Run with the updated selection.
        assert!(t.thread_proved("A", Proof::Call));
        let sel_a2 = t.selection();
        assert!(t.thread_fresh());
        assert_eq!(t.next(after_quiet, Some(1), false), Step::Run { session: "A".into(), upto: 1, selection: sel_a2 });
    }

    /// A conversation left at work goes on behind the one shown, and its hooks with it (`/new` in a
    /// turn, a message queued there): no name proves the conversation but the first in a turn under way.
    #[test]
    fn a_prompts_hook_proves_the_conversation_only_in_a_turn_nothing_was_switched_in() {
        let in_turn = || {
            let mut t = idle(CODEX);
            t.keys(1_000, b"hi");
            t.keys(1_000, b"\r");
            t.status(1_100, Some(Working));
            t
        };
        // In its turn, both hooks of its first prompt. What waits goes to it once it is at rest.
        let mut t = in_turn();
        assert!(t.thread_proved("thread-1", Proof::Prompt) && t.thread_proved("thread-1", Proof::Prompt));
        t.status(5_000, Some(Done));
        let run = Step::Run { session: "thread-1".into(), upto: 1, selection: t.selection() };
        assert_eq!(t.next(1_000 + PERSON_QUIET_MS, Some(1), false), run);
        // Between turns: not taken, nor heard.
        assert!(!t.thread_proved("thread-left", Proof::Prompt));
        assert!(t.thread_fresh() && t.known_session() == Some("thread-1"));
        // After a command sent in that turn, whatever became of it.
        let mut t = in_turn();
        t.keys(2_000, b"/resume");
        t.keys(2_000, b"\r");
        assert!(!t.thread_proved("thread-left", Proof::Prompt) && !t.thread_fresh());
        // The next turn says anew which it is.
        t.status(5_000, Some(Done));
        t.status(6_000, Some(Working));
        assert!(t.thread_proved("thread-2", Proof::Prompt));
        // Two in one turn: whichever came first, neither is taken.
        assert!(!t.thread_proved("thread-left", Proof::Prompt) && !t.thread_fresh());
        assert!(!t.thread_proved("thread-2", Proof::Prompt) && !t.thread_fresh());
        t.status(9_000, Some(Done));
        let later = 9_000 + PERSON_QUIET_MS;
        assert_eq!(t.next(later, Some(1), false), Step::Nothing);
        assert_eq!(t.held(later, Some(1)), Some(Hold::ThreadUnconfirmed));
        // The next turn does, by a hook or a call of the one it is of.
        t.status(later, Some(Working));
        assert!(t.thread_proved("thread-2", Proof::Prompt));
        t.status(later + 1_000, Some(Done));
        assert!(matches!(t.next(later + 1_000 + SETTLE, Some(1), false), Step::Run { .. }));
    }

    /// A conversation left at work calls the board and runs its hooks on, in the turns of the one shown and
    /// between them. In whichever order they come, it takes nothing over.
    #[test]
    fn two_conversations_named_in_one_turn_prove_neither_until_the_next() {
        let begun = || {
            let mut t = idle(CODEX);
            t.keys(0, b"\x1b[B");
            t.status(1_000, Some(Working));
            t
        };
        let later = 9_000 + PERSON_QUIET_MS;
        // Which of the two named itself first tells nothing: both ways round.
        for ((one, first), (other, second)) in [
            (("shown", Proof::Call), ("left", Proof::Prompt)),
            (("shown", Proof::Prompt), ("left", Proof::Call)),
            (("shown", Proof::Call), ("left", Proof::Call)),
            (("shown", Proof::Prompt), ("left", Proof::Prompt)),
            (("left", Proof::Call), ("shown", Proof::Prompt)),
            (("left", Proof::Call), ("shown", Proof::Call)),
        ] {
            let case = format!("{one} by a {first:?}, then {other} by a {second:?}");
            let proves_nothing = |t: &mut Telling, when: &str| {
                for session in [one, other, "a third"] {
                    for how in [Proof::Call, Proof::Prompt, Proof::Call] {
                        assert!(!t.thread_proved(session, how) && !t.thread_fresh(), "{case}: {session}, {when}");
                    }
                }
                assert_eq!((t.known_session(), t.turn_session()), (Some(one), Some(one)), "{case}, {when}");
            };
            // Named again, by either, it is no other.
            let mut t = begun();
            for how in [first, first, second, first] {
                assert!(t.thread_proved(one, how) && t.thread_fresh(), "{case}");
            }
            assert!(!t.thread_proved(other, second) && !t.thread_fresh(), "{case}");
            proves_nothing(&mut t, "in that turn");
            t.status(9_000, Some(Done));
            proves_nothing(&mut t, "after it");
            assert_eq!(t.next(later, Some(1), false), Step::Nothing, "{case}");
            assert_eq!(t.held(later, Some(1)), Some(Hold::ThreadUnconfirmed), "{case}");

            // The next turn is of whichever names itself in it, by either.
            for (shown, how) in [(one, first), (one, second), (other, first), (other, second)] {
                let mut t = t.clone();
                t.status(later, Some(Working));
                assert!(t.thread_proved(shown, how) && t.thread_fresh(), "{case}");
                t.status(later + 1_000, Some(Done));
                // A late call of another's takes nothing back.
                assert!(!t.thread_proved("a third", Proof::Call) && t.thread_fresh(), "{case}");
                let run = Step::Run { session: shown.into(), upto: 1, selection: t.selection() };
                assert_eq!(t.next(later + 1_000 + SETTLE, Some(1), false), run, "{case}");
            }
            // So is what follows a command of the person's, or another board link, and it stays proven.
            let mut commanded = t.clone();
            commanded.keys(later, b"/resume");
            commanded.keys(later, b"\r");
            let mut linked = t.clone();
            linked.selection_changed();
            for mut t in [commanded, linked] {
                for _ in 0..2 {
                    assert!(t.thread_proved("shown", Proof::Call) && t.thread_fresh(), "{case}");
                }
            }
            // In the turn itself, another link may be of either of them.
            let mut t = begun();
            assert!(t.thread_proved(one, first) && !t.thread_proved(other, second), "{case}");
            t.selection_changed();
            proves_nothing(&mut t, "on another link in that turn");
        }

        // Its hook came ahead of the turn's report: that names it too.
        let mut t = idle(CODEX);
        t.keys(0, b"\x1b[B");
        t.prompt_named_early("shown");
        t.status(1_000, Some(Working));
        assert!(t.thread_fresh());
        assert!(!t.thread_proved("left", Proof::Call) && !t.thread_fresh());
        assert!(!t.thread_proved("shown", Proof::Call));

        // The conversation shown may be another from here on: a command of the person's, in a turn or
        // not, and a new board link between turns. In one, the turn is still that of the one it named.
        for in_turn in [true, false] {
            let named = || {
                let mut t = begun();
                assert!(t.thread_proved("one", Proof::Call));
                if !in_turn {
                    t.status(9_000, Some(Done));
                }
                t
            };
            let mut t = named();
            t.keys(9_500, b"/new");
            t.keys(9_500, b"\r");
            for _ in 0..2 {
                assert!(t.thread_proved("two", Proof::Call) && t.thread_fresh(), "in a turn: {in_turn}");
            }
            // Its server came up late: a call of its own on that link proves it again.
            t.selection_changed();
            assert!(!t.thread_fresh() && t.thread_proved("two", Proof::Call), "in a turn: {in_turn}");
            let mut t = named();
            t.selection_changed();
            assert_eq!(t.thread_proved("two", Proof::Call), !in_turn);
        }
    }

    /// The harness runs the hook as it begins the turn, and the board may be told of the turn only after.
    #[test]
    fn a_prompts_hook_ahead_of_its_turns_report_is_judged_as_the_turn_begins() {
        let sent = || {
            let mut t = idle(CODEX);
            t.keys(1_000, b"/new");
            t.keys(1_000, b"\r");
            t.keys(1_000, b"hi");
            t.keys(1_000, b"\r");
            t
        };
        let fresh_after = |t: &mut Telling, state| {
            t.status(1_100, Some(state));
            t.thread_fresh()
        };
        // Both hooks of its first prompt. Nothing is proven, nor heard, before the turn is.
        let mut t = sent();
        t.prompt_named_early("thread-1");
        t.prompt_named_early("thread-1");
        assert!(!t.thread_fresh() && t.known_session().is_none());
        assert!(fresh_after(&mut t, Working));
        assert_eq!((t.known_session(), t.turn_session()), (Some("thread-1"), Some("thread-1")));
        // One of another conversation after it, in the turn or ahead of it too: neither is proven.
        assert!(!t.thread_proved("thread-left", Proof::Prompt) && !t.thread_fresh());
        for names in [["thread-left", "thread-1", "thread-1"], ["thread-1", "thread-left", "thread-1"]] {
            let mut t = sent();
            names.iter().for_each(|name| t.prompt_named_early(name));
            assert!(!fresh_after(&mut t, Working), "{names:?}");
            assert!(!t.thread_proved("thread-1", Proof::Prompt), "{names:?}");
        }
        // It is of that turn alone: whatever comes first leaves it behind for good.
        type Comes = fn(&mut Telling);
        let between: [(&str, Comes); 7] = [
            ("a key", |t| {
                t.keys(1_050, b"x");
            }),
            ("a command", |t| {
                t.keys(1_050, b"/new");
                t.keys(1_050, b"\r");
            }),
            ("a switch", |t| t.session_switched("thread-2")),
            ("another link", |t| t.selection_changed()),
            ("idle", |t| {
                t.status(1_050, Some(Idle));
            }),
            ("done", |t| {
                t.status(1_050, Some(Done));
            }),
            ("a report taken back", |t| {
                t.status(1_050, None);
            }),
        ];
        for (what, comes) in between {
            let mut t = sent();
            t.prompt_named_early("thread-left");
            comes(&mut t);
            assert!(!fresh_after(&mut t, Working), "{what}");
            assert_eq!(t.turn_session(), None, "{what}");
        }
    }

    #[test]
    fn a_switch_keeps_only_the_proof_it_was_made_on() {
        // session_switched_keeping_proof preserves a freshly recorded proof only at its exact selection.
        let mut t = idle(CODEX);
        assert!(t.thread_proved("thread-2", Proof::Call));
        let proved_at = t.selection();
        t.session_switched_keeping_proof("thread-2", proved_at);
        assert!(t.thread_fresh());
        let stale_at = t.selection();
        t.keys(10_000, b"/new");
        t.keys(10_000, b"\r");
        t.session_switched_keeping_proof("thread-2", stale_at);
        assert!(!t.thread_fresh());
    }

    #[test]
    fn command_door_reminder_blocks_type_line_and_run_until_cleared() {
        // Standing reminder blocks first-line TypeLine on a brand new untouched pane.
        let mut fresh = idle(CODEX);
        fresh.reminder_unresolved(true);
        assert_eq!(fresh.next(1_000, Some(1), false), Step::Nothing);
        assert_eq!(fresh.held(1_000, Some(1)), Some(Hold::ReminderUnresolved));
        fresh.reminder_unresolved(false);
        assert_eq!(fresh.next(1_000, Some(1), false), Step::TypeLine { upto: 1 });

        // Standing reminder also blocks Run on a proven pane until read() clears it.
        let mut proven = idle(CODEX);
        assert!(proven.thread_proved("thread-1", Proof::Call));
        proven.reminder_unresolved(true);
        assert_eq!(proven.next(1_000, Some(1), false), Step::Nothing);
        assert_eq!(proven.held(1_000, Some(1)), Some(Hold::ReminderUnresolved));
        proven.read();
        assert!(!proven.reminder());
        assert_eq!(
            proven.next(1_000, Some(2), false),
            Step::Run { session: "thread-1".into(), upto: 2, selection: proven.selection() }
        );
    }

    #[test]
    fn command_door_door_failed_ends_only_on_events_never_by_timer() {
        let mut t = idle(CODEX);
        assert!(t.thread_proved("thread-1", Proof::Call));
        let token = t.command_started(1);
        assert!(!t.command_ended(1_000, token, Outcome::NotStarted));
        assert_eq!(t.held(1_000, Some(1)), Some(Hold::DoorFailed));
        assert_eq!(t.next(1_000, Some(1), false), Step::Nothing);
        assert_eq!(t.next_deadline_ms(1_000), None);
        // Still held a day later with no timer firing.
        assert_eq!(t.next(86_400_000, Some(1), false), Step::Nothing);
        assert_eq!(t.held(86_400_000, Some(1)), Some(Hold::DoorFailed));

        // 1. Cleared by more_arrived().
        let mut a = t.clone();
        a.more_arrived();
        assert!(matches!(a.next(2_000, Some(1), false), Step::Run { .. }));

        // 2. Cleared by a status change.
        let mut b = t.clone();
        b.status(2_000, Some(Working));
        b.status(3_000, Some(Done));
        assert!(matches!(b.next(3_000 + SETTLE, Some(1), false), Step::Run { .. }));

        // 3. Cleared by keys() (after PERSON_QUIET_MS).
        let mut c = t.clone();
        c.keys(2_000, b"\x1b[B");
        assert!(matches!(c.next(2_000 + PERSON_QUIET_MS, Some(1), false), Step::Run { .. }));

        // 4. Cleared by thread_proved().
        let mut d = t.clone();
        assert!(d.thread_proved("thread-1", Proof::Call));
        assert!(matches!(d.next(2_000, Some(1), false), Step::Run { .. }));
    }

    #[test]
    fn command_door_never_types_or_presses_enter_after_first_person_key() {
        // 1. Key in Idle before proof: no TypeLine, ever. It is started again, once left alone.
        let mut t = idle(CODEX);
        t.keys(1_000, b"\x1b[B");
        assert_eq!(t.next(999 + PERSON_QUIET_MS, Some(1), false), Step::Nothing);
        assert_eq!(t.next(1_000 + PERSON_QUIET_MS, Some(1), false), Step::StartAgain { upto: 1 });
        assert_eq!(t.held(1_000 + PERSON_QUIET_MS, Some(1)), Some(Hold::ThreadUnconfirmed));

        // 2. Key during LineInPrompt (before Enter): never presses Enter.
        let mut t = idle(CODEX);
        assert_eq!(t.next(1_000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1_000, 1);
        t.keys(1_100, b"\x1b[B");
        assert_eq!(t.next(1_300, Some(1), false), Step::Nothing);
        assert_eq!(t.next(1_100 + PERSON_QUIET_MS, Some(1), false), Step::StartAgain { upto: 1 });
        assert_eq!(t.held(1_100 + PERSON_QUIET_MS, Some(1)), Some(Hold::ThreadUnconfirmed));

        // 3. Key during Entered: never presses Enter again. Codex may be starting still, and keeps the
        // line: its terminal is left to begin that turn for its while, and is starting until then.
        let mut t = idle(CODEX).with_first_turn_within_ms(FIRST_TURN);
        assert_eq!(t.next(1_000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1_000, 1);
        assert_eq!(t.next(1_300, Some(1), false), Step::PressEnter);
        t.enter_pressed(1_300);
        t.keys(1_400, b"\x1b[B");
        let until = 1_300 + FIRST_TURN;
        for now in [5_300, 10_000, 1_400 + PERSON_QUIET_MS, 20_000, 67_000, until - 1] {
            assert_eq!(t.next(now, Some(1), false), Step::Nothing, "at {now}");
            assert!(matches!(t.held(now, Some(1)), Some(Hold::Starting | Hold::PersonAtIt)), "at {now}");
        }
        assert_eq!(t.next_deadline_ms(20_000), Some(until), "woken as its while is over");
        // The line's turn begins late: nothing was lost, and nothing is started again.
        let mut late = t.clone();
        late.status(67_000, Some(Working));
        assert!(!late.untried() && late.about_to_read());
        late.read();
        late.status(70_000, Some(Done));
        assert_eq!(late.next(until, None, false), Step::Nothing);
        // It never does. Where nothing may be done about it, as its board link is not up, it is not said
        // to be starting for good.
        assert_eq!((t.held(until - 1, Some(1)), t.held(until, Some(1))), (Some(Hold::Starting), None));
        assert_eq!(t.next(until, Some(1), false), Step::StartAgain { upto: 1 });
        assert_eq!(t.held(until, Some(1)), Some(Hold::ThreadUnconfirmed));
        // A harness that gives its first turn no longer than the others is not waited for.
        let mut t = idle(CODEX);
        t.line_typed(1_000, 1);
        t.enter_pressed(1_300);
        t.keys(1_400, b"\x1b[B");
        assert_eq!(t.next(1_400 + PERSON_QUIET_MS, Some(1), false), Step::StartAgain { upto: 1 });
    }

    /// The Enter on the board's line may be the person's, as Codex is starting still: it is given as long
    /// to begin that turn as after the board's own.
    #[test]
    fn a_line_the_person_entered_in_a_slow_start_is_given_its_first_turns_while() {
        for (way, enter) in [(CODEX, &b"\r"[..]), (CODEX, b"\x1b[13u"), (TYPED, b"\r")] {
            let mut t = idle(way).with_first_turn_within_ms(FIRST_TURN);
            t.line_typed(1_000, 1);
            t.keys(1_100, enter);
            let until = 1_100 + FIRST_TURN;
            for now in [1_100 + TYPED_GRACE_MS, 1_100 + PERSON_QUIET_MS, 20_000, 67_000, until - 1] {
                assert_eq!(t.next(now, Some(1), false), Step::Nothing, "{way:?} at {now}");
                assert!(matches!(t.held(now, Some(1)), Some(Hold::Starting | Hold::PersonAtIt)), "{way:?} at {now}");
            }
            assert_eq!(t.next_deadline_ms(20_000), Some(until), "{way:?}: woken as its while is over");
            // The line's turn begins late.
            let mut late = t.clone();
            late.status(67_000, Some(Working));
            assert!(!late.untried() && late.about_to_read(), "{way:?}");
            late.read();
            late.status(70_000, Some(Done));
            assert_eq!(late.next(until, None, false), Step::Nothing, "{way:?}");
            // It never does.
            assert_eq!(t.held(until, Some(1)), None, "{way:?}");
            let again = if way == CODEX { Step::StartAgain { upto: 1 } } else { Step::TypeLine { upto: 1 } };
            assert_eq!(t.next(until, Some(1), false), again, "{way:?}");

            // Later turns begin within seconds.
            let mut t = idle(way).with_first_turn_within_ms(FIRST_TURN);
            t.status(200, Some(Working));
            t.status(500, Some(Done));
            t.line_typed(1_000, 1);
            t.keys(1_100, enter);
            assert_ne!(t.held(1_100 + PERSON_QUIET_MS, Some(1)), Some(Hold::Starting), "{way:?}");
            assert_eq!(t.next_deadline_ms(1_100 + PERSON_QUIET_MS), None, "{way:?}");
        }
    }

    /// The person's hand in a terminal that has had no turn leaves nothing that could prove its
    /// conversation: it is started again, where nothing of theirs is lost by it.
    #[test]
    fn command_door_touched_before_any_turn_is_started_again_unless_something_would_be_lost() {
        let after = |writes: &[&[u8]], turn: bool| {
            let mut t = idle(CODEX);
            if turn {
                t.status(500, Some(Working));
                t.status(900, Some(Done));
            }
            for write in writes {
                t.keys(1_000, write);
            }
            t.next(1_000 + PERSON_QUIET_MS, Some(1), false)
        };
        let click: &[u8] = b"\x1b[<0;10;5M\x1b[<0;10;5m";
        assert_eq!(after(&[], false), Step::TypeLine { upto: 1 });
        for hand in [click, b"\x1b[B", b"\x1b"] {
            assert_eq!(after(&[hand], false), Step::StartAgain { upto: 1 }, "{hand:?}");
            // What it says of itself as the person's next turn begins is waited for.
            assert_eq!(after(&[hand], true), Step::Nothing, "{hand:?}");
        }
        // What they left in the prompt, and the conversation they chose.
        assert_eq!(after(&[b"half a thought"], false), Step::Nothing);
        assert_eq!(after(&[b"/new", b"\r"], false), Step::Nothing);
        assert_eq!(after(&[b"/resume", b"\r", b"\x1b[B", b"\r", b"\x1b"], false), Step::Nothing);
        // What they sent, which Codex may take up only later: also after a click, and however long.
        assert_eq!(after(&[b"do this", b"\r"], false), Step::Nothing);
        assert_eq!(after(&[click, b"do this", b"\x1b[13u", click], false), Step::Nothing);
        let mut t = idle(CODEX);
        t.keys(1_000, b"do this");
        t.keys(1_000, b"\r");
        assert!(!t.untried());
        assert_eq!(t.next(1_000 + FIRST_TURN, Some(1), false), Step::Nothing);
        // An Enter in an empty prompt sends nothing.
        assert_eq!(after(&[b"\r"], false), Step::StartAgain { upto: 1 });
        // Its launch line may still begin its turn.
        let mut t = idle(CODEX).with_first_turn_within_ms(FIRST_TURN);
        t.role_boot_launched(0);
        t.keys(1_000, click);
        assert_eq!(t.next(FIRST_TURN - 1, Some(1), false), Step::Nothing);
        assert_eq!(t.next(FIRST_TURN, Some(1), false), Step::StartAgain { upto: 1 });
        // Until it may be, it is held as what it is, and asked for again.
        assert_eq!(t.held(FIRST_TURN + 1, Some(1)), Some(Hold::ThreadUnconfirmed));
        assert_eq!(t.next(FIRST_TURN + 1, Some(1), false), Step::StartAgain { upto: 1 });
        // A turn of the person's own there proves the conversation, and it is told of that message in it.
        let sent = FIRST_TURN + 1_000;
        t.keys(sent, b"hello");
        t.keys(sent, b"\r");
        t.status(sent + 100, Some(Working));
        assert!(t.thread_proved("thread-1", Proof::Prompt));
        t.status(sent + 1_000, Some(Done));
        let run = Step::Run { session: "thread-1".into(), upto: 1, selection: t.selection() };
        assert_eq!(t.next(sent + PERSON_QUIET_MS, Some(1), false), run);
    }

    #[test]
    fn command_door_reminder_is_unresolved_only_once_its_command_is_over() {
        for outcome in [Outcome::Exit(true), Outcome::Exit(false), Outcome::TimedOut] {
            let mut t = idle(CODEX);
            assert!(t.thread_proved("one", Proof::Call));
            let token = t.command_started(1);
            t.reminder_unresolved(true);
            assert_eq!(t.held(1_000, Some(1)), None, "still running");
            assert!(t.command_ended(2_000, token, outcome));
            assert_eq!(t.held(2_000, Some(1)), None, "waited for");
            assert_eq!(t.next(32_000, Some(1), false), Step::Nothing);
            assert_eq!(t.held(32_000, Some(1)), Some(Hold::ReminderUnresolved));
        }
    }

    #[test]
    fn command_door_turn_during_wait_without_read_holds_unresolved_and_new_holds_are_never_exhausted() {
        // CID-M12: turn starts during the 30s wait and ends without a read -> Working, then ReminderUnresolved.
        let mut t = idle(CODEX);
        assert!(t.thread_proved("thread-1", Proof::Call));
        let token = t.command_started(1);
        assert!(t.command_ended(1_000, token, Outcome::Exit(true)));
        t.status(2_000, Some(Working));
        assert_eq!(t.held(2_500, Some(1)), Some(Hold::Working));
        t.status(5_000, Some(Done));
        assert_eq!(t.held(5_000 + SETTLE, Some(1)), Some(Hold::ReminderUnresolved));
        assert_eq!(t.next(5_000 + SETTLE, Some(1), false), Step::Nothing);
        assert_eq!(t.exhausted_unread(5_000 + SETTLE, Some(1)), None);

        // DoorFailed, ThreadUnconfirmed, and DraftUnsure are likewise never BCC-01 exhausted.
        let mut door_failed = idle(CODEX);
        assert!(door_failed.thread_proved("thread-1", Proof::Call));
        let tok = door_failed.command_started(1);
        assert!(!door_failed.command_ended(1_000, tok, Outcome::NotStarted));
        assert_eq!(door_failed.held(1_000, Some(1)), Some(Hold::DoorFailed));
        assert_eq!(door_failed.exhausted_unread(1_000, Some(1)), None);

        let mut unconfirmed = idle(CODEX);
        unconfirmed.keys(1_000, b"\x1b[B");
        assert_eq!(unconfirmed.held(1_000 + PERSON_QUIET_MS, Some(1)), Some(Hold::ThreadUnconfirmed));
        assert_eq!(unconfirmed.exhausted_unread(1_000 + PERSON_QUIET_MS, Some(1)), None);

        let mut unsure = idle(TYPED);
        paste_a_path_less(&mut unsure, 1_000, 2);
        assert_eq!(unsure.held(1_000 + PERSON_QUIET_MS, Some(1)), Some(Hold::DraftUnsure));
        assert_eq!(unsure.exhausted_unread(1_000 + PERSON_QUIET_MS, Some(1)), None);
    }

    /// Scenario A: typed first line on a Codex pane starts a turn that ends without reading (no
    /// `reminders` row). Once settled, `held()` must report `Hold::ReminderUnresolved` (never
    /// `None`) so the pane shows the Stop/Start exit and notifies the owner via `GaveUp::Unconfirmed`.
    #[test]
    fn command_door_typed_first_line_turn_unread_holds_reminder_unresolved() {
        let mut t = idle(CODEX);
        assert_eq!(t.next(1_000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1_000, 1);
        assert_eq!(t.next(1_300, Some(1), false), Step::PressEnter);
        t.enter_pressed(1_300);
        t.status(1_500, Some(Working));
        assert!(!t.reminder());
        assert_eq!(t.held(1_600, Some(1)), Some(Hold::Working));
        assert!(t.thread_proved("thread-1", Proof::Prompt));
        assert!(t.status(5_000, Some(Done)));
        assert_eq!(t.held(5_000, Some(1)), Some(Hold::Settling));
        let settled = 5_000 + SETTLE;
        assert_eq!(t.next(settled, Some(1), false), Step::Nothing);
        assert_eq!(t.held(settled, Some(1)), Some(Hold::ReminderUnresolved));
        assert_eq!(Hold::ReminderUnresolved.gave_up(), Some(GaveUp::Unconfirmed));
        assert_eq!(t.exhausted_unread(settled, Some(1)), None);
        // Proving the conversation or pressing a key does not re-deliver or hide the unresolved hold.
        assert!(t.thread_proved("thread-1", Proof::Call));
        assert_eq!(t.next(settled + 1_000, Some(1), false), Step::Nothing);
        assert_eq!(t.held(settled + 1_000, Some(1)), Some(Hold::ReminderUnresolved));
        // Reading clears it; a later unread message then delivers via native Step::Run.
        t.read();
        assert_eq!(
            t.next(settled + 2_000, Some(2), false),
            Step::Run { session: "thread-1".into(), upto: 2, selection: t.selection() }
        );
    }

    /// Scenario B: when the person touches a Codex pane and retires an untaken typed first line
    /// (`LineInPrompt`, `Entered`, or Ctrl+C clear), `told_upto` is forgotten so once the person's
    /// own turn proves the conversation, the waiting message is delivered natively via `Step::Run`.
    #[test]
    fn command_door_retired_untaken_first_line_forgets_told_and_delivers_natively_once_proved() {
        // 1. Key during LineInPrompt, retired by next(): forgets told_upto and delivers via Run.
        let mut t = idle(CODEX);
        assert_eq!(t.next(1_000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1_000, 1);
        t.keys(1_100, b"\x1b[B");
        assert_eq!(t.next(1_300, Some(1), false), Step::Nothing);
        assert_eq!(t.told(), (None, 0));
        assert_eq!(t.held(1_100 + PERSON_QUIET_MS, Some(1)), Some(Hold::ThreadUnconfirmed));
        let send = 1_100 + PERSON_QUIET_MS + 100;
        t.keys(send, b"hello");
        t.keys(send + 10, b"\r");
        t.status(send + 100, Some(Working));
        assert!(t.thread_proved("thread-1", Proof::Prompt));
        assert!(t.status(send + 1_000, Some(Done)));
        assert_eq!(
            t.next(send + 10 + PERSON_QUIET_MS, Some(1), false),
            Step::Run { session: "thread-1".into(), upto: 1, selection: t.selection() }
        );

        // 2. Ctrl+C clearing LineInPrompt followed directly by person's own turn (no intermediate next()).
        let mut t = idle(CODEX);
        assert_eq!(t.next(1_000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1_000, 1);
        t.keys(1_100, b"\x03");
        t.keys(1_200, b"hello");
        t.keys(1_210, b"\r");
        t.status(1_300, Some(Working));
        assert!(t.thread_proved("thread-1", Proof::Prompt));
        assert!(t.status(2_000, Some(Done)));
        assert_eq!(
            t.next(1_210 + PERSON_QUIET_MS, Some(1), false),
            Step::Run { session: "thread-1".into(), upto: 1, selection: t.selection() }
        );

        // 3. Key during Entered, retired after TYPED_GRACE_MS with no turn: forgets told_upto.
        let mut t = idle(CODEX).with_first_turn_within_ms(FIRST_TURN);
        assert_eq!(t.next(1_000, Some(1), false), Step::TypeLine { upto: 1 });
        t.line_typed(1_000, 1);
        assert_eq!(t.next(1_300, Some(1), false), Step::PressEnter);
        t.enter_pressed(1_300);
        t.keys(1_400, b"\x1b[B");
        assert_eq!(t.next(1_300 + TYPED_GRACE_MS, Some(1), false), Step::Nothing);
        assert_eq!(t.told(), (None, 0));
        let send = 1_400 + PERSON_QUIET_MS;
        assert_eq!(t.held(send, Some(1)), Some(Hold::Starting));
        t.keys(send, b"hello");
        t.keys(send + 10, b"\r");
        t.status(send + 100, Some(Working));
        assert!(t.thread_proved("thread-1", Proof::Prompt));
        assert!(t.status(send + 1_000, Some(Done)));
        assert_eq!(
            t.next(send + 10 + PERSON_QUIET_MS, Some(1), false),
            Step::Run { session: "thread-1".into(), upto: 1, selection: t.selection() }
        );
    }
}
