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
use cf_base::time::{Clock as _, SystemClock};
use cf_engine::{text, Board, BoardError, Caller, GaveUp, Hold, Step, Telling, Trouble, Way};
use cf_harness::{Conversation, DeliveryDoor, Harness, LastReply, McpServer, MemberLaunch, Named};
use cf_ledger::{Ledger, Member, Party, Project};
use cf_panes::{PaneConfig, PaneEvent, PaneHandle};
use cf_proto::board::{parse_label, HarnessView};
use cf_proto::{BoardCall, BoardReply, BoardView, MemberRole, MemberView, ProgramState, TerminalView};
use tokio::sync::{broadcast, Notify};
use uuid::Uuid;

use crate::registry::PaneRegistry;
use crate::said;

mod input_owner;
mod recovery;
use input_owner::PaneInputOwner;
use recovery::{said_line, Identities, SeenTo};

/// How long a harness's own command for handing a message in is waited for. One that hangs
/// must not hold up the telling of anyone else.
const COMMAND_LIMIT: Duration = Duration::from_secs(5);
/// How often the board looks at what there is to tell. An Enter follows its line by this
/// much at the latest.
const TICK: Duration = Duration::from_millis(100);
/// How many times in a row a member's harness may end with nothing read before the board
/// stops starting it: at start, or after a turn in which it did not read. Each start may be
/// a paid turn of a model.
const START_TRIES: u32 = 2;
/// Why a member is down when its harness never got as far as idle. Where to look is added
/// for whoever reads it: the person can look at its last screen, a member's agent cannot.
const ENDED_AS_IT_STARTED: &str = "its harness ended as it started";
/// How long an accept waits for the member's turn to end. A member reports its task from inside
/// its turn, so whoever accepts at once arrives a moment before that turn is over.
const ACCEPT_WAIT: Duration = Duration::from_secs(30);

/// Whether a call only looks. A call that only looks changes nothing on the board and announces
/// nothing (a history told copies what was said first: `crate::said`).
fn only_looks(call: &BoardCall) -> bool {
    matches!(
        call,
        BoardCall::Show
            | BoardCall::ProjectList
            | BoardCall::Harnesses
            | BoardCall::SuggestedTeam
            | BoardCall::Models { .. }
            | BoardCall::TaskShow { .. }
            | BoardCall::ForYou
            | BoardCall::Started
            | BoardCall::Log
            | BoardCall::History { .. }
            | BoardCall::RoleBrief
    )
}

/// Whether a call is a pure SQLite board mutation (no pane spawn/kill I/O) so its
/// `operation_receipts` row can commit inside the exact same SQLite transaction (`ARCH-08`).
fn is_pure_ledger_mutation(call: &BoardCall) -> bool {
    matches!(
        call,
        BoardCall::ProjectAdd { .. }
            | BoardCall::ProjectRename { .. }
            | BoardCall::ProjectDescribe { .. }
            | BoardCall::MemberChange { .. }
            | BoardCall::MemberTier { .. }
            | BoardCall::MemberRole { .. }
            | BoardCall::MemberBackup { .. }
            | BoardCall::MemberAdd { .. }
            | BoardCall::MemberHands { .. }
            | BoardCall::Say { .. }
            | BoardCall::TaskNew { .. }
            | BoardCall::FeatureOpen { .. }
            | BoardCall::TaskAssign { .. }
            | BoardCall::TaskRework { .. }
            | BoardCall::TaskCheck { .. }
            | BoardCall::TaskFinish { .. }
            | BoardCall::Inbox
            | BoardCall::Ask { .. }
            | BoardCall::Answer { .. }
    )
}

/// Stable scope key for caller-scoped `op_id` receipts (`ARCH-08`).
fn caller_scope(caller: &Caller) -> String {
    match caller {
        Caller::Person => "person".to_owned(),
        Caller::Member(member) => match member.scope {
            Some(task_id) => format!("m:{}:t:{task_id}", member.id),
            None => format!("m:{}", member.id),
        },
    }
}

/// SHA-256 hex digest of `(project, call)` so reusing an `op_id` for a different request is refused.
fn request_digest(project: Option<&str>, call: &BoardCall) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    let mut hasher = Sha256::new();
    if let Ok(bytes) = serde_json::to_vec(&(project, call)) {
        hasher.update(bytes);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Outcome of a two-phase stop-confirmed backup failover attempt (`ARCH-03`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailoverOutcome {
    /// Previous terminal was confirmed stopped and the task was assigned to the backup.
    Moved,
    /// Previous terminal could not be confirmed stopped; handoff kept pending and notice emitted.
    Blocked,
    /// Task/member is not eligible for backup failover (no backup, stopped, named task, etc.).
    NotEligible,
}

/// Logs a non-fatal board/ledger/filesystem side-effect error instead of swallowing it silently (`ARCH-10`).
fn warn_err<T, E: std::fmt::Display>(op: &'static str, res: Result<T, E>) {
    if let Err(err) = res {
        tracing::warn!(op, error = %err, "board side-effect failed");
    }
}

/// The exit code of a host a test stopped at a step of a change (`BoardConfig::crash_at`).
#[cfg(any(test, feature = "fault-inject"))]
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
    #[cfg(any(test, feature = "fault-inject"))]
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
    /// Whether the agent has read its inbox in this pane. With its first read it is told
    /// the task its member holds, as it stands; and a pane that ends with nothing read did not
    /// do what it was started for.
    has_read: bool,
    /// What it was started on: the member's harness, and what that runs on, at that moment.
    /// A member changed since runs this until its next start.
    started_on: (String, RunsOn),
    /// Whether this terminal's harness has the `cf-board` MCP server attached, selecting the
    /// MCP-aware inbox pointer (`ARCH-19`).
    supports_mcp: bool,
    /// How its harness hands over the agent's last reply as a turn ends, when it has a way.
    last_reply: Option<LastReply>,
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
    /// When the turn it is in, or was last in, began, by the time of day: what the agent
    /// said counts for a turn only when it was left since that turn began. Whether a turn
    /// is under way is the telling's to know (`Telling::in_turn`): it begins when work is
    /// reported after idle, done or nothing, and a question in the middle of it is the
    /// same turn.
    turn_began_ms: Option<u64>,
    /// What was done, as this terminal was started, about what the member's terminals before
    /// it left running; said on the member's line while this one runs.
    left: Option<String>,
    /// What of that was asked to end and is gone, each by its program's name and number:
    /// told to the agent with its first read in this terminal.
    ended_at_start: Vec<String>,
    /// The rest of what was said of it.
    others_at_start: Vec<String>,
}

/// Single brief retry window when a harness flushes its transcript record slightly after
/// reporting OSC 7501 turn-end (`ARCH-14`), replacing the old 15×100ms polling loop.
const RECORD_FLUSH_WAIT: Duration = Duration::from_millis(300);
/// What a coordinator said is copied as its turn ends, and once more this much later: a harness
/// may write the turn's last words to its record after it says the turn ended.
const SAID_COPY_AGAIN: Duration = Duration::from_secs(3);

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
        },
    )
}
/// Cursor of the last `Who::Agent` entry already seen in a terminal's transcript record
/// (`(agent_entry_count, at_ms, fnv1a_text_hash)`), preventing stale earlier-turn replies.
type ReplyCursor = (usize, Option<u64>, u64);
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
const NEW_CONVERSATION: &str = "its conversation could not be taken up; it was started on a new one";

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

/// Why a member cannot go on, from its provider's refusal, in the board's words (when a limit
/// resets, where its record says), and what its harness wrote of it, masked.
struct Refused {
    reason: String,
    said: String,
}

impl Refused {
    fn of(refusal: &cf_harness::record::Refusal, now_ms: u64) -> Self {
        let reason = match refusal.refused {
            cf_harness::record::Refused::Quota => match refusal.resets_at_ms.filter(|at| *at > now_ms) {
                Some(at) => {
                    let minutes = (at - now_ms).div_ceil(60_000);
                    format!("its quota ran out, and resets in about {} h {} min", minutes / 60, minutes % 60)
                }
                None => "its quota ran out".to_owned(),
            },
            cf_harness::record::Refused::Credits => "its account is out of credit".to_owned(),
        };
        Self { reason, said: cf_harness::models::masked(&refusal.said) }
    }

    /// Both, on one line, for a task moved to a backup.
    fn why(&self) -> String {
        format!("{}: {}", self.reason, self.said)
    }
}

/// How long a harness may wait to be signed in before its member is taken not to be able to
/// run its task: agy asks to sign in for a moment as it starts, and gets over it by itself.
const SIGN_IN_STANDS: Duration = Duration::from_secs(4);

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

