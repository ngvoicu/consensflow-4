//! The board as the host runs it: the rules (`cf-engine`) joined to real panes and each
//! harness's adapter.
//!
//! A terminal is started when there is something to read in it and no pane is running there, in
//! the project's own folder: the Chief's and a lead's own one always; for a member that takes
//! tasks, one for each task it holds, on that task's own conversation, started when the task is
//! given and ended when it is accepted. A pane is told it has something to read only when
//! `cf_engine::may_point` allows it; the receipt is the agent's own `cf4 inbox` call.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_base::time::SystemClock;
use cf_engine::text::{TEAM_CHANGED_ROLES_NOTE, TEAM_CHANGED_ROSTER_NOTE};
use cf_engine::{text, Board, BoardError, Caller, GaveUp, Hold, Step, Telling, Trouble, Way};
use cf_harness::{Conversation, DeliveryDoor, Harness, McpServer, MemberLaunch, Named};
use cf_ledger::{Ledger, Member, Party, Project};
use cf_panes::{PaneConfig, PaneHandle, PaneLifecycleEvent};
use cf_proto::board::{parse_label, HarnessView};
use cf_proto::{BoardCall, BoardReply, BoardView, MemberRole, MemberView, ProgramState, TerminalView};
use tokio::sync::{broadcast, Notify};
use uuid::Uuid;

use crate::registry::PaneRegistry;
use crate::said;

mod delivery_loop;
mod dispatch;
mod failover;
mod input_owner;
mod lifecycle;
mod recovery;
mod views;
use views::Viewer;
mod watchers;

#[cfg(test)]
mod tests;

use input_owner::PaneInputOwner;
use recovery::{said_line, Identities, SeenTo};

/// How long a harness's own command for handing a message in is waited for. One that hangs
/// must not hold up the telling of anyone else.
const COMMAND_LIMIT: Duration = Duration::from_secs(5);
/// Poll interval ONLY while a `DeliveryDoor::File` file exists on disk waiting for an external
/// harness extension (Pi) to unlink it; zero polling otherwise (`ARCH-23`).
const DOOR_POLL: Duration = Duration::from_millis(150);
/// How many times in a row a member's harness may end with nothing read before the board
/// stops starting it: at start, or after a turn in which it did not read. Each start may be
/// a paid turn of a model.
const START_TRIES: u32 = 2;
/// Why a member is down when its harness never got as far as idle. Where to look is added
/// for whoever reads it: the person can look at its last screen, a member's agent cannot.
const ENDED_AS_IT_STARTED: &str = "harness exited during startup";
/// How long an accept waits for the member's turn to end. A member reports its task from inside
/// its turn, so whoever accepts at once arrives a moment before that turn is over.
const ACCEPT_WAIT: Duration = Duration::from_secs(30);

/// A time of day by the board's clock ([`Board::now`], [`BoardRuntime::wall_now`]): wall-clock
/// epoch milliseconds. Of another clock than [`UptimeMs`]: neither is ever taken for the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub(super) struct EpochMs(u64);

/// Milliseconds since this host began ([`BoardRuntime::uptime_ms`]), monotonic: what the telling
/// of panes and the host's own timers count by. Never a time of day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub(super) struct UptimeMs(u64);

/// The same explicit constructor, reading and arithmetic for each clock: no `From<u64>` and no
/// `Deref`, so a raw number becomes one only where it is named as one.
macro_rules! clock_ms {
    ($clock:ident) => {
        impl $clock {
            pub(super) const fn from_raw(ms: u64) -> Self {
                Self(ms)
            }

            pub(super) const fn as_u64(self) -> u64 {
                self.0
            }

            pub(super) const fn saturating_add_ms(self, delta_ms: u64) -> Self {
                Self(self.0.saturating_add(delta_ms))
            }

            #[allow(dead_code, reason = "beside `saturating_add_ms`: no board time is moved back yet")]
            pub(super) const fn saturating_sub_ms(self, delta_ms: u64) -> Self {
                Self(self.0.saturating_sub(delta_ms))
            }

            /// Milliseconds from `earlier` to this, none where `earlier` is later.
            pub(super) const fn saturating_sub(self, earlier: Self) -> u64 {
                self.0.saturating_sub(earlier.0)
            }
        }
    };
}
clock_ms!(EpochMs);
clock_ms!(UptimeMs);

/// Outcome of a two-phase stop-confirmed backup failover attempt (`ARCH-03`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailoverOutcome {
    /// Previous terminal was confirmed stopped and the task was assigned to the backup.
    Moved,
    /// Previous terminal could not be confirmed stopped; handoff kept pending and notice emitted.
    Blocked,
    /// Task/member is not eligible for backup failover (no backup, stopped, named task, etc.).
    NotEligible,
    /// Trigger referred to a pane that was already ended or swapped by another action.
    Stale,
}

/// Logs a non-fatal board/ledger/filesystem side-effect error instead of swallowing it silently (`ARCH-10`).
fn warn_err<T, E: std::fmt::Display>(op: &'static str, res: Result<T, E>) {
    if let Err(err) = res {
        tracing::warn!(op, error = %err, "board side-effect failed");
    }
}

/// The exit code of a host a test stopped at a step of a change (`BoardConfig::crash_at`).
#[cfg(feature = "fault-inject")]
pub const CRASHED: i32 = 86;

/// What the host needs to run a board.
pub struct BoardConfig {
    pub ledger_path: PathBuf,
    /// Where each launch's own files are written.
    pub launches_root: PathBuf,
    /// The `cf4` command a member's agent runs.
    pub cf4: PathBuf,
    pub env: Env,
    pub harnesses: Vec<Arc<dyn Harness>>,
    /// What is done about what a member's earlier terminals left running.
    pub leftovers: Leftovers,
    /// A named step of a change at which the host ends at once, as a crash does: for a test
    /// of what a crash there leaves. Only compiled in tests / `fault-inject` builds (`ARCH-24`).
    #[cfg(feature = "fault-inject")]
    pub crash_at: Option<String>,
}

/// What is done, just before a member's terminal starts, about what its earlier terminals
/// left running: the terminals of a host that was killed, most of all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Leftovers {
    /// What was written down for a terminal of the member's while it lived, and that no host
    /// ended itself, is ended. What else was found is left alone and said.
    #[default]
    End,
    /// Nothing is ended. What was found is said on the member's line.
    ListOnly,
}

/// What a read brought a member: kept while its turn goes on, and given again if it asks
/// again, since the answer to a read may be lost on its way and the read is done by then.
#[derive(Clone)]
struct Brought {
    /// The message, when there was one.
    message: Option<i64>,
    /// The member's place on the board and the task it holds as it stands, when that read
    /// carried them: each is said once for a terminal, and that once was this read.
    brief: Option<String>,
    standing: Option<String>,
}

struct LivePane {
    pane_id: String,
    /// Opaque revocable per-run grant passed to this terminal as `CF4_MEMBER` (`ARCH-02`).
    grant: String,
    door: DeliveryDoor,
    /// Everything that decides when and how this pane is told: `cf_engine::telling`.
    telling: Telling,
    /// The harness's own command is being run for this pane; nothing else is done meanwhile.
    command_running: bool,
    /// Its turn just ended with its task under way, and its harness's record is being read for
    /// a provider's refusal: nothing is typed to it until that is known, so that a message
    /// is not typed again into turns its provider refuses.
    refusal_check: bool,
    /// Counts each refusal check / turn start on this pane so a stale check cannot overwrite a
    /// newer turn's `refusal_check` flag (`ARCH-09`).
    refusal_seq: u64,
    /// Its harness just reported an error, and the host is waiting to see whether it stands
    /// (`ERROR_STANDS`) and checking for a refusal or backup move: nothing is typed meanwhile.
    error_check: bool,
    /// Counts each error spell on this pane so a standing-error check that wakes after the
    /// pane moved on (or after a newer error spell began) does nothing.
    error_seq: u64,
    /// Whether the agent has been given the member's role text.
    briefed: bool,
    /// FNV-1a revision of the last role brief delivered or synced for this pane (`A2-03`).
    brief_revision: u64,
    /// FNV-1a revision of the active project team roster last delivered or synced for this pane.
    roster_revision: u64,
    /// Whether the agent has read its inbox in this pane. With its first read it is told
    /// the task its member holds, as it stands; and a pane that ends with nothing read did not
    /// do what it was started for.
    has_read: bool,
    /// Turns that ended well (idle or done) once it had read: a fresh conversation of a
    /// Chief's, a lead's or a Counsel's that has had two is well, and its note says so no more.
    healthy_turns: u32,
    /// Whether the person has typed real input into this pane (distinguishing active user
    /// conversation from harness startup blips when deciding whether to send a brief-change notice).
    had_person_input: bool,
    /// What it was started on: the member's harness, and what that runs on, at that moment.
    /// A member changed since runs this until its next start.
    started_on: (String, RunsOn),
    /// Whether this terminal's harness has the `cf-board` MCP server attached, selecting the
    /// MCP-aware inbox pointer (`ARCH-19`).
    supports_mcp: bool,
    /// Whether the last turn of this terminal whose words were handed over had them from its
    /// harness's report of the turn's end (a first line) rather than from its record.
    said_with_its_report: bool,
    /// Cursor of the last `Who::Agent` entry already seen in this terminal's transcript record
    /// (`(agent_entry_count, at_ms, fnv1a_text_hash)`), preventing an earlier turn's transcript
    /// entry from ever being re-reported as a later silent turn's reply (`ARCH-14`).
    last_seen_reply: Option<ReplyCursor>,
    /// What the agent was brought since it was last told, while its turn goes on: it is
    /// brought one message a turn, and another read in the same turn brings that one again
    /// and no other, with whatever came beside it. Taken back whenever a turn begins or
    /// ends and whenever the board tells the pane, so that nothing a harness fails to
    /// report can leave it set.
    read_this_turn: Option<Brought>,
    /// The conversation this terminal was started to take up, by whose it is (a task's, or
    /// the member's own): `None` when it was started on a new one, or on none.
    took_up: Option<Option<i64>>,
    /// The new conversation this terminal was started on, to be written down once its
    /// harness has reported idle: whose it is, the harness, and its name.
    to_keep: Option<(Option<i64>, String, String)>,
    /// Its harness names its own session, and the board hears the name with the agent's
    /// calls: whose conversation it is, and the harness, for writing the name down then.
    named_by_the_agent: Option<(Option<i64>, String)>,
    /// Its harness names its own session in the record its launch tells it to keep (Devin's
    /// export), and the board reads the name there as each turn ends: whose conversation it
    /// is, and the harness, for writing the name down then.
    named_by_its_record: Option<(Option<i64>, String)>,
    /// Epoch milliseconds when this terminal was spawned (bounds read-only session discovery).
    launched_at_ms: EpochMs,
    /// The folder its launch wrote its own files in ([`BoardRuntime::launch_dir_for_start`]):
    /// deleted with its task's end, and by nobody while it runs
    /// ([`BoardRuntime::remove_launch_dir_if_unused`]).
    launch_dir: PathBuf,
    /// When the turn it is in, or was last in, began, by the time of day: what the agent
    /// said counts for a turn only when it was left since that turn began. Whether a turn
    /// is under way is the telling's to know (`Telling::in_turn`): it begins when work is
    /// reported after idle, done or nothing, and a question in the middle of it is the
    /// same turn.
    turn_began_ms: Option<EpochMs>,
    /// What was done, as this terminal was started, about what the member's terminals before
    /// it left running; said on the member's line while this one runs.
    left: Option<String>,
    /// What of that was asked to end and is gone, each by its program's name and number:
    /// told to the agent with its first read in this terminal.
    ended_at_start: Vec<String>,
    /// Single deduplicated notice referencing a message cut mid-turn by a host crash when a
    /// newer unread message is already queued ahead of it (`REL-04`): told once with the first
    /// read in this terminal.
    cut_turn_at_start: Option<String>,
    /// The rest of what was said of it.
    others_at_start: Vec<String>,
    /// What this terminal's line said first of what is left alone, by unique id and version:
    /// not said again while it runs ([`BoardRuntime::left_alone_said`]), unless this terminal
    /// ends before it got as far as idle.
    left_alone_newly: Vec<(u64, u32)>,
    /// Whether the person has already been notified once about a Claude Code folder-trust
    /// permission prompt on this terminal (`TEAM-35`).
    told_trust: bool,
    /// Its harness's error stood on a provider's spent quota and no backup took its work: when
    /// (board clock: wall-clock epoch ms) its rest ends, and the terminal is ended once so the
    /// next pass starts it again on its conversation to read what waits for it
    /// ([`BoardRuntime::quota_recoveries_due`]). Set only where the error stood
    /// (`told_of_an_error_that_stands`, [`quota_recovery_at`]); forgotten when its harness
    /// reports anything but an error, and when it falls due.
    quota_error_until_ms: Option<EpochMs>,
    /// Its spent quota's rest ended while nothing waited for it to read and it held no task under
    /// way (a Chief's or a lead's own terminal, most of all): it is started again on its
    /// conversation by the first pass that finds something unread there, from whoever it comes
    /// (a worker's result or question, the board's note), once. Not looked at for a deadline:
    /// what arrives wakes the pass itself. Forgotten as `quota_error_until_ms` is, and whenever
    /// that is set anew.
    quota_recover_on_unread: bool,
}

