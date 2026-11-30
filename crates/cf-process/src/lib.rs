//! The one place a ConsensFlow 4 program starts another process: a program run to its end
//! ([`Program`]), and the lock every start takes, a window's program in its terminal
//! included ([`while_starting`]).

pub mod identity;
pub mod tree;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};

/// Held while a process is being started, and by nothing else. macOS makes a pipe and marks
/// it close-on-exec in two steps; a process started on another thread between the two would
/// inherit the pipe and hold it open, so one start waits for another.
static STARTING: Mutex<()> = Mutex::new(());

/// Runs `start`, which starts one process, while no other process is being started.
pub fn while_starting<T>(start: impl FnOnce() -> T) -> T {
    let _one_at_a_time = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
    start()
}

/// A program to run to its end: what to run, where, and what to add to its environment.
#[derive(Debug, Clone)]
pub struct Program {
    program: OsString,
    args: Vec<OsString>,
    cwd: Option<PathBuf>,
    env: Vec<(OsString, OsString)>,
}

/// How a program ended and what it wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    /// Its exit code; `None` when a signal ended it.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Finished {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

impl Program {
    pub fn new(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
        }
    }

    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<A: Into<OsString>>(mut self, args: impl IntoIterator<Item = A>) -> Self {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    /// Adds one variable to the environment the program inherits.
    pub fn env(mut self, name: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((name.into(), value.into()));
        self
    }

    /// Runs the program to its end, with nothing to read on its input, and returns how it
    /// ended and what it wrote. An error means it could not be started or waited for.
    #[allow(
        clippy::disallowed_methods,
        reason = "the single place a process is started"
    )]
    pub fn output(&self) -> std::io::Result<Finished> {
        self.output_and_pid().map(|(_, finished)| finished)
    }

    /// As [`Program::output`], with the number the system gave the program while it ran.
    #[allow(
        clippy::disallowed_methods,
        reason = "the single place a process is started"
    )]
    pub fn output_and_pid(&self) -> std::io::Result<(u32, Finished)> {
        let mut command = std::process::Command::new(&self.program);
        command
            .args(&self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = &self.cwd {
            command.current_dir(dir);
        }
        for (name, value) in &self.env {
            command.env(name, value);
        }
        let child = while_starting(|| command.spawn())?;
        let pid = child.id();
        let out = child.wait_with_output()?;
        Ok((
            pid,
            Finished {
                code: out.status.code(),
                stdout: out.stdout,
                stderr: out.stderr,
            },
        ))
    }

    /// As [`Program::output`], for a program that reads its input to the end: it is given
    /// these bytes and then the end of its input, so it is never left waiting for more.
    /// They are written beside the reading of what it writes: neither waits on the other.
    #[allow(
        clippy::disallowed_methods,
        reason = "the single place a process is started"
    )]
    pub fn output_given(&self, input: &[u8]) -> std::io::Result<Finished> {
        use std::io::Write;
        let mut command = std::process::Command::new(&self.program);
        command
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = &self.cwd {
            command.current_dir(dir);
        }
        for (name, value) in &self.env {
            command.env(name, value);
        }
        let mut child = while_starting(|| command.spawn())?;
        let to_it = child.stdin.take();
        let out = std::thread::scope(|scope| {
            scope.spawn(move || {
                // A program that ends before it has read everything closes its end: that
                // is its answer, not a failure here. Dropped, the input is at its end.
                if let Some(mut to_it) = to_it {
                    let _ = to_it.write_all(input);
                }
            });
            child.wait_with_output()
        })?;
        Ok(Finished {
            code: out.status.code(),
            stdout: out.stdout,
            stderr: out.stderr,
        })
    }

    /// As [`Program::output`], for a program that must not be waited for longer than `limit`:
    /// one still running then is ended, and `None` is returned. What it wrote is not kept.
    #[allow(
        clippy::disallowed_methods,
        reason = "the single place a process is started"
    )]
    pub fn ended_within(&self, limit: std::time::Duration) -> std::io::Result<Option<i32>> {
        let mut command = std::process::Command::new(&self.program);
        command
            .args(&self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(dir) = &self.cwd {
            command.current_dir(dir);
        }
        for (name, value) in &self.env {
            command.env(name, value);
        }
        let mut child = while_starting(|| command.spawn())?;
        let give_up = std::time::Instant::now() + limit;
        loop {
            if let Some(status) = child.try_wait()? {
                // A program a signal ended has no code: it did not end well.
                return Ok(Some(status.code().unwrap_or(-1)));
            }
            if std::time::Instant::now() >= give_up {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(None);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

/// Lets this program hold as many files open at once as the system allows it. A program
/// started from the desktop is given 256 on macOS, which a host with many terminals and
/// clients can use up; past that it can start no program and read no list of processes.
#[cfg(unix)]
pub fn raise_open_files() {
    use rustix::process::{getrlimit, setrlimit, Resource, Rlimit};
    // More than this macOS gives no one program, whatever the limit says.
    const MOST: u64 = 10_240;
    let now = getrlimit(Resource::Nofile);
    let wanted = now.maximum.map_or(MOST, |most| most.min(MOST));
    if now.current.is_none_or(|current| current >= wanted) {
        return;
    }
    let _ = setrlimit(
        Resource::Nofile,
        Rlimit {
            current: Some(wanted),
            maximum: now.maximum,
        },
    );
}

#[cfg(not(unix))]
pub fn raise_open_files() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_program_is_run_to_its_end_with_its_code_and_both_streams() {
        let done = Program::new("/bin/sh")
            .args(["-c", "printf out; printf err >&2; exit 3"])
            .output()
            .unwrap();
        assert_eq!(done.code, Some(3));
        assert!(!done.success());
        assert_eq!(done.stdout, b"out");
        assert_eq!(done.stderr, b"err");
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_does_not_end_in_time_is_ended_and_said_not_to_have_finished() {
        use std::time::{Duration, Instant};
        let quick = Program::new("/bin/sh").args(["-c", "exit 4"]);
        assert_eq!(quick.ended_within(Duration::from_secs(5)).unwrap(), Some(4));

        let began = Instant::now();
        let stuck = Program::new("/bin/sh").args(["-c", "sleep 30"]);
        assert_eq!(stuck.ended_within(Duration::from_millis(200)).unwrap(), None);
        assert!(began.elapsed() < Duration::from_secs(5), "it was waited for to its end");
    }

    #[cfg(unix)]
    #[test]
    fn it_runs_where_it_is_told_with_what_was_added_to_its_environment() {
        let tmp = tempfile::tempdir().unwrap();
        let done = Program::new("/bin/sh")
            .args(["-c", "pwd -P; printf '%s' \"$CF_PROCESS_TEST\"; cat"])
            .cwd(tmp.path())
            .env("CF_PROCESS_TEST", "handed down")
            .output()
            .unwrap();
        assert!(done.success());
        let text = String::from_utf8(done.stdout).unwrap();
        let here = std::fs::canonicalize(tmp.path()).unwrap();
        assert_eq!(text, format!("{}\nhanded down", here.display()));
    }

    #[test]
    fn a_program_that_is_not_there_is_an_error_not_an_ending() {
        let missing = Program::new("/nonexistent/cf-process-test-program").output();
        assert!(missing.is_err());
    }

    #[test]
    fn one_start_waits_for_another() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let inside = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let inside = Arc::clone(&inside);
                let most = Arc::clone(&most);
                std::thread::spawn(move || {
                    for _ in 0..50 {
                        while_starting(|| {
                            let now = inside.fetch_add(1, Ordering::SeqCst) + 1;
                            most.fetch_max(now, Ordering::SeqCst);
                            std::thread::yield_now();
                            inside.fetch_sub(1, Ordering::SeqCst);
                        });
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(most.load(Ordering::SeqCst), 1);
    }

    #[cfg(unix)]
    #[test]
    fn the_limit_on_open_files_is_raised_as_far_as_the_system_allows() {
        use rustix::process::{getrlimit, Resource};
        raise_open_files();
        let now = getrlimit(Resource::Nofile);
        let allowed = now.maximum.map_or(10_240, |most| most.min(10_240));
        assert!(now.current.is_none_or(|current| current >= allowed), "{now:?}");
    }
}
