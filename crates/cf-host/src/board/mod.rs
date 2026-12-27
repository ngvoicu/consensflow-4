//! The board as the host runs it: the rules (`cf-engine`) joined to real panes and each
//! harness's adapter.
//!
//! A terminal is started when there is something to read in it and no pane is running there, in
//! the project's own folder: the Chief's and a Counsel's own one always; for a member that takes
//! tasks, one for each task it holds, on that task's own conversation, started when the task is
//! given and ended when it is accepted. A pane is told it has something to read only when
//! `cf_engine::may_point` allows it; the receipt is the agent's own `cf4 inbox` call.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_base::time::SystemClock;
use cf_engine::{
    text, Attention, Board, BoardError, Caller, Cause, GaveUp, Hold, RefusalCause, Runs, RunsAs, Step, Telling,
    Trouble, Way,
};
use cf_harness::{Conversation, DeliveryDoor, Harness, McpServer, MemberLaunch, Named, QuotaScope};
use cf_ledger::{Ledger, Member, Party, Project};
use cf_panes::{PaneConfig, PaneHandle, PaneLifecycleEvent};
use cf_proto::board::{parse_label, HarnessView};
use cf_proto::{BoardCall, BoardReply, BoardView, MemberRole, MemberView, ProgramState, TerminalView};
use tokio::sync::{broadcast, Notify};
use uuid::Uuid;

use crate::registry::PaneRegistry;
use crate::said;

mod auto_answer;
mod blocks;
mod conversations;
mod delivery_loop;
mod dispatch;
mod error_streak;
mod exhausted_assignment;
pub(crate) mod external_sessions;
mod first_report;
mod held_assignment;
mod held_recovery;
mod input_owner;
mod lifecycle;
mod member_link;
mod mid_turn;
#[path = "../quota.rs"]
pub mod quota;
mod recovery;
mod routines;
mod shared_folder;
mod specs;
mod team;
mod verify_access;
mod views;
use views::{hidden_from, Viewer};
mod watchers;

#[cfg(test)]
mod tests;

use error_streak::{ErrorStreaks, CONSECUTIVE_ERROR_COOLDOWN_AFTER, REPEATED_ERRORS};
use input_owner::PaneInputOwner;
#[cfg(all(test, unix))]
pub(crate) use member_link::fixture;
pub(crate) use member_link::{BoundMember, LinkConn};
use member_link::{FirstAttempt, MemberLink};
pub(crate) use mid_turn::agent_reads_reply;
use recovery::{said_line, Identities, LeftAlone, SeenTo};
use routines::Paused;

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

            #[allow(dead_code, reason = "beside `saturating_add_ms`: no uptime is moved back yet")]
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
    /// The messages, in the order brought: one, or the team's notes about one task with that
    /// task's result after them (`T-415`); none when there was none.
    messages: Vec<i64>,
    /// The member's place on the board and the task it holds as it stands, when that read
    /// carried them: each is said once for a terminal, and that once was this read.
    brief: Option<String>,
    standing: Option<String>,
}

impl Brought {
    /// The one message of the read the ledger keeps for the turn (`turn_read`, `turn_cut`):
    /// the last brought. The notes brought before it are found by it
    /// ([`cf_engine::Board::read_together`]), so that a turn cut short brings them all again.
    fn kept(&self) -> Option<i64> {
        self.messages.last().copied()
    }
}

/// What a change of role briefs (the specs, the global rules) does to the running standing seats
/// it reached, planned as the change is made and done only once it is committed
/// ([`BoardRuntime::briefs_changed`]): a change rolled back leaves their terminals as they were.
#[derive(Default)]
pub(super) struct BriefChanges {
    panes: Vec<BriefChange>,
    /// The projects a note was written in.
    noted: Vec<Project>,
}

/// A standing seat's terminal whose role brief changed.
struct BriefChange {
    key: PaneKey,
    /// The brief's revision now.
    revision: u64,
    /// Whether it is given the brief with its next read: it has neither read nor been typed to.
    with_next_read: bool,
    /// The file its launch wrote its role in, with the brief as it is now.
    role_file: Option<cf_harness::LaunchFile>,
}

/// A receipt that outran Working. Only the board time goes into the ledger.
/// The monotonic deadline releases delivery, never the receipt itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EarlyRead {
    message_id: i64,
    began: EpochMs,
    deliver_at: UptimeMs,
    /// An unsent line for a later message. An Enter already owed at read
    /// time is not for a later message and must not retire this receipt.
    next_line: bool,
}

/// What a standing seat has not been told of its team, as it would be told it now
/// ([`BoardRuntime::team_news`], `BCC-05`).
struct TeamNews {
    /// What it is told.
    text: String,
    /// The team it has seen once told it.
    roster: BTreeMap<String, String>,
    /// The revision of its role brief as it stands, of which the news says it changed where it did.
    brief_revision: u64,
}

/// Team news given to a pane's hook ([`BoardCall::TeamNews`]), told once said to be handed on.
struct TeamOffer {
    /// What the hook says back once it handed the news on.
    revision: String,
    roster: BTreeMap<String, String>,
    brief_revision: u64,
}

/// One in-flight command-door invocation owned by a live pane (`CID-07`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Dispatch {
    pub(super) token: u64,
    pub(super) pane_id: String,
    pub(super) run_gen: Option<i64>,
    pub(super) selection: u64,
}

struct LivePane {
    pane_id: String,
    /// Opaque revocable per-run grant passed to this terminal as `CF4_MEMBER` (`ARCH-02`).
    grant: String,
    door: DeliveryDoor,
    /// Everything that decides when and how this pane is told: `cf_engine::telling`.
    telling: Telling,
    /// The one harness command currently running for this pane (`CID-07`); nothing else is done
    /// meanwhile, and a late or foreign callback whose `(pane_id, run_gen, token)` differs is ignored.
    dispatch: Option<Dispatch>,
    /// Link connection id that proved this pane's live root conversation via `Proof::Call` (`CID-06`).
    /// `None` when unproven or proven via `Proof::TurnEnd`; cleared when a new link connection
    /// becomes ready or the proof is no longer fresh.
    proof_conn: Option<u64>,
    /// Its turn just ended with its task under way, and its harness's record is being read for
    /// a provider's refusal: nothing is typed to it until that is known, so that a message
    /// is not typed again into turns its provider refuses.
    refusal_check: bool,
    /// Counts each refusal check / turn start on this pane so a stale check cannot overwrite a
    /// newer turn's `refusal_check` flag (`ARCH-09`).
    refusal_seq: u64,
    /// Its harness just reported an error, and the host is waiting to see whether it stands
    /// (`ERROR_STANDS`) and checking for a refusal: nothing is typed meanwhile.
    error_check: bool,
    /// Counts each error spell on this pane so a standing-error check that wakes after the
    /// pane moved on (or after a newer error spell began) does nothing.
    error_seq: u64,
    /// Whether the session it is in has been given the member's role text.
    briefed: bool,
    /// Ask for one inbox read if this new or imported session starts without a role or mail.
    needs_role_boot: bool,
    /// Whether its harness carries the role text itself, from its launch, into every session it
    /// begins in this terminal (`LaunchSpec::briefed`): set as it starts, and kept while it runs.
    /// A terminal whose harness does not is briefed again with its first read after a session
    /// begun anew in it ([`BoardRuntime::on_session_switched`]).
    role_in_harness: bool,
    /// FNV-1a revision of the last role brief delivered or synced for this pane (`A2-03`).
    brief_revision: u64,
    /// FNV-1a revision of the role brief it was launched with: the one a harness that carries
    /// its role (`role_in_harness`) brings into each session it begins here, current only while
    /// it is `brief_revision` still ([`BoardRuntime::on_session_switched`]).
    launch_revision: u64,
    /// Its brief was built while the person's global rules could not be read, and so without
    /// them: looked at again with each read until they can be, and given anew then where they
    /// change it.
    rules_owed: bool,
    /// The session it is in was begun before this terminal was: taken up as it started, or by a
    /// command of its harness's own in it (Codex's `/resume`). It may hold a role brief from
    /// before, until it is given this one.
    began_elsewhere: bool,
    /// The team as the conversation this pane is in was last told it, by name: what each member
    /// is, compactly ([`BoardRuntime::roster_of`]). None where it has not been told it yet: a
    /// launch on a new conversation, a host started anew, a session begun anew in it. What it was
    /// not told is given before its next turn or with its next read
    /// ([`BoardRuntime::team_news`], `BFR-08`, `BCC-05`).
    team_told: Option<BTreeMap<String, String>>,
    /// What its harness's hook was given to hand to a turn as it starts, not yet said to have been
    /// handed on (`BCC-05`): told once it is, by this pane's grant. Old once a read tells the team,
    /// or the next turn's hook or a read finds nothing to tell (the team back to what it was told).
    team_offered: Option<TeamOffer>,
    /// Whether its harness's hook has asked, between tool calls, how many messages wait: until it
    /// does, the board's replies say so.
    mid_turn_hook_seen: bool,
    /// The newest message its agent was told waits, in the middle of its work
    /// ([`BoardRuntime::newly_waiting`]): none since it last read its inbox.
    announced: Option<i64>,
    /// Whether the agent has read its inbox in this pane. With its first read it is told
    /// the task its member holds, as it stands; and a pane that ends with nothing read did not
    /// do what it was started for.
    has_read: bool,
    /// Turns that ended well (idle or done) once it had read: a fresh conversation of a
    /// Chief's or a Counsel's that has had two is well, and its note says so no more.
    healthy_turns: u32,
    /// Whether the person has typed real input into this pane (distinguishing active user
    /// conversation from harness startup blips when deciding whether to send a brief-change notice).
    had_person_input: bool,
    /// Whether any call has come with this terminal's pass but those of a session's start
    /// ([`BoardRuntime::note_call_from`]).
    called_board: bool,
    /// What it was started on: the member's harness, and what that runs on, at that moment.
    /// A member changed since runs this until its next start.
    started_on: (String, RunsOn),
    /// Whose tools and role it was started with: a Counsel's place in the Consensus Group decides them.
    seat: text::BriefRole,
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
    /// brought one message a turn (or the team's notes about one task with its result,
    /// together: `T-415`), and another read in the same turn brings that again and nothing
    /// else, with whatever came beside it. Retired at turn end or on a fresh
    /// turn or delivery. A delayed Working belongs to an early read below.
    read_this_turn: Option<Brought>,
    /// Adopted once by Working unless another delivery is submitted first.
    early_read: Option<EarlyRead>,
    /// A later line was submitted. Stop replaying the old read but keep
    /// track of its durable marker until a real start, read or completion.
    submitted_after: Option<i64>,
    /// The conversation this terminal was started to take up in its pane's slot.
    took_up: Option<TakeUp>,
    /// The new conversation this terminal was started on, to be written down once its
    /// harness has reported idle: whose it is, the harness, and its name.
    to_keep: Option<(Option<i64>, String, String)>,
    /// Whether its conversation was already seen to once because its first report was overdue
    /// ([`BoardRuntime::judge_first_reports`]).
    overdue_kept: bool,
    /// Its harness names its own session, and the board hears the name with the agent's
    /// calls: whose conversation it is, and the harness, for writing the name down then.
    named_by_the_agent: Option<(Option<i64>, String)>,
    /// Whose conversation, and the harness, where the session a call or a hook names is written
    /// down: a session its harness names itself ([`Named::FromTheAgent`]), and one it was
    /// started on by name ([`Named::AsAsked`]), which a `/clear` or `/new` in its terminal
    /// leaves for another (heard from its SessionStart hook or its door) (`ARCH-13`).
    session_slot: Option<(Option<i64>, String)>,
    /// Whether the session it is in has been used in this terminal: taken up, read in, or had a
    /// turn. One it leaves unused, gone on disk and with nothing of it copied, is not kept for
    /// its history ([`left_unused`]). Not the person's typing: a `/clear` typed is that.
    session_used: bool,
    /// Its harness names its own session in the record its launch tells it to keep (Devin's
    /// export), and the board reads the name there as each turn ends: whose conversation it
    /// is, and the harness, for writing the name down then.
    named_by_its_record: Option<(Option<i64>, String)>,
    /// The session its hooks name, where its record names its conversation.
    hook_session: HookSession,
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
    /// What this terminal's line said first of what is left alone: not said again while it
    /// runs ([`BoardRuntime::left_alone_said`]), unless this terminal ends before it got as far
    /// as idle.
    left_alone_newly: Vec<LeftAlone>,
    /// Whether the person has already been notified once about a Claude Code folder-trust
    /// permission prompt on this terminal (`TEAM-35`).
    told_trust: bool,
    /// Counts each block of this terminal's that the person may be told of, and each end of one:
    /// a wait timed for one block tells of no other ([`BoardRuntime::blocked_notice_after`]).
    blocked_seq: u64,
    /// The block that stands now, as its harness reports it (its kind, what it said with it, the
    /// pane's monotonic `blocked_seq` wait id, and whether the person was told of it): told once
    /// while it stands, with one wait timed for it. Forgotten once it is over or superseded.
    blocked_state: Option<RootBlocked>,
    /// Whether a root turn is active for child-block retirement, matching `cf_engine::Telling`
    /// (`Working` sets true, `Blocked`/`Error` preserve, `Idle`/`Done`/`None` clear).
    child_turn_active: bool,
    /// Monotonic sequence across child/sub-agent blocks tracked for this terminal
    /// ([`BoardRuntime::child_blocked_notices_after`]).
    child_blocked_seq: u64,
    /// Active child/sub-agent blocks keyed by OSC 7501 child `id`, bounded to
    /// [`watchers::MAX_TRACKED_CHILD_BLOCKS`].
    child_blocked: std::collections::BTreeMap<String, ChildBlocked>,
    /// The words of a permission block its launch says waits on nobody
    /// ([`cf_harness::StatusSource::passive_permission_block`]): taken for what it is
    /// ([`LivePane::taken`]) wherever its harness's report is heard or shown.
    passive_permission_block: Option<&'static str>,
    /// How its watcher took the passive block it heard last ([`LivePane::hear`]): the wait it is
    /// (`blocked_seq`) and the state it was taken for. The same wait reported again (a change of
    /// a sub-status, a lagged read) is taken alike, so that no state it was not in is made up for
    /// it: a turn's end taken again as an idle prompt would close the screen the person opened
    /// there (`/artifact`). Forgotten with any other report.
    passive_taken: Option<(Option<u64>, ProgramState)>,
    /// Where this terminal's harness's adapter answers prompts it reads in a log of its own
    /// ([`Harness::supports_auto_answer`]): that log, and its size as the pane was started. What
    /// was there before is not read.
    auto_answer_log: Option<(PathBuf, u64)>,
    /// Set while the auto-answer watcher ([`BoardRuntime::watch_auto_answer`]) has a prompt of
    /// its harness's in hand: it answers it, or tells the person of it itself, and the board's
    /// note of a member that waits is held back meanwhile.
    auto_answer_suppress: Arc<std::sync::atomic::AtomicBool>,
    /// The person's Try again (`MemberStart`) for this terminal left in its error: the next pass
    /// takes it once ([`BoardRuntime::quota_recoveries_due`]), whatever comes of it. A one-shot
    /// flag, never a deadline: no timer starts a terminal again (`QM-11`). Forgotten when its
    /// harness reports anything but an error, and when an error stands anew.
    quota_recover_now: bool,
    /// Try again found nothing for it to read and no task under way (a Chief's or a Counsel's own
    /// terminal, most of all): it is started again on its conversation by the first pass that
    /// finds something unread there, from whoever it comes, once. Not looked at for a deadline:
    /// what arrives wakes the pass itself. Forgotten as `quota_recover_now` is.
    quota_recover_on_unread: bool,
    /// Whether its board MCP server reaches the board, for a run whose harness opts in
    /// ([`Harness::board_link`]): none for every other run.
    link: Option<MemberLink>,
    /// The one first delivery this run may be given before its link is proven.
    first: FirstAttempt,
}

/// One tracked root block on a terminal (`Osc7501Record` with `id: None`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RootBlocked {
    pub(super) kind: Option<cf_proto::BlockedKind>,
    pub(super) msg: Option<String>,
    pub(super) wait_seq: Option<u64>,
    pub(super) notified: bool,
}

/// Lifecycle phase of one tracked child/sub-agent block on a terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChildBlockPhase {
    /// Armed timer waiting for `stands`; carries its unique generation `seq`.
    Pending(u64),
    /// Delivery suppressed only while root reports the exact same `(kind, msg)` block.
    Mirrored,
    /// Already told to the person while this `(kind, msg)` stands.
    Notified,
    /// Invalidated by a genuine root turn end without a child clear; kept until the child clears
    /// or changes `(kind, msg)` so next-turn snapshots do not replay it.
    Retired,
}

/// One tracked child/sub-agent block on a terminal (`Osc7501Record` with `id: Some(_)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ChildBlocked {
    pub(super) kind: Option<cf_proto::BlockedKind>,
    pub(super) msg: Option<String>,
    pub(super) phase: ChildBlockPhase,
}

