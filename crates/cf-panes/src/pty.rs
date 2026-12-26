use std::ffi::OsString;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use cf_base::env::Env;
use cf_proto::Osc7501Record;
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use thiserror::Error;
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::ring::{ReplayChunk, ScrollbackRing, DEFAULT_RING_CAPACITY};
use crate::terminal_queries::{Osc7501State, ProgramStatusTable, QueryScanner};

#[derive(Debug, Error)]
pub enum PaneError {
    #[error("failed to allocate PTY: {0}")]
    OpenPty(String),
    #[error("failed to spawn process: {0}")]
    Spawn(String),
    #[error("failed to write PTY input: {0}")]
    Write(String),
    #[error("failed to resize PTY: {0}")]
    Resize(String),
    #[error("pane is already closed")]
    Closed,
    /// The folder a pane was to be started in is not one. Never started elsewhere: the
    /// library that opens the terminal would start the program in the person's home folder.
    #[error("{0} is not a folder")]
    NotAFolder(String),
}

#[derive(Debug, Clone)]
pub struct PaneConfig {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: Vec<(String, String)>,
    /// The environment the program starts from, before `env`: the host's own when `None`.
    pub inherit: Option<Vec<(OsString, OsString)>>,
    pub cols: u16,
    pub rows: u16,
    pub ring_capacity: usize,
}

impl PaneConfig {
    pub fn new(program: impl Into<String>, cwd: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: cwd.into(),
            env: Vec::new(),
            inherit: None,
            cols: 120,
            rows: 40,
            ring_capacity: DEFAULT_RING_CAPACITY,
        }
    }

    /// Populates the base inherited environment from an explicit `Env` snapshot (`ARCH-26`).
    #[must_use]
    pub fn with_env(mut self, env: &Env) -> Self {
        self.inherit = Some(env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect());
        self
    }
}

#[derive(Debug, Clone)]
pub enum PaneEvent {
    Output { pane_id: String, seq: u64, bytes: Vec<u8> },
    StatusChanged { pane_id: String, root: Option<Osc7501Record>, subs: Vec<Osc7501Record> },
    Exited { pane_id: String, exit_code: Option<i32> },
}

/// Sequenced pane lifecycle events delivered on a dedicated channel independent of high-volume
/// PTY byte output so `watchers` never miss status transitions under output floods (`ARCH-23`).
#[derive(Debug, Clone)]
pub enum PaneLifecycleEvent {
    StatusChanged { pane_id: String, root: Option<Osc7501Record>, subs: Vec<Osc7501Record> },
    Exited { pane_id: String, exit_code: Option<i32> },
}

#[derive(Debug, Clone, Default)]
pub struct PaneSnapshot {
    pub pane_id: String,
    pub alive: bool,
    pub exit_code: Option<i32>,
    pub cols: u16,
    pub rows: u16,
    pub seq: u64,
    pub root_status: Option<Osc7501Record>,
    pub sub_statuses: Vec<Osc7501Record>,
    pub osc7501_queries_seen: u32,
    pub da1_queries_seen: u32,
    pub dsr_queries_seen: u32,
    /// Whether any status was ever taken here: its program's own, or a fallback the host gave.
    pub status_seen: bool,
    /// When its program first asked whether the terminal takes status reports (OSC 7501).
    pub status_asked_at: Option<Instant>,
    /// The answers to its program's queries that were never written: more waited than are kept,
    /// or the terminal took no more input.
    pub replies_dropped: u32,
}

struct SharedState {
    ring: ScrollbackRing,
    status: ProgramStatusTable,
    native_osc7501_seen: bool,
    alive: bool,
    exit_code: Option<i32>,
    cols: u16,
    rows: u16,
    osc7501_queries_seen: u32,
    da1_queries_seen: u32,
    dsr_queries_seen: u32,
    status_asked_at: Option<Instant>,
    replies_dropped: u32,
}

impl SharedState {
    fn snapshot(&self, pane_id: &str) -> PaneSnapshot {
        let root_status = self.status.root();
        let sub_statuses = self.status.subs();
        PaneSnapshot {
            pane_id: pane_id.to_owned(),
            alive: self.alive,
            exit_code: self.exit_code,
            cols: self.cols,
            rows: self.rows,
            seq: self.ring.seq(),
            // A fallback is never taken back, so its report stands for as long as it is the only kind.
            status_seen: self.native_osc7501_seen || root_status.is_some() || !sub_statuses.is_empty(),
            root_status,
            sub_statuses,
            osc7501_queries_seen: self.osc7501_queries_seen,
            da1_queries_seen: self.da1_queries_seen,
            dsr_queries_seen: self.dsr_queries_seen,
            status_asked_at: self.status_asked_at,
            replies_dropped: self.replies_dropped,
        }
    }
}

/// Queues the answers to one read's queries as one write: in the order asked, with nothing between
/// them, and all or none. A program that gets the answer to its DA1 without the one it asked for
/// before it (OSC 7501) takes the terminal to have no status reports. How many were dropped.
fn queue_replies(replies: &[Vec<u8>], queue: &SyncSender<Replies>) -> u32 {
    let count = u32::try_from(replies.len()).unwrap_or(u32::MAX);
    if count == 0 || queue.try_send(Replies { bytes: replies.concat(), count }).is_ok() {
        return 0;
    }
    count
}

/// The answers to one read's queries.
struct Replies {
    bytes: Vec<u8>,
    count: u32,
}

/// Writes each of `queued` to the program, until nothing more is queued for it. Once one does not
/// go in whole, none after it does: `dropped` is told of it and of each that follows.
fn write_replies(queued: &Receiver<Replies>, writer: &Mutex<Box<dyn Write + Send>>, dropped: impl Fn(u32)) {
    let write = |bytes: &[u8]| writer.lock().is_ok_and(|mut w| w.write_all(bytes).and_then(|()| w.flush()).is_ok());
    let mut goes_in = true;
    for replies in queued {
        goes_in = goes_in && write(&replies.bytes);
        if !goes_in {
            dropped(replies.count);
        }
    }
}

/// A program that was started in its terminal, for the thread that reads what it writes.
struct Started {
    reader: Box<dyn Read + Send>,
    program: Option<cf_process::tree::Root>,
    program_ended: crate::ending::ProgramEnded,
}

/// A thread of the terminal `pane_id`, named for what it `does`.
fn terminal_thread(does: &str, pane_id: &str) -> thread::Builder {
    let thread = thread::Builder::new().name(format!("cf-pty-{does}-{}", &pane_id[..8]));
    #[cfg(all(test, unix))]
    let thread = tests::or_one_that_cannot_start(does, thread);
    thread
}

/// What is known of the end of everything a pane's program started.
enum TreeEnd {
    /// The pane has not been closed.
    NotAsked,
    Ending(thread::JoinHandle<bool>),
    /// Over: `true` when nothing is left, `false` when something is or that cannot be told.
    Ended(bool),
}

pub struct PaneHandle {
    pane_id: String,
    state: Arc<Mutex<SharedState>>,
    master: Arc<Mutex<Box<dyn MasterPty + Send>>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    killer: Arc<Mutex<Option<Box<dyn portable_pty::ChildKiller + Send + Sync>>>>,
    /// The program's process, for ending everything it started when the pane is closed.
    /// The pane's own program as the system knows it: its number, when it started and its
    /// terminal. A number the system has since given away is never signalled.
    child: Option<cf_process::tree::Root>,
    /// Whether everything the program started is gone, once the pane has been closed.
    tree_end: Mutex<TreeEnd>,
    attached_clients: Arc<AtomicUsize>,
    closed: Arc<AtomicBool>,
    /// Packed `(cols << 16) | rows` synced lock-free into the reader thread's `vt100::Parser` (`ARCH-26`).
    size_packed: Arc<std::sync::atomic::AtomicU32>,
    events: broadcast::Sender<PaneEvent>,
    lifecycle_events: broadcast::Sender<PaneLifecycleEvent>,
}

