//! The board as the host runs it: the rules (`cf-engine`) joined to real panes, real copies
//! and each harness's adapter.
//!
//! A seat's pane is started when the seat has something to read and no pane is running: the
//! Chief's in the project's own folder, a worker's in the copy made for its task. A pane is
//! told it has something to read only when `cf_engine::may_point` allows it; the receipt is
//! the agent's own `cf4 inbox` call.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use cf_base::env::Env;
use cf_base::time::{Clock as _, SystemClock};
use cf_engine::{
    text, Board, BoardError, Caller, CopyLeft, GaveUp, Hold, Settled, Step, Telling, Trouble, Way,
};
use cf_harness::{Conversation, DeliveryDoor, Harness, LastReply, McpServer, Named, SeatLaunch};
use cf_ledger::{Ledger, Project, Seat};
use cf_panes::{PaneConfig, PaneEvent, PaneHandle};
use cf_proto::board::{parse_label, HarnessView};
use cf_proto::{
    AcceptOutcome, BoardCall, BoardReply, BoardView, ProgramState, SeatRole,
    SeatView,
};
use cf_worktrees::{carry, WorktreeManager};
use tokio::sync::{broadcast, Notify};
use uuid::Uuid;

use crate::registry::PaneRegistry;

/// How long a harness's own command for handing a message in is waited for. One that hangs
/// must not hold up the telling of anyone else.
const COMMAND_LIMIT: Duration = Duration::from_secs(5);
/// How often the board looks at what there is to tell. An Enter follows its line by this
/// much at the latest.
const TICK: Duration = Duration::from_millis(100);
/// How many times in a row a seat's harness may end with nothing read before the board
/// stops starting it: at start, or after a turn in which it did not read. Each start may be
/// a paid turn of a model.
const START_TRIES: u32 = 2;
/// Why a seat is down when its harness never got as far as idle. Where to look is added
/// for whoever reads it: the person can look at its last screen, a seat's agent cannot.
const ENDED_AS_IT_STARTED: &str = "its harness ended as it started";
/// How long an accept waits for the seat's turn to end. A seat reports its task from inside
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
            | BoardCall::TaskDiff { .. }
    )
}

/// What the host needs to run a board.
pub struct BoardConfig {
    pub ledger_path: PathBuf,
    /// Where task copies are made.
    pub copies_root: PathBuf,
    /// Where each launch's own files are written.
    pub launches_root: PathBuf,
    /// The `cf4` command a seat's agent runs.
    pub cf4: PathBuf,
    pub env: Env,
    pub harnesses: Vec<Arc<dyn Harness>>,
    /// What is done about what a seat's earlier terminals left running.
    pub leftovers: Leftovers,
}

/// What is done, just before a seat's terminal starts, about what its earlier terminals
/// left running: the terminals of a host that was killed, most of all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Leftovers {
    /// What is the seat's, by what was written down while its terminals lived, and works
    /// in a task's copy is ended. Everything else is left alone and said.
    #[default]
    End,
    /// Nothing is ended. What was found is said on the seat's line.
    ListOnly,
}

/// What a read brought a seat: kept while its turn goes on, and given again if it asks
/// again, since the answer to a read may be lost on its way and the read is done by then.
#[derive(Clone)]
struct Brought {
    /// The message, when there was one.
    message: Option<i64>,
    /// The seat's place on the board and the task it holds as it stands, when that read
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
    /// Whether the agent has been given the seat's role text.
    briefed: bool,
    /// Whether the agent has read its inbox in this pane. With its first read it is told
    /// the task its seat holds, as it stands; and a pane that ends with nothing read did not
    /// do what it was started for.
    has_read: bool,
    /// What it was started on: the seat's harness, model and arguments at that moment. A
    /// seat changed since runs this until its next start.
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
    /// the seat's own): `None` when it was started on a new one, or on none.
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
    /// What was done, as this terminal was started, about what the seat's terminals before
    /// it left running; said on the seat's line while this one runs.
    left: Option<String>,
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

/// The programs of the seats' terminals: what a seat's own commands are started under. One
/// is written down in the same moment its program is started, and stays until everything
/// that program started is seen to be gone. So whoever asks "is this caller inside a seat's
/// terminal" is never answered from a list that a starting or an ending terminal is not in.
#[derive(Default)]
struct SeatPrograms {
    known: Vec<SeatProgram>,
    /// Terminals whose program the system could not name when it was started, each with
    /// its seat.
    unknown: Vec<(i64, String)>,
}

struct SeatProgram {
    seat_id: i64,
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

/// How long what a seat's earlier terminals left is given to end when asked, before it is
/// ended without asking; how often it is looked for meanwhile; and how many looks after
/// that before it is said to be still there.
const LEFT_GRACE: Duration = Duration::from_secs(2);
const LEFT_LOOK: Duration = Duration::from_millis(100);
const LEFT_LAST_LOOKS: u32 = 20;

/// How many rows of a seat's terminals' processes there may be before those that name
/// nothing any more are forgotten.
const FORGET_OVER: usize = 256;

/// The folders that are a seat's own: see [`BoardRuntime::folders_of`].
#[derive(Default)]
struct SeatFolders {
    /// The copies of the tasks it holds or held.
    copies: Vec<PathBuf>,
    /// For a Chief, the project's folder.
    project: Option<PathBuf>,
}

impl SeatFolders {
    /// Whether a process works in a folder of the seat's own, and so vouches for what it
    /// starts. One that works anywhere else, or of which that cannot be told, does not.
    fn holds(&self, its: &cf_process::identity::Identity) -> bool {
        match cf_process::identity::folder_of(its) {
            cf_process::identity::Folder::In(dir) => self
                .copies
                .iter()
                .chain(self.project.iter())
                .any(|own| dir.starts_with(own)),
            _ => false,
        }
    }
}

/// One process as it was written down for a seat's terminal: what names it, what a host
/// has done about it ([`cf_ledger::Closed`]), and which terminal it was written down for
/// (the unique id of that terminal's own program; 0 where that was not written).
#[derive(Debug, Clone, Copy)]
struct SeenRow {
    seen: cf_process::identity::Seen,
    closed: cf_ledger::Closed,
    terminal: u64,
}

/// The rows no host has dealt with, terminal by terminal: what is ended at the seat's next
/// start comes from these, and what is written down for it goes under the same terminal.
fn open_by_terminal(rows: &[SeenRow]) -> std::collections::BTreeMap<u64, Vec<cf_process::identity::Seen>> {
    let mut by_terminal: std::collections::BTreeMap<u64, Vec<cf_process::identity::Seen>> =
        std::collections::BTreeMap::new();
    for row in rows.iter().filter(|row| row.closed == cf_ledger::Closed::No) {
        by_terminal.entry(row.terminal).or_default().push(row.seen);
    }
    by_terminal
}

/// Where one of a seat's leftover processes was found to work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorksIn {
    /// In a copy of a task the seat holds or held: the board's, and the seat's.
    InItsCopy,
    /// Anywhere else: another seat's copy, the project, a folder of its own.
    Elsewhere,
    /// The system would not say.
    NotTold,
}

/// A process as it is said to the person: its program's name and its number, and no more
/// of its command line. What it was handed there may be anybody's: a server a seat's
/// terminal started runs the jobs of whoever calls it. Said only: nothing is anyone's, and
/// nothing is ended, on a name.
fn said_of(pid: u32) -> String {
    let command = cf_process::tree::command_of(pid).unwrap_or_default();
    let program = command
        .split_whitespace()
        .next()
        .and_then(|program| program.rsplit('/').next())
        .unwrap_or_default();
    if program.is_empty() {
        format!("pid {pid}")
    } else {
        format!("{program} (pid {pid})")
    }
}

/// How often the processes of a seat's terminal are written down while its agent is in a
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

/// On the line of a seat whose terminal is on a new conversation because its own could not
/// be taken up.
const NEW_CONVERSATION: &str = "its conversation could not be taken up; it was started on a new one";

/// How long a harness's own error stands before whoever decides is told of it: one that
/// the harness gets over by itself (it tries again) is over well within this.
const ERROR_STANDS: Duration = Duration::from_secs(2);

/// The fewest characters of a work's name that name it.
const SHOWN_NAME_LEAST: usize = 8;

/// Who a look at a task's work is written down for: the seat that looked, or the person.
fn reader_of(caller: &Caller) -> Option<i64> {
    match caller {
        Caller::Seat(seat) => Some(seat.id),
        Caller::Person => None,
    }
}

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
struct SeatSlot {
    live: Option<LivePane>,
    /// The seat's last pane, kept so its last screen can still be read.
    ended_pane: Option<String>,
    failed_starts: u32,
    start_error: Option<String>,
    /// Somebody was told that what is unread did not get to this seat: told once for each
    /// such spell, until the seat reads, is being told again, or is started.
    told_unread: bool,
    /// How the board had given up when that was said: told and not read is tried anew by
    /// a line from whoever leads the seat.
    told_kind: Option<GaveUp>,
    /// The newest message that was seen to wait for this seat: one after it is news.
    newest_seen: Option<i64>,
    /// Its terminal was started to take its conversation up and ended at once: it is to be
    /// started once more, on a new conversation.
    start_as_new: bool,
    /// What its reader should know of the terminal that runs now: it is on a new
    /// conversation because its own could not be taken up.
    note: Option<String>,
    /// What the terminal that could not take its conversation up had to say of what the
    /// terminals before it left running: said by the terminal that is started in its place.
    left_before: Option<String>,
}

pub struct BoardRuntime {
    board: Board,
    cfg: BoardConfig,
    socket_path: PathBuf,
    panes: Arc<PaneRegistry>,
    harnesses: HashMap<&'static str, Arc<dyn Harness>>,
    seats: Mutex<HashMap<i64, SeatSlot>>,
    programs: Mutex<SeatPrograms>,
    /// See [`Identities`]. Read once, as the host opens.
    identities: Option<Identities>,
    /// When the processes of the seats in a turn were last written down.
    written_down: Mutex<Instant>,
    /// Held by whoever is writing the seats' processes down: one at a time.
    recording: Mutex<()>,
    /// The terminals that lived when this host began to stop: see [`BoardRuntime::closed`].
    lived_at_closing: Mutex<Vec<(i64, u64)>>,
    /// Held by the one call that is changing the board. A change checks, then acts, with git
    /// in between: two at once would both pass the check. Starting a seat's terminal is such
    /// a change too: it is never under way while a task is being accepted.
    turn: Mutex<()>,
    /// The projects whose seats the board does not start: every project that was on the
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
        let board = Board::new(ledger, Arc::new(SystemClock));
        let harnesses = cfg
            .harnesses
            .iter()
            .map(|harness| (harness.id(), Arc::clone(harness)))
            .collect();
        let (changed, _) = broadcast::channel(64);
        // Every project the store holds opens paused: its seats come back on the person's
        // word, each in its own conversation, and not by themselves for what is unread.
        let paused: HashSet<i64> = board
            .ledger()
            .projects()
            .map(|projects| projects.iter().map(|project| project.id).collect())
            .unwrap_or_default();
        // What an earlier run of the machine wrote down of the seats' terminals names
        // nothing that runs now.
        let identities = Identities::read();
        if let Some(identities) = &identities {
            let _ = board.ledger().seat_processes_forget_other_runs(&identities.boot);
        }
        let runtime = Self {
            board,
            cfg,
            socket_path: socket_path.to_path_buf(),
            panes,
            harnesses,
            seats: Mutex::new(HashMap::new()),
            programs: Mutex::new(SeatPrograms::default()),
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
        // Before any seat is started and before anyone is answered: a task whose merge was
        // made as the host last stopped is written down as accepted.
        runtime.settle_accepting();
        Ok(Arc::new(runtime))
    }

