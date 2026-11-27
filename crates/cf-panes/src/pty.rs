use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use cf_proto::Osc7501Record;
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use thiserror::Error;
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::ring::{ReplayChunk, ScrollbackRing, DEFAULT_RING_CAPACITY};
use crate::terminal_queries::{ProgramStatusTable, QueryScanner};

/// Whether the host answers the terminal's queries (DA1, cursor position, colours) while a
/// window is attached. `true`: the host answers every query itself, so a window that is hidden,
/// throttled or behind can never leave the program waiting; the window must then answer none.
/// `false`: the host answers only while no window is attached and leaves the rest to the window.
/// The OSC 7501 probe is answered by the host either way.
const HOST_ANSWERS_WHILE_ATTACHED: bool = true;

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
}

#[derive(Debug, Clone)]
pub struct PaneConfig {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: Vec<(String, String)>,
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
            cols: 120,
            rows: 40,
            ring_capacity: DEFAULT_RING_CAPACITY,
        }
    }
}

#[derive(Debug, Clone)]
pub enum PaneEvent {
    Output {
        pane_id: String,
        seq: u64,
        bytes: Vec<u8>,
    },
    StatusChanged {
        pane_id: String,
        root: Option<Osc7501Record>,
        subs: Vec<Osc7501Record>,
    },
    Exited {
        pane_id: String,
        exit_code: Option<i32>,
    },
}

#[derive(Debug, Clone)]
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
}

struct SharedState {
    ring: ScrollbackRing,
    status: ProgramStatusTable,
    alive: bool,
    exit_code: Option<i32>,
    cols: u16,
    rows: u16,
    osc7501_queries_seen: u32,
    da1_queries_seen: u32,
    dsr_queries_seen: u32,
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
    /// Done when everything the program started is gone.
    tree_end: Mutex<Option<thread::JoinHandle<()>>>,
    attached_clients: Arc<AtomicUsize>,
    closed: Arc<AtomicBool>,
    events: broadcast::Sender<PaneEvent>,
}