impl LivePane {
    /// At rest, as a change that waits for rest takes it: no command of its harness's running,
    /// and its telling at rest ([`Telling::at_rest`]): between turns, nothing being told to it,
    /// the person away from it.
    pub(super) fn is_at_rest(&self, uptime: UptimeMs) -> bool {
        !self.command_running && self.telling.at_rest(uptime.as_u64())
    }
}

/// Quiet window after the last team mutation before automatically flushing one coalesced
/// team-change notice to running coordinators (Chief + active leads). Project settings also
/// flushes immediately on Close via `BoardCall::TeamNotify`.
pub(super) const TEAM_CHANGE_DEBOUNCE_MS: u64 = 20_000;

/// Single brief retry window when a harness flushes its transcript record slightly after
/// reporting OSC 7501 turn-end (`ARCH-14`), replacing the old 15×100ms polling loop.
const RECORD_FLUSH_WAIT: Duration = Duration::from_millis(300);
/// What a coordinator said is copied as its turn ends, and once more this much later: a harness
/// may write the turn's last words to its record after it says the turn ended.
const SAID_COPY_AGAIN: Duration = Duration::from_secs(3);

/// How long an operation's receipt (`operation_receipts`, `ARCH-08`) is kept, by the board
/// clock: a call retried with the same operation id within it gets its first reply again.
const RECEIPT_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// How often (host uptime) the receipts older than [`RECEIPT_TTL_MS`] are deleted: on the first
/// delivery pass, then on the first pass after each of these.
const RECEIPT_PRUNE_EVERY_MS: u64 = 60 * 60 * 1000;
/// [`BoardRuntime::receipts_pruned_at`] before the first prune of this host.
const NEVER_PRUNED: u64 = u64::MAX;

/// Where the name of a conversation its harness names itself is read
/// ([`Named::FromItsRecord`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NamedIn {
    /// The log the harness writes in the launch folder, as a turn begins.
    Log,
    /// The record the launch told it to keep, as a turn ends.
    Record,
}

/// A Chief's or a lead's conversation that its terminal left for another of the same harness
/// (one begun anew in it, `/new`: heard from the agent, or read in the harness's record), kept
/// for its history, as one a Switch ends is: by its name, on what the terminal was started on,
/// from when it was written down to `now`. Nothing for a task's terminal, for the first name
/// of a conversation, for the same name again, or for one of another harness.
#[allow(clippy::too_many_arguments, reason = "what the conversation left is kept with, each from its own place")]
fn keep_the_conversation_left(
    ledger: &Ledger,
    member: &Member,
    key: PaneKey,
    (harness, name): (&str, &str),
    written: Option<(String, String)>,
    began_at_ms: Option<u64>,
    (model, effort): (Option<&str>, Option<&str>),
    now: u64,
) -> Result<(), cf_ledger::LedgerError> {
    let Some((on, left)) = written.filter(|(on, left)| key.task.is_none() && on == harness && left != name) else {
        return Ok(());
    };
    ledger.earlier_conversation_add(
        member.id,
        &cf_ledger::EarlierConversation {
            harness: on,
            name: Some(left),
            model: member.model_name.clone().or_else(|| model.map(str::to_owned)),
            effort: effort.map(str::to_owned),
            began_at_ms,
            ended_at_ms: now,
            cut: false,
            task_id: None,
        },
    )
}
/// Cursor of the last `Who::Agent` entry already seen in a terminal's transcript record
/// (`(agent_entry_count, at_ms, fnv1a_text_hash)`), preventing stale earlier-turn replies.
type ReplyCursor = (usize, Option<EpochMs>, u64);
/// The board's channel for a terminal whose harness does (or does not) get `cf-board` over MCP.
pub(super) fn channel_of(supports_mcp: bool) -> text::Channel {
    if supports_mcp {
        text::Channel::Mcp
    } else {
        text::Channel::Cli
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// The programs of the members' terminals: what a member's own commands are started under. One
/// is written down in the same moment its program is started, and stays until everything
/// that program started is seen to be gone. So whoever asks "is this caller inside a member's
/// terminal" is never answered from a list that a starting or an ending terminal is not in.
#[derive(Default)]
struct MemberPrograms {
    known: Vec<MemberProgram>,
    /// Terminals whose program the system could not name when it was started, each with
    /// its member.
    unknown: Vec<(i64, String)>,
}

struct MemberProgram {
    member_id: i64,
    pane_id: String,
    program: cf_process::tree::Root,
    /// The program as the system itself tells it from every other, when that was read as
    /// it was started and it named this host as its starter.
    identity: Option<cf_process::identity::Identity>,
}

/// Ends everything a program started, the program included, and says whether all of it is
/// seen to be gone.
fn end_program(program: &cf_process::tree::Root) -> bool {
    match cf_process::tree::end(program) {
        cf_process::tree::Ending::Nothing => true,
        cf_process::tree::Ending::Under(done) => done.join().unwrap_or(false),
        cf_process::tree::Ending::Unknown => false,
    }
}

/// On the line of a member whose terminal is on a new conversation because its own could not
/// be taken up.
/// What every per-run grant (a terminal's `CF4_MEMBER`) begins with: the only pass the host
/// takes from a member (`ARCH-02`, `A11-08`).
const GRANT_PREFIX: &str = "rg-";
const NEW_CONVERSATION: &str = "Started a fresh session — previous session couldn't be resumed";
/// How many turns a fresh conversation of a Chief's, a lead's or a Counsel's ends well, once it
/// has read, before [`NEW_CONVERSATION`] is said of it no more (`A11-07`).
const FRESH_PROVEN_AFTER_TURNS: u32 = 2;

/// How long a harness's own error stands before whoever decides is told of it: one that
/// the harness gets over by itself (it tries again) is over well within this.
const ERROR_STANDS: Duration = Duration::from_secs(2);
/// How long after a turn's end its harness's record is read for a provider's refusal: the
/// harness writes it as the turn ends.
const REFUSAL_LOOK: Duration = Duration::from_millis(500);
/// How much of a record's end is read for a refusal: the last turn is there.
const REFUSAL_MOST: u64 = 1024 * 1024;
/// How far a harness's clock, as its record says the time, may be behind the host's.
const REFUSAL_CLOCK_SLACK_MS: u64 = 2_000;

/// The bound on a harness's own command asked when its spent quota resets (`A11-16`).
const QUOTA_PROBE_BOUND: Duration = Duration::from_secs(5);
/// Fallback cooldown when a provider reports quota exhaustion without a reset timestamp (`TEAM-34`).
const DEFAULT_QUOTA_COOLDOWN_MS: u64 = 15 * 60 * 1000;
/// Cooldown for account credits or a moved/unavailable model until the person acts
/// ("Try again now" or changing the member's model) (`TEAM-34`).
const MANUAL_COOLDOWN_MS: u64 = 24 * 60 * 60 * 1000;

/// Why a member cannot go on, from its provider's refusal, in the board's words (when a limit
/// resets, where its record says), and what its harness wrote of it, masked.
struct Refused {
    reason: String,
    said: String,
}

impl Refused {
    fn of(refusal: &cf_harness::record::Refusal, now: EpochMs) -> Self {
        let reason = match refusal.refused {
            cf_harness::record::Refused::Quota => {
                match refusal.resets_at_ms.map(EpochMs::from_raw).filter(|at| *at > now) {
                    Some(at) => {
                        let minutes = at.saturating_sub(now).div_ceil(60_000);
                        format!("quota reached; resets in about {} h {} min", minutes / 60, minutes % 60)
                    }
                    None => "quota reached".to_owned(),
                }
            }
            cf_harness::record::Refused::Credits => "account out of credit".to_owned(),
            cf_harness::record::Refused::ModelUnavailable => "model unavailable or moved".to_owned(),
        };
        Self { reason, said: cf_harness::models::masked(&refusal.said) }
    }

    /// Epoch timestamp until which routed tasks should bypass this member for its backup (`TEAM-34`).
    fn cooldown_until(refusal: &cf_harness::record::Refusal, now: EpochMs) -> EpochMs {
        match refusal.refused {
            cf_harness::record::Refused::Quota => refusal
                .resets_at_ms
                .map(EpochMs::from_raw)
                .filter(|at| *at > now)
                .unwrap_or_else(|| now.saturating_add_ms(DEFAULT_QUOTA_COOLDOWN_MS)),
            cf_harness::record::Refused::Credits | cf_harness::record::Refused::ModelUnavailable => {
                now.saturating_add_ms(MANUAL_COOLDOWN_MS)
            }
        }
    }

    /// The rest a refusal puts its member on, said as `reason`: a spent quota or credit is the
    /// account's, and the members running the same harness on the same quota bucket rest with
    /// it; a model that is unavailable or moved is the member's alone.
    fn cooldown<'a>(refusal: &cf_harness::record::Refusal, now: EpochMs, reason: &'a str) -> Cooldown<'a> {
        Cooldown {
            until_ms: Self::cooldown_until(refusal, now),
            reason,
            share_bucket: matches!(
                refusal.refused,
                cf_harness::record::Refused::Quota | cf_harness::record::Refused::Credits
            ),
        }
    }

    /// Both, on one line, for a task moved to a backup.
    fn why(&self) -> String {
        format!("{}: {}", self.reason, self.said)
    }
}