impl BoardRuntime {
    pub fn open(
        cfg: BoardConfig,
        socket_path: &Path,
        panes: Arc<PaneRegistry>,
        rt: tokio::runtime::Handle,
    ) -> Result<Arc<Self>, BoardError> {
        let ledger = Ledger::open(&cfg.ledger_path)?;
        #[cfg_attr(not(any(test, feature = "fault-inject")), allow(unused_mut))]
        let mut board = Board::new(ledger, Arc::new(SystemClock));
        #[cfg(any(test, feature = "fault-inject"))]
        if let Some(at) = cfg.crash_at.clone() {
            // At once, with nothing run on the way out: a change not yet kept is not kept.
            board = board.stopping_at(Arc::new(move |step| {
                if step == at {
                    std::process::exit(CRASHED);
                }
            }));
        }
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
            began: Instant::now(),
            models: crate::models::ModelReads::new(),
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
                runtime.slots().entry(PaneKey::own(member_id)).or_default().start_error =
                    Some(format!("its Switch could not be done: {why}"));
            }
        }
        // What the coordinators said while no host ran, or before this build copied it, is
        // copied now, while their records are there.
        let mut all = Vec::new();
        for project in runtime.board.ledger().projects()? {
            for member in runtime.board.ledger().members(project.id)? {
                if member.role.coordinates() {
                    all.extend(runtime.said_conversations(member.id));
                }
            }
        }
        runtime.copy_said_soon(all);
        // What the host that ended had under way is kept: a Switch asked before the member is
        // started again tells of the turn that was cut. A start uses it up.
        Ok(runtime)
    }

    /// A coordinator's conversations whose said lines the board copies: the earlier ones and
    /// the one it is in, each by its harness's own name for it (one never named has no record
    /// to copy).
    fn said_conversations(&self, member_id: i64) -> Vec<said::Conversation> {
        let ledger = self.board.ledger();
        let mut all: Vec<said::Conversation> = ledger
            .earlier_conversations(member_id)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|one| Some(said::Conversation { member_id, harness: one.harness, name: one.name? }))
            .collect();
        if let Ok(Some((harness, name))) = ledger.conversation_of(member_id, None) {
            all.push(said::Conversation { member_id, harness, name });
        }
        all.dedup();
        all
    }

    /// Copies what was said in each of `conversations` into the store, from each harness's own
    /// record ([`said::copy`]). It reads files, so never with the board's turn held: a history
    /// told (a call that only looks) copies first, and so do a turn's end and a Switch, after.
    fn copy_said(&self, conversations: &[said::Conversation]) {
        let Some(folders) = crate::history::Folders::of(&self.cfg.env) else {
            return;
        };
        let ledger = self.board.ledger();
        for one in conversations {
            // Only a Chief's or a lead's: a member that takes tasks has no history.
            let Ok(Some(member)) = ledger.member(one.member_id) else { continue };
            if !member.role.coordinates() {
                continue;
            }
            let Ok(Some(project)) = ledger.project(member.project_id) else { continue };
            let cwd =
                cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
            let harness = self.harnesses.get(one.harness.as_str()).cloned();
            let launch_dir = self.launch_dir(&project, &member, PaneKey::own(member.id));
            warn_err(
                "said_copy",
                said::copy(
                    ledger,
                    harness.as_deref(),
                    &folders.place(&cwd, Some(&launch_dir)),
                    one,
                    SystemClock.now_ms(),
                ),
            );
        }
    }

    /// [`BoardRuntime::copy_said`] off the board's own work: now, and once more a little later.
    fn copy_said_soon(self: &Arc<Self>, conversations: Vec<said::Conversation>) {
        if conversations.is_empty() {
            return;
        }
        let runtime = Arc::clone(self);
        self.rt.spawn(async move {
            for wait in [Duration::ZERO, SAID_COPY_AGAIN] {
                tokio::time::sleep(wait).await;
                let (runtime, conversations) = (Arc::clone(&runtime), conversations.clone());
                let _ = tokio::task::spawn_blocking(move || runtime.copy_said(&conversations)).await;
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
            let now = SystemClock.now_ms();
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
            self.copy_said(&[said::Conversation { member_id: member.id, harness: harness_id.to_owned(), name }]);
        }
    }

    /// A project as it is shown to `caller`, with whether it is paused.
    fn project_shown(&self, project: &Project, caller: &Caller) -> cf_proto::board::ProjectView {
        let mut shown = Board::project_view(project, caller);
        shown.paused = self.is_paused(project.id);
        shown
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
        if !member.role.coordinates() {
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
        if !used.at_ms.is_some_and(|at| at > launched.at_ms) {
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
            "on {}, the model picked in its terminal (its harness's own /model), kept at this reopen",
            RunsOn { model: Some(used.model.clone()), model_name: Some(used.model), effort, args: Vec::new() }
                .words(&member.harness)
        ));
        Some(changed)
    }

    /// The roles a project's team members hold, each once.
    fn roles_held(&self, project_id: i64) -> Vec<MemberRole> {
        // Each role a member holds: one of several roles counts as the role of a member alone.
        let mut held: Vec<MemberRole> = self
            .board
            .ledger()
            .members(project_id)
            .unwrap_or_default()
            .iter()
            .flat_map(|member| if member.roles.is_empty() { vec![member.role] } else { member.roles.clone() })
            .collect();
        held.sort_by_key(|role| role.word());
        held.dedup();
        held
    }

    /// The role a terminal of `member`'s works in: a task's terminal, the role the task was
    /// given by (routed or explicit `--to <name> --role <role>`, `ARCH-21`), where the member
    /// holds it or is a backup, which works a task moved to it as its member would; else its role.
    fn role_in(&self, member: &Member, key: Option<PaneKey>) -> MemberRole {
        key.and_then(|key| key.task)
            .and_then(|task| self.board.ledger().task(task).ok().flatten())
            .and_then(|task| task.route.map(|route| route.role).or(task.named_role))
            .filter(|role| member.roles.contains(role) || member.backup_of.is_some())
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
            let wall = i64::try_from(SystemClock.now_ms()).unwrap_or(i64::MAX);
            crate::models::run(env, read, wall)
        })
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
                    if needs_read(&m.harness, m.model.as_deref(), m.read.as_deref()) {
                        needed.push(m.harness.clone());
                    }
                }
            }
            BoardCall::MemberAdd { harness, model, read, .. }
            | BoardCall::MemberBackup { harness, model, read, .. }
            | BoardCall::MemberSwitch { harness, model, read, .. } => {
                if needs_read(harness, model.as_deref(), read.as_deref()) {
                    needed.push(harness.clone());
                }
            }
            BoardCall::MemberChange { name, harness, model, effort, read, .. }
                if needs_read(harness, model.as_deref(), read.as_deref()) =>
            {
                // Skip probing if the member already runs on this exact model & effort.
                let unchanged = self
                    .project_for(caller, project)
                    .ok()
                    .and_then(|p| self.board.ledger().member_by_name(p.id, name).ok().flatten())
                    .filter(|was| was.harness == *harness)
                    .is_some_and(|was| {
                        let runs = self.runs_on(&was);
                        let named = runs.model_name.as_deref().or(runs.model.as_deref());
                        named == model.as_deref() && runs.effort.as_deref() == effort.as_deref()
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

    /// A folder that can be a project: any folder there is. It is written from the top, or
    /// from the person's home (`~`): a folder named any other way would be looked for in the
    /// place this host happens to run in.
    fn project_folder(&self, dir: &str) -> Result<String, BoardError> {
        let home = self.cfg.env.path("HOME");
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

    fn now_ms(&self) -> u64 {
        u64::try_from(self.began.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn slots(&self) -> std::sync::MutexGuard<'_, HashMap<PaneKey, TerminalSlot>> {
        // A panic while the map was held leaves the map as it was; it is still the truth.
        self.terminals.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Runs the delivery passes for as long as the host lives.
    pub async fn run(self: Arc<Self>, mut shutdown: tokio::sync::watch::Receiver<bool>) {
        loop {
            tokio::select! {
                _ = shutdown.changed() => break,
                _ = self.wake.notified() => {}
                _ = tokio::time::sleep(TICK) => {}
            }
            let me = Arc::clone(&self);
            let _ = tokio::task::spawn_blocking(move || me.deliver()).await;
        }
    }

    // Calls

    fn replay_receipt(&self, scope: &str, op_id: &str, digest: &str) -> Result<Option<BoardReply>, BoardError> {
        let Some(receipt) = self.board.ledger().operation_receipt_get(scope, op_id)? else {
            return Ok(None);
        };
        if receipt.request_digest != digest {
            return Err(refused(format!("op_id {op_id:?} was already used for a different request")));
        }
        let reply: BoardReply = serde_json::from_str(&receipt.reply_json)
            .map_err(|e| BoardError::Refused(format!("corrupt operation receipt for {op_id:?}: {e}")))?;
        Ok(Some(reply))
    }

    pub fn handle(
        self: &Arc<Self>,
        pass: Option<&str>,
        project: Option<&str>,
        session: Option<&str>,
        op_id: Option<&str>,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        let caller = self.board.caller(pass)?;
        let looks = only_looks(&call);
        let receipt_key = (!looks)
            .then(|| op_id.filter(|id| !id.is_empty()))
            .flatten()
            .map(|id| (caller_scope(&caller), id.to_owned(), request_digest(project, &call)));
        // Fast-path replay before any pre-turn checks (e.g. a retried `TaskAccept` whose task
        // is already finished).
        if let Some((scope, id, digest)) = &receipt_key {
            if let Some(reply) = self.replay_receipt(scope, id, digest)? {
                return Ok(reply);
            }
        }
        // Probe harness model lists OUTSIDE `self.turn` so slow subprocesses never stall the board.
        let prefetched = self.prefetch_models(&caller, project, &call);
        if let BoardCall::TaskAccept { task_id, .. } = &call {
            // Whether the caller may accept this task at all comes first: one who may not is
            // told so at once. Then the member's turn is waited for, before the board's own
            // turn is taken: a member that is finishing its turn makes board calls of its own.
            let named = project.map(str::to_owned);
            let in_project = self.project_for(&caller, named.as_deref())?;
            let task = self.board.may_accept(&caller, &in_project, Self::task_id(task_id)?)?;
            self.wait_for_the_terminal_to_rest(self.key_of_task(&task), task_id)?;
        }
        // One change at a time. A call that only looks waits for nobody.
        let _turn = (!looks).then(|| self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        // Re-check receipt under `self.turn` in case two retries with the same `op_id` raced.
        if let Some((scope, id, digest)) = &receipt_key {
            if let Some(reply) = self.replay_receipt(scope, id, digest)? {
                return Ok(reply);
            }
        }
        if let (Caller::Member(member), false) = (&caller, looks) {
            // A member's call that changes something comes from that member's terminal (for a
            // member that takes tasks, the terminal of the task it calls from). One that waited
            // for the board's turn while its terminal was ended (its task was accepted, the
            // person stopped it) is not carried out for a terminal that is gone: a read done
            // then marked as read what nobody read.
            let has_terminal = self.slots().get(&self.key_of_caller(member)).is_some_and(|slot| slot.live.is_some());
            if !has_terminal {
                return Err(BoardError::Refused(format!(
                    "{}'s terminal is gone: what was asked from it is not carried out",
                    member.name
                )));
            }
        }
        if let (Caller::Member(member), Some(session)) = (&caller, session) {
            // The agent's own call says what its harness calls its session. Where that is
            // the name its conversation is taken up by (Codex), it is written down as it is
            // heard: kept in the store, for a host that comes after this one.
            let key = self.key_of_caller(member);
            let to_keep = self.slots().get_mut(&key).and_then(|slot| slot.live.as_mut()).and_then(|live| {
                live.telling.session(session);
                live.named_by_the_agent.clone().map(|named| (named, live.started_on.1.clone()))
            });
            if let Some(((of_task, harness), runs)) = to_keep {
                let ledger = self.board.ledger();
                let now = SystemClock.now_ms();
                let written = ledger.conversation_of(member.id, of_task).ok().flatten();
                let began_at_ms = ledger.conversation_began(member.id, of_task).ok().flatten();
                warn_err(
                    "agent_conversation_set",
                    ledger.atomic(|| -> Result<(), cf_ledger::LedgerError> {
                        keep_the_conversation_left(
                            ledger,
                            member,
                            key,
                            (&harness, session),
                            written,
                            began_at_ms,
                            (runs.model.as_deref(), runs.effort.as_deref()),
                            now,
                        )?;
                        ledger.conversation_set(member.id, of_task, &harness, session, now)?;
                        ledger.conversation_launched(
                            member.id,
                            of_task,
                            runs.model.as_deref(),
                            runs.effort.as_deref(),
                            now,
                        )
                    }),
                );
            }
        }
        let pure_ledger = is_pure_ledger_mutation(&call);
        let task_given_step = matches!(
            &call,
            BoardCall::TaskNew { assignee: Some(_), tier: None, .. }
                | BoardCall::TaskNew { assignee: None, tier: Some(_), .. }
                | BoardCall::TaskNew { assignee: None, tier: None, role: Some(MemberRole::Designer), .. }
        );
        let execute = || -> Result<BoardReply, BoardError> {
            match call {
                BoardCall::ProjectAdd { dir, name } => {
                    let dir = self.project_folder(&dir)?;
                    let project = self.board.project_add(&caller, &dir, name.as_deref())?;
                    self.touched_in_the_list(&project);
                    Ok(BoardReply::Project { project: self.project_shown(&project, &caller) })
                }
                BoardCall::ProjectStart { dir, name, members } => {
                    let dir = self.project_folder(&dir)?;
                    let mut checked = Vec::with_capacity(members.len());
                    let mut model_names = Vec::with_capacity(members.len());
                    for member in members {
                        self.known_harness(&member.harness)?;
                        let (model, effort, model_name) = self
                            .checked(
                                &member.harness,
                                member.model.as_deref(),
                                member.effort.as_deref(),
                                member.read.as_deref(),
                                None,
                                prefetched.get(&member.harness),
                            )
                            .map_err(|why| match why {
                                BoardError::Refused(why) => refused(format!("{}: {why}", member.name)),
                                other => other,
                            })?;
                        model_names.push(model_name);
                        checked.push(cf_proto::board::MemberSpec { model, effort, ..member });
                    }
                    let members = checked;
                    let passes: Vec<String> = members.iter().map(|_| format!("s-{}", Uuid::new_v4())).collect();
                    let (project, added) = self.board.project_start_named(
                        &caller,
                        &dir,
                        name.as_deref(),
                        &members,
                        &passes,
                        &model_names,
                    )?;
                    self.touched_in_the_list(&project);
                    // Its Chief's and its leads' terminals are started now, for the person to
                    // brief them there: nothing has been written to them yet, and a terminal is
                    // otherwise started only for something to read.
                    let mut chief_failed = None;
                    let mut not_started = Vec::new();
                    for coordinator in added.iter().filter(|member| member.role.coordinates()) {
                        self.start_pane(coordinator, PaneKey::own(coordinator.id));
                        let failed = self
                            .slots()
                            .get(&PaneKey::own(coordinator.id))
                            .filter(|slot| slot.live.is_none())
                            .map(|slot| {
                                slot.start_error.clone().unwrap_or_else(|| "its terminal did not come up".to_owned())
                            });
                        match (coordinator.role, failed) {
                            (MemberRole::Chief, failed) => chief_failed = failed,
                            (_, Some(why)) => {
                                not_started.push(cf_proto::board::NotStarted { member: coordinator.name.clone(), why })
                            }
                            (_, None) => {}
                        }
                    }
                    Ok(BoardReply::ProjectStarted {
                        project: self.project_shown(&project, &caller),
                        chief_failed,
                        not_started,
                    })
                }
                BoardCall::ProjectList => Ok(BoardReply::Projects {
                    projects: self
                        .board
                        .ledger()
                        .projects()?
                        .iter()
                        .map(|project| self.project_shown(project, &caller))
                        .collect(),
                }),
                BoardCall::Harnesses => {
                    let mut harnesses: Vec<HarnessView> = self
                        .harnesses
                        .values()
                        .map(|harness| {
                            let meta = harness.meta();
                            HarnessView {
                                id: meta.id.to_owned(),
                                display_name: meta.display_name.to_owned(),
                                installed: find_program(&self.cfg.env, meta.program).is_some(),
                                can_generate_images: meta.capabilities.can_generate_images,
                                supports_mcp: meta.capabilities.supports_mcp,
                            }
                        })
                        .collect();
                    harnesses.sort_by(|a, b| a.id.cmp(&b.id));
                    Ok(BoardReply::Harnesses { harnesses })
                }
                BoardCall::SuggestedTeam => {
                    // Checked against every harness ConsensFlow has an adapter for, as it is
                    // shipped with them; one this host does not run is the window's to skip.
                    let known = cf_harness::all_meta();
                    let team = crate::suggested::suggested_team(&known).map_err(refused)?;
                    Ok(BoardReply::SuggestedTeam { team })
                }
                BoardCall::Models { harness, refresh } => {
                    self.known_harness(&harness)?;
                    let (listing, read) = self.models_of(&harness, refresh);
                    Ok(BoardReply::Models { harness, listing, read })
                }
                other => {
                    let named = project.map(str::to_owned);
                    let project = self.project_for(&caller, named.as_deref())?;
                    if caller == Caller::Person && !looks {
                        // Reset failed_starts ONLY for this project's members (`ARCH-09`).
                        let member_ids: HashSet<i64> =
                            self.board.ledger().members(project.id)?.into_iter().map(|member| member.id).collect();
                        for (key, slot) in self.slots().iter_mut() {
                            if member_ids.contains(&key.member) {
                                slot.failed_starts = 0;
                            }
                        }
                    }
                    let in_the_list = matches!(
                        other,
                        BoardCall::ProjectRename { .. }
                            | BoardCall::ProjectDescribe { .. }
                            | BoardCall::ProjectResume
                            | BoardCall::ProjectClose
                    );
                    let reply = self.in_project(&caller, &project, other, &prefetched)?;
                    if in_the_list {
                        self.touched_in_the_list(&project);
                    } else if !looks {
                        self.touched(&project);
                    }
                    Ok(reply)
                }
            }
        };
        let reply = match (&receipt_key, pure_ledger) {
            (Some((scope, id, digest)), true) => {
                // Commit the mutation AND its operation receipt inside one atomic SQLite tx.
                self.board.ledger().atomic(|| -> Result<BoardReply, BoardError> {
                    let reply = execute()?;
                    let reply_json = serde_json::to_string(&reply)
                        .map_err(|e| BoardError::Refused(format!("failed to serialize receipt: {e}")))?;
                    self.board.ledger().operation_receipt_put(scope, id, digest, &reply_json, SystemClock.now_ms())?;
                    Ok(reply)
                })?
            }
            (Some((scope, id, digest)), false) => {
                let reply = execute()?;
                if let Ok(reply_json) = serde_json::to_string(&reply) {
                    let _ =
                        self.board.ledger().operation_receipt_put(scope, id, digest, &reply_json, SystemClock.now_ms());
                }
                reply
            }
            (None, _) => execute()?,
        };
        if task_given_step {
            self.board.step("a task given, not yet answered");
        }
        Ok(reply)
    }

    fn task_id(text: &str) -> Result<i64, BoardError> {
        parse_label('T', text).ok_or_else(|| BoardError::NotFound(format!("{text:?} does not name a task (T-<n>)")))
    }

    fn in_project(
        self: &Arc<Self>,
        caller: &Caller,
        project: &Project,
        call: BoardCall,
        prefetched: &HashMap<String, cf_proto::ModelListing>,
    ) -> Result<BoardReply, BoardError> {
        let board = &self.board;
        let message =
            |m| -> Result<BoardReply, BoardError> { Ok(BoardReply::Message { message: board.message_view(&m)? }) };
        let task = |t| -> Result<BoardReply, BoardError> { Ok(BoardReply::Task { task: board.task_view(&t)? }) };
        match call {
            BoardCall::ProjectAdd { .. }
            | BoardCall::ProjectStart { .. }
            | BoardCall::ProjectList
            | BoardCall::Harnesses
            | BoardCall::SuggestedTeam
            | BoardCall::Models { .. } => Err(refused("this call is not about one project")),
            BoardCall::ProjectRename { name } => Ok(BoardReply::ProjectRenamed {
                project: self.project_shown(&board.project_rename(caller, project, &name)?, caller),
                was: project.name.clone(),
            }),
            BoardCall::ProjectDescribe { description } => Ok(BoardReply::ProjectDescribed {
                project: self.project_shown(&board.project_describe(caller, project, &description)?, caller),
            }),
            BoardCall::MemberChange { name, harness, model, effort, read, args } => {
                self.known_harness(&harness)?;
                let was = board.ledger().member_by_name(project.id, &name)?;
                if was.as_ref().is_some_and(|was| was.role == MemberRole::Designer) {
                    cf_engine::board::image_designer_runs(&harness, model.as_deref(), effort.as_deref())?;
                }
                // A Chief or a lead goes to another harness by a Switch alone, which hands its
                // work over to the new conversation; a change would leave it with none.
                if let Some(was) = was.as_ref().filter(|was| was.role.coordinates() && was.harness != harness) {
                    return Err(refused(format!(
                        "{} runs on {}: another harness is a Switch, which hands its work over to the new \
                         conversation (cf4 team switch {} --harness {harness} --model …; in the window, Switch)",
                        was.name, was.harness, was.name
                    )));
                }
                let (model, effort, model_name) = self.checked(
                    &harness,
                    model.as_deref(),
                    effort.as_deref(),
                    read.as_deref(),
                    was.as_ref(),
                    prefetched.get(&harness),
                )?;
                let runs = cf_engine::Runs {
                    harness: &harness,
                    model: model.as_deref(),
                    effort: effort.as_deref(),
                    model_name: model_name.as_deref(),
                    args: &args,
                };
                let before = was.as_ref().map(|was| (was.harness.clone(), self.runs_on(was)));
                let member = board.member_change_runs(caller, project, &name, &runs)?;
                // The later of the two acts stands: a Switch that waited is not done, where
                // what the member runs on was changed (a Save of its own hands alone is no
                // such change).
                if before != Some((member.harness.clone(), self.runs_on(&member))) {
                    board.ledger().switch_clear(member.id)?;
                }
                self.change_when_at_rest(&member);
                Ok(BoardReply::MemberChanged { member: self.member_view(&member, true)? })
            }
            BoardCall::History { of, page, find, tools } => {
                let member = match (caller, of) {
                    (Caller::Member(member), None) => member.clone(),
                    (Caller::Member(_), Some(_)) => {
                        return Err(refused("a team member reads its own history: cf4 history"))
                    }
                    (Caller::Person, Some(name)) => board
                        .ledger()
                        .member_by_name(project.id, &name)?
                        .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?,
                    (Caller::Person, None) => return Err(refused("say whose history: cf4 history --of <name>")),
                };
                if !member.role.coordinates() {
                    return Err(refused(format!(
                        "{} takes tasks: only the Chief and the leads are switched, and have a history here",
                        member.name
                    )));
                }
                let who = if member.role == MemberRole::Chief { "the Chief".to_owned() } else { member.name.clone() };
                // Copied first, from whatever of its records is there; told from the copy.
                self.copy_said(&self.said_conversations(member.id));
                let now = board.ledger().conversation_of(member.id, None)?;
                let runs = self.runs_on(&member);
                let current = crate::history::Current {
                    harness: now.as_ref().map_or(member.harness.as_str(), |(harness, _)| harness.as_str()),
                    name: now.as_ref().map(|(_, name)| name.as_str()),
                    model: runs.model_name.as_deref().or(runs.model.as_deref()),
                    effort: runs.effort.as_deref(),
                    began_at_ms: board.ledger().conversation_began(member.id, None)?,
                };
                let told = crate::history::told(
                    &who,
                    member.id,
                    &board.ledger().earlier_conversations(member.id)?,
                    Some(&current),
                    &board.ledger().said_of(member.id)?,
                    &board.ledger().messages_of(project.id)?,
                    &|party| match party {
                        Party::Person => "the person".to_owned(),
                        Party::Board => "the board".to_owned(),
                        party => board.party_name(party).map(|name| format!("@{name}")).unwrap_or_default(),
                    },
                    tools,
                );
                let pages = match find.as_deref() {
                    Some(words) => cf_engine::history::found(&who, &told, words),
                    None => cf_engine::history::pages(&who, &told),
                };
                let at = usize::try_from(page.unwrap_or(1)).unwrap_or(usize::MAX);
                let text = pages.get(at.saturating_sub(1)).cloned().ok_or_else(|| {
                    refused(format!(
                        "{who}'s history has {} page{}",
                        pages.len(),
                        if pages.len() == 1 { "" } else { "s" }
                    ))
                })?;
                Ok(BoardReply::History { text })
            }
            BoardCall::MemberSwitch { name, harness, model, effort, read, now } => {
                self.known_harness(&harness)?;
                let member = board.member_to_switch(caller, project, &name)?;
                let (model, effort, model_name) = self.checked(
                    &harness,
                    model.as_deref(),
                    effort.as_deref(),
                    read.as_deref(),
                    None,
                    prefetched.get(&harness),
                )?;
                let was = self.runs_on(&member);
                let named =
                    |model: &Option<String>, model_name: &Option<String>| model_name.clone().or_else(|| model.clone());
                if harness == member.harness
                    && named(&model, &model_name) == named(&was.model, &was.model_name)
                    && effort == was.effort
                {
                    return Err(refused(format!("{name} runs on {} now", was.words(&member.harness))));
                }
                board.ledger().switch_set(
                    member.id,
                    &cf_ledger::Switch { harness, model, effort, model_name, asked_at_ms: SystemClock.now_ms() },
                )?;
                // The later of the two acts stands: a change that waited for rest is not made.
                let has_terminal = {
                    let mut slots = self.slots();
                    let slot = slots.entry(PaneKey::own(member.id)).or_default();
                    slot.change_at_rest = false;
                    slot.live.is_some()
                };
                if now || !has_terminal {
                    self.switch_member(member.id)?;
                } else {
                    self.wake.notify_one();
                }
                let member = board
                    .ledger()
                    .member(member.id)?
                    .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
                Ok(BoardReply::MemberSwitched { member: self.member_view(&member, true)? })
            }
            BoardCall::MemberTier { name, tier } => Ok(BoardReply::Member {
                member: self.member_view(&board.member_tier(caller, project, &name, tier)?, true)?,
            }),
            BoardCall::MemberRole { name, role, add } => Ok(BoardReply::Member {
                member: self.member_view(&board.member_roles(caller, project, &name, role, add)?, true)?,
            }),
            BoardCall::MemberBackup { of, name, harness, model, effort, read, args } => {
                self.known_harness(&harness)?;
                let (model, effort, model_name) = self.checked(
                    &harness,
                    model.as_deref(),
                    effort.as_deref(),
                    read.as_deref(),
                    None,
                    prefetched.get(&harness),
                )?;
                let pass = format!("s-{}", Uuid::new_v4());
                let runs = cf_engine::Runs {
                    harness: &harness,
                    model: model.as_deref(),
                    effort: effort.as_deref(),
                    model_name: model_name.as_deref(),
                    args: &args,
                };
                let backup = board.member_backup(caller, project, &of, name.as_deref(), &runs, &pass)?;
                Ok(BoardReply::Member { member: self.member_view(&backup, true)? })
            }
            BoardCall::MemberRemove { name } => {
                let backup = board
                    .ledger()
                    .member_by_name(project.id, &name)?
                    .filter(|member| member.backup_of.is_none())
                    .map(|member| board.ledger().backup_of(member.id))
                    .transpose()?
                    .flatten();
                let member = board.member_remove(caller, project, &name)?;
                // What its terminals left on the screen goes with it, and all grants are revoked.
                let now = SystemClock.now_ms();
                for gone in std::iter::once(&member).chain(backup.as_ref()) {
                    warn_err("revoke_member_grants", board.ledger().run_grant_revoke_all_for_member(gone.id, now));
                    self.end_panes_of(gone.id);
                    self.forget_slots_of(gone.id);
                }
                Ok(BoardReply::MemberRemoved { name: member.name, backup: backup.map(|backup| backup.name) })
            }
            BoardCall::MemberAdd { name, role, tier, harness, model, effort, read, args } => {
                self.known_harness(&harness)?;
                let (model, effort, model_name) = self.checked(
                    &harness,
                    model.as_deref(),
                    effort.as_deref(),
                    read.as_deref(),
                    None,
                    prefetched.get(&harness),
                )?;
                let pass = format!("s-{}", Uuid::new_v4());
                let runs = cf_engine::Runs {
                    harness: &harness,
                    model: model.as_deref(),
                    effort: effort.as_deref(),
                    model_name: model_name.as_deref(),
                    args: &args,
                };
                let member = board.member_add_runs(caller, project, &name, role, tier, &runs, &pass)?;
                Ok(BoardReply::Member { member: self.member_view(&member, true)? })
            }
            BoardCall::MemberStop { name } => {
                let member = board.member_to_stop_or_start(caller, project, &name, "stop a team member")?;
                board.ledger().member_set_stopped(member.id, true)?;
                warn_err(
                    "revoke_member_grants_stop",
                    board.ledger().run_grant_revoke_all_for_member(member.id, SystemClock.now_ms()),
                );
                // Its terminals are ended (each task's, for a member that takes tasks), with
                // everything they started. That is the person's doing, and does not count as a
                // harness that ended by itself. Whether all of it is seen to be gone is part of
                // the answer.
                let (_, all_ended) = self.end_panes_of(member.id);
                let member = board.member_to_stop_or_start(caller, project, &name, "stop a team member")?;
                Ok(BoardReply::MemberStopped { member: self.member_view(&member, true)?, all_ended })
            }
            BoardCall::ProjectResume => {
                Board::may_resume_or_close(caller, "resume a project")?;
                self.set_paused(project.id, false);
                // The person's Start for each member that has somewhere to work and that they
                // did not stop: the Chief and the leads, and each task's terminal of a member
                // that takes tasks, each in the project's folder. The Chief first.
                let mut members = board.ledger().members(project.id)?;
                members.sort_by_key(|member| member.role != MemberRole::Chief);
                let (mut started, mut not_started) = (Vec::new(), Vec::new());
                for member in members {
                    if member.stopped || !self.has_place(&member) {
                        continue;
                    }
                    let mut failures = Vec::new();
                    for key in self.keys_of(&member) {
                        if let Some(why) = self.start_by_the_person(&member, key)? {
                            failures.push(why);
                        }
                    }
                    if failures.is_empty() {
                        started.push(member.name);
                    } else {
                        not_started.push(cf_proto::board::NotStarted { member: member.name, why: failures.join("; ") });
                    }
                }
                self.wake.notify_one();
                Ok(BoardReply::ProjectResumed { project: self.project_shown(project, caller), started, not_started })
            }
            BoardCall::ProjectClose => {
                Board::may_resume_or_close(caller, "close a project")?;
                // Paused first: nothing is started again for what is unread while its
                // terminals are being ended.
                self.set_paused(project.id, true);
                let now = SystemClock.now_ms();
                let (mut ended, mut all_ended) = (Vec::new(), true);
                for member in board.ledger().members(project.id)? {
                    warn_err(
                        "revoke_member_grants_close",
                        board.ledger().run_grant_revoke_all_for_member(member.id, now),
                    );
                    // Ended with everything they started, as a Stop ends them; the member is
                    // not marked as stopped, and comes back with the project. Named once,
                    // however many terminals it had.
                    let (had_pane, gone) = self.end_panes_of(member.id);
                    all_ended &= gone;
                    if had_pane {
                        ended.push(member.name);
                    }
                }
                Ok(BoardReply::ProjectClosed { project: self.project_shown(project, caller), ended, all_ended })
            }
            BoardCall::MemberStart { name } => {
                let member = board.member_to_stop_or_start(caller, project, &name, "start a team member")?;
                board.ledger().member_set_stopped(member.id, false)?;
                // Manual start clears any active quota cooldown early (`ARCH-21`).
                warn_err("clear_cooldown", board.clear_cooldown(member.id));
                // It takes what waits in line for it: what was given by its tier while each of
                // the tier was stopped.
                board.member_started(member.id)?;
                let member = board.member_to_stop_or_start(caller, project, &name, "start a team member")?;
                // Started now where it has work to be started for: the Chief's and a lead's own
                // terminal always, each task's of a member that takes tasks. A worker with no
                // task is started when it is given one. What came of it is the answer: a start
                // that failed is not "started".
                let mut failures = Vec::new();
                if self.has_place(&member) {
                    for key in self.keys_of(&member) {
                        if let Some(why) = self.start_by_the_person(&member, key)? {
                            failures.push(why);
                        }
                    }
                }
                let failed = (!failures.is_empty()).then(|| failures.join("; "));
                self.wake.notify_one();
                Ok(BoardReply::MemberStarted { member: self.member_view(&member, true)?, failed })
            }
            BoardCall::MemberHands { name, own_hands } => {
                let member = board.member_hands(caller, project, &name, own_hands)?;
                self.wake.notify_one();
                Ok(BoardReply::MemberHands { member: self.member_view(&member, true)? })
            }
            BoardCall::Show => Ok(BoardReply::Board { board: self.view(project, caller)? }),
            // The session it names was heard above, with the call.
            BoardCall::Started => Ok(BoardReply::Heard),
            BoardCall::Say { to, body, task_id } => {
                let tid = task_id.as_deref().map(Self::task_id).transpose()?;
                message(board.say_about(caller, project, &to, &body, tid)?)
            }
            BoardCall::TaskNew { title, brief, assignee, tier, role, needs } => {
                let need_ids: Vec<i64> =
                    needs.unwrap_or_default().iter().map(|t| Self::task_id(t)).collect::<Result<_, _>>()?;
                match (assignee, tier) {
                    (Some(_), Some(_)) => Err(refused("name a member (--to), or a role and tier (--tier), not both")),
                    // Written and given in one change, optionally selecting one of the member's roles (`ARCH-21`).
                    (Some(member), None) => {
                        let given =
                            board.task_new_given_as(caller, project, &title, &brief, &member, role, &need_ids)?;
                        task(given)
                    }
                    // The board picks the member: one of the role (a worker's with none) and tier.
                    (None, Some(tier)) => {
                        let given = board.task_new_routed_with_needs(
                            caller,
                            project,
                            &title,
                            &brief,
                            role.unwrap_or_default(),
                            tier,
                            &need_ids,
                        )?;
                        task(given)
                    }
                    // The image designer's task has no tier: it goes to the project's one.
                    (None, None) if role == Some(MemberRole::Designer) => {
                        let designer = board
                            .ledger()
                            .members(project.id)?
                            .into_iter()
                            .find(|member| member.role == MemberRole::Designer)
                            .ok_or_else(|| {
                                refused("this project has no image designer: the person adds one, on Codex")
                            })?;
                        let given = board.task_new_given_as(
                            caller,
                            project,
                            &title,
                            &brief,
                            &designer.name,
                            Some(MemberRole::Designer),
                            &need_ids,
                        )?;
                        task(given)
                    }
                    (None, None) => {
                        if role.is_some() {
                            return Err(refused("name the tier too (--tier critical, complex, standard or light)"));
                        }
                        task(board.task_new_with_needs(caller, project, &title, &brief, &need_ids)?)
                    }
                }
            }
            BoardCall::FeatureOpen { title, brief } => task(board.feature_open(caller, project, &title, &brief)?),
            BoardCall::TaskAssign { task_id, member } => {
                task(self.assign(caller, project, Self::task_id(&task_id)?, &member)?)
            }
            BoardCall::TaskShow { task_id: None } => match caller {
                // With none named, a member's own.
                Caller::Member(member) => task(board.task_of(member)?),
                Caller::Person => Err(refused("name the task (T-<n>)")),
            },
            BoardCall::TaskShow { task_id: Some(task_id) } => {
                let id = Self::task_id(&task_id)?;
                let found = board
                    .ledger()
                    .task(id)?
                    .filter(|t| t.project_id == project.id)
                    .ok_or_else(|| BoardError::NotFound(format!("{task_id} is not on this board")))?;
                task(found)
            }
            BoardCall::TaskAccept { task_id } => self.accept(caller, project, Self::task_id(&task_id)?),
            BoardCall::TaskRework { task_id, note } => {
                task(board.rework(caller, project, Self::task_id(&task_id)?, &note)?)
            }
            BoardCall::TaskCheck { task_id, what } => {
                task(board.task_check(caller, project, Self::task_id(&task_id)?, &what)?)
            }
            BoardCall::TaskCancel { task_id, reason } => {
                let id = Self::task_id(&task_id)?;
                let cancelled = board.task_cancel(caller, project, id, reason.as_deref())?;
                warn_err("pending_handoff_clear_cancel", board.ledger().pending_handoff_clear(cancelled.id));
                if let Some(assignee_id) = cancelled.assignee {
                    let is_coordinator =
                        board.ledger().member(assignee_id)?.is_some_and(|member| member.role.coordinates());
                    if !is_coordinator {
                        let now = SystemClock.now_ms();
                        warn_err(
                            "revoke_grant_cancel",
                            board.ledger().run_grant_revoke_for(assignee_id, Some(cancelled.id), now),
                        );
                        let key = PaneKey { member: assignee_id, task: Some(cancelled.id) };
                        self.end_pane(key);
                        self.forget_slot(key);
                    }
                }
                self.wake.notify_one();
                Ok(BoardReply::TaskCancelled { task: board.task_view(&cancelled)? })
            }
            BoardCall::TaskFinish { task_id, result } => {
                let id = task_id.as_deref().map(Self::task_id).transpose()?;
                // An image designer's result: a line for each image file it names, as it is in
                // the project's folder (ConsensFlow 3's).
                let result = match caller {
                    Caller::Member(member) if member.role == MemberRole::Designer => {
                        let lines = crate::images::described(Path::new(&project.dir), &result);
                        if lines.is_empty() {
                            result
                        } else {
                            format!("{result}\n{}", lines.join("\n"))
                        }
                    }
                    _ => result,
                };
                task(board.task_finish(caller, id, &result)?)
            }
            BoardCall::ForYou => {
                let raw = board.for_you(caller, project)?;
                let messages = board.message_views(project.id, &raw)?;
                Ok(BoardReply::ForYou { messages })
            }
            BoardCall::Log => {
                let raw = board.log(caller, project)?;
                let messages = board.message_views(project.id, &raw)?;
                Ok(BoardReply::Log { messages })
            }
            BoardCall::Inbox => {
                // A member is brought one message a turn. One that has read in this turn and
                // asks again is brought nothing more for now, and told how many wait: an
                // agent that reads until nothing is left would have the lot in one turn.
                // Each terminal of a member's reads in its own turn: for a member that takes
                // tasks, the terminal of the task it calls from.
                let key = match caller {
                    Caller::Member(member) => Some(self.key_of_caller(member)),
                    Caller::Person => None,
                };
                let earlier = key.and_then(|key| {
                    self.slots()
                        .get(&key)
                        .and_then(|slot| slot.live.as_ref())
                        .and_then(|live| live.read_this_turn.clone())
                });
                // Asked again in the same turn, it is given what it was brought again: the
                // answer to its first read may never have arrived, and the message is
                // marked read by now. Nothing new is brought with it.
                let brought_already = earlier.as_ref().and_then(|brought| brought.message);
                let again = brought_already.is_some();
                let read = match brought_already {
                    Some(brought) => board.ledger().message(brought)?.into_iter().collect(),
                    None => board.inbox(caller, project)?,
                };
                let more = match caller {
                    Caller::Member(member) => {
                        u32::try_from(board.waiting_for(member.id, member.scope)?).unwrap_or(u32::MAX)
                    }
                    Caller::Person => 0,
                };
                let messages = board.message_views(project.id, &read)?;
                // An agent whose harness could not be handed its place at launch reads it
                // with the first inbox of its pane.
                let brief = match (caller, key) {
                    (Caller::Member(member), Some(key)) => self
                        .slots()
                        .get_mut(&key)
                        .and_then(|slot| {
                            // It read: whatever was said of it not being reached is over.
                            // (Whoever was told hears of it from the board, when the
                            // message that had not arrived is the one read.)
                            slot.told_unread = false;
                            slot.live.as_mut()
                        })
                        .and_then(|live| {
                            // The agent's own read is the receipt of what its pane was told.
                            live.telling.read();
                            (!live.briefed).then(|| {
                                live.briefed = true;
                                text::role_brief(
                                    self.role_in(member, Some(key)),
                                    member.own_hands,
                                    &self.roles_held(member.project_id),
                                )
                            })
                        }),
                    _ => None,
                };
                // A pane that was not there when its member's task was read is told the task
                // as it stands, once, beside what it reads now: a harness started again
                // remembers nothing of it.
                // And what was ended of what its terminal before this one left, so that it
                // runs again what it still needs.
                let standing = match (caller, key) {
                    (Caller::Member(member), Some(key)) => {
                        let first = self.slots().get_mut(&key).and_then(|slot| slot.live.as_mut()).and_then(|live| {
                            (!std::mem::replace(&mut live.has_read, true)).then(|| live.ended_at_start.clone())
                        });
                        match first {
                            Some(ended) => {
                                let task = board.standing_task(member, &read)?;
                                let ended = (!ended.is_empty()).then(|| text::ended_at_start_body(&ended.join(", ")));
                                match (task, ended) {
                                    (Some(task), Some(ended)) => Some(format!("{task}\n\n{ended}")),
                                    (task, ended) => task.or(ended),
                                }
                            }
                            None => None,
                        }
                    }
                    _ => None,
                };
                // What an earlier read of this turn carried beside its message is given
                // again with it; and this read is kept, for a read after it.
                let (earlier_brief, earlier_standing) =
                    earlier.map(|brought| (brought.brief, brought.standing)).unwrap_or_default();
                let brief = brief.or(earlier_brief);
                let standing = standing.or(earlier_standing);
                if let (Caller::Member(member), Some(key)) = (caller, key) {
                    let brought = Brought {
                        message: read.first().map(|m| m.id),
                        brief: brief.clone(),
                        standing: standing.clone(),
                    };
                    let something = brought.message.is_some() || brought.brief.is_some() || brought.standing.is_some();
                    if let Some(live) =
                        self.slots().get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|_| something)
                    {
                        // A Chief's or a lead's turn is kept in the store, for a Switch.
                        if let (Some(read), None) = (brought.message, key.task) {
                            warn_err("turn_read", self.board.ledger().turn_read(member.id, read));
                        }
                        live.read_this_turn = Some(brought);
                    }
                }
                Ok(BoardReply::Inbox { messages, brief, standing, more, again })
            }
            BoardCall::Ask { question, task_id } => {
                let id = task_id.as_deref().map(Self::task_id).transpose()?;
                message(board.ask(caller, id, &question)?)
            }
            BoardCall::Answer { message_id, body } => {
                let id = parse_label('m', &message_id)
                    .ok_or_else(|| BoardError::NotFound(format!("{message_id:?} does not name a message (m-<n>)")))?;
                message(board.answer(caller, project, id, &body)?)
            }
            BoardCall::RoleBrief => match caller {
                Caller::Member(member) => {
                    let key = self.key_of_caller(member);
                    let brief = text::role_brief(
                        self.role_in(member, Some(key)),
                        member.own_hands,
                        &self.roles_held(member.project_id),
                    );
                    let revision = fnv1a_64(brief.as_bytes());
                    Ok(BoardReply::RoleBrief { brief, revision })
                }
                Caller::Person => Err(refused("role brief is for a team member")),
            },
        }
    }

    fn assign(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        member: &str,
    ) -> Result<cf_ledger::Task, BoardError> {
        let (task, member) = self.board.may_assign(caller, project, task_id, member)?;
        self.board.assigned(caller, &task, &member)
    }

    /// Waits, for a while, until the terminal of a task has ended its turn. A member reports its
    /// task from inside its turn, so whoever accepts at once arrives a moment before that turn
    /// is over. Only that terminal is waited for: its member's other tasks' go on as they are.
    fn wait_for_the_terminal_to_rest(&self, key: Option<PaneKey>, task_id: &str) -> Result<(), BoardError> {
        let Some(key) = key else {
            return Ok(());
        };
        let give_up = Instant::now() + ACCEPT_WAIT;
        while self.is_working(key) {
            if Instant::now() >= give_up {
                return Err(refused(format!(
                    "the team member that holds {task_id} is still working; accept it when its turn \
                     has ended"
                )));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    fn is_working(&self, key: PaneKey) -> bool {
        self.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some_and(|live| live.telling.is_working())
    }

    /// The terminal a member's call comes from: the Chief's or a lead's own; for a member that
    /// takes tasks, the task's it names ([`cf_ledger::Member::scope`]), or with none its oldest
    /// task's.
    fn key_of_caller(&self, member: &Member) -> PaneKey {
        if member.role.coordinates() {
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
        Some(if member.role.coordinates() {
            PaneKey::own(member.id)
        } else {
            PaneKey { member: member.id, task: Some(task.id) }
        })
    }

    /// A member's terminals as the board has them now, oldest task first: the Chief's or a
    /// lead's own; one for each open task of a member that takes tasks. A member that takes
    /// tasks and holds none has one with no task, which is never started: what waits for it is
    /// read with its next task.
    fn keys_of(&self, member: &Member) -> Vec<PaneKey> {
        if member.role.coordinates() {
            return vec![PaneKey::own(member.id)];
        }
        let open = self.board.ledger().open_tasks_of(member.id).unwrap_or_default();
        if open.is_empty() {
            return vec![PaneKey::own(member.id)];
        }
        open.iter().map(|task| PaneKey { member: member.id, task: Some(task.id) }).collect()
    }

    /// The person's start of one terminal of a member's (Start, or a project resumed): what was
    /// said of what did not reach it is said anew; a terminal not running is started, and a
    /// worker in the middle of that terminal's task with nothing to read there is written one
    /// line, so that it reads its task with it (a terminal is told only of what is unread).
    /// Says why it did not come up, when it did not: of a task's terminal, with the task.
    fn start_by_the_person(self: &Arc<Self>, member: &Member, key: PaneKey) -> Result<Option<String>, BoardError> {
        if let Some(slot) = self.slots().get_mut(&key) {
            slot.told_unread = false;
        }
        let has_pane = self.slots().get(&key).is_some_and(|slot| slot.live.is_some());
        if !has_pane {
            self.board.started_again(member.id, key.task)?;
            self.start_pane(member, key);
        }
        let failed = self
            .slots()
            .get(&key)
            .filter(|slot| slot.live.is_none())
            .map(|slot| slot.start_error.clone().unwrap_or_else(|| "its terminal did not come up".to_owned()));
        Ok(failed.map(|why| match key.task {
            Some(task) => format!("{}'s terminal: {why}", cf_proto::board::task_label(task)),
            None => why,
        }))
    }

    /// Ends every terminal of a member's, as a Stop or a Close does, with everything they
    /// started; what was said of their starts is over. Says whether any of them was running,
    /// and whether all of what they started is seen to be gone.
    fn end_panes_of(&self, member_id: i64) -> (bool, bool) {
        let mut keys: Vec<PaneKey> = self.slots().keys().filter(|key| key.member == member_id).copied().collect();
        let had_pane = keys.iter().any(|key| self.slots().get(key).is_some_and(|slot| slot.live.is_some()));
        // Its own last, pane or no pane: what its earlier terminals left is ended there too.
        keys.retain(|key| *key != PaneKey::own(member_id));
        keys.push(PaneKey::own(member_id));
        let mut gone = true;
        for key in keys {
            gone &= self.end_pane(key);
            if let Some(slot) = self.slots().get_mut(&key) {
                slot.failed_starts = 0;
                slot.start_error = None;
            }
        }
        (had_pane, gone)
    }

    /// Accepts a done task's result: the task is finished. The work is where its worker
    /// did it, in the project's folder: nothing there is changed, and nothing is merged.
    /// The terminal that was started for this task is ended with it; its member's other
    /// tasks' terminals go on.
    fn accept(&self, caller: &Caller, project: &Project, task_id: i64) -> Result<BoardReply, BoardError> {
        let task = self.board.may_accept(caller, project, task_id)?;
        let label = cf_proto::board::task_label(task.id);
        let key = self.key_of_task(&task);
        // The terminal rested before this call took the board's turn. If it has begun another
        // turn since, it is at work on the task again.
        if key.is_some_and(|key| self.is_working(key)) {
            return Err(refused(format!(
                "the team member that holds {label} is working again; accept it when its turn has ended"
            )));
        }
        let finished = self.board.accepted(task.id)?;
        warn_err("pending_handoff_clear_accept", self.board.ledger().pending_handoff_clear(task.id));
        // A task's terminal was started for it and ends with it. A lead's is its own across
        // its features, as the Chief's is, and goes on.
        if let Some(key) = key.filter(|key| key.task.is_some()) {
            // No new terminal is started for the task meanwhile: that is a change of the
            // board, and this call holds the board's turn.
            let gone = self.end_pane(key);
            // The task is held no longer: its terminal (and any ended pane buffer) is forgotten,
            // and a start that failed for it is not held against its member.
            self.forget_slot(key);
            // Its launch's own files go with it, once nothing of it runs.
            if let (true, Ok(Some(member))) = (gone, self.board.ledger().member(key.member)) {
                let _ = std::fs::remove_dir_all(self.launch_dir(project, &member, key));
            }
        }
        Ok(BoardReply::Accept { task: self.board.task_view(&finished)? })
    }

    // Panes

    /// Frees an ended pane from `PaneRegistry` and drops its per-pane input gate (`ARCH-09`).
    fn drop_ended_pane(&self, ended: Option<String>) {
        if let Some(pane_id) = ended {
            self.panes.kill(&pane_id);
            self.input_owner.forget(&pane_id);
        }
    }

    /// Removes one slot and frees any ended pane buffer it still held (`ARCH-09`).
    fn forget_slot(&self, key: PaneKey) {
        let ended = self.slots().remove(&key).and_then(|slot| slot.ended_pane);
        self.drop_ended_pane(ended);
    }

    /// Removes all slots of `member_id` and frees every ended pane buffer they held (`ARCH-09`).
    fn forget_slots_of(&self, member_id: i64) {
        let ended: Vec<String> = {
            let mut slots = self.slots();
            let keys: Vec<PaneKey> = slots.keys().filter(|key| key.member == member_id).copied().collect();
            keys.into_iter().filter_map(|key| slots.remove(&key).and_then(|slot| slot.ended_pane)).collect()
        };
        for pane_id in ended {
            self.drop_ended_pane(Some(pane_id));
        }
    }

    /// Writes human input to a pane and updates `Telling`/`UnsentInput` atomically under the
    /// pane's `PaneInputOwner` gate so automated Enter can never race with human typing (`ARCH-04`).
    pub fn write_person_input(&self, pane_id: &str, bytes: &[u8]) -> Result<(), (&'static str, String)> {
        let Some(pane) = self.panes.get(pane_id) else {
            return Err(("pane-not-found", format!("unknown pane {pane_id}")));
        };
        let gate = self.input_owner.gate(pane_id);
        let _held = gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        pane.write_input(bytes).map_err(|e| ("write-failed", e.to_string()))?;
        // What the window's terminal reports by itself (focus, the pointer) reaches the harness
        // that asked for it, and is not the person typing.
        if !cf_engine::is_report(bytes) {
            let mut slots = self.slots();
            if let Some(live) =
                slots.values_mut().filter_map(|slot| slot.live.as_mut()).find(|live| live.pane_id == pane_id)
            {
                live.telling.keys(self.now_ms(), bytes);
            }
            drop(slots);
            self.wake.notify_one();
        }
        Ok(())
    }

    /// Resizes a pane serialized with human and automated writes through `PaneInputOwner` (`ARCH-04`).
    pub fn resize_pane(&self, pane_id: &str, cols: u16, rows: u16) -> Result<(), (&'static str, String)> {
        let Some(pane) = self.panes.get(pane_id) else {
            return Err(("pane-not-found", format!("unknown pane {pane_id}")));
        };
        let gate = self.input_owner.gate(pane_id);
        let _held = gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        pane.resize(cols, rows).map_err(|e| ("resize-failed", e.to_string()))
    }

    /// Ends a terminal's pane and comes back only when everything it started has ended; so
    /// too for whatever an earlier pane of the member left running, but never what a pane of
    /// the member that runs now in another terminal (another task's) started. Says whether
    /// all of it is seen to be gone.
    fn end_pane(&self, key: PaneKey) -> bool {
        let member_id = key.member;
        let live = self.slots().get_mut(&key).and_then(|slot| slot.live.take());
        // Revoke the outgoing run's board grant immediately before signalling its process tree
        // so any late CLI/MCP call during shutdown is rejected (`ARCH-02`).
        let now = SystemClock.now_ms();
        if let Some(live) = &live {
            warn_err("revoke_live_grant", self.board.ledger().run_grant_revoke_token(&live.grant, now));
        }
        warn_err("revoke_slot_grants", self.board.ledger().run_grant_revoke_for(member_id, key.task, now));
        // A Chief's or a lead's terminal ended in the middle of its turn: that turn is kept as
        // cut, with the brief it read in it, until a start of the member uses it up (a Switch
        // before then tells of it). By the person, unless the Switch ending it says otherwise.
        if key.task.is_none() {
            match live.as_ref().filter(|live| live.telling.in_turn()) {
                Some(live) => {
                    warn_err(
                        "turn_cut",
                        self.board.ledger().turn_cut(
                            member_id,
                            live.turn_began_ms.unwrap_or_else(|| SystemClock.now_ms()),
                            live.read_this_turn.as_ref().and_then(|brought| brought.message),
                            text::CutBy::Person.code(),
                        ),
                    );
                }
                None => {
                    warn_err("turn_ended_on_end_pane", self.board.ledger().turn_ended(member_id));
                }
            }
        }
        let live = live.map(|live| live.pane_id);
        // The member's panes that run on in its other terminals: what they started is theirs.
        let others: HashSet<String> = self
            .slots()
            .iter()
            .filter(|(other, _)| other.member == member_id && **other != key)
            .filter_map(|(_, slot)| slot.live.as_ref().map(|live| live.pane_id.clone()))
            .collect();
        // The terminal the host is about to end, when its own program still runs: one
        // that ended by itself already is not the host's doing, whatever is ended below.
        let ends_now: Option<u64> = live.as_ref().and_then(|pane_id| {
            self.programs()
                .known
                .iter()
                .find(|known| &known.pane_id == pane_id)
                .and_then(|known| known.identity)
                .filter(|its| cf_process::identity::of(its.pid).is_some_and(|now| now.unique == its.unique))
                .map(|its| its.unique)
        });
        let mut gone = true;
        let mut done_with = None;
        if let Some(pane_id) = live {
            match self.panes.kill_and_wait(&pane_id) {
                Some(true) => {
                    self.forget_program(&pane_id);
                    self.input_owner.forget(&pane_id);
                }
                Some(false) => {
                    gone = false;
                    done_with = Some(pane_id);
                }
                // No longer held as a pane: its program is ended below, by what the system
                // knows of it.
                None => {
                    self.input_owner.forget(&pane_id);
                }
            }
        }
        // Every program a terminal of this member was started with and that is not yet seen
        // to be gone, pane or no pane: the last one's when it ended by itself, and any
        // before it that left something the board could not end then. Not those of the
        // member's panes that run on.
        let programs: Vec<(String, cf_process::tree::Root)> = self
            .programs()
            .known
            .iter()
            .filter(|known| {
                known.member_id == member_id
                    && Some(&known.pane_id) != done_with.as_ref()
                    && !others.contains(&known.pane_id)
            })
            .map(|known| (known.pane_id.clone(), known.program.clone()))
            .collect();
        for (pane_id, program) in programs {
            if end_program(&program) {
                self.forget_program(&pane_id);
            } else {
                gone = false;
            }
        }
        // A terminal whose program the system could not name: nothing can be looked for
        // under it, so nothing is known to be gone.
        if self.programs().unknown.iter().any(|(member, pane_id)| *member == member_id && !others.contains(pane_id)) {
            gone = false;
        }
        self.ended_by_the_host(member_id, ends_now);
        gone
    }

    /// Ends whatever a pane's program left running, and says whether all of it is gone.
    fn end_leftovers(&self, pane: &PaneHandle) -> bool {
        pane.kill();
        let gone = pane.wait_ended();
        if gone {
            self.forget_program(pane.pane_id());
        }
        gone
    }

    /// The newest message that waits in a terminal.
    fn newest_unread(&self, key: PaneKey) -> Option<i64> {
        self.board.newest_unread(key.member, key.task).ok().flatten()
    }

    /// The message a terminal is brought next: the head of what waits there. It is told of
    /// this one, reads this one, and is told of the next when its turn has ended.
    fn next_unread(&self, key: PaneKey) -> Option<i64> {
        self.board.next_unread(key.member, key.task).ok().flatten()
    }

    /// Looks whether whoever leads a member wrote to it, in this terminal of its, since the
    /// last pass: the person, or the Chief to a worker. That is a new try at a terminal that
    /// was told and did not read: it is told again of what waits at its head, and if that
    /// comes to nothing too, it is said again. What others write behind an unread message is
    /// not a new try: a Chief that does not read is not typed to again for each result that
    /// arrives, at a turn each, and the person is told of it once, however many wait.
    fn more_may_have_arrived(&self, key: PaneKey) {
        let newest = self.newest_unread(key);
        {
            let mut slots = self.slots();
            let slot = slots.entry(key).or_default();
            if newest <= slot.newest_seen {
                return;
            }
            slot.newest_seen = newest;
        }
        let ledger = self.board.ledger();
        // Whoever leads the member: the person, or the owner of the work it holds there. The
        // board's rule says who that is.
        let from_who_leads_it =
            match (newest.and_then(|id| ledger.message(id).ok().flatten()), ledger.member(key.member).ok().flatten()) {
                (Some(message), Some(member)) => {
                    let member = cf_ledger::Member { scope: key.task, ..member };
                    self.board.leads_it(&member, message.from).unwrap_or(false)
                }
                _ => false,
            };
        if !from_who_leads_it {
            return;
        }
        if let Some(slot) = self.slots().get_mut(&key) {
            if let Some(live) = slot.live.as_mut() {
                live.telling.more_arrived();
            }
            if slot.told_kind == Some(GaveUp::NotRead) {
                slot.told_unread = false;
            }
        }
    }

    /// One pass: every terminal that has something unread is started, told, or left as it
    /// is. What to do is the telling's to say; this only does it.
    fn deliver(self: &Arc<Self>) {
        self.write_down_those_in_a_turn();
        // A terminal of a task its member no longer holds (accepted, or given to another by a
        // path that did not end it) is ended, and forgotten.
        self.end_what_is_held_no_more();
        // A terminal that could not take its conversation up is started once more, on a new
        // one: whether or not anything waits for it, and in a paused project too, for it is
        // the same start the person asked for.
        let again: Vec<PaneKey> = self
            .slots()
            .iter()
            .filter(|(_, slot)| slot.start_as_new && slot.live.is_none())
            .map(|(key, _)| *key)
            .collect();
        for key in again {
            self.start_as_new(key);
        }
        // A Switch that waits for its Chief's or lead's turn to end.
        for (member_id, _) in self.board.ledger().switches().unwrap_or_default() {
            self.switch_when_at_rest(member_id);
        }
        // A Chief or a lead changed within its harness, once its terminal is at rest.
        let changed: Vec<i64> = self
            .slots()
            .iter()
            .filter(|(key, slot)| key.task.is_none() && slot.change_at_rest)
            .map(|(key, _)| key.member)
            .collect();
        for member_id in changed {
            self.change_at_rest(member_id);
        }
        let Ok(members) = self.board.ledger().members_with_unread() else {
            return;
        };
        for member_id in members {
            let Ok(Some(member)) = self.board.ledger().member(member_id) else {
                continue;
            };
            for key in self.keys_of(&member) {
                if self.next_unread(key).is_none() {
                    continue;
                }
                let has_pane = self.slots().get(&key).is_some_and(|slot| slot.live.is_some());
                self.more_may_have_arrived(key);
                if has_pane {
                    self.step(key);
                } else {
                    self.start_for(key);
                }
                self.tell_of_what_did_not_arrive(key);
            }
        }
    }

    /// Ends the terminals of tasks their members no longer hold, and forgets them: one whose
    /// task was accepted is ended by the accept itself; this is for whatever else took a task
    /// out of a member's hand. Not waited for: whoever holds the board's turn may be doing it.
    fn end_what_is_held_no_more(&self) {
        let of_tasks: Vec<PaneKey> = self.slots().keys().filter(|key| key.task.is_some()).copied().collect();
        let held_no_more: Vec<PaneKey> = of_tasks
            .into_iter()
            .filter(|key| {
                let held = self
                    .board
                    .ledger()
                    .open_tasks_of(key.member)
                    .map(|open| open.iter().any(|task| Some(task.id) == key.task));
                matches!(held, Ok(false))
            })
            .collect();
        if held_no_more.is_empty() {
            return;
        }
        let _turn = match self.turn.try_lock() {
            Ok(turn) => turn,
            Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        for key in held_no_more {
            let still = self
                .board
                .ledger()
                .open_tasks_of(key.member)
                .map(|open| open.iter().any(|task| Some(task.id) == key.task));
            if matches!(still, Ok(false)) {
                self.end_pane(key);
                self.forget_slot(key);
                self.announce(key.member);
            }
        }
    }

    /// Does the Switch that waits in the store for a Chief or a lead: its terminal, if it has
    /// one, is ended as a Close ends one (whether a turn was under way, and what it had read in
    /// it, are noted first); then the board's change is made in one go
    /// (`Board::member_switch`): the conversation it leaves kept for its history, what it runs
    /// on changed, and the hand-over written to it. The board then starts it on a new
    /// conversation for the hand-over, as for anything it is to read, unless the person stopped
    /// it or its project is paused. Called with the board's turn held.
    fn switch_member(self: &Arc<Self>, member_id: i64) -> Result<(), BoardError> {
        let ledger = self.board.ledger();
        let Some(switch) = ledger.switch_of(member_id)? else {
            return Ok(());
        };
        let Some(member) = ledger.member(member_id)? else {
            ledger.switch_clear(member_id)?;
            return Ok(());
        };
        let was = self.runs_on(&member);
        let key = PaneKey::own(member_id);
        let live_cut = self.slots().get(&key).and_then(|slot| slot.live.as_ref()).map(|live| {
            let cut = live.telling.in_turn();
            (
                cut,
                live.turn_began_ms.filter(|_| cut),
                live.read_this_turn.as_ref().and_then(|brought| brought.message).filter(|_| cut),
            )
        });
        let had_terminal = live_cut.is_some();
        let (cut, cut_began_ms, read_in_cut_turn, cut_by) = match live_cut {
            Some((cut, began, read)) => (cut, began, read, text::CutBy::Switch),
            // No terminal: one ended in the middle of its turn (by the host's ending, the person,
            // or an earlier Switch), as the store kept that turn.
            None => match ledger.turn_under_way(member_id)? {
                Some((began, read, by)) => (true, Some(began), read, text::CutBy::from_code(by)),
                None => (false, None, None, text::CutBy::Host),
            },
        };
        if had_terminal {
            self.end_pane(key);
        }
        let next = RunsOn {
            model: switch.model.clone(),
            model_name: switch.model_name.clone(),
            effort: switch.effort.clone(),
            args: Vec::new(),
        };
        // The conversation the Switch ends: what was said in it to the last is copied after.
        let ended = ledger.conversation_of(member_id, None)?;
        self.board.member_switch(
            member_id,
            &cf_engine::Switching {
                to: cf_engine::Runs {
                    harness: &switch.harness,
                    model: switch.model.as_deref(),
                    effort: switch.effort.as_deref(),
                    model_name: switch.model_name.as_deref(),
                    // Within its harness, its own arguments but those that name a model or an
                    // effort (they would win over the ones it is switched to); none of another.
                    args: &was.args,
                },
                from_words: &was.words(&member.harness),
                to_words: &next.words(&switch.harness),
                from_model: was.model_name.as_deref().or(was.model.as_deref()),
                from_effort: was.effort.as_deref(),
                cut,
                cut_began_ms,
                cut_by,
                read_in_cut_turn,
            },
        )?;
        if let Some((harness, name)) = ended {
            self.copy_said_soon(vec![said::Conversation { member_id, harness, name }]);
        }
        if let Some(slot) = self.slots().get_mut(&key) {
            // A new harness, and a new start: what was said of the last ones is over.
            slot.failed_starts = 0;
            slot.start_error = None;
            slot.note = None;
            slot.change_at_rest = false;
            slot.told_unread = false;
        }
        self.wake.notify_one();
        self.announce(member_id);
        Ok(())
    }

    /// A Switch asked for after the turn: done once the Chief's or lead's terminal is at rest,
    /// or at once where it has none (a host started again has none).
    fn switch_when_at_rest(self: &Arc<Self>, member_id: i64) {
        let _turn = match self.turn.try_lock() {
            Ok(turn) => turn,
            Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        let now = self.now_ms();
        let waits = self
            .slots()
            .get(&PaneKey::own(member_id))
            .and_then(|slot| slot.live.as_ref())
            .is_some_and(|live| live.command_running || !live.telling.at_rest(now));
        if !waits {
            if let Err(why) = self.switch_member(member_id) {
                tracing::error!(member_id, error = %why, "deferred member switch failed; clearing pending switch");
                warn_err("switch_clear_after_failure", self.board.ledger().switch_clear(member_id));
                self.slots().entry(PaneKey::own(member_id)).or_default().start_error =
                    Some(format!("its Switch could not be done: {why}"));
                self.announce(member_id);
            }
        }
    }

    /// A Chief or a lead changed within its harness while its terminal runs (its model, its
    /// effort, or the arguments it runs with): that terminal is to be started again on its own
    /// conversation, which goes on with what the harness is given now (a flag wins over the
    /// conversation's own model: ConsensFlow 3's probe), as soon as it is at rest. Not where
    /// its conversation is not kept (a new terminal would begin a new one), nor for another
    /// harness (that is a Switch), nor for a member that takes tasks (each task's terminal is
    /// started on what its member runs on then).
    fn change_when_at_rest(&self, member: &Member) {
        let runs = self.runs_on(member);
        // Its conversation is written down once its harness has reported idle; until then the
        // terminal holds its name.
        let written = self
            .board
            .ledger()
            .conversation_of(member.id, None)
            .ok()
            .flatten()
            .is_some_and(|(on, _)| on == member.harness);
        let mut slots = self.slots();
        let Some(slot) = slots.get_mut(&PaneKey::own(member.id)) else {
            return;
        };
        slot.change_at_rest = member.role.coordinates()
            && slot.live.as_ref().is_some_and(|live| {
                let (harness, was) = &live.started_on;
                *harness == member.harness
                    && *was != runs
                    && (written
                        || live.to_keep.is_some()
                        || live.named_by_the_agent.is_some()
                        || live.named_by_its_record.is_some())
            });
        drop(slots);
        self.wake.notify_one();
    }

    /// Starts a changed Chief's or lead's terminal again on its own conversation, if it is at
    /// rest now; one that is not is looked at again on the next pass. A conversation that is
    /// not written down by now (its harness never named it) is not taken up: the terminal goes
    /// on as it was started, and the member's line says so.
    fn change_at_rest(self: &Arc<Self>, member_id: i64) {
        let _turn = match self.turn.try_lock() {
            Ok(turn) => turn,
            Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        let now = self.now_ms();
        let Ok(Some(member)) = self.board.ledger().member(member_id) else {
            return;
        };
        let kept = self
            .board
            .ledger()
            .conversation_of(member_id, None)
            .ok()
            .flatten()
            .is_some_and(|(on, _)| on == member.harness);
        let key = PaneKey::own(member_id);
        {
            let mut slots = self.slots();
            let Some(slot) = slots.get_mut(&key) else {
                return;
            };
            let Some(live) = slot.live.as_ref() else {
                slot.change_at_rest = false;
                return;
            };
            if live.command_running || !live.telling.at_rest(now) {
                return;
            }
            slot.change_at_rest = false;
            if !kept || member.stopped {
                drop(slots);
                self.announce(member_id);
                return;
            }
        }
        self.end_pane(key);
        self.start_pane(&member, key);
    }

    fn start_as_new(self: &Arc<Self>, key: PaneKey) {
        // Not waited for: whoever holds the turn may be changing this member, and the next
        // pass comes in a moment.
        let _turn = match self.turn.try_lock() {
            Ok(turn) => turn,
            Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        let wanted = self
            .slots()
            .get_mut(&key)
            .is_some_and(|slot| slot.live.is_none() && std::mem::take(&mut slot.start_as_new));
        if !wanted {
            return;
        }
        if let Ok(Some(member)) = self.board.ledger().member(key.member) {
            if !member.stopped && self.has_place_for(&member, key) {
                self.start_pane(&member, key);
            }
        }
    }

    /// When the board has stopped trying to get what is unread to a worker's terminal, whoever
    /// decides on its task is told, once: it told the terminal as often as it does and nothing
    /// came of it, or the terminal could not be started. Reasons that wait on the person, on
    /// work under way or on a moment passing are not this.
    fn tell_of_what_did_not_arrive(&self, key: PaneKey) {
        let newest = self.next_unread(key);
        let Ok(Some(member)) = self.board.ledger().member(key.member) else {
            return;
        };
        // A worker that holds no task reads what waits with its next task: that is how it
        // is, nobody is at fault, and nothing anybody could run would change it.
        if !self.has_place_for(&member, key) {
            return;
        }
        // In a paused project nothing was tried: nobody is told that a member was not reached
        // while its terminal is not there. The project's own line says it is paused.
        let has_pane = self.slots().get(&key).is_some_and(|slot| slot.live.is_some());
        if !has_pane && self.is_paused(member.project_id) {
            return;
        }
        // A member the person stopped is never started by the board: what is written to it
        // waits, and whoever wrote hears of it.
        let stopped = member.stopped;
        let gave_up: Option<(String, GaveUp)> = {
            let mut slots = self.slots();
            let slot = slots.entry(key).or_default();
            let gave_up = match &slot.live {
                Some(live) => live
                    .telling
                    .held(self.now_ms(), newest)
                    .and_then(|hold| Some((hold.reason().to_owned(), hold.gave_up()?))),
                None if stopped => Some((String::new(), GaveUp::Stopped)),
                // Its task is on its way to the backup, whose giver is told of that instead.
                None if slot.moving => None,
                None if slot.failed_starts >= START_TRIES => {
                    slot.start_error.clone().map(|why| (why, GaveUp::NotStarted))
                }
                None => None,
            };
            match gave_up {
                // A terminal that was stuck and is no longer (the person had a hand in it,
                // or its harness got going): that spell is over, and if it sticks again
                // that is said again.
                None => {
                    if slot.told_kind == Some(GaveUp::Stuck) {
                        slot.told_unread = false;
                        slot.told_kind = None;
                    }
                    None
                }
                // Said once for each such spell, however much more is written to it
                // meanwhile: a line that changes nothing brings no second note, and what
                // waits behind an unread message does not bring one each. A spell ends
                // when the member reads, is started, or (told and not read) is written to
                // by whoever leads it.
                Some(_) if std::mem::replace(&mut slot.told_unread, true) => None,
                Some((why, how)) => {
                    slot.told_kind = Some(how);
                    Some((why, how))
                }
            }
        };
        let Some((why, gave_up)) = gave_up else {
            return;
        };
        let written = if self.board.work_under_way(key.member, key.task).unwrap_or(false) {
            // Told of by its task, and marked there: a host started again finds the mark.
            self.board.tell_of(key.member, key.task, &Trouble::NotReached { why: &why, gave_up })
        } else {
            // The Chief, or a worker that holds no work under way there.
            self.board.tell_of_member(key.member, key.task, &why, gave_up)
        };
        if let Ok(true) = written {
            self.announce(key.member);
            // Whoever was written to is told in turn.
            self.wake.notify_one();
        }
    }

    /// Starts a terminal that has something to read and no pane running. This is a change of
    /// the board, made with the board's turn held from the look to the terminal being the
    /// member's: a task is never accepted in between. Leftover cleanup runs before taking
    /// `self.turn` so waiting on stubborn earlier processes never stalls concurrent board calls.
    fn start_for(self: &Arc<Self>, key: PaneKey) {
        let can_start = || -> Option<Member> {
            if self.slots().get(&key).is_some_and(|slot| slot.live.is_some() || slot.failed_starts >= START_TRIES) {
                return None;
            }
            self.next_unread(key)?;
            if let Some(task_id) = key.task {
                // Do not auto-restart a task whose failover is held pending human stop confirmation.
                if self.board.ledger().pending_handoff_get(task_id).ok().flatten().is_some() {
                    return None;
                }
            }
            let member = self.board.ledger().member(key.member).ok().flatten()?;
            (!member.stopped && self.has_place_for(&member, key) && !self.is_paused(member.project_id))
                .then_some(member)
        };
        // Claim start eligibility under a quick `self.turn.try_lock()` first so we NEVER race
        // with `ProjectResume` / `MemberStart` (which hold `self.turn` while starting members),
        // then drop `self.turn` during `see_to_what_was_left` so slow leftover cleanup never
        // stalls concurrent board calls (`ARCH-09`).
        {
            let _turn = match self.turn.try_lock() {
                Ok(turn) => turn,
                Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => return,
            };
            if can_start().is_none() {
                return;
            }
        }
        // Clean up leftovers from crashed earlier terminals OUTSIDE `self.turn` (`ARCH-09`).
        let seen_to = self.see_to_what_was_left(key.member).unwrap_or_default();
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // Looked at again, now that nothing else changes.
        if let Some(member) = can_start() {
            self.start_pane_with(&member, key, Some(seen_to));
        } else if !seen_to.ended.is_empty() {
            // Preserve any processes we just ended so the next start still tells the agent.
            self.slots().entry(key).or_default().ended_before.extend(seen_to.ended);
        }
    }

    /// Whether a member has work to be started for: a coordinator (the Chief, a lead) always,
    /// a worker while it holds a task. Each is started in the project's folder.
    fn has_place(&self, member: &Member) -> bool {
        member.role.coordinates() || self.board.ledger().open_task_of(member.id).is_ok_and(|task| task.is_some())
    }

    /// Whether this terminal of a member's has work to be started for: the Chief's or a lead's
    /// own always; a task's while its member holds the task.
    fn has_place_for(&self, member: &Member, key: PaneKey) -> bool {
        if member.role.coordinates() {
            return key.task.is_none();
        }
        key.task.is_some_and(|task| {
            self.board.ledger().open_tasks_of(member.id).is_ok_and(|open| open.iter().any(|held| held.id == task))
        })
    }

    /// Asks the member's telling what to do now, and does it. Asking and writing happen in one
    /// go, serialized under `PaneInputOwner` BEFORE `self.slots()`: human typing, resizes, and
    /// automated delivery share one strict lock order and never race (`ARCH-04`).
    fn step(self: &Arc<Self>, key: PaneKey) {
        let newest = self.next_unread(key);
        let pane_id = {
            let slots = self.slots();
            let Some(live) = slots.get(&key).and_then(|slot| slot.live.as_ref()) else {
                return;
            };
            if live.command_running || live.refusal_check || live.error_check {
                return;
            }
            live.pane_id.clone()
        };
        let gate = self.input_owner.gate(&pane_id);
        let _held = gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = self.now_ms();
        let mut slots = self.slots();
        let Some(live) = slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| live.pane_id == pane_id)
        else {
            return;
        };
        if live.command_running || live.refusal_check || live.error_check {
            return;
        }
        let door_full = matches!(&live.door, DeliveryDoor::File { path } if path.exists());
        let pointer = text::pointer(live.supports_mcp);
        match live.telling.next(now, newest, door_full) {
            Step::Nothing => return,
            Step::TypeLine { upto } => {
                let typed =
                    self.panes.get(&live.pane_id).is_some_and(|pane| pane.write_input(pointer.as_bytes()).is_ok());
                if !typed {
                    return;
                }
                live.telling.line_typed(now, upto);
                live.read_this_turn = None;
            }
            Step::PressEnter => {
                let pressed = self.panes.get(&live.pane_id).is_some_and(|pane| pane.write_input(b"\r").is_ok());
                if !pressed {
                    return;
                }
                live.telling.enter_pressed(now);
            }
            Step::HandIn { upto } => {
                let DeliveryDoor::File { path } = &live.door else {
                    return;
                };
                // Whole or not at all: the extension never reads half a line.
                let mut partial = path.clone().into_os_string();
                partial.push(".partial");
                let written = std::fs::write(&partial, pointer).is_ok() && std::fs::rename(&partial, path).is_ok();
                if !written {
                    return;
                }
                live.telling.handed_in(now, upto);
                live.read_this_turn = None;
            }
            Step::Run { session, upto } => {
                let DeliveryDoor::Command { program, args, .. } = &live.door else {
                    return;
                };
                let filled: Vec<String> =
                    args.iter().map(|arg| arg.replace("{session}", &session).replace("{line}", pointer)).collect();
                let program = find_program(&self.cfg.env, program);
                let path = crate::found::programs_path(&self.cfg.env);
                let pane_id = live.pane_id.clone();
                // Run on a thread of its own, with a limit: a command that hangs holds up
                // this member alone, and not for long.
                let me = Arc::clone(self);
                let started = std::thread::Builder::new().name("cf-door-command".to_owned()).spawn(move || {
                    // `None`: it did not end in time, and whether it handed the line in
                    // is not known.
                    let ended_well = match program {
                        None => Some(false),
                        Some(program) => {
                            let command = cf_process::Program::new(program).args(filled).env("PATH", path);
                            match command.ended_within(COMMAND_LIMIT) {
                                Ok(Some(code)) => Some(code == 0),
                                Ok(None) => None,
                                Err(_) => Some(false),
                            }
                        }
                    };
                    me.command_ended(key, &pane_id, ended_well, upto);
                });
                match started {
                    Ok(_) => {
                        live.command_running = true;
                        live.read_this_turn = None;
                    }
                    Err(_) => live.telling.failed(),
                }
            }
        }
        drop(slots);
        self.announce(key.member);
    }

    /// The harness's own command for handing a line in is over. `ended_well` is `None` when
    /// it was stopped at its limit: it may have handed the line in before that, so the line
    /// is not typed on top; a turn that does not follow is what says it was not.
    fn command_ended(&self, key: PaneKey, pane_id: &str, ended_well: Option<bool>, upto: i64) {
        {
            let mut slots = self.slots();
            let Some(live) =
                slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| live.pane_id == pane_id)
            else {
                return;
            };
            live.command_running = false;
            match ended_well {
                Some(true) => live.telling.handed_in(self.now_ms(), upto),
                Some(false) => live.telling.failed(),
                None => live.telling.handed_in_unsure(self.now_ms(), upto),
            }
        }
        self.wake.notify_one();
        self.announce(key.member);
    }

    /// Where a member's pane runs: in the project's folder, every member. The board makes no
    /// folder for anybody. A worker's terminal is a task's, for as long as it holds the task.
    fn place(&self, member: &Member, project: &Project, key: PaneKey) -> Result<PathBuf, String> {
        if !self.has_place_for(member, key) {
            return Err(match key.task {
                Some(task) => format!("it does not hold {}", cf_proto::board::task_label(task)),
                None => "it holds no task".to_owned(),
            });
        }
        Ok(PathBuf::from(&project.dir))
    }

    /// Where a terminal's launch writes its own files: the member's folder for the Chief's or
    /// a lead's own; one beside it for each task's (`w1.T-7`), so that two terminals of a
    /// member never write over each other's.
    fn launch_dir(&self, project: &Project, member: &Member, key: PaneKey) -> PathBuf {
        let name = match key.task {
            Some(task) => format!("{}.{}", member.name, cf_proto::board::task_label(task)),
            None => member.name.clone(),
        };
        self.cfg.launches_root.join(&project.slug).join(name)
    }

    fn start_pane(self: &Arc<Self>, member: &Member, key: PaneKey) {
        self.start_pane_with(member, key, None);
    }

    fn start_pane_with(self: &Arc<Self>, member: &Member, key: PaneKey, pre_seen: Option<SeenTo>) {
        // A Chief or a lead taking its conversation up keeps the model the person picked in its
        // terminal (the harness's own /model), as ConsensFlow 3 does.
        let own = self.own_model_at_reopen(member);
        let member = own.as_ref().unwrap_or(member);
        if self.slots().get(&key).is_some_and(|slot| slot.failed_starts >= START_TRIES) {
            return;
        }
        let started = self.try_start(member, key, pre_seen);
        let mut slots = self.slots();
        let slot = slots.entry(key).or_default();
        match started {
            Ok((live, pane)) => {
                tracing::info!(
                    member_id = member.id,
                    task_id = key.task,
                    pane_id = %live.pane_id,
                    harness = %member.harness,
                    "member terminal started"
                );
                let old = slot.ended_pane.take();
                slot.start_error = None;
                slot.told_unread = false;
                // Started on what the member runs on now: a change waiting for rest is in it.
                slot.change_at_rest = false;
                // A turn an earlier terminal or a Switch left cut is over: this one starts afresh.
                if key.task.is_none() {
                    let _ = self.board.ledger().turn_ended(member.id);
                }
                let mut live = live;
                let mut ended = std::mem::take(&mut slot.ended_before);
                if !ended.is_empty() {
                    ended.append(&mut live.ended_at_start);
                    live.left = said_line(&ended, &live.others_at_start);
                    live.ended_at_start = ended;
                }
                slot.live = Some(live);
                drop(slots);
                self.drop_ended_pane(old);
                self.rt.spawn(Arc::clone(self).watch(key, pane));
            }
            Err(why) => {
                tracing::warn!(
                    member_id = member.id,
                    task_id = key.task,
                    harness = %member.harness,
                    failed_starts = slot.failed_starts + 1,
                    "member terminal start failed"
                );
                // Counted like a harness that ended at start: not tried over and over.
                slot.failed_starts += 1;
                // On one line, whatever the system wrote: a member is shown on one.
                let why = why.split_whitespace().collect::<Vec<_>>().join(" ");
                slot.start_error = Some(why.clone());
                // Given up on: its member cannot run the task, which goes to its backup.
                // `start_pane` is always invoked with `self.turn` held, so use `_under_turn`.
                if slot.failed_starts >= START_TRIES {
                    slot.moving = key.task.is_some();
                    drop(slots);
                    self.moved_to_backup_under_turn(key, &format!("its terminal could not be started: {why}"));
                }
            }
        }
    }

    /// Two-phase stop-confirmed backup failover (`ARCH-03`) for callers NOT holding `self.turn`:
    ///
    /// - Phase A (short `self.turn`): verify failover eligibility, persist `pending_handoffs`,
    ///   and revoke outgoing `run_grants`.
    /// - Phase B (no `self.turn`): call `end_pane(key)` and inspect its confirmation `bool`.
    /// - Phase C (short `self.turn`): re-verify the pending handoff wasn't superseded by `accept`,
    ///   `MemberStop`, or `ProjectClose`. If exit was NOT confirmed, keep `pending_handoffs` and
    ///   emit a durable `failover_blocked_notice` to the person & owner. Only when exit IS
    ///   confirmed, commit `moved_to_backup` + clear `pending_handoffs` atomically.
    fn moved_to_backup(&self, key: PaneKey, why: &str) -> FailoverOutcome {
        let outcome = self.move_to_backup_two_phase(key, why, false);
        self.finish_failover_slot(key, outcome);
        outcome
    }

    /// Same two-phase stop-confirmed failover for callers that already hold `self.turn`
    /// (`start_pane` when `try_start` failed `START_TRIES` times).
    fn moved_to_backup_under_turn(&self, key: PaneKey, why: &str) -> FailoverOutcome {
        let outcome = self.move_to_backup_two_phase(key, why, true);
        self.finish_failover_slot(key, outcome);
        outcome
    }

    fn finish_failover_slot(&self, key: PaneKey, outcome: FailoverOutcome) {
        if outcome == FailoverOutcome::NotEligible {
            let was_moving = self.slots().get_mut(&key).is_some_and(|slot| std::mem::take(&mut slot.moving));
            if was_moving {
                self.announce(key.member);
            }
        }
    }

    fn move_to_backup_two_phase(&self, key: PaneKey, why: &str, holds_turn: bool) -> FailoverOutcome {
        let Some(task) = key.task else {
            return FailoverOutcome::NotEligible;
        };
        let ledger = self.board.ledger();

        // Phase A: validate eligibility, persist pending_handoffs, and revoke outgoing grant.
        let prepared: Option<Member> = {
            let _turn = (!holds_turn).then(|| self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
            if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
                return FailoverOutcome::NotEligible;
            }
            let Ok(Some(member)) = ledger.member(key.member) else {
                return FailoverOutcome::NotEligible;
            };
            if member.stopped || self.is_paused(member.project_id) {
                return FailoverOutcome::NotEligible;
            }
            let Ok(Some(backup)) = self.board.failover_candidate(key.member, task) else {
                return FailoverOutcome::NotEligible;
            };
            let now = SystemClock.now_ms();
            let staged = ledger.atomic(|| -> Result<(), cf_ledger::LedgerError> {
                ledger.pending_handoff_set(task, key.member, backup.id, why, now)?;
                ledger.run_grant_revoke_for(key.member, Some(task), now)
            });
            if staged.is_err() {
                return FailoverOutcome::NotEligible;
            }
            Some(backup)
        };
        let Some(backup) = prepared else {
            return FailoverOutcome::NotEligible;
        };

        // Phase B: stop the outgoing terminal and verify its process tree exited (`self.turn` free
        // unless caller already held it).
        let stopped = self.end_pane(key);

        // Phase C: commit assignment ONLY if stop was confirmed and state was not superseded.
        let _turn = (!holds_turn).then(|| self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            let _ = ledger.pending_handoff_clear(task);
            return FailoverOutcome::NotEligible;
        }
        let Ok(Some(pending)) = ledger.pending_handoff_get(task) else {
            // Superseded while stopping (e.g. task accepted or cancelled).
            return FailoverOutcome::NotEligible;
        };
        if pending.from_member != key.member || pending.to_member != backup.id {
            return FailoverOutcome::NotEligible;
        }
        let Ok(Some(member)) = ledger.member(key.member) else {
            let _ = ledger.pending_handoff_clear(task);
            return FailoverOutcome::NotEligible;
        };
        if member.stopped || self.is_paused(member.project_id) {
            let _ = ledger.pending_handoff_clear(task);
            return FailoverOutcome::NotEligible;
        }
        if !stopped {
            // Outgoing writer could not be confirmed stopped: keep `pending_handoffs` durable,
            // refuse to start the backup on the shared project folder, and alert the person.
            tracing::warn!(
                member_id = key.member,
                task_id = task,
                backup_id = backup.id,
                "failover blocked: outgoing terminal process tree not confirmed stopped"
            );
            warn_err(
                "failover_blocked_notice",
                self.board.failover_blocked_notice(key.member, task, &backup.name, why),
            );
            if let Some(slot) = self.slots().get_mut(&key) {
                slot.moving = false;
                slot.told_unread = true;
                slot.start_error = Some(format!(
                    "failover to {} held: previous terminal processes could not be confirmed stopped",
                    backup.name
                ));
            }
            self.announce(key.member);
            return FailoverOutcome::Blocked;
        }
        let committed = ledger.atomic(|| -> Result<Option<Member>, BoardError> {
            let moved = self.board.moved_to_backup(key.member, task, why)?;
            ledger.pending_handoff_clear(task)?;
            Ok(moved)
        });
        let Ok(Some(backup)) = committed else {
            let _ = ledger.pending_handoff_clear(task);
            return FailoverOutcome::NotEligible;
        };
        self.forget_slot(key);
        tracing::info!(
            from_member = key.member,
            to_member = backup.id,
            task_id = task,
            "failover committed after confirmed stop"
        );
        self.announce(key.member);
        self.announce(backup.id);
        // Its backup's terminal is started for it.
        self.wake.notify_one();
        FailoverOutcome::Moved
    }

    fn try_start(
        &self,
        member: &Member,
        key: PaneKey,
        pre_seen: Option<SeenTo>,
    ) -> Result<(LivePane, Arc<PaneHandle>), String> {
        let ledger = self.board.ledger();
        let project = ledger.project(member.project_id).map_err(|e| e.to_string())?.ok_or("its project is gone")?;
        let place = self.place(member, &project, key)?;
        // A member works in its own folder or is not started: a harness started anywhere else
        // would do there whatever it may do without asking.
        if !place.is_dir() {
            return Err(format!("its project's folder, {}, is not a folder", place.display()));
        }
        let harness = self
            .harnesses
            .get(member.harness.as_str())
            .ok_or_else(|| format!("this host has no harness named {}", member.harness))?;

        let launch_dir = self.launch_dir(&project, member, key);

        let socket = self.socket_path.to_string_lossy().into_owned();
        let cf4_dir = self.cfg.cf4.parent().unwrap_or(Path::new("/"));
        let path = cf_base::paths::with_first(cf4_dir, Some(&crate::found::programs_path(&self.cfg.env)));
        let role_in = self.role_in(member, Some(key));
        let role = role_in.word();
        // Whether it does the work with its own hands, as it was at this start: told to the
        // board's tools too, which hand the role's text to a harness that reads it there.
        let own_hands = if member.own_hands { "1" } else { "0" };
        // Issue an opaque revocable per-run grant (`ARCH-02`) bound to `(member.id, key.task, gen)`
        // so a worker terminal can neither forge a sibling task's pass nor call the board after
        // its terminal is accepted, stopped, or failed over.
        let run_gen = self.run_gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let grant = format!("rg-{}", Uuid::new_v4());
        let grant_now = SystemClock.now_ms();
        ledger
            .atomic(|| -> Result<(), cf_ledger::LedgerError> {
                ledger.run_grant_revoke_for(member.id, key.task, grant_now)?;
                ledger.run_grant_issue(&grant, member.id, key.task, run_gen, grant_now)
            })
            .map_err(|e| e.to_string())?;
        let mut agent_env = vec![
            ("CF4_SOCKET".to_owned(), socket.clone()),
            ("CF4_MEMBER".to_owned(), grant.clone()),
            ("CF4_ROLE".to_owned(), role.to_owned()),
            ("CF4_OWN_HANDS".to_owned(), own_hands.to_owned()),
            ("PATH".to_owned(), path.to_string_lossy().into_owned()),
        ];
        if let Some(task) = key.task {
            // Informational task number for scripts/diagnostics; never trusted for auth.
            agent_env.push(("CF4_TASK".to_owned(), task.to_string()));
        }
        let held = self.roles_held(member.project_id);
        let mcp = McpServer {
            name: "cf-board".to_owned(),
            command: self.cfg.cf4.to_string_lossy().into_owned(),
            args: vec!["mcp".to_owned()],
            env: vec![
                ("CF4_SOCKET".to_owned(), socket),
                ("CF4_MEMBER".to_owned(), grant.clone()),
                ("CF4_ROLE".to_owned(), role.to_owned()),
                ("CF4_OWN_HANDS".to_owned(), own_hands.to_owned()),
                // The roles its team holds, for a coordinator's text the board's tools give.
                ("CF4_ROLES".to_owned(), held.iter().map(|role| role.word()).collect::<Vec<_>>().join(",")),
            ],
        };
        let brief = text::role_brief(role_in, member.own_hands, &held);
        // As the harness itself will resolve it: a folder trusted for the launch is named so.
        let cwd = cf_base::paths::canonical(&place).unwrap_or_else(|_| place.clone());
        // The conversation it comes back to: its own for a member that outlives its tasks (the
        // Chief, a lead across its features), its task's for a worker's terminal of that task.
        // One that was kept under this harness is taken up; with none, a new one is named. None
        // is added when the member's own arguments already say which conversation it is to be
        // in.
        let of_task = key.task;
        let kept = ledger
            .conversation_of(member.id, of_task)
            .map_err(|e| e.to_string())?
            .filter(|(on, _)| *on == member.harness)
            .map(|(_, name)| name);
        let fresh = Uuid::new_v4().to_string();
        let conversation = if harness.names_a_conversation(&member.args) {
            None
        } else {
            Some(match &kept {
                Some(name) => Conversation::TakeUp { name },
                None => Conversation::New { name: &fresh },
            })
        };
        let runs = self.runs_on(member);
        // The person's own settings, for a harness whose launch carries them along: read now,
        // never written.
        let own = crate::launch_files::OwnRead::of(
            crate::history::Folders::of(&self.cfg.env)
                .and_then(|folders| harness.own_settings(&folders.host_env()))
                .as_deref(),
        );
        let spec = harness.launch(&MemberLaunch {
            conversation,
            model: runs.model.as_deref(),
            effort: runs.effort.as_deref(),
            args: &runs.args,
            cwd: &cwd,
            launch_dir: &launch_dir,
            cf4: &self.cfg.cf4,
            agent_env: &agent_env,
            mcp: Some(&mcp),
            role_brief: &brief,
            own_settings: own.as_own(),
        });
        let Some(program) = find_program(&self.cfg.env, &spec.program) else {
            let _ = ledger.run_grant_revoke_token(&grant, SystemClock.now_ms());
            return Err(format!("{} is not installed", spec.program));
        };
        // The launch's own files, written fresh each time, its owner's alone (a copy of the
        // person's settings may be among them). A file may be in a folder of the launch
        // folder's (agy's role rule is).
        let _ = std::fs::remove_dir_all(&launch_dir);
        if let Err(e) = crate::launch_files::make_folder(&launch_dir) {
            let _ = ledger.run_grant_revoke_token(&grant, SystemClock.now_ms());
            return Err(format!("its launch folder could not be made: {e}"));
        }
        for file in &spec.files {
            if let Err(e) = crate::launch_files::write_file(&file.path, &file.contents) {
                let _ = ledger.run_grant_revoke_token(&grant, SystemClock.now_ms());
                return Err(format!("{} could not be written: {e}", file.path.display()));
            }
        }

        let mut config = PaneConfig::new(program.to_string_lossy().into_owned(), cwd.to_string_lossy().into_owned());
        config.args = spec.args;
        config.env = spec.env;
        // The program is written down as a member's in the same moment it is started: nobody
        // who asks whose a caller is gets an answer while it is half done.
        // What the member's earlier terminals left running is seen to first: see
        // [`BoardRuntime::see_to_what_was_left`]. The member is started whatever comes of it.
        let seen_to = pre_seen.unwrap_or_else(|| self.see_to_what_was_left(member.id).unwrap_or_default());
        // What was written down of the member's earlier terminals is forgotten when nothing
        // of theirs is running; while something is, it stays, and this terminal's is added.
        if self.running_of(member.id).is_some_and(|running| running.is_empty()) {
            let _ = self.board.ledger().member_processes_forget(member.id);
        }
        let mut programs = self.programs();
        let pane_id = match self.panes.spawn(config) {
            Ok(id) => id,
            Err(e) => {
                drop(programs);
                let _ = ledger.run_grant_revoke_token(&grant, SystemClock.now_ms());
                return Err(e.to_string());
            }
        };
        let Some(pane) = self.panes.get(&pane_id) else {
            drop(programs);
            let _ = ledger.run_grant_revoke_token(&grant, SystemClock.now_ms());
            return Err("its pane ended at once".to_owned());
        };
        let mut started_as = None;
        match pane.program() {
            Some(program) => {
                // Read at once, and taken only if it names this host as its starter: a
                // number that has already passed to another process names someone else.
                let identity = self.identities.as_ref().and_then(|identities| {
                    cf_process::identity::of(program.pid).filter(|its| its.starter == identities.me)
                });
                started_as = identity;
                programs.known.push(MemberProgram {
                    member_id: member.id,
                    pane_id: pane_id.clone(),
                    program,
                    identity,
                });
            }
            None => programs.unknown.push((member.id, pane_id.clone())),
        }
        drop(programs);
        // Written down in the store as it starts: everything it starts is known by it, to
        // this host and to one that comes after it.
        if let (Some(identities), Some(its)) = (self.identities.as_ref(), started_as) {
            let _ = self.board.ledger().member_process_seen(
                member.id,
                &cf_ledger::SeenProcess {
                    boot: identities.boot.clone(),
                    pid: its.pid,
                    unique: its.unique,
                    version: its.version,
                    closed: cf_ledger::Closed::No,
                    // The terminal's own program: its rows are known by it.
                    terminal: its.unique,
                },
            );
        }
        // The conversation it is started on is written down once its harness has got as far
        // as idle, where the harness is in the one the launch asked for: one that ended as
        // it started began no conversation to come back to.
        let to_keep = match (spec.conversation, conversation) {
            (Named::AsAsked, Some(Conversation::New { name })) => {
                Some((of_task, member.harness.clone(), name.to_owned()))
            }
            _ => None,
        };
        // A conversation taken up: what this terminal is started on is written down with it, to
        // tell the person's own /model in it from the board's at the next reopen.
        if spec.conversation != Named::NotKept && matches!(conversation, Some(Conversation::TakeUp { .. })) {
            let _ = ledger.conversation_launched(
                member.id,
                of_task,
                runs.model.as_deref(),
                runs.effort.as_deref(),
                SystemClock.now_ms(),
            );
        }
        Ok((
            LivePane {
                pane_id,
                grant,
                telling: Telling::with_enter_again(
                    way_of(&spec.door),
                    spec.status.settle_ms,
                    harness.meta().timing.enter_again,
                    self.now_ms(),
                ),
                door: spec.door,
                command_running: false,
                refusal_check: false,
                refusal_seq: 0,
                error_check: false,
                error_seq: 0,
                briefed: spec.briefed,
                has_read: false,
                started_on: (member.harness.clone(), runs),
                supports_mcp: harness.meta().capabilities.supports_mcp,
                last_reply: spec.last_reply,
                last_seen_reply: None,
                read_this_turn: None,
                to_keep,
                named_by_the_agent: (spec.conversation == Named::FromTheAgent && conversation.is_some())
                    .then(|| (of_task, member.harness.clone())),
                named_by_its_record: (spec.conversation == Named::FromItsRecord && conversation.is_some())
                    .then(|| (of_task, member.harness.clone())),
                took_up: (spec.conversation != Named::NotKept
                    && matches!(conversation, Some(Conversation::TakeUp { .. })))
                .then_some(of_task),
                turn_began_ms: None,
                left: said_line(&seen_to.ended, &seen_to.others),
                ended_at_start: seen_to.ended,
                others_at_start: seen_to.others,
            },
            pane,
        ))
    }

    /// Follows one terminal's pane: what it reports, when its turn ends, and when it is gone.
    /// All blocking SQLite / FS / process-tree work is offloaded onto `spawn_blocking` (`ARCH-09`).
    async fn watch(self: Arc<Self>, key: PaneKey, pane: Arc<PaneHandle>) {
        let pane_id = pane.pane_id().to_owned();
        let mut events = pane.subscribe();
        // What was reported before this began to listen.
        let now = pane.snapshot();
        if let Some(root) = now.root_status {
            self.signs_in(key, &pane_id, &pane, &root);
            let (me, pid) = (Arc::clone(&self), pane_id.clone());
            let _ = tokio::task::spawn_blocking(move || me.reported(key, &pid, Some((root.state, root.msg)))).await;
        }
        let mut alive = now.alive;
        while alive {
            match events.recv().await {
                // With no root report, the harness has taken its report back.
                Ok(PaneEvent::StatusChanged { root, .. }) => {
                    if let Some(root) = &root {
                        self.signs_in(key, &pane_id, &pane, root);
                    }
                    let (me, pid) = (Arc::clone(&self), pane_id.clone());
                    let report = root.map(|root| (root.state, root.msg));
                    let _ = tokio::task::spawn_blocking(move || me.reported(key, &pid, report)).await;
                }
                Ok(PaneEvent::Exited { .. }) | Err(broadcast::error::RecvError::Closed) => {
                    alive = false;
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let now = pane.snapshot();
                    let (me, pid) = (Arc::clone(&self), pane_id.clone());
                    let report = now.root_status.map(|root| (root.state, root.msg));
                    let _ = tokio::task::spawn_blocking(move || me.reported(key, &pid, report)).await;
                    alive = now.alive;
                }
                Ok(_) => {}
            }
        }
        let (me, pid) = (Arc::clone(&self), pane_id.clone());
        let _ = tokio::task::spawn_blocking(move || me.pane_ended(key, &pid)).await;
        // A program that ended by itself may have left something running: that is ended
        // too, so that nothing of a terminal that is gone works on in the project's folder.
        let me = Arc::clone(&self);
        let _ = tokio::task::spawn_blocking(move || me.end_leftovers(&pane)).await;
    }

    /// A harness that waits to be signed in: one that still does after a while cannot run its
    /// task, which goes to its member's backup. Not at once: agy asks to sign in for a moment
    /// as it starts.
    fn signs_in(self: &Arc<Self>, key: PaneKey, pane_id: &str, pane: &Arc<PaneHandle>, root: &cf_proto::Osc7501Record) {
        if key.task.is_none() || root.state != ProgramState::Blocked || root.kind != Some(cf_proto::BlockedKind::Auth) {
            return;
        }
        let wait_ms = self
            .slots()
            .get(&key)
            .and_then(|slot| slot.live.as_ref())
            .and_then(|live| self.harnesses.get(live.started_on.0.as_str()))
            .map_or(SIGN_IN_STANDS.as_millis() as u64, |h| h.meta().timing.sign_in_stands_ms);
        let (me, pane_id, pane) = (Arc::clone(self), pane_id.to_owned(), Arc::clone(pane));
        self.rt.spawn(async move {
            tokio::time::sleep(Duration::from_millis(wait_ms)).await;
            let _ = tokio::task::spawn_blocking(move || {
                let still = pane.snapshot().root_status.is_some_and(|root| {
                    root.state == ProgramState::Blocked && root.kind == Some(cf_proto::BlockedKind::Auth)
                });
                let its = me
                    .slots()
                    .get(&key)
                    .and_then(|slot| slot.live.as_ref())
                    .is_some_and(|live| live.pane_id == pane_id);
                if still && its {
                    me.moved_to_backup(key, "its harness waits to be signed in");
                }
            })
            .await;
        });
    }

    /// What a terminal's harness reports now: its state, and the line of text it sent with it.
    fn reported(self: &Arc<Self>, key: PaneKey, pane_id: &str, report: Option<(ProgramState, Option<String>)>) {
        let member_id = key.member;
        let (state, line) = match report {
            Some((state, line)) => (Some(state), line),
            None => (None, None),
        };
        // A turn that ended without refusal check whose reply is read from the harness transcript.
        let mut from_record_turn_end = None;
        // A coordinator's turn that ended cleanly: check its record asynchronously for a provider
        // quota/credit refusal so the person receives a durable attention alert (`ARCH-21`).
        let mut coordinator_refusal = None;
        // A worker's turn that ended in the middle of its task with nothing to say of it: its
        // provider may have refused it (quota, credit), as its harness's record says. That is
        // read first, outside everything held, and the board's rule waits for it.
        let mut refusal_first = None;
        // Its harness just entered an error spell of its own, named by its sequence number.
        let mut errored = None;
        // A turn of a harness that names its conversation in its record ended: whose
        // conversation, its harness, and the model and effort its terminal was started on.
        let mut named_in_record = None;
        // A turn of such a harness began: the same, for the name its log gives.
        let mut named_in_log = None;
        {
            let mut slots = self.slots();
            let Some(live) =
                slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| live.pane_id == pane_id)
            else {
                return;
            };
            // A harness that asks the person something in the middle of a turn reports that
            // it waits, and that it works again once it is answered: the turn that asked
            // goes on (the telling knows; see `Telling::in_turn`). Taken for a new turn, what
            // the turn was brought was forgotten, and a second read brought the next message.
            let before_state = live.telling.state();
            let was_in_turn = live.telling.in_turn();
            let turn_ended = live.telling.status(self.now_ms(), state);
            // Its harness is up: the conversation it was started on is one to come back to.
            // Kept in the store, for a host that comes after this one.
            if live.telling.idle_seen() {
                if let Some((of_task, harness, name)) = live.to_keep.take() {
                    let ledger = self.board.ledger();
                    warn_err(
                        "conversation_set",
                        ledger.conversation_set(member_id, of_task, &harness, &name, SystemClock.now_ms()),
                    );
                    let runs = &live.started_on.1;
                    warn_err(
                        "conversation_launched",
                        ledger.conversation_launched(
                            member_id,
                            of_task,
                            runs.model.as_deref(),
                            runs.effort.as_deref(),
                            SystemClock.now_ms(),
                        ),
                    );
                }
            }
            if live.telling.in_turn() && !was_in_turn {
                live.turn_began_ms = Some(SystemClock.now_ms());
                live.read_this_turn = None;
                live.refusal_seq = live.refusal_seq.wrapping_add(1);
                live.refusal_check = false;
                // Its harness has taken a line in the conversation its log names now.
                named_in_log = live.named_by_its_record.clone().map(|(of_task, harness)| {
                    (of_task, harness, live.started_on.1.model.clone(), live.started_on.1.effort.clone())
                });
            }
            // A turn that ended (not as the host itself ends): a harness that names its
            // conversation in its record has written it there by now.
            let closing = self.closing.load(std::sync::atomic::Ordering::SeqCst);
            if was_in_turn && !live.telling.in_turn() && !closing {
                named_in_record = live.named_by_its_record.clone().map(|(of_task, harness)| {
                    (of_task, harness, live.started_on.1.model.clone(), live.started_on.1.effort.clone())
                });
            }
            // A Chief's or a lead's is kept in the store as well: a host started again knows a
            // turn was cut as it ended, for a Switch.
            match (was_in_turn, live.telling.in_turn()) {
                _ if key.task.is_some() => {}
                (false, true) => {
                    let _ = self
                        .board
                        .ledger()
                        .turn_began(member_id, live.turn_began_ms.unwrap_or_else(|| SystemClock.now_ms()));
                }
                // Not as the host itself ends: the turn was cut by that, and the next host is to
                // know it. What was said in it is copied.
                (true, false) if !closing => {
                    let _ = self.board.ledger().turn_ended(member_id);
                    // One named in its record is copied once its name is read there.
                    if named_in_record.is_none() {
                        if let Ok(Some((harness, name))) = self.board.ledger().conversation_of(member_id, None) {
                            self.copy_said_soon(vec![said::Conversation { member_id, harness, name }]);
                        }
                    }
                }
                _ => {}
            }
            if state == Some(ProgramState::Error) {
                if before_state != Some(ProgramState::Error) {
                    live.error_seq = live.error_seq.wrapping_add(1);
                    live.error_check = true;
                    errored = Some(live.error_seq);
                }
            } else {
                live.error_check = false;
                if before_state == Some(ProgramState::Error) {
                    live.error_seq = live.error_seq.wrapping_add(1);
                }
            }
            if turn_ended && key.task.is_some() && self.board.work_under_way(member_id, key.task).unwrap_or(false) {
                live.read_this_turn = None;
                live.refusal_seq = live.refusal_seq.wrapping_add(1);
                live.refusal_check = true;
                refusal_first =
                    Some((live.last_reply.clone(), live.turn_began_ms, live.refusal_seq, live.last_seen_reply));
            } else if turn_ended {
                live.read_this_turn = None;
                if key.task.is_none() && !closing {
                    coordinator_refusal = Some((live.turn_began_ms, live.refusal_seq));
                }
                // A turn that ended with the task unfinished is nudged, once, by the board's
                // rule. Done while this pane is still known to be the member's: a report that
                // comes late does not count for the pane that follows it.
                match live.last_reply.clone() {
                    None => {
                        let _ = self.board.turn_ended(member_id, key.task);
                    }
                    // What the agent said came with this very report: it is this turn's.
                    // A report carries one line: the first of what was said.
                    Some(LastReply::WithReport) => {
                        let _ = self.board.turn_ended_saying_its_first_line(member_id, key.task, line.as_deref());
                    }
                    // Unified transcript-based last reply (`ARCH-14`): read off-lock via
                    // `spawn_blocking`, falling back to the OSC 7501 status line when the session
                    // id is not yet known.
                    Some(LastReply::FromRecord) => {
                        from_record_turn_end = Some((live.turn_began_ms, live.last_seen_reply));
                    }
                }
            }
        }
        if let Some((began, prev)) = from_record_turn_end {
            self.rt.spawn(Arc::clone(self).turn_ended_from_record(key, pane_id.to_owned(), line.clone(), began, prev));
        }
        if let Some((began, seq)) = coordinator_refusal {
            self.rt.spawn(Arc::clone(self).check_coordinator_refusal(key, pane_id.to_owned(), began, seq));
        }
        if let Some((of_task, harness, model, effort)) = named_in_log {
            self.name_from_its_record_soon(key, of_task, harness, (model, effort), NamedIn::Log);
        }
        if let Some((of_task, harness, model, effort)) = named_in_record {
            self.name_from_its_record_soon(key, of_task, harness, (model, effort), NamedIn::Record);
        }
        if let Some((last_reply, began, refusal_seq, prev)) = refusal_first {
            self.rt.spawn(Arc::clone(self).turn_ended_unless_refused(
                key,
                pane_id.to_owned(),
                last_reply,
                line.clone(),
                began,
                refusal_seq,
                prev,
            ));
        }
        // What runs under its terminal is written down at each report: its harness as it
        // is once started, and what a turn has running as it begins and ends.
        if self.identities.is_some() {
            let me = Arc::clone(self);
            self.rt.spawn_blocking(move || me.write_down_processes(&[member_id]));
        }
        // An error of the harness's own, with work under way: whoever decides on the task is
        // told, once for the round, and the task is left as it is. (A question that waits
        // for the person is not an error: it waits, and nobody else is told.) Not at the
        // first report: a harness that tries again by itself a moment later has got over
        // it, and a note of an error ahead of the worker's result would send whoever reads
        // it after something that is over. It is told when the error still stands.
        if let Some(error_seq) = errored {
            self.rt.spawn(Arc::clone(self).told_of_an_error_that_stands(key, pane_id.to_owned(), line, error_seq));
        }
        self.wake.notify_one();
        self.announce(member_id);
    }

    /// Tells of a harness's own error once it has stood for a moment: the same terminal
    /// still reports it. The board's rule says whether there is work under way, and whether
    /// the round was told of already. Once the check is done and the task was not moved away,
    /// the turn the error ended is closed and the pane may take a new message (harnesses such
    /// as Devin stay in `error` at their prompt until the next message is sent).
    async fn told_of_an_error_that_stands(
        self: Arc<Self>,
        key: PaneKey,
        pane_id: String,
        said: Option<String>,
        error_seq: u64,
    ) {
        tokio::time::sleep(ERROR_STANDS).await;
        // When the turn the error ended began, where one did in this terminal.
        let Some(began) = self
            .slots()
            .get(&key)
            .and_then(|slot| slot.live.as_ref())
            .filter(|live| {
                live.pane_id == pane_id
                    && live.error_seq == error_seq
                    && live.telling.state() == Some(ProgramState::Error)
            })
            .map(|live| live.turn_began_ms)
        else {
            return;
        };
        let said = self
            .panes
            .get(&pane_id)
            .and_then(|pane| pane.snapshot().root_status)
            .filter(|root| root.state == ProgramState::Error)
            .and_then(|root| root.msg)
            .or(said);
        // Its member cannot run the task: it goes to the member's backup, and whoever owns
        // it is told of that instead. Where its provider refused it for quota or credit, as
        // its harness's record says, that is why.
        let me = Arc::clone(&self);
        let refusal = tokio::task::spawn_blocking(move || me.refusal_of(key, began)).await.ok().flatten();
        let me = Arc::clone(&self);
        let _ = tokio::task::spawn_blocking(move || {
            let still = me.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some_and(|live| {
                live.pane_id == pane_id
                    && live.error_seq == error_seq
                    && live.telling.state() == Some(ProgramState::Error)
            });
            if !still {
                return;
            }
            let now_ms = SystemClock.now_ms();
            let refused = refusal.as_ref().map(|refusal| Refused::of(refusal, now_ms));
            if let (Some(refusal), Some(refused)) = (refusal.as_ref(), refused.as_ref()) {
                if let Some(until) = refusal.resets_at_ms.filter(|at| *at > now_ms) {
                    warn_err("record_cooldown_error", me.board.record_cooldown(key.member, until, &refused.reason));
                }
            }
            let why = match (&refused, said.as_deref()) {
                (Some(refused), _) => refused.why(),
                (None, Some(said)) => format!("its harness reported an error: {said}"),
                (None, None) => "its harness reported an error".to_owned(),
            };
            if matches!(me.moved_to_backup(key, &why), FailoverOutcome::Moved | FailoverOutcome::Blocked) {
                return;
            }
            if key.task.is_none() {
                let attention_said = refused.as_ref().map(|r| r.said.as_str()).or(said.as_deref());
                warn_err(
                    "tell_coordinator_attention_error",
                    me.board.tell_coordinator_attention(key.member, &why, attention_said),
                );
            }
            let trouble = match &refused {
                Some(refused) => Trouble::Refused { why: &refused.reason, said: &refused.said },
                None => Trouble::HarnessError { said: said.as_deref() },
            };
            warn_err("tell_of_error_stood", me.board.tell_of(key.member, key.task, &trouble));
            let closing = me.closing.load(std::sync::atomic::Ordering::SeqCst);
            let mut named_in_record = None;
            let mut copy_now = None;
            {
                let mut slots = me.slots();
                if let Some(live) = slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| {
                    live.pane_id == pane_id
                        && live.error_seq == error_seq
                        && live.telling.state() == Some(ProgramState::Error)
                }) {
                    live.error_check = false;
                    let ended_turn = live.telling.error_stood(refused.is_none());
                    if ended_turn {
                        live.read_this_turn = None;
                        if !closing {
                            named_in_record = live.named_by_its_record.clone().map(|(of_task, harness)| {
                                (of_task, harness, live.started_on.1.model.clone(), live.started_on.1.effort.clone())
                            });
                            if key.task.is_none() {
                                let _ = me.board.ledger().turn_ended(key.member);
                                if named_in_record.is_none() {
                                    if let Ok(Some((harness, name))) =
                                        me.board.ledger().conversation_of(key.member, None)
                                    {
                                        copy_now = Some(said::Conversation { member_id: key.member, harness, name });
                                    }
                                }
                                if refused.is_none() {
                                    // A lead whose turn ended in a non-refusal error (such as Devin's
                                    // empty response) while holding an open feature with nothing out
                                    // gets the same single reminder as at a normal turn's end.
                                    let _ = me.board.turn_ended(key.member, None);
                                }
                            }
                        }
                    }
                }
            }
            if let Some((of_task, harness, model, effort)) = named_in_record {
                me.name_from_its_record_soon(key, of_task, harness, (model, effort), NamedIn::Record);
            }
            if let Some(conversation) = copy_now {
                me.copy_said_soon(vec![conversation]);
            }
            me.announce(key.member);
            // Whoever was written to (and this member, if a new message waits) is told in turn.
            me.wake.notify_one();
        })
        .await;
    }

    /// The end of a worker's turn in the middle of its task, with nothing to read and nothing
    /// said of it. Where its harness's record says its provider refused the turn for quota or
    /// credit, the task goes to the member's backup, or, with none, whoever decides on it is
    /// told once; the member is not reminded, as a reminder would be refused too. Otherwise the
    /// board's rule, as at any turn's end. Not once the pane is no longer the member's, or a new
    /// turn of it began.
    #[allow(clippy::too_many_arguments, reason = "turn-end refusal check parameters")]
    async fn turn_ended_unless_refused(
        self: Arc<Self>,
        key: PaneKey,
        pane_id: String,
        last_reply: Option<LastReply>,
        line: Option<String>,
        began: Option<u64>,
        refusal_seq: u64,
        prev_reply: Option<ReplyCursor>,
    ) {
        // Its harness writes the refusal into its record as the turn ends.
        tokio::time::sleep(REFUSAL_LOOK).await;
        let me = Arc::clone(&self);
        let mut refusal = tokio::task::spawn_blocking(move || me.refusal_of(key, began)).await.ok().flatten();
        // A refusal stands as long as an error must: a harness that tries again by itself a
        // moment later (Pi retries) has got over it, and its turn goes on. Read again then.
        if refusal.is_some() {
            tokio::time::sleep(ERROR_STANDS.saturating_sub(REFUSAL_LOOK)).await;
            let me = Arc::clone(&self);
            refusal = tokio::task::spawn_blocking(move || me.refusal_of(key, began)).await.ok().flatten();
        }
        // When not refused and configured for `LastReply::FromRecord`, read the agent's last
        // reply directly from its transcript (`ARCH-14`), with at most one brief retry if the
        // harness flushes slightly after reporting turn-end.
        let mut from_record: Option<String> = None;
        let mut cursor = prev_reply;
        if refusal.is_none() && last_reply == Some(LastReply::FromRecord) {
            let me = Arc::clone(&self);
            let (said, next_cursor) =
                tokio::task::spawn_blocking(move || me.last_reply_from_record(key, began, prev_reply))
                    .await
                    .ok()
                    .unwrap_or((None, prev_reply));
            from_record = said;
            cursor = next_cursor;
            if from_record.is_none() {
                let me = Arc::clone(&self);
                let counts = tokio::task::spawn_blocking(move || {
                    me.board.turn_end_counts(key.member, key.task).unwrap_or(false)
                })
                .await
                .unwrap_or(false);
                if counts {
                    tokio::time::sleep(RECORD_FLUSH_WAIT).await;
                    let me = Arc::clone(&self);
                    let (said, next_cursor) =
                        tokio::task::spawn_blocking(move || me.last_reply_from_record(key, began, prev_reply))
                            .await
                            .ok()
                            .unwrap_or((None, prev_reply));
                    from_record = said;
                    cursor = next_cursor;
                }
            }
        }
        let (me, pid) = (Arc::clone(&self), pane_id.clone());
        let _ = tokio::task::spawn_blocking(move || {
            me.turn_ended_as_known(
                key,
                &pid,
                refusal,
                last_reply,
                from_record.as_deref(),
                line.as_deref(),
                refusal_seq,
                cursor,
            );
            // Known, and done: clear `refusal_check` ONLY if this check's `refusal_seq` is still
            // current so a newer turn's check is never cleared early (`ARCH-09`).
            if let Some(live) = me
                .slots()
                .get_mut(&key)
                .and_then(|slot| slot.live.as_mut())
                .filter(|live| live.pane_id == pid && live.refusal_seq == refusal_seq)
            {
                live.refusal_check = false;
            }
            me.wake.notify_one();
            me.announce(key.member);
        })
        .await;
    }

    /// [`Board::turn_ended_unless_refused`], once the record was read: the task moved to the
    /// backup (or whoever decides on it told) on a refusal; otherwise the board's rule for the
    /// turn's end.
    #[allow(clippy::too_many_arguments, reason = "turn-end refusal check parameters")]
    fn turn_ended_as_known(
        &self,
        key: PaneKey,
        pane_id: &str,
        refusal: Option<cf_harness::record::Refusal>,
        last_reply: Option<LastReply>,
        from_record: Option<&str>,
        line: Option<&str>,
        refusal_seq: u64,
        cursor: Option<ReplyCursor>,
    ) {
        {
            let mut slots = self.slots();
            let Some(live) = slots.get_mut(&key).and_then(|slot| slot.live.as_mut()) else {
                return;
            };
            if live.pane_id != pane_id || live.refusal_seq != refusal_seq || live.telling.in_turn() {
                return;
            }
            if cursor.is_some() {
                live.last_seen_reply = cursor;
            }
        }
        if let Some(refusal) = refusal {
            let now_ms = SystemClock.now_ms();
            let refused = Refused::of(&refusal, now_ms);
            if let Some(until) = refusal.resets_at_ms.filter(|at| *at > now_ms) {
                warn_err("record_cooldown_turn_end", self.board.record_cooldown(key.member, until, &refused.reason));
            }
            if self.moved_to_backup(key, &refused.why()) == FailoverOutcome::NotEligible {
                warn_err(
                    "tell_of_refused",
                    self.board.tell_of(
                        key.member,
                        key.task,
                        &Trouble::Refused { why: &refused.reason, said: &refused.said },
                    ),
                );
            }
            return;
        }
        match last_reply {
            None => {
                warn_err("turn_ended_known", self.board.turn_ended(key.member, key.task));
            }
            Some(LastReply::WithReport) => {
                warn_err(
                    "turn_ended_saying_first_line",
                    self.board.turn_ended_saying_its_first_line(key.member, key.task, line),
                );
            }
            Some(LastReply::FromRecord) => match from_record {
                Some(said) => {
                    warn_err(
                        "turn_ended_saying_record",
                        self.board.turn_ended_saying(key.member, key.task, Some(said)),
                    );
                }
                None if line.is_some() => {
                    warn_err(
                        "turn_ended_saying_first_line_fallback",
                        self.board.turn_ended_saying_its_first_line(key.member, key.task, line),
                    );
                }
                None => {
                    warn_err("turn_ended_saying_none", self.board.turn_ended_saying(key.member, key.task, None));
                }
            },
        }
    }

    /// Reads the last `Who::Agent` reply written in the current turn from the harness's own
    /// transcript record (`ARCH-14`), returning `(reply, updated_cursor)`.
    fn last_reply_from_record(
        &self,
        key: PaneKey,
        since_ms: Option<u64>,
        prev: Option<ReplyCursor>,
    ) -> (Option<String>, Option<ReplyCursor>) {
        let ledger = self.board.ledger();
        let Some(member) = ledger.member(key.member).ok().flatten() else {
            return (None, prev);
        };
        let Some(folders) = crate::history::Folders::of(&self.cfg.env) else {
            return (None, prev);
        };
        let Some(project) = ledger.project(member.project_id).ok().flatten() else {
            return (None, prev);
        };
        let cwd = cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
        let launch_dir = self.launch_dir(&project, &member, key);
        let place = folders.place(&cwd, Some(&launch_dir));
        let (harness_id, name) = match ledger.conversation_of(member.id, key.task).ok().flatten() {
            Some((on, name)) => (on, name),
            None => {
                // Harnesses that name their conversation inside their export (e.g. Devin) may
                // write the export right as turn 1 ends before the async recorder commits it.
                let Some(h) = self.harnesses.get(member.harness.as_str()) else {
                    return (None, prev);
                };
                let Some(name) = crate::history::name_in_record(h.as_ref(), &place) else {
                    return (None, prev);
                };
                (member.harness.clone(), name)
            }
        };
        let Some(harness) = self.harnesses.get(harness_id.as_str()) else {
            return (None, prev);
        };
        let Ok((text, cut)) = crate::history::record_text(harness.as_ref(), &place, &name, REFUSAL_MOST) else {
            return (None, prev);
        };
        let entries = harness.record_entries(&text);
        let agent_count =
            entries.iter().filter(|e| e.who == cf_harness::record::Who::Agent && !e.text.trim().is_empty()).count();
        // If a Person prompt appeared after the last Agent reply, this turn produced no reply.
        let last_speaker = entries.iter().rev().find(|e| {
            matches!(e.who, cf_harness::record::Who::Person | cf_harness::record::Who::Agent)
                && !e.text.trim().is_empty()
        });
        let Some(entry) = last_speaker.filter(|e| e.who == cf_harness::record::Who::Agent) else {
            return (None, prev);
        };
        let trimmed = entry.text.trim();
        let hash = fnv1a_64(trimmed.as_bytes());
        let cursor = Some((agent_count, entry.at_ms, hash));
        if let Some((prev_count, _prev_at, _prev_hash)) = prev {
            if !cut && agent_count <= prev_count {
                return (None, cursor);
            }
        } else if let (Some(since), Some(at)) = (since_ms, entry.at_ms) {
            // For harnesses with whole-second timestamps (at % 1000 == 0), allow up to 999ms rounding.
            let slack = if at % 1000 == 0 { 999 } else { 0 };
            if at.saturating_add(slack) < since {
                return (None, cursor);
            }
        }
        (Some(trimmed.to_owned()), cursor)
    }

    /// Non-blocking check after a coordinator's turn ends for a quota/credit refusal recorded in
    /// its transcript, alerting the person if one stands (`ARCH-21`).
    async fn check_coordinator_refusal(
        self: Arc<Self>,
        key: PaneKey,
        pane_id: String,
        began: Option<u64>,
        refusal_seq: u64,
    ) {
        tokio::time::sleep(REFUSAL_LOOK).await;
        let me = Arc::clone(&self);
        let mut refusal = tokio::task::spawn_blocking(move || me.refusal_of(key, began)).await.ok().flatten();
        if refusal.is_some() {
            tokio::time::sleep(ERROR_STANDS.saturating_sub(REFUSAL_LOOK)).await;
            let me = Arc::clone(&self);
            refusal = tokio::task::spawn_blocking(move || me.refusal_of(key, began)).await.ok().flatten();
        }
        let Some(refusal) = refusal else {
            return;
        };
        let me = Arc::clone(&self);
        let _ = tokio::task::spawn_blocking(move || {
            let still = me.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some_and(|live| {
                live.pane_id == pane_id && live.refusal_seq == refusal_seq && !live.telling.in_turn()
            });
            if !still {
                return;
            }
            let refused = Refused::of(&refusal, SystemClock.now_ms());
            warn_err(
                "tell_coordinator_attention_refusal",
                me.board.tell_coordinator_attention(key.member, &refused.why(), Some(&refused.said)),
            );
            me.announce(key.member);
        })
        .await;
    }

    /// Off-lock turn-end reply reader for non-refusal-checked turns (`LastReply::FromRecord`).
    async fn turn_ended_from_record(
        self: Arc<Self>,
        key: PaneKey,
        pane_id: String,
        line: Option<String>,
        began: Option<u64>,
        prev_reply: Option<ReplyCursor>,
    ) {
        let me = Arc::clone(&self);
        let (mut said, mut cursor) =
            tokio::task::spawn_blocking(move || me.last_reply_from_record(key, began, prev_reply))
                .await
                .ok()
                .unwrap_or((None, prev_reply));
        if said.is_none() {
            let me = Arc::clone(&self);
            let counts =
                tokio::task::spawn_blocking(move || me.board.turn_end_counts(key.member, key.task).unwrap_or(false))
                    .await
                    .unwrap_or(false);
            if counts {
                tokio::time::sleep(RECORD_FLUSH_WAIT).await;
                let me = Arc::clone(&self);
                let (retry_said, retry_cursor) =
                    tokio::task::spawn_blocking(move || me.last_reply_from_record(key, began, prev_reply))
                        .await
                        .ok()
                        .unwrap_or((None, prev_reply));
                said = retry_said;
                cursor = retry_cursor;
            }
        }
        let me = Arc::clone(&self);
        let _ = tokio::task::spawn_blocking(move || {
            {
                let mut slots = me.slots();
                let Some(live) = slots
                    .get_mut(&key)
                    .and_then(|slot| slot.live.as_mut())
                    .filter(|live| live.pane_id == pane_id && !live.telling.in_turn())
                else {
                    return;
                };
                if cursor.is_some() {
                    live.last_seen_reply = cursor;
                }
            }
            match said.as_deref() {
                Some(said) => {
                    let _ = me.board.turn_ended_saying(key.member, key.task, Some(said));
                }
                None if line.is_some() => {
                    let _ = me.board.turn_ended_saying_its_first_line(key.member, key.task, line.as_deref());
                }
                None => {
                    let _ = me.board.turn_ended_saying(key.member, key.task, None);
                }
            }
            me.wake.notify_one();
            me.announce(key.member);
        })
        .await;
    }

    /// The refusal its provider ended the last turn in the terminal of `key` with (quota or
    /// credit), as its harness's record says it: one written since `since_ms`, where that is
    /// known. None where it ended otherwise, or the record cannot be read.
    fn refusal_of(&self, key: PaneKey, since_ms: Option<u64>) -> Option<cf_harness::record::Refusal> {
        let ledger = self.board.ledger();
        let member = ledger.member(key.member).ok().flatten()?;
        let (on, name) = ledger.conversation_of(member.id, key.task).ok().flatten()?;
        let harness = self.harnesses.get(on.as_str())?;
        let folders = crate::history::Folders::of(&self.cfg.env)?;
        let project = ledger.project(member.project_id).ok().flatten()?;
        let cwd = cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
        let launch_dir = self.launch_dir(&project, &member, key);
        let (text, _) =
            crate::history::record_text(harness.as_ref(), &folders.place(&cwd, Some(&launch_dir)), &name, REFUSAL_MOST)
                .ok()?;
        let refusal = harness.record_refusal(&text)?;
        // An earlier turn's is not this one's.
        let this_turns = match (since_ms, refusal.at_ms) {
            (Some(since), Some(at)) => at.saturating_add(REFUSAL_CLOCK_SLACK_MS) >= since,
            _ => true,
        };
        this_turns.then_some(refusal)
    }

    fn pane_ended(&self, key: PaneKey, pane_id: &str) {
        let member_id = key.member;
        // Given up on: the board starts it no more.
        let gave_up: Option<String>;
        let replaced_ended: Option<String>;
        let revoked_grant: String;
        {
            let mut slots = self.slots();
            let Some(slot) = slots.get_mut(&key) else {
                return;
            };
            // A pane the board itself ended (its task was accepted) is no longer the member's.
            let Some(live) = slot.live.take_if(|live| live.pane_id == pane_id) else {
                return;
            };
            revoked_grant = live.grant;
            if key.task.is_none() && !self.closing.load(std::sync::atomic::Ordering::SeqCst) {
                let _ = self.board.ledger().turn_ended(member_id);
            }
            // A terminal that was started to take a conversation up and ended before it got
            // as far as idle could not take it up (the harness has no conversation by that
            // name: it never had a turn, or was not saved). Not counted as a start that
            // failed: the name is forgotten, and the member is started once more, on a new
            // conversation.
            if let (Some(of_task), false) = (live.took_up, live.telling.idle_seen()) {
                let _ = self.board.ledger().conversation_forget(member_id, of_task);
                slot.start_as_new = true;
                slot.note = Some(NEW_CONVERSATION.to_owned());
                // What was done about what the terminals before it left is still to be
                // said: the start that follows finds nothing more to do about it.
                slot.ended_before = live.ended_at_start.clone();
                let old_ended = slot.ended_pane.replace(live.pane_id);
                drop(slots);
                let _ = self.board.ledger().run_grant_revoke_token(&revoked_grant, SystemClock.now_ms());
                self.input_owner.forget(pane_id);
                self.drop_ended_pane(old_ended);
                self.wake.notify_one();
                self.announce(member_id);
                return;
            }
            // Whatever was said of the terminal that is gone is over.
            slot.note = None;
            // A pane is started for a member that has something to read. One that ended with
            // nothing read is counted, whether it got as far as idle or not.
            slot.failed_starts = if live.has_read { 0 } else { slot.failed_starts + 1 };
            if slot.failed_starts >= START_TRIES {
                slot.start_error = Some(if live.telling.idle_seen() {
                    format!("its harness ended {START_TRIES} times in a row without reading")
                } else {
                    format!("its harness ended at start {START_TRIES} times in a row")
                });
            } else if !live.has_read && !live.telling.idle_seen() {
                // It never got as far as idle: it ended as it started. Said at once, for a
                // member with nothing to read is not started a second time, and would sit
                // there with no terminal and no reason.
                slot.start_error = Some(ENDED_AS_IT_STARTED.to_owned());
            }
            gave_up = slot.start_error.clone().filter(|_| slot.failed_starts >= START_TRIES);
            slot.moving = gave_up.is_some() && key.task.is_some();
            replaced_ended = slot.ended_pane.replace(live.pane_id);
        }
        warn_err(
            "revoke_grant_on_pane_end",
            self.board.ledger().run_grant_revoke_token(&revoked_grant, SystemClock.now_ms()),
        );
        tracing::info!(member_id, task_id = key.task, pane_id, "member terminal ended");
        self.input_owner.forget(pane_id);
        self.drop_ended_pane(replaced_ended);
        // Its member cannot run its task: the task goes to the member's backup, if it has one.
        if let Some(why) = gave_up {
            if matches!(self.moved_to_backup(key, &why), FailoverOutcome::Moved | FailoverOutcome::Blocked) {
                return;
            }
        }
        // It ended by itself (a terminal the person stopped, or one whose task was accepted,
        // was no longer the member's above). In the middle of its task with nothing to read,
        // nothing starts it again: whoever decides on the task is told, once.
        if !self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            if let Ok(Some(member)) = self.board.ledger().member(member_id) {
                if let Ok(Some(_)) = self.board.under_way_with_nothing_to_read(&member, key.task) {
                    warn_err(
                        "tell_of_terminal_ended",
                        self.board.tell_of(member_id, key.task, &Trouble::TerminalEnded),
                    );
                }
            }
        }
        // What that pane was told went with it: the next one's telling starts with nothing.
        self.announce(member_id);
    }

    fn announce(&self, member_id: i64) {
        if let Ok(Some(member)) = self.board.ledger().member(member_id) {
            if let Ok(Some(project)) = self.board.ledger().project(member.project_id) {
                self.touched(&project);
            }
        }
    }

    // Views

    /// A member as the board shows it, with each of its terminals. Why it is not getting on is
    /// said to whoever reads: to the person with what the person can do; to a member's agent,
    /// which can neither start a member nor look at a terminal, with what it can.
    fn member_view(&self, member: &Member, for_the_person: bool) -> Result<MemberView, BoardError> {
        let ledger = self.board.ledger();
        let unread = ledger.unread_for_member(member.id)?;
        let runs = self.runs_on(member);
        let keys = self.keys_of(member);
        let first = keys.first().copied().unwrap_or(PaneKey::own(member.id));
        let mut shown = Vec::with_capacity(keys.len());
        for key in &keys {
            shown.push((*key, self.terminal_shown(member, *key, for_the_person)?));
        }
        let restarts_at_rest =
            self.slots().get(&PaneKey::own(member.id)).is_some_and(|slot| slot.change_at_rest && slot.live.is_some());
        let switching_to = self.board.ledger().switch_of(member.id)?.map(|switch| {
            RunsOn { model: switch.model, model_name: switch.model_name, effort: switch.effort, args: Vec::new() }
                .words(&switch.harness)
        });
        // Said only of a terminal that runs on something else than the member does now.
        let started_on = self
            .slots()
            .get(&first)
            .and_then(|slot| slot.live.as_ref())
            .map(|live| &live.started_on)
            .filter(|(harness, was)| *harness != member.harness || *was != runs)
            .map(|(harness, was)| was.words(harness));
        // Of the terminals that run now: how each came to be on the conversation it is on, and
        // what was done about what the terminals before it left running; a task's with the task.
        let note: Vec<String> = keys
            .iter()
            .filter_map(|key| {
                let slots = self.slots();
                let slot = slots.get(key)?;
                slot.live.as_ref()?;
                let said: Vec<String> = [slot.note.clone(), slot.live.as_ref().and_then(|live| live.left.clone())]
                    .into_iter()
                    .flatten()
                    .collect();
                if said.is_empty() {
                    return None;
                }
                let said = said.join("; ");
                Some(match key.task {
                    Some(task) if keys.len() > 1 => format!("{}: {said}", cf_proto::board::task_label(task)),
                    _ => said,
                })
            })
            .collect();
        let (pane_id, running, status, held) = shown
            .first()
            .map(|(_, shown)| (shown.pane_id.clone(), shown.running, shown.status.clone(), shown.held.clone()))
            .unwrap_or_default();
        let terminals = shown
            .into_iter()
            .filter_map(|(key, shown)| {
                Some(TerminalView {
                    task: key.task.map(cf_proto::board::task_label),
                    pane_id: shown.pane_id?,
                    running: shown.running,
                    status: shown.status,
                    held: shown.held,
                })
            })
            .collect();
        let backup_of = match member.backup_of {
            Some(of) => ledger.member(of)?.map(|of| of.name),
            None => None,
        };
        Ok(MemberView {
            name: member.name.clone(),
            role: member.role,
            own_hands: member.own_hands,
            tier: member.tier,
            roles: member.roles.clone(),
            backup_of,
            harness: member.harness.clone(),
            model: runs.model,
            effort: runs.effort,
            model_name: runs.model_name,
            args: runs.args,
            pane_id,
            running,
            status,
            unread: u32::try_from(unread.len()).unwrap_or(u32::MAX),
            held,
            stopped: member.stopped,
            started_on: started_on.filter(|_| running),
            restarts_at_rest: restarts_at_rest && running,
            switching_to,
            note: (!note.is_empty()).then(|| note.join("; ")),
            terminals,
        })
    }

    /// One terminal of a member's as the board shows it: its pane (running, or ended with its
    /// last screen kept), what its harness reports, and why it is not getting on, when it is
    /// not.
    fn terminal_shown(&self, member: &Member, key: PaneKey, for_the_person: bool) -> Result<Shown, BoardError> {
        let unread = self.board.waiting_for(key.member, key.task)?;
        // What it is to be brought next: the telling is of that one.
        let newest = self.next_unread(key);
        let has_place = self.has_place_for(member, key);
        let (pane_id, start_error) = {
            let slots = self.slots();
            let slot = slots.get(&key);
            (
                slot.and_then(|s| s.live.as_ref().map(|live| live.pane_id.clone()).or_else(|| s.ended_pane.clone())),
                slot.and_then(|s| s.start_error.clone()),
            )
        };
        // The command that shows its last screen: a task's names the task.
        let screen = match key.task {
            Some(task) if !member.role.coordinates() => {
                format!("cf4 screen {} {}", member.name, cf_proto::board::task_label(task))
            }
            _ => format!("cf4 screen {}", member.name),
        };
        let start_error = start_error.map(|why| {
            if why != ENDED_AS_IT_STARTED {
                why
            } else if for_the_person {
                format!("{why}; its last screen: {screen}")
            } else {
                format!("{why}; only the person can look at its terminal")
            }
        });
        let live = pane_id
            .as_deref()
            .and_then(|id| self.panes.get(id))
            .map(|pane| pane.snapshot())
            .filter(|snapshot| snapshot.alive);
        let running = live.is_some();
        let status = live.and_then(|snapshot| snapshot.root_status);
        // In a paused project no terminal is started by the board: said of each terminal that
        // would run (not of a member the person stopped, nor of a worker with no task).
        let waits_for_resume = !running && !member.stopped && self.is_paused(member.project_id) && has_place;
        let held = if waits_for_resume {
            Some(if for_the_person {
                "the project is paused; resume it with: cf4 project resume".to_owned()
            } else {
                "the project is paused; only the person can resume it".to_owned()
            })
        } else if unread == 0 {
            // Nothing waits to be read there, so nothing would start a terminal for it. One
            // that is needed all the same says so: the last start failed, or the terminal is
            // gone in the middle of its task. The person starts it.
            // Only of a terminal that has work to be started for: the Chief's, or a task's.
            if running || member.stopped || !has_place {
                None
            } else if let Some(why) = start_error {
                Some(why)
            } else {
                self.board.under_way_with_nothing_to_read(member, key.task)?.map(|task| {
                    let task = cf_proto::board::task_label(task.id);
                    if for_the_person {
                        format!(
                            "its terminal is gone while {task} is under way; start it again \
                             with: cf4 team start {}",
                            member.name
                        )
                    } else {
                        format!(
                            "its terminal is gone while {task} is under way; a line to it \
                             starts it again: cf4 say {} \"<text>\"",
                            member.name
                        )
                    }
                })
            }
        } else if !has_place {
            // A worker with no task has no terminal, stopped or not, and nothing to run
            // would bring one up.
            Some("it holds no task; it reads what waits with its next task".to_owned())
        } else if member.stopped {
            Some(if for_the_person {
                format!("you stopped it; start it again with: cf4 team start {}", member.name)
            } else {
                "the person stopped it; only the person can start it".to_owned()
            })
        } else {
            let from_pane = self
                .slots()
                .get(&key)
                .and_then(|slot| slot.live.as_ref())
                .map(|live| live.telling.held(self.now_ms(), newest));
            // Where looking at its terminal is what helps, the board says how to the
            // person; a member's agent cannot look, and is told who can.
            let look = |why: &str| {
                if for_the_person {
                    format!("{why}; see: {screen}")
                } else {
                    format!("{why}; only the person can look at its terminal")
                }
            };
            let reason = |why: Hold| {
                if for_the_person {
                    why.reason()
                } else {
                    why.reason_for_a_member()
                }
            };
            match from_pane {
                Some(Some(
                    why @ (Hold::Silent
                    | Hold::ToldNotStarted
                    | Hold::ToldNotRead
                    | Hold::ScreenOpen
                    | Hold::DoorNotTaken),
                )) => Some(look(reason(why))),
                Some(why) => why.map(|why| reason(why).to_owned()),
                None => Some(match start_error {
                    Some(why) if why.contains("without reading") => look(&why),
                    Some(why) => why,
                    None => Hold::NoPane.reason().to_owned(),
                }),
            }
        };
        Ok(Shown { pane_id, running, status, held })
    }

    fn view(&self, project: &Project, caller: &Caller) -> Result<BoardView, BoardError> {
        // Read before the board is: the board may then be newer than its number says, which
        // costs one more asking, and never older.
        let change = self.changes.load(std::sync::atomic::Ordering::SeqCst);
        let ledger = self.board.ledger();
        let mut members = Vec::new();
        for member in ledger.members(project.id)? {
            members.push(self.member_view(&member, matches!(caller, Caller::Person))?);
        }
        let raw_tasks = ledger.tasks(project.id)?;
        let tasks = self.board.task_views(project.id, &raw_tasks)?;
        Ok(BoardView {
            project: self.project_shown(project, caller),
            members,
            tasks,
            unread_for_you: u32::try_from(ledger.unread_for_person(project.id)?.len()).unwrap_or(u32::MAX),
            change,
        })
    }
}