/// What a harness reports, as the board takes it: the permission block its launch says waits on
/// nobody (`passive`: agy's "Approve plan" under `always-proceed`, at its open prompt) is the end
/// of the turn it ended (`in_turn`), or out of a turn an idle prompt, such as a conversation taken
/// up in it starts at; the same wait taken before (`before`: its `blocked_seq`, and the state it
/// was taken for) is taken alike. Any other report, and any other block (a tool's, a question, a
/// sign-in, the folder's trust), as reported.
fn passive_block_taken(
    root: cf_proto::Osc7501Record,
    passive: Option<&str>,
    before: Option<(Option<u64>, ProgramState)>,
    in_turn: bool,
) -> cf_proto::Osc7501Record {
    if !is_passive_block(&root, passive) {
        return root;
    }
    let state = before
        .filter(|(wait, _)| *wait == root.blocked_seq)
        .map_or(if in_turn { ProgramState::Done } else { ProgramState::Idle }, |(_, state)| state);
    cf_proto::Osc7501Record { state, kind: None, msg: None, blocked_seq: None, ..root }
}

/// Whether `root` is the permission block a launch says waits on nobody, in its words exactly.
fn is_passive_block(root: &cf_proto::Osc7501Record, passive: Option<&str>) -> bool {
    passive.is_some_and(|words| {
        root.state == ProgramState::Blocked
            && root.kind == Some(cf_proto::BlockedKind::Permission)
            && root.msg.as_deref() == Some(words)
    })
}

impl LivePane {
    /// What its harness reports, as the board takes it ([`passive_block_taken`]).
    fn taken(&self, root: cf_proto::Osc7501Record) -> cf_proto::Osc7501Record {
        passive_block_taken(root, self.passive_permission_block, self.passive_taken, self.telling.in_turn())
    }

    /// What its harness reports, as its watcher hears it: as the board takes it ([`Self::taken`]),
    /// how a passive block was taken remembered for the same wait reported again.
    fn hear(&mut self, root: Option<cf_proto::Osc7501Record>) -> Option<cf_proto::Osc7501Record> {
        let wait = root
            .as_ref()
            .filter(|root| is_passive_block(root, self.passive_permission_block))
            .map(|root| root.blocked_seq);
        let taken = root.map(|root| self.taken(root));
        self.passive_taken = wait.zip(taken.as_ref().map(|taken| taken.state));
        taken
    }

    /// Whether its session may hold an older role brief than the one of `revision`: the launch's,
    /// which its harness brings into each session it begins here, or, in a conversation taken up
    /// and not given the brief since, one from before this launch.
    fn may_hold_an_older_brief(&self, revision: u64) -> bool {
        let from_launch = self.role_in_harness && self.launch_revision != revision;
        let from_before = self.began_elsewhere && (!self.briefed || self.rules_owed);
        from_launch || from_before
    }

    /// Whether this pane has an in-flight command-door invocation (`CID-07`).
    pub(super) fn command_running(&self) -> bool {
        self.dispatch.is_some()
    }

    #[cfg(test)]
    pub(super) fn set_command_running(&mut self, running: bool) {
        self.dispatch = running.then(|| Dispatch {
            token: 0,
            pane_id: self.pane_id.clone(),
            run_gen: self.run_gen(),
            selection: self.telling.selection(),
        });
    }

    /// Only release the receipt present at the start of this write. A report
    /// during I/O can adopt or complete it, and an Inbox may have replaced it.
    fn submitted_after_read(&mut self, prior: EarlyRead) {
        if self.early_read == Some(prior) {
            self.submitted_after = Some(prior.message_id);
            self.early_read = None;
            self.read_this_turn = None;
        }
    }

    /// Why this live pane is not yet at rest, or `None` when [`Self::is_at_rest`] is `true`.
    pub(super) fn rest_blocker(&self, uptime: UptimeMs, for_the_person: bool) -> Option<&'static str> {
        if self.command_running() {
            return Some("a harness delivery command is running");
        }
        if self.early_read.is_some_and(|early| uptime < early.deliver_at) {
            return Some("waiting for a read message's turn to start");
        }
        self.telling.rest_blocker(uptime.as_u64()).map(|blocker| {
            if for_the_person {
                blocker.reason()
            } else {
                blocker.reason_for_a_member()
            }
        })
    }

    /// At rest, as a change that waits for rest takes it: no command of its harness's running,
    /// no early read waiting to deliver, and its telling at rest ([`Telling::at_rest`]): between
    /// turns, nothing being told to it, the person away from it.
    pub(super) fn is_at_rest(&self, uptime: UptimeMs) -> bool {
        self.rest_blocker(uptime, true).is_none()
    }

    /// Records a root conversation proven by this run itself (`CID-06`): updates `proof_conn`
    /// only when `Telling::thread_proved` accepts the proof, and clears `proof_conn` whenever
    /// the proof is no longer fresh.
    fn thread_proved(
        &mut self,
        session: &str,
        how: cf_engine::Proof,
        conn: Option<u64>,
    ) -> (bool, Option<SessionToKeep>) {
        let proved = self.telling.thread_proved(session, how);
        if proved {
            self.proof_conn = conn;
        } else if !self.telling.thread_fresh() {
            self.proof_conn = None;
        }
        let proved_at = proved.then(|| self.telling.selection());
        let to_keep = self.finish_session_heard(session, proved_at);
        if !self.telling.thread_fresh() {
            self.proof_conn = None;
        }
        (proved && self.telling.thread_fresh(), to_keep)
    }

    /// Its harness named the session it is in (an agent's call, a hook): told to its telling.
    /// What is to be written down of it, where anything is ([`SessionToKeep`]). Nothing where
    /// it names no session the board keeps, or where it is the new one it was started on, still
    /// to be written down once its harness has got as far as idle (a start that ends before
    /// that began no conversation). Another before that (a `/clear` typed before its first
    /// idle): the one it was started on is not written down, this one is, now, and the pane is
    /// told afresh in it ([`Telling::session_switched`]). Nothing where its harness names the
    /// session in its own record (Devin's export): that name alone is told, so that a hook which
    /// called the same session otherwise is not taken for a switch to another. A hook says only that
    /// another session began, before the record does ([`HookSession`]).
    fn session_heard(&mut self, session: &str) -> Option<SessionToKeep> {
        if self.named_by_its_record.is_some() {
            if self.hook_session.moved_to(session) {
                self.begin_untold();
            }
            return None;
        }
        self.telling.session(session);
        let to_keep = self.finish_session_heard(session, None);
        if !self.telling.thread_fresh() {
            self.proof_conn = None;
        }
        to_keep
    }

    /// The session it is in from now, or just compacted, holds nothing it was told. It is told the
    /// team as it stands before its next turn, or with its next read (`BCC-05`). The role its harness
    /// brings into it is the one this terminal was launched with: where that is not the brief as it is
    /// now (the global rules changed since), it is given the brief with its first read.
    fn begin_untold(&mut self) {
        self.team_told = None;
        self.team_offered = None;
        if self.began_elsewhere || !self.role_in_harness || self.launch_revision != self.brief_revision {
            self.briefed = false;
        }
    }

    /// The new conversation it was started on, where it is still to be written down: once, and
    /// with what this terminal runs on.
    fn take_to_keep(&mut self) -> Option<NewConversation> {
        let (of_task, harness, name) = self.to_keep.take()?;
        let RunsOn { model, effort, .. } = self.started_on.1.clone();
        Some(NewConversation { of_task, harness, name, model, effort })
    }

    fn finish_session_heard(&mut self, session: &str, proved_at: Option<u64>) -> Option<SessionToKeep> {
        if matches!(self.first, FirstAttempt::LineAwaitingEnter { line } if !self.owns_first_line(line)) {
            self.cancel_first_line();
        }
        let named = self.session_slot.clone()?;
        let mut replaced_new = false;
        if let Some((_, _, pending)) = &self.to_keep {
            if pending == session {
                return None;
            }
            self.to_keep = None;
            self.cancel_first_line();
            match proved_at {
                Some(at) => self.telling.session_switched_keeping_proof(session, at),
                None => self.telling.session_switched(session),
            }
            replaced_new = true;
        }
        Some(SessionToKeep { named, runs: self.started_on.1.clone(), used: self.session_used, replaced_new })
    }
}

/// A new conversation a terminal was started on, to be written down as the one to come back to
/// ([`BoardRuntime::write_down_conversation`]).
struct NewConversation {
    /// Whose it is, its harness, and its name.
    of_task: Option<i64>,
    harness: String,
    name: String,
    /// What the terminal was started on.
    model: Option<String>,
    effort: Option<String>,
}

/// The session a terminal's hooks name, where its harness's record names its conversation
/// ([`LivePane::named_by_its_record`]). A `/new` in it is heard from a hook before its first turn,
/// and is in the record only once that turn is under way: what the new session was told meanwhile
/// is not told again when the record names it.
#[derive(Default)]
struct HookSession {
    name: Option<String>,
    /// It took the place of another in this terminal, and the record has not named it yet.
    not_in_record: bool,
}

impl HookSession {
    /// Whether `session` takes the place of another. The first one named is the terminal's own.
    fn moved_to(&mut self, session: &str) -> bool {
        let moved = self.name.as_deref().is_some_and(|name| name != session);
        if moved || self.name.is_none() {
            self.name = Some(session.to_owned());
        }
        self.not_in_record |= moved;
        moved
    }
}

/// What a session a live terminal's harness named asks of the store ([`LivePane::session_heard`]).
struct SessionToKeep {
    /// Whose conversation it is, and the harness.
    named: (Option<i64>, String),
    /// What the terminal was started on.
    runs: RunsOn,
    /// Whether the session it was in was used ([`LivePane::session_used`]).
    used: bool,
    /// It took the place of the new session the terminal was started on, before its first idle:
    /// what waits for the pane may be told to it now.
    replaced_new: bool,
}

/// Single brief retry window when a harness flushes its transcript record slightly after
/// reporting OSC 7501 turn-end (`ARCH-14`), replacing the old 15×100ms polling loop.
const RECORD_FLUSH_WAIT: Duration = Duration::from_millis(300);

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

/// A Chief's or a Counsel's conversation that its terminal left for another of the same harness
/// (one begun anew in it, `/clear` or `/new`: heard from the agent or its hook, or read in the
/// harness's record), kept for its history, as one a Switch ends is: by its name, on what the
/// terminal was started on, from when it was written down to `now`. Nothing for a task's
/// terminal, for the first name of a conversation, for the same name again, for one of another
/// harness, or where `skip_archive` (it held nothing: [`left_unused`]). Says the conversation
/// kept, `(harness, name)`, when one was: what was said in it is copied after.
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
    skip_archive: bool,
) -> Result<Option<(String, String)>, cf_ledger::LedgerError> {
    let Some((on, left)) =
        written.filter(|(on, left)| !skip_archive && key.task.is_none() && on == harness && left != name)
    else {
        return Ok(None);
    };
    ledger.earlier_conversation_add(
        member.id,
        &cf_ledger::EarlierConversation {
            harness: on.clone(),
            name: Some(left.clone()),
            model: member.model_name.clone().or_else(|| model.map(str::to_owned)),
            effort: effort.map(str::to_owned),
            began_at_ms,
            ended_at_ms: now,
            cut: false,
            task_id: None,
        },
    )?;
    Ok(Some((on, left)))
}

/// The conversation `written` down that a terminal leaves for `name`, another of the same
/// harness: its harness and name. None for the first name, the same again, or another harness.
fn conversation_left(written: Option<&(String, String)>, (harness, name): (&str, &str)) -> Option<(String, String)> {
    written.filter(|(on, left)| on == harness && left != name).cloned()
}

/// Whether the conversation `(on, left)` a terminal leaves for another of the same harness held
/// nothing, so that its leaving is not kept for its history: its session was not used in that
/// terminal (`session_used`), its record was found not to be on disk, looked at before the
/// board's turn (`checked`), and nothing of it was copied. Fail-closed: whatever was not looked
/// at, or looked at under another name, keeps it.
fn left_unused(
    ledger: &Ledger,
    member_id: i64,
    (on, left): (&str, &str),
    session_used: bool,
    checked: &lifecycle::ConvCheck,
) -> Result<bool, cf_ledger::LedgerError> {
    if session_used || !matches!(checked, lifecycle::ConvCheck::Checked(name, false) if name == left) {
        return Ok(false);
    }
    Ok(!ledger.has_said(member_id, on, left)?)
}

/// The conversation a start tries to resume, with its runs before the attempt writes its own.
#[derive(Debug, PartialEq, Eq)]
struct TakeUp {
    name: String,
    began_at_ms: Option<u64>,
    model: Option<String>,
    effort: Option<String>,
}

impl TakeUp {
    /// A missing record or an exit before idle ends only the conversation this start tried.
    /// Keep a standing seat's copied lines reachable from History. An unused name holds nothing,
    /// and a task's history (including any `--after` source) stays with the task.
    fn retire(
        &self,
        runtime: &BoardRuntime,
        key: PaneKey,
        harness: &str,
        grant: Option<&str>,
    ) -> Result<bool, cf_ledger::LedgerError> {
        let ledger = runtime.board.ledger();
        ledger.atomic(|| {
            if key.task.is_none() && ledger.external_session_get(key.member)?.is_some(){return Ok(false);}
            // A newer launch revokes the old pane's grant even if it resumes the same name.
            if let Some(token) = grant {
                if ledger.run_grant_lookup(token)?.is_none_or(|run|
                    run.member_id != key.member || run.task_id != key.task || run.revoked_at_ms.is_some()) {
                    return Ok(false);
                }
            }
            if !matches!(ledger.conversation_of(key.member, key.task)?, Some((on, name)) if on == harness && name == self.name)
                || ledger.conversation_began(key.member, key.task)? != self.began_at_ms
            {
                return Ok(false);
            }
            ledger.conversation_forget(key.member, key.task)?;
            if key.task.is_none() {
                let earlier = cf_ledger::EarlierConversation {
                    harness: harness.to_owned(),
                    name: Some(self.name.clone()),
                    model: self.model.clone(),
                    effort: self.effort.clone(),
                    began_at_ms: self.began_at_ms,
                    ended_at_ms: runtime.board.now(),
                    cut: false,
                    task_id: None,
                };
                if ledger.has_said(key.member, harness, &self.name)? {
                    ledger.earlier_conversation_add(key.member, &earlier)?;
                } else {
                    if let Some(member) = ledger.member(key.member)?.filter(|m| !m.left) {
                        runtime.pending_copies.retire(&member, earlier);
                    }
                }
            }
            Ok(true)
        })
    }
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
    /// The copy of the person's settings each terminal runs on, by its pane, where its harness runs
    /// on one. A launch folder's copy is the last launch's alone, as each start writes it anew.
    settings_copies: HashMap<String, crate::launch_files::SettingsCopy>,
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
/// How many turns a fresh conversation of a Chief's or a Counsel's ends well, once it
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
/// The rest after repeated errors and the window of a coordinator attention note.
const DEFAULT_QUOTA_COOLDOWN_MS: u64 = 15 * 60 * 1000;
/// The hold for a moved or unavailable model, until the person acts (Try again, or changing
/// the member's model) (`TEAM-34`). The model's only: no other refusal or move holds a member.
const MODEL_UNAVAILABLE_HOLD_MS: u64 = 24 * 60 * 60 * 1000;

/// Why a member cannot go on, from its provider's refusal, in the board's words (when a limit
/// resets, where its record says), and what its harness wrote of it.
struct Refused {
    kind: cf_harness::record::Refused,
    reason: String,
    said: String,
    /// Raw provider text preserved even for standing seats so the single `Party::Person`
    /// diagnostic note keeps full provider detail (`m-4431`).
    raw_said: String,
    until_ms: Option<EpochMs>,
    scope: QuotaScope,
}

impl BoardRuntime {
    /// Why `key`'s terminal is not at rest right now, or `None` when it is at rest (including
    /// when no terminal is running and no stop guard holds it). Single source of
    /// truth shared by `MemberView.at_rest`, `PendingSwitchView.waiting_on`, `MemberSwitch`,
    /// and `switch_when_at_rest`. Never holds `self.slots()` across a ledger read.
    fn slot_rest_blocker_for(&self, key: PaneKey, uptime: UptimeMs, for_the_person: bool) -> Option<String> {
        if let Some(why) = self.start_blocked(key) {
            return Some(why.to_owned());
        }
        let slots = self.slots();
        let slot = slots.get(&key)?;
        if let Some(why) = slot.start_blocked() {
            return Some(why.to_owned());
        }
        if slot.ends_unconfirmed {
            return Some(lifecycle::STOP_NOT_CONFIRMED.to_owned());
        }
        if slot.person_switch.as_ref().is_some_and(|ps| ps.waiting) {
            return Some("waiting for previous terminal to finish stopping".to_owned());
        }
        slot.live.as_ref().and_then(|live| live.rest_blocker(uptime, for_the_person)).map(str::to_owned)
    }

    fn slot_rest_blocker(&self, key: PaneKey, uptime: UptimeMs) -> Option<String> {
        self.slot_rest_blocker_for(key, uptime, true)
    }

    fn refused(&self, key: PaneKey, refusal: &cf_harness::record::Refusal, now: EpochMs) -> Refused {
        let member = self.member_running(key);
        let scope = member
            .as_ref()
            .and_then(|member| {
                let harness = self.harnesses.get(member.harness.as_str())?;
                Some(harness.quota_scope(self.runs_on(member).model.as_deref(), refusal))
            })
            .unwrap_or(QuotaScope::Member);
        use cf_harness::record::Refused as Kind;
        if member.is_some_and(|m| m.standing()) && matches!(refusal.refused, Kind::Usage | Kind::Credits) {
            let reason = Refused::heading(refusal.refused, scope);
            let with_reset = match refusal.resets_at_ms.map(EpochMs::from_raw).filter(|at| *at > now) {
                Some(at) if refusal.refused == Kind::Usage => {
                    let minutes = at.saturating_sub(now).div_ceil(60_000);
                    format!("{reason}; resets in about {} h {} min", minutes / 60, minutes % 60)
                }
                _ => reason.clone(),
            };
            return Refused {
                kind: refusal.refused,
                said: reason,
                reason: with_reset,
                raw_said: refusal.said.clone(),
                scope,
                until_ms: None,
            };
        }
        Refused::of(refusal, now, scope)
    }
}

impl Refused {
    fn heading(kind: cf_harness::record::Refused, scope: QuotaScope) -> String {
        match (kind, scope) {
            (cf_harness::record::Refused::Credits, _) => "account out of credit".to_owned(),
            (_, QuotaScope::Account) => "account quota reached".to_owned(),
            (_, QuotaScope::Model(name)) => format!("{name} limit reached"),
            _ => "quota reached".to_owned(),
        }
    }

