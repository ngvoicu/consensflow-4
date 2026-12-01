//! The board as the host runs it: the rules (`cf-engine`) joined to real panes and each
//! harness's adapter.
//!
//! A member's pane is started when the member has something to read and no pane is running, in
//! the project's own folder: the Chief's always, a worker's while it holds a task. A pane is
//! told it has something to read only when `cf_engine::may_point` allows it; the receipt is
//! the agent's own `cf4 inbox` call.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use cf_base::env::Env;
use cf_base::time::{Clock as _, SystemClock};
use cf_engine::{
    text, Board, BoardError, Caller, GaveUp, Hold, Step, Telling, Trouble, Way,
};
use cf_harness::{Conversation, DeliveryDoor, Harness, LastReply, McpServer, Named, MemberLaunch};
use cf_ledger::{Ledger, Project, Member};
use cf_panes::{PaneConfig, PaneEvent, PaneHandle};
use cf_proto::board::{parse_label, HarnessView};
use cf_proto::{
    BoardCall, BoardReply, BoardView, ProgramState, MemberRole, MemberView,
};
use tokio::sync::{broadcast, Notify};
use uuid::Uuid;

use crate::registry::PaneRegistry;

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

/// Whether a call only looks. A call that only looks changes nothing and announces nothing.
fn only_looks(call: &BoardCall) -> bool {
    matches!(
        call,
        BoardCall::Show
            | BoardCall::ProjectList
            | BoardCall::Harnesses
            | BoardCall::TaskShow { .. }
            | BoardCall::ForYou
    )
}

/// The exit code of a host a test stopped at a step of a change (`BoardConfig::crash_at`).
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
    /// of what a crash there leaves. `None` outside a test.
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
    door: DeliveryDoor,
    /// Everything that decides when and how this pane is told: `cf_engine::telling`.
    telling: Telling,
    /// The harness's own command is being run for this pane; nothing else is done meanwhile.
    command_running: bool,
    /// Whether the agent has been given the member's role text.
    briefed: bool,
    /// Whether the agent has read its inbox in this pane. With its first read it is told
    /// the task its member holds, as it stands; and a pane that ends with nothing read did not
    /// do what it was started for.
    has_read: bool,
    /// What it was started on: the member's harness, model and arguments at that moment. A
    /// member changed since runs this until its next start.
    started_on: (String, Option<String>, Vec<String>),
    /// How its harness hands over the agent's last reply as a turn ends, when it has a way.
    last_reply: Option<LastReply>,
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

/// How often, and how long apart, a reply that was not there as a turn ended is looked for
/// again: a harness may hand it over a moment after it reports the turn's end.
const SAID_LOOKS: u32 = 15;
const SAID_LOOK_EVERY: Duration = Duration::from_millis(100);
/// The most of a reply's file that is read; what is kept of it is far less.
const SAID_READ_MOST: u64 = 64 * 1024;

/// What the agent said in the turn that began at `began`: the file's text, if it was left
/// since. One left by an earlier turn says nothing of this one.
fn said_since(path: &Path, began_ms: Option<u64>) -> Option<String> {
    use std::io::Read as _;
    let began_ms = u128::from(began_ms?);
    let left = std::fs::metadata(path).ok()?.modified().ok()?;
    let left_ms = left.duration_since(UNIX_EPOCH).ok()?.as_millis();
    if left_ms < began_ms {
        return None;
    }
    let mut text = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(SAID_READ_MOST)
        .read_to_end(&mut text)
        .ok()?;
    Some(String::from_utf8_lossy(&text).into_owned())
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

/// What it takes to write a terminal's processes down as the system tells them apart: the
/// name of this run of the machine, and the host's own unique id.
struct Identities {
    boot: String,
    me: u64,
    /// A signal sent by number and version reaches that process and no other here: tried
    /// on a child of the host's own. Without it nothing is ended, only listed.
    signals: bool,
}

impl Identities {
    /// `None` on a system where none of it can be read, or where the reading fails its own
    /// check: nothing is written down then, and nothing is said to be anyone's by it.
    fn read() -> Option<Self> {
        if !cf_process::identity::works() {
            return None;
        }
        Some(Self {
            boot: cf_process::identity::boot()?,
            me: cf_process::identity::of(std::process::id())?.unique,
            signals: cf_process::identity::signals_work(),
        })
    }
}

/// How long each process a member's earlier terminals left is given to end, from when the
/// asking reached it, before it is ended without asking; how often it is looked for
/// meanwhile; and how many looks, once each has had its grace, before what is there is said
/// to be still there.
const LEFT_GRACE: Duration = Duration::from_secs(2);
const LEFT_LOOK: Duration = Duration::from_millis(100);
const LEFT_LAST_LOOKS: u32 = 20;

/// However many there are, what a member's earlier terminals left is not seen to for longer
/// than this: what is still there then is said.
const LEFT_BOUND: Duration = Duration::from_secs(30);

/// How many rows of a member's terminals' processes there may be before those that name
/// nothing any more are forgotten.
const FORGET_OVER: usize = 256;

/// What was done, as a terminal is started, about what the member's earlier terminals left.
#[derive(Debug, Default)]
struct SeenTo {
    /// What was asked to end and is gone, each by its program's name and number: on the
    /// member's line, and told to the agent.
    ended: Vec<String>,
    /// The other sentences of the member's line: what was left alone, what still ran at the
    /// last look, or that what became of it could not be read.
    others: Vec<String>,
}

/// Whose a leftover is, as far as it is known: an earlier terminal of the member's left it,
/// or something that terminal had started did.
const LEFT_BY: &str = "by an earlier terminal of its, or by something that terminal had started";

/// The member's line, of what was asked to end and is gone and of the rest.
fn said_line(ended: &[String], others: &[String]) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if !ended.is_empty() {
        parts.push(format!("left running {LEFT_BY}, and asked to end, and it is gone: {}", ended.join(", ")));
    }
    parts.extend(others.iter().cloned());
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// A process as it is said to the person: its program's name and its number. The name is
/// read between two reads of who has the number, and taken only if both are this very
/// process in this very version: a process that has started another program since (an
/// exec) is not named by the program it was. Where that cannot be told, its number alone.
fn verified_name(its: &cf_process::identity::Identity) -> String {
    let program = cf_process::tree::program_of(its.pid);
    let same = cf_process::identity::of(its.pid)
        .is_some_and(|now| now.unique == its.unique && now.version == its.version);
    match (program, same) {
        (Some(program), true) => format!("{program} (pid {})", its.pid),
        _ => format!("pid {}", its.pid),
    }
}

/// What is known of one process a member's earlier terminals left, once everything that is
/// done about it has been done.
#[derive(Debug, Clone, Copy)]
struct Known {
    /// Written down for a terminal of the member's that no host has dealt with: a killed
    /// host's, or one that ended by itself.
    of_no_hosts_ending: bool,
    /// Written down for a terminal of the member's that a host itself ended while it lived.
    of_a_hosts_ending: bool,
    /// The board asked it to end, and the system delivered that to this very process.
    asked: bool,
    /// It runs at the last read.
    runs: bool,
}

/// What became of one such process, as it is said on the member's line. In the order the
/// sentences are said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Left {
    AskedAndGone,
    CouldNotBeEnded,
    NotReached,
    OnlyListed,
    ByAHostsEnding,
    NotSeen,
}

/// The one sentence a process is said in, or none. `ends` is whether this host ends at all
/// (one that only lists asks nothing).
///
/// - "Asked to end, and it is gone" only of one the board asked to end that runs no more:
///   whether the asking ended it or it finished by itself just then is not known, and not
///   said. One that ended by itself before it was asked is not spoken of.
/// - Only what was written down for a terminal no host has dealt with is ever asked. What
///   was written down for a terminal a host ended itself, and what was never written down,
///   is left alone: said while it runs, and not once it is gone.
fn left_as(known: &Known, ends: bool) -> Option<Left> {
    if !known.runs {
        return (known.asked && known.of_no_hosts_ending).then_some(Left::AskedAndGone);
    }
    Some(if known.of_no_hosts_ending {
        match (ends, known.asked) {
            (true, true) => Left::CouldNotBeEnded,
            // The system did not deliver the asking: it was never asked.
            (true, false) => Left::NotReached,
            (false, _) => Left::OnlyListed,
        }
    } else if known.of_a_hosts_ending {
        Left::ByAHostsEnding
    } else {
        Left::NotSeen
    })
}

/// One process as it was written down for a member's terminal: what names it, what a host
/// has done about it ([`cf_ledger::Closed`]), and which terminal it was written down for
/// (the unique id of that terminal's own program; 0 where that was not written).
#[derive(Debug, Clone, Copy)]
struct SeenRow {
    seen: cf_process::identity::Seen,
    closed: cf_ledger::Closed,
    terminal: u64,
}

/// The rows no host has dealt with, terminal by terminal: what is ended at the member's next
/// start is of these, and what is written down while a terminal lives goes under it.
fn open_by_terminal(rows: &[SeenRow]) -> std::collections::BTreeMap<u64, Vec<cf_process::identity::Seen>> {
    let mut by_terminal: std::collections::BTreeMap<u64, Vec<cf_process::identity::Seen>> =
        std::collections::BTreeMap::new();
    for row in rows.iter().filter(|row| row.closed == cf_ledger::Closed::No) {
        by_terminal.entry(row.terminal).or_default().push(row.seen);
    }
    by_terminal
}


/// How often the processes of a member's terminal are written down while its agent is in a
/// turn, beside each time its harness reports: a command's shell that lives this long is
/// seen, and what it started is then known by it after it has gone. One reading of every
/// process takes about half a millisecond.
const WRITE_DOWN_EVERY: Duration = Duration::from_millis(250);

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

fn way_of(door: &DeliveryDoor) -> Way {
    match door {
        DeliveryDoor::TypedLine { enter_after_ms } => Way::Typed {
            enter_after_ms: *enter_after_ms,
        },
        DeliveryDoor::File { .. } => Way::File,
        DeliveryDoor::Command {
            enter_after_ms,
            taken_within_ms,
            ..
        } => Way::Command {
            enter_after_ms: *enter_after_ms,
            taken_within_ms: *taken_within_ms,
        },
    }
}

