//! `cf4-demo-verdict <project folder> [seconds] [file] [word] [task]`: waits for a demo's
//! feature and says whether it landed (`cf4::demo::look`). Exits 0 when it did; 1 at once
//! when the task was accepted with the file missing or wrong, and otherwise when the time is up
//! (600 seconds when none are given), with the reason and the board.
//!
//! `cf4-demo-verdict --lead-away <lead> <project folder> [seconds]`: waits for the lead to have
//! finished one feature and to hold its next while the Chief is stopped, with the finished
//! one's result the one message for the Chief (`cf4::demo::lead_away`), and prints
//! `FEATURES T-<a> T-<b>` last when it is.
//!
//! `cf4-demo-verdict --lead-demo <lead> <project folder> <seconds> <A> <file> <word> <B> <file>
//! <word>`: waits for the rest of the Lead demo (`cf4::demo::lead_demo`): A brought to the Chief
//! once, its defect sent back while B is under way, A finished again, both checked, both files
//! right, nothing relayed.
//!
//! `cf4-demo-verdict --lead-alone <lead> <project folder> <seconds> <file> <word> own|delegate`:
//! a project with a lead and no Chief (`cf4::demo::lead_alone`): the lead's feature finished,
//! its one result to you, and its own hands as set.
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
    match args.first().map(String::as_str) {
        Some("--lead-away") => return lead_away(&env, &args[1..]),
        Some("--lead-demo") => return lead_demo(&env, &args[1..]),
        Some("--lead-alone") => return lead_alone(&env, &args[1..]),
        Some("--leads-sharing") => return leads_sharing(&env, &args[1..]),
        _ => {}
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

/// The board and every message of the project, read at one look.
fn board_and_log(env: &Env, project: &Path) -> Result<(cf_proto::BoardView, Vec<cf_proto::MessageView>), String> {
    match (call(env, project, &["board"])?, call(env, project, &["messages", "--all"])?) {
        (BoardReply::Board { board }, BoardReply::Log { messages }) => Ok((board, messages)),
        _ => Err("the board answered something else".to_owned()),
    }
}

/// Looks until `judge` passes, fails, or the time is up; says what it found.
fn wait_for(
    env: &Env,
    project: &Path,
    limit: u64,
    mut judge: impl FnMut() -> Verdict,
    passed: impl FnOnce(String) -> String,
) -> ExitCode {
    let began = Instant::now();
    loop {
        match judge() {
            Verdict::Passed(what) => {
                let _ = writeln!(io::stdout().lock(), "{}", passed(what));
                return ExitCode::SUCCESS;
            }
            Verdict::Failed(why) => return failed(env, project, &why),
            Verdict::Waiting(what) if began.elapsed() >= Duration::from_secs(limit) => {
                return failed(env, project, &format!("after {limit} s, {what}."));
            }
            Verdict::Waiting(_) => std::thread::sleep(Duration::from_secs(1)),
        }
    }
}

fn lead_away(env: &Env, args: &[String]) -> ExitCode {
    let (Some(lead), Some(project)) = (args.first(), args.get(1).map(PathBuf::from)) else {
        let _ = writeln!(io::stderr(), "usage: cf4-demo-verdict --lead-away <lead> <project folder> [seconds]");
        return ExitCode::from(2);
    };
    let limit = args.get(2).and_then(|secs| secs.parse().ok()).unwrap_or(600);
    wait_for(
        env,
        &project,
        limit,
        || match board_and_log(env, &project) {
            Ok((board, log)) => cf4::demo::lead_away(&board, &log, lead),
            Err(why) => Verdict::Waiting(format!("the board does not answer: {why}")),
        },
        |features| {
            let (a, b) = features.split_once(' ').unwrap_or((&features, ""));
            format!(
                "LEAD AWAY: {lead} finished {a} while the Chief was stopped, and has {b} in hand; one message waits for the Chief: {a}'s result.\nFEATURES {features}"
            )
        },
    )
}

fn lead_demo(env: &Env, args: &[String]) -> ExitCode {
    let [lead, project, limit, a_task, a_file, a_word, b_task, b_file, b_word] = args else {
        let _ = writeln!(
            io::stderr(),
            "usage: cf4-demo-verdict --lead-demo <lead> <project folder> <seconds> <A: T-n> <file> <word> <B: T-n> <file> <word>"
        );
        return ExitCode::from(2);
    };
    let project = PathBuf::from(project);
    let a = Asked { task: a_task, file: a_file, word: a_word };
    let b = Asked { task: b_task, file: b_file, word: b_word };
    wait_for(
        env,
        &project,
        limit.parse().unwrap_or(900),
        || match board_and_log(env, &project) {
            Ok((board, log)) => {
                let (fa, fb) = (std::fs::read(project.join(a.file)).ok(), std::fs::read(project.join(b.file)).ok());
                cf4::demo::lead_demo(lead, a, b, &board, &log, (fa.as_deref(), fb.as_deref()))
            }
            Err(why) => Verdict::Waiting(format!("the board does not answer: {why}")),
        },
        |what| format!("DEMO PASSED: {what}"),
    )
}

fn lead_alone(env: &Env, args: &[String]) -> ExitCode {
    let [lead, project, limit, file, word, hands] = args else {
        let _ = writeln!(
            io::stderr(),
            "usage: cf4-demo-verdict --lead-alone <lead> <project folder> <seconds> <file> <word> own|delegate"
        );
        return ExitCode::from(2);
    };
    let project = PathBuf::from(project);
    let asked = Asked { task: "", file, word };
    let own_hands = hands == "own";
    wait_for(
        env,
        &project,
        limit.parse().unwrap_or(900),
        || match board_and_log(env, &project) {
            Ok((board, log)) => {
                let bytes = std::fs::read(project.join(asked.file)).ok();
                cf4::demo::lead_alone(lead, asked, own_hands, &board, &log, bytes.as_deref())
            }
            Err(why) => Verdict::Waiting(format!("the board does not answer: {why}")),
        },
        |what| format!("DEMO PASSED: {what}"),
    )
}

fn leads_sharing(env: &Env, args: &[String]) -> ExitCode {
    let (Some(project), Some(limit)) = (args.first().map(PathBuf::from), args.get(1)) else {
        let _ = writeln!(
            io::stderr(),
            "usage: cf4-demo-verdict --leads-sharing <project folder> <seconds> <lead>:<file>:<word>..."
        );
        return ExitCode::from(2);
    };
    let parts: Vec<Vec<&str>> = args[2..].iter().map(|one| one.splitn(3, ':').collect()).collect();
    let leads: Vec<(&str, Asked<'_>)> = parts
        .iter()
        .filter_map(|p| match p.as_slice() {
            [lead, file, word] => Some((*lead, Asked { task: "", file, word })),
            _ => None,
        })
        .collect();
    if leads.len() != args.len() - 2 || leads.is_empty() {
        let _ = writeln!(io::stderr(), "each lead is written <lead>:<file>:<word>");
        return ExitCode::from(2);
    }
    wait_for(
        env,
        &project,
        limit.parse().unwrap_or(900),
        || match board_and_log(env, &project) {
            Ok((board, log)) => {
                let files: Vec<Option<Vec<u8>>> =
                    leads.iter().map(|(_, a)| std::fs::read(project.join(a.file)).ok()).collect();
                cf4::demo::leads_sharing(&leads, &board, &log, &files)
            }
            Err(why) => Verdict::Waiting(format!("the board does not answer: {why}")),
        },
        |what| format!("DEMO PASSED: {what}"),
    )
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