    fn of(refusal: &cf_harness::record::Refusal, now: EpochMs, scope: QuotaScope) -> Self {
        use cf_harness::record::Refused as R;
        let until_ms = Self::cooldown_until(refusal, now);
        let scope = if refusal.refused == R::ModelUnavailable { QuotaScope::Member } else { scope };
        let reason = match refusal.refused {
            cf_harness::record::Refused::Usage => {
                match refusal.resets_at_ms.map(EpochMs::from_raw).filter(|at| *at > now) {
                    Some(at) => {
                        let minutes = at.saturating_sub(now).div_ceil(60_000);
                        format!("quota reached; resets in about {} h {} min", minutes / 60, minutes % 60)
                    }
                    None => "quota reached".to_owned(),
                }
            }
            cf_harness::record::Refused::Rate => "temporary rate limit".to_owned(),
            cf_harness::record::Refused::Credits => "account out of credit".to_owned(),
            cf_harness::record::Refused::ModelUnavailable => "model unavailable or moved".to_owned(),
        };
        let said = if refusal.refused == R::Rate { "Too many requests".to_owned() } else { refusal.said.clone() };
        Self { kind: refusal.refused, reason, said, raw_said: refusal.said.clone(), until_ms, scope }
    }

    /// Only model availability creates a rest here.
    fn cooldown_until(refusal: &cf_harness::record::Refusal, now: EpochMs) -> Option<EpochMs> {
        use cf_harness::record::Refused as R;
        (refusal.refused == R::ModelUnavailable).then(|| now.saturating_add_ms(MODEL_UNAVAILABLE_HOLD_MS))
    }

    fn cooldown(&self) -> Option<Cooldown<'_>> {
        Some(Cooldown { until_ms: self.until_ms?, reason: &self.reason })
    }

    fn refusal_cause(&self) -> RefusalCause {
        match self.kind {
            cf_harness::record::Refused::Usage => RefusalCause::Usage,
            cf_harness::record::Refused::Credits => RefusalCause::Credit,
            cf_harness::record::Refused::Rate => RefusalCause::Rate,
            cf_harness::record::Refused::ModelUnavailable => RefusalCause::ModelUnavailable,
        }
    }

    /// Diagnostic detail combining the board's `heading` with any reset timing from `self.reason`.
    fn diagnostic_detail(&self, heading: &str) -> String {
        if heading != "quota reached" {
            if let Some(rest) = self.reason.strip_prefix("quota reached") {
                return format!("{heading}{rest}");
            }
        }
        if self.reason == "quota reached" {
            heading.to_owned()
        } else {
            self.reason.clone()
        }
    }

    /// Typed [`Cause`] for diagnostic/non-diagnostic notice wording (`m-4431`).
    fn as_cause(&self) -> Cause<'_> {
        Cause::ProviderRefusal { kind: self.refusal_cause(), detail: &self.reason, said: Some(&self.said) }
    }
}

/// A hold recorded on one member alone (`TEAM-34`): until when (board clock, epoch ms) and why.
/// For an unavailable model or harness errors only, never shared with another member (`QM-11`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cooldown<'a> {
    until_ms: EpochMs,
    reason: &'a str,
}

/// How long a harness may wait to be signed in before its member is taken not to be able to
/// run its task: agy asks to sign in for a moment as it starts, and gets over it by itself.
const SIGN_IN_STANDS: Duration = Duration::from_secs(4);
/// How long a Claude Code permission block stands before notifying the person once that one-time
/// folder trust is needed (`TEAM-35`).
const TRUST_NOTICE_STANDS: Duration = Duration::from_secs(2);
/// How long any harness may wait on a permission, a question or other input in its own terminal
/// before the person is told once that it waits there.
const BLOCKED_NOTICE_STANDS: Duration = Duration::from_secs(15);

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

/// One terminal of the board's: the Chief's or a Counsel's own (`task: None`), or one task's of a
/// member that takes tasks, which holds as many as it is given, each in a terminal of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct PaneKey {
    member: i64,
    task: Option<i64>,
}

impl PaneKey {
    /// The Chief's or a Counsel's one terminal.
    fn own(member: i64) -> Self {
        Self { member, task: None }
    }
}

/// One incident can span several losses, reconnects and even a replacement run on this key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LinkIncident {
    /// When the incident opened. Each confirmed loss has its own monotonic settle time.
    since_ms: EpochMs,
    /// Ready hides this warning while live. Close still needs it until a fresh receipt.
    last_warning: (text::BoardLinkNotice, EpochMs),
    noticed: bool,
    relaunched: bool,
    restart_failed: Option<&'static str>,
}

impl LinkIncident {
    fn new(warning: text::BoardLinkNotice, since_ms: EpochMs) -> Self {
        Self { since_ms, last_warning: (warning, since_ms), noticed: false, relaunched: false, restart_failed: None }
    }
}

/// A detached pane may still be executing. Only its own confirmed end can release this key.
#[derive(Debug, PartialEq, Eq)]
struct StopGuard {
    pane_id: String,
    run_gen: i64,
    state: StopState,
}

#[derive(Debug, PartialEq, Eq)]
enum StopState {
    Ending,
    EndUnconfirmed,
}

/// Only this handle remembers the first tree wait, including descendants which a
/// later scan of the root cannot find. Retain it independently of the registry.
struct GuardedTree {
    pane: Arc<PaneHandle>,
    /// Held across the tree wait and its result. A concurrent Stop must neither
    /// wait for that work under the turn nor substitute a fresh process scan.
    result: Mutex<Option<bool>>,
    /// Published once the wait proves the whole tree is gone (`Some(true)`).
    /// Read lock-free under `self.turn` (`persist_proof`, `seen_ended`, under-turn
    /// `end_guarded_tree`) so a concurrent off-turn watcher (`end_leftovers`) joining
    /// `finish_tree` cannot make `try_lock` fail and demote a proven stop to `EndUnconfirmed`.
    proven: std::sync::atomic::AtomicBool,
}

impl GuardedTree {
    fn new(pane: Arc<PaneHandle>) -> Self {
        Self { pane, result: Mutex::new(None), proven: std::sync::atomic::AtomicBool::new(false) }
    }

    fn is_proven(&self) -> bool {
        self.proven.load(std::sync::atomic::Ordering::Acquire)
    }

    fn mark_proven(&self) {
        self.proven.store(true, std::sync::atomic::Ordering::Release);
    }
}

/// Authority captured while the reporting worker was still running. The
/// original handle caches its whole-tree result even after registry removal.
#[derive(Clone)]
struct ReportedRun {
    grant: cf_ledger::RunGrant,
    pane: Arc<PaneHandle>,
}

/// A decision applies to one observation. In particular a retry can leave
/// Error for Working without beginning a new turn.
struct Dismissed {
    pane_id: String,
    error_seq: u64,
    refusal_seq: u64,
}

impl Dismissed {
    fn of(live: &LivePane) -> Self {
        Self { pane_id: live.pane_id.clone(), error_seq: live.error_seq, refusal_seq: live.refusal_seq }
    }

    fn matches(&self, live: &LivePane) -> bool {
        self.pane_id == live.pane_id && self.error_seq == live.error_seq && self.refusal_seq == live.refusal_seq
    }
}

/// What the board knows of one terminal ([`PaneKey`]): the pane that runs in it, and what was
/// said of its starts and of what did not reach it.
#[derive(Default)]
struct TerminalSlot {
    live: Option<LivePane>,
    link_incident: Option<LinkIncident>,
    /// A Switch to an unchecked harness keeps the previous incident's accounting
    /// for a return to a checked harness. It has no effect on the plain run.
    parked_incident: Option<LinkIncident>,
    stop_guard: Option<StopGuard>,
    guarded_tree: Option<Arc<GuardedTree>>,
    /// The original execution, retained even if its task ends during teardown.
    protected_run: Option<cf_ledger::StopRun>,
    /// A pause, Stop, removal or Close invalidates an in-progress operation. Each
    /// starts nothing, even where Resume or Start comes before that end is looked at. Each
    /// protected stop begins unspent ([`BoardRuntime::detach_protected`]).
    op_spent: bool,
    /// The stage of a manual move whose operation took this terminal's run under the turn and
    /// finishes it with the turn again: no pass makes that stage meanwhile (`QM-05`). Its owner
    /// is that operation's stop while it lives, and no longer.
    manual_owner: Option<(i64, std::sync::Weak<()>)>,
    /// A rejected observation or a rate refusal cannot subsequently become
    /// an ordinary startup failure on this pane's exit.
    dismissed: Option<Dismissed>,
    /// The pane exited while its last Error or Done was being classified.
    /// Keep its slot occupied until that check disposes of the exit.
    pending_exit: Option<String>,
    reported_run: Option<ReportedRun>,
    rate_limited: bool,
    /// When the board began to end this terminal for its lost board link, by the board's clock:
    /// shown with `stop_guard`, and cleared with it. None for a guard of any other stop.
    link_stop_since: Option<EpochMs>,
    /// When the member's cooldown ends, by the board's clock, if it alone held up the first
    /// delivery (including its owed Enter), the recovery of a lost board link after its settle, or
    /// the start again of a terminal whose harness never reported.
    /// The board looks again then. Each pass finds this time anew.
    rest_until: Option<EpochMs>,
    /// That end is confirmed, and the one start it allows is still to be decided: by the next
    /// pass, under the turn, once, whatever it finds.
    link_start_owed: bool,
    /// What an automatic restart may resume, or a hold for the person.
    link_restart: Option<lifecycle::LinkRestart>,
    /// Log and export readers share this turn's name. Only an outstanding
    /// unnamed launch's first capture can pass to its next turn.
    naming_log: std::sync::Weak<conversations::LogName>,
    /// A Chief or a Counsel was changed within its harness while this terminal runs: it is
    /// started again on its own conversation, on what the member runs on now, as soon as it
    /// is at rest (`Telling::at_rest`): between turns, nothing being told to it, the person
    /// away from it. A start of any other kind takes the change with it.
    change_at_rest: bool,
    /// That change took its terminal: the run it ended, which alone, its end proven, lets it
    /// start again ([`BoardRuntime::change_at_rest`]).
    changing: Option<lifecycle::ChangeStop>,
    /// The board started this terminal again by itself because its harness reported nothing
    /// ([`BoardRuntime::judge_first_reports`]): once, until a harness here gets as far as its
    /// prompt. The person's Stop and Start leave it spent.
    unreported_restart_spent: bool,
    /// The member's last pane, kept so its last screen can still be read.
    ended_pane: Option<String>,
    /// The conversation a pane here was last in, by name, and the team as it was told it there
    /// (`BCC-05`): a pane started again by this host on the same conversation has seen that team,
    /// and is told only what changed since. Forgotten with a session begun anew in it.
    last_team_told: Option<(String, BTreeMap<String, String>)>,
    failed_starts: u32,
    start_error: Option<String>,
    /// `start_error` says its harness got as far as its prompt and ended, time after time,
    /// without reading its inbox: its last screen says why (`A11-07`).
    ended_unread: bool,
    /// No new launch until the prior terminal's end is confirmed.
    ends_unconfirmed: bool,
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
    /// The session its agent's call named while this terminal was being started (in
    /// `launching_dir`, before its pane is in `live`): told to that pane, and written down, as
    /// it is put in its slot ([`BoardRuntime::start_pane_with`]). Cleared where the start fails.
    session_before: Option<String>,
    /// An owner Switch awaiting proof of teardown.
    person_switch: Option<lifecycle::PersonSwitch>,
    /// Only the pane launched for this exact claim can settle the incident.
    retry_attempt: Option<cf_ledger::RetryAttempt>,
    /// Earliest wall-clock timestamp (ms) when another coordinator attention note may be sent
    /// for this slot (rule B3: at most once per rest window).
    attention_until_ms: Option<EpochMs>,
    /// The newest coordinator attention note about this standing seat that no completed turn has
    /// answered yet ([`BoardRuntime::standing_success`]).
    open_attention: Option<OpenAttention>,
    /// The launch folder a start of this terminal is making and writing, from just before it
    /// is made until the pane is in `live` (which then holds it), or the start failed: no cleanup
    /// deletes it meanwhile ([`BoardRuntime::remove_launch_dir_if_unused`]).
    launching_dir: Option<PathBuf>,
    /// Monotonic turn counter for this terminal slot, incremented on each newly begun turn so
    /// human Stop can block same-turn desktop reentry without blocking subsequent turns (`BCU-09`).
    desktop_turn_seq: u64,
}

/// A coordinator attention note, and the harness and model of the terminal it was about: a turn
/// completed on other ones says nothing of those.
struct OpenAttention {
    message_id: i64,
    runs: (String, Option<String>),
}

impl OpenAttention {
    /// The harness and model `live` was started on.
    fn runs_of(live: &LivePane) -> (String, Option<String>) {
        (live.started_on.0.clone(), live.started_on.1.model.clone())
    }
}

/// Per-run capability metadata recorded before pane spawn (`BCU-07`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LaunchedCapabilities {
    pub harness: String,
    pub revision: u64,
    pub run_gen: i64,
    pub effective_browser: cf_proto::HarnessEffectiveIntegration,
    pub effective_computer: cf_proto::HarnessEffectiveIntegration,
    /// True when this member fell back to `Native` specifically because its own custom launch
    /// arguments (`member.args`) introduced a competing browser/desktop integration (`T-1639` #4).
    pub custom_args_browser_fallback: bool,
    pub custom_args_computer_fallback: bool,
}

