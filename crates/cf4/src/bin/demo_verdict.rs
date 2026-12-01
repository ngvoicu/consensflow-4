//! `cf4-demo-verdict <project folder> [seconds] [file] [word] [task]`: waits for a demo's
//! feature and says whether it landed (`cf4::demo::look`). Exits 0 when it did; 1 at once
//! when the task was accepted with the file missing or wrong, and otherwise when the time is up
//! (600 seconds when none are given), with the reason and the board.
//!
//! `cf4-demo-verdict --lead-finished <lead> <project folder> [seconds]`: waits for the lead's
//! feature to be finished while the Chief is stopped, with exactly one message waiting for the
//! Chief (`cf4::demo::lead_finished`), and prints `FEATURE T-<n>` last when it is.
//!
//! The host is the one `cf4` would use (`CF4_SOCKET`). It only reads.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use cf4::demo::{look, Asked, Verdict};
use cf_base::env::Env;
use cf_proto::BoardReply;

fn main() -> ExitCode {
    // The one read of the environment.
    let env = Env::from_process();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--lead-finished") {
        return lead_finished(&env, &args[1..]);
    }
    let Some(project) = args.first().map(PathBuf::from) else {
        let _ = writeln!(io::stderr(), "usage: cf4-demo-verdict <project folder> [seconds] [file] [word] [task]");
        return ExitCode::from(2);
    };
    let limit = args.get(1).and_then(|secs| secs.parse().ok()).unwrap_or(600);
    let asked = Asked {
        file: args.get(2).map_or("hello.txt", String::as_str),
        word: args.get(3).map_or("hi", String::as_str),
        task: args.get(4).map_or("T-1", String::as_str),
    };
    let began = Instant::now();
    loop {
        let verdict = match (call(&env, &project, &["board"]), call(&env, &project, &["messages"])) {
            (Ok(BoardReply::Board { board }), Ok(BoardReply::ForYou { messages })) => {
                let file = std::fs::read(project.join(asked.file)).ok();
                look(asked, &board, &messages, file.as_deref())
            }
            (Err(why), _) | (_, Err(why)) => Verdict::Waiting(format!("the board does not answer: {why}")),
            _ => Verdict::Waiting("the board answered something else".to_owned()),
        };
        let mut out = io::stdout().lock();
        match verdict {
            Verdict::Passed(what) => {
                let _ = writeln!(out, "DEMO PASSED: {what}");
                return ExitCode::SUCCESS;
            }
            Verdict::Failed(why) => return failed(&env, &project, &why),
            Verdict::Waiting(what) if began.elapsed() >= Duration::from_secs(limit) => {
                return failed(&env, &project, &format!("after {limit} s, {what}."));
            }
            Verdict::Waiting(_) => std::thread::sleep(Duration::from_secs(1)),
        }
    }
}

fn lead_finished(env: &Env, args: &[String]) -> ExitCode {
    let (Some(lead), Some(project)) = (args.first(), args.get(1).map(PathBuf::from)) else {
        let _ = writeln!(io::stderr(), "usage: cf4-demo-verdict --lead-finished <lead> <project folder> [seconds]");
        return ExitCode::from(2);
    };
    let limit = args.get(2).and_then(|secs| secs.parse().ok()).unwrap_or(600);
    let began = Instant::now();
    loop {
        let verdict = match call(env, &project, &["board"]) {
            Ok(BoardReply::Board { board }) => cf4::demo::lead_finished(&board, lead),
            Ok(_) => Verdict::Waiting("the board answered something else".to_owned()),
            Err(why) => Verdict::Waiting(format!("the board does not answer: {why}")),
        };
        match verdict {
            Verdict::Passed(feature) => {
                let mut out = io::stdout().lock();
                let _ = writeln!(
                    out,
                    "LEAD DONE: {lead} finished {feature} while the Chief was stopped; one message waits for the Chief, its result.\nFEATURE {feature}"
                );
                return ExitCode::SUCCESS;
            }
            Verdict::Failed(why) => return failed(env, &project, &why),
            Verdict::Waiting(what) if began.elapsed() >= Duration::from_secs(limit) => {
                return failed(env, &project, &format!("after {limit} s, {what}."));
            }
            Verdict::Waiting(_) => std::thread::sleep(Duration::from_secs(1)),
        }
    }
}

/// One `cf4 --json` call about the project, as its reply.
fn call(env: &Env, project: &Path, what: &[&str]) -> Result<BoardReply, String> {
    let (code, out, err) = run(env, project, true, what);
    if code != 0 {
        return Err(err.trim().to_owned());
    }
    serde_json::from_slice(&out).map_err(|why| why.to_string())
}

fn run(env: &Env, project: &Path, json: bool, what: &[&str]) -> (u8, Vec<u8>, String) {
    let mut args: Vec<String> = Vec::new();
    if json {
        args.push("--json".to_owned());
    }
    args.extend(["--project".to_owned(), project.to_string_lossy().into_owned()]);
    args.extend(what.iter().map(|word| (*word).to_owned()));
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = cf4::run(&args, env, project, &mut io::empty(), &mut out, &mut err);
    (code, out, String::from_utf8_lossy(&err).into_owned())
}

fn failed(env: &Env, project: &Path, why: &str) -> ExitCode {
    let (_, board, _) = run(env, project, false, &["board"]);
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "DEMO FAILED: {why}\n");
    let _ = out.write_all(&board);
    ExitCode::from(1)
}
