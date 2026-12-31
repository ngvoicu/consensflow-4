//! The one place a ConsensFlow 4 program starts another process: a program run to its end
//! ([`Program`]), one spoken to line by line within its caller's bound
//! ([`Program::converse`]), and the lock every start takes, a window's program in its terminal
//! included ([`while_starting`]).

mod descriptors;
pub mod identity;
pub mod tree;
#[cfg(windows)]
mod windows;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};

pub use descriptors::{close_all_on_exec, hold_only_the_streams};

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
    inherit_env: bool,
    /// Variables of this program's own environment the started one is not given.
    without: Vec<OsString>,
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

/// What became of a program waited for within a limit ([`Program::outcome_within`]). Only
/// `NotStarted` says that it did nothing: after any other it may have done what it was run for.
#[derive(Debug)]
pub enum CommandOutcome {
    /// It never ran: it is not there, or the system could not start it.
    NotStarted(std::io::Error),
    /// It ended by itself, with its exit code; `None` when a signal ended it.
    Exited(Option<i32>),
    /// It was still running at the limit, and was ended.
    TimedOut,
    /// It was started, and the system could not say what became of it.
    WaitFailed(std::io::Error),
}

impl CommandOutcome {
    /// Waits for `child`, which was started, and ends it at `limit`: never `NotStarted`.
    fn of_started(child: &mut std::process::Child, limit: std::time::Duration) -> Self {
        let give_up = std::time::Instant::now() + limit;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Self::Exited(status.code()),
                Ok(None) => {}
                Err(why) => return Self::WaitFailed(why),
            }
            if std::time::Instant::now() >= give_up {
                let _ = child.kill();
                let _ = child.wait();
                return Self::TimedOut;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

impl Program {
    pub fn new(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
            inherit_env: true,
            without: Vec::new(),
        }
    }

    /// Pass only explicitly supplied variables to the child.
    pub fn clear_env(mut self) -> Self {
        self.inherit_env = false;
        self
    }

    fn configure(&self, command: &mut std::process::Command) {
        if !self.inherit_env {
            command.env_clear();
        }
        if let Some(dir) = &self.cwd {
            command.current_dir(dir);
        }
        for name in &self.without {
            command.env_remove(name);
        }
        for (name, value) in &self.env {
            command.env(name, value);
        }
    }

    /// Leaves one variable of this program's own environment out of the started one's.
    pub fn without(mut self, name: impl Into<OsString>) -> Self {
        self.without.push(name.into());
        self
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
    #[allow(clippy::disallowed_methods, reason = "the single place a process is started")]
    pub fn output(&self) -> std::io::Result<Finished> {
        self.output_and_pid().map(|(_, finished)| finished)
    }

    /// As [`Program::output`], with the number the system gave the program while it ran.
    #[allow(clippy::disallowed_methods, reason = "the single place a process is started")]
    pub fn output_and_pid(&self) -> std::io::Result<(u32, Finished)> {
        let mut command = std::process::Command::new(&self.program);
        command.args(&self.args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        self.configure(&mut command);
        let child = while_starting(|| command.spawn())?;
        let pid = child.id();
        let out = child.wait_with_output()?;
        Ok((pid, Finished { code: out.status.code(), stdout: out.stdout, stderr: out.stderr }))
    }

    /// Starts the program with its input and output piped to the caller, and its errors where
    /// the caller's go, for as long as the caller holds it: a program spoken to, such as ssh
    /// carrying a connection to another computer. The caller waits for it, or ends it.
    #[allow(clippy::disallowed_methods, reason = "the single place a process is started")]
    pub fn spawn_piped(&self) -> std::io::Result<std::process::Child> {
        let mut command = std::process::Command::new(&self.program);
        command.args(&self.args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        self.configure(&mut command);
        while_starting(|| command.spawn())
    }

    /// Starts the program with stdin, stdout, and stderr all piped to the caller (and no console
    /// window on Windows), serialized under [`while_starting`]. Used by persistent SSH transports.
    #[allow(clippy::disallowed_methods, reason = "the single place a process is started")]
    pub fn spawn_piped_all(&self) -> std::io::Result<std::process::Child> {
        let mut command = std::process::Command::new(&self.program);
        command.args(&self.args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        self.configure(&mut command);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        while_starting(|| command.spawn())
    }

    /// Starts the program on Windows with `FILE_FLAG_OVERLAPPED` named-pipe handles for child
    /// `stdin`/`stdout` (synchronous `std::fs::File` handles on the parent side, `CREATE_NO_WINDOW`),
    /// which prevents `Win32-OpenSSH` (`C:\Windows\System32\OpenSSH\ssh.exe`) from deadlocking its
    /// IOCP loop on synchronous anonymous pipes (`RM-16`).
    #[cfg(windows)]
    #[allow(clippy::disallowed_methods, reason = "the single place a process is started")]
    pub fn spawn_piped_win32_ssh(
        &self,
    ) -> std::io::Result<(std::process::Child, std::fs::File, std::fs::File, std::fs::File)> {
        let (parent_stdin, child_stdin) = overlapped_pipe_pair(true)?;
        let (parent_stdout, child_stdout) = overlapped_pipe_pair(false)?;
        let (parent_stderr, child_stderr) = overlapped_pipe_pair(false)?;
        let mut command = std::process::Command::new(&self.program);
        command.args(&self.args).stdin(child_stdin).stdout(child_stdout).stderr(child_stderr);
        self.configure(&mut command);
        {
            use std::os::windows::process::CommandExt as _;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let child = while_starting(|| command.spawn())?;
        Ok((child, parent_stdin, parent_stdout, parent_stderr))
    }

    /// As [`Program::output`], for a program that must not be waited for longer than `limit`:
    /// one still running then is ended, and `None` is returned. What it wrote is not kept.
    pub fn ended_within(&self, limit: std::time::Duration) -> std::io::Result<Option<i32>> {
        match self.outcome_within(limit) {
            // A program a signal ended has no code: it did not end well.
            CommandOutcome::Exited(code) => Ok(Some(code.unwrap_or(-1))),
            CommandOutcome::TimedOut => Ok(None),
            CommandOutcome::NotStarted(why) | CommandOutcome::WaitFailed(why) => Err(why),
        }
    }

    /// As [`Program::ended_within`], telling a program that never started from one that did,
    /// whatever became of it then: what a caller must know before it runs the program again.
    #[allow(clippy::disallowed_methods, reason = "the single place a process is started")]
    pub fn outcome_within(&self, limit: std::time::Duration) -> CommandOutcome {
        let mut command = std::process::Command::new(&self.program);
        command.args(&self.args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        self.configure(&mut command);
        match while_starting(|| command.spawn()) {
            Ok(mut child) => CommandOutcome::of_started(&mut child, limit),
            Err(why) => CommandOutcome::NotStarted(why),
        }
    }
}

impl Program {
    /// As [`Program::ended_within`], keeping what it printed: `None` when it did not end within
    /// `limit` (it is ended: it alone, not what it started), or what it printed could not be read
    /// whole by then. That is read until its output closes, or for a second more after it ended
    /// when something it started holds the output open (a login file's agent). Its errors are not
    /// kept.
    #[allow(clippy::disallowed_methods, reason = "the single place a process is started")]
    pub fn printed_within(&self, limit: std::time::Duration) -> std::io::Result<Option<Finished>> {
        use std::io::Read as _;
        use std::sync::mpsc::RecvTimeoutError;
        use std::time::{Duration, Instant};
        const HELD_OPEN_WAIT: Duration = Duration::from_secs(1);
        let mut command = std::process::Command::new(&self.program);
        command.args(&self.args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        self.configure(&mut command);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let mut child = while_starting(|| command.spawn())?;
        let (chunks, printed) = std::sync::mpsc::channel::<Vec<u8>>();
        if let Some(mut output) = child.stdout.take() {
            // Not joined: something the program started may hold its output open for long.
            std::thread::spawn(move || {
                let mut chunk = [0u8; 4096];
                while let Ok(read) = output.read(&mut chunk) {
                    if read == 0 || chunks.send(chunk[..read].to_vec()).is_err() {
                        return;
                    }
                }
            });
        }
        let give_up = Instant::now() + limit;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() >= give_up {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let mut stdout = Vec::new();
        loop {
            let left = give_up.saturating_duration_since(Instant::now());
            match printed.recv_timeout(left.min(HELD_OPEN_WAIT)) {
                Ok(chunk) if !left.is_zero() => stdout.extend(chunk),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) if left >= HELD_OPEN_WAIT => break,
                Ok(_) | Err(RecvTimeoutError::Timeout) => return Ok(None),
            }
        }
        Ok(Some(Finished { code: status.code(), stdout, stderr: Vec::new() }))
    }
}

/// How much of a conversation's error stream is kept: its last bytes.
const ERRORS_KEPT: usize = 4096;
/// The longest line of a conversation's output that is heard whole.
const LINE_LIMIT: usize = 16 << 20;

/// A program spoken to line by line, for as long as its caller keeps it (a harness asked for
/// its models): what it writes is heard a line at a time, the last of its error stream is kept,
/// and everything it started is ended with it at the end. The caller keeps the bound.
#[derive(Debug)]
pub struct Conversation {
    child: std::process::Child,
    root: Option<tree::Root>,
    input: Option<std::process::ChildStdin>,
    lines: std::sync::mpsc::Receiver<String>,
    errors: std::sync::Arc<Mutex<Kept>>,
    errors_read: Option<std::thread::JoinHandle<()>>,
}

/// The last bytes of a stream, and whether any before them were let go.
#[derive(Debug, Default)]
struct Kept {
    bytes: std::collections::VecDeque<u8>,
    cut: bool,
}

/// What a conversation's program said, or that it said nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard {
    /// One line of its output, without its line end.
    Line(String),
    /// Nothing within the wait.
    Nothing,
    /// Its output is closed: it ended, or will say nothing more.
    Ended,
}

/// How a conversation ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spoken {
    /// Its exit code, where it ended by itself with one.
    pub code: Option<i32>,
    /// It had ended by itself before it was ended.
    pub by_itself: bool,
    /// The last of what it wrote to its error stream.
    pub errors: String,
    /// What it wrote there before those last bytes was let go: its front is not in `errors`.
    pub errors_cut: bool,
}

impl Program {
    /// Starts the program to be spoken to: its input and output piped to the caller, its error
    /// stream's last bytes kept, as the leader of a process group of its own on Unix, so that
    /// [`Conversation::end`] ends whatever it started. On Windows no window is opened for it.
    #[allow(clippy::disallowed_methods, reason = "the single place a process is started")]
    pub fn converse(&self) -> std::io::Result<Conversation> {
        use std::io::{BufRead as _, Read as _};
        let mut command = std::process::Command::new(&self.program);
        command.args(&self.args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        self.configure(&mut command);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            command.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let mut child = while_starting(|| command.spawn())?;
        let root = tree::known(child.id());
        let input = child.stdin.take();
        let (tell, lines) = std::sync::mpsc::channel();
        if let Some(output) = child.stdout.take() {
            std::thread::Builder::new().name("cf-conversation-out".to_owned()).spawn(move || {
                let mut output = std::io::BufReader::new(output);
                let mut line = Vec::new();
                loop {
                    line.clear();
                    match (&mut output).take(LINE_LIMIT as u64).read_until(b'\n', &mut line) {
                        Ok(0) | Err(_) => return,
                        Ok(_) => {
                            while line.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
                                line.pop();
                            }
                            if tell.send(String::from_utf8_lossy(&line).into_owned()).is_err() {
                                return;
                            }
                        }
                    }
                }
            })?;
        }
        let errors = std::sync::Arc::new(Mutex::new(Kept::default()));
        let errors_read = match child.stderr.take() {
            Some(mut stream) => {
                let kept = std::sync::Arc::clone(&errors);
                Some(std::thread::Builder::new().name("cf-conversation-err".to_owned()).spawn(move || {
                    let mut chunk = [0_u8; 4096];
                    while let Ok(n @ 1..) = stream.read(&mut chunk) {
                        let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
                        kept.bytes.extend(chunk.iter().take(n));
                        let over = kept.bytes.len().saturating_sub(ERRORS_KEPT);
                        if over > 0 {
                            kept.cut = true;
                            kept.bytes.drain(..over);
                        }
                    }
                })?)
            }
            None => None,
        };
        Ok(Conversation { child, root, input, lines, errors, errors_read })
    }
}

impl Conversation {
    /// An owner can request the end of this exact process tree while another
    /// thread waits for output. The conversation still reaps its child.
    pub fn root(&self) -> Option<&tree::Root> {
        self.root.as_ref()
    }

    /// The complete prompt was supplied as an argument. Never wait for more on stdin.
    pub fn close_input(&mut self) {
        self.input.take();
    }

    /// Writes `line` and a line end to the program's input.
    ///
    /// # Errors
    /// When its input is closed: it has ended, or stopped reading.
    pub fn say(&mut self, line: &str) -> std::io::Result<()> {
        use std::io::Write as _;
        let input = self
            .input
            .as_mut()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "its input is closed"))?;
        input.write_all(line.as_bytes())?;
        input.write_all(b"\n")?;
        input.flush()
    }

    /// The next line the program writes, waiting at most `within`.
    pub fn hear(&self, within: std::time::Duration) -> Heard {
        match self.lines.recv_timeout(within) {
            Ok(line) => Heard::Line(line),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Heard::Nothing,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Heard::Ended,
        }
    }

    /// Whether the program has ended by itself, waiting at most `within`: for one whose output
    /// closed, so that its own exit code is heard before the conversation is ended.
    pub fn finished_within(&mut self, within: std::time::Duration) -> bool {
        let give_up = std::time::Instant::now() + within;
        loop {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return true;
            }
            if std::time::Instant::now() >= give_up {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Ends the conversation: the program, and whatever it started, are ended if they still
    /// run; then how it ended, and the last of its error stream.
    pub fn end(mut self) -> Spoken {
        drop(self.input.take());
        let ended = self.child.try_wait().ok().flatten();
        let by_itself = ended.is_some();
        if let Some(root) = &self.root {
            // What it started is ended too, whether or not it has ended itself.
            if let tree::Ending::Under(gone) = tree::end(root) {
                let _ = gone.join();
            }
        }
        if !by_itself {
            let _ = self.child.kill();
        }
        let status = match ended {
            Some(status) => Some(status),
            None => self.child.wait().ok(),
        };
        if let Some(reading) = self.errors_read.take() {
            let _ = reading.join();
        }
        let kept = self.errors.lock().unwrap_or_else(PoisonError::into_inner);
        let (front, back) = kept.bytes.as_slices();
        let errors = String::from_utf8_lossy(&[front, back].concat()).into_owned();
        Spoken {
            code: if by_itself { status.and_then(|status| status.code()) } else { None },
            by_itself,
            errors,
            errors_cut: kept.cut,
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
    let _ = setrlimit(Resource::Nofile, Rlimit { current: Some(wanted), maximum: now.maximum });
}

#[cfg(not(unix))]
pub fn raise_open_files() {}

/// Creates a single-instance local Windows named-pipe pair whose child handle is opened with
/// `FILE_FLAG_OVERLAPPED` and `bInheritHandle = TRUE`, while the parent handle stays synchronous
/// and non-inheritable. This satisfies `Win32-OpenSSH`'s IOCP stdio loop without hanging (`RM-16`).
#[cfg(windows)]
fn overlapped_pipe_pair(child_reads: bool) -> std::io::Result<(std::fs::File, Stdio)> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt as _;
    use std::os::windows::io::{FromRawHandle as _, OwnedHandle};
    use std::sync::atomic::{AtomicU64, Ordering};

    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, PIPE_ACCESS_INBOUND,
        PIPE_ACCESS_OUTBOUND,
    };
    use windows_sys::Win32::System::Pipes::{
        CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };

    static SEQ: AtomicU64 = AtomicU64::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let name = format!(r"\\.\pipe\cf4-ssh-io-{}-{n}", std::process::id());
    let wide: Vec<u16> = OsStr::new(&name).encode_wide().chain(std::iter::once(0)).collect();

    let open_mode =
        (if child_reads { PIPE_ACCESS_OUTBOUND } else { PIPE_ACCESS_INBOUND }) | FILE_FLAG_FIRST_PIPE_INSTANCE;
    let pipe_mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;

    // SAFETY: `wide` is NUL-terminated; `CreateNamedPipeW` returns `INVALID_HANDLE_VALUE` on error.
    let server =
        unsafe { CreateNamedPipeW(wide.as_ptr(), open_mode, pipe_mode, 1, 65_536, 65_536, 0, std::ptr::null()) };
    if server == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `server` is a valid, exclusively owned handle just returned by `CreateNamedPipeW`.
    let parent_owned = unsafe { OwnedHandle::from_raw_handle(server) };

    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: 1,
    };
    let access = if child_reads { GENERIC_READ } else { GENERIC_WRITE };
    // SAFETY: `wide` is NUL-terminated and `sa` is initialized for handle inheritance.
    let client = unsafe {
        CreateFileW(wide.as_ptr(), access, 0, &sa, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, std::ptr::null_mut())
    };
    if client == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `client` is a valid, exclusively owned handle just returned by `CreateFileW`.
    let child_owned = unsafe { OwnedHandle::from_raw_handle(client) };
    Ok((std::fs::File::from(parent_owned), Stdio::from(child_owned)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn what_a_program_printed_is_kept_when_it_ends_in_time_and_one_that_does_not_is_ended() {
        let limit = std::time::Duration::from_secs(5);
        let done = Program::new("/bin/sh").args(["-c", "printf out; printf err >&2; exit 2"]).printed_within(limit);
        let done = done.unwrap().unwrap();
        assert_eq!((done.code, done.stdout.as_slice(), done.stderr.is_empty()), (Some(2), b"out".as_slice(), true));
        // Something it started holds its output open for long: what it printed is kept, a
        // second after it ended.
        let began = std::time::Instant::now();
        let held = Program::new("/bin/sh").args(["-c", "printf kept; sleep 30 & exit 0"]).printed_within(limit);
        assert_eq!(held.unwrap().unwrap().stdout, b"kept");
        assert!(began.elapsed() < std::time::Duration::from_secs(4), "{:?}", began.elapsed());
        // One that does not end in time is ended, and nothing is kept.
        let began = std::time::Instant::now();
        let slow = Program::new("/bin/sh")
            .args(["-c", "printf never; exec sleep 30"])
            .printed_within(std::time::Duration::from_millis(300));
        assert!(slow.unwrap().is_none());
        assert!(began.elapsed() < std::time::Duration::from_secs(3), "{:?}", began.elapsed());
    }

    #[cfg(unix)]
    #[test]
    fn what_a_program_printed_is_never_cut_short_by_the_limit() {
        use std::time::Duration;
        // Its output is still open at the limit: more may come.
        let more_to_come = Program::new("/bin/sh").args(["-c", "printf some; (sleep 2; printf more) & exit 0"]);
        assert_eq!(more_to_come.printed_within(Duration::from_millis(300)).unwrap(), None);
        // It ends about when the limit does, sometimes just before and sometimes just after.
        let quick = Program::new("/bin/echo").arg("whole");
        for limit in (0..60).map(Duration::from_millis) {
            if let Some(done) = quick.printed_within(limit).unwrap() {
                assert_eq!((done.code, done.stdout.as_slice()), (Some(0), b"whole\n".as_slice()), "{limit:?}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_program_is_run_to_its_end_with_its_code_and_both_streams() {
        let done = Program::new("/bin/sh").args(["-c", "printf out; printf err >&2; exit 3"]).output().unwrap();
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
    fn a_clean_environment_includes_only_what_the_caller_supplied() {
        let done = Program::new("/usr/bin/env").clear_env().env("ONLY", "explicit").output().unwrap();
        assert_eq!(done.stdout, b"ONLY=explicit\n");
    }

    #[test]
    fn a_program_that_is_not_there_or_has_no_folder_to_run_in_is_said_never_to_have_started() {
        let limit = std::time::Duration::from_secs(5);
        let missing = Program::new("/nonexistent/cf-process-test-program");
        assert!(matches!(missing.outcome_within(limit), CommandOutcome::NotStarted(_)));
        assert!(missing.ended_within(limit).is_err());
        // This test's own program is there; the folder it is to run in is not.
        let nowhere = Program::new(std::env::current_exe().unwrap()).arg("--list").cwd("/nonexistent/cf-process-test");
        assert!(matches!(nowhere.outcome_within(limit), CommandOutcome::NotStarted(_)));
    }

    #[test]
    fn a_program_that_started_is_never_said_not_to_have_whatever_its_code() {
        let limit = std::time::Duration::from_secs(30);
        // This test's own program, on every system: it lists its tests, or refuses its option.
        let this = || Program::new(std::env::current_exe().unwrap());
        assert!(matches!(this().arg("--list").outcome_within(limit), CommandOutcome::Exited(Some(0))));
        let refused = this().arg("--no-such-option").outcome_within(limit);
        assert!(matches!(refused, CommandOutcome::Exited(Some(code)) if code != 0), "{refused:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_started_program_that_is_signalled_stopped_at_its_limit_or_lost_is_told_apart() {
        use std::time::{Duration, Instant};
        let limit = Duration::from_secs(5);
        let signalled = Program::new("/bin/sh").args(["-c", "kill -9 $$"]);
        assert!(matches!(signalled.outcome_within(limit), CommandOutcome::Exited(None)));
        assert_eq!(signalled.ended_within(limit).unwrap(), Some(-1));

        let began = Instant::now();
        let stuck = Program::new("/bin/sh").args(["-c", "exec sleep 30"]);
        assert!(matches!(stuck.outcome_within(Duration::from_millis(200)), CommandOutcome::TimedOut));
        assert!(began.elapsed() < limit, "it was waited for to its end");

        // Its end is taken by another wait before this one asks: it ran, and no more is known.
        let mut child = Program::new("/bin/sh").args(["-c", "exit 0"]).spawn_piped().unwrap();
        let pid = rustix::process::Pid::from_child(&child);
        rustix::process::waitpid(Some(pid), rustix::process::WaitOptions::empty()).unwrap();
        assert!(matches!(CommandOutcome::of_started(&mut child, limit), CommandOutcome::WaitFailed(_)));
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

    #[cfg(unix)]
    #[test]
    fn a_variable_left_out_is_not_handed_down() {
        let done = Program::new("/bin/sh")
            .args(["-c", "printf '%s' \"${HOME:+home}${PATH:+ path}\""])
            .without("HOME")
            .output()
            .unwrap();
        assert_eq!(done.stdout, b" path");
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
    fn a_conversation_writes_lines_and_hears_each_answer_as_a_line() {
        use std::time::Duration;
        let mut talk = Program::new("/bin/sh")
            .args(["-c", "while read l; do printf 'got %s\\r\\n' \"$l\"; done"])
            .converse()
            .unwrap();
        talk.say("a").unwrap();
        talk.say("b").unwrap();
        assert_eq!(talk.hear(Duration::from_secs(5)), Heard::Line("got a".to_owned()));
        assert_eq!(talk.hear(Duration::from_secs(5)), Heard::Line("got b".to_owned()));
        // Nothing more is said: the caller hears nothing, and keeps its own bound.
        assert_eq!(talk.hear(Duration::from_millis(100)), Heard::Nothing);
        let spoken = talk.end();
        assert!(!spoken.by_itself, "{spoken:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_conversation_that_ends_by_itself_says_its_code_and_the_last_of_its_errors() {
        use std::time::Duration;
        let mut talk = Program::new("/bin/sh")
            .args([
                "-c",
                "i=0; while [ $i -lt 2000 ]; do printf 'e%04d\\n' $i >&2; i=$((i+1)); done; echo over; exit 3",
            ])
            .converse()
            .unwrap();
        assert_eq!(talk.hear(Duration::from_secs(5)), Heard::Line("over".to_owned()));
        assert_eq!(talk.hear(Duration::from_secs(5)), Heard::Ended);
        assert!(talk.finished_within(Duration::from_secs(5)));
        let spoken = talk.end();
        assert_eq!((spoken.code, spoken.by_itself, spoken.errors_cut), (Some(3), true, true));
        assert!(spoken.errors.len() <= 4096, "{}", spoken.errors.len());
        assert!(spoken.errors.ends_with("e1999\n"), "{:?}", &spoken.errors[spoken.errors.len() - 20..]);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_whose_output_closed_is_waited_for_and_its_code_kept() {
        use std::time::Duration;
        // It closes its output, and ends a moment later: its code is heard, not taken for one
        // the conversation ended.
        let mut talk =
            Program::new("/bin/sh").args(["-c", "printf 'e\\n' >&2; exec 1>&-; sleep 0.3; exit 5"]).converse().unwrap();
        assert_eq!(talk.hear(Duration::from_secs(5)), Heard::Ended);
        assert!(talk.finished_within(Duration::from_secs(5)));
        let spoken = talk.end();
        assert_eq!((spoken.code, spoken.by_itself, spoken.errors_cut), (Some(5), true, false));
        assert_eq!(spoken.errors, "e\n");
    }

    #[cfg(unix)]
    #[test]
    fn ending_a_conversation_ends_what_its_program_started_too() {
        use std::time::{Duration, Instant};
        let talk = Program::new("/bin/sh").args(["-c", "sleep 60 & echo $!; wait"]).converse().unwrap();
        let Heard::Line(pid) = talk.hear(Duration::from_secs(5)) else { panic!("no pid") };
        let began = Instant::now();
        let spoken = talk.end();
        assert!(!spoken.by_itself);
        assert!(began.elapsed() < Duration::from_secs(10), "it was waited for to its end");
        let gone = (0..50).any(|_| {
            std::thread::sleep(Duration::from_millis(100));
            !Program::new("/bin/kill").args(["-0", pid.as_str()]).output().unwrap().success()
        });
        assert!(gone, "what it started, {pid}, is still running");
    }

    #[test]
    fn a_conversation_with_a_program_that_is_not_there_is_an_error() {
        assert!(Program::new("/nonexistent/cf-process-test-program").converse().is_err());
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