/// Options controlling how a member's standing role brief is built for a launch or live pane.
#[derive(Debug, Clone, Copy)]
pub(super) struct BriefOptions {
    pub(super) blind_task: bool,
    pub(super) role: MemberRole,
    pub(super) channel: text::Channel,
    pub(super) browser_enabled: bool,
    pub(super) computer_enabled: bool,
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

/// The host's cached verification ([`crate::capabilities::VerifiedCapabilitiesCache`]) and the
/// epoch of its last write. Every write bumps the epoch, so a verification begun before another
/// write can tell its result is older than what is cached now.
#[derive(Default)]
struct VerifiedCapabilities {
    epoch: u64,
    cache: Option<crate::capabilities::VerifiedCapabilitiesCache>,
}

/// Non-owning callback handle registered with [`crate::browser::BrowserService`] to deliver
/// `Party::Board` notes when pending login requests resolve, expire, or are dismissed/cleared
/// (`m-5611`). Holds `Weak<Board>` (never `Weak<BoardRuntime>`) so neither a reference cycle nor
/// a non-zero `Arc::weak_count` on `BoardRuntime` is created.
struct BoardLoginNotifier {
    board: std::sync::Weak<Board>,
    turn: Arc<Mutex<()>>,
    paused: Arc<Mutex<Paused>>,
    project_incarnations: Arc<Mutex<HashMap<i64, (u64, u64)>>>,
    closing: Arc<std::sync::atomic::AtomicBool>,
    wake: Arc<Notify>,
    changed: broadcast::Sender<(String, u64, bool)>,
    changes: Arc<std::sync::atomic::AtomicU64>,
}

impl BoardLoginNotifier {
    fn notify(
        &self,
        resolved: Vec<crate::browser::auth::PendingLoginRequest>,
        resolution: crate::browser::auth::LoginResolution,
    ) {
        use crate::browser::auth::LoginResolution;
        if resolved.is_empty() || self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let Some(board) = self.board.upgrade() else {
            return;
        };
        let mut touched_projects: HashMap<i64, Project> = HashMap::new();
        let mut delivered_any = false;
        {
            let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let now = board.now();
            let ledger = board.ledger();
            for req in &resolved {
                let body = match resolution {
                    LoginResolution::Completed => format!(
                        "Owner completed sign-in on the host CF4 browser for {}. Recheck access on {} using the authenticated browser target: verify the intended page is actually accessible via open and inspect before reporting sign-in success.",
                        req.origin, req.origin
                    ),
                    LoginResolution::Dismissed => format!(
                        "Sign-in request for {} was dismissed; do not assume access succeeded — report the blocker or continue unrelated work.",
                        req.origin
                    ),
                    LoginResolution::Expired => format!(
                        "Sign-in request for {} expired before sign-in completed; do not assume access succeeded — report the blocker or continue unrelated work.",
                        req.origin
                    ),
                    LoginResolution::Cleared => format!(
                        "Sign-in request for {} was cleared; do not assume access succeeded — report the blocker or continue unrelated work.",
                        req.origin
                    ),
                };
                for requester in &req.requesters {
                    let Some(member_id) = requester.member_id else {
                        continue;
                    };
                    let inc_live = self
                        .project_incarnations
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get(&requester.project_id)
                        .is_some_and(|(_, inc)| *inc == requester.project_incarnation);
                    if !inc_live {
                        continue;
                    }
                    let Ok(Some(project)) = ledger.project(requester.project_id) else {
                        continue;
                    };
                    if project.archived {
                        continue;
                    }
                    let Ok(Some(member)) = ledger.member(member_id) else {
                        continue;
                    };
                    if member.project_id != project.id
                        || member.left
                        || member.stopped
                        || self.paused.lock().unwrap_or_else(std::sync::PoisonError::into_inner).holds(&member)
                    {
                        continue;
                    }
                    if let Some(tid) = requester.task_id {
                        let Ok(Some(task)) = ledger.task(tid) else {
                            continue;
                        };
                        if task.project_id != project.id
                            || task.assignee != Some(member_id)
                            || matches!(task.state, cf_proto::TaskState::Cancelled | cf_proto::TaskState::Finished)
                        {
                            continue;
                        }
                    }
                    let note = cf_ledger::NewMessage {
                        project_id: project.id,
                        to: Party::Member(member_id),
                        from: Party::Board,
                        task_id: requester.task_id,
                        kind: cf_proto::MessageKind::Note,
                        body: &body,
                        reply_to: None,
                        subject_member_id: Some(member_id),
                    };
                    if let Err(err) = ledger.message_add(&note, now) {
                        tracing::warn!(
                            op = "browser_login_notify",
                            project_id = project.id,
                            member_id,
                            task_id = ?requester.task_id,
                            error = %err,
                            "failed to write browser login handover board note"
                        );
                        continue;
                    }
                    delivered_any = true;
                    touched_projects.entry(project.id).or_insert(project);
                }
            }
        }
        if delivered_any {
            for project in touched_projects.values() {
                let number = self.changes.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                let _ = self.changed.send((project.slug.clone(), number, false));
            }
            self.wake.notify_one();
        }
    }
}

pub struct BoardRuntime {
    quota: Arc<quota::QuotaService>,
    board: Arc<Board>,
    cfg: BoardConfig,
    socket_path: PathBuf,
    panes: Arc<PaneRegistry>,
    browser: Arc<crate::browser::BrowserService>,
    desktop: Arc<crate::desktop::DesktopService>,
    harnesses: HashMap<&'static str, Arc<dyn Harness>>,
    /// Only outstanding copies own the standing conversation's retirement details.
    pending_copies: said::Copies,
    /// Each terminal, by whose it is.
    terminals: Arc<Mutex<HashMap<PaneKey, TerminalSlot>>>,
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
    turn: Arc<Mutex<()>>,
    /// Each `op_id` a call is being carried out under now, by its caller's scope, with its
    /// request's digest: claimed under the turn when the call finds no receipt, and given up,
    /// under the turn again, once its receipt is saved or the call fails (`ARCH-08`, T-943). Only
    /// this host's calls, never saved: the ledger's receipts alone are replayed.
    op_claims: Mutex<HashMap<(String, String), String>>,
    /// Each held task's assignment that waits, off the turn, for its hold's own stop (`QM-05`):
    /// its current stage, and the word of that stop's owner it hears. Never saved.
    held_joins: Mutex<HashMap<i64, held_assignment::Joined>>,
    /// Whom the board does not start by itself. Taken last: no other lock is taken while it is held.
    paused: Arc<Mutex<Paused>>,
    wake: Arc<Notify>,
    /// Set whenever a delivery pass deferred a `try_lock()` on `self.turn` so `run()` schedules a
    /// short retry instead of sleeping indefinitely with pending starts/switches.
    turn_contended: std::sync::atomic::AtomicBool,
    /// When (board clock: wall-clock epoch ms, never `uptime_ms`) the earliest cooldown that holds
    /// work back in line ends: the pass after it gives that work (`A11-06`). `Some(0)` at open,
    /// so a rest that ended while no host ran lets its work go on the first pass.
    rest_ends_at: Mutex<Option<EpochMs>>,
    /// When the count of [`BoardRuntime::awake_ms`] began by the time of day, as it was when the routines
    /// were last looked at: later than it was before where the computer slept.
    seen_to_begin_ms: Mutex<EpochMs>,
    /// First future wall-clock deadline among resumed projects, rebuilt each pass.
    retry_at: Mutex<Option<u64>>,
    access_checks: Mutex<HashMap<i64, verify_access::ActiveCheck>>,
    /// What the telling of panes counts its time from.
    began: Instant,
    /// The host is ending, and its terminals with it: a terminal that ends now did not end
    /// by itself, and nobody is told of it.
    closing: Arc<std::sync::atomic::AtomicBool>,
    /// The ends the tests have reported as not confirmed, once each, after they were
    /// (`tests/teardown.rs`, Unix alone).
    #[cfg(all(test, unix))]
    unconfirmed_ends: Mutex<Vec<(String, i64)>>,
    /// Each change of a board: which, its number, and whether the list of projects changed
    /// with it.
    changed: broadcast::Sender<(String, u64, bool)>,
    /// How many changes of any board have been announced since the host began.
    changes: Arc<std::sync::atomic::AtomicU64>,
    rt: tokio::runtime::Handle,
    /// Each harness's model lists, as read when asked.
    models: crate::models::ModelReads,
    /// By member: what its earlier terminals left that is left alone (left by a terminal a host
    /// ended itself, or not seen while its terminal lived) and was said on its line, by unique
    /// id and version, while it runs. A build daemon that outlives its terminal by hours is
    /// said once, not at each start of the member's. Written down in the store too, for a host
    /// that comes after this one. Held alone: no other lock is taken while it is held.
    left_alone_said: Mutex<HashMap<i64, HashSet<(u64, u32)>>>,
    /// When (host uptime, [`BoardRuntime::uptime_ms`]) expired operation receipts were last
    /// deleted ([`BoardRuntime::prune_receipts_when_due`]); [`NEVER_PRUNED`] before the first.
    receipts_pruned_at: std::sync::atomic::AtomicU64,
    /// By member: its harness's errors in a row ([`ErrorStreaks`]). Held
    /// alone: no other lock is taken while it is held.
    error_streaks: ErrorStreaks,
    /// By project: what waits for the person there (unread messages and Counsel drafts to
    /// approve) as last announced, so that a change of it is announced as one the list of
    /// projects shows. Held alone: the ledger is read before it is taken, and nothing else is
    /// taken while it is held.
    last_inbox_for_you: Mutex<HashMap<i64, u32>>,
    /// Per-pane capability snapshot recorded BEFORE a terminal spawns so `caller_effective_browser`
    /// and the host capabilities status view (`needs_relaunch`) observe its exact launched state.
    launched_capabilities: Mutex<HashMap<PaneKey, LaunchedCapabilities>>,
    /// In-memory cache of the most recent local `HostCapabilitiesVerify` or provisioning run
    /// (cleared on settings change, config/binary fingerprint drift, engine readiness change, a
    /// failed provisioning, or host restart).
    verified_capabilities: Mutex<VerifiedCapabilities>,
    /// Monotonic in-memory incarnation token counter for live projects.
    /// SQLite `projects.id` and `projects.slug` can both be reused after deletion and recreation;
    /// this strictly monotonic token gives every project incarnation a unique runtime identity
    /// for browser session boundaries and revocation (`m-5229`).
    next_project_incarnation: std::sync::atomic::AtomicU64,
    /// Maps live SQLite `project.id -> (project.created_at_ms, project_incarnation_token)`.
    project_incarnations: Arc<Mutex<HashMap<i64, (u64, u64)>>>,
}

/// A member's model as its launch passes it, its effort, and the model as its harness's list
/// names it: none of them the harness's own.
type CheckedRuns = (Option<String>, Option<String>, Option<String>);

/// What a member's harness runs on: its model as the launch passes it, the model as its list
/// names it, its effort, and the rest of the member's own arguments. Where those arguments
/// name the model or the effort (given before models were picked from lists), theirs is what
/// the harness runs on, as they come last: they are read out ([`Harness::own_pick`]), shown
/// as the member's model and effort, and passed once. The rest are kept as they were given,
/// shown and saved so (`m-3434`): those that would make the harness ask before it acts, or undo
/// the folder's trust, are dropped from its launch only ([`Harness::drop_fixed`]), as every team
/// member acts without asking.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RunsOn {
    model: Option<String>,
    model_name: Option<String>,
    effort: Option<String>,
    args: Vec<String>,
}

impl RunsOn {
    /// What the harness of `given` runs on. One this host does not know is taken as it is given.
    fn of(harnesses: &HashMap<&'static str, Arc<dyn Harness>>, given: Runs<'_>) -> Self {
        let own = harnesses.get(given.harness).map_or_else(
            || cf_harness::pick::OwnPick { rest: given.args.to_vec(), ..Default::default() },
            |harness| harness.own_pick(given.args),
        );
        let given_or = |own: Option<String>, given: Option<&str>| own.or_else(|| given.map(str::to_owned));
        Self {
            model_name: given_or(own.model.clone(), given.model_name),
            model: given_or(own.model, given.model),
            effort: given_or(own.effort, given.effort),
            args: own.rest,
        }
    }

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

/// What changed of a team from `was` to `now`, a line each (`BFR-08`): `+` joined, `~` changed
/// (as it was, then as it is), `-` left; by name, those that left last.
fn roster_diff(was: &BTreeMap<String, String>, now: &BTreeMap<String, String>) -> Vec<String> {
    let mut lines: Vec<String> = now
        .iter()
        .filter_map(|(name, line)| match was.get(name) {
            None => Some(format!("+ @{name}: {line}")),
            Some(before) if before != line => Some(format!("~ @{name}: {before} → {line}")),
            Some(_) => None,
        })
        .collect();
    lines.extend(
        was.iter().filter(|(name, _)| !now.contains_key(*name)).map(|(name, line)| format!("- @{name}: {line}")),
    );
    lines
}

/// The roles that take tasks held in a team as `roster` tells it ([`BoardRuntime::roster_of`]).
fn staffed_in(roster: &BTreeMap<String, String>) -> Vec<MemberRole> {
    let held = |role: &MemberRole| roster.values().any(|line| line.split(' ').next() == Some(role.word()));
    let mut staffed: Vec<MemberRole> = MemberRole::TAKING.into_iter().filter(held).collect();
    staffed.sort_by_key(|role| role.word());
    staffed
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

    /// The session its pane is in was compacted: it is told anew as one begun anew is
    /// ([`LivePane::begin_untold`]), its role too where its harness `drops_role`, but where the hook
    /// that says so gives it the role brief itself (`role_given`). Kept, and not only answered with:
    /// what that hook does not hand on is told with the next turn, or the next read.
    fn compacted(&mut self, role_given: bool, drops_role: impl FnOnce(&str) -> bool) {
        self.last_team_told = None;
        let Some(live) = self.live.as_mut() else { return };
        live.begin_untold();
        if role_given {
            live.briefed = true;
        } else if drops_role(&live.started_on.0) {
            live.briefed = false;
        }
    }

    /// Its pane was told the team as `roster` (`BCC-05`): what it has seen from now, kept with the
    /// conversation it is in for a start on the same conversation. That is the new one it was
    /// started on, not written down yet, else `written`, the one written down for it (read before
    /// `slots()`), but where a hook said it has moved to another since. Team news its hook was given
    /// and has not handed on is now old.
    fn team_told(&mut self, roster: BTreeMap<String, String>, written: Option<String>) {
        let Some(live) = self.live.as_mut() else { return };
        let written = written.filter(|_| !live.hook_session.not_in_record);
        let conversation = live.to_keep.as_ref().map(|(_, _, name)| name.clone()).or(written);
        self.last_team_told = conversation.map(|name| (name, roster.clone()));
        live.team_told = Some(roster);
        live.team_offered = None;
    }
}

impl BoardRuntime {
    pub fn open(
        cfg: BoardConfig,
        socket_path: &Path,
        panes: Arc<PaneRegistry>,
        browser: Arc<crate::browser::BrowserService>,
        desktop: Arc<crate::desktop::DesktopService>,
        rt: tokio::runtime::Handle,
    ) -> Result<Arc<Self>, BoardError> {
        let ledger = Ledger::open(&cfg.ledger_path)?;
        Self::open_with_services(ledger, Arc::new(SystemClock), cfg, socket_path, panes, browser, desktop, rt)
    }

    /// Returns the shared host [`crate::browser::BrowserService`] held by this runtime.
    pub fn browser(&self) -> &Arc<crate::browser::BrowserService> {
        &self.browser
    }

    /// Returns the shared host [`crate::desktop::DesktopService`] held by this runtime.
    pub fn desktop(&self) -> &Arc<crate::desktop::DesktopService> {
        &self.desktop
    }

    /// Root folder where per-launch files are written on this host.
    pub(crate) fn launches_root(&self) -> &Path {
        &self.cfg.launches_root
    }

    /// Opens a `BoardRuntime` with an explicit `Ledger` and `Clock` (used by fast in-memory unit
    /// tests with `ManualClock`, `ARCH-23`).
    #[cfg(test)]
    pub(crate) fn open_with(
        ledger: Ledger,
        clock: Arc<dyn cf_base::time::Clock>,
        cfg: BoardConfig,
        socket_path: &Path,
        panes: Arc<PaneRegistry>,
        rt: tokio::runtime::Handle,
    ) -> Result<Arc<Self>, BoardError> {
        Self::open_with_services(
            ledger,
            clock,
            cfg,
            socket_path,
            panes,
            Arc::new(crate::browser::BrowserService::new()),
            Arc::new(crate::desktop::DesktopService::new()),
            rt,
        )
    }

    /// Opens a `BoardRuntime` with an explicit `Ledger`, `Clock`, and shared
    /// [`crate::browser::BrowserService`].
    #[cfg(all(test, unix))]
    pub(crate) fn open_with_browser(
        ledger: Ledger,
        clock: Arc<dyn cf_base::time::Clock>,
        cfg: BoardConfig,
        socket_path: &Path,
        panes: Arc<PaneRegistry>,
        browser: Arc<crate::browser::BrowserService>,
        rt: tokio::runtime::Handle,
    ) -> Result<Arc<Self>, BoardError> {
        Self::open_with_services(
            ledger,
            clock,
            cfg,
            socket_path,
            panes,
            browser,
            Arc::new(crate::desktop::DesktopService::new()),
            rt,
        )
    }