    /// Settles every merge that was written down as about to be made and never as made:
    /// an accept nobody heard the end of, because the host stopped in the middle of it.
    /// Done as the board opens, before any seat is started. Nothing here stops the open.
    fn settle_accepting(&self) {
        let Ok(marks) = self.board.ledger().accepting_all() else {
            return;
        };
        for mark in marks {
            self.settle(&mark);
        }
    }

    /// As [`BoardRuntime::settle_accepting`], for one task, if anything is written down
    /// for it.
    fn settle_accepting_of(&self, task_id: i64) -> Option<Settled> {
        let mark = self.board.ledger().accepting_of(task_id).ok()??;
        self.settle(&mark)
    }

    /// Whether the merge was made is read from the project: its commit is in its branch,
    /// or it is not. A project that cannot be read says neither.
    fn settle(&self, mark: &cf_ledger::Accepting) -> Option<Settled> {
        let ledger = self.board.ledger();
        let project = ledger
            .task(mark.task_id)
            .ok()
            .flatten()
            .and_then(|task| ledger.project(task.project_id).ok().flatten());
        let in_branch = match &project {
            None => Err("its project is no longer on the board".to_owned()),
            Some(project) if !Path::new(&project.dir).is_dir() => {
                Err(format!("its folder {} is not there", project.dir))
            }
            Some(project) => self
                .worktrees(project)
                .is_merged(&self.destination_of(project, mark.task_id), &mark.commit, &mark.branch)
                .map_err(|e| e.to_string()),
        };
        // The accept removes the copy before it writes the task down: when the merge was
        // made and nothing is at the copy's place, the copy went then. What git still
        // keeps of it is tidied as a removal does, and the board lists no copy. A folder
        // that is there is kept: nobody looked at what its terminal left.
        let copy_left = match (&in_branch, &project, ledger.copy_of(mark.task_id)) {
            (Ok(true), Some(project), Ok(Some(copy))) if !Path::new(&copy.path).exists() => {
                let gone = self
                    .worktrees(project)
                    .remove_copy(&self.destination_of(project, mark.task_id), &copy)
                    .is_ok_and(|removed| removed.copy_is_gone());
                // A removal that was itself cut short: the folder went, and git keeps
                // something for the copy still. Kept, and said as that.
                if gone {
                    CopyLeft::Nothing
                } else {
                    CopyLeft::NoFolder
                }
            }
            (Ok(true), _, Ok(None)) => CopyLeft::Nothing,
            _ => CopyLeft::ItsFolder,
        };
        self.board.settle_accepting(mark, in_branch, copy_left).ok()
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
    /// (a program an accept kept a copy for) or was out of the host's reach (a command
    /// that had lost its starter): a later host says it at the seat's next start, and ends
    /// none of it. **Not** the rows of a terminal that had ended by itself before: nobody
    /// ended that one, and its command is ended at the seat's next start.
    pub fn closed(&self) {
        let lived: Vec<(i64, u64)> = std::mem::take(
            &mut *self
                .lived_at_closing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for (seat_id, terminal) in lived {
            let _ = self.board.ledger().seat_processes_closed(seat_id, terminal);
        }
    }

    /// The terminals whose own program runs now: each seat's, by the unique id of that
    /// program.
    fn terminals_that_live(&self) -> Vec<(i64, u64)> {
        self.programs()
            .known
            .iter()
            .filter_map(|known| known.identity.map(|its| (known.seat_id, its)))
            .filter(|(_, its)| cf_process::identity::of(its.pid).is_some_and(|now| now.unique == its.unique))
            .map(|(seat_id, its)| (seat_id, its.unique))
            .collect()
    }

    /// The host itself ended this terminal of a seat's while it lived (a stop, an accept,
    /// a close), and has ended what it ends of what the terminal started. What is written
    /// down **for that terminal** is marked so: what still runs of it is said at the seat's
    /// next start and left alone. `None` when there was no terminal to end, or its program
    /// had ended by itself already: nothing is marked then. Its command may be running on
    /// with nobody there, as after a killed host, and is ended at the seat's next start.
    fn ended_by_the_host(&self, seat_id: i64, terminal: Option<u64>) {
        if let Some(terminal) = terminal {
            let _ = self.board.ledger().seat_processes_closed(seat_id, terminal);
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

    /// A folder that can be a project: a folder, and a git repository with a commit, of
    /// which it is the top folder. It is written from the top, or from the person's home
    /// (`~`): a folder named any other way would be looked for in the place this host
    /// happens to run in.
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
        cf_worktrees::git::rev_parse_head(Path::new(&dir)).map_err(|_| {
            refused(format!(
                "{dir} is not a git repository with a commit; each task gets a copy made by git"
            ))
        })?;
        // Git's own folder, or a repository with no checked-out files, answers for a commit
        // too and is no place to work in.
        if !cf_worktrees::git::is_checkout(Path::new(&dir)) {
            return Err(refused(format!(
                "{dir} is git's own folder, or a repository with no checked-out files; a \
                 project is a folder with a checkout of its repository"
            )));
        }
        // A copy is all of the repository, and what is lent, shown and merged is named from
        // its top: a folder inside one is no project. Said with where the top is.
        if let Ok(Some(top)) = cf_worktrees::git::below_the_top(Path::new(&dir)) {
            return Err(refused(format!(
                "{dir} is inside a git repository whose top folder is {top}; a project is the \
                 top folder of its git repository: each task gets a copy of all of it. Add {top}"
            )));
        }
        Ok(dir)
    }

    fn programs(&self) -> std::sync::MutexGuard<'_, SeatPrograms> {
        self.programs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The program of every seat's terminal that may still have something running under it,
    /// and whether there is a seat's terminal whose program is not known: with one of those
    /// running, a caller that is under none of the known programs may still be an agent's.
    /// A terminal that is not a seat's is not among them.
    pub fn seat_programs(&self) -> (Vec<cf_process::tree::Root>, bool) {
        let mut programs = self.programs();
        programs
            .unknown
            .retain(|(_, pane_id)| self.panes.get(pane_id).is_some_and(|pane| pane.snapshot().alive));
        (
            programs.known.iter().map(|known| known.program.clone()).collect(),
            !programs.unknown.is_empty(),
        )
    }

    /// What was written down of a seat's terminals in this run of the machine.
    fn seen_of(&self, seat_id: i64, identities: &Identities) -> Vec<SeenRow> {
        self.board
            .ledger()
            .seat_processes(seat_id)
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

    /// The folders that are a seat's own: the copies of the tasks it holds or held, and for
    /// a Chief the project's folder, where it works. `copies` are the board's: what is
    /// ended is ended only there.
    fn folders_of(&self, seat_id: i64) -> SeatFolders {
        let ledger = self.board.ledger();
        let mut folders = SeatFolders::default();
        let Ok(Some(seat)) = ledger.seat(seat_id) else {
            return folders;
        };
        let whole = |path: &str| std::fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
        for task in ledger.tasks(seat.project_id).unwrap_or_default() {
            if task.assignee == Some(seat_id) {
                if let Ok(Some(copy)) = ledger.copy_of(task.id) {
                    folders.copies.push(whole(&copy.path));
                }
            }
        }
        if seat.role == SeatRole::Chief {
            if let Ok(Some(project)) = ledger.project(seat.project_id) {
                folders.project = Some(whole(&project.dir));
            }
        }
        folders
    }

    /// The processes running now that are of a seat's terminals, the one it has and those
    /// it had: by what was written down while they lived, and by nothing else (see
    /// [`cf_process::identity::theirs`]). One of them that runs vouches for what it starts
    /// only while it works in a folder of the seat's own: a server that a terminal started
    /// and that lives on somewhere else runs other callers' jobs, and those are theirs.
    /// `None` when that cannot be told here.
    fn running_of(&self, seat_id: i64) -> Option<Vec<cf_process::identity::Identity>> {
        let identities = self.identities.as_ref()?;
        let seen: Vec<cf_process::identity::Seen> =
            self.seen_of(seat_id, identities).into_iter().map(|row| row.seen).collect();
        if seen.is_empty() {
            return Some(Vec::new());
        }
        let live = cf_process::identity::all()?;
        let folders = self.folders_of(seat_id);
        Some(cf_process::identity::theirs(
            &live,
            &seen,
            Some(identities.me),
            &|its| folders.holds(its),
        ))
    }

    /// Writes these down as a seat's, each once, for one of its terminals (by the unique
    /// id of that terminal's own program).
    fn write_down(
        &self,
        seat_id: i64,
        identities: &Identities,
        theirs: &[cf_process::identity::Identity],
        terminal: u64,
    ) {
        for one in theirs {
            if one.unique != identities.me {
                let _ = self.board.ledger().seat_process_seen(
                    seat_id,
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

    /// Sees to what a seat's earlier terminals left running, just before its next one is
    /// started. Returns what there is to say of it on the seat's line.
    ///
    /// The owner, 2026-11-29: "end a surviving process only when ownership is established,
    /// leave unrelated processes alone, and surface uncertainty to the person."
    ///
    /// - **Whose:** by [`cf_process::identity::theirs`] and what was written down while
    ///   the terminals lived. Not by a name, a command line or a number. One of theirs
    ///   that runs vouches for what it starts only while it works in a folder of the
    ///   seat's own ([`BoardRuntime::folders_of`]): a build server a terminal started
    ///   lives on somewhere else and runs other seats' jobs, which are not this seat's.
    /// - **Terminal by terminal.** Each row is of one terminal. What a host does to the
    ///   seat's terminal says nothing of an earlier one: a terminal that ended by itself
    ///   is not made "ended by the board" by a stop, a close or a quit that came later
    ///   and found no terminal there.
    /// - **Ended:** what comes from a terminal that **no host itself ended** (the host was
    ///   killed, or the harness ended by itself with its command still running), that no
    ///   accept kept the copy with, **and** that works in a copy of a task the seat holds
    ///   or held.
    /// - **Said, and left alone:** what comes from a terminal a host itself ended while it
    ///   lived (a stop, an accept, the host's own orderly end): the host ended then what
    ///   it ends, and what still runs was left on purpose or was out of its reach. What
    ///   an accept kept the seat's copy with. And the seat's that works anywhere but in
    ///   its copies; and whatever works in the seat's copy and is not known to be the
    ///   seat's.
    /// - **What is said of each** is the program's name and its number, and no more of its
    ///   command line; and of whose it is, only what is known: it was left by an earlier
    ///   terminal of the seat's **or by something that terminal had started**. A server a
    ///   terminal started in the seat's own copy runs the jobs of whoever calls it, and
    ///   nothing tells one of those from the seat's own.
    /// - **Where a process works** is read from the system for that very process
    ///   ([`cf_process::identity::folder_of`]). One that ended by itself meanwhile is not
    ///   spoken of; one whose folder the system will not tell is said as that.
    /// - **How:** each is asked by its number and version together, as the read that
    ///   judged it gave them; the system reaches that very process or nobody. What is to
    ///   be ended is written down before anything is asked, under the terminal it comes
    ///   from, so that what was the seat's through a shell is still the seat's once the
    ///   shell has gone. It is looked for again, read and judged afresh each time; what
    ///   is still there after [`LEFT_GRACE`] is ended without asking; what is there after
    ///   that is said.
    /// - **Never** while a terminal of the seat's runs, and never the host.
    ///
    /// The seat is started whatever comes of this.
    fn see_to_what_was_left(&self, seat_id: i64, copy: Option<&Path>) -> Option<String> {
        use cf_ledger::Closed;
        use cf_process::identity::{self, Folder, Identity, Seen, Sent};
        let identities = self.identities.as_ref()?;
        let runs = self
            .programs()
            .known
            .iter()
            .filter(|known| known.seat_id == seat_id)
            .filter_map(|known| known.identity)
            .any(|its| identity::of(its.pid).is_some_and(|now| now.unique == its.unique));
        if runs || self.seen_of(seat_id, identities).is_empty() {
            return None;
        }
        let folders = self.folders_of(seat_id);
        // What runs; what of it is theirs by everything that is written down; what of it
        // is theirs by rows a host marked as of a terminal it ended itself; and, terminal
        // by terminal, what of it is theirs by rows no host has dealt with.
        struct Judged {
            live: Vec<Identity>,
            named: Vec<Identity>,
            of_a_terminal_a_host_ended: Vec<Identity>,
            to_end: Vec<(u64, Vec<Identity>)>,
        }
        let judge = || -> Option<Judged> {
            let live = identity::all()?;
            let rows = self.seen_of(seat_id, identities);
            let vouches = |its: &Identity| folders.holds(its);
            let by = |rows: &[Seen]| identity::theirs(&live, rows, Some(identities.me), &vouches);
            let every: Vec<Seen> = rows.iter().map(|row| row.seen).collect();
            let host_ended: Vec<Seen> = rows
                .iter()
                .filter(|row| row.closed == Closed::ByAHost)
                .map(|row| row.seen)
                .collect();
            let named = by(&every);
            let of_a_terminal_a_host_ended = by(&host_ended);
            let to_end = open_by_terminal(&rows)
                .into_iter()
                .map(|(terminal, rows)| (terminal, by(&rows)))
                .collect();
            Some(Judged {
                live,
                named,
                of_a_terminal_a_host_ended,
                to_end,
            })
        };
        let ends = self.cfg.leftovers == Leftovers::End && identities.signals;

        // By unique id: where each of theirs was found to work, by the read made right
        // after the read that judged it (one that ended meanwhile is in neither); how each
        // is said; which of them come from a terminal no host has dealt with; and which
        // from one a host itself ended.
        let mut placed: HashMap<u64, WorksIn> = HashMap::new();
        let mut said: HashMap<u64, String> = HashMap::new();
        let mut of_no_hosts_ending: HashSet<u64> = HashSet::new();
        let mut of_a_hosts_ending: HashSet<u64> = HashSet::new();
        let mut asked: HashSet<u64> = HashSet::new();
        let began = Instant::now();
        let mut last_looks = 0;
        let still_there: Vec<u64> = loop {
            let Some(judged) = judge() else {
                break Vec::new();
            };
            let mut unclosed: Vec<Identity> = Vec::new();
            for (terminal, theirs) in &judged.to_end {
                self.write_down(seat_id, identities, theirs, *terminal);
                for its in theirs {
                    if of_no_hosts_ending.insert(its.unique) || unclosed.iter().all(|one| one.unique != its.unique) {
                        unclosed.push(*its);
                    }
                }
            }
            unclosed.sort_by_key(|its| its.unique);
            unclosed.dedup_by_key(|its| its.unique);
            of_a_hosts_ending.extend(judged.of_a_terminal_a_host_ended.iter().map(|its| its.unique));
            for its in &judged.named {
                if placed.contains_key(&its.unique) {
                    continue;
                }
                let place = match identity::folder_of(its) {
                    // It ended by itself: nothing is said of it.
                    Folder::Gone => continue,
                    Folder::In(dir) if folders.copies.iter().any(|copy| dir.starts_with(copy)) => {
                        WorksIn::InItsCopy
                    }
                    Folder::In(_) => WorksIn::Elsewhere,
                    Folder::Unknown => WorksIn::NotTold,
                };
                said.insert(its.unique, said_of(its.pid));
                placed.insert(its.unique, place);
            }
            let to_end: Vec<Identity> = unclosed
                .into_iter()
                .filter(|its| placed.get(&its.unique) == Some(&WorksIn::InItsCopy))
                .collect();
            let past = began.elapsed() >= LEFT_GRACE;
            if to_end.is_empty() || !ends || (past && last_looks >= LEFT_LAST_LOOKS) {
                break to_end.iter().map(|its| its.unique).collect();
            }
            for its in &to_end {
                if !asked.contains(&its.unique) {
                    if identity::ask_to_end(its) == Sent::Delivered {
                        asked.insert(its.unique);
                    }
                } else if past {
                    let _ = identity::end_now(its);
                }
            }
            if past {
                last_looks += 1;
            }
            std::thread::sleep(LEFT_LOOK);
        };

        // What runs now, read once more: of what was placed, what is still there; and
        // whatever works in the seat's copy and is not the seat's by any of that.
        let (live, theirs_now) = judge().map(|judged| (judged.live, judged.named)).unwrap_or_default();
        let runs_still = |unique: &u64| live.iter().any(|its| its.unique == *unique);
        let whole = |copy: &Path| std::fs::canonicalize(copy).unwrap_or_else(|_| copy.to_path_buf());
        let strangers: Vec<String> = match copy.map(whole) {
            None => Vec::new(),
            Some(copy) => live
                .iter()
                .filter(|its| {
                    its.unique != identities.me
                        && theirs_now.iter().all(|one| one.unique != its.unique)
                })
                .filter(|its| matches!(identity::folder_of(its), Folder::In(dir) if dir.starts_with(&copy)))
                .map(|its| said_of(its.pid))
                .collect(),
        };
        let of = |place: WorksIn, running_only: bool| -> Vec<u64> {
            let mut ids: Vec<u64> = placed
                .iter()
                .filter(|(unique, at)| **at == place && (!running_only || runs_still(unique)))
                .map(|(unique, _)| *unique)
                .collect();
            ids.sort_unstable();
            ids
        };
        let name = |ids: &[u64]| -> String {
            ids.iter()
                .filter_map(|id| said.get(id).cloned())
                .collect::<Vec<_>>()
                .join(", ")
        };
        // In its copy: what came from a terminal no host has dealt with and is gone now
        // was ended here; what came from a terminal a host itself ended, and what an
        // accept kept the copy with, is left alone, each said as what it is.
        let ended: Vec<u64> = of(WorksIn::InItsCopy, false)
            .into_iter()
            .filter(|id| of_no_hosts_ending.contains(id) && !still_there.contains(id))
            .collect();
        let (left_by_a_hosts_ending, kept_by_an_accept): (Vec<u64>, Vec<u64>) = of(WorksIn::InItsCopy, true)
            .into_iter()
            .filter(|id| !of_no_hosts_ending.contains(id))
            .partition(|id| of_a_hosts_ending.contains(id));
        let (elsewhere, not_told) = (of(WorksIn::Elsewhere, true), of(WorksIn::NotTold, true));
        // Whose it is, as far as it is known: an earlier terminal of the seat's left it, or
        // something that terminal had started did.
        const BY: &str = "by an earlier terminal of its, or by something that terminal had started";
        let mut parts: Vec<String> = Vec::new();
        if !ended.is_empty() {
            parts.push(format!("left running in its copy {BY}, and it was ended: {}", name(&ended)));
        }
        if !still_there.is_empty() {
            parts.push(if ends {
                format!("left running in its copy {BY}, and it could not be ended: {}", name(&still_there))
            } else {
                format!(
                    "left running in its copy {BY}, and nothing is ended here, only listed: {}",
                    name(&still_there)
                )
            });
        }
        if !left_by_a_hosts_ending.is_empty() {
            parts.push(format!(
                "left running in its copy by a terminal of its that the board itself ended, or by something that terminal had started, and left alone: {}",
                name(&left_by_a_hosts_ending)
            ));
        }
        if !kept_by_an_accept.is_empty() {
            parts.push(format!(
                "left running in its copy {BY}; an accept kept the copy with it running there, and it is left alone: {}",
                name(&kept_by_an_accept)
            ));
        }
        if !elsewhere.is_empty() {
            parts.push(format!(
                "left running outside its copies {BY} (a server it started runs the jobs of whoever calls it), and left alone: {}",
                name(&elsewhere)
            ));
        }
        if !not_told.is_empty() {
            parts.push(format!(
                "left running {BY}, where could not be told, and left alone: {}",
                name(&not_told)
            ));
        }
        if !strangers.is_empty() {
            parts.push(format!(
                "working in its copy and not known to be its own, left alone: {}",
                strangers.join(", ")
            ));
        }
        (!parts.is_empty()).then(|| parts.join("; "))
    }

    /// Writes down the processes of these seats' terminals as the system tells them apart
    /// now: each that is theirs by what is already written down, and each in the session of
    /// a terminal's program that is still running. A host that comes after this one, should
    /// this one be killed, knows by them what the terminals left. Nothing is ended here.
    ///
    /// What was written down and names nothing any more (its process is gone, and no
    /// running process names it as whoever started or forked it) is forgotten once there
    /// is much of it: nothing can come to name it later.
    fn write_down_processes(&self, seats: &[i64]) {
        let Some(identities) = self.identities.as_ref() else {
            return;
        };
        if seats.is_empty() {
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
        for seat_id in seats {
            let rows = self.seen_of(*seat_id, identities);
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
                        .seat_processes_drop(*seat_id, &identities.boot, &gone);
                    seen = matter;
                }
            }
            let folders = self.folders_of(*seat_id);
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
                self.write_down(*seat_id, identities, &new, terminal);
            };
            let leaders: Vec<cf_process::identity::Identity> = self
                .programs()
                .known
                .iter()
                .filter(|known| known.seat_id == *seat_id)
                .filter_map(|known| known.identity)
                .collect();
            for leader in &leaders {
                write(cf_process::identity::in_session_of(leader), leader.unique);
            }
            for (terminal, rows) in open {
                let theirs = cf_process::identity::theirs(
                    &live,
                    &rows,
                    Some(identities.me),
                    &|its| folders.holds(its),
                );
                write(theirs, terminal);
            }
        }
    }

    /// The seats whose agent is in a turn have their terminals' processes written down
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
            .map(|(seat_id, _)| *seat_id)
            .collect();
        self.write_down_processes(&in_a_turn);
    }

    /// Everything a seat's terminal started is seen to be gone: its program holds nobody.
    fn forget_program(&self, pane_id: &str) {
        let mut programs = self.programs();
        programs.known.retain(|known| known.pane_id != pane_id);
        programs.unknown.retain(|(_, id)| id != pane_id);
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.began.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn slots(&self) -> std::sync::MutexGuard<'_, HashMap<i64, SeatSlot>> {
        // A panic while the map was held leaves the map as it was; it is still the truth.
        self.seats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The checkout a task's work begins from and is merged into: where its copy is made
    /// from, what a look at it is compared with, and where an accept puts it.
    ///
    /// The one place that says so. Today it is the project's own folder, for every task.
    /// With features (the `leads` spec), a task's is its feature's worktree, and only a
    /// feature's is the project's folder: a task that is done, or merged into its feature,
    /// has not landed on the project's branch by that.
    fn destination_of(&self, project: &Project, _task_id: i64) -> PathBuf {
        PathBuf::from(&project.dir)
    }

    fn worktrees(&self, project: &Project) -> WorktreeManager {
        WorktreeManager::new(&self.cfg.copies_root)
            .with_global_excludes(carry::users_global_excludes(
                &self.cfg.env,
                Path::new(&project.dir),
            ))
            .with_global_git_configs(carry::users_global_git_configs(&self.cfg.env))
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
            // told so at once. Then the seat's turn is waited for, before the board's own
            // turn is taken: a seat that is finishing its turn makes board calls of its own.
            let named = project.map(str::to_owned);
            let in_project = self.board.project_for(&caller, named.as_deref())?;
            let (task, _) =
                self.board
                    .may_accept(&caller, &in_project, Self::task_id(task_id)?)?;
            self.wait_for_the_seat_to_rest(task.assignee, task_id)?;
        }
        // One change at a time. A call that only looks waits for nobody.
        let _turn = (!looks).then(|| {
            self.turn
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        if let (Caller::Seat(seat), false) = (&caller, looks) {
            // A seat's call that changes something comes from that seat's terminal. One
            // that waited for the board's turn while its terminal was ended (its task was
            // accepted, the person stopped it) is not carried out for a terminal that is
            // gone: a read done then marked as read what nobody read.
            let has_terminal = self
                .slots()
                .get(&seat.id)
                .is_some_and(|slot| slot.live.is_some());
            if !has_terminal {
                return Err(BoardError::Refused(format!(
                    "{}'s terminal is gone: what was asked from it is not carried out",
                    seat.name
                )));
            }
        }
        if let (Caller::Seat(seat), Some(session)) = (&caller, session) {
            // The agent's own call says what its harness calls its session. Where that is
            // the name its conversation is taken up by (Codex), it is written down as it is
            // heard: kept in the store, for a host that comes after this one.
            let to_keep = self
                .slots()
                .get_mut(&seat.id)
                .and_then(|slot| slot.live.as_mut())
                .and_then(|live| {
                    live.telling.session(session);
                    live.named_by_the_agent.clone()
                });
            if let Some((of_task, harness)) = to_keep {
                let _ = self
                    .board
                    .ledger()
                    .conversation_set(seat.id, of_task, &harness, session);
            }
        }
        if caller == Caller::Person && !looks {
            // The person did something: a harness that ended at start is tried again. Why
            // the last start failed is still said until one works: a seat with nothing to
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
            BoardCall::ProjectStart { dir, name, seats } => {
                let dir = self.project_folder(&dir)?;
                for seat in &seats {
                    self.known_harness(&seat.harness)?;
                }
                let passes: Vec<String> =
                    seats.iter().map(|_| format!("s-{}", Uuid::new_v4())).collect();
                let (project, added) =
                    self.board
                        .project_start(&caller, &dir, name.as_deref(), &seats, &passes)?;
                self.touched_in_the_list(&project);
                // Its Chief's terminal is started now: nothing has been written to it yet,
                // and a terminal is otherwise started only for something to read.
                let mut chief_failed = None;
                if let Some(chief) = added.iter().find(|seat| seat.role == SeatRole::Chief) {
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
            BoardCall::SeatChange {
                name,
                harness,
                model,
                args,
            } => {
                self.known_harness(&harness)?;
                let seat =
                    board.seat_change(caller, project, &name, &harness, model.as_deref(), &args)?;
                Ok(BoardReply::SeatChanged {
                    seat: self.seat_view(&seat, true)?,
                })
            }
            BoardCall::SeatAdd {
                name,
                role,
                harness,
                model,
                args,
            } => {
                self.known_harness(&harness)?;
                let pass = format!("s-{}", Uuid::new_v4());
                let seat = board.seat_add(
                    caller,
                    project,
                    &name,
                    role,
                    &harness,
                    model.as_deref(),
                    &args,
                    &pass,
                )?;
                Ok(BoardReply::Seat {
                    seat: self.seat_view(&seat, true)?,
                })
            }
            BoardCall::SeatStop { name } => {
                let seat = board.seat_to_stop_or_start(caller, project, &name, "stop a seat")?;
                board.ledger().seat_set_stopped(seat.id, true)?;
                // Its terminal is ended, with everything it started. That is the person's
                // doing, and does not count as a harness that ended by itself. Whether all
                // of it is seen to be gone is part of the answer.
                let all_ended = self.end_pane(seat.id);
                if let Some(slot) = self.slots().get_mut(&seat.id) {
                    slot.failed_starts = 0;
                    slot.start_error = None;
                }
                self.touched(project);
                let seat = board.seat_to_stop_or_start(caller, project, &name, "stop a seat")?;
                Ok(BoardReply::SeatStopped {
                    seat: self.seat_view(&seat, true)?,
                    all_ended,
                })
            }
            BoardCall::ProjectResume => {
                Board::may_resume_or_close(caller, "resume a project")?;
                self.set_paused(project.id, false);
                // The person's Start for each seat that has somewhere to work and that they
                // did not stop: the Chief in the project's folder, a worker in the copy of
                // the task it holds. The Chief first.
                let mut seats = board.ledger().seats(project.id)?;
                seats.sort_by_key(|seat| seat.role != SeatRole::Chief);
                let (mut started, mut not_started) = (Vec::new(), Vec::new());
                for seat in seats {
                    if seat.stopped || !self.has_place(&seat) {
                        continue;
                    }
                    if let Some(slot) = self.slots().get_mut(&seat.id) {
                        slot.told_unread = false;
                    }
                    let has_pane = self
                        .slots()
                        .get(&seat.id)
                        .is_some_and(|slot| slot.live.is_some());
                    if !has_pane {
                        // A worker in the middle of its task with nothing to read is written
                        // one line, and reads its task with it.
                        board.started_again(seat.id)?;
                        self.start_pane(&seat);
                    }
                    let failed = self
                        .slots()
                        .get(&seat.id)
                        .filter(|slot| slot.live.is_none())
                        .map(|slot| {
                            slot.start_error
                                .clone()
                                .unwrap_or_else(|| "its terminal did not come up".to_owned())
                        });
                    match failed {
                        None => started.push(seat.name),
                        Some(why) => not_started.push(cf_proto::board::NotStarted {
                            seat: seat.name,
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
                for seat in board.ledger().seats(project.id)? {
                    let has_pane = self
                        .slots()
                        .get(&seat.id)
                        .is_some_and(|slot| slot.live.is_some());
                    // Ended with everything it started, as a Stop ends it; the seat is not
                    // marked as stopped, and comes back with the project.
                    all_ended &= self.end_pane(seat.id);
                    if let Some(slot) = self.slots().get_mut(&seat.id) {
                        slot.failed_starts = 0;
                        slot.start_error = None;
                    }
                    if has_pane {
                        ended.push(seat.name);
                    }
                }
                self.touched_in_the_list(project);
                Ok(BoardReply::ProjectClosed {
                    project: self.project_shown(project, caller),
                    ended,
                    all_ended,
                })
            }
            BoardCall::SeatStart { name } => {
                let seat = board.seat_to_stop_or_start(caller, project, &name, "start a seat")?;
                board.ledger().seat_set_stopped(seat.id, false)?;
                // The person's own try: what comes of it is said anew.
                if let Some(slot) = self.slots().get_mut(&seat.id) {
                    slot.told_unread = false;
                }
                let seat = board.seat_to_stop_or_start(caller, project, &name, "start a seat")?;
                let has_pane = self
                    .slots()
                    .get(&seat.id)
                    .is_some_and(|slot| slot.live.is_some());
                // Started now when it has somewhere to work: the Chief in the project's
                // folder, a worker in the copy of the task it holds. A worker with no task
                // is started when it is given one.
                let has_place = self.has_place(&seat);
                let mut failed = None;
                if !has_pane && has_place {
                    // A worker in the middle of its task with nothing to read would sit in
                    // its new terminal and be told nothing: a terminal is told only of what
                    // is unread. It is written one line, and reads its task with it.
                    board.started_again(seat.id)?;
                    self.start_pane(&seat);
                    // What came of it is the answer: a start that failed is not "started".
                    failed = self
                        .slots()
                        .get(&seat.id)
                        .filter(|slot| slot.live.is_none())
                        .map(|slot| {
                            slot.start_error
                                .clone()
                                .unwrap_or_else(|| "its terminal did not come up".to_owned())
                        });
                }
                self.touched(project);
                self.wake.notify_one();
                Ok(BoardReply::SeatStarted {
                    seat: self.seat_view(&seat, true)?,
                    failed,
                })
            }
            BoardCall::CopyRemove { task_id, anyway } => {
                let (task, copy) =
                    board.may_remove_copy(caller, project, Self::task_id(&task_id)?)?;
                let worktrees = self.worktrees(project);
                let destination = self.destination_of(project, task.id);
                let project_dir = destination.as_path();
                let outcome = if anyway {
                    worktrees.remove_copy_anyway(project_dir, &copy)
                } else {
                    worktrees.remove_kept_copy(project_dir, &copy)
                }
                .map_err(|e| {
                    refused(format!(
                        "{}'s copy could not be removed: {e}",
                        cf_proto::board::task_label(task.id)
                    ))
                })?;
                let task = if outcome.copy_is_gone() {
                    let task = board.copy_removed(task.id)?;
                    self.touched(project);
                    task
                } else {
                    task
                };
                Ok(BoardReply::CopyRemoved {
                    outcome,
                    task: board.task_view(&task)?,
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
                // Written, then given. A task that could not be given is taken off again,
                // so that the next try does not make a second one. The store is not held
                // while git makes the copy: a slow checkout must not stop the board being
                // read, and a hook of the project's own may ask the board something.
                Some(seat) => {
                    let new = board.task_new(caller, project, &title, &brief)?;
                    task(self.assign(caller, project, new.id, &seat).inspect_err(|_| {
                        let _ = board.ledger().task_withdraw(new.id);
                    })?)
                }
                None => task(board.task_new(caller, project, &title, &brief)?),
            },
            BoardCall::TaskAssign { task_id, seat } => {
                task(self.assign(caller, project, Self::task_id(&task_id)?, &seat)?)
            }
            BoardCall::TaskShow { task_id: None } => match caller {
                // With none named, a seat's own.
                Caller::Seat(seat) => task(board.task_of(seat)?),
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
            BoardCall::TaskDiff {
                task_id,
                kept_by_caller,
            } => {
                let id = Self::task_id(&task_id)?;
                let copy = board
                    .ledger()
                    .task(id)?
                    .filter(|t| t.project_id == project.id)
                    .and(board.ledger().copy_of(id)?)
                    .ok_or_else(|| {
                        BoardError::NotFound(format!("{task_id} has no copy on this board"))
                    })?;
                // Said with the place it was looked for at: git and the system say only
                // that something is not there.
                if !Path::new(&copy.path).is_dir() {
                    return Err(refused(format!(
                        "{task_id}'s copy is not at {}: there is nothing to read its changes from",
                        copy.path
                    )));
                }
                // One look: one object is made of the work, and the picture and the name
                // are both read from it, so what is shown is what is named whatever is
                // written in the copy meanwhile. It is compared with what a merge goes by,
                // so the picture is of what an accept would do to the project.
                let (look, diff) = self
                    .worktrees(project)
                    .look(&self.destination_of(project, id), &copy)
                    .map_err(refused)?;
                // The name is written down for whoever looks: accept merges the work they
                // were shown, and no other. A caller that keeps the name itself (the
                // window, which reads the changes again in the background) has nothing
                // written down: what it was last sent is not what its person last read.
                if !kept_by_caller {
                    board
                        .ledger()
                        .task_set_shown(id, reader_of(caller), &look.name)?;
                }
                Ok(BoardReply::Diff {
                    diff,
                    shown: look.name,
                })
            }
            BoardCall::TaskAccept { task_id, shown } => {
                self.accept(caller, project, Self::task_id(&task_id)?, shown.as_deref())
            }
            BoardCall::TaskRework { task_id, note } => {
                task(board.rework(caller, project, Self::task_id(&task_id)?, &note)?)
            }
            BoardCall::TaskFinish { task_id, result } => {
                let id = task_id.as_deref().map(Self::task_id).transpose()?;
                task(board.task_finish(caller, id, &result)?)
            }
            BoardCall::Inbox => {
                // A seat is brought one message a turn. One that has read in this turn and
                // asks again is brought nothing more for now, and told how many wait: an
                // agent that reads until nothing is left would have the lot in one turn.
                let earlier = match caller {
                    Caller::Seat(seat) => self
                        .slots()
                        .get(&seat.id)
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
                    Caller::Seat(seat) => u32::try_from(board.waiting_for(seat.id)?).unwrap_or(u32::MAX),
                    Caller::Person => 0,
                };
                let mut messages = Vec::with_capacity(read.len());
                for m in &read {
                    messages.push(board.message_view(m)?);
                }
                // An agent whose harness could not be handed its place at launch reads it
                // with the first inbox of its pane.
                let brief = match caller {
                    Caller::Seat(seat) => self
                        .slots()
                        .get_mut(&seat.id)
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
                                text::role_brief(seat.role == SeatRole::Chief).to_owned()
                            })
                        }),
                    Caller::Person => None,
                };
                // A pane that was not there when its seat's task was read is told the task
                // as it stands, once, beside what it reads now: a harness started again
                // remembers nothing of it.
                let standing = match caller {
                    Caller::Seat(seat) => {
                        let new_here = self
                            .slots()
                            .get_mut(&seat.id)
                            .and_then(|slot| slot.live.as_mut())
                            .is_some_and(|live| !std::mem::replace(&mut live.has_read, true));
                        if new_here {
                            board.standing_task(seat, &read)?
                        } else {
                            None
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
                if let Caller::Seat(seat) = caller {
                    let brought = Brought {
                        message: read.first().map(|m| m.id),
                        brief: brief.clone(),
                        standing: standing.clone(),
                    };
                    let something =
                        brought.message.is_some() || brought.brief.is_some() || brought.standing.is_some();
                    if let Some(live) = self
                        .slots()
                        .get_mut(&seat.id)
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
        seat: &str,
    ) -> Result<cf_ledger::Task, BoardError> {
        let (task, seat) = self.board.may_assign(caller, project, task_id, seat)?;
        let label = cf_proto::board::task_label(task.id);
        let worktrees = self.worktrees(project);
        let destination = self.destination_of(project, task.id);
        let copy = worktrees
            .create_copy(&destination, &project.slug, &label, None)
            .map_err(|e| refused(format!("the copy for {label} could not be made: {e}")))?;
        self.board
            .assigned(caller, &task, &seat, &copy)
            .inspect_err(|_| {
                // The copy was made for a task that was then not given: it goes again, so
                // that its branch does not stand in the way of the next try.
                worktrees.discard_new_copy(&destination, &copy);
            })
    }

    /// Waits, for a while, until the seat that holds a task has ended its turn. A seat
    /// reports its task from inside its turn, so whoever accepts at once arrives a moment
    /// before that turn is over.
    fn wait_for_the_seat_to_rest(
        &self,
        seat_id: Option<i64>,
        task_id: &str,
    ) -> Result<(), BoardError> {
        let Some(seat_id) = seat_id else {
            return Ok(());
        };
        let give_up = Instant::now() + ACCEPT_WAIT;
        while self.is_working(seat_id) {
            if Instant::now() >= give_up {
                return Err(refused(format!(
                    "the seat that holds {task_id} is still working; accept it when its turn \
                     has ended"
                )));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    fn is_working(&self, seat_id: i64) -> bool {
        self.slots()
            .get(&seat_id)
            .and_then(|slot| slot.live.as_ref())
            .is_some_and(|live| live.telling.is_working())
    }

    fn accept(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        named: Option<&str>,
    ) -> Result<BoardReply, BoardError> {
        let (task, copy) = self.board.may_accept(caller, project, task_id)?;
        let label = cf_proto::board::task_label(task.id);
        // The seat rested before this call took the board's turn. If it has begun another
        // turn since, it is writing into the copy again.
        if task.assignee.is_some_and(|seat_id| self.is_working(seat_id)) {
            return Err(refused(format!(
                "the seat that holds {label} is working again; accept it when its turn has ended"
            )));
        }
        let worktrees = self.worktrees(project);
        // Accept merges the work the caller was shown, and no other. A look comes first;
        // and work that changed since the look (a command the worker left running, a turn
        // it took since) is shown again before it is merged.
        let look = format!("cf4 task diff {label}");
        // What is known is that two names are not the same: the name of what an accept
        // would do now, and the one it is held against. Why they differ is not known (the
        // work changed, the project did, or the name given is of another task's look), so
        // none of those is said to have happened.
        let not_what_was_named = || {
            refused(format!(
                "The name you gave is not the name of what accepting {label} would do now. \
                 Nothing was merged. Look again: {look}. Accept merges what you were shown."
            ))
        };
        let not_what_was_shown = || {
            refused(format!(
                "What accepting {label} would do now is not what was last shown to you. \
                 Nothing was merged. Look again: {look}. Accept merges what you were shown."
            ))
        };
        let now = worktrees
            .look_name(&self.destination_of(project, task.id), &copy)
            .map_err(refused)?
            .name;
        let shown = match named {
            // The caller names the work it looked at: that is the work, whatever the board
            // showed anyone since. Named whole or by its first characters.
            Some(named) => {
                let is_a_name = named.len() >= SHOWN_NAME_LEAST
                    && named.len() <= now.len()
                    && named.bytes().all(|b| b.is_ascii_hexdigit());
                if !is_a_name {
                    return Err(refused(format!(
                        "\"{named}\" is not the name of work that was shown: the name is at \
                         the end of what {look} shows. Nothing was merged."
                    )));
                }
                if !now.starts_with(&named.to_ascii_lowercase()) {
                    return Err(not_what_was_named());
                }
                now
            }
            // It names none: the work the board last showed it.
            None => {
                let Some(shown) = self.board.ledger().task_shown(task.id, reader_of(caller))?
                else {
                    return Err(refused(format!(
                        "{label}'s changes were not shown to you yet. Look at them first: \
                         {look}. Accept merges what you were shown."
                    )));
                };
                if now != shown {
                    return Err(not_what_was_shown());
                }
                shown
            }
        };
        // The merge is written down before it is made, when every check has passed: this
        // commit, into this branch. If the host stops before the task is written down as
        // accepted, that is what tells the merge was made when the board opens again.
        let mut write_down = |merging: &cf_worktrees::Merging| {
            self.board
                .accepting(task.id, &merging.commit, &merging.branch, caller)
                .map_err(|e| {
                    cf_worktrees::WorktreeError::NotMerged(format!(
                        "the board could not write down the merge it was about to make ({e})"
                    ))
                })
        };
        let outcome = worktrees.accept_copy_marked(
            &self.destination_of(project, task.id),
            &copy,
            &task.title,
            Some(&shown),
            &mut write_down,
        );
        let outcome = match outcome {
            Ok(outcome @ AcceptOutcome::Merged { .. }) => outcome,
            not_merged => {
                // Nothing says it was merged. What was written down of a merge about to be
                // made is settled now by what the project holds, not left for the next
                // time the board opens; if the work is there after all, the task is
                // written down and its terminal ended, as after any merge.
                if self.settle_accepting_of(task.id) == Some(Settled::Accepted) {
                    if let Some(seat_id) = task.assignee {
                        self.end_pane(seat_id);
                    }
                }
                return match not_merged {
                    Ok(outcome) => Ok(BoardReply::Accept {
                        outcome,
                        copy: None,
                        task: self.board.task_view(&task)?,
                    }),
                    // It was what was shown a moment ago, and as the accept came to merge it,
                    // it is not. The two that were compared are said, and nothing of why
                    // they differ, or of what the accept had done by then.
                    Err(cf_worktrees::WorktreeError::ChangedSinceShown) => Err(refused(format!(
                        "What accepting {label} would do is no longer what was shown. \
                         Nothing was merged. Look at it as it is now: {look}. Accept merges \
                         what you were shown."
                    ))),
                    Err(e @ cf_worktrees::WorktreeError::EmbeddedRepository(_)) => {
                        Err(refused(format!(
                            "{label} was not merged: {e}. Nothing in the project was changed. \
                             Send it back with: cf4 task rework {label} \"<what to change>\""
                        )))
                    }
                    Err(e) => Err(refused(format!("{label} could not be merged: {e}"))),
                };
            }
        };
        // The work is in the project: the seat's pane lived in the copy, and both go. The
        // copy is looked at only once everything the pane started has ended: a program on
        // its way out may still write there, and what it writes must be seen, not lost. No
        // new terminal is started for the seat meanwhile: that is a change of the board, and
        // this call holds the board's turn.
        //
        // The task is written down as accepted first, with its copy still on the board. If
        // the host stops anywhere from here on, the task is finished, and what is left of
        // its copy (the folder, or only the board's line for it) goes with
        // `cf4 copy remove`. Written down after the cleanup, an accept with nothing to
        // land that was cut short there left a done task with no folder to accept (T-69).
        let finished = self.board.accepted(task.id, false)?;
        let ended = task.assignee.is_none_or(|seat_id| self.end_pane(seat_id));
        let removed = if ended {
            worktrees
                .remove_copy(&self.destination_of(project, task.id), &copy)
                .unwrap_or_else(|e| cf_proto::RemoveOutcome::Kept {
                    explanation: e.to_string(),
                    blocking_paths: Vec::new(),
                    anyway_removes: true,
                })
        } else {
            cf_proto::RemoveOutcome::Kept {
                explanation: "something its terminal started is still running there, or the \
                              board could not tell"
                    .to_owned(),
                blocking_paths: Vec::new(),
                anyway_removes: false,
            }
        };
        let gone = removed.copy_is_gone();
        // The copy was kept, with whatever runs in it, and that is said: the accept has
        // looked. What is written down of the seat's terminals and no host has dealt with
        // (a terminal that ended by itself before this accept) is marked as kept by it:
        // said at the seat's next start, as that, and not ended.
        if !gone {
            if let Some(seat_id) = task.assignee {
                let _ = self.board.ledger().seat_processes_kept(seat_id);
            }
        }
        // The board's line for a copy that is gone is taken off. Where that fails, the task
        // is finished all the same, and the line goes with `cf4 copy remove`.
        let finished = if gone {
            self.board.copy_removed(task.id).unwrap_or(finished)
        } else {
            finished
        };
        // The seat holds the task no longer: a start that failed for it is not held against
        // the seat, which has nothing to be started for now.
        if let Some(seat_id) = task.assignee {
            if let Some(slot) = self.slots().get_mut(&seat_id) {
                slot.failed_starts = 0;
                slot.start_error = None;
            }
        }
        Ok(BoardReply::Accept {
            outcome,
            copy: Some(removed),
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

    /// Ends a seat's pane and comes back only when everything it started has ended; so too
    /// for whatever any earlier pane of the seat left running. Says whether all of it is
    /// seen to be gone.
    fn end_pane(&self, seat_id: i64) -> bool {
        let live = self
            .slots()
            .get_mut(&seat_id)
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
        // Every program a terminal of this seat was started with and that is not yet seen
        // to be gone, pane or no pane: the last one's when it ended by itself, and any
        // before it that left something the board could not end then.
        let programs: Vec<(String, cf_process::tree::Root)> = self
            .programs()
            .known
            .iter()
            .filter(|known| known.seat_id == seat_id && Some(&known.pane_id) != done_with.as_ref())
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
        if self.programs().unknown.iter().any(|(seat, _)| *seat == seat_id) {
            gone = false;
        }
        self.ended_by_the_host(seat_id, ends_now);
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

    /// The newest message a seat has not read.
    fn newest_unread(&self, seat_id: i64) -> Option<i64> {
        self.board.ledger().newest_unread(seat_id).ok().flatten()
    }

    /// The message a seat is brought next: the head of what waits for it. A seat is told
    /// of this one, reads this one, and is told of the next when its turn has ended.
    fn next_unread(&self, seat_id: i64) -> Option<i64> {
        self.board.next_unread(seat_id).ok().flatten()
    }

    /// Looks whether whoever leads a seat wrote to it since the last pass: the person, or the
    /// Chief to a worker. That is a new try at a seat that was told and did not read: it is
    /// told again of what waits at its head, and if that comes to nothing too, it is said
    /// again. What others write behind an unread message is not a new try: a Chief that
    /// does not read is not typed to again for each result that arrives, at a turn each,
    /// and the person is told of it once, however many wait.
    fn more_may_have_arrived(&self, seat_id: i64) {
        let newest = self.newest_unread(seat_id);
        {
            let mut slots = self.slots();
            let slot = slots.entry(seat_id).or_default();
            if newest <= slot.newest_seen {
                return;
            }
            slot.newest_seen = newest;
        }
        let ledger = self.board.ledger();
        // Whoever leads the seat: the person, or the owner of the work it holds. The board's
        // rule says who that is.
        let from_who_leads_it = match (
            newest.and_then(|id| ledger.message(id).ok().flatten()),
            ledger.seat(seat_id).ok().flatten(),
        ) {
            (Some(message), Some(seat)) => {
                self.board.leads_it(&seat, message.from).unwrap_or(false)
            }
            _ => false,
        };
        if !from_who_leads_it {
            return;
        }
        if let Some(slot) = self.slots().get_mut(&seat_id) {
            if let Some(live) = slot.live.as_mut() {
                live.telling.more_arrived();
            }
            if slot.told_kind == Some(GaveUp::NotRead) {
                slot.told_unread = false;
            }
        }
    }

    /// One pass: every seat that has something unread is started, told, or left as it is.
    /// What to do is the telling's to say; this only does it.
    fn deliver(self: &Arc<Self>) {
        self.write_down_those_in_a_turn();
        // A seat whose terminal could not take its conversation up is started once more, on
        // a new one: whether or not anything waits for it, and in a paused project too, for
        // it is the same start the person asked for.
        let again: Vec<i64> = self
            .slots()
            .iter()
            .filter(|(_, slot)| slot.start_as_new && slot.live.is_none())
            .map(|(seat_id, _)| *seat_id)
            .collect();
        for seat_id in again {
            self.start_as_new(seat_id);
        }
        let Ok(seats) = self.board.ledger().seats_with_unread() else {
            return;
        };
        for seat_id in seats {
            let has_pane = self
                .slots()
                .get(&seat_id)
                .is_some_and(|slot| slot.live.is_some());
            self.more_may_have_arrived(seat_id);
            if has_pane {
                self.step(seat_id);
            } else {
                self.start_for(seat_id);
            }
            self.tell_of_what_did_not_arrive(seat_id);
        }
    }

    fn start_as_new(self: &Arc<Self>, seat_id: i64) {
        // Not waited for: whoever holds the turn may be changing this seat, and the next
        // pass comes in a moment.
        let _turn = match self.turn.try_lock() {
            Ok(turn) => turn,
            Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        let wanted = self
            .slots()
            .get_mut(&seat_id)
            .is_some_and(|slot| slot.live.is_none() && std::mem::take(&mut slot.start_as_new));
        if !wanted {
            return;
        }
        if let Ok(Some(seat)) = self.board.ledger().seat(seat_id) {
            if !seat.stopped && self.has_place(&seat) {
                self.start_pane(&seat);
            }
        }
    }

    /// When the board has stopped trying to get what is unread to a worker, whoever decides
    /// on its task is told, once: it told the terminal as often as it does and nothing came
    /// of it, or the terminal could not be started. Reasons that wait on the person, on work
    /// under way or on a moment passing are not this.
    fn tell_of_what_did_not_arrive(&self, seat_id: i64) {
        let newest = self.next_unread(seat_id);
        let Ok(Some(seat)) = self.board.ledger().seat(seat_id) else {
            return;
        };
        // A worker that holds no task reads what waits with its next task: that is how it
        // is, nobody is at fault, and nothing anybody could run would change it.
        if !self.has_place(&seat) {
            return;
        }
        // In a paused project nothing was tried: nobody is told that a seat was not reached
        // while its terminal is not there. The project's own line says it is paused.
        let has_pane = self
            .slots()
            .get(&seat_id)
            .is_some_and(|slot| slot.live.is_some());
        if !has_pane && self.is_paused(seat.project_id) {
            return;
        }
        // A seat the person stopped is never started by the board: what is written to it
        // waits, and whoever wrote hears of it.
        let stopped = seat.stopped;
        let gave_up: Option<(String, GaveUp)> = {
            let mut slots = self.slots();
            let slot = slots.entry(seat_id).or_default();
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
                // when the seat reads, is started, or (told and not read) is written to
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
        let written = if self.board.work_under_way(seat_id).unwrap_or(false) {
            // Told of by its task, and marked there: a host started again finds the mark.
            self.board
                .tell_of(seat_id, &Trouble::NotReached { why: &why, gave_up })
        } else {
            // The Chief, or a worker that holds no work under way.
            self.board.tell_of_seat(seat_id, &why, gave_up)
        };
        if let Ok(true) = written {
            self.announce(seat_id);
            // Whoever was written to is told in turn.
            self.wake.notify_one();
        }
    }

    /// Starts a terminal for a seat that has something to read and none running. This is a
    /// change of the board, made with the board's turn held from the look to the terminal
    /// being the seat's: a task is never accepted, and its copy never removed, in between.
    fn start_for(self: &Arc<Self>, seat_id: i64) {
        // Not waited for: whoever holds the turn may be accepting this seat's task, and the
        // next pass comes in a moment.
        let _turn = match self.turn.try_lock() {
            Ok(turn) => turn,
            Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        // Looked at again, now that nothing else changes.
        let has_pane = self
            .slots()
            .get(&seat_id)
            .is_some_and(|slot| slot.live.is_some());
        if has_pane || self.next_unread(seat_id).is_none() {
            return;
        }
        if let Ok(Some(seat)) = self.board.ledger().seat(seat_id) {
            // A seat the person stopped is theirs to start again. A worker that holds no
            // task has nowhere to be started: what waits for it is read with its next task.
            // In a paused project nothing is started for what is unread: the person
            // resumes it.
            if !seat.stopped && self.has_place(&seat) && !self.is_paused(seat.project_id) {
                self.start_pane(&seat);
            }
        }
    }

    /// Whether a seat has somewhere to be started: the Chief in the project's folder, a
    /// worker in the copy of the task it holds.
    fn has_place(&self, seat: &Seat) -> bool {
        seat.role == SeatRole::Chief
            || self
                .board
                .ledger()
                .open_task_of(seat.id)
                .is_ok_and(|task| task.is_some())
    }

    /// Asks the seat's telling what to do now, and does it. Asking and writing happen in one
    /// go, with the seat's state held: no report of the harness's comes in between. What the
    /// pane was told is kept by its telling and nowhere else.
    fn step(self: &Arc<Self>, seat_id: i64) {
        let newest = self.next_unread(seat_id);
        let now = self.now_ms();
        let mut slots = self.slots();
        let Some(live) = slots.get_mut(&seat_id).and_then(|slot| slot.live.as_mut()) else {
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
                // this seat alone, and not for long.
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
                        me.command_ended(seat_id, &pane_id, ended_well, upto);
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
        self.announce(seat_id);
    }

    /// The harness's own command for handing a line in is over. `ended_well` is `None` when
    /// it was stopped at its limit: it may have handed the line in before that, so the line
    /// is not typed on top; a turn that does not follow is what says it was not.
    fn command_ended(&self, seat_id: i64, pane_id: &str, ended_well: Option<bool>, upto: i64) {
        {
            let mut slots = self.slots();
            let Some(live) = slots
                .get_mut(&seat_id)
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
        self.announce(seat_id);
    }

    /// Where a seat's pane runs: the Chief in the project's folder, a worker in its task's
    /// copy. A worker that holds no task has no pane.
    fn place(&self, seat: &Seat, project: &Project) -> Result<Place, String> {
        if seat.role == SeatRole::Chief {
            return Ok(Place {
                cwd: PathBuf::from(&project.dir),
                in_copy: false,
                git_env: Vec::new(),
            });
        }
        let ledger = self.board.ledger();
        let task = ledger
            .open_task_of(seat.id)
            .map_err(|e| e.to_string())?
            .ok_or("it holds no task")?;
        let mut copy = ledger
            .copy_of(task.id)
            .map_err(|e| e.to_string())?
            .ok_or("its task has no copy")?;
        let worktrees = self.worktrees(project);
        let destination = self.destination_of(project, task.id);
        let project_dir = destination.as_path();
        worktrees
            .remake_folder(project_dir, &copy)
            .map_err(|e| format!("its copy could not be made again: {e}"))?;
        // What the project lends and this copy does not hold is written down first and copied
        // afterwards: accept and the diff leave lent files out only if the board knows which
        // they are, and a lending that fails half way has still lent something.
        let more = worktrees
            .to_lend(project_dir, &copy)
            .map_err(|e| format!("what the project lends could not be read: {e}"))?;
        if !more.is_empty() {
            copy.carried_paths.extend(more);
            ledger
                .copy_put(task.id, &copy)
                .map_err(|e| format!("its copy could not be written down: {e}"))?;
        }
        worktrees
            .lend(project_dir, &copy)
            .map_err(|e| format!("its copy could not be lent the project's files: {e}"))?;
        Ok(Place {
            cwd: PathBuf::from(&copy.path),
            in_copy: true,
            git_env: worktrees.pane_git_env(&copy),
        })
    }

    fn start_pane(self: &Arc<Self>, seat: &Seat) {
        if self
            .slots()
            .get(&seat.id)
            .is_some_and(|slot| slot.failed_starts >= START_TRIES)
        {
            return;
        }
        let started = self.try_start(seat);
        let mut slots = self.slots();
        let slot = slots.entry(seat.id).or_default();
        match started {
            Ok((live, pane)) => {
                if let Some(old) = slot.ended_pane.take() {
                    self.panes.kill(&old);
                }
                slot.start_error = None;
                slot.told_unread = false;
                let mut live = live;
                if let Some(before) = slot.left_before.take() {
                    live.left = Some(match live.left.take() {
                        Some(now) => format!("{before}; {now}"),
                        None => before,
                    });
                }
                slot.live = Some(live);
                drop(slots);
                self.rt.spawn(Arc::clone(self).watch(seat.id, pane));
            }
            Err(why) => {
                // Counted like a harness that ended at start: not tried over and over.
                slot.failed_starts += 1;
                // On one line, whatever git or the system wrote: a seat is shown on one.
                slot.start_error = Some(why.split_whitespace().collect::<Vec<_>>().join(" "));
            }
        }
    }

    fn try_start(&self, seat: &Seat) -> Result<(LivePane, Arc<PaneHandle>), String> {
        let ledger = self.board.ledger();
        let project = ledger
            .project(seat.project_id)
            .map_err(|e| e.to_string())?
            .ok_or("its project is gone")?;
        let place = self.place(seat, &project)?;
        // A seat works in its own folder or is not started: a harness started anywhere else
        // would do there whatever it may do without asking.
        if !place.cwd.is_dir() {
            return Err(format!(
                "its {}'s folder, {}, is not a folder",
                if place.in_copy { "copy" } else { "project" },
                place.cwd.display()
            ));
        }
        let harness = self
            .harnesses
            .get(seat.harness.as_str())
            .ok_or_else(|| format!("this host has no harness named {}", seat.harness))?;

        let launch_dir = self
            .cfg
            .launches_root
            .join(&project.slug)
            .join(&seat.name);

        let socket = self.socket_path.to_string_lossy().into_owned();
        let cf4_dir = self.cfg.cf4.parent().unwrap_or(Path::new("/"));
        let mut path = cf4_dir.as_os_str().to_owned();
        if let Some(rest) = self.cfg.env.os("PATH") {
            path.push(":");
            path.push(rest);
        }
        let role = if seat.role == SeatRole::Chief {
            "chief"
        } else {
            "worker"
        };
        let mut agent_env = vec![
            ("CF4_SOCKET".to_owned(), socket.clone()),
            ("CF4_SEAT".to_owned(), seat.pass.clone()),
            ("CF4_ROLE".to_owned(), role.to_owned()),
            ("PATH".to_owned(), path.to_string_lossy().into_owned()),
        ];
        agent_env.extend(place.git_env);
        let mcp = McpServer {
            name: "cf-board".to_owned(),
            command: self.cfg.cf4.to_string_lossy().into_owned(),
            args: vec!["mcp".to_owned()],
            env: vec![
                ("CF4_SOCKET".to_owned(), socket),
                ("CF4_SEAT".to_owned(), seat.pass.clone()),
                ("CF4_ROLE".to_owned(), role.to_owned()),
            ],
        };
        // As the harness itself will resolve it: a folder trusted for the launch is named so.
        let cwd = std::fs::canonicalize(&place.cwd).unwrap_or_else(|_| place.cwd.clone());
        // The conversation it comes back to: its own for a seat that outlives its tasks (the
        // Chief), its task's for a worker. One that was kept under this harness is taken
        // up; with none, a new one is named. None is added when the seat's own arguments
        // already say which conversation it is to be in.
        let of_task = match seat.role {
            SeatRole::Chief => None,
            SeatRole::Worker => ledger
                .open_task_of(seat.id)
                .map_err(|e| e.to_string())?
                .map(|task| task.id),
        };
        let kept = ledger
            .conversation_of(seat.id, of_task)
            .map_err(|e| e.to_string())?
            .filter(|(on, _)| *on == seat.harness)
            .map(|(_, name)| name);
        let fresh = Uuid::new_v4().to_string();
        let conversation = if harness.names_a_conversation(&seat.args) {
            None
        } else {
            Some(match &kept {
                Some(name) => Conversation::TakeUp { name },
                None => Conversation::New { name: &fresh },
            })
        };
        let spec = harness.launch(&SeatLaunch {
            conversation,
            model: seat.model.as_deref(),
            args: &seat.args,
            cwd: &cwd,
            in_copy: place.in_copy,
            launch_dir: &launch_dir,
            cf4: &self.cfg.cf4,
            agent_env: &agent_env,
            mcp: Some(&mcp),
            role_brief: text::role_brief(seat.role == SeatRole::Chief),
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
        // The program is written down as a seat's in the same moment it is started: nobody
        // who asks whose a caller is gets an answer while it is half done.
        // What the seat's earlier terminals left running is seen to first: see
        // [`BoardRuntime::see_to_what_was_left`]. The seat is started whatever comes of it.
        let left = self.see_to_what_was_left(seat.id, place.in_copy.then_some(cwd.as_path()));
        // What was written down of the seat's earlier terminals is forgotten when nothing
        // of theirs is running; while something is, it stays, and this terminal's is added.
        if self.running_of(seat.id).is_some_and(|running| running.is_empty()) {
            let _ = self.board.ledger().seat_processes_forget(seat.id);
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
                programs.known.push(SeatProgram {
                    seat_id: seat.id,
                    pane_id: pane_id.clone(),
                    program,
                    identity,
                });
            }
            None => programs.unknown.push((seat.id, pane_id.clone())),
        }
        drop(programs);
        // Written down in the store as it starts: everything it starts is known by it, to
        // this host and to one that comes after it.
        if let (Some(identities), Some(its)) = (self.identities.as_ref(), started_as) {
            let _ = self.board.ledger().seat_process_seen(
                seat.id,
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
                Some((of_task, seat.harness.clone(), name.to_owned()))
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
                started_on: (seat.harness.clone(), seat.model.clone(), seat.args.clone()),
                last_reply: spec.last_reply,
                read_this_turn: None,
                to_keep,
                named_by_the_agent: (spec.conversation == Named::FromTheAgent && conversation.is_some())
                    .then(|| (of_task, seat.harness.clone())),
                took_up: (spec.conversation != Named::NotKept
                    && matches!(conversation, Some(Conversation::TakeUp { .. })))
                .then_some(of_task),
                turn_began_ms: None,
                left,
            },
            pane,
        ))
    }

    /// Follows one seat's pane: what it reports, when its turn ends, and when it is gone.
    async fn watch(self: Arc<Self>, seat_id: i64, pane: Arc<PaneHandle>) {
        let pane_id = pane.pane_id().to_owned();
        let mut events = pane.subscribe();
        // What was reported before this began to listen.
        let now = pane.snapshot();
        if let Some(root) = now.root_status {
            self.reported(seat_id, &pane_id, Some((root.state, root.msg)));
        }
        let mut alive = now.alive;
        while alive {
            match events.recv().await {
                // With no root report, the harness has taken its report back.
                Ok(PaneEvent::StatusChanged { root, .. }) => {
                    self.reported(seat_id, &pane_id, root.map(|root| (root.state, root.msg)));
                }
                Ok(PaneEvent::Exited { .. }) | Err(broadcast::error::RecvError::Closed) => {
                    alive = false;
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let now = pane.snapshot();
                    self.reported(seat_id, &pane_id, now.root_status.map(|root| (root.state, root.msg)));
                    alive = now.alive;
                }
                Ok(_) => {}
            }
        }
        self.pane_ended(seat_id, &pane_id);
        // A program that ended by itself may have left something running: that is ended
        // too, so that nothing of a terminal that is gone works on in the seat's copy.
        let me = Arc::clone(&self);
        let _ = tokio::task::spawn_blocking(move || me.end_leftovers(&pane)).await;
    }

    /// What a seat's harness reports now: its state, and the line of text it sent with it.
    fn reported(
        self: &Arc<Self>,
        seat_id: i64,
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
                .get_mut(&seat_id)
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
                        .conversation_set(seat_id, of_task, &harness, &name);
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
                // rule. Done while this pane is still known to be the seat's: a report that
                // comes late does not count for the pane that follows it.
                match live.last_reply.clone() {
                    None => {
                        let _ = self.board.turn_ended(seat_id);
                    }
                    // What the agent said came with this very report: it is this turn's.
                    // A report carries one line: the first of what was said.
                    Some(LastReply::WithReport) => {
                        let _ = self
                            .board
                            .turn_ended_saying_its_first_line(seat_id, line.as_deref());
                    }
                    // Its harness leaves what the agent said in a file. What is there is
                    // handed on, whatever still waits for the seat: the board keeps the
                    // first words of a round. One that is not there yet is waited for only
                    // when the board would write something of this turn's end.
                    Some(LastReply::File(path)) => match said_since(&path, live.turn_began_ms) {
                        Some(said) => {
                            let _ = self.board.turn_ended_saying(seat_id, Some(&said));
                        }
                        None if self.board.turn_end_counts(seat_id).unwrap_or(false) => {
                            awaited = Some((path, live.turn_began_ms));
                        }
                        None => {}
                    },
                }
            }
        }
        if let Some((path, began)) = awaited {
            self.rt
                .spawn(Arc::clone(self).turn_ended_once_said(seat_id, pane_id.to_owned(), path, began));
        }
        // What runs under its terminal is written down at each report: its harness as it
        // is once started, and what a turn has running as it begins and ends.
        if self.identities.is_some() {
            let me = Arc::clone(self);
            self.rt.spawn_blocking(move || me.write_down_processes(&[seat_id]));
        }
        // An error of the harness's own, with work under way: whoever decides on the task is
        // told, once for the round, and the task is left as it is. (A question that waits
        // for the person is not an error: it waits, and nobody else is told.) Not at the
        // first report: a harness that tries again by itself a moment later has got over
        // it, and a note of an error ahead of the worker's result would send whoever reads
        // it after something that is over. It is told when the error still stands.
        if errored {
            self.rt
                .spawn(Arc::clone(self).told_of_an_error_that_stands(seat_id, pane_id.to_owned(), line));
        }
        self.wake.notify_one();
        self.announce(seat_id);
    }

    /// Tells of a harness's own error once it has stood for a moment: the same terminal
    /// still reports it. The board's rule says whether there is work under way, and whether
    /// the round was told of already.
    async fn told_of_an_error_that_stands(self: Arc<Self>, seat_id: i64, pane_id: String, said: Option<String>) {
        tokio::time::sleep(ERROR_STANDS).await;
        let stands = self
            .slots()
            .get(&seat_id)
            .and_then(|slot| slot.live.as_ref())
            .is_some_and(|live| {
                live.pane_id == pane_id && live.telling.state() == Some(ProgramState::Error)
            });
        if !stands {
            return;
        }
        let told = self.board.tell_of(
            seat_id,
            &Trouble::HarnessError {
                said: said.as_deref(),
            },
        );
        if let Ok(true) = told {
            self.announce(seat_id);
            // Whoever was written to is told in turn.
            self.wake.notify_one();
        }
    }

    /// The end of a turn whose reply was not there yet: looked for a little longer, outside
    /// everything that is held, and then the board's rule is applied with it or without.
    /// Not at all once the pane is no longer the seat's, or a new turn of it began: that
    /// turn's own end is looked at.
    async fn turn_ended_once_said(
        self: Arc<Self>,
        seat_id: i64,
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
                .get(&seat_id)
                .and_then(|slot| slot.live.as_ref())
                .is_some_and(|live| live.pane_id == pane_id && !live.telling.in_turn());
            if !still_its_turn_end {
                return;
            }
            let _ = self.board.turn_ended_saying(seat_id, said.as_deref());
        }
        self.wake.notify_one();
        self.announce(seat_id);
    }

    fn pane_ended(&self, seat_id: i64, pane_id: &str) {
        {
            let mut slots = self.slots();
            let Some(slot) = slots.get_mut(&seat_id) else {
                return;
            };
            // A pane the board itself ended (its task was accepted) is no longer the seat's.
            let Some(live) = slot.live.take_if(|live| live.pane_id == pane_id) else {
                return;
            };
            // A terminal that was started to take a conversation up and ended before it got
            // as far as idle could not take it up (the harness has no conversation by that
            // name: it never had a turn, or was not saved). Not counted as a start that
            // failed: the name is forgotten, and the seat is started once more, on a new
            // conversation.
            if let (Some(of_task), false) = (live.took_up, live.telling.idle_seen()) {
                let _ = self.board.ledger().conversation_forget(seat_id, of_task);
                slot.start_as_new = true;
                slot.note = Some(NEW_CONVERSATION.to_owned());
                // What was done about what the terminals before it left is still to be
                // said: the start that follows finds nothing more to do about it.
                slot.left_before = live.left.clone();
                slot.ended_pane = Some(live.pane_id);
                drop(slots);
                self.wake.notify_one();
                self.announce(seat_id);
                return;
            }
            // Whatever was said of the terminal that is gone is over.
            slot.note = None;
            // A pane is started for a seat that has something to read. One that ended with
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
                // seat with nothing to read is not started a second time, and would sit
                // there with no terminal and no reason.
                slot.start_error = Some(ENDED_AS_IT_STARTED.to_owned());
            }
            slot.ended_pane = Some(live.pane_id);
        }
        // It ended by itself (a terminal the person stopped, or one whose task was accepted,
        // was no longer the seat's above). In the middle of its task with nothing to read,
        // nothing starts it again: whoever decides on the task is told, once.
        if !self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            if let Ok(Some(seat)) = self.board.ledger().seat(seat_id) {
                if let Ok(Some(_)) = self.board.under_way_with_nothing_to_read(&seat) {
                    let _ = self.board.tell_of(seat_id, &Trouble::TerminalEnded);
                }
            }
        }
        // What that pane was told went with it: the next one's telling starts with nothing.
        self.announce(seat_id);
    }

    fn announce(&self, seat_id: i64) {
        if let Ok(Some(seat)) = self.board.ledger().seat(seat_id) {
            if let Ok(Some(project)) = self.board.ledger().project(seat.project_id) {
                self.touched(&project);
            }
        }
    }

    // Views

    /// A seat as the board shows it. Why it is not getting on is said to whoever reads:
    /// to the person with what the person can do; to a seat's agent, which can neither
    /// start a seat nor look at a terminal, with what it can.
    fn seat_view(&self, seat: &Seat, for_the_person: bool) -> Result<SeatView, BoardError> {
        let ledger = self.board.ledger();
        let unread = ledger.unread_for_seat(seat.id)?;
        // What it is to be brought next: the telling is of that one.
        let newest = self.board.next_unread(seat.id)?;
        let (pane_id, start_error, started_on) = {
            let slots = self.slots();
            let slot = slots.get(&seat.id);
            (
                slot.and_then(|s| {
                    s.live
                        .as_ref()
                        .map(|live| live.pane_id.clone())
                        .or_else(|| s.ended_pane.clone())
                }),
                slot.and_then(|s| s.start_error.clone()),
                // Said only of a terminal that runs on something else than the seat does now.
                slot.and_then(|s| s.live.as_ref())
                    .map(|live| &live.started_on)
                    .filter(|(harness, model, args)| {
                        *harness != seat.harness || *model != seat.model || *args != seat.args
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
                format!("{why}; its last screen: cf4 screen {}", seat.name)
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
        // In a paused project no terminal is started by the board: said of each seat that
        // would have one (not of one the person stopped, nor of a worker with no task).
        let waits_for_resume =
            !running && !seat.stopped && self.is_paused(seat.project_id) && self.has_place(seat);
        let held = if waits_for_resume {
            Some(if for_the_person {
                "the project is paused; resume it with: cf4 project resume".to_owned()
            } else {
                "the project is paused; only the person can resume it".to_owned()
            })
        } else if unread.is_empty() {
            // Nothing waits to be read, so nothing would start a terminal for it. A seat
            // that needs one all the same says so: the last start failed, or its terminal
            // is gone in the middle of its task. The person starts it.
            // Only of a seat that has somewhere to be started: the Chief, or a worker that
            // holds a task.
            let has_place = seat.role == SeatRole::Chief
                || ledger.open_task_of(seat.id)?.is_some();
            if running || seat.stopped || !has_place {
                None
            } else if let Some(why) = start_error {
                Some(why)
            } else {
                self.board.under_way_with_nothing_to_read(seat)?.map(|task| {
                    let task = cf_proto::board::task_label(task.id);
                    if for_the_person {
                        format!(
                            "its terminal is gone while {task} is under way; start it again \
                             with: cf4 seat start {}",
                            seat.name
                        )
                    } else {
                        format!(
                            "its terminal is gone while {task} is under way; a line to it \
                             starts it again: cf4 say {} \"<text>\"",
                            seat.name
                        )
                    }
                })
            }
        } else if !self.has_place(seat) {
            // A worker with no task has no terminal, stopped or not, and nothing to run
            // would bring one up.
            Some("it holds no task; it reads what waits with its next task".to_owned())
        } else if seat.stopped {
            Some(if for_the_person {
                format!("you stopped it; start it again with: cf4 seat start {}", seat.name)
            } else {
                "the person stopped it; only the person can start it".to_owned()
            })
        } else {
            let from_pane = self
                .slots()
                .get(&seat.id)
                .and_then(|slot| slot.live.as_ref())
                .map(|live| live.telling.held(self.now_ms(), newest));
            // Where looking at its terminal is what helps, the board says how to the
            // person; a seat's agent cannot look, and is told who can.
            let look = |why: &str| {
                if for_the_person {
                    format!("{why}; see: cf4 screen {}", seat.name)
                } else {
                    format!("{why}; only the person can look at its terminal")
                }
            };
            let reason = |why: Hold| {
                if for_the_person {
                    why.reason()
                } else {
                    why.reason_for_a_seat()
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
        Ok(SeatView {
            name: seat.name.clone(),
            role: seat.role,
            harness: seat.harness.clone(),
            model: seat.model.clone(),
            args: seat.args.clone(),
            pane_id,
            running,
            status,
            unread: u32::try_from(unread.len()).unwrap_or(u32::MAX),
            held,
            stopped: seat.stopped,
            started_on: started_on.filter(|_| running),
            // Of the terminal that runs now: how it came to be on the conversation it is
            // on, and what was done about what the terminals before it left running.
            note: self
                .slots()
                .get(&seat.id)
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
        let mut seats = Vec::new();
        for seat in ledger.seats(project.id)? {
            seats.push(self.seat_view(&seat, matches!(caller, Caller::Person))?);
        }
        let mut tasks = Vec::new();
        for task in ledger.tasks(project.id)? {
            tasks.push(self.board.task_view(&task)?);
        }
        Ok(BoardView {
            project: self.project_shown(project, caller),
            seats,
            tasks,
            unread_for_you: u32::try_from(ledger.unread_for_person(project.id)?.len())
                .unwrap_or(u32::MAX),
            change,
        })
    }
}

struct Place {
    cwd: PathBuf,
    in_copy: bool,
    git_env: Vec<(String, String)>,
}
