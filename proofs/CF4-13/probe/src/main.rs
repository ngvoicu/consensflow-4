// Scratch probe for CF4-13: run one harness in a real ConsensFlow 4 pane and walk a script of
// steps against it. Keys are only ever sent after the harness has reported idle since launch.
//
// usage: pane-probe <label> <out-prefix> <cwd> [--env K=V]... [--step S]... -- program [args...]
// steps: wait-idle:<secs> | wait-state:<idle|working|done|blocked>:<secs> | type:<text> |
//        key:<hex> | sleep:<ms> | run:<shell command> | wait-file:<path>:<secs> | snap:<name>

use std::path::Path;
use std::time::Duration;

use cf_panes::{PaneConfig, PaneEvent, PaneHandle};
use cf_proto::ProgramState;
use tokio::sync::broadcast::Receiver;
use tokio::time::Instant;

struct Probe {
    label: String,
    out: String,
    pane: PaneHandle,
    rx: Receiver<PaneEvent>,
    start: Instant,
    current: Option<ProgramState>,
    idle_seen: bool,
    exited: bool,
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect()
}

impl Probe {
    fn log(&self, what: &str) {
        println!("[{}] +{:06}ms {what}", self.label, self.start.elapsed().as_millis());
    }

    fn take(&mut self, ev: PaneEvent) {
        match ev {
            PaneEvent::StatusChanged { root, .. } => {
                if let Some(r) = root {
                    self.log(&format!("status {:?} kind={:?} app={:?} msg={:?}", r.state, r.kind, r.app, r.msg));
                    if matches!(r.state, ProgramState::Idle | ProgramState::Done) {
                        self.idle_seen = true;
                    }
                    self.current = Some(r.state);
                } else {
                    self.log("status cleared");
                    self.current = None;
                }
            }
            PaneEvent::Exited { exit_code, .. } => {
                self.log(&format!("EXITED code={exit_code:?}"));
                self.exited = true;
            }
            PaneEvent::Output { .. } => {}
        }
    }

    /// Takes events until `done` says so or the time is up; true when `done` was met.
    async fn until(&mut self, secs: f64, done: impl Fn(&Probe) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs_f64(secs);
        loop {
            if done(self) {
                return true;
            }
            if self.exited || Instant::now() >= deadline {
                return false;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(40)) => {}
                ev = self.rx.recv() => { if let Ok(ev) = ev { self.take(ev); } }
            }
        }
    }

    async fn step(&mut self, step: &str) -> bool {
        let (verb, rest) = step.split_once(':').unwrap_or((step, ""));
        match verb {
            "wait-idle" => {
                let secs: f64 = rest.parse().unwrap();
                let ok = self.until(secs, |p| matches!(p.current, Some(ProgramState::Idle | ProgramState::Done))).await;
                self.log(&format!("wait-idle -> {}", if ok { "idle" } else { "NOT IDLE (timed out)" }));
                ok
            }
            "wait-state" => {
                let (state, secs) = rest.split_once(':').unwrap();
                let want = match state {
                    "idle" => ProgramState::Idle,
                    "working" => ProgramState::Working,
                    "done" => ProgramState::Done,
                    "blocked" => ProgramState::Blocked,
                    other => panic!("unknown state {other}"),
                };
                let ok = self.until(secs.parse().unwrap(), |p| p.current == Some(want)).await;
                self.log(&format!("wait-state {state} -> {}", if ok { "reached" } else { "NOT REACHED" }));
                ok
            }
            "type" | "key" => {
                if !self.idle_seen {
                    self.log("REFUSED to send keys: the pane has not reported idle since launch");
                    return false;
                }
                let bytes = if verb == "type" { rest.as_bytes().to_vec() } else { unhex(rest) };
                let _ = self.pane.write_input(&bytes);
                self.log(&format!("sent keys {:?}", String::from_utf8_lossy(&bytes)));
                self.until(0.2, |_| false).await;
                true
            }
            "sleep" => {
                let ms: f64 = rest.parse().unwrap();
                self.until(ms / 1000.0, |_| false).await;
                true
            }
            "run" => {
                self.log(&format!("run: {rest}"));
                let done = cf_process::Program::new("/bin/sh").args(["-c", rest]).output();
                match done {
                    Ok(d) => self.log(&format!(
                        "run ended code={:?} out={:?} err={:?}",
                        d.code,
                        String::from_utf8_lossy(&d.stdout).chars().take(300).collect::<String>(),
                        String::from_utf8_lossy(&d.stderr).chars().take(300).collect::<String>()
                    )),
                    Err(e) => self.log(&format!("run could not start: {e}")),
                }
                true
            }
            "wait-file" => {
                let (path, secs) = rest.rsplit_once(':').unwrap();
                let path = path.to_owned();
                let ok = self.until(secs.parse().unwrap(), |_| Path::new(&path).exists()).await;
                self.log(&format!("wait-file {path} -> {}", if ok { "THERE" } else { "NOT THERE (timed out)" }));
                ok
            }
            "snap" => {
                let replay = self.pane.replay_since(None);
                let file = format!("{}.{rest}.raw", self.out);
                std::fs::write(&file, &replay.bytes).unwrap();
                self.log(&format!("snap {rest} ({} bytes)", replay.bytes.len()));
                true
            }
            other => panic!("unknown step {other}"),
        }
    }
}

#[tokio::main]
async fn main() {
    let mut it = std::env::args().skip(1);
    let label = it.next().expect("label");
    let out = it.next().expect("out prefix");
    let cwd = it.next().expect("cwd");
    let mut env = Vec::new();
    let mut steps = Vec::new();
    let mut rest: Vec<String> = Vec::new();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--" => { rest = it.collect(); break; }
            "--env" => { let kv = it.next().unwrap(); let (k, v) = kv.split_once('=').unwrap(); env.push((k.to_owned(), v.to_owned())); }
            "--step" => steps.push(it.next().unwrap()),
            other => panic!("unknown arg {other}"),
        }
    }
    let mut cfg = PaneConfig::new(rest[0].clone(), cwd);
    cfg.args = rest[1..].to_vec();
    cfg.env = env;
    cfg.cols = 120;
    cfg.rows = 40;
    let pane = PaneHandle::spawn(cfg).expect("spawn");
    let rx = pane.subscribe();
    let mut probe = Probe { label, out, pane, rx, start: Instant::now(), current: None, idle_seen: false, exited: false };
    for step in &steps {
        if !probe.step(step).await {
            probe.log(&format!("STOPPED at step: {step}"));
            break;
        }
    }
    probe.step("snap:end").await;
    let snap = probe.pane.snapshot();
    probe.log(&format!("queries seen: osc7501={} da1={} cursor={} | alive_at_end={}", snap.osc7501_queries_seen, snap.da1_queries_seen, snap.dsr_queries_seen, snap.alive));
    probe.pane.kill();
    tokio::time::sleep(Duration::from_millis(400)).await;
}