impl PaneHandle {
    pub fn spawn(config: PaneConfig) -> Result<Self, PaneError> {
        // Where it was told, or not at all: given a folder that is not one, the library
        // below starts the program in the person's home folder and says nothing.
        if !std::path::Path::new(&config.cwd).is_dir() {
            return Err(PaneError::NotAFolder(config.cwd));
        }
        let pty_system = native_pty_system();
        let size = PtySize { rows: config.rows.max(4), cols: config.cols.max(20), pixel_width: 0, pixel_height: 0 };
        let mut cmd = CommandBuilder::new(&config.program);
        cmd.args(&config.args);
        cmd.cwd(&config.cwd);
        // As a shell would: the program is told the folder it is started in. Left as the
        // host's own, PWD names wherever the host was started, and a program that goes by it
        // (`agy` does) takes that for its folder.
        // What the program inherits: the host's environment (or the one it was given), with
        // nothing of a harness session the host was itself started from.
        cmd.env_clear();
        // Zero implicit `Env::from_process()` fallback: callers explicitly pass `inherit` /
        // `with_env(&env)` so ambient process secrets or session vars never leak (`ARCH-26`).
        let base: Vec<(OsString, OsString)> = config.inherit.unwrap_or_default();
        for (name, value) in base {
            if !crate::session_variables::is_session_variable(&name) {
                cmd.env(name, value);
            }
        }
        cmd.env("PWD", &config.cwd);
        cmd.env("TERM", "xterm-256color");
        // Strip inherited ConsensFlow 3 env vars so v4 panes never leak into a v3 board.
        for v3_key in ["CONSENSFLOW_URL", "CONSENSFLOW_TOKEN", "CONSENSFLOW_HOME", "CONSENSFLOW_CF"] {
            cmd.env_remove(v3_key);
        }
        for (k, v) in &config.env {
            cmd.env(k, v);
        }

        let pane_id = Uuid::new_v4().to_string();
        let state = Arc::new(Mutex::new(SharedState {
            ring: ScrollbackRing::new(config.ring_capacity),
            status: ProgramStatusTable::default(),
            native_osc7501_seen: false,
            alive: true,
            exit_code: None,
            cols: size.cols,
            rows: size.rows,
            osc7501_queries_seen: 0,
            da1_queries_seen: 0,
            dsr_queries_seen: 0,
            status_asked_at: None,
            replies_dropped: 0,
        }));
        let initial_packed = (u32::from(size.cols) << 16) | u32::from(size.rows);
        let size_packed = Arc::new(std::sync::atomic::AtomicU32::new(initial_packed));
        let (events, _) = broadcast::channel(512);
        let (lifecycle_events, _) = broadcast::channel(256);

        // Its two threads are there before its program is: where one cannot be started, there is no
        // program to end and collect. Each is handed what it works on once the program runs, and is
        // over where none does.
        let (writer_tx, writer_rx) = std::sync::mpsc::channel::<Arc<Mutex<Box<dyn Write + Send>>>>();
        let (started_tx, started_rx) = std::sync::mpsc::channel::<Started>();

        // Dedicated bounded PTY reply writer channel so the stdout reader thread never blocks
        // writing terminal query replies (DA1/DA2/DSR/OSC 7501) back to PTY stdin (`ARCH-26`).
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(64);
        let reply_state = Arc::clone(&state);
        terminal_thread("reply", &pane_id)
            .spawn(move || {
                let Ok(writer) = writer_rx.recv() else { return };
                write_replies(&reply_rx, &writer, |count| {
                    if let Ok(mut guard) = reply_state.lock() {
                        guard.replies_dropped = guard.replies_dropped.saturating_add(count);
                    }
                });
            })
            .map_err(|e| PaneError::Spawn(e.to_string()))?;

        let reader_state = Arc::clone(&state);
        let reader_size = Arc::clone(&size_packed);
        let reader_events = events.clone();
        let reader_lifecycle = lifecycle_events.clone();
        let reader_pane_id = pane_id.clone();
        terminal_thread("read", &pane_id)
            .spawn(move || {
                let Ok(Started { mut reader, program, program_ended }) = started_rx.recv() else { return };
                let mut scanner = QueryScanner::new();
                let mut vt = vt100::Parser::new(size.rows, size.cols, 0);
                let mut cur_packed = initial_packed;
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let latest_packed = reader_size.load(Ordering::Relaxed);
                            if latest_packed != cur_packed {
                                cur_packed = latest_packed;
                                let cols = (cur_packed >> 16) as u16;
                                let rows = (cur_packed & 0xffff) as u16;
                                vt.set_size(rows.max(4), cols.max(20));
                            }
                            let chunk = &buf[..n];
                            let mut vt_pos = 0usize;
                            let scan = scanner.feed_with_cursor(chunk, |offset| {
                                if offset >= vt_pos {
                                    vt.process(&chunk[vt_pos..=offset]);
                                    vt_pos = offset + 1;
                                }
                                let (r, c) = vt.screen().cursor_position();
                                (r.saturating_add(1), c.saturating_add(1))
                            });
                            if vt_pos < chunk.len() {
                                vt.process(&chunk[vt_pos..]);
                            }

                            #[cfg(feature = "fault-inject")]
                            let scan = crate::fault::with_answers_lost(scan);
                            // The host answers the terminal's queries (DA1, cursor position,
                            // colours, the OSC 7501 probe) itself, window or not: a window that is
                            // hidden, throttled or behind never leaves the program waiting, and
                            // answers none.
                            let dropped = queue_replies(&scan.replies, &reply_tx);

                            let (seq, status_events) = {
                                let Ok(mut guard) = reader_state.lock() else {
                                    break;
                                };
                                guard.replies_dropped = guard.replies_dropped.saturating_add(dropped);
                                if scan.osc7501_queries_seen > 0 {
                                    guard.status_asked_at.get_or_insert_with(Instant::now);
                                }
                                guard.osc7501_queries_seen += scan.osc7501_queries_seen;
                                guard.da1_queries_seen += scan.da1_queries_seen;
                                guard.dsr_queries_seen += scan.dsr_queries_seen;
                                let seq = guard.ring.push(chunk);
                                let mut emitted = Vec::new();
                                for upd in scan.status_updates {
                                    // Its first report is news also where it changes nothing: that
                                    // the program reports at all.
                                    let first = !std::mem::replace(&mut guard.native_osc7501_seen, true);
                                    if guard.status.apply(upd) || first {
                                        emitted.push((guard.status.root(), guard.status.subs()));
                                    }
                                }
                                (seq, emitted)
                            };

                            let _ = reader_events.send(PaneEvent::Output {
                                pane_id: reader_pane_id.clone(),
                                seq,
                                bytes: chunk.to_vec(),
                            });
                            for (root, subs) in status_events {
                                let _ = reader_lifecycle.send(PaneLifecycleEvent::StatusChanged {
                                    pane_id: reader_pane_id.clone(),
                                    root: root.clone(),
                                    subs: subs.clone(),
                                });
                                let _ = reader_events.send(PaneEvent::StatusChanged {
                                    pane_id: reader_pane_id.clone(),
                                    root,
                                    subs,
                                });
                            }
                        }
                        Err(_) => break,
                    }
                }