#[derive(Default)]
struct MemberSlot {
    live: Option<LivePane>,
    /// The member's last pane, kept so its last screen can still be read.
    ended_pane: Option<String>,
    failed_starts: u32,
    start_error: Option<String>,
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
    members: Mutex<HashMap<i64, MemberSlot>>,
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
}

fn refused(why: impl std::fmt::Display) -> BoardError {
    BoardError::Refused(why.to_string())
}

fn find_program(env: &Env, name: &str) -> Option<PathBuf> {
    if name.contains('/') {
        let path = PathBuf::from(name);
        return path.is_file().then_some(path);
    }
    std::env::split_paths(env.os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// A folder as the board names it: resolved, so that two spellings of one folder are one.
fn resolved(dir: &str) -> String {
    std::fs::canonicalize(dir)
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| dir.to_owned())
}

impl BoardRuntime {
    pub fn open(
        cfg: BoardConfig,
        socket_path: &Path,
        panes: Arc<PaneRegistry>,
        rt: tokio::runtime::Handle,
    ) -> Result<Arc<Self>, BoardError> {
        let ledger = Ledger::open(&cfg.ledger_path)?;
        let mut board = Board::new(ledger, Arc::new(SystemClock));
        if let Some(at) = cfg.crash_at.clone() {
            // At once, with nothing run on the way out: a change not yet kept is not kept.
            board = board.stopping_at(Arc::new(move |step| {
                if step == at {
                    std::process::exit(CRASHED);
                }
            }));
        }
        let harnesses = cfg
            .harnesses
            .iter()
            .map(|harness| (harness.id(), Arc::clone(harness)))
            .collect();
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
            let _ = board.ledger().member_processes_forget_other_runs(&identities.boot);
        }
        let runtime = Self {
            board,
            cfg,
            socket_path: socket_path.to_path_buf(),
            panes,
            harnesses,
            members: Mutex::new(HashMap::new()),
            programs: Mutex::new(MemberPrograms::default()),
            identities,
            written_down: Mutex::new(Instant::now()),
            recording: Mutex::new(()),
            lived_at_closing: Mutex::new(Vec::new()),
            turn: Mutex::new(()),
            paused: Mutex::new(paused),
            wake: Notify::new(),
            began: Instant::now(),
            closing: std::sync::atomic::AtomicBool::new(false),
            changed,
            changes: std::sync::atomic::AtomicU64::new(0),
            rt,
        };
        Ok(Arc::new(runtime))
    }

    /// A project as it is shown to `caller`, with whether it is paused.
    fn project_shown(&self, project: &Project, caller: &Caller) -> cf_proto::board::ProjectView {
        let mut shown = Board::project_view(project, caller);
        shown.paused = self.is_paused(project.id);
        shown
    }

    fn is_paused(&self, project_id: i64) -> bool {
        self.paused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&project_id)
    }

    fn set_paused(&self, project_id: i64, paused: bool) {
        let mut all = self
            .paused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
        *self
            .lived_at_closing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = self.terminals_that_live();
    }

    /// Every terminal that lived when this host began to stop was ended by it, with
    /// whatever it ends of what they started. What still runs of them was left on purpose
    /// or was out of the host's reach (a command that had lost its starter): a later host says it at the member's next start, and ends
    /// none of it. **Not** the rows of a terminal that had ended by itself before: nobody
    /// ended that one, and its command is ended at the member's next start.
    pub fn closed(&self) {
        let lived: Vec<(i64, u64)> = std::mem::take(
            &mut *self
                .lived_at_closing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for (member_id, terminal) in lived {
            let _ = self.board.ledger().member_processes_closed(member_id, terminal);
        }
    }

    /// The terminals whose own program runs now: each member's, by the unique id of that
    /// program.
    fn terminals_that_live(&self) -> Vec<(i64, u64)> {
        self.programs()
            .known
            .iter()
            .filter_map(|known| known.identity.map(|its| (known.member_id, its)))
            .filter(|(_, its)| cf_process::identity::of(its.pid).is_some_and(|now| now.unique == its.unique))
            .map(|(member_id, its)| (member_id, its.unique))
            .collect()
    }

    /// The host itself ended this terminal of a member's while it lived (a stop, an accept,
    /// a close), and has ended what it ends of what the terminal started. What is written
    /// down **for that terminal** is marked so: what still runs of it is said at the member's
    /// next start and left alone. `None` when there was no terminal to end, or its program
    /// had ended by itself already: nothing is marked then. Its command may be running on
    /// with nobody there, as after a killed host, and is ended at the member's next start.
    fn ended_by_the_host(&self, member_id: i64, terminal: Option<u64>) {
        if let Some(terminal) = terminal {
            let _ = self.board.ledger().member_processes_closed(member_id, terminal);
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
            .map(|projects| {
                projects
                    .into_iter()
                    .map(|project| (project.slug, now, true))
                    .collect()
            })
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

    /// Refuses a harness this host does not know, naming the ones it does.
    fn known_harness(&self, harness: &str) -> Result<(), BoardError> {
        if self.harnesses.contains_key(harness) {
            return Ok(());
        }
        let mut known: Vec<&str> = self.harnesses.keys().copied().collect();
        known.sort_unstable();
        Err(refused(format!(
            "no harness is named {harness:?}; this host knows: {}",
            known.join(", ")
        )))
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
        self.programs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The program of every member's terminal that may still have something running under it,
    /// and whether there is a member's terminal whose program is not known: with one of those
    /// running, a caller that is under none of the known programs may still be an agent's.
    /// A terminal that is not a member's is not among them.
    pub fn member_programs(&self) -> (Vec<cf_process::tree::Root>, bool) {
        let mut programs = self.programs();
        programs
            .unknown
            .retain(|(_, pane_id)| self.panes.get(pane_id).is_some_and(|pane| pane.snapshot().alive));
        (
            programs.known.iter().map(|known| known.program.clone()).collect(),
            !programs.unknown.is_empty(),
        )
    }

    /// What was written down of a member's terminals in this run of the machine.
    fn seen_of(&self, member_id: i64, identities: &Identities) -> Vec<SeenRow> {
        self.board
            .ledger()
            .member_processes(member_id)
            .unwrap_or_default()
            .into_iter()
            .filter(|row| row.boot == identities.boot)
            .map(|row| SeenRow {
                seen: cf_process::identity::Seen {
                    unique: row.unique,
                    version: row.version,
                },
                closed: row.closed,
                terminal: row.terminal,
            })
            .collect()
    }

    /// The processes running now that are of a member's terminals, the one it has and those
    /// it had: what was written down while they lived and still runs, and what something
    /// written down that runs no more had started (see [`cf_process::identity::theirs`]).
    /// Nothing that runs vouches here for what it starts. `None` when that cannot be told
    /// here.
    fn running_of(&self, member_id: i64) -> Option<Vec<cf_process::identity::Identity>> {
        let identities = self.identities.as_ref()?;
        let seen: Vec<cf_process::identity::Seen> =
            self.seen_of(member_id, identities).into_iter().map(|row| row.seen).collect();
        if seen.is_empty() {
            return Some(Vec::new());
        }
        let live = cf_process::identity::all()?;
        Some(cf_process::identity::theirs(&live, &seen, Some(identities.me), &|_| false))
    }

    /// Writes these down as a member's, each once, for one of its terminals (by the unique
    /// id of that terminal's own program).
    fn write_down(
        &self,
        member_id: i64,
        identities: &Identities,
        theirs: &[cf_process::identity::Identity],
        terminal: u64,
    ) {
        for one in theirs {
            if one.unique != identities.me {
                let _ = self.board.ledger().member_process_seen(
                    member_id,
                    &cf_ledger::SeenProcess {
                        boot: identities.boot.clone(),
                        pid: one.pid,
                        unique: one.unique,
                        version: one.version,
                        closed: cf_ledger::Closed::No,
                        terminal,
                    },
                );
            }
        }
    }

    /// Sees to what a member's earlier terminals left running, just before its next one is
    /// started. Returns what there is to say of it on the member's line.
    ///
    /// The owner, 2026-11-29: "Before restarting a member, the new host should end any
    /// surviving process it can positively identify as belonging to that member's previous
    /// launch. That evidence needs to survive the host crash. If ownership is uncertain,
    /// leave the process alone, keep the affected member paused, and show the reason."
    ///
    /// - **The evidence** is what was written down in the store while the member's terminal
    ///   lived ([`BoardRuntime::write_down_processes`]): each process by the system's own
    ///   id of it, never given to another while the machine stays up. Nothing is found
    ///   out here, and nothing is written down here: not by a name, a command line, a
    ///   number or a folder, and not by who started what since the terminal was gone.
    /// - **Ended, where this host ends** ([`Leftovers::End`]): what was written down for a
    ///   terminal that **no host itself ended** (the host was killed, or the harness ended
    ///   by itself) and still runs. Those, and no others.
    /// - **Said, and left alone:** what was written down for a terminal a host itself
    ///   ended while it lived (a stop, an accept, the host's own orderly end): the host
    ///   ended then what it ends, and what still runs was left on purpose or was out of
    ///   its reach. And what something written down had started, if it was never written
    ///   down itself: it was not seen while the terminal lived, and whose it is is not
    ///   known (a server a terminal started runs the jobs of whoever calls it).
    /// - **Where this host only lists** ([`Leftovers::ListOnly`]), all of it is said and
    ///   none of it is asked.
    /// - **What is said of each** is the program's name and its number, and nothing of
    ///   its command line.
    /// - **How:** each is asked by its number and version together, as the read before
    ///   gave them; the system reaches that very process or nobody. It is looked for again
    ///   each time; what is still there after [`LEFT_GRACE`] is ended without asking; what
    ///   is there after that is said.
    /// - **Never** while a terminal of the member's runs, and never the host.
    ///
    /// The member is started whatever comes of this, and its line says what was done (the
    /// owner's yes of 2026-11-30, as ConsensFlow 3); what was ended is told to the agent
    /// with its first read, so that it runs again what it still needs.
    fn see_to_what_was_left(&self, member_id: i64) -> Option<SeenTo> {
        use cf_ledger::Closed;
        use cf_process::identity::{self, Identity, Seen, Sent};
        let identities = self.identities.as_ref()?;
        let runs = self
            .programs()
            .known
            .iter()
            .filter(|known| known.member_id == member_id)
            .filter_map(|known| known.identity)
            .any(|its| identity::of(its.pid).is_some_and(|now| now.unique == its.unique));
        let rows = self.seen_of(member_id, identities);
        if runs || rows.is_empty() {
            return None;
        }
        // Nothing is written down here, so the rows are read once.
        let unique_of = |closed: Closed| -> HashSet<u64> {
            rows.iter().filter(|row| row.closed == closed).map(|row| row.seen.unique).collect()
        };
        let (of_no_hosts_ending, of_a_hosts_ending) = (unique_of(Closed::No), unique_of(Closed::ByAHost));
        let every: Vec<Seen> = rows.iter().map(|row| row.seen).collect();
        // What runs now of what was written down for a terminal no host has dealt with.
        let to_end = |live: &[Identity]| -> Vec<Identity> {
            live.iter()
                .filter(|its| its.unique != identities.me && of_no_hosts_ending.contains(&its.unique))
                .copied()
                .collect()
        };
        let ends = self.cfg.leftovers == Leftovers::End && identities.signals;

        // Each process is named for the version it is in when it is named ([`verified_name`]),
        // once for each version.
        let mut names: HashMap<(u64, u32), String> = HashMap::new();
        let mut name_of = |its: &Identity| -> String {
            names.entry((its.unique, its.version)).or_insert_with(|| verified_name(its)).clone()
        };
        // By unique id: when the board's asking reached it; and how it is said, by the version
        // the asking reached. Where what was ended without asking was another version (it had
        // become another program since), by its number alone: both are true of it.
        let mut asked: HashMap<u64, Instant> = HashMap::new();
        let mut signalled_as: HashMap<u64, (u32, String)> = HashMap::new();
        let mut not_sendable: HashSet<u64> = HashSet::new();
        let began = Instant::now();
        let mut last_looks = 0;
        // Asked of nothing where this host only lists.
        while let Some(live) = ends.then(identity::all).flatten() {
            let to_end = to_end(&live);
            if to_end.is_empty() || began.elapsed() >= LEFT_BOUND {
                break;
            }
            // Each is asked as soon as it is seen, and has its whole grace from then, however
            // many there are and however long it takes to name them.
            let mut all_past = true;
            for its in &to_end {
                if not_sendable.contains(&its.unique) {
                    continue;
                }
                match asked.get(&its.unique) {
                    None => {
                        let name = name_of(its);
                        match identity::ask_to_end(its) {
                            Sent::Delivered => {
                                asked.insert(its.unique, Instant::now());
                                signalled_as.insert(its.unique, (its.version, name));
                                all_past = false;
                            }
                            // It ended, or started another program, between the read and the
                            // asking: it is read again at the next look.
                            Sent::NotThere => all_past = false,
                            Sent::Refused => {
                                not_sendable.insert(its.unique);
                            }
                        }
                    }
                    Some(at) if at.elapsed() >= LEFT_GRACE => {
                        if identity::end_now(its) == Sent::Delivered {
                            if let Some((asked_in, said)) = signalled_as.get_mut(&its.unique) {
                                if *asked_in != its.version {
                                    *said = format!("pid {}", its.pid);
                                }
                            }
                        }
                    }
                    Some(_) => all_past = false,
                }
            }
            if all_past {
                last_looks += 1;
                if last_looks > LEFT_LAST_LOOKS {
                    break;
                }
            }
            std::thread::sleep(LEFT_LOOK);
        }

        // What runs now, read once more: of what was written down, and of what something
        // written down that runs no more had started. One process, one sentence or none
        // ([`left_as`]).
        let Some(live) = identity::all() else {
            let mut ids: Vec<u64> = asked.keys().copied().collect();
            ids.sort_unstable();
            let others = vec![if ids.is_empty() {
                "what its earlier terminals left running could not be read".to_owned()
            } else {
                format!(
                    "asked to end what its earlier terminals left running, and what became of it could not be read: {}",
                    ids.iter().filter_map(|id| signalled_as.get(id).map(|(_, said)| said.clone())).collect::<Vec<_>>().join(", ")
                )
            }];
            return Some(SeenTo { ended: Vec::new(), others });
        };
        let started_by_them = identity::theirs(&live, &every, Some(identities.me), &|_| false);
        // How each is said: what still runs, as it is now; what is gone, as it was when the
        // board last reached it.
        let mut said: HashMap<u64, String> = HashMap::new();
        for its in live.iter().filter(|its| its.unique != identities.me) {
            let written = of_no_hosts_ending.contains(&its.unique) || of_a_hosts_ending.contains(&its.unique);
            if written || started_by_them.iter().any(|one| one.unique == its.unique) {
                // One that was asked to end in another version than it runs in now (it has
                // become another program since) is named by its number alone (T-82).
                let named = match signalled_as.get(&its.unique) {
                    Some((asked_in, _)) if *asked_in != its.version => format!("pid {}", its.pid),
                    _ => name_of(its),
                };
                said.insert(its.unique, named);
            }
        }
        for (unique, (_, name)) in &signalled_as {
            said.entry(*unique).or_insert_with(|| name.clone());
        }
        let mut ids: Vec<u64> = said.keys().copied().collect();
        ids.sort_unstable();
        let mut by: std::collections::BTreeMap<Left, Vec<u64>> = std::collections::BTreeMap::new();
        for id in ids {
            let known = Known {
                of_no_hosts_ending: of_no_hosts_ending.contains(&id),
                of_a_hosts_ending: of_a_hosts_ending.contains(&id),
                asked: asked.contains_key(&id),
                runs: live.iter().any(|its| its.unique == id),
            };
            if let Some(left) = left_as(&known, ends) {
                by.entry(left).or_default().push(id);
            }
        }
        let names_of = |ids: &[u64]| -> Vec<String> { ids.iter().filter_map(|id| said.get(id).cloned()).collect() };
        let ended = by.get(&Left::AskedAndGone).map(|ids| names_of(ids)).unwrap_or_default();
        let others: Vec<String> = by
            .iter()
            .filter(|(left, _)| **left != Left::AskedAndGone)
            .map(|(left, ids)| {
                let names = names_of(ids).join(", ");
                match left {
                    Left::AskedAndGone => unreachable!("said apart"),
                    Left::CouldNotBeEnded => {
                        format!("left running {LEFT_BY}, asked to end, and still running at the last look: {names}")
                    }
                    Left::NotReached => format!(
                        "left running {LEFT_BY}, and still running: the board's asking it to end did not reach it: {names}"
                    ),
                    Left::OnlyListed => format!("left running {LEFT_BY}, and nothing is ended here, only listed: {names}"),
                    Left::ByAHostsEnding => format!(
                        "left running by a terminal of its that the board itself ended, or by something that terminal had started, and left alone: {names}"
                    ),
                    Left::NotSeen => format!(
                        "started by a process seen under an earlier terminal of its, but not seen itself while that terminal lived, so whose it is is not known, and it is left alone: {names}"
                    ),
                }
            })
            .collect();
        Some(SeenTo { ended, others })
    }

    /// Writes down the processes of these members' terminals as the system tells them apart
    /// now, **for a terminal whose program still runs, and for no other**: each in the
    /// session of that program, and each that a process written down for that terminal
    /// started or forked, wherever it works (whether or not its starter still runs: as
    /// ConsensFlow 3's close, what a terminal started is the terminal's). A host that comes
    /// after this one, should this one be killed, knows by them what the terminals left.
    /// Nothing is ended here. What a terminal that is gone left running is written down no
    /// further: what it starts after that was not seen while the terminal lived.
    ///
    /// What was written down and names nothing any more (its process is gone, and no
    /// running process names it as whoever started or forked it) is forgotten once there
    /// is much of it: nothing can come to name it later.
    fn write_down_processes(&self, members: &[i64]) {
        let Some(identities) = self.identities.as_ref() else {
            return;
        };
        if members.is_empty() {
            return;
        }
        // One at a time: the processes are read before the rows, and a row another recorder
        // wrote in between would be taken for one that names nothing and be forgotten.
        let _one_at_a_time = self
            .recording
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(live) = cf_process::identity::all() else {
            return;
        };
        for member_id in members {
            let rows = self.seen_of(*member_id, identities);
            let mut seen: Vec<cf_process::identity::Seen> = rows.iter().map(|row| row.seen).collect();
            // What a terminal that runs now starts is known by what was written down for
            // it, and not by what is left of a terminal a host has dealt with: what that
            // one left running, and whatever it starts, stays as it was left. Terminal by
            // terminal: what an earlier terminal's leftover starts is that terminal's.
            let open = open_by_terminal(&rows);
            // With nothing written down for its program, nothing vouches for anything.
            if open.is_empty() {
                continue;
            }
            if seen.len() > FORGET_OVER {
                let matter = cf_process::identity::still_matter(&live, &seen);
                if matter.len() < seen.len() {
                    let gone: Vec<(u64, u32)> = seen
                        .iter()
                        .filter(|row| !matter.contains(row))
                        .map(|row| (row.unique, row.version))
                        .collect();
                    let _ = self
                        .board
                        .ledger()
                        .member_processes_drop(*member_id, &identities.boot, &gone);
                    seen = matter;
                }
            }
            // Those the store does not hold yet, each written under its terminal: first
            // what is in the session of a terminal's program that runs (that terminal's),
            // then what is theirs by the rows of each terminal.
            let mut write = |theirs: Vec<cf_process::identity::Identity>, terminal: u64| {
                let new: Vec<cf_process::identity::Identity> = theirs
                    .into_iter()
                    .filter(|one| {
                        !seen.contains(&cf_process::identity::Seen {
                            unique: one.unique,
                            version: one.version,
                        })
                    })
                    .collect();
                seen.extend(new.iter().map(|one| cf_process::identity::Seen {
                    unique: one.unique,
                    version: one.version,
                }));
                self.write_down(*member_id, identities, &new, terminal);
            };
            let leaders: Vec<cf_process::identity::Identity> = self
                .programs()
                .known
                .iter()
                .filter(|known| known.member_id == *member_id)
                .filter_map(|known| known.identity)
                .collect();
            // Only a terminal whose own program still runs: the same process, by its unique
            // id, and not one that took its number.
            let lives = |terminal: u64| {
                leaders.iter().any(|leader| {
                    leader.unique == terminal
                        && cf_process::identity::of(leader.pid).is_some_and(|now| now.unique == leader.unique)
                })
            };
            for leader in leaders.iter().filter(|leader| lives(leader.unique)) {
                write(cf_process::identity::in_session_of(leader), leader.unique);
            }
            for (terminal, rows) in open.into_iter().filter(|(terminal, _)| lives(*terminal)) {
                let theirs = cf_process::identity::theirs(&live, &rows, Some(identities.me), &|_| true);
                write(theirs, terminal);
            }
        }
    }

    /// The members whose agent is in a turn have their terminals' processes written down
    /// every [`WRITE_DOWN_EVERY`]: a turn is when commands are started.
    fn write_down_those_in_a_turn(&self) {
        if self.identities.is_none() {
            return;
        }
        {
            let mut last = self
                .written_down
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if last.elapsed() < WRITE_DOWN_EVERY {
                return;
            }
            *last = Instant::now();
        }
        let in_a_turn: Vec<i64> = self
            .slots()
            .iter()
            .filter(|(_, slot)| slot.live.as_ref().is_some_and(|live| live.telling.in_turn()))
            .map(|(member_id, _)| *member_id)
            .collect();
        self.write_down_processes(&in_a_turn);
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

    fn slots(&self) -> std::sync::MutexGuard<'_, HashMap<i64, MemberSlot>> {
        // A panic while the map was held leaves the map as it was; it is still the truth.
        self.members
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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

    pub fn handle(
        self: &Arc<Self>,
        pass: Option<&str>,
        project: Option<&str>,
        session: Option<&str>,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        let caller = self.board.caller(pass)?;
        let looks = only_looks(&call);
        if let BoardCall::TaskAccept { task_id, .. } = &call {
            // Whether the caller may accept this task at all comes first: one who may not is
            // told so at once. Then the member's turn is waited for, before the board's own
            // turn is taken: a member that is finishing its turn makes board calls of its own.
            let named = project.map(str::to_owned);
            let in_project = self.board.project_for(&caller, named.as_deref())?;
            let task = self.board.may_accept(&caller, &in_project, Self::task_id(task_id)?)?;
            self.wait_for_the_member_to_rest(task.assignee, task_id)?;
        }
        // One change at a time. A call that only looks waits for nobody.
        let _turn = (!looks).then(|| {
            self.turn
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        if let (Caller::Member(member), false) = (&caller, looks) {
            // A member's call that changes something comes from that member's terminal. One
            // that waited for the board's turn while its terminal was ended (its task was
            // accepted, the person stopped it) is not carried out for a terminal that is
            // gone: a read done then marked as read what nobody read.
            let has_terminal = self
                .slots()
                .get(&member.id)
                .is_some_and(|slot| slot.live.is_some());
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
            let to_keep = self
                .slots()
                .get_mut(&member.id)
                .and_then(|slot| slot.live.as_mut())
                .and_then(|live| {
                    live.telling.session(session);
                    live.named_by_the_agent.clone()
                });
            if let Some((of_task, harness)) = to_keep {
                let _ = self
                    .board
                    .ledger()
                    .conversation_set(member.id, of_task, &harness, session);
            }
        }
        if caller == Caller::Person && !looks {
            // The person did something: a harness that ended at start is tried again. Why
            // the last start failed is still said until one works: a member with nothing to
            // read is not started by this, and is still down for that reason.
            for slot in self.slots().values_mut() {
                slot.failed_starts = 0;
            }
        }
        match call {
            BoardCall::ProjectAdd { dir, name } => {
                let dir = self.project_folder(&dir)?;
                let project = self.board.project_add(&caller, &dir, name.as_deref())?;
                self.touched_in_the_list(&project);
                Ok(BoardReply::Project {
                    project: self.project_shown(&project, &caller),
                })
            }
            BoardCall::ProjectStart { dir, name, members } => {
                let dir = self.project_folder(&dir)?;
                for member in &members {
                    self.known_harness(&member.harness)?;
                }
                let passes: Vec<String> =
                    members.iter().map(|_| format!("s-{}", Uuid::new_v4())).collect();
                let (project, added) =
                    self.board
                        .project_start(&caller, &dir, name.as_deref(), &members, &passes)?;
                self.touched_in_the_list(&project);
                // Its Chief's terminal is started now: nothing has been written to it yet,
                // and a terminal is otherwise started only for something to read.
                let mut chief_failed = None;
                if let Some(chief) = added.iter().find(|member| member.role == MemberRole::Chief) {
                    self.start_pane(chief);
                    chief_failed = self
                        .slots()
                        .get(&chief.id)
                        .filter(|slot| slot.live.is_none())
                        .map(|slot| {
                            slot.start_error
                                .clone()
                                .unwrap_or_else(|| "its terminal did not come up".to_owned())
                        });
                }
                Ok(BoardReply::ProjectStarted {
                    project: self.project_shown(&project, &caller),
                    chief_failed,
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
                    .map(|harness| HarnessView {
                        id: harness.id().to_owned(),
                        installed: find_program(&self.cfg.env, harness.program()).is_some(),
                    })
                    .collect();
                harnesses.sort_by(|a, b| a.id.cmp(&b.id));
                Ok(BoardReply::Harnesses { harnesses })
            }
            other => {
                let named = project.map(str::to_owned);
                let project = self.board.project_for(&caller, named.as_deref())?;
                let in_the_list = matches!(
                    other,
                    BoardCall::ProjectRename { .. } | BoardCall::ProjectDescribe { .. }
                );
                let reply = self.in_project(&caller, &project, other)?;
                if in_the_list {
                    self.touched_in_the_list(&project);
                } else if !looks {
                    self.touched(&project);
                }
                Ok(reply)
            }
        }
    }

    fn task_id(text: &str) -> Result<i64, BoardError> {
        parse_label('T', text)
            .ok_or_else(|| BoardError::NotFound(format!("{text:?} does not name a task (T-<n>)")))
    }

    fn in_project(
        self: &Arc<Self>,
        caller: &Caller,
        project: &Project,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        let board = &self.board;
        let message = |m| -> Result<BoardReply, BoardError> {
            Ok(BoardReply::Message {
                message: board.message_view(&m)?,
            })
        };
        let task = |t| -> Result<BoardReply, BoardError> {
            Ok(BoardReply::Task {
                task: board.task_view(&t)?,
            })
        };
        match call {
            BoardCall::ProjectAdd { .. }
            | BoardCall::ProjectStart { .. }
            | BoardCall::ProjectList
            | BoardCall::Harnesses => Err(refused("this call is not about one project")),
            BoardCall::ProjectRename { name } => Ok(BoardReply::ProjectRenamed {
                project: self.project_shown(
                    &board.project_rename(caller, project, &name)?,
                    caller,
                ),
                was: project.name.clone(),
            }),
            BoardCall::ProjectDescribe { description } => Ok(BoardReply::ProjectDescribed {
                project: self.project_shown(
                    &board.project_describe(caller, project, &description)?,
                    caller,
                ),
            }),
            BoardCall::MemberChange {
                name,
                harness,
                model,
                args,
            } => {
                self.known_harness(&harness)?;
                let member =
                    board.member_change(caller, project, &name, &harness, model.as_deref(), &args)?;
                Ok(BoardReply::MemberChanged {
                    member: self.member_view(&member, true)?,
                })
            }
            BoardCall::MemberAdd {
                name,
                role,
                harness,
                model,
                args,
            } => {
                self.known_harness(&harness)?;
                let pass = format!("s-{}", Uuid::new_v4());
                let member = board.member_add(
                    caller,
                    project,
                    &name,
                    role,
                    &harness,
                    model.as_deref(),
                    &args,
                    &pass,
                )?;
                Ok(BoardReply::Member {
                    member: self.member_view(&member, true)?,
                })
            }
            BoardCall::MemberStop { name } => {
                let member = board.member_to_stop_or_start(caller, project, &name, "stop a team member")?;
                board.ledger().member_set_stopped(member.id, true)?;
                // Its terminal is ended, with everything it started. That is the person's
                // doing, and does not count as a harness that ended by itself. Whether all
                // of it is seen to be gone is part of the answer.
                let all_ended = self.end_pane(member.id);
                if let Some(slot) = self.slots().get_mut(&member.id) {
                    slot.failed_starts = 0;
                    slot.start_error = None;
                }
                self.touched(project);
                let member = board.member_to_stop_or_start(caller, project, &name, "stop a team member")?;
                Ok(BoardReply::MemberStopped {
                    member: self.member_view(&member, true)?,
                    all_ended,
                })
            }
            BoardCall::ProjectResume => {
                Board::may_resume_or_close(caller, "resume a project")?;
                self.set_paused(project.id, false);
                // The person's Start for each member that has somewhere to work and that they
                // did not stop: the Chief, and a worker that holds a task, each in the
                // project's folder. The Chief first.
                let mut members = board.ledger().members(project.id)?;
                members.sort_by_key(|member| member.role != MemberRole::Chief);
                let (mut started, mut not_started) = (Vec::new(), Vec::new());
                for member in members {
                    if member.stopped || !self.has_place(&member) {
                        continue;
                    }
                    if let Some(slot) = self.slots().get_mut(&member.id) {
                        slot.told_unread = false;
                    }
                    let has_pane = self
                        .slots()
                        .get(&member.id)
                        .is_some_and(|slot| slot.live.is_some());
                    if !has_pane {
                        // A worker in the middle of its task with nothing to read is written
                        // one line, and reads its task with it.
                        board.started_again(member.id)?;
                        self.start_pane(&member);
                    }
                    let failed = self
                        .slots()
                        .get(&member.id)
                        .filter(|slot| slot.live.is_none())
                        .map(|slot| {
                            slot.start_error
                                .clone()
                                .unwrap_or_else(|| "its terminal did not come up".to_owned())
                        });
                    match failed {
                        None => started.push(member.name),
                        Some(why) => not_started.push(cf_proto::board::NotStarted {
                            member: member.name,
                            why,
                        }),
                    }
                }
                self.touched_in_the_list(project);
                self.wake.notify_one();
                Ok(BoardReply::ProjectResumed {
                    project: self.project_shown(project, caller),
                    started,
                    not_started,
                })
            }
            BoardCall::ProjectClose => {
                Board::may_resume_or_close(caller, "close a project")?;
                // Paused first: nothing is started again for what is unread while its
                // terminals are being ended.
                self.set_paused(project.id, true);
                let (mut ended, mut all_ended) = (Vec::new(), true);
                for member in board.ledger().members(project.id)? {
                    let has_pane = self
                        .slots()
                        .get(&member.id)
                        .is_some_and(|slot| slot.live.is_some());
                    // Ended with everything it started, as a Stop ends it; the member is not
                    // marked as stopped, and comes back with the project.
                    all_ended &= self.end_pane(member.id);
                    if let Some(slot) = self.slots().get_mut(&member.id) {
                        slot.failed_starts = 0;
                        slot.start_error = None;
                    }
                    if has_pane {
                        ended.push(member.name);
                    }
                }
                self.touched_in_the_list(project);
                Ok(BoardReply::ProjectClosed {
                    project: self.project_shown(project, caller),
                    ended,
                    all_ended,
                })
            }
            BoardCall::MemberStart { name } => {
                let member = board.member_to_stop_or_start(caller, project, &name, "start a team member")?;
                board.ledger().member_set_stopped(member.id, false)?;
                // The person's own try: what comes of it is said anew.
                if let Some(slot) = self.slots().get_mut(&member.id) {
                    slot.told_unread = false;
                }
                let member = board.member_to_stop_or_start(caller, project, &name, "start a team member")?;
                let has_pane = self
                    .slots()
                    .get(&member.id)
                    .is_some_and(|slot| slot.live.is_some());
                // Started now when it has work to be started for: the Chief always, a
                // worker that holds a task. A worker with no task is started when it is
                // given one.
                let has_place = self.has_place(&member);
                let mut failed = None;
                if !has_pane && has_place {
                    // A worker in the middle of its task with nothing to read would sit in
                    // its new terminal and be told nothing: a terminal is told only of what
                    // is unread. It is written one line, and reads its task with it.
                    board.started_again(member.id)?;
                    self.start_pane(&member);
                    // What came of it is the answer: a start that failed is not "started".
                    failed = self
                        .slots()
                        .get(&member.id)
                        .filter(|slot| slot.live.is_none())
                        .map(|slot| {
                            slot.start_error
                                .clone()
                                .unwrap_or_else(|| "its terminal did not come up".to_owned())
                        });
                }
                self.touched(project);
                self.wake.notify_one();
                Ok(BoardReply::MemberStarted {
                    member: self.member_view(&member, true)?,
                    failed,
                })
            }
            BoardCall::Show => Ok(BoardReply::Board {
                board: self.view(project, caller)?,
            }),
            BoardCall::Say { to, body } => message(board.say(caller, project, &to, &body)?),
            BoardCall::TaskNew {
                title,
                brief,
                assignee,
            } => match assignee {
                // Written and given in one change, or not at all.
                Some(member) => {
                    let given = board.task_new_given(caller, project, &title, &brief, &member)?;
                    board.step("a task given, not yet answered");
                    task(given)
                }
                None => task(board.task_new(caller, project, &title, &brief)?),
            },
            BoardCall::TaskAssign { task_id, member } => {
                task(self.assign(caller, project, Self::task_id(&task_id)?, &member)?)
            }
            BoardCall::TaskShow { task_id: None } => match caller {
                // With none named, a member's own.
                Caller::Member(member) => task(board.task_of(member)?),
                Caller::Person => Err(refused("name the task (T-<n>)")),
            },
            BoardCall::TaskShow {
                task_id: Some(task_id),
            } => {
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
            BoardCall::TaskFinish { task_id, result } => {
                let id = task_id.as_deref().map(Self::task_id).transpose()?;
                task(board.task_finish(caller, id, &result)?)
            }
            BoardCall::ForYou => {
                let messages = board
                    .for_you(caller, project)?
                    .iter()
                    .map(|message| board.message_view(message))
                    .collect::<Result<_, _>>()?;
                Ok(BoardReply::ForYou { messages })
            }
            BoardCall::Inbox => {
                // A member is brought one message a turn. One that has read in this turn and
                // asks again is brought nothing more for now, and told how many wait: an
                // agent that reads until nothing is left would have the lot in one turn.
                let earlier = match caller {
                    Caller::Member(member) => self
                        .slots()
                        .get(&member.id)
                        .and_then(|slot| slot.live.as_ref())
                        .and_then(|live| live.read_this_turn.clone()),
                    Caller::Person => None,
                };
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
                    Caller::Member(member) => u32::try_from(board.waiting_for(member.id)?).unwrap_or(u32::MAX),
                    Caller::Person => 0,
                };
                let mut messages = Vec::with_capacity(read.len());
                for m in &read {
                    messages.push(board.message_view(m)?);
                }
                // An agent whose harness could not be handed its place at launch reads it
                // with the first inbox of its pane.
                let brief = match caller {
                    Caller::Member(member) => self
                        .slots()
                        .get_mut(&member.id)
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
                                text::role_brief(member.role).to_owned()
                            })
                        }),
                    Caller::Person => None,
                };
                // A pane that was not there when its member's task was read is told the task
                // as it stands, once, beside what it reads now: a harness started again
                // remembers nothing of it.
                // And what was ended of what its terminal before this one left, so that it
                // runs again what it still needs.
                let standing = match caller {
                    Caller::Member(member) => {
                        let first = self
                            .slots()
                            .get_mut(&member.id)
                            .and_then(|slot| slot.live.as_mut())
                            .and_then(|live| {
                                (!std::mem::replace(&mut live.has_read, true))
                                    .then(|| live.ended_at_start.clone())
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
                    Caller::Person => None,
                };
                // What an earlier read of this turn carried beside its message is given
                // again with it; and this read is kept, for a read after it.
                let (earlier_brief, earlier_standing) = earlier
                    .map(|brought| (brought.brief, brought.standing))
                    .unwrap_or_default();
                let brief = brief.or(earlier_brief);
                let standing = standing.or(earlier_standing);
                if let Caller::Member(member) = caller {
                    let brought = Brought {
                        message: read.first().map(|m| m.id),
                        brief: brief.clone(),
                        standing: standing.clone(),
                    };
                    let something =
                        brought.message.is_some() || brought.brief.is_some() || brought.standing.is_some();
                    if let Some(live) = self
                        .slots()
                        .get_mut(&member.id)
                        .and_then(|slot| slot.live.as_mut())
                        .filter(|_| something)
                    {
                        live.read_this_turn = Some(brought);
                    }
                }
                Ok(BoardReply::Inbox {
                    messages,
                    brief,
                    standing,
                    more,
                    again,
                })
            }
            BoardCall::Ask { question } => message(board.ask(caller, &question)?),
            BoardCall::Answer { message_id, body } => {
                let id = parse_label('m', &message_id).ok_or_else(|| {
                    BoardError::NotFound(format!("{message_id:?} does not name a message (m-<n>)"))
                })?;
                message(board.answer(caller, project, id, &body)?)
            }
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

    /// Waits, for a while, until the member that holds a task has ended its turn. A member
    /// reports its task from inside its turn, so whoever accepts at once arrives a moment
    /// before that turn is over.
    fn wait_for_the_member_to_rest(
        &self,
        member_id: Option<i64>,
        task_id: &str,
    ) -> Result<(), BoardError> {
        let Some(member_id) = member_id else {
            return Ok(());
        };
        let give_up = Instant::now() + ACCEPT_WAIT;
        while self.is_working(member_id) {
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

    fn is_working(&self, member_id: i64) -> bool {
        self.slots()
            .get(&member_id)
            .and_then(|slot| slot.live.as_ref())
            .is_some_and(|live| live.telling.is_working())
    }

    /// Accepts a done task's result: the task is finished. The work is where its worker
    /// did it, in the project's folder: nothing there is changed, and nothing is merged.
    /// The worker's terminal, which was started for this task, is ended with it.
    fn accept(&self, caller: &Caller, project: &Project, task_id: i64) -> Result<BoardReply, BoardError> {
        let task = self.board.may_accept(caller, project, task_id)?;
        let label = cf_proto::board::task_label(task.id);
        // The member rested before this call took the board's turn. If it has begun another
        // turn since, it is at work on the task again.
        if task.assignee.is_some_and(|member_id| self.is_working(member_id)) {
            return Err(refused(format!(
                "the team member that holds {label} is working again; accept it when its turn has ended"
            )));
        }
        let finished = self.board.accepted(task.id)?;
        if let Some(member_id) = task.assignee {
            // No new terminal is started for the member meanwhile: that is a change of the
            // board, and this call holds the board's turn.
            self.end_pane(member_id);
            // The member holds the task no longer: a start that failed for it is not held
            // against the member, which has nothing to be started for now.
            if let Some(slot) = self.slots().get_mut(&member_id) {
                slot.failed_starts = 0;
                slot.start_error = None;
            }
        }
        self.touched(project);
        Ok(BoardReply::Accept {
            task: self.board.task_view(&finished)?,
        })
    }

    // Panes

    /// Records what the person typed into a pane, so that a draft is never typed over.
    pub fn person_typed(&self, pane_id: &str, bytes: &[u8]) {
        let mut slots = self.slots();
        if let Some(live) = slots
            .values_mut()
            .filter_map(|slot| slot.live.as_mut())
            .find(|live| live.pane_id == pane_id)
        {
            live.telling.keys(self.now_ms(), bytes);
        }
        drop(slots);
        self.wake.notify_one();
    }

    /// Ends a member's pane and comes back only when everything it started has ended; so too
    /// for whatever any earlier pane of the member left running. Says whether all of it is
    /// seen to be gone.
    fn end_pane(&self, member_id: i64) -> bool {
        let live = self
            .slots()
            .get_mut(&member_id)
            .and_then(|slot| slot.live.take())
            .map(|live| live.pane_id);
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
                Some(true) => self.forget_program(&pane_id),
                Some(false) => {
                    gone = false;
                    done_with = Some(pane_id);
                }
                // No longer held as a pane: its program is ended below, by what the system
                // knows of it.
                None => {}
            }
        }
        // Every program a terminal of this member was started with and that is not yet seen
        // to be gone, pane or no pane: the last one's when it ended by itself, and any
        // before it that left something the board could not end then.
        let programs: Vec<(String, cf_process::tree::Root)> = self
            .programs()
            .known
            .iter()
            .filter(|known| known.member_id == member_id && Some(&known.pane_id) != done_with.as_ref())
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
        if self.programs().unknown.iter().any(|(member, _)| *member == member_id) {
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

    /// The newest message a member has not read.
    fn newest_unread(&self, member_id: i64) -> Option<i64> {
        self.board.ledger().newest_unread(member_id).ok().flatten()
    }

    /// The message a member is brought next: the head of what waits for it. A member is told
    /// of this one, reads this one, and is told of the next when its turn has ended.
    fn next_unread(&self, member_id: i64) -> Option<i64> {
        self.board.next_unread(member_id).ok().flatten()
    }

    /// Looks whether whoever leads a member wrote to it since the last pass: the person, or the
    /// Chief to a worker. That is a new try at a member that was told and did not read: it is
    /// told again of what waits at its head, and if that comes to nothing too, it is said
    /// again. What others write behind an unread message is not a new try: a Chief that
    /// does not read is not typed to again for each result that arrives, at a turn each,
    /// and the person is told of it once, however many wait.
    fn more_may_have_arrived(&self, member_id: i64) {
        let newest = self.newest_unread(member_id);
        {
            let mut slots = self.slots();
            let slot = slots.entry(member_id).or_default();
            if newest <= slot.newest_seen {
                return;
            }
            slot.newest_seen = newest;
        }
        let ledger = self.board.ledger();
        // Whoever leads the member: the person, or the owner of the work it holds. The board's
        // rule says who that is.
        let from_who_leads_it = match (
            newest.and_then(|id| ledger.message(id).ok().flatten()),
            ledger.member(member_id).ok().flatten(),
        ) {
            (Some(message), Some(member)) => {
                self.board.leads_it(&member, message.from).unwrap_or(false)
            }
            _ => false,
        };
        if !from_who_leads_it {
            return;
        }
        if let Some(slot) = self.slots().get_mut(&member_id) {
            if let Some(live) = slot.live.as_mut() {
                live.telling.more_arrived();
            }
            if slot.told_kind == Some(GaveUp::NotRead) {
                slot.told_unread = false;
            }
        }
    }

    /// One pass: every member that has something unread is started, told, or left as it is.
    /// What to do is the telling's to say; this only does it.
    fn deliver(self: &Arc<Self>) {
        self.write_down_those_in_a_turn();
        // A member whose terminal could not take its conversation up is started once more, on
        // a new one: whether or not anything waits for it, and in a paused project too, for
        // it is the same start the person asked for.
        let again: Vec<i64> = self
            .slots()
            .iter()
            .filter(|(_, slot)| slot.start_as_new && slot.live.is_none())
            .map(|(member_id, _)| *member_id)
            .collect();
        for member_id in again {
            self.start_as_new(member_id);
        }
        let Ok(members) = self.board.ledger().members_with_unread() else {
            return;
        };
        for member_id in members {
            let has_pane = self
                .slots()
                .get(&member_id)
                .is_some_and(|slot| slot.live.is_some());
            self.more_may_have_arrived(member_id);
            if has_pane {
                self.step(member_id);
            } else {
                self.start_for(member_id);
            }
            self.tell_of_what_did_not_arrive(member_id);
        }
    }

    fn start_as_new(self: &Arc<Self>, member_id: i64) {
        // Not waited for: whoever holds the turn may be changing this member, and the next
        // pass comes in a moment.
        let _turn = match self.turn.try_lock() {
            Ok(turn) => turn,
            Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        let wanted = self
            .slots()
            .get_mut(&member_id)
            .is_some_and(|slot| slot.live.is_none() && std::mem::take(&mut slot.start_as_new));
        if !wanted {
            return;
        }
        if let Ok(Some(member)) = self.board.ledger().member(member_id) {
            if !member.stopped && self.has_place(&member) {
                self.start_pane(&member);
            }
        }
    }

    /// When the board has stopped trying to get what is unread to a worker, whoever decides
    /// on its task is told, once: it told the terminal as often as it does and nothing came
    /// of it, or the terminal could not be started. Reasons that wait on the person, on work
    /// under way or on a moment passing are not this.
    fn tell_of_what_did_not_arrive(&self, member_id: i64) {
        let newest = self.next_unread(member_id);
        let Ok(Some(member)) = self.board.ledger().member(member_id) else {
            return;
        };
        // A worker that holds no task reads what waits with its next task: that is how it
        // is, nobody is at fault, and nothing anybody could run would change it.
        if !self.has_place(&member) {
            return;
        }
        // In a paused project nothing was tried: nobody is told that a member was not reached
        // while its terminal is not there. The project's own line says it is paused.
        let has_pane = self
            .slots()
            .get(&member_id)
            .is_some_and(|slot| slot.live.is_some());
        if !has_pane && self.is_paused(member.project_id) {
            return;
        }
        // A member the person stopped is never started by the board: what is written to it
        // waits, and whoever wrote hears of it.
        let stopped = member.stopped;
        let gave_up: Option<(String, GaveUp)> = {
            let mut slots = self.slots();
            let slot = slots.entry(member_id).or_default();
            let gave_up = match &slot.live {
                Some(live) => live
                    .telling
                    .held(self.now_ms(), newest)
                    .and_then(|hold| Some((hold.reason().to_owned(), hold.gave_up()?))),
                None if stopped => Some((String::new(), GaveUp::Stopped)),
                None if slot.failed_starts >= START_TRIES => slot
                    .start_error
                    .clone()
                    .map(|why| (why, GaveUp::NotStarted)),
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
        let written = if self.board.work_under_way(member_id).unwrap_or(false) {
            // Told of by its task, and marked there: a host started again finds the mark.
            self.board
                .tell_of(member_id, &Trouble::NotReached { why: &why, gave_up })
        } else {
            // The Chief, or a worker that holds no work under way.
            self.board.tell_of_member(member_id, &why, gave_up)
        };
        if let Ok(true) = written {
            self.announce(member_id);
            // Whoever was written to is told in turn.
            self.wake.notify_one();
        }
    }

    /// Starts a terminal for a member that has something to read and none running. This is a
    /// change of the board, made with the board's turn held from the look to the terminal
    /// being the member's: a task is never accepted in between.
    fn start_for(self: &Arc<Self>, member_id: i64) {
        // Not waited for: whoever holds the turn may be accepting this member's task, and the
        // next pass comes in a moment.
        let _turn = match self.turn.try_lock() {
            Ok(turn) => turn,
            Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        // Looked at again, now that nothing else changes.
        let has_pane = self
            .slots()
            .get(&member_id)
            .is_some_and(|slot| slot.live.is_some());
        if has_pane || self.next_unread(member_id).is_none() {
            return;
        }
        if let Ok(Some(member)) = self.board.ledger().member(member_id) {
            // A member the person stopped is theirs to start again. A worker that holds no
            // task has nowhere to be started: what waits for it is read with its next task.
            // In a paused project nothing is started for what is unread: the person
            // resumes it.
            if !member.stopped && self.has_place(&member) && !self.is_paused(member.project_id) {
                self.start_pane(&member);
            }
        }
    }

    /// Whether a member has work to be started for: the Chief always, a worker while it holds
    /// a task. Each is started in the project's folder.
    fn has_place(&self, member: &Member) -> bool {
        member.role == MemberRole::Chief
            || self
                .board
                .ledger()
                .open_task_of(member.id)
                .is_ok_and(|task| task.is_some())
    }

    /// Asks the member's telling what to do now, and does it. Asking and writing happen in one
    /// go, with the member's state held: no report of the harness's comes in between. What the
    /// pane was told is kept by its telling and nowhere else.
    fn step(self: &Arc<Self>, member_id: i64) {
        let newest = self.next_unread(member_id);
        let now = self.now_ms();
        let mut slots = self.slots();
        let Some(live) = slots.get_mut(&member_id).and_then(|slot| slot.live.as_mut()) else {
            return;
        };
        if live.command_running {
            return;
        }
        let door_full = matches!(&live.door, DeliveryDoor::File { path } if path.exists());
        match live.telling.next(now, newest, door_full) {
            Step::Nothing => return,
            Step::TypeLine { upto } => {
                let typed = self
                    .panes
                    .get(&live.pane_id)
                    .is_some_and(|pane| pane.write_input(text::POINTER.as_bytes()).is_ok());
                if !typed {
                    return;
                }
                live.telling.line_typed(now, upto);
                live.read_this_turn = None;
            }
            Step::PressEnter => {
                let pressed = self
                    .panes
                    .get(&live.pane_id)
                    .is_some_and(|pane| pane.write_input(b"\r").is_ok());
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
                let written = std::fs::write(&partial, text::POINTER).is_ok()
                    && std::fs::rename(&partial, path).is_ok();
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
                let filled: Vec<String> = args
                    .iter()
                    .map(|arg| {
                        arg.replace("{session}", &session)
                            .replace("{line}", text::POINTER)
                    })
                    .collect();
                let program = find_program(&self.cfg.env, program);
                let pane_id = live.pane_id.clone();
                // Run on a thread of its own, with a limit: a command that hangs holds up
                // this member alone, and not for long.
                let me = Arc::clone(self);
                let started = std::thread::Builder::new()
                    .name("cf-door-command".to_owned())
                    .spawn(move || {
                        // `None`: it did not end in time, and whether it handed the line in
                        // is not known.
                        let ended_well = match program {
                            None => Some(false),
                            Some(program) => match cf_process::Program::new(program)
                                .args(filled)
                                .ended_within(COMMAND_LIMIT)
                            {
                                Ok(Some(code)) => Some(code == 0),
                                Ok(None) => None,
                                Err(_) => Some(false),
                            },
                        };
                        me.command_ended(member_id, &pane_id, ended_well, upto);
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
        self.announce(member_id);
    }

    /// The harness's own command for handing a line in is over. `ended_well` is `None` when
    /// it was stopped at its limit: it may have handed the line in before that, so the line
    /// is not typed on top; a turn that does not follow is what says it was not.
    fn command_ended(&self, member_id: i64, pane_id: &str, ended_well: Option<bool>, upto: i64) {
        {
            let mut slots = self.slots();
            let Some(live) = slots
                .get_mut(&member_id)
                .and_then(|slot| slot.live.as_mut())
                .filter(|live| live.pane_id == pane_id)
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
        self.announce(member_id);
    }

    /// Where a member's pane runs: in the project's folder, every member. The board makes no
    /// folder for anybody. A worker that holds no task has no pane.
    fn place(&self, member: &Member, project: &Project) -> Result<PathBuf, String> {
        if member.role != MemberRole::Chief {
            self.board
                .ledger()
                .open_task_of(member.id)
                .map_err(|e| e.to_string())?
                .ok_or("it holds no task")?;
        }
        Ok(PathBuf::from(&project.dir))
    }

    fn start_pane(self: &Arc<Self>, member: &Member) {
        if self
            .slots()
            .get(&member.id)
            .is_some_and(|slot| slot.failed_starts >= START_TRIES)
        {
            return;
        }
        let started = self.try_start(member);
        let mut slots = self.slots();
        let slot = slots.entry(member.id).or_default();
        match started {
            Ok((live, pane)) => {
                if let Some(old) = slot.ended_pane.take() {
                    self.panes.kill(&old);
                }
                slot.start_error = None;
                slot.told_unread = false;
                let mut live = live;
                let mut ended = std::mem::take(&mut slot.ended_before);
                if !ended.is_empty() {
                    ended.append(&mut live.ended_at_start);
                    live.left = said_line(&ended, &live.others_at_start);
                    live.ended_at_start = ended;
                }
                slot.live = Some(live);
                drop(slots);
                self.rt.spawn(Arc::clone(self).watch(member.id, pane));
            }
            Err(why) => {
                // Counted like a harness that ended at start: not tried over and over.
                slot.failed_starts += 1;
                // On one line, whatever the system wrote: a member is shown on one.
                slot.start_error = Some(why.split_whitespace().collect::<Vec<_>>().join(" "));
            }
        }
    }

    fn try_start(&self, member: &Member) -> Result<(LivePane, Arc<PaneHandle>), String> {
        let ledger = self.board.ledger();
        let project = ledger
            .project(member.project_id)
            .map_err(|e| e.to_string())?
            .ok_or("its project is gone")?;
        let place = self.place(member, &project)?;
        // A member works in its own folder or is not started: a harness started anywhere else
        // would do there whatever it may do without asking.
        if !place.is_dir() {
            return Err(format!("its project's folder, {}, is not a folder", place.display()));
        }
        let harness = self
            .harnesses
            .get(member.harness.as_str())
            .ok_or_else(|| format!("this host has no harness named {}", member.harness))?;

        let launch_dir = self
            .cfg
            .launches_root
            .join(&project.slug)
            .join(&member.name);

        let socket = self.socket_path.to_string_lossy().into_owned();
        let cf4_dir = self.cfg.cf4.parent().unwrap_or(Path::new("/"));
        let mut path = cf4_dir.as_os_str().to_owned();
        if let Some(rest) = self.cfg.env.os("PATH") {
            path.push(":");
            path.push(rest);
        }
        let role = if member.role == MemberRole::Chief {
            "chief"
        } else {
            "worker"
        };
        let agent_env = vec![
            ("CF4_SOCKET".to_owned(), socket.clone()),
            ("CF4_MEMBER".to_owned(), member.pass.clone()),
            ("CF4_ROLE".to_owned(), role.to_owned()),
            ("PATH".to_owned(), path.to_string_lossy().into_owned()),
        ];
        let mcp = McpServer {
            name: "cf-board".to_owned(),
            command: self.cfg.cf4.to_string_lossy().into_owned(),
            args: vec!["mcp".to_owned()],
            env: vec![
                ("CF4_SOCKET".to_owned(), socket),
                ("CF4_MEMBER".to_owned(), member.pass.clone()),
                ("CF4_ROLE".to_owned(), role.to_owned()),
            ],
        };
        // As the harness itself will resolve it: a folder trusted for the launch is named so.
        let cwd = std::fs::canonicalize(&place).unwrap_or_else(|_| place.clone());
        // The conversation it comes back to: its own for a member that outlives its tasks (the
        // Chief), its task's for a worker. One that was kept under this harness is taken
        // up; with none, a new one is named. None is added when the member's own arguments
        // already say which conversation it is to be in.
        let of_task = match member.role {
            MemberRole::Chief => None,
            MemberRole::Worker => ledger
                .open_task_of(member.id)
                .map_err(|e| e.to_string())?
                .map(|task| task.id),
        };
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
        let spec = harness.launch(&MemberLaunch {
            conversation,
            model: member.model.as_deref(),
            args: &member.args,
            cwd: &cwd,
            launch_dir: &launch_dir,
            cf4: &self.cfg.cf4,
            agent_env: &agent_env,
            mcp: Some(&mcp),
            role_brief: text::role_brief(member.role),
        });
        let program = find_program(&self.cfg.env, &spec.program)
            .ok_or_else(|| format!("{} is not installed", spec.program))?;
        // The launch's own files, written fresh each time.
        let _ = std::fs::remove_dir_all(&launch_dir);
        std::fs::create_dir_all(&launch_dir)
            .map_err(|e| format!("its launch folder could not be made: {e}"))?;
        for file in &spec.files {
            std::fs::write(&file.path, &file.contents)
                .map_err(|e| format!("{} could not be written: {e}", file.path.display()))?;
        }

        let mut config = PaneConfig::new(
            program.to_string_lossy().into_owned(),
            cwd.to_string_lossy().into_owned(),
        );
        config.args = spec.args;
        config.env = spec.env;
        // The program is written down as a member's in the same moment it is started: nobody
        // who asks whose a caller is gets an answer while it is half done.
        // What the member's earlier terminals left running is seen to first: see
        // [`BoardRuntime::see_to_what_was_left`]. The member is started whatever comes of it.
        let seen_to = self.see_to_what_was_left(member.id).unwrap_or_default();
        // What was written down of the member's earlier terminals is forgotten when nothing
        // of theirs is running; while something is, it stays, and this terminal's is added.
        if self.running_of(member.id).is_some_and(|running| running.is_empty()) {
            let _ = self.board.ledger().member_processes_forget(member.id);
        }
        let mut programs = self.programs();
        let pane_id = self.panes.spawn(config).map_err(|e| e.to_string())?;
        let pane = self.panes.get(&pane_id).ok_or("its pane ended at once")?;
        let mut started_as = None;
        match pane.program() {
            Some(program) => {
                // Read at once, and taken only if it names this host as its starter: a
                // number that has already passed to another process names someone else.
                let identity = self.identities.as_ref().and_then(|identities| {
                    cf_process::identity::of(program.pid)
                        .filter(|its| its.starter == identities.me)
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
        Ok((
            LivePane {
                pane_id,
                telling: Telling::new(way_of(&spec.door), spec.status.settle_ms, self.now_ms()),
                door: spec.door,
                command_running: false,
                briefed: spec.briefed,
                has_read: false,
                started_on: (member.harness.clone(), member.model.clone(), member.args.clone()),
                last_reply: spec.last_reply,
                read_this_turn: None,
                to_keep,
                named_by_the_agent: (spec.conversation == Named::FromTheAgent && conversation.is_some())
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

    /// Follows one member's pane: what it reports, when its turn ends, and when it is gone.
    async fn watch(self: Arc<Self>, member_id: i64, pane: Arc<PaneHandle>) {
        let pane_id = pane.pane_id().to_owned();
        let mut events = pane.subscribe();
        // What was reported before this began to listen.
        let now = pane.snapshot();
        if let Some(root) = now.root_status {
            self.reported(member_id, &pane_id, Some((root.state, root.msg)));
        }
        let mut alive = now.alive;
        while alive {
            match events.recv().await {
                // With no root report, the harness has taken its report back.
                Ok(PaneEvent::StatusChanged { root, .. }) => {
                    self.reported(member_id, &pane_id, root.map(|root| (root.state, root.msg)));
                }
                Ok(PaneEvent::Exited { .. }) | Err(broadcast::error::RecvError::Closed) => {
                    alive = false;
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let now = pane.snapshot();
                    self.reported(member_id, &pane_id, now.root_status.map(|root| (root.state, root.msg)));
                    alive = now.alive;
                }
                Ok(_) => {}
            }
        }
        self.pane_ended(member_id, &pane_id);
        // A program that ended by itself may have left something running: that is ended
        // too, so that nothing of a terminal that is gone works on in the project's folder.
        let me = Arc::clone(&self);
        let _ = tokio::task::spawn_blocking(move || me.end_leftovers(&pane)).await;
    }

    /// What a member's harness reports now: its state, and the line of text it sent with it.
    fn reported(
        self: &Arc<Self>,
        member_id: i64,
        pane_id: &str,
        report: Option<(ProgramState, Option<String>)>,
    ) {
        let (state, line) = match report {
            Some((state, line)) => (Some(state), line),
            None => (None, None),
        };
        // A reply its harness has yet to hand over, and the turn it is awaited for.
        let mut awaited = None;
        // Its harness reports an error of its own.
        let errored;
        {
            let mut slots = self.slots();
            let Some(live) = slots
                .get_mut(&member_id)
                .and_then(|slot| slot.live.as_mut())
                .filter(|live| live.pane_id == pane_id)
            else {
                return;
            };
            // A harness that asks the person something in the middle of a turn reports that
            // it waits, and that it works again once it is answered: the turn that asked
            // goes on (the telling knows; see `Telling::in_turn`). Taken for a new turn, what
            // the turn was brought was forgotten, and a second read brought the next message.
            let was_in_turn = live.telling.in_turn();
            let turn_ended = live.telling.status(self.now_ms(), state);
            // Its harness is up: the conversation it was started on is one to come back to.
            // Kept in the store, for a host that comes after this one.
            if live.telling.idle_seen() {
                if let Some((of_task, harness, name)) = live.to_keep.take() {
                    let _ = self
                        .board
                        .ledger()
                        .conversation_set(member_id, of_task, &harness, &name);
                }
            }
            if live.telling.in_turn() && !was_in_turn {
                live.turn_began_ms = Some(SystemClock.now_ms());
                live.read_this_turn = None;
            }
            errored = state == Some(ProgramState::Error);
            if turn_ended {
                live.read_this_turn = None;
                // A turn that ended with the task unfinished is nudged, once, by the board's
                // rule. Done while this pane is still known to be the member's: a report that
                // comes late does not count for the pane that follows it.
                match live.last_reply.clone() {
                    None => {
                        let _ = self.board.turn_ended(member_id);
                    }
                    // What the agent said came with this very report: it is this turn's.
                    // A report carries one line: the first of what was said.
                    Some(LastReply::WithReport) => {
                        let _ = self
                            .board
                            .turn_ended_saying_its_first_line(member_id, line.as_deref());
                    }
                    // Its harness leaves what the agent said in a file. What is there is
                    // handed on, whatever still waits for the member: the board keeps the
                    // first words of a round. One that is not there yet is waited for only
                    // when the board would write something of this turn's end.
                    Some(LastReply::File(path)) => match said_since(&path, live.turn_began_ms) {
                        Some(said) => {
                            let _ = self.board.turn_ended_saying(member_id, Some(&said));
                        }
                        None if self.board.turn_end_counts(member_id).unwrap_or(false) => {
                            awaited = Some((path, live.turn_began_ms));
                        }
                        None => {}
                    },
                }
            }
        }
        if let Some((path, began)) = awaited {
            self.rt
                .spawn(Arc::clone(self).turn_ended_once_said(member_id, pane_id.to_owned(), path, began));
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
        if errored {
            self.rt
                .spawn(Arc::clone(self).told_of_an_error_that_stands(member_id, pane_id.to_owned(), line));
        }
        self.wake.notify_one();
        self.announce(member_id);
    }

    /// Tells of a harness's own error once it has stood for a moment: the same terminal
    /// still reports it. The board's rule says whether there is work under way, and whether
    /// the round was told of already.
    async fn told_of_an_error_that_stands(self: Arc<Self>, member_id: i64, pane_id: String, said: Option<String>) {
        tokio::time::sleep(ERROR_STANDS).await;
        let stands = self
            .slots()
            .get(&member_id)
            .and_then(|slot| slot.live.as_ref())
            .is_some_and(|live| {
                live.pane_id == pane_id && live.telling.state() == Some(ProgramState::Error)
            });
        if !stands {
            return;
        }
        let told = self.board.tell_of(
            member_id,
            &Trouble::HarnessError {
                said: said.as_deref(),
            },
        );
        if let Ok(true) = told {
            self.announce(member_id);
            // Whoever was written to is told in turn.
            self.wake.notify_one();
        }
    }

    /// The end of a turn whose reply was not there yet: looked for a little longer, outside
    /// everything that is held, and then the board's rule is applied with it or without.
    /// Not at all once the pane is no longer the member's, or a new turn of it began: that
    /// turn's own end is looked at.
    async fn turn_ended_once_said(
        self: Arc<Self>,
        member_id: i64,
        pane_id: String,
        path: PathBuf,
        began: Option<u64>,
    ) {
        let mut said = None;
        for _ in 0..SAID_LOOKS {
            tokio::time::sleep(SAID_LOOK_EVERY).await;
            said = said_since(&path, began);
            if said.is_some() {
                break;
            }
        }
        {
            let slots = self.slots();
            let still_its_turn_end = slots
                .get(&member_id)
                .and_then(|slot| slot.live.as_ref())
                .is_some_and(|live| live.pane_id == pane_id && !live.telling.in_turn());
            if !still_its_turn_end {
                return;
            }
            let _ = self.board.turn_ended_saying(member_id, said.as_deref());
        }
        self.wake.notify_one();
        self.announce(member_id);
    }

    fn pane_ended(&self, member_id: i64, pane_id: &str) {
        {
            let mut slots = self.slots();
            let Some(slot) = slots.get_mut(&member_id) else {
                return;
            };
            // A pane the board itself ended (its task was accepted) is no longer the member's.
            let Some(live) = slot.live.take_if(|live| live.pane_id == pane_id) else {
                return;
            };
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
                slot.ended_pane = Some(live.pane_id);
                drop(slots);
                self.wake.notify_one();
                self.announce(member_id);
                return;
            }
            // Whatever was said of the terminal that is gone is over.
            slot.note = None;
            // A pane is started for a member that has something to read. One that ended with
            // nothing read is counted, whether it got as far as idle or not.
            slot.failed_starts = if live.has_read {
                0
            } else {
                slot.failed_starts + 1
            };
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
            slot.ended_pane = Some(live.pane_id);
        }
        // It ended by itself (a terminal the person stopped, or one whose task was accepted,
        // was no longer the member's above). In the middle of its task with nothing to read,
        // nothing starts it again: whoever decides on the task is told, once.
        if !self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            if let Ok(Some(member)) = self.board.ledger().member(member_id) {
                if let Ok(Some(_)) = self.board.under_way_with_nothing_to_read(&member) {
                    let _ = self.board.tell_of(member_id, &Trouble::TerminalEnded);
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

    /// A member as the board shows it. Why it is not getting on is said to whoever reads:
    /// to the person with what the person can do; to a member's agent, which can neither
    /// start a member nor look at a terminal, with what it can.
    fn member_view(&self, member: &Member, for_the_person: bool) -> Result<MemberView, BoardError> {
        let ledger = self.board.ledger();
        let unread = ledger.unread_for_member(member.id)?;
        // What it is to be brought next: the telling is of that one.
        let newest = self.board.next_unread(member.id)?;
        let (pane_id, start_error, started_on) = {
            let slots = self.slots();
            let slot = slots.get(&member.id);
            (
                slot.and_then(|s| {
                    s.live
                        .as_ref()
                        .map(|live| live.pane_id.clone())
                        .or_else(|| s.ended_pane.clone())
                }),
                slot.and_then(|s| s.start_error.clone()),
                // Said only of a terminal that runs on something else than the member does now.
                slot.and_then(|s| s.live.as_ref())
                    .map(|live| &live.started_on)
                    .filter(|(harness, model, args)| {
                        *harness != member.harness || *model != member.model || *args != member.args
                    })
                    .map(|(harness, model, _)| match model {
                        Some(model) => format!("{harness} ({model})"),
                        None => harness.clone(),
                    }),
            )
        };
        let start_error = start_error.map(|why| {
            if why != ENDED_AS_IT_STARTED {
                why
            } else if for_the_person {
                format!("{why}; its last screen: cf4 screen {}", member.name)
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
        // In a paused project no terminal is started by the board: said of each member that
        // would have one (not of one the person stopped, nor of a worker with no task).
        let waits_for_resume =
            !running && !member.stopped && self.is_paused(member.project_id) && self.has_place(member);
        let held = if waits_for_resume {
            Some(if for_the_person {
                "the project is paused; resume it with: cf4 project resume".to_owned()
            } else {
                "the project is paused; only the person can resume it".to_owned()
            })
        } else if unread.is_empty() {
            // Nothing waits to be read, so nothing would start a terminal for it. A member
            // that needs one all the same says so: the last start failed, or its terminal
            // is gone in the middle of its task. The person starts it.
            // Only of a member that has somewhere to be started: the Chief, or a worker that
            // holds a task.
            let has_place = member.role == MemberRole::Chief
                || ledger.open_task_of(member.id)?.is_some();
            if running || member.stopped || !has_place {
                None
            } else if let Some(why) = start_error {
                Some(why)
            } else {
                self.board.under_way_with_nothing_to_read(member)?.map(|task| {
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
        } else if !self.has_place(member) {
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
                .get(&member.id)
                .and_then(|slot| slot.live.as_ref())
                .map(|live| live.telling.held(self.now_ms(), newest));
            // Where looking at its terminal is what helps, the board says how to the
            // person; a member's agent cannot look, and is told who can.
            let look = |why: &str| {
                if for_the_person {
                    format!("{why}; see: cf4 screen {}", member.name)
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
        Ok(MemberView {
            name: member.name.clone(),
            role: member.role,
            harness: member.harness.clone(),
            model: member.model.clone(),
            args: member.args.clone(),
            pane_id,
            running,
            status,
            unread: u32::try_from(unread.len()).unwrap_or(u32::MAX),
            held,
            stopped: member.stopped,
            started_on: started_on.filter(|_| running),
            // Of the terminal that runs now: how it came to be on the conversation it is
            // on, and what was done about what the terminals before it left running.
            note: self
                .slots()
                .get(&member.id)
                .map(|slot| {
                    let said: Vec<String> = [
                        slot.note.clone(),
                        slot.live.as_ref().and_then(|live| live.left.clone()),
                    ]
                    .into_iter()
                    .flatten()
                    .collect();
                    said.join("; ")
                })
                .filter(|said| running && !said.is_empty()),
        })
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
        let mut tasks = Vec::new();
        for task in ledger.tasks(project.id)? {
            tasks.push(self.board.task_view(&task)?);
        }
        Ok(BoardView {
            project: self.project_shown(project, caller),
            members,
            tasks,
            unread_for_you: u32::try_from(ledger.unread_for_person(project.id)?.len())
                .unwrap_or(u32::MAX),
            change,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(of_no_hosts_ending: bool, of_a_hosts_ending: bool, asked: bool, runs: bool) -> Known {
        Known {
            of_no_hosts_ending,
            of_a_hosts_ending,
            asked,
            runs,
        }
    }

    #[test]
    fn asked_to_end_and_gone_is_said_only_of_what_was_asked_and_is_gone() {
        // Asked, and gone. Whether or not it was still there a look earlier.
        assert_eq!(left_as(&known(true, false, true, false), true), Some(Left::AskedAndGone));
        // Gone before it was asked: it ended by itself, and nothing is said.
        assert_eq!(left_as(&known(true, false, false, false), true), None);
        // Asked, and there still.
        assert_eq!(left_as(&known(true, false, true, true), true), Some(Left::CouldNotBeEnded));
        // Never reached by the asking (the system refused to deliver it), and there still: not
        // said to have been asked (T-82).
        assert_eq!(left_as(&known(true, false, false, true), true), Some(Left::NotReached));
        // A host that only lists asks nothing.
        assert_eq!(left_as(&known(true, false, false, true), false), Some(Left::OnlyListed));
        assert_eq!(left_as(&known(true, false, false, false), false), None);
    }

    #[test]
    fn what_is_left_alone_is_said_while_it_runs_and_never_as_ended() {
        for ends in [true, false] {
            // Written down for a terminal a host itself ended.
            assert_eq!(left_as(&known(false, true, false, true), ends), Some(Left::ByAHostsEnding));
            assert_eq!(left_as(&known(false, true, false, false), ends), None);
            // Never written down: started by something that was, since.
            assert_eq!(left_as(&known(false, false, false, true), ends), Some(Left::NotSeen));
            assert_eq!(left_as(&known(false, false, false, false), ends), None);
        }
    }
}