impl PaneHandle {
    pub fn spawn(config: PaneConfig) -> Result<Self, PaneError> {
        let pty_system = native_pty_system();
        let size = PtySize {
            rows: config.rows.max(4),
            cols: config.cols.max(20),
            pixel_width: 0,
            pixel_height: 0,
        };
        let mut cmd = CommandBuilder::new(&config.program);
        cmd.args(&config.args);
        cmd.cwd(&config.cwd);
        // As a shell would: the program is told the folder it is started in. Left as the
        // host's own, PWD names wherever the host was started, and a program that goes by it
        // (`agy` does) takes that for its folder.
        cmd.env("PWD", &config.cwd);
        cmd.env("TERM", "xterm-256color");
        // Strip inherited ConsensFlow 3 env vars so v4 panes never leak into a v3 board.
        for v3_key in [
            "CONSENSFLOW_URL",
            "CONSENSFLOW_TOKEN",
            "CONSENSFLOW_HOME",
            "CONSENSFLOW_CF",
        ] {
            cmd.env_remove(v3_key);
        }
        for (k, v) in &config.env {
            cmd.env(k, v);
        }

        // The terminal is opened and its program started under cf-process's lock, like every
        // other process start.
        let (pair, mut child) = cf_process::while_starting(|| {
            let pair = pty_system
                .openpty(size)
                .map_err(|e| PaneError::OpenPty(e.to_string()))?;
            let child = pair
                .slave
                .spawn_command(cmd)
                .map_err(|e| PaneError::Spawn(e.to_string()))?;
            Ok::<_, PaneError>((pair, child))
        })?;
        drop(pair.slave);

        let killer = child.clone_killer();
        let child_pid = child.process_id();
        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| PaneError::OpenPty(e.to_string()))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| PaneError::OpenPty(e.to_string()))?;

        let pane_id = Uuid::new_v4().to_string();
        let state = Arc::new(Mutex::new(SharedState {
            ring: ScrollbackRing::new(config.ring_capacity),
            status: ProgramStatusTable::default(),
            alive: true,
            exit_code: None,
            cols: size.cols,
            rows: size.rows,
            osc7501_queries_seen: 0,
            da1_queries_seen: 0,
            dsr_queries_seen: 0,
        }));
        let writer = Arc::new(Mutex::new(writer));
        let attached_clients = Arc::new(AtomicUsize::new(0));
        let closed = Arc::new(AtomicBool::new(false));
        let (events, _) = broadcast::channel(512);

        let reader_state = Arc::clone(&state);
        let reader_writer = Arc::clone(&writer);
        let reader_attached = Arc::clone(&attached_clients);
        let reader_events = events.clone();
        let reader_pane_id = pane_id.clone();

        thread::Builder::new()
            .name(format!("cf-pty-read-{}", &pane_id[..8]))
            .spawn(move || {
                let mut scanner = QueryScanner::new();
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let chunk = &buf[..n];
                            let scan = scanner.feed(chunk);

                            let detached = HOST_ANSWERS_WHILE_ATTACHED
                                || reader_attached.load(Ordering::Acquire) == 0;
                            let replies = if detached {
                                &scan.ordered_replies_detached
                            } else {
                                &scan.replies_always
                            };
                            if !replies.is_empty() {
                                if let Ok(mut w) = reader_writer.lock() {
                                    for r in replies {
                                        let _ = w.write_all(r);
                                    }
                                    let _ = w.flush();
                                }
                            }

                            let (seq, status_events) = {
                                let Ok(mut guard) = reader_state.lock() else {
                                    break;
                                };
                                guard.osc7501_queries_seen += scan.osc7501_queries_seen;
                                guard.da1_queries_seen += scan.da1_queries_seen;
                                guard.dsr_queries_seen += scan.dsr_queries_seen;
                                let seq = guard.ring.push(chunk);
                                let mut emitted = Vec::new();
                                for upd in scan.status_updates {
                                    if guard.status.apply(upd) {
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

                let exit_code = child
                    .wait()
                    .ok()
                    .map(|status| i32::try_from(status.exit_code()).unwrap_or(1));
                if let Ok(mut guard) = reader_state.lock() {
                    guard.alive = false;
                    guard.exit_code = exit_code;
                }
                let _ = reader_events.send(PaneEvent::Exited {
                    pane_id: reader_pane_id,
                    exit_code,
                });
            })
            .map_err(|e| PaneError::Spawn(e.to_string()))?;

        Ok(Self {
            pane_id,
            state,
            master: Arc::new(Mutex::new(pair.master)),
            writer,
            killer: Arc::new(Mutex::new(Some(killer))),
            child: child_pid.and_then(cf_process::tree::known),
            tree_end: Mutex::new(None),
            attached_clients,
            closed,
            events,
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

    pub fn inc_attached(&self) {
        self.attached_clients.fetch_add(1, Ordering::AcqRel);
    }

    pub fn dec_attached(&self) {
        let mut cur = self.attached_clients.load(Ordering::Acquire);
        loop {
            let next = cur.saturating_sub(1);
            match self.attached_clients.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }

    pub fn snapshot(&self) -> PaneSnapshot {
        let Ok(guard) = self.state.lock() else {
            return PaneSnapshot {
                pane_id: self.pane_id.clone(),
                alive: false,
                exit_code: None,
                cols: 0,
                rows: 0,
                seq: 0,
                root_status: None,
                sub_statuses: Vec::new(),
                osc7501_queries_seen: 0,
                da1_queries_seen: 0,
                dsr_queries_seen: 0,
            };
        };
        PaneSnapshot {
            pane_id: self.pane_id.clone(),
            alive: guard.alive,
            exit_code: guard.exit_code,
            cols: guard.cols,
            rows: guard.rows,
            seq: guard.ring.seq(),
            root_status: guard.status.root(),
            sub_statuses: guard.status.subs(),
            osc7501_queries_seen: guard.osc7501_queries_seen,
            da1_queries_seen: guard.da1_queries_seen,
            dsr_queries_seen: guard.dsr_queries_seen,
        }
    }

    pub fn replay_since(&self, since_seq: Option<u64>) -> ReplayChunk {
        match self.state.lock() {
            Ok(guard) => guard.ring.replay_since(since_seq),
            Err(_) => ReplayChunk {
                bytes: Vec::new(),
                seq: 0,
                truncated: false,
            },
        }
    }

    pub fn write_input(&self, data: &[u8]) -> Result<(), PaneError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(PaneError::Closed);
        }
        let mut w = self
            .writer
            .lock()
            .map_err(|_| PaneError::Write("writer lock poisoned".to_owned()))?;
        w.write_all(data).map_err(|e| PaneError::Write(e.to_string()))?;
        w.flush().map_err(|e| PaneError::Write(e.to_string()))?;
        Ok(())
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), PaneError> {
        let cols = cols.max(20);
        let rows = rows.max(4);
        let m = self
            .master
            .lock()
            .map_err(|_| PaneError::Resize("master lock poisoned".to_owned()))?;
        m.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| PaneError::Resize(e.to_string()))?;
        if let Ok(mut guard) = self.state.lock() {
            guard.cols = cols;
            guard.rows = rows;
        }
        Ok(())
    }

    /// Closes the pane: its program is ended, and so is everything that program started.
    pub fn kill(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        // The tree is read while the program still lives; once it is gone, what it started
        // can no longer be found under it.
        let ending = self.child.as_ref().and_then(cf_process::tree::end);
        if let Ok(mut slot) = self.tree_end.lock() {
            *slot = ending;
        }
        // The program's number is its own only until it has been waited for: after that the
        // system may give the number to another program, which is not this pane's to signal.
        let still_ours = self.state.lock().is_ok_and(|state| state.alive);
        if let Ok(mut guard) = self.killer.lock() {
            if let Some(mut killer) = guard.take() {
                if still_ours {
                    let _ = killer.kill();
                }
            }
        }
    }

    /// Waits until everything a closed pane's program started is gone.
    pub fn wait_ended(&self) {
        let ending = self.tree_end.lock().ok().and_then(|mut slot| slot.take());
        if let Some(ending) = ending {
            let _ = ending.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cf_proto::ProgramState;

    use super::*;

    #[tokio::test]
    async fn answers_osc7501_probe_before_da1_on_real_pty_and_records_status() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = PaneConfig::new("/bin/sh", tmp.path().to_string_lossy().to_string());
        cfg.args = vec![
            "-c".to_owned(),
            r#"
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
"#
            .to_owned(),
        ];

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
    }

    #[tokio::test]
    async fn each_report_reaches_whoever_listens_as_it_is_made() {
        // The program reports only once it is told to, so that the listener is there first.
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = PaneConfig::new("/bin/sh", tmp.path().to_string_lossy().to_string());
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
        cf_process::Program::new("kill")
            .args(["-0", pid])
            .output()
            .is_ok_and(|done| done.success())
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
        let pwd: Vec<&str> = printed
            .lines()
            .filter_map(|line| line.trim_end().strip_prefix("PWD="))
            .collect();
        // Only this one variable is shown when it fails: the rest is the runner's own.
        assert_eq!(pwd, [dir.to_string_lossy()]);
    }

    #[tokio::test]
    async fn closing_a_pane_ends_every_process_the_agent_started() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().to_string();
        let mut cfg = PaneConfig::new("/bin/sh", dir);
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
    async fn answers_da1_and_cursor_queries_while_a_window_is_attached() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = PaneConfig::new("/bin/sh", tmp.path().to_string_lossy().to_string());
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
        assert!(
            exited,
            "the program is still waiting for a terminal reply nobody sent; output={text:?}"
        );
        assert!(text.contains("ATTACHED_QUERIES_OK"), "unexpected output: {text:?}");
    }
}