/// When a terminal whose harness's error stood on `refusal`, and whose work no backup took, is
/// started again on its conversation: as the rest it is on for a spent quota ends. None for
/// anything else: a credit spent or a model gone waits for the person, and an error that is no
/// provider's refusal is not one time mends.
fn quota_recovery_at(refusal: Option<&cf_harness::record::Refusal>, cooldown: Option<Cooldown<'_>>) -> Option<EpochMs> {
    let quota = refusal?.refused == cf_harness::record::Refused::Quota;
    quota.then_some(cooldown?.until_ms)
}

/// A rest recorded on a member (`TEAM-34`): until when (board clock, epoch ms), why, and
/// whether the members of its project running the same harness on the same quota bucket
/// ([`cf_harness::Harness::quota_bucket`]) rest with it. Shared only for a provider's quota or
/// credit refusal; never for a model that is gone, nor for the person's `use-backup`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cooldown<'a> {
    until_ms: EpochMs,
    reason: &'a str,
    share_bucket: bool,
}

/// How long a harness may wait to be signed in before its member is taken not to be able to
/// run its task: agy asks to sign in for a moment as it starts, and gets over it by itself.
const SIGN_IN_STANDS: Duration = Duration::from_secs(4);
/// How long a Claude Code permission block stands before notifying the person once that one-time
/// folder trust is needed (`TEAM-35`).
const TRUST_NOTICE_STANDS: Duration = Duration::from_secs(2);

fn way_of(door: &DeliveryDoor) -> Way {
    match door {
        DeliveryDoor::TypedLine { enter_after_ms } => Way::Typed { enter_after_ms: *enter_after_ms },
        DeliveryDoor::File { .. } => Way::File,
        DeliveryDoor::Command { enter_after_ms, taken_within_ms, .. } => {
            Way::Command { enter_after_ms: *enter_after_ms, taken_within_ms: *taken_within_ms }
        }
    }
}

/// One terminal as the board shows it ([`TerminalView`]): its pane, running or ended with its
/// last screen kept; what its harness reports; and why it is not getting on, when it is not.
#[derive(Default)]
struct Shown {
    pane_id: Option<String>,
    running: bool,
    status: Option<cf_proto::Osc7501Record>,
    held: Option<String>,
}

/// One terminal of the board's: the Chief's or a lead's own (`task: None`), or one task's of a
/// member that takes tasks, which holds as many as it is given, each in a terminal of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct PaneKey {
    member: i64,
    task: Option<i64>,
}

impl PaneKey {
    /// The Chief's or a lead's one terminal.
    fn own(member: i64) -> Self {
        Self { member, task: None }
    }
}

/// What the board knows of one terminal ([`PaneKey`]): the pane that runs in it, and what was
/// said of its starts and of what did not reach it.
#[derive(Default)]
struct TerminalSlot {
    live: Option<LivePane>,
    /// A Chief or a lead was changed within its harness while this terminal runs: it is
    /// started again on its own conversation, on what the member runs on now, as soon as it
    /// is at rest (`Telling::at_rest`): between turns, nothing being told to it, the person
    /// away from it. A start of any other kind takes the change with it.
    change_at_rest: bool,
    /// The member's last pane, kept so its last screen can still be read.
    ended_pane: Option<String>,
    failed_starts: u32,
    start_error: Option<String>,
    /// `start_error` says its harness got as far as its prompt and ended, time after time,
    /// without reading its inbox: its last screen says why (`A11-07`).
    ended_unread: bool,
    /// Its member was given up on, and its task is being moved to the member's backup
    /// ([`BoardRuntime::moved_to_backup`]): set before the lock that saw it is let go, so that
    /// nobody is told meanwhile that the task has not reached the member. Cleared where it was
    /// not moved.
    moving: bool,
    /// Somebody was told that what is unread did not get to this member: told once for each
    /// such spell, until the member reads, is being told again, or is started.
    told_unread: bool,
    /// How the board had given up when that was said: told and not read is tried anew by
    /// a line from whoever leads the member.
    told_kind: Option<GaveUp>,
    /// The newest message that was seen to wait for this member: one after it is news.
    newest_seen: Option<i64>,
    /// Its terminal was started to take its conversation up and ended at once: it is to be
    /// started once more, on a new conversation.
    start_as_new: bool,
    /// What its reader should know of the terminal that runs now: it is on a new
    /// conversation because its own could not be taken up.
    note: Option<String>,
    /// What the terminal that could not take its conversation up had asked to end, of what
    /// the terminals before it left running, and is gone: said on the line, and told to the
    /// agent, of the terminal started in its place. The rest is seen to again by that start
    /// itself, and said by it once.
    ended_before: Vec<String>,
    /// Cut-turn standing notice preserved if the resumed conversation exits immediately and is
    /// restarted as a new conversation (`REL-04`).
    cut_turn_before: Option<String>,
    /// Caller that requested a pending manual Lead backup exchange (`MemberToBackup { now: false }`).
    swap_by: Option<Party>,
    /// Reason string for a pending deferred manual worker backup move (`MemberToBackup { now: false }`).
    move_to_backup_at_rest: Option<String>,
    /// Earliest wall-clock timestamp (ms) when another coordinator attention note may be sent
    /// for this slot (rule B3: at most once per rest window).
    attention_until_ms: Option<EpochMs>,
    /// The launch folder a start of this terminal is making and writing, from just before it
    /// is made until the pane is in `live` (which then holds it), or the start failed: no cleanup
    /// deletes it meanwhile ([`BoardRuntime::remove_launch_dir_if_unused`]).
    launching_dir: Option<PathBuf>,
}

/// What a restart of this host would cut now ([`BoardRuntime::update_readiness`], `UPD-17`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpdateReadiness {
    /// `blockers.len()`.
    pub active_turns: u32,
    /// Sorted by project, member, task.
    pub blockers: Vec<cf_proto::UpdateBlocker>,
    /// Slugs, sorted.
    pub open_projects: Vec<String>,
}

pub struct BoardRuntime {
    board: Board,
    cfg: BoardConfig,
    socket_path: PathBuf,
    panes: Arc<PaneRegistry>,
    harnesses: HashMap<&'static str, Arc<dyn Harness>>,
    /// Each terminal, by whose it is.
    terminals: Mutex<HashMap<PaneKey, TerminalSlot>>,
    /// Single per-pane ordered input gate serializing human input, resizes, and automated delivery (`ARCH-04`).
    input_owner: PaneInputOwner,
    /// Monotonic generation counter for per-run revocable grants (`ARCH-02`).
    run_gen: std::sync::atomic::AtomicI64,
    programs: Mutex<MemberPrograms>,
    /// See [`Identities`]. Read once, as the host opens.
    identities: Option<Identities>,
    /// When the processes of the members in a turn were last written down.
    written_down: Mutex<Instant>,
    /// Held by whoever is writing the members' processes down: one at a time.
    recording: Mutex<()>,
    /// The terminals that lived when this host began to stop: see [`BoardRuntime::closed`].
    lived_at_closing: Mutex<Vec<(i64, u64)>>,
    /// Held by the one call that is changing the board. A change checks, then acts, with the
    /// system in between: two at once would both pass the check. Starting a member's terminal
    /// is such a change too: it is never under way while a task is being accepted.
    turn: Mutex<()>,
    /// The projects whose members the board does not start: every project that was on the
    /// board when this host opened it, until the person resumes it; and one the person
    /// closed. Kept for this run of the host and nowhere else: a host that is started
    /// again opens every project paused. A project added in this run is not in it.
    paused: Mutex<HashSet<i64>>,
    wake: Notify,
    /// Set whenever a delivery pass deferred a `try_lock()` on `self.turn` so `run()` schedules a
    /// short retry instead of sleeping indefinitely with pending starts/switches.
    turn_contended: std::sync::atomic::AtomicBool,
    /// When (board clock: wall-clock epoch ms, never `uptime_ms`) the earliest cooldown that holds
    /// work back in line ends: the pass after it gives that work (`A11-06`). `Some(0)` at open,
    /// so a rest that ended while no host ran lets its work go on the first pass.
    rest_ends_at: Mutex<Option<EpochMs>>,
    /// What the telling of panes counts its time from.
    began: Instant,
    /// The host is ending, and its terminals with it: a terminal that ends now did not end
    /// by itself, and nobody is told of it.
    closing: std::sync::atomic::AtomicBool,
    /// Each change of a board: which, its number, and whether the list of projects changed
    /// with it.
    changed: broadcast::Sender<(String, u64, bool)>,
    /// How many changes of any board have been announced since the host began.
    changes: std::sync::atomic::AtomicU64,
    rt: tokio::runtime::Handle,
    /// Each harness's model lists, as read when asked.
    models: crate::models::ModelReads,
    /// Per-project deadline (`uptime_ms`) to flush a single coalesced team-change notice to running
    /// coordinators (Chief and leads) after a quiet window following edits.
    pending_team_notice: Mutex<HashMap<i64, UptimeMs>>,
    /// By member: what its earlier terminals left that is left alone (left by a terminal a host
    /// ended itself, or not seen while its terminal lived) and was said on its line, by unique
    /// id and version, while it runs. A build daemon that outlives its terminal by hours is
    /// said once, not at each start of the member's. Held alone: no other lock is taken while
    /// it is held.
    left_alone_said: Mutex<HashMap<i64, HashSet<(u64, u32)>>>,
    /// When (host uptime, [`BoardRuntime::uptime_ms`]) expired operation receipts were last
    /// deleted ([`BoardRuntime::prune_receipts_when_due`]); [`NEVER_PRUNED`] before the first.
    receipts_pruned_at: std::sync::atomic::AtomicU64,
}

/// A member's model as its launch passes it, its effort, and the model as its harness's list
/// names it: none of them the harness's own.
type CheckedRuns = (Option<String>, Option<String>, Option<String>);

/// What a member's harness runs on: its model as the launch passes it, the model as its list
/// names it, its effort, and the rest of the member's own arguments. Where those arguments
/// name the model or the effort (given before models were picked from lists), theirs is what
/// the harness runs on, as they come last: they are read out ([`Harness::own_pick`]), shown
/// as the member's model and effort, and passed once. Those that would make the harness ask
/// before it acts, or undo the folder's trust, are dropped: every team member acts without
/// asking.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RunsOn {
    model: Option<String>,
    model_name: Option<String>,
    effort: Option<String>,
    args: Vec<String>,
}

impl RunsOn {
    /// "pi (openai/gpt-5.6-luna · low)", as a terminal started on it is said to run.
    fn words(&self, harness: &str) -> String {
        let model = self.model_name.as_deref().or(self.model.as_deref());
        match (model, self.effort.as_deref()) {
            (Some(model), Some(effort)) => format!("{harness} ({model} · {effort})"),
            (Some(model), None) => format!("{harness} ({model})"),
            (None, Some(effort)) => format!("{harness} ({effort})"),
            (None, None) => harness.to_owned(),
        }
    }
}

