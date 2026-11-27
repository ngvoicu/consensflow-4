//! The board as the host runs it: the rules (`cf-engine`) joined to real panes, real copies
//! and each harness's adapter.
//!
//! A seat's pane is started when the seat has something to read and no pane is running: the
//! Chief's in the project's own folder, a worker's in the copy made for its task. A pane is
//! told it has something to read only when `cf_engine::may_point` allows it; the receipt is
//! the agent's own `cf4 inbox` call.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_base::time::SystemClock;
use cf_engine::{
    may_point, text, turn_ended, Board, BoardError, Caller, Hold, PaneFacts, UnsentInput,
};
use cf_harness::{DeliveryDoor, Harness, McpServer, SeatLaunch};
use cf_ledger::{Ledger, Project, Seat};
use cf_panes::{PaneConfig, PaneEvent, PaneHandle};
use cf_proto::board::parse_label;
use cf_proto::{
    AcceptOutcome, BoardCall, BoardReply, BoardView, ProgramState, SeatRole, SeatView,
};
use cf_worktrees::{carry, WorktreeManager};
use tokio::sync::{broadcast, Notify};
use uuid::Uuid;

use crate::registry::PaneRegistry;

/// How long after a pane was told before it may be told again without having started a turn.
/// A door that is a command of the harness's own says how long that harness may take.
const POINTER_GRACE: Duration = Duration::from_secs(10);
/// How long a harness has to start a turn after a line was typed into it. All six report
/// work within a second or two; one that has not by now did not take the Enter.
const TYPED_GRACE: Duration = Duration::from_secs(4);
/// How many times Enter is pressed again for a typed line that started no turn.
const ENTER_TRIES: u32 = 3;
/// How many times in a row a seat's harness may end at start before the board stops trying.
const START_TRIES: u32 = 2;
/// How long an accept waits for the seat's turn to end. A seat reports its task from inside
/// its turn, so whoever accepts at once arrives a moment before that turn is over.
const ACCEPT_WAIT: Duration = Duration::from_secs(30);

