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
use cf_ledger::{Ledger, Member, Party, Project};
use cf_panes::{PaneConfig, PaneEvent, PaneHandle};
use cf_proto::board::{parse_label, HarnessView};
use cf_proto::{
    BoardCall, BoardReply, BoardView, ProgramState, MemberRole, MemberView,
};
use tokio::sync::{broadcast, Notify};
use uuid::Uuid;

use crate::registry::PaneRegistry;

mod recovery;
use recovery::{said_line, Identities};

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
            | BoardCall::Models { .. }
            | BoardCall::TaskShow { .. }
            | BoardCall::ForYou
            | BoardCall::Log
            | BoardCall::Approvals
            | BoardCall::History { .. }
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
    /// What it was started on: the member's harness, and what that runs on, at that moment.
    /// A member changed since runs this until its next start.
    started_on: (String, RunsOn),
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
    /// A Chief or a lead was changed within its harness while this terminal runs: it is
    /// started again on its own conversation, on what the member runs on now, as soon as it
    /// is at rest (`Telling::at_rest`): between turns, nothing being told to it, the person
    /// away from it. A start of any other kind takes the change with it.
    change_at_rest: bool,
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
/// as the member's model and effort, and passed once.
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

fn find_program(env: &Env, name: &str) -> Option<PathBuf> {
    cf_base::paths::program_on_path(env.os("PATH"), env.os("PATHEXT"), name)
}