                let exit_code = program_ended();
                if let Some(ref root) = program {
                    cf_process::tree::forget_terminal(root);
                }
                if let Ok(mut guard) = reader_state.lock() {
                    guard.alive = false;
                    guard.exit_code = exit_code;
                }
                let _ =
                    reader_lifecycle.send(PaneLifecycleEvent::Exited { pane_id: reader_pane_id.clone(), exit_code });
                let _ = reader_events.send(PaneEvent::Exited { pane_id: reader_pane_id, exit_code });
            })
            .map_err(|e| PaneError::Spawn(e.to_string()))?;

        // The terminal is opened and its program started under cf-process's lock, like every
        // other process start. The program comes last: nothing after it can fail.
        let (master, reader, writer, child) = cf_process::while_starting(|| {
            let pair = pty_system.openpty(size).map_err(|e| PaneError::OpenPty(e.to_string()))?;
            let reader = pair.master.try_clone_reader().map_err(|e| PaneError::OpenPty(e.to_string()))?;
            let writer = pair.master.take_writer().map_err(|e| PaneError::OpenPty(e.to_string()))?;
            let child = pair.slave.spawn_command(cmd);
            // Closed before the writer is, whose last words nobody would read where no program
            // started: macOS holds the closing of a terminal up for those.
            drop(pair.slave);
            let child = child.map_err(|e| PaneError::Spawn(e.to_string()))?;
            Ok::<_, PaneError>((pair.master, reader, writer, child))
        })?;

        let killer = child.clone_killer();
        let child_pid = child.process_id();
        // What the program is, written down before anything here can collect it: a program
        // that ends at once (a launcher that starts the real one and is done) is still
        // known, and so is what it started.
        let program = child_pid.and_then(cf_process::tree::known_session_leader);
        let master = Arc::new(Mutex::new(master));
        let writer = Arc::new(Mutex::new(writer));
        // How the end of the program is waited for, once the terminal has ended.
        let program_ended = crate::ending::program_end(child, &master);
        let _ = writer_tx.send(Arc::clone(&writer));
        let _ = started_tx.send(Started { reader, program: program.clone(), program_ended });

        Ok(Self {
            pane_id,
            state,
            master,
            writer,
            killer: Arc::new(Mutex::new(Some(killer))),
            child: program,
            tree_end: Mutex::new(TreeEnd::NotAsked),
            attached_clients: Arc::new(AtomicUsize::new(0)),
            closed: Arc::new(AtomicBool::new(false)),
            size_packed,
            events,
            lifecycle_events,
        })
    }

    pub fn pane_id(&self) -> &str {
        &self.pane_id
    }

    /// The pane's own program, as the system knows it: its number and when it started.
    pub fn program(&self) -> Option<cf_process::tree::Root> {
        self.child.clone()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<PaneEvent> {
        self.events.subscribe()
    }

    /// Subscribes only to sequenced lifecycle transitions (`StatusChanged`, `Exited`), never
    /// sharing queue capacity with high-volume PTY byte output (`ARCH-23`).
    pub fn subscribe_lifecycle(&self) -> broadcast::Receiver<PaneLifecycleEvent> {
        self.lifecycle_events.subscribe()
    }

    pub fn inc_attached(&self) {
        self.attached_clients.fetch_add(1, Ordering::AcqRel);
    }

    pub fn dec_attached(&self) {
        let mut cur = self.attached_clients.load(Ordering::Acquire);
        loop {
            let next = cur.saturating_sub(1);
            match self.attached_clients.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }

    /// Whether the pane's program has emitted at least one native OSC 7501 status update.
    pub fn has_native_status(&self) -> bool {
        self.state.lock().map(|guard| guard.native_osc7501_seen).unwrap_or(false)
    }

    /// Monotonic counter incremented whenever root enters `Idle`/`Done`/`Error` (or clears),
    /// preserved across back-to-back `Done` -> `Working` batches in one PTY read (`T-1825`).
    pub fn prompt_epoch(&self) -> u64 {
        self.state.lock().map(|guard| guard.status.prompt_epoch()).unwrap_or(0)
    }

    /// Applies a structured fallback lifecycle status (e.g. tailed from Muse Code's `session.jsonl`
    /// on Windows where upstream Muse omits the OSC 7501 startup probe). Returns `false` once the
    /// pane has exited or emitted any native OSC 7501 status, so native OSC 7501 always wins.
    pub fn inject_fallback_status(&self, record: Osc7501Record) -> bool {
        let emitted = {
            let Ok(mut guard) = self.state.lock() else {
                return false;
            };
            if !guard.alive || guard.native_osc7501_seen {
                return false;
            }
            guard.status.apply(Osc7501State::Record(record)).then(|| (guard.status.root(), guard.status.subs()))
        };
        if let Some((root, subs)) = emitted {
            let _ = self.lifecycle_events.send(PaneLifecycleEvent::StatusChanged {
                pane_id: self.pane_id.clone(),
                root: root.clone(),
                subs: subs.clone(),
            });
            let _ = self.events.send(PaneEvent::StatusChanged { pane_id: self.pane_id.clone(), root, subs });
        }
        true
    }

    pub fn snapshot(&self) -> PaneSnapshot {
        match self.state.lock() {
            Ok(guard) => guard.snapshot(&self.pane_id),
            Err(_) => self.lost_snapshot(),
        }
    }

    /// What is said of a pane whose state a panic left unreadable: over, with nothing known of it.
    fn lost_snapshot(&self) -> PaneSnapshot {
        PaneSnapshot { pane_id: self.pane_id.clone(), ..PaneSnapshot::default() }
    }

    pub fn replay_since(&self, since_seq: Option<u64>) -> ReplayChunk {
        match self.state.lock() {
            Ok(guard) => guard.ring.replay_since(since_seq),
            Err(_) => ReplayChunk { bytes: Vec::new(), seq: 0, truncated: false },
        }
    }

    /// Reads both the pane snapshot and scrollback replay under a single state lock so
    /// `snapshot.seq == replay.seq` atomically and live chunks cannot slip between them.
    pub fn attach_snapshot(&self, since_seq: Option<u64>) -> (PaneSnapshot, ReplayChunk) {
        match self.state.lock() {
            Ok(guard) => {
                let replay = guard.ring.replay_since(since_seq);
                (PaneSnapshot { seq: replay.seq, ..guard.snapshot(&self.pane_id) }, replay)
            }
            Err(_) => (self.lost_snapshot(), ReplayChunk { bytes: Vec::new(), seq: 0, truncated: false }),
        }
    }

    pub fn write_input(&self, data: &[u8]) -> Result<(), PaneError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(PaneError::Closed);
        }
        let mut w = self.writer.lock().map_err(|_| PaneError::Write("writer lock poisoned".to_owned()))?;
        w.write_all(data).map_err(|e| PaneError::Write(e.to_string()))?;
        w.flush().map_err(|e| PaneError::Write(e.to_string()))?;
        Ok(())
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), PaneError> {
        let cols = cols.max(20);
        let rows = rows.max(4);
        let m = self.master.lock().map_err(|_| PaneError::Resize("master lock poisoned".to_owned()))?;
        m.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .map_err(|e| PaneError::Resize(e.to_string()))?;
        if let Ok(mut guard) = self.state.lock() {
            guard.cols = cols;
            guard.rows = rows;
        }
        self.size_packed.store((u32::from(cols) << 16) | u32::from(rows), Ordering::Relaxed);
        Ok(())
    }

    /// Closes the pane: its program is ended, and so is everything that program started. A
    /// pane whose program has ended by itself is closed the same way: what that program left
    /// running is ended.
    pub fn kill(&self) {
        // Held from the first look to the answer being in its place: whoever closes the pane
        // a moment later, and then waits for its end, waits here and is told the same.
        let mut slot = self.tree_end.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        // The tree is read while the program still lives; once it is gone, only what it left
        // in its own group can still be found.
        *slot = match self.child.as_ref() {
            Some(program) => match cf_process::tree::end(program) {
                cf_process::tree::Ending::Nothing => TreeEnd::Ended(true),
                cf_process::tree::Ending::Under(done) => TreeEnd::Ending(done),
                cf_process::tree::Ending::Unknown => TreeEnd::Ended(false),
            },
            // The system could not say which process the program was: nothing can be looked
            // for under it.
            None => TreeEnd::Ended(false),
        };
        let need_fallback_killer = self.child.is_none() || matches!(*slot, TreeEnd::Ended(false));
        drop(slot);
        // Only invoke portable-pty's immediate SIGKILL fallback when `cf_process::tree::end`
        // could not take over graceful SIGTERM -> grace -> SIGKILL termination (`ARCH-26`).
        if need_fallback_killer {
            let still_ours = self.state.lock().is_ok_and(|state| state.alive);
            if let Ok(mut guard) = self.killer.lock() {
                if let Some(mut killer) = guard.take() {
                    if still_ours {
                        let _ = killer.kill();
                    }
                }
            }
        }
    }

    /// Waits until everything a closed pane's program started is gone, and says whether it
    /// is. `false` when something is still running, when that cannot be told, and for a pane
    /// that was not closed.
    pub fn wait_ended(&self) -> bool {
        let mut slot = self.tree_end.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // Whoever else asks meanwhile waits here, and is given the same answer.
        let ended = match std::mem::replace(&mut *slot, TreeEnd::Ended(false)) {
            TreeEnd::NotAsked => {
                *slot = TreeEnd::NotAsked;
                return false;
            }
            TreeEnd::Ending(done) => done.join().unwrap_or(false),
            TreeEnd::Ended(ended) => ended,
        };
        *slot = TreeEnd::Ended(ended);
        ended
    }
}