    /// Opens a `BoardRuntime` with an explicit `Ledger`, `Clock`, and shared host services
    /// ([`crate::browser::BrowserService`] and [`crate::desktop::DesktopService`]).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_with_services(
        ledger: Ledger,
        clock: Arc<dyn cf_base::time::Clock>,
        cfg: BoardConfig,
        socket_path: &Path,
        panes: Arc<PaneRegistry>,
        browser: Arc<crate::browser::BrowserService>,
        desktop: Arc<crate::desktop::DesktopService>,
        rt: tokio::runtime::Handle,
    ) -> Result<Arc<Self>, BoardError> {
        let harnesses: HashMap<&'static str, Arc<dyn Harness>> =
            cfg.harnesses.iter().map(|harness| (harness.id(), Arc::clone(harness))).collect();
        let harnesses_for_board = harnesses.clone();
        let harnesses_for_runs = harnesses.clone();
        let rules = ledger.quota_thresholds_for_startup()?.unwrap_or_else(|| {
            tracing::warn!("Invalid quota thresholds. Rules disabled and stored settings preserved until repaired.");
            Vec::new()
        });
        let cache_path =
            cfg.ledger_path.parent().filter(|p| !p.as_os_str().is_empty()).map(|p| p.join("claude-quota-cache.json"));
        let quota = Arc::new(quota::QuotaService::new(&cfg.env, clock.clone(), rules, cache_path));
        let quota_for_board = quota.clone();
        let harnesses_for_quota = harnesses.clone();
        #[cfg_attr(not(feature = "fault-inject"), allow(unused_mut))]
        let mut board = Board::new(ledger, clock)
            .with_quota_reserved(Arc::new(move |member| {
                quota_for_board.reserved(member, RunsOn::of(&harnesses_for_quota, member.into()).model.as_deref())
            }))
            .with_names_conversation(Arc::new(move |harness_id, args| {
                harnesses_for_board.get(harness_id).is_some_and(|h| h.names_a_conversation(args))
            }))
            .with_reads_runs(Arc::new(move |given| {
                let RunsOn { model, model_name, effort, args } = RunsOn::of(&harnesses_for_runs, given);
                RunsAs { harness: given.harness.to_owned(), model: model_name.or(model), effort, args }
            }));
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
        crate::launch_files::delete_settings_copies(&cfg.launches_root, harnesses.values().map(|harness| &**harness));
        let (changed, _) = broadcast::channel(64);
        // Every project the store holds opens paused: its members come back on the person's
        // word, each in its own conversation, and not by themselves for what is unread.
        let existing_projects = board.ledger().projects().unwrap_or_default();
        let paused =
            Paused { projects: existing_projects.iter().map(|project| project.id).collect(), ..Default::default() };
        let mut initial_incarnations = HashMap::with_capacity(existing_projects.len());
        let mut next_incarnation = 0u64;
        for project in &existing_projects {
            quota.project_profile(&cfg.env, project);
            next_incarnation = next_incarnation.saturating_add(1);
            initial_incarnations.insert(project.id, (project.created_at_ms, next_incarnation));
        }
        // What an earlier run of the machine wrote down of the members' terminals names
        // nothing that runs now.
        let identities = Identities::read();
        if let Some(identities) = &identities {
            warn_err(
                "member_processes_forget_other_runs",
                board.ledger().member_processes_forget_other_runs(&identities.boot),
            );
        }
        let turn = Arc::new(Mutex::new(()));
        let paused = Arc::new(Mutex::new(paused));
        let terminals = Arc::new(Mutex::new(HashMap::<PaneKey, TerminalSlot>::new()));
        let runtime_paused = Arc::clone(&paused);
        let runtime_terminals = Arc::downgrade(&terminals);
        let board = Arc::new(board.with_runtime_state(Arc::new(move |member| {
            if runtime_paused.lock().unwrap_or_else(std::sync::PoisonError::into_inner).holds(member) {
                return Some(cf_proto::Availability::Paused);
            }
            let terminals = runtime_terminals.upgrade()?;
            let slots = terminals.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            slots
                .iter()
                .filter(|(key, slot)| {
                    key.member == member.id
                        && (slot.start_blocked().is_some()
                            || slot.ends_unconfirmed
                            || slot.person_switch.is_some()
                            || slot.changing.is_some()
                            || slot.manual_owner.is_some())
                })
                .map(|(key, _)| key.task)
                .min()
                .map(|task| cf_proto::Availability::Stopping { task: task.map(cf_proto::board::task_label), to: None })
        })));

        let wake = Arc::new(Notify::new());
        let closing = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let changes = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let project_incarnations = Arc::new(Mutex::new(initial_incarnations));

        let login_notifier = BoardLoginNotifier {
            board: Arc::downgrade(&board),
            turn: Arc::clone(&turn),
            paused: Arc::clone(&paused),
            project_incarnations: Arc::clone(&project_incarnations),
            closing: Arc::clone(&closing),
            wake: Arc::clone(&wake),
            changed: changed.clone(),
            changes: Arc::clone(&changes),
        };
        browser.set_login_notifier(Arc::new(move |requests, resolution| {
            login_notifier.notify(requests, resolution);
        }));
        // Direct BoardRuntime callers also share the host's manual sign-in fence.
        desktop.set_browser(&browser);

        // Wire per-host Computer Use enable/disable persistence (`app_settings['desktop_control_enabled']`)
        // using a weak board handle so `DesktopService` never keeps `Board` alive past shutdown,
        // and load the persisted preference while keeping live supervision `armed = false` (`m-6098`).
        let board_for_desktop = Arc::downgrade(&board);
        desktop.set_enabled_persistence(Arc::new(move |enabled| {
            let Some(board) = board_for_desktop.upgrade() else {
                return Err("host board is closed".to_owned());
            };
            board.ledger().desktop_control_enabled_set(enabled).map_err(|e| e.to_string())
        }));
        let computer_use_consensflow = board
            .ledger()
            .host_capabilities()
            .ok()
            .is_some_and(|caps| caps.computer_use == cf_proto::CapabilityMode::ConsensFlow);
        let persisted_desktop_enabled =
            computer_use_consensflow && board.ledger().desktop_control_enabled().unwrap_or(false);
        desktop.load_persisted_enabled(persisted_desktop_enabled);

        let opened_at = EpochMs::from_raw(board.now());
        let runtime = Self {
            quota,
            board,
            cfg,
            socket_path: socket_path.to_path_buf(),
            panes,
            browser,
            desktop,
            harnesses,
            pending_copies: said::Copies::default(),
            terminals,
            input_owner: PaneInputOwner::new(),
            run_gen: std::sync::atomic::AtomicI64::new(0),
            programs: Mutex::new(MemberPrograms::default()),
            identities,
            written_down: Mutex::new(Instant::now()),
            recording: Mutex::new(()),
            lived_at_closing: Mutex::new(Vec::new()),
            turn,
            op_claims: Mutex::new(HashMap::new()),
            held_joins: Mutex::new(HashMap::new()),
            paused,
            wake,
            turn_contended: std::sync::atomic::AtomicBool::new(false),
            rest_ends_at: Mutex::new(Some(EpochMs::from_raw(0))),
            seen_to_begin_ms: Mutex::new(opened_at),
            retry_at: Mutex::new(None),
            access_checks: Mutex::new(HashMap::new()),
            began: Instant::now(),
            models: crate::models::ModelReads::new(),
            left_alone_said: Mutex::new(HashMap::new()),
            receipts_pruned_at: std::sync::atomic::AtomicU64::new(NEVER_PRUNED),
            error_streaks: ErrorStreaks::default(),
            last_inbox_for_you: Mutex::new(HashMap::new()),
            launched_capabilities: Mutex::new(HashMap::new()),
            verified_capabilities: Mutex::new(VerifiedCapabilities::default()),
            next_project_incarnation: std::sync::atomic::AtomicU64::new(next_incarnation),
            project_incarnations,
            closing,
            #[cfg(all(test, unix))]
            unconfirmed_ends: Mutex::new(Vec::new()),
            changed,
            changes,
            rt,
        };
        let runtime = Arc::new(runtime);
        runtime.browser.seed_host_env(&runtime.cfg.env);
        runtime.desktop.seed_host_env(&runtime.cfg.env);
        let browser_reconcile_dir = runtime.cfg.env.path("CF4_BROWSER_ROOT").unwrap_or_else(|| runtime.cf_home());
        let _ = runtime.browser.reconcile_orphans(&browser_reconcile_dir);
        // A Switch that waited for a turn to end, kept across the host that ended: no terminal
        // runs now, so it is done before anything else (with synchronous off-turn transcript copy
        // and active specs lookup so handovers carry the freshest saved context).
        for (member_id, request) in runtime.board.ledger().switches()? {
            let mut synced_copy = false;
            let mut active_specs = None;
            if !request.skip_history {
                if let Some(copy) = runtime.active_copy(PaneKey::own(member_id)) {
                    runtime.copy_said(&[copy]);
                    synced_copy = true;
                }
                active_specs = runtime.active_specs_for_handover(member_id);
            }
            if let Err(why) = runtime.switch_member_prepared(
                member_id,
                &lifecycle::ConvCheck::Unchecked,
                lifecycle::SwitchPrep { already_ended: true, synced_copy, active_specs: active_specs.as_deref() },
            ) {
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
        runtime.copy_scheduled(all, None);
        // What the host that ended had under way is kept: a Switch asked before the member is
        // started again tells of the turn that was cut. A start uses it up, or a routine's run that
        // waits for that member.
        runtime.reopen_routines();
        Ok(runtime)
    }

    /// All conversations of `member_id` (coordinators and task-taking workers) whose said lines
    /// the board copies: every active conversation (`task_id = None` for coordinators, `Some(task_id)`
    /// for workers) plus every earlier conversation, deduplicated by `(harness, name)` keeping the
    /// most recent task's launch context so continued (`--after`) tasks are copied once from their
    /// latest record (`A2-16`).
    fn said_conversations(&self, member_id: i64) -> Vec<Arc<said::Pending>> {
        let ledger = self.board.ledger();
        ledger
            .atomic(|| -> Result<_, cf_ledger::LedgerError> {
                let mut all = Vec::new();
                let Some(member) = ledger.member(member_id)?.filter(|m| !m.left) else { return Ok(all) };
                let mut seen = HashSet::new();
                for one in ledger.conversations_of_member(member_id)?.into_iter().rev() {
                    if seen.insert((one.harness.clone(), one.name.clone())) {
                        let of = said::Conversation::new(&member, one.harness, one.name, one.task_id);
                        all.push(self.pending_copies.register(of, one.began_at_ms, true));
                    }
                }
                for one in ledger.earlier_conversations(member_id)? {
                    let Some(name) = one.name else { continue };
                    // A switched import may now belong to another board. Its saved history is final.
                    if ledger.session_boundary(member_id, &one.harness, &name)?.is_some()
                        || ledger.imported_elsewhere(member_id, &one.harness, &name)?
                    {
                        continue;
                    }
                    if seen.insert((one.harness.clone(), name.clone())) {
                        let of = said::Conversation::new(&member, one.harness, name, one.task_id);
                        all.push(self.pending_copies.register(of, one.began_at_ms, false));
                    }
                }
                Ok(all)
            })
            .unwrap_or_default()
    }

    fn is_paused(&self, project_id: i64) -> bool {
        self.paused().projects.contains(&project_id)
    }

    /// Whether a project is archived: none of its terminals is started, by any path, until the
    /// person restores it and then resumes it.
    fn is_archived(&self, project_id: i64) -> bool {
        matches!(self.board.ledger().project(project_id), Ok(Some(project)) if project.archived)
    }

    fn set_paused(&self, project_id: i64, paused: bool) {
        if paused {
            self.paused().projects.insert(project_id);
            // Its members' terminals; every terminal, where they cannot be read.
            let members: Option<HashSet<i64>> = self
                .board
                .ledger()
                .all_members_in_project(project_id)
                .ok()
                .map(|members| members.iter().map(|m| m.id).collect());
            for (key, slot) in self.slots().iter_mut() {
                if members.as_ref().is_none_or(|members| members.contains(&key.member)) {
                    slot.op_spent = true;
                }
            }
            self.held_joins_paused(project_id);
            let _ = self.desktop.fence_project(project_id, "project paused");
        } else {
            self.paused().projects.remove(&project_id);
        }
    }

    /// Reads persisted per-host Browser Use / Computer Use settings (`app_settings['host_capabilities']`).
    pub(crate) fn host_capabilities_get(&self) -> Result<cf_proto::HostCapabilitiesSettings, BoardError> {
        Ok(self.board.ledger().host_capabilities()?)
    }

    /// Atomically updates persisted per-host Browser Use / Computer Use settings, invalidating any
    /// cached `HostCapabilitiesVerify` result when settings change.
    pub(crate) fn host_capabilities_set(
        &self,
        browser_use: Option<cf_proto::CapabilityMode>,
        computer_use: Option<cf_proto::CapabilityMode>,
    ) -> Result<cf_proto::HostCapabilitiesSettings, BoardError> {
        let before = self.board.ledger().host_capabilities().ok();
        let updated = self.board.ledger().host_capabilities_set(browser_use, computer_use)?;
        if before.as_ref() != Some(&updated) {
            self.verified_capabilities_bump_and_set(None);
            if before.as_ref().map(|b| b.computer_use) != Some(updated.computer_use)
                && updated.computer_use != cf_proto::CapabilityMode::ConsensFlow
            {
                let _ = self
                    .desktop
                    .revoke_capability_change_sync(Some(&self.rt), "host computer_use switched away from ConsensFlow");
            }
        }
        Ok(updated)
    }

    fn verified_capabilities(&self) -> std::sync::MutexGuard<'_, VerifiedCapabilities> {
        self.verified_capabilities.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Reads the in-memory `HostCapabilitiesVerify` cache, if populated since host start.
    pub(crate) fn verified_capabilities_get(&self) -> Option<crate::capabilities::VerifiedCapabilitiesCache> {
        self.verified_capabilities().cache.clone()
    }

    /// The epoch of the last write to the in-memory verification cache: taken when a verification
    /// begins, it tells whether anything was cached or cleared since.
    pub(crate) fn verified_capabilities_epoch(&self) -> u64 {
        self.verified_capabilities().epoch
    }

    /// Caches `cache` only if nothing was cached or cleared since `expected_epoch`, so a slow
    /// verification never replaces a newer one, a provisioning's, or a settings change's clear.
    /// Returns whether it was cached.
    pub(crate) fn verified_capabilities_publish_if_epoch(
        &self,
        expected_epoch: u64,
        cache: crate::capabilities::VerifiedCapabilitiesCache,
    ) -> bool {
        let mut verified = self.verified_capabilities();
        if verified.epoch != expected_epoch {
            return false;
        }
        verified.epoch += 1;
        verified.cache = Some(cache);
        true
    }

    /// Caches or clears the in-memory verification whatever was cached before (a settings change
    /// or a provisioning outcome), making every verification begun earlier stale.
    pub(crate) fn verified_capabilities_bump_and_set(
        &self,
        cache: Option<crate::capabilities::VerifiedCapabilitiesCache>,
    ) {
        let mut verified = self.verified_capabilities();
        verified.epoch += 1;
        verified.cache = cache;
    }

    /// Keeps the in-memory verification while `keep` holds for it and clears it otherwise, under
    /// one lock, unless something was cached or cleared since `scanned_epoch` (when the judging
    /// scan began), which that scan cannot judge. Returns what is kept.
    ///
    /// The clear does not bump the epoch: it drops a verification that no longer holds, which
    /// leaves any verification still running as fresh as before.
    pub(crate) fn verified_capabilities_retain(
        &self,
        scanned_epoch: u64,
        keep: impl FnOnce(&crate::capabilities::VerifiedCapabilitiesCache) -> bool,
    ) -> Option<crate::capabilities::VerifiedCapabilitiesCache> {
        let mut verified = self.verified_capabilities();
        if verified.epoch == scanned_epoch && !verified.cache.as_ref().is_some_and(keep) {
            verified.cache = None;
        }
        verified.cache.clone()
    }

    /// Returns the recorded [`LaunchedCapabilities`] for every currently live or launching
    /// terminal. Reads `slots()` first and drops it before locking `launched_capabilities` to
    /// preserve lock ordering and automatically exclude panes that exited asynchronously.
    pub(crate) fn live_launched_capabilities(&self) -> Vec<LaunchedCapabilities> {
        let live_keys: HashSet<PaneKey> = self
            .slots()
            .iter()
            .filter(|(_, slot)| slot.live.is_some() || slot.launching_dir.is_some())
            .map(|(&key, _)| key)
            .collect();
        self.launched_capabilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(key, _)| live_keys.contains(key))
            .map(|(_, entry)| entry.clone())
            .collect()
    }

    /// Allocates and registers a fresh monotonic in-memory incarnation token for a newly created
    /// `project` (called strictly as a project or a thread of one is made).
    pub(crate) fn register_project_incarnation(&self, project: &Project) -> u64 {
        self.quota.project_profile(&self.cfg.env, project);
        let mut map = self.project_incarnations.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let token = self.next_project_incarnation.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        map.insert(project.id, (project.created_at_ms, token));
        token
    }

    /// Looks up the live monotonic in-memory incarnation token for `project`, verifying against
    /// the ledger under the incarnation map lock so a stale or retired `Project` snapshot can
    /// NEVER reinsert a deleted incarnation into `project_incarnations` (`T-1660` #3).
    pub(crate) fn lookup_live_project_incarnation(&self, project: &Project) -> Option<u64> {
        let mut map = self.project_incarnations.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Ok(Some(live)) = self.board.ledger().project(project.id) else {
            return None;
        };
        if live.created_at_ms != project.created_at_ms || live.slug != project.slug {
            return None;
        }
        if let Some(&(created_at_ms, token)) = map.get(&project.id) {
            if created_at_ms == project.created_at_ms {
                return Some(token);
            }
        }
        let token = self.next_project_incarnation.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        map.insert(project.id, (project.created_at_ms, token));
        Some(token)
    }

    /// Retires and returns the in-memory incarnation token for removed `project_id` so a recreated
    /// project reusing the same SQLite `id`, `slug`, and even `created_at_ms` always gets a new
    /// token (`m-5229`).
    pub(crate) fn retire_project_incarnation(&self, project_id: i64) -> Option<u64> {
        self.project_incarnations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&project_id)
            .map(|(_, token)| token)
    }

    /// Returns `true` iff `project_id` still exists in the ledger AND still owns the exact
    /// unretired `expected_token` incarnation.
    pub(crate) fn is_project_incarnation_live(&self, project_id: i64, expected_token: u64) -> bool {
        let map = self.project_incarnations.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Ok(Some(live_project)) = self.board.ledger().project(project_id) else {
            return false;
        };
        map.get(&project_id).is_some_and(|&(created_at_ms, token)| {
            created_at_ms == live_project.created_at_ms && token == expected_token
        })
    }

