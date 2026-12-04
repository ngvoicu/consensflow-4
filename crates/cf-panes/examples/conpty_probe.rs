//! A probe for the first Windows check: one program in a cf-panes terminal (ConPTY on
//! Windows), and what came back from it.
//!
//! ```text
//! conpty_probe <out-dir> <seconds> [--env K=V]... [--say-after-idle TEXT] [--stop-on-done] -- <program> [args...]
//! ```
//!
//! Writes into `<out-dir>`:
//! - `raw.log`: every chunk the terminal gave, with its time and length, escapes shown as
//!   `\e`, `\a` and `\xNN`;
//! - `status.log`: every status report cf-panes' own scanner took from those chunks;
//! - `summary.txt`: the queries the pane answered (OSC 7501, DA1, cursor position), the
//!   program's exit code, and whether it was ended by the probe.
//!
//! Nothing is typed into the terminal unless `--say-after-idle` is given, and then only after
//! the program has reported idle or done: the line, a pause, and Enter.

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use cf_panes::{PaneConfig, PaneEvent, PaneHandle};
use cf_proto::ProgramState;

fn escaped(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        match b {
            0x1b => out.push_str("\\e"),
            0x07 => out.push_str("\\a"),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            0x20..=0x7e => out.push(b as char),
            _ => out.push_str(&format!("\\x{b:02x}")),
        }
    }
    out
}

struct Args {
    out: PathBuf,
    secs: u64,
    env: Vec<(String, String)>,
    say: Option<String>,
    stop_on_done: bool,
    program: String,
    args: Vec<String>,
}

fn parse() -> Args {
    let mut it = std::env::args().skip(1);
    let out = PathBuf::from(it.next().expect("out-dir"));
    let secs: u64 = it.next().expect("seconds").parse().expect("seconds is a number");
    let mut env = Vec::new();
    let mut say = None;
    let mut stop_on_done = false;
    loop {
        let arg = it.next().expect("-- <program>");
        match arg.as_str() {
            "--env" => {
                let kv = it.next().expect("K=V");
                let (k, v) = kv.split_once('=').expect("K=V");
                env.push((k.to_owned(), v.to_owned()));
            }
            "--say-after-idle" => say = Some(it.next().expect("TEXT")),
            "--stop-on-done" => stop_on_done = true,
            "--" => break,
            other => panic!("unknown option {other}"),
        }
    }
    let program = it.next().expect("program");
    let args: Vec<String> = it.collect();
    Args { out, secs, env, say, stop_on_done, program, args }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let a = parse();
    std::fs::create_dir_all(&a.out).unwrap();
    let mut raw = std::fs::File::create(a.out.join("raw.log")).unwrap();
    let mut status = std::fs::File::create(a.out.join("status.log")).unwrap();
    let cwd = std::env::current_dir().unwrap();

    let mut cfg = PaneConfig::new(a.program.clone(), cwd.to_string_lossy().to_string())
        .with_env(&cf_base::env::Env::from_process());
    cfg.args = a.args.clone();
    cfg.env = a.env.clone();
    let started = Instant::now();
    let pane = match PaneHandle::spawn(cfg) {
        Ok(pane) => pane,
        Err(why) => {
            let _ = writeln!(status, "spawn failed: {why}");
            eprintln!("spawn failed: {why}");
            std::process::exit(2);
        }
    };
    let mut rx = pane.subscribe();
    let pid = pane.program().map(|root| format!("{root:?}"));
    let _ = writeln!(status, "+00000ms spawned {} {:?} program={pid:?}", a.program, a.args);

    let deadline = started + Duration::from_secs(a.secs);
    let mut said = false;
    let mut settled_after_say = false;
    let mut exit_code = None;
    let mut exited = false;
    let mut states: Vec<String> = Vec::new();
    loop {
        if Instant::now() >= deadline || exited {
            break;
        }
        let ev = tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(100)) => None,
            ev = rx.recv() => ev.ok(),
        };
        let Some(ev) = ev else { continue };
        let ms = started.elapsed().as_millis();
        match ev {
            PaneEvent::Output { bytes, .. } => {
                let _ = writeln!(raw, "+{ms:05}ms {:5} {}", bytes.len(), escaped(&bytes));
            }
            PaneEvent::StatusChanged { root, subs, .. } => {
                let line = match &root {
                    Some(r) => format!(
                        "+{ms:05}ms root state={:?} kind={:?} app={:?} msg={:?} subs={}",
                        r.state,
                        r.kind,
                        r.app,
                        r.msg,
                        subs.len()
                    ),
                    None => format!("+{ms:05}ms root cleared subs={}", subs.len()),
                };
                let _ = writeln!(status, "{line}");
                let _ = status.flush();
                println!("{line}");
                if let Some(r) = root {
                    states.push(format!("{:?}", r.state));
                    let settled = matches!(r.state, ProgramState::Idle | ProgramState::Done);
                    if settled && !said {
                        if let Some(text) = &a.say {
                            said = true;
                            let _ = writeln!(status, "+{ms:05}ms typing the line after {:?}", r.state);
                            pane.write_input(text.as_bytes()).unwrap();
                            tokio::time::sleep(Duration::from_millis(800)).await;
                            pane.write_input(b"\r").unwrap();
                            let _ = writeln!(status, "+{:05}ms Enter sent", started.elapsed().as_millis());
                        }
                    } else if settled && said && a.stop_on_done {
                        settled_after_say = true;
                    }
                    if a.stop_on_done && matches!(r.state, ProgramState::Done) && (a.say.is_none() || said) {
                        settled_after_say = true;
                    }
                }
                if settled_after_say {
                    // A moment for anything still on its way.
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                    break;
                }
            }
            PaneEvent::Exited { exit_code: code, .. } => {
                let _ = writeln!(status, "+{ms:05}ms exited code={code:?}");
                exit_code = code;
                exited = true;
            }
        }
    }
    // Whatever arrived after the loop ended is kept too.
    while let Ok(ev) = rx.try_recv() {
        if let PaneEvent::Output { bytes, .. } = ev {
            let _ = writeln!(raw, "+{:05}ms {:5} {}", started.elapsed().as_millis(), bytes.len(), escaped(&bytes));
        }
    }
    let snap = pane.snapshot();
    let ended_by_probe = !exited;
    if ended_by_probe {
        pane.kill();
    }
    let mut summary = std::fs::File::create(a.out.join("summary.txt")).unwrap();
    let _ = writeln!(summary, "program: {} {:?}", a.program, a.args);
    let _ = writeln!(summary, "env added (names): {:?}", a.env.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>());
    let _ = writeln!(summary, "ran for: {} ms", started.elapsed().as_millis());
    let _ =
        writeln!(summary, "exited by itself: {exited}, exit code: {exit_code:?}, ended by the probe: {ended_by_probe}");
    let _ = writeln!(
        summary,
        "queries the pane answered: osc7501={} da1={} dsr={}",
        snap.osc7501_queries_seen, snap.da1_queries_seen, snap.dsr_queries_seen
    );
    let _ = writeln!(summary, "root status at the end: {:?}", snap.root_status);
    let _ = writeln!(summary, "states reported, in order: {states:?}");
    let _ = writeln!(summary, "line typed after idle: {said}");
    println!("done: states={states:?} osc7501_queries={} exited={exited}", snap.osc7501_queries_seen);
}