impl Drop for PaneHandle {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::cell::Cell;
    use std::time::Duration;

    use cf_proto::ProgramState;

    use super::*;

    fn test_env() -> Env {
        Env::from_pairs([("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")])
    }

    fn sh_cfg(cwd: impl Into<String>) -> PaneConfig {
        PaneConfig::new("/bin/sh", cwd).with_env(&test_env())
    }

    /// A host started from inside a harness's own session (an agent's shell, a test run) hands
    /// its terminals nothing of that session: a Claude Code given the parent's
    /// `CLAUDE_CODE_CHILD_SESSION` saves no transcript, so its conversation is not taken up
    /// again (seen live, 2026-12-02). Its configuration goes through.
    #[tokio::test]
    async fn a_terminal_inherits_nothing_of_a_harness_session_the_host_was_started_from() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = PaneConfig::new("/bin/sh", tmp.path().to_string_lossy().to_string());
        cfg.args = vec!["-c".to_owned(), "env; printf 'ENV_DONE\n'".to_owned()];
        let mut base: Vec<(OsString, OsString)> = Env::from_process()
            .iter()
            .filter(|(name, _)| *name == "PATH" || *name == "HOME")
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        for (name, value) in [
            ("CLAUDECODE", "1"),
            ("CLAUDE_CODE_CHILD_SESSION", "1"),
            ("CLAUDE_CODE_SESSION_ID", "the-parents"),
            ("CLAUDE_CODE_MESSAGING_TOKEN", "the-parents"),
            ("CODEX_THREAD_ID", "the-parents"),
            ("PI_SESSION_ID", "the-parents"),
            ("MUSE_SESSION_ID", "the-parents"),
            ("CHISEL_SESSION_DB", "/the/parents"),
            ("CLAUDE_CONFIG_DIR", "/kept/config"),
            ("CODEX_HOME", "/kept/codex"),
        ] {
            base.push((name.into(), value.into()));
        }
        cfg.inherit = Some(base);
        let pane = PaneHandle::spawn(cfg).unwrap();
        let exited = ended_within(&pane, Duration::from_secs(5)).await;
        let text = String::from_utf8_lossy(&pane.replay_since(None).bytes).into_owned();
        assert!(exited && text.contains("ENV_DONE"), "{text:?}");
        assert!(
            !text.contains("the-parents") && !text.contains("/the/parents") && !text.contains("CLAUDECODE="),
            "{text:?}"
        );
        assert!(!text.contains("CLAUDE_CODE_CHILD_SESSION"), "{text:?}");
        assert!(text.contains("CLAUDE_CONFIG_DIR=/kept/config") && text.contains("CODEX_HOME=/kept/codex"), "{text:?}");
    }

    /// Asks whether the terminal takes status reports and then for its DA1, as Claude Code does,
    /// and reports only where the answers come in that order.
    const PROBE: &str = r#"
stty -echo raw
printf '\033]7501;?\007\033[c'
# Exact reply length: 79 bytes (OSC 7501 rev 0.4 BEL) + 7 bytes (DA1) = 86 bytes
reply=$(dd bs=1 count=86 2>/dev/null || true)
case "$reply" in
  *"7501;?:states="*"[?62;c"*)
    printf '\033]7501;state=working:app=probe-test\007'
    printf 'PROBE_ORDER_OK\n'
    printf '\033]7501;state=idle:app=probe-test\007'
    ;;
  *)
    printf 'PROBE_ORDER_BAD:%s\n' "$reply"
    ;;