    /// Returns the effective `BrowserUse` integration and `run_gen` recorded before
    /// `(member_id, task_id)`'s live terminal spawned (or `None` when no live/launching run is
    /// registered for that key). Drops `slots()` before locking `launched_capabilities` to
    /// preserve strict lock ordering.
    pub(crate) fn caller_effective_browser_with_run(
        &self,
        member_id: i64,
        task_id: Option<i64>,
    ) -> Option<(cf_proto::HarnessEffectiveIntegration, i64)> {
        let key = PaneKey { member: member_id, task: task_id };
        let is_live = self.slots().get(&key).is_some_and(|slot| slot.live.is_some() || slot.launching_dir.is_some());
        if !is_live {
            return None;
        }
        self.launched_capabilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key)
            .map(|entry| (entry.effective_browser, entry.run_gen))
    }

    /// Returns the effective `BrowserUse` integration recorded before `(member_id, task_id)`'s
    /// live terminal spawned (or `None` when no live/launching run is registered for that key).
    pub(crate) fn caller_effective_browser(
        &self,
        member_id: i64,
        task_id: Option<i64>,
    ) -> Option<cf_proto::HarnessEffectiveIntegration> {
        self.caller_effective_browser_with_run(member_id, task_id).map(|(effective, _)| effective)
    }

    /// Returns the effective `ComputerUse` integration and `run_gen` recorded before
    /// `(member_id, task_id)`'s live terminal spawned (or `None` when no live/launching run is
    /// registered for that key). Drops `slots()` before locking `launched_capabilities` to
    /// preserve strict lock ordering.
    pub(crate) fn caller_effective_computer_with_run(
        &self,
        member_id: i64,
        task_id: Option<i64>,
    ) -> Option<(cf_proto::HarnessEffectiveIntegration, i64)> {
        let key = PaneKey { member: member_id, task: task_id };
        let is_live = self.slots().get(&key).is_some_and(|slot| slot.live.is_some() || slot.launching_dir.is_some());
        if !is_live {
            return None;
        }
        self.launched_capabilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key)
            .map(|entry| (entry.effective_computer, entry.run_gen))
    }

    /// Returns the effective `ComputerUse` integration recorded before `(member_id, task_id)`'s
    /// live terminal spawned (or `None` when no live/launching run is registered for that key).
    pub(crate) fn caller_effective_computer(
        &self,
        member_id: i64,
        task_id: Option<i64>,
    ) -> Option<cf_proto::HarnessEffectiveIntegration> {
        self.caller_effective_computer_with_run(member_id, task_id).map(|(effective, _)| effective)
    }

    fn record_launched_capabilities(&self, key: PaneKey, launched: LaunchedCapabilities) {
        self.launched_capabilities.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key, launched);
    }

    fn clear_launched_capabilities(&self, key: PaneKey) {
        self.launched_capabilities.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&key);
    }

    #[cfg(all(test, unix))]
    pub(crate) fn set_launched_computer_for_test(
        &self,
        member_id: i64,
        task_id: Option<i64>,
        effective: cf_proto::HarnessEffectiveIntegration,
    ) {
        let key = PaneKey { member: member_id, task: task_id };
        if let Some(entry) =
            self.launched_capabilities.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_mut(&key)
        {
            entry.effective_computer = effective;
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn advance_desktop_turn_for_test(&self, member_id: i64, task_id: Option<i64>) {
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = PaneKey { member: member_id, task: task_id };
        if let Some(slot) = self.slots().get_mut(&key) {
            slot.desktop_turn_seq = slot.desktop_turn_seq.wrapping_add(1);
            if let Some(live) = slot.live.as_mut() {
                live.telling.status(self.uptime_ms().as_u64(), Some(ProgramState::Working));
            }
        }
    }

    /// Sets the member's live turn state (`Working` vs `Idle`) in integration tests while
    /// preserving the exact same `desktop_turn_seq` and turn-end fencing semantics as `watchers.rs`.
    #[cfg(all(test, unix))]
    pub(crate) fn set_desktop_in_turn_for_test(&self, member_id: i64, task_id: Option<i64>, in_turn: bool) {
        let rev = {
            let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let key = PaneKey { member: member_id, task: task_id };
            let ended = if let Some(slot) = self.slots().get_mut(&key) {
                if let Some(live) = slot.live.as_mut() {
                    let was_in_turn = live.telling.in_turn();
                    let next = if in_turn { ProgramState::Working } else { ProgramState::Idle };
                    let _ = live.telling.status(self.uptime_ms().as_u64(), Some(next));
                    if live.telling.in_turn() && !was_in_turn {
                        slot.desktop_turn_seq = slot.desktop_turn_seq.wrapping_add(1);
                    }
                    was_in_turn && !live.telling.in_turn()
                } else {
                    false
                }
            } else {
                false
            };
            ended.then(|| self.desktop.fence_member(member_id, task_id, "turn ended"))
        };
        if let Some(rev) = rev {
            let _ = rev.wait_sync(Some(&self.rt));
        }
    }

    /// Returns the OS process ID of `(member_id, task_id)`'s live registered pane root for tests.
    #[cfg(all(test, unix))]
    pub(crate) fn live_pane_pid_for_test(&self, member_id: i64, task_id: Option<i64>) -> Option<u32> {
        let key = PaneKey { member: member_id, task: task_id };
        let pane_id = self.slots().get(&key).and_then(|s| s.live.as_ref()).map(|l| l.pane_id.clone())?;
        self.pane_program(&pane_id).map(|root| root.pid)
    }

    pub(crate) fn is_closing(&self) -> bool {
        self.closing.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn is_project_archived(&self, project_id: i64) -> bool {
        self.is_archived(project_id)
    }

    pub(crate) fn ledger_member(&self, member_id: i64) -> Result<Option<Member>, BoardError> {
        Ok(self.board.ledger().member(member_id)?)
    }

    pub(crate) fn member_holds_open_task(
        &self,
        member_id: i64,
        project_id: i64,
        task_id: i64,
    ) -> Result<bool, BoardError> {
        Ok(self.board.ledger().open_tasks_of(member_id)?.iter().any(|t| t.id == task_id && t.project_id == project_id))
    }

    pub(crate) fn lookup_run_grant(&self, token: &str) -> Result<Option<cf_ledger::RunGrant>, BoardError> {
        Ok(self.board.ledger().run_grant_lookup(token)?)
    }

    /// Resolves caller, blind-task gate, project, and incarnation under a brief `self.turn` lock
    /// for an incoming local desktop call (`[BCU-09]`, Blocker #1).
    pub(crate) fn resolve_desktop_call_init(
        &self,
        pass: &str,
        project: Option<&str>,
        call: &BoardCall,
    ) -> Result<crate::desktop::board_bridge::DesktopCallInit, BoardError> {
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_closing() {
            return Err(BoardError::Refused("host is shutting down: desktop call refused".to_owned()));
        }
        if !pass.starts_with(GRANT_PREFIX) {
            return Err(BoardError::NotAllowed("a team member calls with its terminal's pass".to_owned()));
        }
        let (caller, validated_run_gen) = self.board.caller_with_run_gen(Some(pass))?;
        self.note_call_from(&caller, Some(pass), call);
        // Persisted `--blind` gate MUST run before any project/task/lease lookup.
        let _ = self.authorize_blind_call(&caller, call)?;
        let Caller::Member(member) = &caller else {
            return Err(BoardError::NotAllowed(
                "desktop tool calls require an authenticated local team member terminal; use desktop control status/stop instead"
                    .to_owned(),
            ));
        };
        let Some(grant_run_gen) = validated_run_gen else {
            return Err(BoardError::NotAllowed(
                "a team member must invoke desktop tools with a live terminal run grant".to_owned(),
            ));
        };
        let in_project = self.project_for(&caller, project)?;
        if in_project.archived {
            return Err(BoardError::Refused(
                "this project is archived: desktop tools cannot run on an archived project".to_owned(),
            ));
        }
        let Some(project_incarnation) = self.lookup_live_project_incarnation(&in_project) else {
            return Err(BoardError::NotFound(format!("unknown project {:?}", in_project.slug)));
        };
        Ok(crate::desktop::board_bridge::DesktopCallInit {
            project_id: in_project.id,
            project_slug: in_project.slug,
            project_incarnation,
            member_id: member.id,
            member_name: member.name.clone(),
            task_db_id: member.scope,
            grant_run_gen,
        })
    }

    /// Captures the live pane root and all sibling pane roots for a desktop caller while holding
    /// `self.turn`, WITHOUT touching MCP link state or firing `Bound`/`Fault` transitions.
    #[allow(clippy::too_many_arguments)]
    fn snapshot_desktop_peer_roots(
        &self,
        member_id: i64,
        task_id: Option<i64>,
        grant_run_gen: i64,
        grant_token: &str,
        member_name: &str,
        pinned_pane_id: Option<&str>,
        expected_turn_epoch: Option<u64>,
    ) -> Result<(String, cf_process::tree::Root, Vec<cf_process::tree::Root>), BoardError> {
        if self.is_closing() {
            return Err(BoardError::Refused("host is shutting down: desktop call refused".to_owned()));
        }
        let key = PaneKey { member: member_id, task: task_id };
        let pane_id = {
            let slots = self.slots();
            let Some(slot) = slots.get(&key) else {
                return Err(BoardError::Refused(format!("{member_name}'s terminal is gone: desktop call refused")));
            };
            let Some(live) = slot.live.as_ref() else {
                return Err(BoardError::Refused(format!("{member_name}'s terminal is gone: desktop call refused")));
            };
            if let Some(pinned) = pinned_pane_id {
                if live.pane_id != pinned {
                    return Err(BoardError::Refused(format!(
                        "{member_name}'s terminal pane changed: desktop call refused"
                    )));
                }
            }
            if live.grant != grant_token || live.run_gen().is_some_and(|live_gen| live_gen != grant_run_gen) {
                return Err(BoardError::Refused(format!(
                    "{member_name}'s previous terminal run is gone: desktop call refused"
                )));
            }
            if !live.telling.in_turn() {
                return Err(BoardError::Refused(format!(
                    "@{member_name} is not in an active turn: desktop call refused"
                )));
            }
            if let Some(expected_epoch) = expected_turn_epoch {
                if slot.desktop_turn_seq != expected_epoch {
                    return Err(BoardError::Refused(format!(
                        "@{member_name}'s turn ended before desktop call dispatched: desktop call refused"
                    )));
                }
            }
            live.pane_id.clone()
        };
        if !self.panes.get(&pane_id).is_some_and(|pane| pane.snapshot().alive) {
            return Err(BoardError::Refused(format!("{member_name}'s terminal is gone: desktop call refused")));
        }
        let programs = self.programs();
        let Some(target_root) = programs.known.iter().find(|p| p.pane_id == pane_id).map(|p| p.program.clone()) else {
            return Err(BoardError::NotAllowed(format!(
                "peer ancestry for @{member_name}'s terminal could not be verified: desktop call refused"
            )));
        };
        let other_roots = programs.known.iter().filter(|p| p.pane_id != pane_id).map(|p| p.program.clone()).collect();
        Ok((pane_id, target_root, other_roots))
    }

    /// Verifies BOTH OS peer-ancestry (reusing the exact same two-phase lock-free process walk as
    /// `board/member_link/verify.rs:142-172` WITHOUT firing MCP link `Bound`/`Fault` transitions!)
    /// AND every live-turn / grant / project / capability precondition atomically serialized
    /// against `BoardRuntime` transitions under a brief `self.turn` lock (`[BCU-09]`, Blocker #1).
    ///
    /// NEVER holds `self.turn` during the OS process walk, queue waits, or adapter execution!
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn verify_desktop_peer_and_live_turn(
        &self,
        project_id: i64,
        project_slug: &str,
        project_incarnation: u64,
        member_id: i64,
        member_name: &str,
        task_id: Option<i64>,
        grant_run_gen: i64,
        grant_token: &str,
        peer_pid: u32,
        pinned_pane_id: Option<&str>,
        expected_turn_epoch: Option<u64>,
    ) -> Result<crate::desktop::board_bridge::DesktopLiveAuth, BoardError> {
        // Phase 1: brief `self.turn` snapshot of target pane root + sibling roots.
        let (target_pane_id, target_root, other_roots) = {
            let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            self.snapshot_desktop_peer_roots(
                member_id,
                task_id,
                grant_run_gen,
                grant_token,
                member_name,
                pinned_pane_id,
                expected_turn_epoch,
            )?
        };

        // Phase 2: lock-free OS process-tree ancestry proof (mirrors `member_link/verify.rs:155-164`).
        // A failed OS walk (`None`) is NEVER treated as a positive or negative match.
        if cf_process::tree::is_under(peer_pid, std::slice::from_ref(&target_root)) != Some(true) {
            return Err(BoardError::NotAllowed(format!(
                "peer process {peer_pid} is not inside @{member_name}'s live terminal pane: desktop call refused"
            )));
        }
        if !other_roots.is_empty() && cf_process::tree::is_under(peer_pid, &other_roots) != Some(false) {
            return Err(BoardError::NotAllowed(format!(
                "peer process {peer_pid} ancestry is ambiguous across member terminals: desktop call refused"
            )));
        }

        // Phase 3: re-acquire `self.turn` briefly for the pure read-only revalidation snapshot
        // so concurrent turn-end/stop/revoke/pane-swap transitions cannot race past dispatch!
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_closing() {
            return Err(BoardError::Refused("host is shutting down: desktop call refused".to_owned()));
        }
        if !self.is_project_incarnation_live(project_id, project_incarnation) {
            return Err(BoardError::NotFound(format!("unknown project {project_slug:?}")));
        }
        if self.is_project_archived(project_id) {
            return Err(BoardError::Refused(
                "this project is archived: desktop tools cannot run on an archived project".to_owned(),
            ));
        }

        let Some(live_member) = self.ledger_member(member_id)? else {
            return Err(BoardError::NotFound(format!("unknown team member @{member_name}")));
        };
        if live_member.left || live_member.stopped || live_member.project_id != project_id {
            return Err(BoardError::Refused(format!("@{member_name} is stopped or removed: desktop call refused")));
        }
        if self.is_member_paused(&live_member) {
            return Err(BoardError::Refused(format!(
                "project {project_slug:?} is closed or paused: desktop call refused"
            )));
        }
        if let Some(tid) = task_id {
            if !self.member_holds_open_task(member_id, project_id, tid)? {
                return Err(BoardError::Refused(format!(
                    "@{member_name} no longer holds task {}: desktop call refused",
                    cf_proto::board::task_label(tid)
                )));
            }
        }

        let Some(grant) = self.lookup_run_grant(grant_token)? else {
            return Err(BoardError::Refused(format!("@{member_name}'s run grant is gone: desktop call refused")));
        };
        if grant.revoked_at_ms.is_some()
            || grant.run_gen != grant_run_gen
            || grant.member_id != member_id
            || grant.task_id != task_id
        {
            return Err(BoardError::Refused(format!(
                "@{member_name}'s run grant was revoked or superseded: desktop call refused"
            )));
        }

        if self.host_capabilities_get()?.computer_use != cf_proto::CapabilityMode::ConsensFlow {
            return Err(BoardError::Refused(
                "host Computer Use is not set to ConsensFlow: desktop call refused".to_owned(),
            ));
        }
        match self.caller_effective_computer_with_run(member_id, task_id) {
            Some((cf_proto::HarnessEffectiveIntegration::ConsensFlow, live_gen)) if live_gen == grant_run_gen => {}
            Some((_, live_gen)) if live_gen != grant_run_gen => {
                return Err(BoardError::Refused(format!(
                    "{member_name}'s previous terminal run is gone: desktop call refused"
                )));
            }
            _ => {
                return Err(BoardError::Refused(
                    "ConsensFlow Computer Use is not enabled for this terminal session".to_owned(),
                ));
            }
        }

        let key = PaneKey { member: member_id, task: task_id };
        let turn_epoch = {
            let slots = self.slots();
            let Some(slot) = slots.get(&key) else {
                return Err(BoardError::Refused(format!("{member_name}'s terminal is gone: desktop call refused")));
            };
            let Some(live) = slot.live.as_ref() else {
                return Err(BoardError::Refused(format!("{member_name}'s terminal is gone: desktop call refused")));
            };
            if live.pane_id != target_pane_id || pinned_pane_id.is_some_and(|p| live.pane_id != p) {
                return Err(BoardError::Refused(format!(
                    "{member_name}'s terminal pane changed: desktop call refused"
                )));
            }
            if live.grant != grant_token || live.run_gen().is_some_and(|live_gen| live_gen != grant_run_gen) {
                return Err(BoardError::Refused(format!(
                    "{member_name}'s previous terminal run is gone: desktop call refused"
                )));
            }
            if !live.telling.in_turn() {
                return Err(BoardError::Refused(format!(
                    "@{member_name} is not in an active turn: desktop call refused"
                )));
            }
            let epoch = slot.desktop_turn_seq;
            if let Some(expected_epoch) = expected_turn_epoch {
                if epoch != expected_epoch {
                    return Err(BoardError::Refused(format!(
                        "@{member_name}'s turn ended before desktop call dispatched: desktop call refused"
                    )));
                }
            }
            epoch
        };

        if !self.panes.get(&target_pane_id).is_some_and(|pane| pane.snapshot().alive) {
            return Err(BoardError::Refused(format!("{member_name}'s terminal is gone: desktop call refused")));
        }
        // Re-verify the exact OS root hasn't changed since Phase 2 (mirrors `member_link/verify.rs:169-172`).
        if self.pane_program(&target_pane_id).as_ref() != Some(&target_root) {
            return Err(BoardError::NotAllowed(format!(
                "peer ancestry for @{member_name}'s terminal changed during verification: desktop call refused"
            )));
        }

        Ok(crate::desktop::board_bridge::DesktopLiveAuth { pane_id: target_pane_id, turn_epoch })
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
                } else if live.command_running() {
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
                project_name: project.map(Project::said).unwrap_or_default(),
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
            // Paused and not closed, it is a routine that woke whoever runs there: a handoff that
            // closed the project and resumed it would start the rest of the team.
            .filter(|p| !self.is_paused(p.id) || (p.closed_at_ms.is_some() && with_live.contains(&p.id)))
            .map(|p| p.slug.clone())
            .collect();
        open_projects.sort();
        Ok(UpdateReadiness { active_turns: u32::try_from(blockers.len()).unwrap_or(u32::MAX), blockers, open_projects })
    }

    /// The host is ending every terminal: none of them ends by itself from here on. Which
    /// of them live now is kept, for [`BoardRuntime::closed`].
    pub fn closing(&self) {
        self.closing.store(true, std::sync::atomic::Ordering::SeqCst);
        self.end_access_checks();
        // Drain desktop admissions and active desktop workers BEFORE panes are killed (`BCU-09`).
        let _ = self.desktop.shutdown_drain_sync(Some(&self.rt));
        *self.lived_at_closing.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = self.terminals_that_live();
        let _ = self.browser.stop_all_sessions();
    }

    /// Every terminal that lived when this host began to stop was ended by it, with
    /// whatever it ends of what they started. What still runs of them was left on purpose
    /// or was out of the host's reach (a command that had lost its starter): a later host says it at the member's next start, and ends
    /// none of it. **Not** the rows of a terminal that had ended by itself before: nobody
    /// ended that one, and its command is ended at the member's next start.
    pub fn closed(&self) {
        self.finish_protected_stops();
        let lived: Vec<(i64, u64)> =
            std::mem::take(&mut *self.lived_at_closing.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        for (member_id, terminal) in lived {
            warn_err("member_processes_closed", self.board.ledger().member_processes_closed(member_id, terminal));
        }
        let _ = self.desktop.shutdown_drain_sync(Some(&self.rt));
        let _ = self.browser.stop_all_sessions();
        let harnesses = self.harnesses.values().map(|harness| &**harness);
        crate::launch_files::delete_settings_copies(&self.cfg.launches_root, harnesses);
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

    /// A change of a board. One that changed what waits for the person there is shown in the
    /// list of projects too.
    fn touched(&self, project: &Project) {
        let inbox_changed = self.record_inbox_for_you(project.id);
        self.announce_change(project, inbox_changed);
    }

    /// A change that the list of projects shows: a project added, renamed or described. One
    /// removed is forgotten.
    fn touched_in_the_list(&self, project: &Project) {
        if matches!(self.board.ledger().project(project.id), Ok(None)) {
            self.forget_inbox_for_you(project.id);
        } else {
            self.record_inbox_for_you(project.id);
        }
        self.announce_change(project, true);
    }

    /// How many messages wait unread for the person in a project, with the Counsel drafts that
    /// wait for the person's approval there. `None` where the ledger cannot be read: no count is
    /// made up.
    fn inbox_for_you_count(&self, project_id: i64) -> Option<u32> {
        let ledger = self.board.ledger();
        let unread = ledger.unread_for_person_count(project_id).ok()?;
        let pending = ledger.pending_approvals_count(project_id).ok()?;
        Some(u32::try_from(unread.saturating_add(pending)).unwrap_or(u32::MAX))
    }

    /// What waits for the person in a project, counted now and kept as the last announced:
    /// whether it differs from the count kept before (none kept counts as none waiting).
    fn record_inbox_for_you(&self, project_id: i64) -> bool {
        let Some(count) = self.inbox_for_you_count(project_id) else {
            return false;
        };
        let prev =
            self.last_inbox_for_you.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(project_id, count);
        prev.unwrap_or(0) != count
    }

    /// What waits for the person in a project as shown to them, kept where none was yet (as
    /// after the host starts): a count shown first is no change at the next announcement. A
    /// count already kept is left to [`Self::record_inbox_for_you`]: a look taken between a
    /// change and its announcement does not swallow it.
    fn seen_inbox_for_you(&self, project_id: i64) -> Option<u32> {
        let count = self.inbox_for_you_count(project_id)?;
        self.last_inbox_for_you
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(project_id)
            .or_insert(count);
        Some(count)
    }

    fn forget_inbox_for_you(&self, project_id: i64) {
        self.last_inbox_for_you.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&project_id);
    }

    fn announce_change(&self, project: &Project, listed: bool) {
        self.tell_watchers(project, listed);
        self.wake.notify_one();
    }

    /// A change of a board said to its watchers alone: no delivery pass is woken by it.
    fn tell_watchers(&self, project: &Project, listed: bool) {
        let number = self.changes.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let _ = self.changed.send((project.slug.clone(), number, listed));
    }

    fn recorded_model(&self, member: &Member, name: &str) -> Option<cf_harness::record::LastUsed> {
        let ledger = self.board.ledger();
        let harness = self.harnesses.get(member.harness.as_str())?;
        let folders = crate::history::Folders::of(&self.cfg.env)?;
        let project = ledger.project(member.project_id).ok().flatten()?;
        let cwd = cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
        let launch_dir = self.launch_dir(&project, member, PaneKey::own(member.id));
        let (text, _) = external_sessions::member_record(
            ledger,
            member.id,
            harness.as_ref(),
            &folders.place(&cwd, Some(&launch_dir)),
            name,
            crate::history::LAST_USED_MOST,
        )
        .ok()?;
        harness.record_last_used(&text)
    }

    /// A Chief or a Counsel about to take its own conversation up, whose harness's record says the
    /// conversation last ran on another model than its last terminal was started on: the person
    /// picked that one in its terminal (the harness's own /model). It is kept: written as the
    /// member's model and effort, said on its line, and passed to the launch. Not where the
    /// board's own model was changed since that terminal started (the later act stands), nor a
    /// model the harness moved to by itself (a fallback), nor where the record cannot be read.
    fn own_model_at_reopen(&self, member: &Member, checked: &lifecycle::ConvCheck) -> Option<Member> {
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
        let used = match checked {
            lifecycle::ConvCheck::Imported(check) => {
                let project = ledger.project(member.project_id).ok()??;
                check.validate(ledger, member, Path::new(&project.dir)).ok()?;
                check.last_used.clone()?
            }
            _ if ledger.external_session_get(member.id).ok()?.is_some() => return None,
            _ => self.recorded_model(member, &name)?,
        };
        // Launched on the harness's own model, any model its record names is the harness's own
        // as well as the person's: they cannot be told apart, and nothing is kept.
        let launched_as = launched_model.as_deref()?;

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

    /// A project's team as a standing seat, `viewer`, is told it, by name: each member it may see,
    /// with its role and tier, in one compact line (`BFR-08`).
    pub(super) fn roster_of(&self, project_id: i64, viewer: &Member) -> BTreeMap<String, String> {
        let members = self.board.ledger().members(project_id).unwrap_or_default();
        members
            .iter()
            .filter(|member| !hidden_from(viewer, member))
            .map(|member| {
                let mut line = member.role.effective().word().to_owned();
                if member.role.effective().takes_tasks() {
                    let tier = member.tier.unwrap_or_default().word();
                    let legacy = if member.role == MemberRole::Advisor { ", added as advisor" } else { "" };
                    line.push_str(&format!(" ({tier}{legacy})"));
                }
                (member.name.clone(), line)
            })
            .collect()
    }

    /// What a standing seat's pane `key` has not been told of the team it may see
    /// ([`Self::roster_of`]), as it would be told it now, before its next turn or with its next
    /// read (`BFR-08`, `BCC-05`): the team as it stands where the conversation it is in was told
    /// none yet, else what changed since, a line a member. A coordinator is told the roles staffed
    /// now with it, but for a change that leaves them as they were. Last, that its role brief changed
    /// since `brief_revision`, the one it was given (none where it was given none yet: its first
    /// read brings it). None where nothing is to be told, for a member that is no standing seat, or
    /// with no pane. Changes nothing: it is what the pane has seen once it is told. The ledger is
    /// read before `slots()`.
    fn team_news(
        &self,
        project: &Project,
        member: &Member,
        key: PaneKey,
        brief_revision: Option<u64>,
    ) -> Option<TeamNews> {
        if !member.standing() {
            return None;
        }
        let roster = self.roster_of(project.id, member);
        let (lines, staffed_before, supports_mcp) = {
            let slots = self.slots();
            let live = slots.get(&key)?.live.as_ref()?;
            let (lines, staffed_before) = match &live.team_told {
                Some(was) => (roster_diff(was, &roster), Some(staffed_in(was))),
                None => (roster.iter().map(|(name, line)| format!("@{name}: {line}")).collect(), None),
            };
            (lines, staffed_before, live.supports_mcp)
        };
        if lines.is_empty() {
            return None;
        }
        let role = self.role_in(member, Some(key));
        let browser_enabled = self.pane_browser_enabled(key);
        let computer_enabled = self.pane_computer_enabled(key);
        let (brief, _) = self.role_brief_read_with(
            member,
            BriefOptions {
                role,
                channel: channel_of(supports_mcp),
                browser_enabled,
                computer_enabled,
                blind_task: false,
            },
        );
        let now = fnv1a_64(brief.as_bytes());
        let brief_changed = brief_revision.is_some_and(|given| given != now);
        let staffed = staffed_in(&roster);
        let restaffed = role.coordinates() && staffed_before.as_ref() != Some(&staffed);
        let staffed = restaffed.then_some(staffed.as_slice());
        let body = if staffed_before.is_some() { text::team_changed_body } else { text::team_now_body };
        let text = body(&lines, staffed, brief_changed);
        Some(TeamNews { text, roster, brief_revision: now })
    }

    /// The conversation written down for `key`'s terminal, by name ([`TerminalSlot::team_told`]).
    /// Never with `slots()` held.
    fn written_conversation(&self, key: PaneKey) -> Option<String> {
        self.board.ledger().conversation_of(key.member, key.task).ok().flatten().map(|(_, name)| name)
    }

    /// The conversation of `key`'s terminal was written down after its pane was told the team
    /// (its harness's record names it as a turn ends, its agent's call or hook names it, or it is
    /// found on disk): the team it was told is kept with it ([`TerminalSlot::team_told`],
    /// `BCC-05`). Where the session it is in was told nothing yet, the name may be a late one of the
    /// session it left ([`HookSession`]). Never with `slots()` held.
    fn team_told_kept(&self, key: PaneKey) {
        let written = self.written_conversation(key);
        let mut slots = self.slots();
        let Some(slot) = slots.get_mut(&key) else { return };
        let Some(live) = slot.live.as_mut() else { return };
        if let Some(roster) = live.team_told.clone() {
            live.hook_session.not_in_record = false;
            slot.team_told(roster, written);
        }
    }

    /// ConsensFlow's own home folder: the parent of `launches_root` (which is `<cf_home>` in
    /// production and the test's temp dir in unit tests, never touching `~/.consensflow4` during
    /// tests).
    fn cf_home(&self) -> PathBuf {
        self.cfg.launches_root.parent().map_or_else(|| self.cfg.launches_root.clone(), Path::to_path_buf)
    }

    pub(super) fn specs_settings_view(&self, app: cf_proto::AppSpecs) -> cf_proto::SpecsSettingsView {
        let applied = app.effective();
        cf_proto::SpecsSettingsView {
            app,
            applied,
            specmint: cf_proto::BundledSpecmint { version: None, variants: Vec::new() },
        }
    }

    /// What a Switch handover to `member_id` names of its project's specs (`SW-03`): the active
    /// and paused Native Specs, or, with no Native Specs at all, the legacy
    /// `<specs-folder>/registry.md` summary while legacy specs are on. Nothing for a member on a
    /// `--blind` task (`B2`). The legacy read touches the filesystem: never under `self.turn`.
    pub(super) fn active_specs_for_handover(&self, member_id: i64) -> Option<String> {
        let ledger = self.board.ledger();
        let member = ledger.member(member_id).ok().flatten()?;
        let project = ledger.project(member.project_id).ok().flatten()?;
        if self.board.is_blind_caller(&Caller::Member(member)).ok()? {
            return None;
        }
        let specs = self.board.native_specs_list(&Caller::Person, &project, None).ok()?;
        if specs.is_empty() {
            let effective = project.effective_specs(&ledger.app_specs().ok()?);
            return crate::specs::read_active_specs_summary(Path::new(&project.dir), &effective);
        }
        crate::specs::native_specs_summary(&specs)
    }

    /// Whether `harness` hands its agent `cf-board` over MCP.
    pub(super) fn harness_supports_mcp(&self, harness: &str) -> bool {
        self.harnesses.get(harness).is_some_and(|h| h.meta().capabilities.supports_mcp)
    }

    /// Whether `key`'s live terminal was launched with CF4-managed Browser Use enabled. Never with
    /// `slots()` held.
    fn pane_browser_enabled(&self, key: PaneKey) -> bool {
        self.caller_effective_browser(key.member, key.task) == Some(cf_proto::HarnessEffectiveIntegration::ConsensFlow)
    }

    /// Whether `key`'s live terminal was launched with CF4-managed Computer Use enabled. Never with
    /// `slots()` held.
    fn pane_computer_enabled(&self, key: PaneKey) -> bool {
        self.caller_effective_computer(key.member, key.task) == Some(cf_proto::HarnessEffectiveIntegration::ConsensFlow)
    }

    /// Builds a member's full standing role brief for its terminal's `channel`, with the
    /// person's global rules for `role` last (`## User's global rules`). With no rules for `role`,
    /// the brief is byte for byte what it was before there were global rules.
    ///
    /// The caller says the channel (from the running terminal's `supports_mcp`, or the launch's):
    /// this never locks `self.slots()`, which several callers hold already.
    #[cfg(test)]
    pub(super) fn role_brief_for(&self, member: &Member, role: MemberRole, channel: text::Channel) -> String {
        self.role_brief_read(member, role, channel).0
    }

    /// [`Self::role_brief_for`], and whether the global rules could be read for it.
    #[cfg(test)]
    fn role_brief_read(&self, member: &Member, role: MemberRole, channel: text::Channel) -> (String, bool) {
        self.role_brief_read_with(
            member,
            BriefOptions { role, channel, browser_enabled: false, computer_enabled: false, blind_task: false },
        )
    }

    /// [`Self::role_brief_read`] with explicit launch/pane options (including whether CF4-managed
    /// Browser Use / Computer Use are enabled for this terminal).
    pub(super) fn role_brief_read_with(&self, member: &Member, opts: BriefOptions) -> (String, bool) {
        let role = text::BriefRole::of(member, opts.role);
        let base = text::task_role_brief(
            &member.name,
            role,
            opts.channel,
            opts.browser_enabled,
            opts.computer_enabled,
            opts.blind_task,
        );
        // A row that cannot be read leaves the rules out: a member is never kept from starting.
        let (rules, rules_read) = match self.board.ledger().global_rules() {
            Ok(rules) => (rules, true),
            Err(why) => {
                warn_err("global_rules", Err::<(), _>(why));
                (cf_proto::GlobalRules::default(), false)
            }
        };
        let (all, own) = role.rules(&rules);
        (text::with_global_rules(base, role, all, own), rules_read)
    }

    /// The role brief given to `member`'s terminal `key`, with its read or as it asks for it, in that
    /// terminal's channel (one not up reads as its harness would), and the brief's revision. Where
    /// its session may hold an older one, the brief is said first to replace it, which the revision
    /// leaves out; never where the global rules could not be read, or rules that still stand would
    /// be taken for removed. Last, whether the rules could be read. Never with `slots()` held.
    fn brief_given(&self, member: &Member, key: PaneKey) -> (String, u64, bool) {
        let supports_mcp = self
            .slots()
            .get(&key)
            .and_then(|slot| slot.live.as_ref())
            .map(|live| live.supports_mcp)
            .unwrap_or_else(|| self.harness_supports_mcp(&member.harness));
        let role = self.role_in(member, Some(key));
        let browser_enabled = self.pane_browser_enabled(key);
        let computer_enabled = self.pane_computer_enabled(key);
        let (brief, rules_read) = self.role_brief_read_with(
            member,
            BriefOptions {
                role,
                channel: channel_of(supports_mcp),
                browser_enabled,
                computer_enabled,
                blind_task: self.key_is_blind_task(key.task),
            },
        );
        let revision = fnv1a_64(brief.as_bytes());
        let replaces = rules_read
            && self
                .slots()
                .get(&key)
                .and_then(|slot| slot.live.as_ref())
                .is_some_and(|live| live.may_hold_an_older_brief(revision));
        let given = if replaces { format!("{}\n\n{brief}", text::BRIEF_REPLACES_EARLIER) } else { brief };
        (given, revision, rules_read)
    }

    /// Tells the standing members of every project whose role brief the person's global rules
    /// changed: a seat counts when the two blocks its brief holds (`all` and its own) differ between
    /// `before` and `after`. Gives `<project-slug>/@<member>` for each seat a note was written
    /// to. A task's terminal is left as it runs; the next one started is briefed with the rules.
    pub(super) fn notify_global_rules_changed(
        &self,
        before: &cf_proto::GlobalRules,
        after: &cf_proto::GlobalRules,
        changes: &mut BriefChanges,
    ) -> Result<Vec<String>, BoardError> {
        let changed = |role: text::BriefRole| role.rules(before) != role.rules(after);
        let mut notified = Vec::new();
        for project in &self.board.ledger().projects()? {
            let told = self.notify_brief_changed(project, changed, text::global_rules_changed_body(), changes)?;
            notified.extend(told.into_iter().map(|name| format!("{}/@{name}", project.slug)));
        }
        Ok(notified)
    }

    /// Tells each running standing seat of `project` that `seat_filter` takes (by whose brief it has)
    /// that its role brief changed, once its brief really did (`brief_revision`): with a board note
    /// whose body is `body`, when it has read or the person typed to it, and not again while one
    /// the same waits unread; else it is given its brief anew with its first read. Gives the name
    /// of each seat a note was written to now. The notes are written in the caller's change, and fail
    /// it; what this does to the terminals is only written to `changes`, done by
    /// [`Self::briefs_changed`] once the change is committed: one rolled back leaves them as
    /// they were, for it to be made again whole.
    pub(super) fn notify_brief_changed(
        &self,
        project: &Project,
        seat_filter: impl Fn(text::BriefRole) -> bool,
        body: &str,
        changes: &mut BriefChanges,
    ) -> Result<Vec<String>, BoardError> {
        let members = self.board.ledger().members(project.id)?;
        let cwd = cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
        let mut to_notify: Vec<(i64, String)> = Vec::new();
        let briefed = |m: &&Member| m.standing() && !m.stopped && seat_filter(text::BriefRole::of(m, m.role));
        for coord in members.iter().filter(briefed) {
            let key = PaneKey::own(coord.id);
            // Its running terminal as it stands, read and let go before its brief is built.
            let Some((supports_mcp, revision, noted, harness, launch_dir)) =
                self.slots().get(&key).and_then(|s| s.live.as_ref()).map(|live| {
                    let noted = live.has_read || live.had_person_input;
                    let harness = self.harnesses.get(live.started_on.0.as_str());
                    (live.supports_mcp, live.brief_revision, noted, harness, live.launch_dir.clone())
                })
            else {
                continue;
            };
            let browser_enabled = self.pane_browser_enabled(key);
            let computer_enabled = self.pane_computer_enabled(key);
            let (brief, _) = self.role_brief_read_with(
                coord,
                BriefOptions {
                    role: coord.role,
                    channel: channel_of(supports_mcp),
                    browser_enabled,
                    computer_enabled,
                    blind_task: false,
                },
            );
            let brief_rev = fnv1a_64(brief.as_bytes());
            if revision == brief_rev {
                continue;
            }
            changes.panes.push(BriefChange {
                key,
                revision: brief_rev,
                with_next_read: !noted,
                role_file: harness.map(|harness| harness.role_file(&launch_dir, &cwd, &brief)),
            });
            if noted {
                to_notify.push((coord.id, coord.name.clone()));
            }
        }
        let now = self.board.now();
        let mut notified = Vec::new();
        for (coord_id, coord_name) in to_notify {
            let already_waiting = self
                .board
                .ledger()
                .unread_for_member(coord_id)?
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
                body,
                reply_to: None,
                subject_member_id: Some(coord_id),
            };
            self.board.ledger().message_add(&note, now)?;
            notified.push(coord_name);
        }
        if !notified.is_empty() {
            changes.noted.push(project.clone());
        }
        Ok(notified)
    }

    /// Does to the running standing seats what a committed change of their role briefs planned
    /// ([`Self::notify_brief_changed`]): each terminal's `brief_revision` is the brief's now, and
    /// one that has neither read nor been typed to is given it with its next read. The file its
    /// launch wrote its role in, where it did, holds the brief as it is now, for a harness that
    /// reads it again. Then the notes written are delivered and their projects shown.
    pub(super) fn briefs_changed(&self, changes: BriefChanges) {
        let mut role_files = Vec::new();
        {
            let mut slots = self.slots();
            for change in changes.panes {
                if let Some(live) = slots.get_mut(&change.key).and_then(|slot| slot.live.as_mut()) {
                    live.brief_revision = change.revision;
                    if change.with_next_read {
                        live.briefed = false;
                    }
                    role_files.extend(change.role_file);
                }
            }
        }
        for file in role_files.iter().filter(|file| file.path.is_file()) {
            warn_err("rewrite_role_file", crate::launch_files::write_file(&file.path, &file.contents));
        }
        if !changes.noted.is_empty() {
            self.wake.notify_one();
            for project in &changes.noted {
                self.touched(project);
            }
        }
    }

    /// A task may only use an effective role that its member holds.
    fn role_in(&self, member: &Member, key: Option<PaneKey>) -> MemberRole {
        let member_eff = member.role.effective();
        key.and_then(|key| key.task)
            .and_then(|task| self.board.ledger().task(task).ok().flatten())
            .and_then(|task| task.route.map(|route| route.role.effective()))
            .filter(|role| member.roles.iter().any(|held| held.effective() == *role))
            .unwrap_or(member_eff)
    }

    /// What `member`'s harness runs on ([`RunsOn`]).
    fn runs_on(&self, member: &Member) -> RunsOn {
        RunsOn::of(&self.harnesses, member.into())
    }

    /// `member` as `key`'s terminal is started: a task begun goes on in its conversation, on the
    /// harness, model and effort that was last started on, whatever its member was changed to
    /// since. The person's own arguments go along on their own harness alone, and what they pick
    /// there is the member's, not the task's. None go along where they name a conversation: a
    /// terminal started with such has none the board knows, so these were given since, and would
    /// take the task to another one.
    fn member_at(&self, member: &Member, key: PaneKey) -> Member {
        let begun = key.task.and_then(|_| self.board.ledger().conversation_active(member.id, key.task).ok().flatten());
        let Some(on) = begun else { return member.clone() };
        let at = self.member_on(member, &on.harness, on.launched.map(|last| (last.model, last.effort)));
        // No arguments name none: the harness is asked only of some, as this is read on every call.
        if at.args.is_empty() || !self.member_names_a_conversation(&at) {
            return at;
        }
        let runs = self.runs_on(&at);
        Member { model: runs.model, model_name: runs.model_name, effort: runs.effort, args: Vec::new(), ..at }
    }

    /// `key`'s member as its terminal runs: a task's live one on what it was started on, else as it
    /// is started ([`Self::member_at`]). Never with `slots()` held.
    fn member_running(&self, key: PaneKey) -> Option<Member> {
        let member = self.board.ledger().member(key.member).ok().flatten()?;
        let live =
            key.task.and_then(|_| self.slots().get(&key).and_then(|slot| Some(slot.live.as_ref()?.started_on.clone())));
        Some(match live {
            Some((harness, runs)) => self.member_on(&member, &harness, Some((runs.model, runs.effort))),
            None => self.member_at(&member, key),
        })
    }

    /// `member` on `harness`, and on the model and effort `began_on` where they are known.
    fn member_on(&self, member: &Member, harness: &str, began_on: Option<(Option<String>, Option<String>)>) -> Member {
        let own = self.runs_on(member);
        let same_harness = harness == member.harness;
        let (model, effort) = match began_on {
            Some(on) => on,
            None if same_harness => return member.clone(),
            None => (None, None),
        };
        if same_harness && model == own.model && effort == own.effort {
            return member.clone();
        }
        Member {
            harness: harness.to_owned(),
            model_name: own.model_name.filter(|_| same_harness && model == own.model),
            model,
            effort,
            args: if same_harness { own.args } else { Vec::new() },
            ..member.clone()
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

    /// A member's model and effort, checked as its harness lists them: against the read the
    /// pick was made from while it is kept, else against a new read; what its launch passes,
    /// its effort, and the model's listed name. None of them is the harness's own. A harness
    /// this host reads no list of keeps what it is given, as it is. `was`: the member's own,
    /// kept as it is when it is picked again unchanged (its list may not be readable now, or may
    /// no longer list it), with no read of the list at all.
    fn checked(
        &self,
        harness: &str,
        model: Option<&str>,
        effort: Option<&str>,
        read: Option<&str>,
        was: Option<&Member>,
        prefetched: Option<&cf_proto::ModelListing>,
    ) -> Result<CheckedRuns, BoardError> {
        if let Some(kept) = was.and_then(|was| self.runs_unchanged(was, harness, model, effort)) {
            return Ok(kept);
        }
        let Some(model) = model else {
            if let Some(effort) = effort {
                return Err(refused(format!("an effort ({effort}) is a model's: name the model too")));
            }
            return Ok((None, None, None));
        };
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

    /// What `was` runs on, where `harness`, `model` and `effort` say just that (the model by its
    /// listed name or by what its launch passes; none where it runs on its harness's own): kept
    /// as it is, never checked against a read of the list. As it runs: a model or an effort its
    /// own arguments name is its own too.
    fn runs_unchanged(
        &self,
        was: &Member,
        harness: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Option<CheckedRuns> {
        if was.harness != harness {
            return None;
        }
        let runs = self.runs_on(was);
        let named = runs.model_name.as_deref().or(runs.model.as_deref());
        let same_model = match model {
            Some(model) => named == Some(model) || runs.model.as_deref() == Some(model),
            None => runs.model.is_none(),
        };
        (same_model && runs.effort.as_deref() == effort).then_some((runs.model, runs.effort, runs.model_name))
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
        let member_needs_read = |member: &&cf_proto::board::MemberSpec| {
            needs_read(&member.harness, member.model.as_deref(), member.read.as_deref())
        };
        let harness_of = |member: &cf_proto::board::MemberSpec| member.harness.clone();
        match call {
            BoardCall::ProjectStart { members, .. } | BoardCall::MembersAdd { members } => {
                needed.extend(members.iter().filter(|member| member_needs_read(member)).map(harness_of));
            }
            BoardCall::DefaultTeamSet { .. } | BoardCall::TeamApplyDefault { .. } => {
                let members = self.default_members_to_check(caller, project, call);
                needed.extend(members.iter().filter(|member| member_needs_read(member)).map(harness_of));
            }
            BoardCall::MemberAdd { harness, model, read, .. }
                if needs_read(harness, model.as_deref(), read.as_deref()) =>
            {
                needed.push(harness.clone());
            }
            BoardCall::MemberChange { name, harness, model, effort, read, .. }
            | BoardCall::MemberSwitch { name, harness, model, effort, read, .. }
                if needs_read(harness, model.as_deref(), read.as_deref()) =>
            {
                // Not read onto what it runs on now (a new session): kept as it is ([`Self::checked`]).
                let was = self
                    .project_for(caller, project)
                    .ok()
                    .and_then(|p| self.board.ledger().member_by_name(p.id, name).ok().flatten());
                let unchanged = was.is_some_and(|was| {
                    self.runs_unchanged(&was, harness, model.as_deref(), effort.as_deref()).is_some()
                });
                if !unchanged {
                    needed.push(harness.clone());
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
    fn known_harness(&self, harness: &str) -> Result<&Arc<dyn Harness>, BoardError> {
        if let Some(known) = self.harnesses.get(harness) {
            return Ok(known);
        }
        let mut known: Vec<&str> = self.harnesses.keys().copied().collect();
        known.sort_unstable();
        Err(refused(format!("no harness is named {harness:?}; this host knows: {}", known.join(", "))))
    }

    /// Designers need native generation on their harness. Name the choices on this host.
    fn harness_fits_role(&self, harness: &str, role: MemberRole) -> Result<(), BoardError> {
        let (article, output, generates): (_, _, fn(cf_harness::HarnessCapabilities) -> bool) = match role {
            MemberRole::Designer => ("an", "images", |cap| cap.can_generate_images),
            MemberRole::Video => ("a", "videos", |cap| cap.can_generate_videos),
            _ => return Ok(()),
        };
        let asked = self.known_harness(harness)?.meta();
        if generates(asked.capabilities) {
            return Ok(());
        }
        let metas = self.harnesses.values().map(|one| one.meta());
        let mut fit: Vec<&str> =
            metas.filter(|meta| generates(meta.capabilities)).map(|meta| meta.display_name).collect();
        fit.sort_unstable();
        let choices = match fit.as_slice() {
            [] => format!("no harness on this host generates {output}"),
            [only] => format!("choose {only}"),
            [others @ .., last] => format!("choose {} or {last}", others.join(", ")),
        };
        Err(refused(format!(
            "{article} {} runs only on a harness that generates {output} itself, and {} does not: {choices}",
            role.name(),
            asked.display_name
        )))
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

    fn pane_program(&self, pane_id: &str) -> Option<cf_process::tree::Root> {
        self.programs().known.iter().find(|p| p.pane_id == pane_id).map(|p| p.program.clone())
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

    /// Everything a member's terminal started is seen to be gone: its program holds nobody, and
    /// nothing writes the copy of the person's settings it ran on any more.
    fn forget_program(&self, pane_id: &str) {
        self.input_owner.forget(pane_id);
        let mut programs = self.programs();
        programs.known.retain(|known| known.pane_id != pane_id);
        programs.unknown.retain(|(_, id)| id != pane_id);
        programs.settings_copies.remove(pane_id);
    }

    /// Deletes the copy of the person's settings `pane_id` ran on, ended and not seen to be gone:
    /// once more when it is ([`Self::forget_program`]), as it may be written again until then.
    fn delete_settings_copy(&self, pane_id: &str) {
        if let Some(copy) = self.programs().settings_copies.get(pane_id) {
            copy.delete();
        }
    }

    /// Milliseconds since this host began (monotonic): what the telling of panes counts its time
    /// by. Never a time of day: that is the board clock's ([`Board::now`]).
    fn uptime_ms(&self) -> UptimeMs {
        self.uptime_at(Instant::now())
    }

    /// `at` as milliseconds since this host began.
    fn uptime_at(&self, at: Instant) -> UptimeMs {
        let since = at.saturating_duration_since(self.began);
        UptimeMs::from_raw(u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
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

    /// What the terminal `key` runs reports, as the board takes it ([`LivePane::taken`]), when
    /// `pane_id` is the pane it runs; as reported when it is not.
    fn taken(
        &self,
        key: PaneKey,
        pane_id: &str,
        root: Option<cf_proto::Osc7501Record>,
    ) -> Option<cf_proto::Osc7501Record> {
        let root = root?;
        let slots = self.slots();
        let live = slots.get(&key).and_then(|slot| slot.live.as_ref()).filter(|live| live.pane_id == pane_id);
        Some(match live {
            Some(live) => live.taken(root),
            None => root,
        })
    }

    /// What the terminal `key` runs reports, as its watcher hears it ([`LivePane::hear`]), when
    /// `pane_id` is the pane it runs; as reported when it is not.
    fn hear(
        &self,
        key: PaneKey,
        pane_id: &str,
        root: Option<cf_proto::Osc7501Record>,
    ) -> Option<cf_proto::Osc7501Record> {
        let mut slots = self.slots();
        match slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| live.pane_id == pane_id) {
            Some(live) => live.hear(root),
            None => root,
        }
    }

    fn is_working(&self, key: PaneKey) -> bool {
        self.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some_and(|live| live.telling.is_working())
    }

    /// The terminal a member's call comes from: the Chief's or a Counsel's own; for a member that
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

    /// A member's terminals as the board has them now, oldest task first: the Chief's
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
        let open = self.board.ledger().open_task_ids_of(member.id).unwrap_or_default();
        if open.is_empty() {
            return vec![PaneKey::own(member.id)];
        }
        open.into_iter().map(|task| PaneKey { member: member.id, task: Some(task) }).collect()
    }

    fn announce(&self, member_id: i64) {
        if let Some(project) = self.project_of_member(member_id) {
            self.touched(&project);
        }
    }

    /// A terminal of `member_id` seen ended while the board still settles what it ended on (its
    /// exit held for a review): shown to the board's
    /// watchers at once, as [`Self::announce`] would, but waking no delivery pass, which must not
    /// act on that end before it is settled.
    fn announce_ended(&self, member_id: i64) {
        if let Some(project) = self.project_of_member(member_id) {
            let inbox_changed = self.record_inbox_for_you(project.id);
            self.tell_watchers(&project, inbox_changed);
        }
    }

    fn project_of_member(&self, member_id: i64) -> Option<Project> {
        let ledger = self.board.ledger();
        let member = ledger.member(member_id).ok().flatten()?;
        ledger.project(member.project_id).ok().flatten()
    }

    /// The live terminal of `key` left the session written down for it for `session`, another
    /// of the same harness (`/clear`, `/new`, `/resume`, `/fork` in it): what the board knew of
    /// the session it left is forgotten. Its harness's own role text comes with every session it
    /// begins; where it does not, or where the brief it was launched with is no longer the brief
    /// as it is now, the new session is briefed with its next read (and one not briefed yet
    /// stays so). Its reply cursor is of the session left: the new one's record is read from its
    /// start. What it was told in the session left is forgotten, and the screen
    /// the command that began the new one was taken for is closed ([`Telling::session_switched`]):
    /// the caller wakes the delivery loop. A turn under way (a harness that names the session as
    /// a turn begins, or a call in the middle of one) keeps its start, and is the new session's
    /// use. Never with the ledger in use.
    fn drops_role_when_compacted(&self, harness: &str) -> bool {
        self.harnesses.get(harness).is_some_and(|harness| harness.drops_role_when_compacted())
    }

    fn on_session_switched(&self, key: PaneKey, session: &str) {
        self.on_session_switched_keeping(key, session, None);
    }

    fn on_session_switched_keeping(&self, key: PaneKey, session: &str, proved: Option<(&str, u64, Option<u64>)>) {
        let mut slots = self.slots();
        let Some(slot) = slots.get_mut(&key) else { return };
        let Some(live) = slot.live.as_mut() else { return };
        live.cancel_first_line();
        match proved {
            Some((pane_id, proved_at, conn_id)) if live.pane_id == pane_id => {
                let conn_still_live = conn_id.is_none_or(|id| {
                    live.link
                        .as_ref()
                        .is_some_and(|link| link.ready() && link.conn.as_ref().is_some_and(|c| c.id == id))
                });
                if conn_still_live {
                    live.telling.session_switched_keeping_proof(session, proved_at);
                    live.proof_conn = live.telling.thread_fresh().then_some(conn_id).flatten();
                } else {
                    live.telling.session_switched(session);
                    live.proof_conn = None;
                }
            }
            _ => {
                live.telling.session_switched(session);
                live.proof_conn = None;
            }
        }
        // One that began before this terminal did was not begun in it (Codex's `/resume`): where
        // its harness sends a conversation the role text it began with, it is taken up as one a
        // launch takes up is, and given the brief with its first read.
        live.began_elsewhere = self.harnesses.get(live.started_on.0.as_str()).is_some_and(|harness| {
            harness.keeps_first_role_when_taken_up()
                && harness.session_began_ms(session).is_some_and(|began| began < live.launched_at_ms.as_u64())
        });
        if std::mem::take(&mut live.hook_session.not_in_record) {
            // A hook said so as it began: what it was told since stands, now with its name.
            slot.last_team_told = live.team_told.clone().map(|roster| (session.to_owned(), roster));
        } else {
            live.begin_untold();
            slot.last_team_told = None;
        }
        live.last_seen_reply = None;
        live.said_with_its_report = false;
        // A switch first heard in the middle of a turn (Devin's log as a turn begins, a call
        // in the middle of one): that turn is the new session's use.
        live.session_used = live.telling.in_turn();
        live.took_up = None;
        if !live.telling.in_turn() {
            live.turn_began_ms = None;
        }
    }
}