/// Whether a call only looks. A call that only looks changes nothing and announces nothing.
fn only_looks(call: &BoardCall) -> bool {
    matches!(
        call,
        BoardCall::Show
            | BoardCall::ProjectList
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
}

struct LivePane {
    pane_id: String,
    door: DeliveryDoor,
    settle_ms: u64,
    idle_seen: bool,
    state: Option<ProgramState>,
    changed_at: Instant,
    unsent: UnsentInput,
    /// When the pane was last told, until it starts a turn, and how long it has to start one.
    told_at: Option<Instant>,
    told_grace: Duration,
    /// Whether it was told by a typed line: the line is in its prompt until a turn starts.
    told_typed: bool,
    /// How many times Enter was pressed again for that line.
    enter_tries: u32,
    /// What the harness calls the agent's session, once a call of the agent's has said.
    session: Option<String>,
    /// Whether the agent has been given the seat's role text.
    briefed: bool,
}

#[derive(Default)]
struct SeatSlot {
    live: Option<LivePane>,
    /// The seat's last pane, kept so its last screen can still be read.
    ended_pane: Option<String>,
    failed_starts: u32,
    start_error: Option<String>,
}

pub struct BoardRuntime {
    board: Board,
    cfg: BoardConfig,
    socket_path: PathBuf,
    panes: Arc<PaneRegistry>,
    harnesses: HashMap<&'static str, Arc<dyn Harness>>,
    seats: Mutex<HashMap<i64, SeatSlot>>,
    /// Held by the one call that is changing the board. A change checks, then acts, with git
    /// in between: two at once would both pass the check.
    turn: Mutex<()>,
    wake: Notify,
    changed: broadcast::Sender<String>,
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
        // No pane outlives its host, so nothing unread has been told to a pane that still runs.
        ledger.forget_pointers(None)?;
        let board = Board::new(ledger, Arc::new(SystemClock));
        let harnesses = cfg
            .harnesses
            .iter()
            .map(|harness| (harness.id(), Arc::clone(harness)))
            .collect();
        let (changed, _) = broadcast::channel(64);
        Ok(Arc::new(Self {
            board,
            cfg,
            socket_path: socket_path.to_path_buf(),
            panes,
            harnesses,
            seats: Mutex::new(HashMap::new()),
            turn: Mutex::new(()),
            wake: Notify::new(),
            changed,
            rt,
        }))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.changed.subscribe()
    }

    fn touched(&self, project: &Project) {
        let _ = self.changed.send(project.slug.clone());
        self.wake.notify_one();
    }

    fn slots(&self) -> std::sync::MutexGuard<'_, HashMap<i64, SeatSlot>> {
        // A panic while the map was held leaves the map as it was; it is still the truth.
        self.seats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
                _ = tokio::time::sleep(Duration::from_millis(400)) => {}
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
        if let BoardCall::TaskAccept { task_id } = &call {
            // The seat's turn is waited for before the board's own turn is taken: a seat
            // that is finishing its turn makes board calls of its own.
            self.wait_for_the_seat_to_rest(task_id)?;
        }
        // One change at a time. A call that only looks waits for nobody.
        let _turn = (!looks).then(|| {
            self.turn
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        if let (Caller::Seat(seat), Some(session)) = (&caller, session) {
            // The agent's own call says what its harness calls its session.
            if let Some(live) = self
                .slots()
                .get_mut(&seat.id)
                .and_then(|slot| slot.live.as_mut())
            {
                live.session = Some(session.to_owned());
            }
        }
        if caller == Caller::Person && !looks {
            // The person did something: a harness that ended at start is tried again.
            for slot in self.slots().values_mut() {
                slot.failed_starts = 0;
                slot.start_error = None;
            }
        }
        match call {
            BoardCall::ProjectAdd { dir, name } => {
                let dir = resolved(&dir);
                if !Path::new(&dir).is_dir() {
                    return Err(refused(format!("{dir} is not a folder")));
                }
                cf_worktrees::git::rev_parse_head(Path::new(&dir)).map_err(|_| {
                    refused(format!(
                        "{dir} is not a git repository with a commit; each task gets a copy \
                         made by git"
                    ))
                })?;
                let project = self.board.project_add(&caller, &dir, name.as_deref())?;
                self.touched(&project);
                Ok(BoardReply::Project {
                    project: Board::project_view(&project),
                })
            }
            BoardCall::ProjectList => Ok(BoardReply::Projects {
                projects: self
                    .board
                    .ledger()
                    .projects()?
                    .iter()
                    .map(Board::project_view)
                    .collect(),
            }),
            other => {
                let named = project.map(resolved);
                let project = self.board.project_for(&caller, named.as_deref())?;
                let reply = self.in_project(&caller, &project, other)?;
                if !looks {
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
            BoardCall::ProjectAdd { .. } | BoardCall::ProjectList => {
                Err(refused("this call is not about one project"))
            }
            BoardCall::SeatAdd {
                name,
                role,
                harness,
                model,
                args,
            } => {
                if !self.harnesses.contains_key(harness.as_str()) {
                    let mut known: Vec<&str> = self.harnesses.keys().copied().collect();
                    known.sort_unstable();
                    return Err(refused(format!(
                        "no harness is named {harness:?}; this host knows: {}",
                        known.join(", ")
                    )));
                }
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
                    seat: self.seat_view(&seat)?,
                })
            }
            BoardCall::Show => Ok(BoardReply::Board {
                board: self.view(project)?,
            }),
            BoardCall::Say { to, body } => message(board.say(caller, project, &to, &body)?),
            BoardCall::TaskNew {
                title,
                brief,
                assignee,
            } => match assignee {
                // Written and given as one change: a task that could not be given is not
                // left behind for the next try to make a second time.
                Some(seat) => task(board.ledger().atomic(|| {
                    let new = board.task_new(caller, project, &title, &brief)?;
                    self.assign(caller, project, new.id, &seat)
                })?),
                None => task(board.task_new(caller, project, &title, &brief)?),
            },
            BoardCall::TaskAssign { task_id, seat } => {
                task(self.assign(caller, project, Self::task_id(&task_id)?, &seat)?)
            }
            BoardCall::TaskShow { task_id } => {
                let id = Self::task_id(&task_id)?;
                let found = board
                    .ledger()
                    .task(id)?
                    .filter(|t| t.project_id == project.id)
                    .ok_or_else(|| BoardError::NotFound(format!("{task_id} is not on this board")))?;
                task(found)
            }
            BoardCall::TaskDiff { task_id } => {
                let id = Self::task_id(&task_id)?;
                let copy = board
                    .ledger()
                    .task(id)?
                    .filter(|t| t.project_id == project.id)
                    .and(board.ledger().copy_of(id)?)
                    .ok_or_else(|| {
                        BoardError::NotFound(format!("{task_id} has no copy on this board"))
                    })?;
                let diff = self
                    .worktrees(project)
                    .diff_worktree(&copy)
                    .map_err(refused)?;
                Ok(BoardReply::Diff { diff })
            }
            BoardCall::TaskAccept { task_id } => {
                self.accept(caller, project, Self::task_id(&task_id)?)
            }
            BoardCall::TaskRework { task_id, note } => {
                task(board.rework(caller, project, Self::task_id(&task_id)?, &note)?)
            }
            BoardCall::TaskFinish { task_id, result } => {
                let id = task_id.as_deref().map(Self::task_id).transpose()?;
                task(board.task_finish(caller, id, &result)?)
            }
            BoardCall::Inbox => {
                let read = board.inbox(caller, project)?;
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
                        .and_then(|slot| slot.live.as_mut())
                        .filter(|live| !live.briefed)
                        .map(|live| {
                            live.briefed = true;
                            text::role_brief(seat.role == SeatRole::Chief).to_owned()
                        }),
                    Caller::Person => None,
                };
                Ok(BoardReply::Inbox { messages, brief })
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
        let copy = worktrees
            .create_copy(Path::new(&project.dir), &project.slug, &label, None)
            .map_err(|e| refused(format!("the copy for {label} could not be made: {e}")))?;
        self.board
            .assigned(caller, &task, &seat, &copy)
            .inspect_err(|_| {
                // The copy was made for a task that was then not given: it goes again, so
                // that its branch does not stand in the way of the next try.
                worktrees.discard_new_copy(Path::new(&project.dir), &copy);
            })
    }

    /// Waits, for a while, until the seat that holds a task has ended its turn. A seat
    /// reports its task from inside its turn, so whoever accepts at once arrives a moment
    /// before that turn is over.
    fn wait_for_the_seat_to_rest(&self, task_id: &str) -> Result<(), BoardError> {
        let Some(seat_id) = Self::task_id(task_id)
            .ok()
            .and_then(|id| self.board.ledger().task(id).ok().flatten())
            .and_then(|task| task.assignee)
        else {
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
            .is_some_and(|live| live.state == Some(ProgramState::Working))
    }

    fn accept(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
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
        let outcome = worktrees
            .accept_copy(Path::new(&project.dir), &copy, &task.title)
            .map_err(|e| refused(format!("{label} could not be merged: {e}")))?;
        if !matches!(outcome, AcceptOutcome::Merged { .. }) {
            return Ok(BoardReply::Accept {
                outcome,
                copy: None,
                task: self.board.task_view(&task)?,
            });
        }
        // The work is in the project: the seat's pane lived in the copy, and both go. The
        // copy is looked at only once everything the pane started has ended: a program on
        // its way out may still write there, and what it writes must be seen, not lost.
        if let Some(seat_id) = task.assignee {
            self.end_pane(seat_id);
        }
        let removed = worktrees
            .remove_copy(Path::new(&project.dir), &copy)
            .unwrap_or_else(|e| cf_proto::RemoveOutcome::Kept {
                explanation: e.to_string(),
                blocking_paths: Vec::new(),
            });
        let gone = matches!(removed, cf_proto::RemoveOutcome::Removed);
        let finished = self.board.accepted(task.id, gone)?;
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
            live.unsent.feed(bytes);
        }
        drop(slots);
        self.wake.notify_one();
    }

    /// Ends a seat's pane and comes back only when everything it started is gone.
    fn end_pane(&self, seat_id: i64) {
        let live = self
            .slots()
            .get_mut(&seat_id)
            .and_then(|slot| slot.live.take());
        if let Some(live) = live {
            self.panes.kill_and_wait(&live.pane_id);
        }
    }

    fn facts(&self, seat_id: i64) -> Option<(PaneFacts, bool)> {
        let slots = self.slots();
        let live = slots.get(&seat_id)?.live.as_ref()?;
        let told = live
            .told_at
            .is_some_and(|at| at.elapsed() < live.told_grace);
        let door_full = match &live.door {
            DeliveryDoor::File { path } => path.exists(),
            DeliveryDoor::TypedLine { .. } | DeliveryDoor::Command { .. } => false,
        };
        Some((
            PaneFacts {
                alive: true,
                idle_since_launch: live.idle_seen,
                state: live.state,
                unchanged_for_ms: u64::try_from(live.changed_at.elapsed().as_millis())
                    .unwrap_or(u64::MAX),
                settle_ms: live.settle_ms,
                unsent_input: live.unsent.pending(),
            },
            told || door_full,
        ))
    }

    /// One pass: every seat that has something unread its pane was not told about is told,
    /// started, or left held.
    fn deliver(self: &Arc<Self>) {
        let Ok(owed) = self.board.ledger().seats_owed_a_pointer() else {
            return;
        };
        for seat_id in owed {
            let Ok(Some(seat)) = self.board.ledger().seat(seat_id) else {
                continue;
            };
            match self.facts(seat_id) {
                None => self.start_pane(&seat),
                Some((facts, already_told)) => {
                    if !already_told && may_point(&facts).is_ok() {
                        self.point(seat_id);
                    }
                }
            }
        }
        self.press_enter_again();
    }

    /// A line was typed into a pane and no turn started: the harness took the text and not
    /// the Enter. Enter is pressed again, a few times at most, and only into a pane that may
    /// be told. The line itself is never typed a second time.
    fn press_enter_again(&self) {
        let waiting: Vec<i64> = self
            .slots()
            .iter()
            .filter(|(_, slot)| {
                slot.live.as_ref().is_some_and(|live| {
                    live.told_typed
                        && live.enter_tries < ENTER_TRIES
                        && live.told_at.is_some_and(|at| at.elapsed() >= live.told_grace)
                })
            })
            .map(|(seat_id, _)| *seat_id)
            .collect();
        for seat_id in waiting {
            let unread = self
                .board
                .ledger()
                .unread_for_seat(seat_id)
                .is_ok_and(|unread| !unread.is_empty());
            let may = self
                .facts(seat_id)
                .is_some_and(|(facts, _)| may_point(&facts).is_ok());
            if unread && may {
                self.point(seat_id);
                self.announce(seat_id);
            }
        }
    }

    fn point(&self, seat_id: i64) {
        let Some((pane_id, door, session, in_prompt)) = self
            .slots()
            .get(&seat_id)
            .and_then(|slot| slot.live.as_ref())
            .map(|live| {
                (
                    live.pane_id.clone(),
                    live.door.clone(),
                    live.session.clone(),
                    // Typed, and no turn has started since: the line is still in its prompt.
                    live.told_typed && live.told_at.is_some(),
                )
            })
        else {
            return;
        };
        let was_typed = std::cell::Cell::new(false);
        let typed = |enter_after_ms: u64| {
            let Some(pane) = self.panes.get(&pane_id) else {
                return false;
            };
            was_typed.set(true);
            if in_prompt {
                return pane.write_input(b"\r").is_ok();
            }
            pane.write_input(text::POINTER.as_bytes()).is_ok() && {
                std::thread::sleep(Duration::from_millis(enter_after_ms));
                pane.write_input(b"\r").is_ok()
            }
        };
        let mut grace = POINTER_GRACE;
        let sent = match &door {
            DeliveryDoor::TypedLine { enter_after_ms } => typed(*enter_after_ms),
            DeliveryDoor::Command {
                program,
                args,
                enter_after_ms,
                taken_within_ms,
            } => match session {
                // The harness's own command hands it in; nothing is typed.
                Some(session) => {
                    grace = Duration::from_millis(*taken_within_ms);
                    let filled = args.iter().map(|arg| {
                        arg.replace("{session}", &session)
                            .replace("{line}", text::POINTER)
                    });
                    find_program(&self.cfg.env, program)
                        .and_then(|program| {
                            cf_process::Program::new(program).args(filled).output().ok()
                        })
                        .is_some_and(|ended| ended.success())
                }
                None => typed(*enter_after_ms),
            },
            DeliveryDoor::File { path } => {
                // Whole or not at all: the extension never reads half a line.
                let mut partial = path.clone().into_os_string();
                partial.push(".partial");
                std::fs::write(&partial, text::POINTER).is_ok()
                    && std::fs::rename(&partial, path).is_ok()
            }
        };
        if !sent {
            return;
        }
        if let Some(live) = self
            .slots()
            .get_mut(&seat_id)
            .and_then(|slot| slot.live.as_mut())
        {
            live.told_at = Some(Instant::now());
            live.told_typed = was_typed.get();
            live.told_grace = if live.told_typed { TYPED_GRACE } else { grace };
            if in_prompt {
                live.enter_tries += 1;
            }
        }
        let now = cf_base::time::Clock::now_ms(&SystemClock);
        let _ = self.board.ledger().mark_pointed(seat_id, now);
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
        if !Path::new(&copy.path).exists() {
            let lent_now = worktrees
                .recreate_copy(Path::new(&project.dir), &copy)
                .map_err(|e| format!("its copy could not be made again: {e}"))?;
            // What was lent this time is written down with what was lent before: accept and
            // the diff leave lent files out only if the board knows which they are.
            let before = copy.carried_paths.len();
            for path in lent_now {
                if !copy.carried_paths.contains(&path) {
                    copy.carried_paths.push(path);
                }
            }
            if copy.carried_paths.len() != before {
                ledger
                    .copy_put(task.id, &copy)
                    .map_err(|e| format!("its copy could not be written down: {e}"))?;
            }
        }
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
                slot.live = Some(live);
                drop(slots);
                self.rt.spawn(Arc::clone(self).watch(seat.id, pane));
            }
            Err(why) => slot.start_error = Some(why),
        }
    }

    fn try_start(&self, seat: &Seat) -> Result<(LivePane, Arc<PaneHandle>), String> {
        let ledger = self.board.ledger();
        let project = ledger
            .project(seat.project_id)
            .map_err(|e| e.to_string())?
            .ok_or("its project is gone")?;
        let place = self.place(seat, &project)?;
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
        let spec = harness.launch(&SeatLaunch {
            model: seat.model.as_deref(),
            args: &seat.args,
            cwd: &cwd,
            in_copy: place.in_copy,
            launch_dir: &launch_dir,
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
        let pane_id = self.panes.spawn(config).map_err(|e| e.to_string())?;
        let pane = self.panes.get(&pane_id).ok_or("its pane ended at once")?;
        Ok((
            LivePane {
                pane_id,
                door: spec.door,
                settle_ms: spec.status.settle_ms,
                idle_seen: false,
                state: None,
                changed_at: Instant::now(),
                unsent: UnsentInput::default(),
                told_at: None,
                told_grace: POINTER_GRACE,
                told_typed: false,
                enter_tries: 0,
                session: None,
                briefed: spec.briefed,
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
            self.reported(seat_id, &pane_id, root.state);
        }
        let mut alive = now.alive;
        while alive {
            match events.recv().await {
                Ok(PaneEvent::StatusChanged {
                    root: Some(root), ..
                }) => self.reported(seat_id, &pane_id, root.state),
                Ok(PaneEvent::Exited { .. }) | Err(broadcast::error::RecvError::Closed) => {
                    alive = false;
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let now = pane.snapshot();
                    if let Some(root) = now.root_status {
                        self.reported(seat_id, &pane_id, root.state);
                    }
                    alive = now.alive;
                }
                Ok(_) => {}
            }
        }
        self.pane_ended(seat_id, &pane_id);
    }

    fn reported(&self, seat_id: i64, pane_id: &str, state: ProgramState) {
        let ended;
        {
            let mut slots = self.slots();
            let Some(live) = slots
                .get_mut(&seat_id)
                .and_then(|slot| slot.live.as_mut())
                .filter(|live| live.pane_id == pane_id)
            else {
                return;
            };
            let before = live.state;
            if before != Some(state) {
                live.state = Some(state);
                live.changed_at = Instant::now();
            }
            ended = turn_ended(before, state);
            match state {
                ProgramState::Idle | ProgramState::Done => live.idle_seen = true,
                ProgramState::Working => {
                    live.told_at = None;
                    live.told_typed = false;
                    live.enter_tries = 0;
                }
                ProgramState::Blocked | ProgramState::Error => {}
            }
        }
        if ended {
            // A turn that ended with the task unfinished is nudged, once, by the board's rule.
            let _ = self.board.turn_ended(seat_id);
        }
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
            slot.failed_starts = if live.idle_seen {
                0
            } else {
                slot.failed_starts + 1
            };
            if slot.failed_starts >= START_TRIES {
                slot.start_error = Some(format!(
                    "its harness ended at start {START_TRIES} times in a row"
                ));
            }
            slot.ended_pane = Some(live.pane_id);
        }
        // What that pane was told and never read must be told to the next one.
        let _ = self.board.ledger().forget_pointers(Some(seat_id));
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

    fn seat_view(&self, seat: &Seat) -> Result<SeatView, BoardError> {
        let ledger = self.board.ledger();
        let unread = ledger.unread_for_seat(seat.id)?;
        let owed = unread.iter().any(|m| m.pointed_at_ms.is_none());
        let (pane_id, start_error) = {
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
            )
        };
        let live = pane_id
            .as_deref()
            .and_then(|id| self.panes.get(id))
            .map(|pane| pane.snapshot())
            .filter(|snapshot| snapshot.alive);
        let running = live.is_some();
        let status = live.and_then(|snapshot| snapshot.root_status);
        let not_taken = self.slots().get(&seat.id).is_some_and(|slot| {
            slot.live.as_ref().is_some_and(|live| {
                live.told_typed && live.told_at.is_some() && live.enter_tries >= ENTER_TRIES
            })
        });
        let held = if !owed {
            // Told, and Enter pressed again as often as the board does: nothing started.
            (not_taken && !unread.is_empty()).then(|| {
                format!(
                    "it was told and has not started; see: cf4 screen {}",
                    seat.name
                )
            })
        } else if let Some(why) = start_error {
            Some(why)
        } else {
            match self.facts(seat.id) {
                None => Some(Hold::NoPane.reason().to_owned()),
                Some((_, true)) => None,
                Some((facts, false)) => may_point(&facts).err().map(|h| h.reason().to_owned()),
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
        })
    }

    fn view(&self, project: &Project) -> Result<BoardView, BoardError> {
        let ledger = self.board.ledger();
        let mut seats = Vec::new();
        for seat in ledger.seats(project.id)? {
            seats.push(self.seat_view(&seat)?);
        }
        let mut tasks = Vec::new();
        for task in ledger.tasks(project.id)? {
            tasks.push(self.board.task_view(&task)?);
        }
        Ok(BoardView {
            project: Board::project_view(project),
            seats,
            tasks,
            unread_for_you: u32::try_from(ledger.unread_for_person(project.id)?.len())
                .unwrap_or(u32::MAX),
        })
    }
}

struct Place {
    cwd: PathBuf,
    in_copy: bool,
    git_env: Vec<(String, String)>,
}