/// A folder as the board names it: resolved, so that two spellings of one folder are one.
fn resolved(dir: &str) -> String {
    cf_base::paths::canonical(dir)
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
                runtime.slots().entry(member_id).or_default().start_error =
                    Some(format!("its Switch could not be done: {why}"));
            }
        }
        // What the host that ended had under way is kept: a Switch asked before the member is
        // started again tells of the turn that was cut. A start uses it up.
        Ok(runtime)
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
        let (text, _) = crate::history::record_text(harness.as_ref(), &folders.place(&cwd), &name).ok()?;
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
            .member_change(member.id, &member.harness, Some(&used.model), effort.as_deref(), Some(&used.model), &runs.args)
            .ok()?;
        let changed = ledger.member(member.id).ok().flatten()?;
        let mut slots = self.slots();
        slots.entry(member.id).or_default().note = Some(format!(
            "on {}, the model picked in its terminal (its harness's own /model), kept at this reopen",
            RunsOn { model: Some(used.model.clone()), model_name: Some(used.model), effort, args: Vec::new() }.words(&member.harness)
        ));
        Some(changed)
    }

    /// The roles a project's team members hold, each once.
    fn roles_held(&self, project_id: i64) -> Vec<MemberRole> {
        let mut held: Vec<MemberRole> = self.board.ledger().members(project_id).unwrap_or_default().iter().map(|member| member.role).collect();
        held.sort_by_key(|role| role.word());
        held.dedup();
        held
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
        let codex_home = env
            .path("CODEX_HOME")
            .or_else(|| env.path("HOME").or_else(|| env.path("USERPROFILE")).map(|home| home.join(".codex")));
        let place = cf_harness::models::ReadPlace { home, codex_home: codex_home.as_deref(), refresh };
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
            adapter
                .model_read(&cf_harness::models::ReadPlace { home: place_home, codex_home: None, refresh: false })
                .is_none()
        });
        if reads_none {
            return Ok((Some(model.to_owned()), effort.map(str::to_owned), None));
        }
        let listing = match read.and_then(|read| self.models.kept(harness, read)) {
            Some(listing) => listing,
            None => self.models_of(harness, false).0,
        };
        let checked = crate::models::check(harness, &listing, model, effort).map_err(refused)?;
        Ok((Some(checked.launch), checked.effort, Some(checked.name)))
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
                    live.named_by_the_agent.clone().map(|named| (named, live.started_on.1.clone()))
                });
            if let Some(((of_task, harness), runs)) = to_keep {
                let ledger = self.board.ledger();
                let _ = ledger.conversation_set(member.id, of_task, &harness, session, SystemClock.now_ms());
                let _ = ledger.conversation_launched(member.id, of_task, runs.model.as_deref(), runs.effort.as_deref(), SystemClock.now_ms());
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
                let mut checked = Vec::with_capacity(members.len());
                let mut model_names = Vec::with_capacity(members.len());
                for member in members {
                    self.known_harness(&member.harness)?;
                    let (model, effort, model_name) = self
                        .checked(&member.harness, member.model.as_deref(), member.effort.as_deref(), member.read.as_deref(), None)
                        .map_err(|why| match why {
                            BoardError::Refused(why) => refused(format!("{}: {why}", member.name)),
                            other => other,
                        })?;
                    model_names.push(model_name);
                    checked.push(cf_proto::board::MemberSpec { model, effort, ..member });
                }
                let members = checked;
                let passes: Vec<String> =
                    members.iter().map(|_| format!("s-{}", Uuid::new_v4())).collect();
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
                    self.start_pane(coordinator);
                    let failed = self
                        .slots()
                        .get(&coordinator.id)
                        .filter(|slot| slot.live.is_none())
                        .map(|slot| {
                            slot.start_error
                                .clone()
                                .unwrap_or_else(|| "its terminal did not come up".to_owned())
                        });
                    match (coordinator.role, failed) {
                        (MemberRole::Chief, failed) => chief_failed = failed,
                        (_, Some(why)) => not_started.push(cf_proto::board::NotStarted {
                            member: coordinator.name.clone(),
                            why,
                        }),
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
                    .map(|harness| HarnessView {
                        id: harness.id().to_owned(),
                        installed: find_program(&self.cfg.env, harness.program()).is_some(),
                    })
                    .collect();
                harnesses.sort_by(|a, b| a.id.cmp(&b.id));
                Ok(BoardReply::Harnesses { harnesses })
            }
            BoardCall::Models { harness, refresh } => {
                self.known_harness(&harness)?;
                let (listing, read) = self.models_of(&harness, refresh);
                Ok(BoardReply::Models { harness, listing, read })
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
            | BoardCall::Harnesses
            | BoardCall::Models { .. } => Err(refused("this call is not about one project")),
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
                effort,
                read,
                args,
            } => {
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
                let (model, effort, model_name) =
                    self.checked(&harness, model.as_deref(), effort.as_deref(), read.as_deref(), was.as_ref())?;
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
                Ok(BoardReply::MemberChanged {
                    member: self.member_view(&member, true)?,
                })
            }
            BoardCall::History { of, page, find } => {
                let member = match (caller, of) {
                    (Caller::Member(member), None) => member.clone(),
                    (Caller::Member(_), Some(_)) => return Err(refused("a team member reads its own history: cf4 history")),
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
                let folders = crate::history::Folders::of(&self.cfg.env).ok_or_else(|| refused("no home folder is known to this host"))?;
                let cwd = cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
                let told = crate::history::told(
                    &who,
                    member.id,
                    &board.ledger().earlier_conversations(member.id)?,
                    &|id| self.harnesses.get(id).cloned(),
                    &folders.place(&cwd),
                    &board.ledger().messages_of(project.id)?,
                    &|party| match party {
                        Party::Person => "the person".to_owned(),
                        Party::Board => "the board".to_owned(),
                        party => board.party_name(party).map(|name| format!("@{name}")).unwrap_or_default(),
                    },
                );
                let pages = match find.as_deref() {
                    Some(words) => cf_engine::history::found(&who, &told, words),
                    None => cf_engine::history::pages(&who, &told),
                };
                let at = usize::try_from(page.unwrap_or(1)).unwrap_or(usize::MAX);
                let text = pages.get(at.saturating_sub(1)).cloned().ok_or_else(|| {
                    refused(format!("{who}'s history has {} page{}", pages.len(), if pages.len() == 1 { "" } else { "s" }))
                })?;
                Ok(BoardReply::History { text })
            }
            BoardCall::MemberSwitch { name, harness, model, effort, read, now } => {
                self.known_harness(&harness)?;
                let member = board.member_to_switch(caller, project, &name)?;
                let (model, effort, model_name) =
                    self.checked(&harness, model.as_deref(), effort.as_deref(), read.as_deref(), None)?;
                let was = self.runs_on(&member);
                let named = |model: &Option<String>, model_name: &Option<String>| model_name.clone().or_else(|| model.clone());
                if harness == member.harness && named(&model, &model_name) == named(&was.model, &was.model_name) && effort == was.effort {
                    return Err(refused(format!("{name} runs on {} now", was.words(&member.harness))));
                }
                board.ledger().switch_set(
                    member.id,
                    &cf_ledger::Switch { harness, model, effort, model_name, asked_at_ms: self.now_ms() },
                )?;
                // The later of the two acts stands: a change that waited for rest is not made.
                let has_terminal = {
                    let mut slots = self.slots();
                    let slot = slots.entry(member.id).or_default();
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
                Ok(BoardReply::MemberSwitched {
                    member: self.member_view(&member, true)?,
                })
            }
            BoardCall::MemberTier { name, tier } => Ok(BoardReply::Member {
                member: self.member_view(&board.member_tier(caller, project, &name, tier)?, true)?,
            }),
            BoardCall::MemberAdd {
                name,
                role,
                tier,
                harness,
                model,
                effort,
                read,
                args,
            } => {
                self.known_harness(&harness)?;
                let (model, effort, model_name) =
                    self.checked(&harness, model.as_deref(), effort.as_deref(), read.as_deref(), None)?;
                let pass = format!("s-{}", Uuid::new_v4());
                let runs = cf_engine::Runs {
                    harness: &harness,
                    model: model.as_deref(),
                    effort: effort.as_deref(),
                    model_name: model_name.as_deref(),
                    args: &args,
                };
                let member = board.member_add_runs(caller, project, &name, role, tier, &runs, &pass)?;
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
                // did not stop: the Chief and the leads, and a worker that holds a task, each in
                // the project's folder. The Chief first.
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
                // Free, it takes what waits in line for it: one given by its tier while each of
                // the tier was stopped among them.
                board.member_started(member.id)?;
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
            BoardCall::MemberHands { name, own_hands } => {
                let member = board.member_hands(caller, project, &name, own_hands)?;
                self.touched(project);
                self.wake.notify_one();
                Ok(BoardReply::MemberHands {
                    member: self.member_view(&member, true)?,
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
                tier,
                role,
            } => match (assignee, tier) {
                (Some(_), Some(_)) => Err(refused("name a member (--to), or a role and tier (--tier), not both")),
                // Written and given in one change, or not at all.
                (Some(member), None) => {
                    if role.is_some() {
                        return Err(refused("a role is named with a tier (--tier); to give it to a member, name only the member"));
                    }
                    let given = board.task_new_given(caller, project, &title, &brief, &member)?;
                    board.step("a task given, not yet answered");
                    task(given)
                }
                // The board picks the member: one of the role (a worker's with none) and tier.
                (None, Some(tier)) => {
                    let given = board.task_new_routed(caller, project, &title, &brief, role.unwrap_or_default(), tier)?;
                    board.step("a task given, not yet answered");
                    task(given)
                }
                // The image designer's task has no tier: it goes to the project's one.
                (None, None) if role == Some(MemberRole::Designer) => {
                    let designer = board
                        .ledger()
                        .members(project.id)?
                        .into_iter()
                        .find(|member| member.role == MemberRole::Designer)
                        .ok_or_else(|| refused("this project has no image designer: the person adds one, on Codex"))?;
                    let given = board.task_new_given(caller, project, &title, &brief, &designer.name)?;
                    board.step("a task given, not yet answered");
                    task(given)
                }
                (None, None) => {
                    if role.is_some() {
                        return Err(refused("name the tier too (--tier critical, complex, standard or light)"));
                    }
                    task(board.task_new(caller, project, &title, &brief)?)
                }
            },
            BoardCall::FeatureOpen { title, brief } => task(board.feature_open(caller, project, &title, &brief)?),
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
            BoardCall::TaskCheck { task_id, what } => {
                task(board.task_check(caller, project, Self::task_id(&task_id)?, &what)?)
            }
            BoardCall::TaskFinish { task_id, result } => {
                let id = task_id.as_deref().map(Self::task_id).transpose()?;
                // An image designer's result: a line for each image file it names, as it is in
                // the project's folder (ConsensFlow 3's).
                let result = match caller {
                    Caller::Member(member) if member.role == MemberRole::Designer => {
                        let lines = crate::images::described(Path::new(&project.dir), &result);
                        if lines.is_empty() { result } else { format!("{result}\n{}", lines.join("\n")) }
                    }
                    _ => result,
                };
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
            BoardCall::Log => {
                let messages = board
                    .log(caller, project)?
                    .iter()
                    .map(|message| board.message_view(message))
                    .collect::<Result<_, _>>()?;
                Ok(BoardReply::Log { messages })
            }
            BoardCall::ProjectApprovals { on } => {
                let now = board.project_approvals(caller, project, on)?;
                // Turned off, what waited is brought now.
                self.touched_in_the_list(&now);
                self.wake.notify_one();
                Ok(BoardReply::Project {
                    project: self.project_shown(&now, caller),
                })
            }
            BoardCall::Approvals => {
                let messages = board
                    .approvals(caller, project)?
                    .iter()
                    .map(|message| board.message_view(message))
                    .collect::<Result<_, _>>()?;
                Ok(BoardReply::Approvals { messages })
            }
            BoardCall::Approve { message_id } => {
                let id = parse_label('m', &message_id).ok_or_else(|| {
                    BoardError::NotFound(format!("{message_id:?} does not name a message (m-<n>)"))
                })?;
                let approved = board.approve(caller, project, id)?;
                // Approved, it is brought: the member's terminal is told, or started for it.
                self.touched(project);
                self.wake.notify_one();
                message(approved)
            }
            BoardCall::Decline { message_id } => {
                let id = parse_label('m', &message_id).ok_or_else(|| {
                    BoardError::NotFound(format!("{message_id:?} does not name a message (m-<n>)"))
                })?;
                let declined = board.decline(caller, project, id)?;
                self.touched(project);
                self.wake.notify_one();
                message(declined)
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
                                text::role_brief(member.role, member.own_hands, &self.roles_held(member.project_id))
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
                        if let Some(read) = brought.message {
                            let _ = self.board.ledger().turn_read(member.id, read);
                        }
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
            BoardCall::Ask { question, task_id } => {
                let id = task_id.as_deref().map(Self::task_id).transpose()?;
                message(board.ask(caller, id, &question)?)
            }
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
        // A worker's terminal was started for its task and ends with it. A lead's is its own
        // across its features, as the Chief's is, and goes on.
        let holder = match task.assignee {
            Some(member_id) => self.board.ledger().member(member_id)?,
            None => None,
        };
        if let Some(member_id) = holder.filter(|member| member.role.takes_tasks()).map(|member| member.id) {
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
        let live = self.slots().get_mut(&member_id).and_then(|slot| slot.live.take());
        // A terminal ended in the middle of its turn: that turn is kept as cut, with the brief
        // it read in it, until a start of the member uses it up (a Switch before then tells of
        // it). By the person, unless the Switch ending it says otherwise.
        match live.as_ref().filter(|live| live.telling.in_turn()) {
            Some(live) => {
                let _ = self.board.ledger().turn_cut(
                    member_id,
                    live.turn_began_ms.unwrap_or_else(|| SystemClock.now_ms()),
                    live.read_this_turn.as_ref().and_then(|brought| brought.message),
                    text::CutBy::Person.code(),
                );
            }
            None => {
                let _ = self.board.ledger().turn_ended(member_id);
            }
        }
        let live = live.map(|live| live.pane_id);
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
        // A Switch that waits for its Chief's or lead's turn to end.
        for (member_id, _) in self.board.ledger().switches().unwrap_or_default() {
            self.switch_when_at_rest(member_id);
        }
        // A Chief or a lead changed within its harness, once its terminal is at rest.
        let changed: Vec<i64> = self
            .slots()
            .iter()
            .filter(|(_, slot)| slot.change_at_rest)
            .map(|(member_id, _)| *member_id)
            .collect();
        for member_id in changed {
            self.change_at_rest(member_id);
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
        let live_cut = self.slots().get(&member_id).and_then(|slot| slot.live.as_ref()).map(|live| {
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
            self.end_pane(member_id);
        }
        let next = RunsOn {
            model: switch.model.clone(),
            model_name: switch.model_name.clone(),
            effort: switch.effort.clone(),
            args: Vec::new(),
        };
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
        if let Some(slot) = self.slots().get_mut(&member_id) {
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
            .get(&member_id)
            .and_then(|slot| slot.live.as_ref())
            .is_some_and(|live| live.command_running || !live.telling.at_rest(now));
        if !waits {
            let _ = self.switch_member(member_id);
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
        let Some(slot) = slots.get_mut(&member.id) else {
            return;
        };
        slot.change_at_rest = member.role.coordinates()
            && slot.live.as_ref().is_some_and(|live| {
                let (harness, was) = &live.started_on;
                *harness == member.harness
                    && *was != runs
                    && (written || live.to_keep.is_some() || live.named_by_the_agent.is_some())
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
        {
            let mut slots = self.slots();
            let Some(slot) = slots.get_mut(&member_id) else {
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
        self.end_pane(member_id);
        self.start_pane(&member);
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

    /// Whether a member has work to be started for: a coordinator (the Chief, a lead) always,
    /// a worker while it holds a task. Each is started in the project's folder.
    fn has_place(&self, member: &Member) -> bool {
        member.role.coordinates()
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
        if !member.role.coordinates() {
            self.board
                .ledger()
                .open_task_of(member.id)
                .map_err(|e| e.to_string())?
                .ok_or("it holds no task")?;
        }
        Ok(PathBuf::from(&project.dir))
    }

    fn start_pane(self: &Arc<Self>, member: &Member) {
        // A Chief or a lead taking its conversation up keeps the model the person picked in its
        // terminal (the harness's own /model), as ConsensFlow 3 does.
        let own = self.own_model_at_reopen(member);
        let member = own.as_ref().unwrap_or(member);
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
                // Started on what the member runs on now: a change waiting for rest is in it.
                slot.change_at_rest = false;
                // A turn an earlier terminal or a Switch left cut is over: this one starts afresh.
                let _ = self.board.ledger().turn_ended(member.id);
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
        let path = cf_base::paths::with_first(cf4_dir, self.cfg.env.os("PATH"));
        let role = member.role.word();
        // Whether it does the work with its own hands, as it was at this start: told to the
        // board's tools too, which hand the role's text to a harness that reads it there.
        let own_hands = if member.own_hands { "1" } else { "0" };
        let agent_env = vec![
            ("CF4_SOCKET".to_owned(), socket.clone()),
            ("CF4_MEMBER".to_owned(), member.pass.clone()),
            ("CF4_ROLE".to_owned(), role.to_owned()),
            ("CF4_OWN_HANDS".to_owned(), own_hands.to_owned()),
            ("PATH".to_owned(), path.to_string_lossy().into_owned()),
        ];
        let held = self.roles_held(member.project_id);
        let mcp = McpServer {
            name: "cf-board".to_owned(),
            command: self.cfg.cf4.to_string_lossy().into_owned(),
            args: vec!["mcp".to_owned()],
            env: vec![
                ("CF4_SOCKET".to_owned(), socket),
                ("CF4_MEMBER".to_owned(), member.pass.clone()),
                ("CF4_ROLE".to_owned(), role.to_owned()),
                ("CF4_OWN_HANDS".to_owned(), own_hands.to_owned()),
                // The roles its team holds, for a coordinator's text the board's tools give.
                ("CF4_ROLES".to_owned(), held.iter().map(|role| role.word()).collect::<Vec<_>>().join(",")),
            ],
        };
        let brief = text::role_brief(member.role, member.own_hands, &held);
        // As the harness itself will resolve it: a folder trusted for the launch is named so.
        let cwd = cf_base::paths::canonical(&place).unwrap_or_else(|_| place.clone());
        // The conversation it comes back to: its own for a member that outlives its tasks (the
        // Chief, a lead across its features), its task's for a worker. One that was kept under
        // this harness is taken up; with none, a new one is named. None is added when the
        // member's own arguments already say which conversation it is to be in.
        let of_task = match member.role {
            MemberRole::Chief | MemberRole::Lead => None,
            _ => ledger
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
        let runs = self.runs_on(member);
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
        // A conversation taken up: what this terminal is started on is written down with it, to
        // tell the person's own /model in it from the board's at the next reopen.
        if spec.conversation != Named::NotKept && matches!(conversation, Some(Conversation::TakeUp { .. })) {
            let _ = ledger.conversation_launched(member.id, of_task, runs.model.as_deref(), runs.effort.as_deref(), SystemClock.now_ms());
        }
        Ok((
            LivePane {
                pane_id,
                telling: Telling::new(way_of(&spec.door), spec.status.settle_ms, self.now_ms()),
                door: spec.door,
                command_running: false,
                briefed: spec.briefed,
                has_read: false,
                started_on: (member.harness.clone(), runs),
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
                    let ledger = self.board.ledger();
                    let _ = ledger.conversation_set(member_id, of_task, &harness, &name, SystemClock.now_ms());
                    let runs = &live.started_on.1;
                    let _ = ledger.conversation_launched(member_id, of_task, runs.model.as_deref(), runs.effort.as_deref(), SystemClock.now_ms());
                }
            }
            if live.telling.in_turn() && !was_in_turn {
                live.turn_began_ms = Some(SystemClock.now_ms());
                live.read_this_turn = None;
            }
            // Kept in the store as well: a host started again knows a turn was cut as it ended.
            match (was_in_turn, live.telling.in_turn()) {
                (false, true) => {
                    let _ = self.board.ledger().turn_began(member_id, live.turn_began_ms.unwrap_or_else(|| SystemClock.now_ms()));
                }
                // Not as the host itself ends: the turn was cut by that, and the next host is to
                // know it.
                (true, false) if !self.closing.load(std::sync::atomic::Ordering::SeqCst) => {
                    let _ = self.board.ledger().turn_ended(member_id);
                }
                _ => {}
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
            if !self.closing.load(std::sync::atomic::Ordering::SeqCst) {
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
        let runs = self.runs_on(member);
        let restarts_at_rest = self
            .slots()
            .get(&member.id)
            .is_some_and(|slot| slot.change_at_rest && slot.live.is_some());
        let switching_to = self.board.ledger().switch_of(member.id)?.map(|switch| {
            RunsOn { model: switch.model, model_name: switch.model_name, effort: switch.effort, args: Vec::new() }
                .words(&switch.harness)
        });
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
                    .filter(|(harness, was)| *harness != member.harness || *was != runs)
                    .map(|(harness, was)| was.words(harness)),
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
            let has_place = member.role.coordinates()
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
            own_hands: member.own_hands,
            tier: member.tier,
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
            approvals_for_you: u32::try_from(ledger.waiting_for_approval(project.id)?.len()).unwrap_or(u32::MAX),
            change,
        })
    }
}