esac
"#;

    #[tokio::test]
    async fn answers_osc7501_probe_before_da1_on_real_pty_and_records_status() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = sh_cfg(tmp.path().to_string_lossy().to_string());
        cfg.args = vec!["-c".to_owned(), PROBE.to_owned()];

        let pane = PaneHandle::spawn(cfg).unwrap();
        let exited = ended_within(&pane, Duration::from_secs(5)).await;

        let replay = pane.replay_since(None);
        let text = String::from_utf8_lossy(&replay.bytes);
        assert!(exited, "child did not exit; output={text:?}");
        assert!(text.contains("PROBE_ORDER_OK"), "unexpected output: {text:?}");
        // Both reports went by, in their order, and the last one is what the pane holds.
        let working = text.find("7501;state=working").expect("the working report");
        let idle = text.find("7501;state=idle").expect("the idle report");
        assert!(working < idle, "{text:?}");
        let snap = pane.snapshot();
        assert_eq!(snap.osc7501_queries_seen, 1);
        assert_eq!(snap.da1_queries_seen, 1);
        assert_eq!(snap.root_status.unwrap().state, ProgramState::Idle);
        assert!(snap.status_seen && snap.status_asked_at.is_some());
        assert_eq!(snap.replies_dropped, 0);
    }

    /// As many terminals as a host starts at once when it is opened again: each is answered well
    /// within the 2 s Claude Code waits, in the order it asked.
    #[tokio::test]
    async fn twenty_terminals_started_together_are_each_answered_within_two_seconds() {
        const ANSWERED_WITHIN: Duration = Duration::from_secs(2);
        let tmp = tempfile::tempdir().unwrap();
        let mut waiting: Vec<PaneHandle> = (0..20)
            .map(|_| {
                let mut cfg = sh_cfg(tmp.path().to_string_lossy());
                cfg.args = vec!["-c".to_owned(), PROBE.to_owned()];
                PaneHandle::spawn(cfg).unwrap()
            })
            .collect();
        let deadline = Instant::now() + Duration::from_secs(30);
        while !waiting.is_empty() {
            waiting.retain(|pane| {
                let snap = pane.snapshot();
                let said = || String::from_utf8_lossy(&pane.replay_since(None).bytes).into_owned();
                let late = snap.status_asked_at.is_some_and(|asked| asked.elapsed() > ANSWERED_WITHIN);
                // It reports only once it has read both answers, in their order.
                assert!(snap.status_seen || (snap.alive && !late), "not answered in time: {snap:?} {:?}", said());
                assert_eq!(snap.replies_dropped, 0);
                !snap.status_seen
            });
            assert!(Instant::now() < deadline, "{} terminals never asked", waiting.len());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn when_a_program_first_asked_for_status_reports_is_kept_as_it_asks_again() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = sh_cfg(tmp.path().to_string_lossy());
        cfg.args = vec![
            "-c".to_owned(),
            r"stty -echo; read -r _; printf '\033]7501;?\007'; read -r _; printf '\033]7501;?\007'; read -r _"
                .to_owned(),
        ];
        let pane = PaneHandle::spawn(cfg).unwrap();
        let asked = |times: u32| {
            let pane = &pane;
            async move {
                let deadline = Instant::now() + Duration::from_secs(5);
                while pane.snapshot().osc7501_queries_seen < times {
                    assert!(Instant::now() < deadline, "it did not ask {times} times");
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                pane.snapshot().status_asked_at
            }
        };
        assert_eq!(asked(0).await, None);
        pane.write_input(b"go\n").unwrap();
        let first = asked(1).await;
        assert!(first.is_some());
        pane.write_input(b"go\n").unwrap();
        assert_eq!(asked(2).await, first);
        // It asked, and has reported nothing.
        assert!(!pane.snapshot().status_seen);
        pane.kill();
    }

    #[test]
    fn answers_of_one_read_are_queued_whole_in_the_order_asked_or_counted_as_dropped() {
        let scan = QueryScanner::new().feed(b"\x1b]7501;?\x07\x1b[c\x1b[6n");
        let (queue, queued) = std::sync::mpsc::sync_channel(1);
        assert_eq!(queue_replies(&[], &queue), 0);
        assert_eq!(queue_replies(&scan.replies, &queue), 0);
        // Full: none of the three goes in, so no answer to DA1 goes without the one before it.
        assert_eq!(queue_replies(&scan.replies, &queue), 3);
        let status = format!("\x1b]7501;{}\x07", crate::OSC_7501_QUERY_REPLY_BODY);
        let replies = queued.recv().unwrap();
        assert_eq!((replies.bytes, replies.count), (format!("{status}\x1b[?62;c\x1b[1;1R").into_bytes(), 3));
        assert!(queued.try_recv().is_err());
        // Closed: the terminal took no more input.
        drop(queued);
        assert_eq!(queue_replies(&scan.replies, &queue), 3);
    }

    /// Once an answer does not go in whole, it and every one queued after it count as dropped, and
    /// none of those is written: an answer to DA1 may not go in without the one before it.
    #[test]
    fn answers_queued_behind_one_that_does_not_go_in_are_counted_and_not_written() {
        /// Takes `takes` writes, then fails one, and would take the ones after it.
        struct Fails {
            takes: usize,
            written: Arc<Mutex<Vec<Vec<u8>>>>,
        }
        impl Write for Fails {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                let mut written = self.written.lock().unwrap();
                written.push(bytes.to_vec());
                if written.len() == self.takes + 1 {
                    return Err(std::io::ErrorKind::BrokenPipe.into());
                }
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let written = Arc::new(Mutex::new(Vec::new()));
        let writer: Mutex<Box<dyn Write + Send>> =
            Mutex::new(Box::new(Fails { takes: 1, written: Arc::clone(&written) }));
        let (queue, queued) = std::sync::mpsc::sync_channel(8);
        for (bytes, count) in [(b"a", 1), (b"b", 2), (b"c", 3), (b"d", 1)] {
            queue.send(Replies { bytes: bytes.to_vec(), count }).unwrap();
        }
        drop(queue);
        let dropped = std::cell::Cell::new(0);
        write_replies(&queued, &writer, |count| dropped.set(dropped.get() + count));
        assert_eq!(dropped.get(), 2 + 3 + 1);
        assert_eq!(*written.lock().unwrap(), [b"a", b"b"]);
    }

    #[tokio::test]
    async fn answers_a_program_never_takes_are_counted_and_hold_up_nothing_it_says() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = sh_cfg(tmp.path().to_string_lossy());
        // It asks on and on, and reads none of the answers.
        cfg.args = vec!["-c".to_owned(), r"stty -echo raw; while :; do printf '\033[c'; done".to_owned()];
        let pane = PaneHandle::spawn(cfg).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while pane.snapshot().replies_dropped == 0 {
            assert!(Instant::now() < deadline, "nothing was dropped: {:?}", pane.snapshot());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let read = pane.snapshot().seq;
        while pane.snapshot().seq == read {
            assert!(Instant::now() < deadline, "its output is no longer read");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        pane.kill();
    }

    #[tokio::test]
    async fn each_report_reaches_whoever_listens_as_it_is_made() {
        // The program reports only once it is told to, so that the listener is there first.
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = sh_cfg(tmp.path().to_string_lossy().to_string());
        cfg.args = vec![
            "-c".to_owned(),
            r#"
stty -echo
IFS= read -r go
printf '\033]7501;state=working:app=probe-test\007'
printf '\033]7501;state=done:app=probe-test\007'
IFS= read -r go
"#
            .to_owned(),
        ];
        let pane = PaneHandle::spawn(cfg).unwrap();
        let mut rx = pane.subscribe();
        pane.write_input(b"go\n").unwrap();

        let mut seen = Vec::new();
        let deadline = tokio::time::sleep(Duration::from_secs(5));
        tokio::pin!(deadline);
        while seen.len() < 2 {
            tokio::select! {
                _ = &mut deadline => break,
                evt = rx.recv() => {
                    if let Ok(PaneEvent::StatusChanged { root: Some(root), .. }) = evt {
                        seen.push(root.state);
                    }
                }
            }
        }
        pane.kill();
        assert_eq!(seen, [ProgramState::Working, ProgramState::Done]);
    }

    /// Whether the pane's program ended within the time. The pane itself is asked, not its
    /// events: a short program can end before anyone has begun to listen, and an event that
    /// was sent to nobody is never seen.
    /// The library that opens the terminal starts a program in the person's home folder when
    /// the folder it was given is not one. A pane is started where it was told, or not at all.
    #[tokio::test]
    async fn is_started_in_the_folder_it_was_given_or_not_at_all() {
        let tmp = tempfile::tempdir().unwrap();
        let a_file = tmp.path().join("a-file");
        std::fs::write(&a_file, "in the way").unwrap();
        let nothing = tmp.path().join("gone");
        for not_a_folder in [&a_file, &nothing] {
            let mut cfg = PaneConfig::new("/bin/sh", not_a_folder.to_string_lossy().to_string());
            cfg.args = vec!["-c".to_owned(), "pwd".to_owned()];
            match PaneHandle::spawn(cfg) {
                Err(PaneError::NotAFolder(named)) => {
                    assert_eq!(named, not_a_folder.to_string_lossy());
                }
                Err(other) => panic!("{other}"),
                Ok(pane) => {
                    ended_within(&pane, Duration::from_secs(5)).await;
                    let said = pane.replay_since(None);
                    panic!("it was started in {}", String::from_utf8_lossy(&said.bytes).trim());
                }
            }
        }
    }

    thread_local! {
        /// What the thread does that cannot be started for a terminal opened on this one.
        static CANNOT_START: Cell<Option<&'static str>> = const { Cell::new(None) };
    }

    /// `thread`, or where the test says so, one with more stack than there is address space. It is
    /// tried a moment later: a program started before it would be well under way by then.
    pub(super) fn or_one_that_cannot_start(does: &str, thread: thread::Builder) -> thread::Builder {
        if CANNOT_START.get() != Some(does) {
            return thread;
        }
        thread::sleep(Duration::from_millis(300));
        thread.stack_size(1 << 60)
    }

    /// A terminal one of whose threads cannot be started has no program: nobody would read it, end
    /// it or collect it. On macOS one killed with its output unread is not over until its terminal is
    /// closed, and waiting for it with the terminal open never ends.
    #[test]
    fn no_program_is_started_where_a_thread_of_its_terminal_cannot_be() {
        for says in ["echo said;", ""] {
            for cannot_start in [None, Some("reply"), Some("read")] {
                let why = format!("{cannot_start:?} cannot start, it says {says:?}");
                let tmp = tempfile::tempdir().unwrap();
                let mut cfg = sh_cfg(tmp.path().to_string_lossy());
                cfg.args = vec!["-c".to_owned(), format!("{says} echo $$ > began; exec sleep 30")];
                let (tx, rx) = std::sync::mpsc::channel();
                thread::spawn(move || {
                    CANNOT_START.set(cannot_start);
                    let _ = tx.send(PaneHandle::spawn(cfg));
                });
                let spawned = rx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| panic!("it hangs: {why}"));
                let began = tmp.path().join("began");
                match spawned {
                    Ok(_pane) => {
                        assert_eq!(cannot_start, None);
                        let deadline = Instant::now() + Duration::from_secs(5);
                        while !began.exists() {
                            assert!(Instant::now() < deadline, "it never began: {why}");
                            thread::sleep(Duration::from_millis(10));
                        }
                    }
                    Err(PaneError::Spawn(_)) => assert!(cannot_start.is_some() && !began.exists(), "{why}"),
                    Err(other) => panic!("{other}: {why}"),
                }
            }
        }
    }

    /// Every other start waits for the one under way, so one that fails is over at once.
    #[test]
    fn a_program_that_is_not_there_is_said_not_to_be_at_once() {
        let tmp = tempfile::tempdir().unwrap();
        let began = Instant::now();
        for _ in 0..5 {
            let cfg = PaneConfig::new("/no/such/program", tmp.path().to_string_lossy()).with_env(&test_env());
            assert!(matches!(PaneHandle::spawn(cfg), Err(PaneError::Spawn(_))));
        }
        assert!(began.elapsed() < Duration::from_secs(1), "{:?}", began.elapsed());
    }

    async fn ended_within(pane: &PaneHandle, limit: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + limit;
        while pane.snapshot().alive {
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        true
    }

    /// Whether a process is still there.
    fn alive(pid: &str) -> bool {
        cf_process::Program::new("kill").args(["-0", pid]).output().is_ok_and(|done| done.success())
    }

    #[tokio::test]
    async fn a_pane_is_told_its_own_folder_and_not_the_one_its_host_was_started_in() {
        // `agy` takes PWD for the folder it is in, and compares the folder it was told to
        // trust with that. The host's own PWD names wherever the host was started.
        let tmp = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(tmp.path()).unwrap();
        let cfg = PaneConfig::new("/usr/bin/env", dir.to_string_lossy());
        let pane = PaneHandle::spawn(cfg).unwrap();
        // What the program printed is read a moment after it ends, not at the same instant.
        let mut printed = String::new();
        for _ in 0..100 {
            printed = String::from_utf8_lossy(&pane.replay_since(None).bytes).into_owned();
            if !pane.snapshot().alive && printed.contains("PWD=") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let pwd: Vec<&str> = printed.lines().filter_map(|line| line.trim_end().strip_prefix("PWD=")).collect();
        // Only this one variable is shown when it fails: the rest is the runner's own.
        assert_eq!(pwd, [dir.to_string_lossy()]);
    }

    #[tokio::test]
    async fn closing_a_pane_ends_every_process_the_agent_started() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().to_string();
        let mut cfg = sh_cfg(dir);
        // What an agent leaves running: a command that ignores the terminal going away, one
        // its shell tool started in a process group of its own, and one that ignores a
        // polite request to end.
        cfg.args = vec![
            "-c".to_owned(),
            r#"
sh -c 'trap "" HUP; echo $$ > ignores-hangup.pid; exec sleep 300' &
set -m
sh -c 'trap "" HUP; echo $$ > own-group.pid; exec sleep 300' &
set +m
sh -c 'trap "" HUP TERM; echo $$ > ignores-term.pid; while :; do sleep 1; done' &
echo $$ > agent.pid
wait
"#
            .to_owned(),
        ];
        let pane = PaneHandle::spawn(cfg).unwrap();
        let names = ["agent", "ignores-hangup", "own-group", "ignores-term"];
        let mut pids = Vec::new();
        for name in names {
            let file = tmp.path().join(format!("{name}.pid"));
            let mut pid = String::new();
            for _ in 0..100 {
                pid = std::fs::read_to_string(&file).unwrap_or_default().trim().to_owned();
                if !pid.is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert!(alive(&pid), "{name} never started");
            pids.push((name, pid));
        }

        pane.kill();

        let mut left = pids.clone();
        for _ in 0..80 {
            left.retain(|(_, pid)| alive(pid));
            if left.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // Whatever the outcome, nothing this test started is left behind.
        for (_, pid) in &left {
            let _ = cf_process::Program::new("kill").args(["-KILL", pid]).output();
        }
        assert!(left.is_empty(), "still running after the pane was closed: {left:?}");
    }

    #[tokio::test]
    async fn what_a_program_starts_as_it_is_closed_has_ended_when_the_wait_is_over() {
        // A program that, asked to end, starts a save in the background and ends at once.
        // The save has nobody left who started it and no terminal; it is in the program's
        // group. Whoever waits for the pane to end is about to remove the folder.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().to_string();
        let mut cfg = sh_cfg(dir);
        cfg.args = vec![
            "-c".to_owned(),
            r#"
trap '' HUP
trap '( trap "" HUP; echo $$ > saving; sleep 1.5; echo final > saved ) >/dev/null 2>&1 & exit 0' TERM
touch ready
while :; do sleep 0.05; done
"#
            .to_owned(),
        ];
        let pane = PaneHandle::spawn(cfg).unwrap();
        for _ in 0..100 {
            if tmp.path().join("ready").exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert!(tmp.path().join("ready").exists());

        pane.kill();
        let ended = tokio::task::spawn_blocking(move || pane.wait_ended()).await.unwrap();
        assert!(ended, "the pane's programs were not all seen to end");
        // The save was started, and nothing is written after the wait is over.
        assert!(tmp.path().join("saving").exists(), "the save never began");
        tokio::time::sleep(Duration::from_millis(2500)).await;
        assert!(
            !tmp.path().join("saved").exists(),
            "a program the pane started was still writing after the wait was over"
        );
    }

    #[tokio::test]
    async fn what_a_program_left_running_when_it_ended_by_itself_is_ended_with_its_pane() {
        // The program has ended. A job it left in the background is still there, with nobody
        // left who started it. Closing the pane ends it.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().to_string();
        let mut cfg = sh_cfg(dir);
        cfg.args = vec![
            "-c".to_owned(),
            r#"sh -c 'trap "" HUP; echo $$ > left.pid; exec sleep 300' >/dev/null 2>&1 &
while [ ! -s left.pid ]; do sleep 0.05; done"#
                .to_owned(),
        ];
        let pane = PaneHandle::spawn(cfg).unwrap();
        assert!(ended_within(&pane, Duration::from_secs(5)).await);
        let pid = std::fs::read_to_string(tmp.path().join("left.pid")).unwrap().trim().to_owned();
        assert!(alive(&pid), "the job was not left running");

        pane.kill();
        let ended = tokio::task::spawn_blocking(move || pane.wait_ended()).await.unwrap();
        let still = alive(&pid);
        if still {
            let _ = cf_process::Program::new("kill").args(["-KILL", &pid]).output();
        }
        assert!(!still, "what the program left running outlived its pane");
        assert!(ended);
    }

    #[tokio::test]
    async fn a_job_in_a_group_of_its_own_left_by_a_program_that_ended_is_ended_with_its_pane() {
        // A shell with job control puts its background job in a group of its own while the
        // shell still runs, and then ends normally. The job would save a file as soon as the
        // test says so, after the pane is closed. Closing the pane ends it, and the wait says
        // so only once it is gone. (The job waits for the word and not for a time: on a busy
        // machine a time could run out before the pane is closed.)
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = sh_cfg(tmp.path().to_string_lossy());
        cfg.args = vec![
            "-c".to_owned(),
            r#"set -m
sh -c 'trap "" HUP; echo $$ > job.pid; while [ ! -e go ]; do sleep 0.02; done; echo final > saved' </dev/null >/dev/null 2>&1 &
while [ ! -s job.pid ]; do sleep 0.02; done
"#
            .to_owned(),
        ];
        let pane = PaneHandle::spawn(cfg).unwrap();
        assert!(ended_within(&pane, Duration::from_secs(5)).await);
        let pid = std::fs::read_to_string(tmp.path().join("job.pid")).unwrap().trim().to_owned();
        assert!(alive(&pid), "the job was not left running");

        pane.kill();
        let ended = tokio::task::spawn_blocking(move || pane.wait_ended()).await.unwrap();
        let still = alive(&pid);
        if still {
            let _ = cf_process::Program::new("kill").args(["-KILL", &pid]).output();
        }
        assert!(!still, "the job outlived the pane that was said to have ended");
        assert!(ended);
        std::fs::write(tmp.path().join("go"), "").unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!tmp.path().join("saved").exists(), "it saved after the wait was over");
    }

    #[tokio::test]
    async fn a_program_that_ends_at_once_is_written_down_before_it_can_be_gone() {
        // A launcher that starts the real program and ends at once: by the time anyone
        // looks, it has ended and been collected. What it was is written down before that
        // can happen, and what it started is found and ended by it.
        for _ in 0..10 {
            // A program that is over almost before it began.
            let tmp = tempfile::tempdir().unwrap();
            let pane = PaneHandle::spawn(PaneConfig::new("/usr/bin/true", tmp.path().to_string_lossy())).unwrap();
            let program = pane.program().expect("the pane's program was not written down");
            assert_eq!(program.session, program.pid);
            assert_eq!(program.group, program.pid);
            assert!(!program.started.is_empty());
        }
        for _ in 0..3 {
            let tmp = tempfile::tempdir().unwrap();
            let mut cfg = sh_cfg(tmp.path().to_string_lossy());
            cfg.args = vec![
                "-c".to_owned(),
                r#"set -m; sh -c 'trap "" HUP; echo $$ > job.pid; exec sleep 30' </dev/null >/dev/null 2>&1 &"#
                    .to_owned(),
            ];
            let pane = PaneHandle::spawn(cfg).unwrap();
            assert!(pane.program().is_some());
            assert!(ended_within(&pane, Duration::from_secs(5)).await);
            let mut pid = String::new();
            for _ in 0..100 {
                pid = std::fs::read_to_string(tmp.path().join("job.pid")).unwrap_or_default().trim().to_owned();
                if !pid.is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(alive(&pid), "the real program was not left running");

            pane.kill();
            let ended = tokio::task::spawn_blocking(move || pane.wait_ended()).await.unwrap();
            let still = alive(&pid);
            if still {
                let _ = cf_process::Program::new("kill").args(["-KILL", &pid]).output();
            }
            assert!(!still, "what the launcher started outlived its pane");
            assert!(ended);
        }
    }

    #[tokio::test]
    async fn two_who_close_a_pane_at_once_are_both_told_the_same_of_its_end() {
        // Accept ends a member's pane while the host is still ending what that pane left: both
        // close it and wait. Whoever comes second is not told "nobody asked" for a pane the
        // first is in the middle of closing.
        for _ in 0..5 {
            let tmp = tempfile::tempdir().unwrap();
            let mut cfg = sh_cfg(tmp.path().to_string_lossy());
            cfg.args = vec!["-c".to_owned(), "sleep 300".to_owned()];
            let pane = std::sync::Arc::new(PaneHandle::spawn(cfg).unwrap());
            tokio::time::sleep(Duration::from_millis(100)).await;
            let first = {
                let pane = std::sync::Arc::clone(&pane);
                tokio::task::spawn_blocking(move || {
                    pane.kill();
                    pane.wait_ended()
                })
            };
            let second = {
                let pane = std::sync::Arc::clone(&pane);
                tokio::task::spawn_blocking(move || {
                    // A moment later: the first is reading the system's list of processes.
                    std::thread::sleep(Duration::from_millis(15));
                    pane.kill();
                    pane.wait_ended()
                })
            };
            assert!(first.await.unwrap());
            assert!(second.await.unwrap(), "the second was told the pane's end is not known");
        }
    }

    #[tokio::test]
    async fn answers_da1_and_cursor_queries_while_a_window_is_attached() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = sh_cfg(tmp.path().to_string_lossy().to_string());
        cfg.args = vec![
            "-c".to_owned(),
            r#"
stty -echo raw
sleep 0.4
printf '\033[c'
da1=$(dd bs=1 count=7 2>/dev/null || true)
printf '\033[6n'
pos=$(dd bs=1 count=6 2>/dev/null || true)
case "$da1$pos" in
  *"[?62;c"*"[1;1R"*) printf 'ATTACHED_QUERIES_OK\n' ;;
  *) printf 'ATTACHED_QUERIES_BAD\n' ;;
esac
"#
            .to_owned(),
        ];

        let pane = PaneHandle::spawn(cfg).unwrap();
        // A window is attached, and it answers nothing (hidden, throttled or fallen behind).
        pane.inc_attached();
        let exited = ended_within(&pane, Duration::from_secs(5)).await;

        let replay = pane.replay_since(None);
        let text = String::from_utf8_lossy(&replay.bytes);
        pane.kill();
        assert!(exited, "the program is still waiting for a terminal reply nobody sent; output={text:?}");
        assert!(text.contains("ATTACHED_QUERIES_OK"), "unexpected output: {text:?}");
    }

    #[tokio::test]
    async fn answers_dsr_with_tracked_cursor_position_not_hardcoded_1_1() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = sh_cfg(tmp.path().to_string_lossy().to_string());
        cfg.args = vec![
            "-c".to_owned(),
            r#"
stty -echo raw
printf '\033[5;8H\033[6n'
pos=$(dd bs=1 count=6 2>/dev/null || true)
case "$pos" in
  *"[5;8R"*) printf 'CURSOR_POS_OK\n' ;;
  *) printf 'CURSOR_POS_BAD:%s\n' "$pos" ;;
esac
"#
            .to_owned(),
        ];
        let pane = PaneHandle::spawn(cfg).unwrap();
        let exited = ended_within(&pane, Duration::from_secs(5)).await;
        let text = String::from_utf8_lossy(&pane.replay_since(None).bytes).into_owned();
        pane.kill();
        assert!(exited, "child timed out waiting for DSR reply; output={text:?}");
        assert!(text.contains("CURSOR_POS_OK"), "expected tracked cursor [5;8R], got: {text:?}");
    }

    #[tokio::test]
    async fn fallback_status_emits_until_native_osc7501_arrives() {
        use cf_proto::ProgramState;

        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = sh_cfg(tmp.path().to_string_lossy().to_string());
        cfg.args = vec![
            "-c".to_owned(),
            "read -r _line; printf '\\033]7501;state=working:app=muse\\033\\\\'; sleep 5".to_owned(),
        ];
        let pane = PaneHandle::spawn(cfg).unwrap();
        let mut lifecycle = pane.subscribe_lifecycle();
        assert!(!pane.has_native_status());

        let idle = Osc7501Record {
            state: ProgramState::Idle,
            kind: None,
            app: Some("muse".to_owned()),
            id: None,
            progress: None,
            msg: None,
            blocked_seq: None,
        };
        assert!(pane.inject_fallback_status(idle.clone()));
        assert_eq!(pane.snapshot().root_status, Some(idle.clone()));
        let ev = tokio::time::timeout(Duration::from_secs(2), lifecycle.recv()).await.unwrap().unwrap();
        assert!(matches!(ev, PaneLifecycleEvent::StatusChanged { root: Some(r), .. } if r.state == ProgramState::Idle));

        // Duplicate fallback record succeeds without firing a duplicate lifecycle event.
        assert!(pane.inject_fallback_status(idle));
        assert!(lifecycle.try_recv().is_err());

        // Once the program emits native OSC 7501, fallback status yields permanently.
        pane.write_input(b"go\n").unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !pane.has_native_status() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(pane.has_native_status());
        let done = Osc7501Record {
            state: ProgramState::Done,
            kind: None,
            app: Some("muse".to_owned()),
            id: None,
            progress: None,
            msg: None,
            blocked_seq: None,
        };
        assert!(!pane.inject_fallback_status(done));
        assert_eq!(pane.snapshot().root_status.map(|r| r.state), Some(ProgramState::Working));
        pane.kill();
    }

    #[tokio::test]
    async fn a_fallback_given_for_a_sub_agent_alone_is_a_status_seen() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = sh_cfg(tmp.path().to_string_lossy());
        cfg.args = vec!["-c".to_owned(), "read -r _line".to_owned()];
        let pane = PaneHandle::spawn(cfg).unwrap();
        assert!(!pane.snapshot().status_seen);
        assert!(pane.inject_fallback_status(Osc7501Record {
            state: cf_proto::ProgramState::Working,
            kind: None,
            app: None,
            id: Some("sub".to_owned()),
            progress: None,
            msg: None,
            blocked_seq: None,
        }));
        let snap = pane.snapshot();
        assert!(snap.status_seen && snap.root_status.is_none() && !pane.has_native_status());
        pane.kill();
    }

    /// That a program reports at all is told, also where its first report changes nothing: one that
    /// it has none to show, or one the host had taken already in its place.
    #[tokio::test]
    async fn the_first_report_is_told_of_whatever_it_changes() {
        let tmp = tempfile::tempdir().unwrap();
        for (fallback, reports, then) in
            [(None, "clear", None), (Some(ProgramState::Idle), "idle", Some(ProgramState::Idle))]
        {
            let mut cfg = sh_cfg(tmp.path().to_string_lossy());
            let report = format!("read -r _line; printf '\\033]7501;state={reports}\\007'");
            cfg.args = vec!["-c".to_owned(), format!("{report}; {report}; echo; echo both; sleep 5")];
            let pane = PaneHandle::spawn(cfg).unwrap();
            if let Some(state) = fallback {
                let record = Osc7501Record {
                    state,
                    kind: None,
                    app: None,
                    id: None,
                    progress: None,
                    msg: None,
                    blocked_seq: None,
                };
                assert!(pane.inject_fallback_status(record));
            }
            let mut lifecycle = pane.subscribe_lifecycle();
            pane.write_input(b"go\n").unwrap();
            assert_eq!(next_root(&mut lifecycle).await.map(|root| root.state), then, "{reports}");
            assert!(pane.has_native_status(), "{reports}");
            // The same again is no news.
            pane.write_input(b"go\n").unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !String::from_utf8_lossy(&pane.replay_since(None).bytes).contains("both") {
                assert!(Instant::now() < deadline, "{reports}");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(lifecycle.try_recv().is_err(), "{reports}");
            pane.kill();
        }
    }

    /// The next status a terminal reports, within two seconds.
    #[allow(clippy::unwrap_used, reason = "a test's helper: a failure here is the test's answer")]
    async fn next_root(lifecycle: &mut tokio::sync::broadcast::Receiver<PaneLifecycleEvent>) -> Option<Osc7501Record> {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(2), lifecycle.recv()).await.unwrap().unwrap();
            if let PaneLifecycleEvent::StatusChanged { root, .. } = event {
                return root;
            }
        }
    }

    /// `m-4326`: what a terminal reports of itself says which wait for the person it is, in its
    /// status change and in its snapshot: the same prompt, shown again after work, is the next.
    #[tokio::test]
    async fn a_terminal_says_which_wait_for_the_person_it_reports() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = sh_cfg(tmp.path().to_string_lossy().to_string());
        // "Approve plan", as the harness encodes it.
        let blocked = "\\033]7501;state=blocked:kind=question:msg=QXBwcm92ZSBwbGFu\\033\\\\";
        cfg.args = vec![
            "-c".to_owned(),
            format!(
                "read -r _line; printf '{blocked}'; read -r _line; printf '\\033]7501;state=working\\033\\\\{blocked}'; sleep 5"
            ),
        ];
        let pane = PaneHandle::spawn(cfg).unwrap();
        let mut lifecycle = pane.subscribe_lifecycle();
        let wait = |root: Option<Osc7501Record>| root.map(|root| (root.state, root.msg, root.blocked_seq));
        let waits = |seq| Some((ProgramState::Blocked, Some("Approve plan".to_owned()), Some(seq)));

        pane.write_input(b"go\n").unwrap();
        assert_eq!(wait(next_root(&mut lifecycle).await), waits(1));
        assert_eq!(wait(pane.snapshot().root_status), waits(1));
        pane.write_input(b"go\n").unwrap();
        assert_eq!(wait(next_root(&mut lifecycle).await), Some((ProgramState::Working, None, None)));
        assert_eq!(wait(next_root(&mut lifecycle).await), waits(2));
        assert_eq!(wait(pane.snapshot().root_status), waits(2));
        pane.kill();
    }

    /// A status the host reports for a terminal (`inject_fallback_status`) says which wait it is
    /// as one the terminal reports does: whatever it was handed, and with no change for the same.
    #[tokio::test]
    async fn a_fallback_status_says_which_wait_as_a_reported_one_does() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = sh_cfg(tmp.path().to_string_lossy().to_string());
        cfg.args = vec!["-c".to_owned(), "sleep 5".to_owned()];
        let pane = PaneHandle::spawn(cfg).unwrap();
        let mut lifecycle = pane.subscribe_lifecycle();
        let report = |state, msg: Option<&str>| Osc7501Record {
            state,
            kind: None,
            app: Some("muse".to_owned()),
            id: None,
            progress: None,
            msg: msg.map(str::to_owned),
            blocked_seq: Some(42),
        };
        let seq = |root: Option<Osc7501Record>| root.and_then(|root| root.blocked_seq);

        assert!(pane.inject_fallback_status(report(ProgramState::Blocked, Some("Approve plan"))));
        assert_eq!(seq(next_root(&mut lifecycle).await), Some(1));
        assert!(pane.inject_fallback_status(report(ProgramState::Blocked, Some("Approve plan"))));
        assert!(lifecycle.try_recv().is_err(), "the same wait is no change");
        assert!(pane.inject_fallback_status(report(ProgramState::Working, None)));
        assert_eq!(seq(next_root(&mut lifecycle).await), None);
        assert!(pane.inject_fallback_status(report(ProgramState::Blocked, Some("Approve plan"))));
        assert_eq!(seq(next_root(&mut lifecycle).await), Some(2));
        assert_eq!(seq(pane.snapshot().root_status), Some(2));
        pane.kill();
    }
}