fn refused(why: impl std::fmt::Display) -> BoardError {
    BoardError::Refused(why.to_string())
}

/// A harness's program, where ConsensFlow 3 finds one ([`crate::found`]).
fn find_program(env: &Env, name: &str) -> Option<PathBuf> {
    crate::found::program(env, name)
}

/// A folder as the board names it: resolved, so that two spellings of one folder are one.
fn resolved(dir: &str) -> String {
    cf_base::paths::canonical(dir).map(|path| path.to_string_lossy().into_owned()).unwrap_or_else(|_| dir.to_owned())
}

impl TerminalSlot {
    /// Its fresh conversation is shown to be well: [`NEW_CONVERSATION`] is said of it no more.
    /// Says whether that changed its line.
    fn fresh_proven(&mut self) -> bool {
        let said = self.note.as_deref() == Some(NEW_CONVERSATION);
        if said {
            self.note = None;
        }
        said
    }
}

impl BoardRuntime {
    pub fn open(
        cfg: BoardConfig,
        socket_path: &Path,
        panes: Arc<PaneRegistry>,
        rt: tokio::runtime::Handle,
    ) -> Result<Arc<Self>, BoardError> {
        let ledger = Ledger::open(&cfg.ledger_path)?;
        Self::open_with(ledger, Arc::new(SystemClock), cfg, socket_path, panes, rt)
    }

    /// Opens a `BoardRuntime` with an explicit `Ledger` and `Clock` (used by `open` and by fast
    /// in-memory unit tests with `ManualClock`, `ARCH-23`).
    pub(crate) fn open_with(
        ledger: Ledger,
        clock: Arc<dyn cf_base::time::Clock>,
        cfg: BoardConfig,
        socket_path: &Path,
        panes: Arc<PaneRegistry>,
        rt: tokio::runtime::Handle,
    ) -> Result<Arc<Self>, BoardError> {
        #[cfg_attr(not(feature = "fault-inject"), allow(unused_mut))]
        let mut board = Board::new(ledger, clock);
        #[cfg(feature = "fault-inject")]
        if let Some(at) = cfg.crash_at.clone() {
            // At once, with nothing run on the way out: a change not yet kept is not kept.
            board = board.stopping_at(Arc::new(move |step| {
                if step == at {
                    std::process::exit(CRASHED);
                }
            }));
        }
        // No terminal outlives the host that started it: every grant an earlier host issued is
        // revoked before this one launches any (`A11-08`).
        board.ledger().run_grant_revoke_all(board.now())?;
        let harnesses = cfg.harnesses.iter().map(|harness| (harness.id(), Arc::clone(harness))).collect();
        let (changed, _) = broadcast::channel(64);
        // Every project the store holds opens paused: its members come back on the person's
        // word, each in its own conversation, and not by themselves for what is unread.
        let paused: HashSet<i64> = board
            .ledger()
            .projects()
            .map(|projects| projects.iter().map(|project| project.id).collect())
            .unwrap_or_default();
        // What an earlier run of the machine wrote down of the members' terminals names
        // nothing that runs now.
        let identities = Identities::read();
        if let Some(identities) = &identities {
            warn_err(
                "member_processes_forget_other_runs",
                board.ledger().member_processes_forget_other_runs(&identities.boot),
            );
        }
        let runtime = Self {
            board,
            cfg,
            socket_path: socket_path.to_path_buf(),
            panes,
            harnesses,
            terminals: Mutex::new(HashMap::new()),
            input_owner: PaneInputOwner::new(),
            run_gen: std::sync::atomic::AtomicI64::new(0),
            programs: Mutex::new(MemberPrograms::default()),
            identities,
            written_down: Mutex::new(Instant::now()),
            recording: Mutex::new(()),
            lived_at_closing: Mutex::new(Vec::new()),
            turn: Mutex::new(()),
            paused: Mutex::new(paused),
            wake: Notify::new(),
            turn_contended: std::sync::atomic::AtomicBool::new(false),
            rest_ends_at: Mutex::new(Some(EpochMs::from_raw(0))),
            began: Instant::now(),
            models: crate::models::ModelReads::new(),
            pending_team_notice: Mutex::new(HashMap::new()),
            left_alone_said: Mutex::new(HashMap::new()),
            receipts_pruned_at: std::sync::atomic::AtomicU64::new(NEVER_PRUNED),
            closing: std::sync::atomic::AtomicBool::new(false),
            changed,
            changes: std::sync::atomic::AtomicU64::new(0),
            rt,
        };
        let runtime = Arc::new(runtime);
        // A Switch that waited for a turn to end, kept across the host that ended: no terminal
        // runs now, so it is done before anything else.
        for (member_id, _) in runtime.board.ledger().switches()? {
            if let Err(why) = runtime.switch_member(member_id) {
                // Said on the member's line; the host opens whatever comes of one switch.
                let mut slots = runtime.slots();
                let slot = slots.entry(PaneKey::own(member_id)).or_default();
                slot.start_error = Some(format!("its Switch could not be done: {why}"));
                slot.ended_unread = false;
            }
        }
        // What the coordinators said while no host ran, or before this build copied it, is
        // copied now, while their records are there.
        let mut all = Vec::new();
        for project in runtime.board.ledger().projects()? {
            for member in runtime.board.ledger().members(project.id)? {
                if member.standing() {
                    all.extend(runtime.said_conversations(member.id));
                }
            }
        }
        runtime.copy_said_soon(all);
        // What the host that ended had under way is kept: a Switch asked before the member is
        // started again tells of the turn that was cut. A start uses it up.
        Ok(runtime)
    }

    /// All conversations of `member_id` (coordinators and task-taking workers) whose said lines
    /// the board copies: every active conversation (`task_id = None` for coordinators, `Some(task_id)`
    /// for workers) plus every earlier conversation, deduplicated by `(harness, name)` keeping the
    /// most recent task's launch context so continued (`--after`) tasks are copied once from their
    /// latest record (`A2-16`).
    fn said_conversations(&self, member_id: i64) -> Vec<said::Conversation> {
        let ledger = self.board.ledger();
        let mut seen: HashSet<(String, String)> = HashSet::new();
        let mut all: Vec<said::Conversation> = Vec::new();
        // Active conversations first (newest first), then earlier conversations (already newest first).
        for active in ledger.conversations_of_member(member_id).unwrap_or_default().into_iter().rev() {
            if seen.insert((active.harness.clone(), active.name.clone())) {
                all.push(said::Conversation {
                    member_id,
                    harness: active.harness,
                    name: active.name,
                    task_id: active.task_id,
                });
            }
        }
        for one in ledger.earlier_conversations(member_id).unwrap_or_default() {
            let Some(name) = one.name else { continue };
            if seen.insert((one.harness.clone(), name.clone())) {
                all.push(said::Conversation { member_id, harness: one.harness, name, task_id: one.task_id });
            }
        }
        all
    }

    /// Copies what was said in each of `conversations` into the store, from each harness's own
    /// record ([`said::copy`]). It reads files, so never with the board's turn held: a history
    /// told (a call that only looks) copies first, and so do coordinator turn ends, Switches,
    /// and worker task accept/cancel/failover off-turn (`A2-16`, `#9`).
    fn copy_said(&self, conversations: &[said::Conversation]) {
        let Some(folders) = crate::history::Folders::of(&self.cfg.env) else {
            return;
        };
        let ledger = self.board.ledger();
        for one in conversations {
            let Ok(Some(member)) = ledger.member(one.member_id) else { continue };
            let Ok(Some(project)) = ledger.project(member.project_id) else { continue };
            let cwd =
                cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
            let harness = self.harnesses.get(one.harness.as_str()).cloned();
            let key = PaneKey { member: member.id, task: one.task_id };
            let launch_dir = self.launch_dir(&project, &member, key);
            warn_err(
                "said_copy",
                said::copy(ledger, harness.as_deref(), &folders.place(&cwd, Some(&launch_dir)), one, self.board.now()),
            );
        }
    }

    /// [`BoardRuntime::copy_said`] off the board's own work: now, and once more a little later.
    fn copy_said_soon(self: &Arc<Self>, conversations: Vec<said::Conversation>) {
        self.copy_said_soon_with_cleanup(conversations, None);
    }

    /// [`BoardRuntime::copy_said`] off the board's own work, optionally deleting a finished task's
    /// launch folder ONLY after the final copy completes so harnesses storing exports beside
    /// `launch_dir` (Devin) are captured first (`A2-16`, `#9`).
    pub(super) fn copy_said_soon_with_cleanup(
        self: &Arc<Self>,
        conversations: Vec<said::Conversation>,
        cleanup_dir: Option<PathBuf>,
    ) {
        if conversations.is_empty() {
            // Called with the board's turn held (a task accepted or cancelled): no start meanwhile.
            if let Some(dir) = cleanup_dir {
                self.remove_launch_dir_if_unused(&dir);
            }
            return;
        }
        let runtime = Arc::clone(self);
        self.rt.spawn(async move {
            for wait in [Duration::ZERO, SAID_COPY_AGAIN] {
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                }
                let (runtime, conversations) = (Arc::clone(&runtime), conversations.clone());
                let _ = tokio::task::spawn_blocking(move || runtime.copy_said(&conversations)).await;
            }
            if let Some(dir) = cleanup_dir {
                let _ = tokio::task::spawn_blocking(move || {
                    // Off the board's turn by now: taken, so that no start makes this folder
                    // between the look and the delete ([`BoardRuntime::remove_launch_dir_if_unused`]).
                    let _turn = runtime.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    runtime.remove_launch_dir_if_unused(&dir);
                })
                .await;
            }
        });
    }

    /// A turn of a harness that names its conversation itself began, or ended
    /// ([`Named::FromItsRecord`]): the name is read in its log, or in its record, off the
    /// board's own work, now and once more a little later
    /// ([`BoardRuntime::name_from_its_record`]).
    fn name_from_its_record_soon(
        self: &Arc<Self>,
        key: PaneKey,
        of_task: Option<i64>,
        harness: String,
        runs: (Option<String>, Option<String>),
        named_in: NamedIn,
    ) {
        let runtime = Arc::clone(self);
        self.rt.spawn(async move {
            for wait in [Duration::ZERO, SAID_COPY_AGAIN] {
                tokio::time::sleep(wait).await;
                let (runtime, harness, runs) = (Arc::clone(&runtime), harness.clone(), runs.clone());
                let _ = tokio::task::spawn_blocking(move || {
                    runtime.name_from_its_record(key, of_task, &harness, &runs, named_in);
                })
                .await;
            }
        });
    }

    /// The name of the conversation the terminal of `key` is in, read in the log its harness
    /// writes in the launch folder as a turn begins (the harness has taken a line in it: there
    /// is something to take up), or in the record its launch told the harness to keep as a turn
    /// ends; written down where it is not the one written already: the first turn of a new
    /// conversation, or one begun anew in its terminal. With it, what that terminal was started
    /// on, as for a name heard from the agent. A Chief's or a lead's is copied as its turn ends.
    /// Not where the member has moved to another harness since.
    fn name_from_its_record(
        &self,
        key: PaneKey,
        of_task: Option<i64>,
        harness_id: &str,
        (model, effort): &(Option<String>, Option<String>),
        named_in: NamedIn,
    ) {
        let ledger = self.board.ledger();
        let Ok(Some(member)) = ledger.member(key.member) else { return };
        if member.harness != harness_id {
            return;
        }
        let Ok(Some(project)) = ledger.project(member.project_id) else { return };
        let (Some(harness), Some(folders)) =
            (self.harnesses.get(harness_id), crate::history::Folders::of(&self.cfg.env))
        else {
            return;
        };
        let cwd = cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
        let launch_dir = self.launch_dir(&project, &member, key);
        let name = match named_in {
            NamedIn::Log => crate::history::name_in_log(harness.as_ref(), &launch_dir),
            NamedIn::Record => {
                crate::history::name_in_record(harness.as_ref(), &folders.place(&cwd, Some(&launch_dir)))
            }
        };
        let Some(name) = name else {
            return;
        };
        let written = ledger.conversation_of(member.id, of_task).ok().flatten();
        if written.as_ref().is_none_or(|(on, was)| on != harness_id || *was != name) {
            let now = self.board.now();
            let began_at_ms = ledger.conversation_began(member.id, of_task).ok().flatten();
            warn_err(
                "record_conversation_set",
                ledger.atomic(|| -> Result<(), cf_ledger::LedgerError> {
                    keep_the_conversation_left(
                        ledger,
                        &member,
                        key,
                        (harness_id, &name),
                        written,
                        began_at_ms,
                        (model.as_deref(), effort.as_deref()),
                        now,
                    )?;
                    ledger.conversation_set(member.id, of_task, harness_id, &name, now)?;
                    ledger.conversation_launched(member.id, of_task, model.as_deref(), effort.as_deref(), now)
                }),
            );
        }
        if key.task.is_none() && named_in == NamedIn::Record {
            self.copy_said(&[said::Conversation {
                member_id: member.id,
                harness: harness_id.to_owned(),
                name,
                task_id: None,
            }]);
        }
    }

    /// Whether `harness` names its own session in a way the host can find, read-only, on disk
    /// ([`cf_harness::Harness::session_scan`]).
    pub(super) fn scans_sessions(&self, harness: &str) -> bool {
        self.harnesses.get(harness).is_some_and(|h| h.session_scan().is_some())
    }

    /// Finds the session an unnamed terminal's harness began on its own
    /// ([`BoardRuntime::discover_session`]), off the board's own work: a moment from now, and
    /// twice more a little later, until it is found.
    fn discover_session_soon(
        self: &Arc<Self>,
        key: PaneKey,
        of_task: Option<i64>,
        harness: String,
        launched_at_ms: EpochMs,
        runs: (Option<String>, Option<String>),
    ) {
        let runtime = Arc::clone(self);
        self.rt.spawn(async move {
            for wait in [Duration::from_millis(400), Duration::from_millis(1_500), SAID_COPY_AGAIN] {
                tokio::time::sleep(wait).await;
                let (rt, harness, runs) = (Arc::clone(&runtime), harness.clone(), runs.clone());
                let captured = tokio::task::spawn_blocking(move || {
                    rt.discover_session(key, of_task, &harness, launched_at_ms, &runs)
                })
                .await
                .unwrap_or(false);
                if captured {
                    break;
                }
            }
        });
    }

    /// Best-effort read-only discovery of the session the terminal of `key` (launched at
    /// `launched_at_ms`) is in, where its harness names its own and the board has not heard the
    /// name: Codex paused mid-turn before `-c notify` fires, or the person kept their own
    /// `notify`; Muse Code on Windows, where no `SessionStart` hook is added. Whose a session is
    /// is the adapter's to say ([`cf_harness::scan::SessionOwner`]): by the folder it runs in,
    /// unsure while another unnamed terminal of the harness runs in the same project; or by the
    /// harness's process, exact anywhere on the host. A name heard from the agent, or from its
    /// hook, always wins. Says whether there is nothing more to look for.
    fn discover_session(
        &self,
        key: PaneKey,
        of_task: Option<i64>,
        harness_id: &str,
        launched_at_ms: EpochMs,
        (model, effort): &(Option<String>, Option<String>),
    ) -> bool {
        use cf_harness::scan::SessionOwner;
        let ledger = self.board.ledger();
        let Ok(Some(member)) = ledger.member(key.member) else { return true };
        if member.harness != harness_id {
            return true;
        }
        let Some(scan) = self.harnesses.get(harness_id).and_then(|h| h.session_scan()) else { return true };
        if ledger.conversation_of(member.id, of_task).ok().flatten().is_some() {
            return true;
        }
        let Ok(Some(project)) = ledger.project(member.project_id) else { return true };
        // Who else may own a session found: the project's members, or anyone's on the host.
        let in_reach: Option<HashSet<i64>> = match scan.owner {
            SessionOwner::Cwd => Some(ledger.members(project.id).unwrap_or_default().iter().map(|m| m.id).collect()),
            SessionOwner::Pid => None,
        };
        // Its pane and the other live terminals of the harness within reach, under `slots()`,
        // dropped before `programs()` or SQLite (canonical lock order, never nested).
        let (pane_id, others): (String, Vec<(PaneKey, Option<i64>)>) = {
            let slots = self.slots();
            let Some(live) = slots.get(&key).and_then(|s| s.live.as_ref()) else {
                return true;
            };
            if live.launched_at_ms != launched_at_ms {
                return true;
            }
            let others = slots
                .iter()
                .filter(|(other, _)| {
                    **other != key && in_reach.as_ref().is_none_or(|members| members.contains(&other.member))
                })
                .filter_map(|(other, slot)| {
                    let (task_id, harness) = slot.live.as_ref()?.named_by_the_agent.as_ref()?;
                    (harness == harness_id).then_some((*other, *task_id))
                })
                .collect();
            (live.pane_id.clone(), others)
        };
        let others_unnamed = others
            .iter()
            .any(|(other, task_id)| ledger.conversation_of(other.member, *task_id).ok().flatten().is_none());
        let cwd = cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
        let owner = match scan.owner {
            SessionOwner::Cwd => crate::history::Owner::Cwd(&cwd),
            SessionOwner::Pid => crate::history::Owner::Pid(
                self.programs()
                    .known
                    .iter()
                    .find(|entry| entry.pane_id == pane_id)
                    .map(|entry| u64::from(entry.program.pid)),
            ),
        };
        let Some(folders) = crate::history::Folders::of(&self.cfg.env) else { return false };
        let Ok(known) = ledger.known_conversation_names(harness_id) else { return false };
        let Some(session_id) = crate::history::unclaimed_session(
            &scan,
            &folders.host_env(),
            owner,
            launched_at_ms.as_u64(),
            others_unnamed,
            &known,
        ) else {
            return false;
        };
        // Re-check under the transaction so an authoritative MCP/CLI/hook call always wins.
        let now = self.board.now();
        let saved = ledger.atomic(|| -> Result<bool, cf_ledger::LedgerError> {
            if ledger.conversation_of(member.id, of_task)?.is_some() {
                return Ok(false);
            }
            ledger.conversation_set(member.id, of_task, harness_id, &session_id, now)?;
            ledger.conversation_launched(member.id, of_task, model.as_deref(), effort.as_deref(), now)?;
            Ok(true)
        });
        if matches!(saved, Ok(true)) {
            if let Some(live) =
                self.slots().get_mut(&key).and_then(|s| s.live.as_mut()).filter(|l| l.launched_at_ms == launched_at_ms)
            {
                live.telling.session(&session_id);
            }
            return true;
        }
        ledger.conversation_of(member.id, of_task).ok().flatten().is_some()
    }

    fn is_paused(&self, project_id: i64) -> bool {
        self.paused.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(&project_id)
    }

    fn set_paused(&self, project_id: i64, paused: bool) {
        let mut all = self.paused.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if paused {
            all.insert(project_id);
        } else {
            all.remove(&project_id);
        }
    }

    /// What a restart of this host would cut, across all its projects (`UPD-17`). Every live
    /// member terminal (its pane still alive) that is in a turn, running its harness's own
    /// command, or not yet at rest ([`Telling::at_rest`]) is a blocker; `active_turns` counts
    /// them all, so an updater never takes a host with blockers to be ready. Open projects are
    /// those not paused, with any paused project that still has a live terminal.
    pub fn update_readiness(&self) -> Result<UpdateReadiness, BoardError> {
        let now = self.uptime_ms();
        // Taken from the terminals under their lock alone; the panes and the store are asked
        // once it is let go.
        let live: Vec<(PaneKey, String, Option<&'static str>)> = self
            .slots()
            .iter()
            .filter_map(|(key, slot)| {
                let live = slot.live.as_ref()?;
                let reason = if live.telling.in_turn() {
                    Some("turn in progress")
                } else if live.command_running {
                    Some("command running")
                } else if !live.telling.at_rest(now.as_u64()) {
                    Some("settling / not at rest")
                } else {
                    None
                };
                Some((*key, live.pane_id.clone(), reason))
            })
            .collect();
        let live: Vec<(PaneKey, Option<&'static str>)> = live
            .into_iter()
            .filter(|(_, pane_id, _)| self.panes.get(pane_id).is_some_and(|pane| pane.snapshot().alive))
            .map(|(key, _, reason)| (key, reason))
            .collect();

        let ledger = self.board.ledger();
        let projects: HashMap<i64, Project> = ledger.projects()?.into_iter().map(|p| (p.id, p)).collect();
        let mut with_live: HashSet<i64> = HashSet::new();
        let mut blockers = Vec::new();
        for (key, reason) in live {
            let member = ledger.member(key.member)?;
            let project = member.as_ref().and_then(|m| projects.get(&m.project_id));
            if let Some(project) = project {
                with_live.insert(project.id);
            }
            let Some(reason) = reason else {
                continue;
            };
            blockers.push(cf_proto::UpdateBlocker {
                project_slug: project.map(|p| p.slug.clone()).unwrap_or_default(),
                project_name: project.map(|p| p.name.clone()).unwrap_or_default(),
                member: member.map_or_else(|| format!("member {}", key.member), |m| m.name),
                task: key.task.map(cf_proto::board::task_label),
                reason: reason.to_owned(),
            });
        }
        blockers.sort_by(|a, b| {
            (&a.project_slug, &a.member, &a.task, &a.reason).cmp(&(&b.project_slug, &b.member, &b.task, &b.reason))
        });
        let mut open_projects: Vec<String> = projects
            .values()
            .filter(|p| !self.is_paused(p.id) || with_live.contains(&p.id))
            .map(|p| p.slug.clone())
            .collect();
        open_projects.sort();
        Ok(UpdateReadiness { active_turns: u32::try_from(blockers.len()).unwrap_or(u32::MAX), blockers, open_projects })
    }

    /// The host is ending every terminal: none of them ends by itself from here on. Which
    /// of them live now is kept, for [`BoardRuntime::closed`].
    pub fn closing(&self) {
        self.closing.store(true, std::sync::atomic::Ordering::SeqCst);
        *self.lived_at_closing.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = self.terminals_that_live();
    }

    /// Every terminal that lived when this host began to stop was ended by it, with
    /// whatever it ends of what they started. What still runs of them was left on purpose
    /// or was out of the host's reach (a command that had lost its starter): a later host says it at the member's next start, and ends
    /// none of it. **Not** the rows of a terminal that had ended by itself before: nobody
    /// ended that one, and its command is ended at the member's next start.
    pub fn closed(&self) {
        let lived: Vec<(i64, u64)> =
            std::mem::take(&mut *self.lived_at_closing.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        for (member_id, terminal) in lived {
            warn_err("member_processes_closed", self.board.ledger().member_processes_closed(member_id, terminal));
        }
    }

    /// Each change of a board as it happens: which board, the change's number, and whether
    /// the list of projects changed with it.
    pub fn subscribe(&self) -> broadcast::Receiver<(String, u64, bool)> {
        self.changed.subscribe()
    }

    /// Every board with the number of the last change announced: what a client that fell
    /// behind is sent, so that it asks again for whichever board it shows, and for the list
    /// of projects, which may have changed meanwhile.
    pub fn all_changed(&self) -> Vec<(String, u64, bool)> {
        let now = self.changes.load(std::sync::atomic::Ordering::SeqCst);
        self.board
            .ledger()
            .projects()
            .map(|projects| projects.into_iter().map(|project| (project.slug, now, true)).collect())
            .unwrap_or_default()
    }

    fn touched(&self, project: &Project) {
        self.announce_change(project, false);
    }

    /// A change that the list of projects shows: a project added, renamed or described.
    fn touched_in_the_list(&self, project: &Project) {
        self.announce_change(project, true);
    }

    fn announce_change(&self, project: &Project, listed: bool) {
        let number = self.changes.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let _ = self.changed.send((project.slug.clone(), number, listed));
        self.wake.notify_one();
    }

    /// A Chief or a lead about to take its own conversation up, whose harness's record says the
    /// conversation last ran on another model than its last terminal was started on: the person
    /// picked that one in its terminal (the harness's own /model). It is kept: written as the
    /// member's model and effort, said on its line, and passed to the launch. Not where the
    /// board's own model was changed since that terminal started (the later act stands), nor a
    /// model the harness moved to by itself (a fallback), nor where the record cannot be read.
    fn own_model_at_reopen(&self, member: &Member) -> Option<Member> {
        if !member.standing() {
            return None;
        }
        let ledger = self.board.ledger();
        let (on, name) = ledger.conversation_of(member.id, None).ok().flatten()?;
        if on != member.harness {
            return None;
        }
        let launched = ledger.conversation_launched_on(member.id, None).ok().flatten()?;
        let (launched_model, launched_effort) = (launched.model, launched.effort);
        let runs = self.runs_on(member);
        if runs.model != launched_model || runs.effort != launched_effort {
            return None;
        }
        let harness = self.harnesses.get(member.harness.as_str())?;
        // Only a model picked from the harness's own list, which its record spells the same: one
        // that reached the launch from the member's old arguments (an alias the list does not
        // hold) may be spelled otherwise there, and is no change of the person's.
        if member.model_name.is_none() || harness.own_pick(&member.args).model.is_some() {
            return None;
        }
        let folders = crate::history::Folders::of(&self.cfg.env)?;
        let project = ledger.project(member.project_id).ok().flatten()?;
        let cwd = cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
        let launch_dir = self.launch_dir(&project, member, PaneKey::own(member.id));
        let (text, _) = crate::history::record_text(
            harness.as_ref(),
            &folders.place(&cwd, Some(&launch_dir)),
            &name,
            crate::history::LAST_USED_MOST,
        )
        .ok()?;
        // Launched on the harness's own model, any model its record names is the harness's own
        // as well as the person's: they cannot be told apart, and nothing is kept.
        let launched_as = launched_model.as_deref()?;
        let used = harness.record_last_used(&text)?;
        // Only what the record says since that terminal started: before, its launch's own model
        // won over the conversation's.
        if used.at_ms.is_none_or(|at| at <= launched.at_ms) {
            return None;
        }
        let effort = if used.model == launched_as {
            // The same model: its effort is the person's only where the launch passed one (a
            // launch on the harness's own effort runs at whatever the record names).
            match (&launched_effort, &used.effort) {
                (Some(was), Some(now)) if was != now => Some(now.clone()),
                _ => return None,
            }
        } else {
            used.effort.clone().or(launched_effort.clone())
        };
        // A model its harness moved to by itself is never the person's; one the launch asked
        // for is no change either way.
        if used.by_harness {
            return None;
        }
        ledger
            .member_change(
                member.id,
                &member.harness,
                Some(&used.model),
                effort.as_deref(),
                Some(&used.model),
                &runs.args,
            )
            .ok()?;
        let changed = ledger.member(member.id).ok().flatten()?;
        let mut slots = self.slots();
        slots.entry(PaneKey::own(member.id)).or_default().note = Some(format!(
            "Kept model picked via /model: {}",
            RunsOn { model: Some(used.model.clone()), model_name: Some(used.model), effort, args: Vec::new() }
                .words(&member.harness)
        ));
        Some(changed)
    }

    /// The roles a project's team members hold, each once.
    fn roles_held(&self, project_id: i64) -> Vec<MemberRole> {
        let mut held: Vec<MemberRole> = self
            .board
            .ledger()
            .members(project_id)
            .unwrap_or_default()
            .iter()
            .filter(|member| member.backup_of.is_none())
            .map(|member| member.role)
            .collect();
        held.sort_by_key(|role| role.word());
        held.dedup();
        held
    }

    /// Deterministic FNV-1a fingerprint of a project's active team roster (names, roles, tiers,
    /// backups, harnesses, and configured models/efforts), so coalesced notifications skip no-op
    /// round-trips (e.g. hiring and immediately firing the same member before closing settings).
    fn roster_revision_of(&self, members: &[Member]) -> u64 {
        let mut buf = String::new();
        for member in members {
            let runs = self.runs_on(member);
            let model = runs.model_name.as_deref().or(runs.model.as_deref()).unwrap_or("");
            let effort = runs.effort.as_deref().unwrap_or("");
            let tier = member.tier.map_or("", cf_proto::Tier::word);
            let backup = member.backup_of.unwrap_or(0);
            use std::fmt::Write as _;
            let _ = writeln!(
                buf,
                "{}|{}|{}|{}|{}|{}|{}",
                member.name,
                member.role.word(),
                tier,
                backup,
                member.harness,
                model,
                effort
            );
        }
        fnv1a_64(buf.as_bytes())
    }

    pub(super) fn roster_revision(&self, project_id: i64) -> u64 {
        let members = self.board.ledger().members(project_id).unwrap_or_default();
        self.roster_revision_of(&members)
    }

    /// Schedules (or extends) a single debounced team-change notification for `project_id` so a
    /// burst of edits notifies the Chief and running leads only once after the changes finish.
    pub(super) fn schedule_team_notice(&self, project_id: i64) {
        let due = self.uptime_ms().saturating_add_ms(TEAM_CHANGE_DEBOUNCE_MS);
        self.pending_team_notice.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(project_id, due);
        self.wake.notify_one();
    }

    /// Drops any pending debounced team-change notification for `project_id` (e.g. project removed).
    pub(super) fn clear_team_notice(&self, project_id: i64) {
        self.pending_team_notice.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&project_id);
    }

    /// Earliest pending debounced team-change notification timestamp across all projects.
    pub(super) fn earliest_team_notice_ms(&self) -> Option<UptimeMs> {
        self.pending_team_notice.lock().unwrap_or_else(std::sync::PoisonError::into_inner).values().copied().min()
    }

    /// Flushes every project whose debounced team-change quiet window has elapsed.
    pub(super) fn flush_due_team_notices(&self) {
        self.flush_due_team_notices_at(self.uptime_ms());
    }

    pub(super) fn flush_due_team_notices_at(&self, now: UptimeMs) {
        let due: Vec<i64> = {
            let pending = self.pending_team_notice.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            pending.iter().filter_map(|(&pid, &at)| (at <= now).then_some(pid)).collect()
        };
        for project_id in due {
            if let Ok(Some(project)) = self.board.ledger().project(project_id) {
                self.flush_team_notice(&project);
            } else {
                self.clear_team_notice(project_id);
            }
        }
    }

    /// Notifies every running, unstopped coordinator (the Chief and every active lead) at most
    /// once for all team changes since its last synced brief/roster revision. Coordinators that
    /// have not read or begun conversing yet simply have `briefed` cleared so their first inbox
    /// read picks up the updated brief inline without an extra turn. Unread team-change notes are
    /// deduplicated so a coordinator never accumulates stacked reminders.
    pub(super) fn flush_team_notice(&self, project: &Project) -> Vec<String> {
        self.clear_team_notice(project.id);
        let Ok(members) = self.board.ledger().members(project.id) else {
            return Vec::new();
        };
        let held = self.roles_held(project.id);
        let roster_rev = self.roster_revision_of(&members);
        let mut to_notify: Vec<(i64, String, bool)> = Vec::new();
        {
            let mut slots = self.slots();
            for coord in members.iter().filter(|m| m.standing() && !m.stopped) {
                let Some(live) = slots.get_mut(&PaneKey::own(coord.id)).and_then(|s| s.live.as_mut()) else {
                    continue;
                };
                let channel = channel_of(live.supports_mcp);
                let (brief, _) = self.role_brief_for(project, coord, coord.role, &held, channel, false);
                let brief_rev = fnv1a_64(brief.as_bytes());
                let brief_changed = live.brief_revision != brief_rev;
                let roster_changed = live.roster_revision != roster_rev;
                if !brief_changed && !roster_changed {
                    continue;
                }
                live.brief_revision = brief_rev;
                live.roster_revision = roster_rev;
                if live.has_read || live.had_person_input {
                    to_notify.push((coord.id, coord.name.clone(), brief_changed));
                } else {
                    live.briefed = false;
                }
            }
        }
        if to_notify.is_empty() {
            return Vec::new();
        }
        let now = self.board.now();
        let mut notified = Vec::new();
        for (coord_id, coord_name, brief_changed) in to_notify {
            let body = if brief_changed { TEAM_CHANGED_ROLES_NOTE } else { TEAM_CHANGED_ROSTER_NOTE };
            // Deduplicate against any unread team-change note already waiting in this coordinator's inbox.
            let already_waiting = self.board.ledger().unread_for_member(coord_id).unwrap_or_default().iter().any(|m| {
                m.from == Party::Board
                    && m.kind == cf_proto::MessageKind::Note
                    && (m.body == body || m.body == TEAM_CHANGED_ROLES_NOTE)
            });
            if already_waiting {
                continue;
            }
            let note = cf_ledger::NewMessage {
                project_id: project.id,
                to: Party::Member(coord_id),
                from: Party::Board,
                task_id: None,
                kind: cf_proto::MessageKind::Note,
                body,
                reply_to: None,
            };
            if self.board.ledger().message_add(&note, now).is_ok() {
                notified.push(coord_name);
            }
        }
        if !notified.is_empty() {
            self.wake.notify_one();
            self.touched(project);
        }
        notified
    }

    /// Root folder under which ConsensFlow writes shared `integrations/specmint/<harness>/...`
    /// copies: the parent of `launches_root` (which is `<cf_home>` in production and the test's
    /// temp dir in unit tests, never touching `~/.consensflow4` during tests).
    fn specmint_home(&self) -> PathBuf {
        self.cfg.launches_root.parent().map_or_else(|| self.cfg.launches_root.clone(), Path::to_path_buf)
    }

    pub(super) fn specs_settings_view(&self, app: cf_proto::AppSpecs) -> cf_proto::SpecsSettingsView {
        let applied = app.effective();
        cf_proto::SpecsSettingsView { app, applied, specmint: cf_harness::specmint::bundled_specmint() }
    }

    /// Resolves (and when `place` is true, atomically materializes) the Specmint skill for one
    /// member if the project has specs enabled and `role` is a coordinator receiving specs.
    pub(super) fn resolve_member_specs(
        &self,
        project: &Project,
        member: &Member,
        role: MemberRole,
        place: bool,
    ) -> Option<cf_harness::specmint::PlacedSpecmint> {
        if !member.standing() || !text::receives_project_specs(role) {
            return None;
        }
        let app = self.board.ledger().app_specs().ok()?;
        let effective = project.effective_specs(&app);
        if !effective.on {
            return None;
        }
        let home = self.specmint_home();
        let folders = crate::history::Folders::of(&self.cfg.env);
        let host_env = folders.as_ref().map(crate::history::Folders::host_env);
        let result = if place {
            cf_harness::specmint::resolve_and_place(
                &home,
                host_env.as_ref(),
                &member.harness,
                effective.variant,
                &effective.folder,
            )
        } else {
            cf_harness::specmint::resolve(
                &home,
                host_env.as_ref(),
                &member.harness,
                effective.variant,
                &effective.folder,
            )
        };
        match result {
            Ok(placed) => Some(placed),
            Err(why) => {
                warn_err("specmint", Err::<(), _>(why));
                None
            }
        }
    }

    /// Whether `harness` hands its agent `cf-board` over MCP.
    pub(super) fn harness_supports_mcp(&self, harness: &str) -> bool {
        self.harnesses.get(harness).is_some_and(|h| h.meta().capabilities.supports_mcp)
    }

    /// Builds a member's full standing role brief for its terminal's `channel`, appending
    /// `## This project's specs` when Specmint is enabled for this coordinator.
    ///
    /// The caller says the channel (from the running terminal's `supports_mcp`, or the launch's):
    /// this never locks `self.slots()`, which several callers hold already. With `place`, the
    /// Specmint files are written: call it so outside `self.slots()`.
    pub(super) fn role_brief_for(
        &self,
        project: &Project,
        member: &Member,
        role: MemberRole,
        held: &[MemberRole],
        channel: text::Channel,
        place: bool,
    ) -> (String, Option<cf_harness::specmint::PlacedSpecmint>) {
        let base = text::role_brief(&member.name, role, member.own_hands, held, channel);
        let placed = self.resolve_member_specs(project, member, role, place);
        let brief = match &placed {
            Some(specs) => {
                let skill_path = specs.skill_file.to_string_lossy();
                text::with_project_specs(base, specs.variant, &specs.folder, &skill_path)
            }
            None => base,
        };
        (brief, placed)
    }

    /// Materializes any newly enabled Specmint skill files and tells running coordinators whose
    /// effective specs setting changed (deduplicating unread specs notes).
    pub(super) fn notify_specs_changed(&self, project: &Project, effective: &cf_proto::EffectiveSpecs) -> Vec<String> {
        let Ok(members) = self.board.ledger().members(project.id) else {
            return Vec::new();
        };
        let held = self.roles_held(project.id);
        let mut to_notify: Vec<(i64, String, String)> = Vec::new();
        for coord in members.iter().filter(|m| m.standing() && !m.stopped && text::receives_project_specs(m.role)) {
            // Its running terminal's channel, read and let go before the files are placed.
            let Some(supports_mcp) =
                self.slots().get(&PaneKey::own(coord.id)).and_then(|s| s.live.as_ref()).map(|live| live.supports_mcp)
            else {
                continue;
            };
            let (brief, placed) =
                self.role_brief_for(project, coord, coord.role, &held, channel_of(supports_mcp), true);
            let brief_rev = fnv1a_64(brief.as_bytes());
            let should_send = {
                let mut slots = self.slots();
                let Some(live) = slots.get_mut(&PaneKey::own(coord.id)).and_then(|s| s.live.as_mut()) else {
                    continue;
                };
                if live.brief_revision == brief_rev {
                    continue;
                }
                live.brief_revision = brief_rev;
                if live.has_read || live.had_person_input {
                    true
                } else {
                    live.briefed = false;
                    false
                }
            };
            if should_send {
                let skill_file = placed.as_ref().map(|p| p.skill_file.display().to_string());
                let body = text::specs_changed_body(effective, skill_file.as_deref());
                to_notify.push((coord.id, coord.name.clone(), body));
            }
        }
        if to_notify.is_empty() {
            return Vec::new();
        }
        let now = self.board.now();
        let mut notified = Vec::new();
        for (coord_id, coord_name, body) in to_notify {
            let already_waiting = self
                .board
                .ledger()
                .unread_for_member(coord_id)
                .unwrap_or_default()
                .iter()
                .any(|m| m.from == Party::Board && m.kind == cf_proto::MessageKind::Note && m.body == body);
            if already_waiting {
                continue;
            }
            let note = cf_ledger::NewMessage {
                project_id: project.id,
                to: Party::Member(coord_id),
                from: Party::Board,
                task_id: None,
                kind: cf_proto::MessageKind::Note,
                body: &body,
                reply_to: None,
            };
            if self.board.ledger().message_add(&note, now).is_ok() {
                notified.push(coord_name);
            }
        }
        if !notified.is_empty() {
            self.wake.notify_one();
            self.touched(project);
        }
        notified
    }

    /// The role a terminal of `member`'s works in: a task's terminal uses the role the task was
    /// given by when it matches `member.role` or when `member` is a backup; else `member.role`.
    fn role_in(&self, member: &Member, key: Option<PaneKey>) -> MemberRole {
        key.and_then(|key| key.task)
            .and_then(|task| self.board.ledger().task(task).ok().flatten())
            .and_then(|task| task.route.map(|route| route.role))
            .filter(|role| *role == member.role || member.backup_of.is_some())
            .unwrap_or(member.role)
    }

    /// What `member`'s harness runs on ([`RunsOn`]). A harness this host does not know is
    /// taken as the member has it.
    fn runs_on(&self, member: &Member) -> RunsOn {
        let own = self
            .harnesses
            .get(member.harness.as_str())
            .map(|harness| harness.own_pick(&member.args))
            .unwrap_or_else(|| cf_harness::pick::OwnPick { rest: member.args.clone(), ..Default::default() });
        RunsOn {
            model_name: if own.model.is_some() { own.model.clone() } else { member.model_name.clone() },
            model: own.model.or_else(|| member.model.clone()),
            effort: own.effort.or_else(|| member.effort.clone()),
            args: own.rest,
        }
    }

    /// What `harness` lists now, and the read's name; read anew on a Refresh.
    fn models_of(&self, harness: &str, refresh: bool) -> (cf_proto::ModelListing, Option<String>) {
        let Some(adapter) = self.harnesses.get(harness) else {
            return (cf_proto::ModelListing::failed(format!("no harness is named {harness}")), None);
        };
        let env = &self.cfg.env;
        let home = self.cfg.ledger_path.parent().unwrap_or(Path::new("."));
        let folders = crate::history::Folders::of(env);
        let place = cf_harness::models::ReadPlace {
            home,
            env: folders.as_ref().map(crate::history::Folders::host_env),
            refresh,
        };
        let Some(read) = adapter.model_read(&place) else {
            return (cf_proto::ModelListing::failed(format!("ConsensFlow 4 reads no model list of {harness}")), None);
        };
        self.models.read(harness, refresh, || {
            let wall = i64::try_from(self.board.now()).unwrap_or(i64::MAX);
            crate::models::run(env, read, wall)
        })
    }

    /// Refuses a `Designer` given a model/effort or an unsupported harness, before any
    /// model-list validation: a Designer draws with its harness's own image generation.
    fn validate_member_runs(
        role: MemberRole,
        harness: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<(), BoardError> {
        if role == MemberRole::Designer {
            cf_engine::board::image_designer_runs(harness, model, effort)?;
        }
        Ok(())
    }

    /// A member's model and effort, checked as its harness lists them: against the read the
    /// pick was made from while it is kept, else against a new read; what its launch passes,
    /// its effort, and the model's listed name. None of them is the harness's own. A harness
    /// this host reads no list of keeps what it is given, as it is. `was`: the member's own,
    /// kept as it is when it is picked again unchanged (its list may not be readable now).
    fn checked(
        &self,
        harness: &str,
        model: Option<&str>,
        effort: Option<&str>,
        read: Option<&str>,
        was: Option<&Member>,
        prefetched: Option<&cf_proto::ModelListing>,
    ) -> Result<CheckedRuns, BoardError> {
        let Some(model) = model else {
            if let Some(effort) = effort {
                return Err(refused(format!("an effort ({effort}) is a model's: name the model too")));
            }
            return Ok((None, None, None));
        };
        if let Some(was) = was.filter(|was| was.harness == harness) {
            // As it runs: a model or an effort its own arguments name is its own too.
            let was = self.runs_on(was);
            let named = was.model_name.as_deref().or(was.model.as_deref());
            if named == Some(model) && was.effort.as_deref() == effort {
                return Ok((was.model, was.effort, was.model_name));
            }
        }
        let place_home = self.cfg.ledger_path.parent().unwrap_or(Path::new("."));
        let reads_none = self.harnesses.get(harness).is_none_or(|adapter| {
            adapter.model_read(&cf_harness::models::ReadPlace { home: place_home, env: None, refresh: false }).is_none()
        });
        if reads_none {
            return Ok((Some(model.to_owned()), effort.map(str::to_owned), None));
        }
        let listing = match read.and_then(|read| self.models.kept(harness, read)) {
            Some(listing) => listing,
            None => match prefetched {
                Some(listing) => listing.clone(),
                None => self.models_of(harness, false).0,
            },
        };
        let checked = crate::models::check(harness, &listing, model, effort).map_err(refused)?;
        Ok((Some(checked.launch), checked.effort, Some(checked.name)))
    }

    /// Runs any required `models_of` subprocess reads BEFORE `self.turn` is acquired (`ARCH-09`)
    /// so slow model-list probes never stall concurrent board operations.
    fn prefetch_models(
        &self,
        caller: &Caller,
        project: Option<&str>,
        call: &BoardCall,
    ) -> HashMap<String, cf_proto::ModelListing> {
        let mut needed: Vec<String> = Vec::new();
        let place_home = self.cfg.ledger_path.parent().unwrap_or(Path::new("."));
        let needs_read = |harness: &str, model: Option<&str>, read: Option<&str>| -> bool {
            let Some(_) = model else { return false };
            if read.and_then(|r| self.models.kept(harness, r)).is_some() {
                return false;
            }
            self.harnesses.get(harness).is_some_and(|adapter| {
                adapter
                    .model_read(&cf_harness::models::ReadPlace { home: place_home, env: None, refresh: false })
                    .is_some()
            })
        };
        match call {
            BoardCall::ProjectStart { members, .. } => {
                for m in members {
                    if m.role == MemberRole::Designer {
                        continue;
                    }
                    if needs_read(&m.harness, m.model.as_deref(), m.read.as_deref()) {
                        needed.push(m.harness.clone());
                    }
                }
            }
            BoardCall::MemberAdd { role, harness, model, read, .. }
                if *role != MemberRole::Designer && needs_read(harness, model.as_deref(), read.as_deref()) =>
            {
                needed.push(harness.clone());
            }
            BoardCall::MemberBackup { harness, model, read, .. }
            | BoardCall::MemberSwitch { harness, model, read, .. }
                if needs_read(harness, model.as_deref(), read.as_deref()) =>
            {
                needed.push(harness.clone());
            }
            BoardCall::MemberChange { name, harness, model, effort, read, .. }
                if needs_read(harness, model.as_deref(), read.as_deref()) =>
            {
                // A Designer is refused before any model-list validation, so it is never probed.
                let was = self
                    .project_for(caller, project)
                    .ok()
                    .and_then(|p| self.board.ledger().member_by_name(p.id, name).ok().flatten());
                if was.as_ref().is_some_and(|was| was.role == MemberRole::Designer) {
                    // Skip probing for a Designer.
                } else {
                    // Skip probing if the member already runs on this exact model & effort.
                    let unchanged = was.filter(|was| was.harness == *harness).is_some_and(|was| {
                        let runs = self.runs_on(&was);
                        let named = runs.model_name.as_deref().or(runs.model.as_deref());
                        named == model.as_deref() && runs.effort.as_deref() == effort.as_deref()
                    });
                    if !unchanged {
                        needed.push(harness.clone());
                    }
                }
            }
            _ => {}
        }
        needed.sort();
        needed.dedup();
        let mut out = HashMap::new();
        for harness in needed {
            let (listing, _) = self.models_of(&harness, false);
            out.insert(harness, listing);
        }
        out
    }

    /// Refuses a harness this host does not know, naming the ones it does.
    fn known_harness(&self, harness: &str) -> Result<(), BoardError> {
        if self.harnesses.contains_key(harness) {
            return Ok(());
        }
        let mut known: Vec<&str> = self.harnesses.keys().copied().collect();
        known.sort_unstable();
        Err(refused(format!("no harness is named {harness:?}; this host knows: {}", known.join(", "))))
    }

    /// Resolves a project by caller, slug, or canonicalized directory path (keeping filesystem
    /// access in `cf-host` rather than `cf-engine`, `ARCH-24`).
    fn project_for(&self, caller: &Caller, named: Option<&str>) -> Result<Project, BoardError> {
        let resolved_dir = named
            .filter(|n| Path::new(n).is_absolute())
            .and_then(|n| cf_base::paths::canonical(n).ok())
            .filter(|p| p.is_dir());
        self.board.project_for(caller, named, resolved_dir.as_deref())
    }

    /// The host's environment snapshot passed down to spawned terminals (`ARCH-26`).
    pub(crate) fn env(&self) -> &Env {
        &self.cfg.env
    }

    /// A folder that can be a project: any folder there is. It is written from the top, or
    /// from the person's home (`~`): a folder named any other way would be looked for in the
    /// place this host happens to run in.
    fn project_folder(&self, dir: &str) -> Result<String, BoardError> {
        let home = self.cfg.env.user_home();
        let dir = cf_base::paths::from_home(dir, home.as_deref())
            .map_or_else(|| dir.to_owned(), |path| path.to_string_lossy().into_owned());
        if !Path::new(&dir).is_absolute() {
            return Err(refused(format!(
                "{dir} is not written from the top: name the project's folder by its whole \
                 path, like /Users/you/work/project or ~/work/project"
            )));
        }
        let dir = resolved(&dir);
        if !Path::new(&dir).is_dir() {
            return Err(refused(format!("{dir} is not a folder")));
        }
        Ok(dir)
    }

    fn programs(&self) -> std::sync::MutexGuard<'_, MemberPrograms> {
        self.programs.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The program of every member's terminal that may still have something running under it,
    /// and whether there is a member's terminal whose program is not known: with one of those
    /// running, a caller that is under none of the known programs may still be an agent's.
    /// A terminal that is not a member's is not among them.
    pub fn member_programs(&self) -> (Vec<cf_process::tree::Root>, bool) {
        let mut programs = self.programs();
        programs.unknown.retain(|(_, pane_id)| self.panes.get(pane_id).is_some_and(|pane| pane.snapshot().alive));
        (programs.known.iter().map(|known| known.program.clone()).collect(), !programs.unknown.is_empty())
    }

    /// Everything a member's terminal started is seen to be gone: its program holds nobody.
    fn forget_program(&self, pane_id: &str) {
        let mut programs = self.programs();
        programs.known.retain(|known| known.pane_id != pane_id);
        programs.unknown.retain(|(_, id)| id != pane_id);
    }

    /// Milliseconds since this host began (monotonic): what the telling of panes counts its time
    /// by. Never a time of day: that is the board clock's ([`Board::now`]).
    fn uptime_ms(&self) -> UptimeMs {
        UptimeMs::from_raw(u64::try_from(self.began.elapsed().as_millis()).unwrap_or(u64::MAX))
    }

    /// The time of day by the board's clock ([`Board::now`]). Never the host's uptime: that is
    /// [`Self::uptime_ms`].
    fn wall_now(&self) -> EpochMs {
        EpochMs::from_raw(self.board.now())
    }

    /// Deletes the expired operation receipts ([`Self::prune_expired_receipts`]) on this host's
    /// first call, then at most once every [`RECEIPT_PRUNE_EVERY_MS`] of its uptime. Run by each
    /// delivery pass, never with `slots()` held.
    fn prune_receipts_when_due(&self) {
        use std::sync::atomic::Ordering;
        let now = self.uptime_ms();
        let last = self.receipts_pruned_at.load(Ordering::Acquire);
        if last != NEVER_PRUNED && now.saturating_sub(UptimeMs::from_raw(last)) < RECEIPT_PRUNE_EVERY_MS {
            return;
        }
        // One of two passes that looked at once prunes.
        if self.receipts_pruned_at.compare_exchange(last, now.as_u64(), Ordering::AcqRel, Ordering::Acquire).is_ok() {
            self.prune_expired_receipts();
        }
    }

    /// Deletes every operation receipt written more than [`RECEIPT_TTL_MS`] before now, by the
    /// board clock: one written exactly that long ago is kept. Says how many were deleted.
    fn prune_expired_receipts(&self) -> usize {
        let cutoff = self.board.now().saturating_sub(RECEIPT_TTL_MS);
        match self.board.ledger().operation_receipts_prune(cutoff) {
            Ok(deleted) => {
                if deleted > 0 {
                    tracing::debug!(deleted, cutoff, "expired operation receipts pruned");
                }
                deleted
            }
            Err(err) => {
                warn_err("operation_receipts_prune", Err::<(), _>(err));
                0
            }
        }
    }

    /// The launch folder the pane that runs in `key`'s terminal was started in, if one runs.
    fn live_launch_dir(&self, key: PaneKey) -> Option<PathBuf> {
        self.slots().get(&key).and_then(|slot| slot.live.as_ref()).map(|live| live.launch_dir.clone())
    }

    /// Deletes a finished terminal's launch folder, unless a terminal uses it now: one that runs
    /// in it ([`LivePane::launch_dir`]), or one whose start is making it
    /// ([`TerminalSlot::launching_dir`]). A task that takes up an agy conversation is started in
    /// the launch folder of the task that began it ([`Self::launch_dir_for_start`]), which the
    /// earlier task's cleanup would otherwise delete under it. The folder is deleted with
    /// `slots()` let go. Starts run with the board's turn held: a caller that does not hold it
    /// (a cleanup off the board's own work) takes it around this call, so that no start makes the
    /// folder between the look and the delete. Says whether it was deleted.
    fn remove_launch_dir_if_unused(&self, dir: &Path) -> bool {
        let used = self.slots().values().any(|slot| {
            slot.launching_dir.as_deref() == Some(dir) || slot.live.as_ref().is_some_and(|live| live.launch_dir == dir)
        });
        if used {
            tracing::debug!(dir = %dir.display(), "launch folder kept: a terminal uses it");
            return false;
        }
        match std::fs::remove_dir_all(dir) {
            Ok(()) => true,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
            Err(err) => {
                tracing::warn!(op = "remove_launch_dir", error = %err, "board side-effect failed");
                false
            }
        }
    }

    fn slots(&self) -> std::sync::MutexGuard<'_, HashMap<PaneKey, TerminalSlot>> {
        // A panic while the map was held leaves the map as it was; it is still the truth.
        self.terminals.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn is_working(&self, key: PaneKey) -> bool {
        self.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some_and(|live| live.telling.is_working())
    }

    /// The terminal a member's call comes from: the Chief's or a lead's own; for a member that
    /// takes tasks, the task's it names ([`cf_ledger::Member::scope`]), or with none its oldest
    /// task's.
    fn key_of_caller(&self, member: &Member) -> PaneKey {
        if member.standing() {
            return PaneKey::own(member.id);
        }
        let task =
            member.scope.or_else(|| self.board.ledger().open_task_of(member.id).ok().flatten().map(|task| task.id));
        PaneKey { member: member.id, task }
    }

    /// The terminal a task is worked on in: its member's, that task's for a member that takes
    /// tasks. None for a task nobody holds.
    fn key_of_task(&self, task: &cf_ledger::Task) -> Option<PaneKey> {
        let member = self.board.ledger().member(task.assignee?).ok().flatten()?;
        Some(if member.standing() {
            PaneKey::own(member.id)
        } else {
            PaneKey { member: member.id, task: Some(task.id) }
        })
    }

    /// A member's terminals as the board has them now, oldest task first: the Chief's, a lead's,
    /// or Counsel's own; one for each open task of a member that takes tasks. A member that takes
    /// tasks and holds none has one with no task, which is never started: what waits for it is
    /// read with its next task.
    fn keys_of(&self, member: &Member) -> Vec<PaneKey> {
        if member.standing() {
            return vec![PaneKey::own(member.id)];
        }
        if member.role.outlives_tasks() {
            return Vec::new();
        }
        let open = self.board.ledger().open_tasks_of(member.id).unwrap_or_default();
        if open.is_empty() {
            return vec![PaneKey::own(member.id)];
        }
        open.iter().map(|task| PaneKey { member: member.id, task: Some(task.id) }).collect()
    }

    fn announce(&self, member_id: i64) {
        if let Ok(Some(member)) = self.board.ledger().member(member_id) {
            if let Ok(Some(project)) = self.board.ledger().project(member.project_id) {
                self.touched(&project);
            }
        }
    }
}
