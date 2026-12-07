//! What a program started from here keeps of this process's descriptors: its standard
//! streams, and nothing else.
//!
//! macOS cannot open a socket, a pipe or a terminal close-on-exec in one step: std opens one
//! and marks it close-on-exec with a second call, and portable-pty does the same with a
//! terminal. A program another thread starts between the two keeps the descriptor open for as
//! long as it runs. A listener closed here goes on taking connections, a pipe closed here does
//! not reach its end, and a terminal whose window closed never hangs up. In ConsensFlow 3 that
//! held sockets and pipes open across an update's restart (T-929).
//!
//! Two answers, for two kinds of start:
//!
//! - [`hold_only_the_streams`] is for a start this program makes. Between fork and exec the
//!   new process closes every descriptor above the standard streams that is not already
//!   close-on-exec. The close-on-exec ones are left to the exec, because one of them is std's
//!   own pipe that reports a failed exec back to the parent: closing it would make a program
//!   that could not be run look started.
//! - [`close_all_on_exec`] is for a start this program does not make: Tauri's restart of the
//!   app after an update, once the event loop has ended. The app's last code marks every
//!   descriptor it holds close-on-exec, so the new app is left none of them.
//!
//! Linux opens sockets and pipes close-on-exec in one step, so it needs this less; it gets the
//! same guarantee anyway, through `close_range(CLOSE_RANGE_CLOEXEC)` (Linux 5.11) and a scan
//! where that call is missing. Windows passes a child no handle that was not made inheritable
//! and asked for (`bInheritHandles`), so there both are no-ops.

use std::process::Command;

/// Makes `command` start its program holding no descriptor of this process's above the
/// standard streams (0, 1 and 2, which `command` sets up as asked).
///
/// On Unix this adds a `pre_exec` hook, so the program is started by fork and exec; the hook
/// allocates nothing, takes no lock and cannot panic. On Windows it does nothing.
pub fn hold_only_the_streams(command: &mut Command) {
    #[cfg(unix)]
    unix::hold_only_the_streams(command);
    #[cfg(not(unix))]
    let _ = command;
}

/// Makes every descriptor this process holds above the standard streams close-on-exec, so a
/// program started afterwards, by any start (one that is not this crate's, such as Tauri's
/// restart), is left none of them. Meant for a process about to end: a descriptor opened after
/// the sweep is not covered.
///
/// A descriptor closed by another thread during the sweep is skipped. `Err` says how many open
/// descriptors could not be marked, and the last error number.
#[cfg(unix)]
pub fn close_all_on_exec() -> Result<(), String> {
    unix::close_all_on_exec()
}

/// Windows passes no handle a child was not given: there is nothing to sweep.
#[cfg(not(unix))]
pub fn close_all_on_exec() -> Result<(), String> {
    Ok(())
}

#[cfg(unix)]
mod unix {
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    use libc::c_int;

    /// How far a scan of descriptor numbers goes when the system gives no better bound.
    const SCAN_CAP: c_int = 65_536;

    pub(super) fn hold_only_the_streams(command: &mut Command) {
        // SAFETY: the hook runs in the new process between fork and exec, where only
        // async-signal-safe functions may be called. It calls only system calls (`getpid`,
        // `proc_pidinfo`, `getrlimit`, `syscall(close_range)`, `fcntl`, `close`), keeps its
        // listing on the stack, allocates nothing, takes no lock, and has no path that panics.
        unsafe {
            command.pre_exec(|| {
                #[cfg(target_os = "linux")]
                if mark_range_close_on_exec() {
                    // Everything above the streams now closes at the exec.
                    return Ok(());
                }
                each_above_the_streams(let_go);
                Ok(())
            });
        }
    }

    pub(super) fn close_all_on_exec() -> Result<(), String> {
        #[cfg(target_os = "linux")]
        if mark_range_close_on_exec() {
            return Ok(());
        }
        let mut failed = 0usize;
        let mut last_errno = 0;
        each_above_the_streams(|fd| {
            if let Err(errno) = mark(fd) {
                failed += 1;
                last_errno = errno;
            }
        });
        if failed == 0 {
            Ok(())
        } else {
            Err(format!("{failed} open descriptor(s) could not be made close-on-exec (last errno {last_errno})"))
        }
    }

    /// Marks every descriptor from 3 up close-on-exec in one call. `false` on a kernel
    /// without `close_range` or its `CLOSE_RANGE_CLOEXEC` flag (before 5.11), where the caller
    /// goes through them one by one. Async-signal-safe.
    #[cfg(target_os = "linux")]
    fn mark_range_close_on_exec() -> bool {
        // SAFETY: a raw system call on integers alone; on an older kernel it fails with
        // `ENOSYS` or `EINVAL` and changes nothing.
        let done = unsafe {
            libc::syscall(libc::SYS_close_range, 3 as libc::c_uint, libc::c_uint::MAX, libc::CLOSE_RANGE_CLOEXEC)
        };
        done == 0
    }

    /// Does `act` to every descriptor above the standard streams, and to numbers that may be
    /// none (`act` asks first). Async-signal-safe when `act` is: it allocates nothing.
    #[cfg(target_os = "macos")]
    fn each_above_the_streams(mut act: impl FnMut(c_int)) {
        use libc::{c_void, proc_fdinfo};
        use std::mem::size_of;

        /// How many descriptors one listing holds; it is on the stack, for the new process
        /// may not allocate.
        const LISTED: usize = 4096;

        let mut listing = [proc_fdinfo { proc_fd: 0, proc_fdtype: 0 }; LISTED];
        let size = size_of::<proc_fdinfo>();
        // SAFETY: the buffer is `LISTED` records long and the call is told its size in
        // bytes; the system writes no more than that.
        let bytes = unsafe {
            libc::proc_pidinfo(
                libc::getpid(),
                libc::PROC_PIDLISTFDS,
                0,
                listing.as_mut_ptr().cast::<c_void>(),
                (size * LISTED) as c_int,
            )
        };
        let listed = usize::try_from(bytes).map_or(0, |bytes| bytes / size).min(LISTED);
        if listed == 0 {
            // The system would not list them: every number is asked for.
            scan(3, scan_end(), act);
            return;
        }
        let mut highest = 2;
        for entry in &listing[..listed] {
            highest = highest.max(entry.proc_fd);
            if entry.proc_fd > 2 {
                act(entry.proc_fd);
            }
        }
        if listed == LISTED {
            // A full listing may have left some out, above the last it names.
            scan(highest.saturating_add(1), scan_end(), act);
        }
    }

    /// Does `act` to every number above the standard streams up to the scan's bound.
    /// Async-signal-safe when `act` is.
    #[cfg(not(target_os = "macos"))]
    fn each_above_the_streams(act: impl FnMut(c_int)) {
        scan(3, scan_end(), act);
    }

    fn scan(first: c_int, end: c_int, mut act: impl FnMut(c_int)) {
        for fd in first..end {
            act(fd);
        }
    }

    /// Where a scan of numbers ends. On macOS the size of this process's descriptor table,
    /// which every open one is below (the limit on descriptors can be lowered below one that
    /// is open). Otherwise, and when the table's size is not given, the soft
    /// `RLIMIT_NOFILE`, at most [`SCAN_CAP`]. Async-signal-safe.
    fn scan_end() -> c_int {
        #[cfg(target_os = "macos")]
        {
            // SAFETY: no buffer is passed and none is written: the answer is the size a
            // listing of every slot of the table would need.
            let bytes =
                unsafe { libc::proc_pidinfo(libc::getpid(), libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
            let size = std::mem::size_of::<libc::proc_fdinfo>() as c_int;
            if bytes > 0 {
                return bytes / size;
            }
        }
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: `limit` is a valid `rlimit` the call writes into, and nothing else.
        let known = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } == 0;
        if !known || limit.rlim_cur == libc::RLIM_INFINITY {
            return SCAN_CAP;
        }
        c_int::try_from(limit.rlim_cur).map_or(SCAN_CAP, |end| end.min(SCAN_CAP))
    }

    /// Closes `fd` if it is open and not close-on-exec. Async-signal-safe.
    fn let_go(fd: c_int) {
        if fd <= 2 {
            return;
        }
        // SAFETY: `fcntl` is asked about a number and answers -1 for one that is not open.
        // What is closed is the new process's copy of a descriptor the program was not
        // meant to have; the parent's own stays open.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 && flags & libc::FD_CLOEXEC == 0 {
                libc::close(fd);
            }
        }
    }

    /// Makes `fd` close-on-exec if it is open. A number that is not open (`EBADF`, also when
    /// another thread closed it meanwhile) is no failure; any other refusal is its errno.
    fn mark(fd: c_int) -> Result<(), c_int> {
        if fd <= 2 {
            return Ok(());
        }
        // SAFETY: `fcntl` reads and sets the flags of a descriptor number and touches no
        // memory; for a number that is not open it answers -1 with `EBADF`.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags < 0 {
            return not_open_is_fine();
        }
        if flags & libc::FD_CLOEXEC != 0 {
            return Ok(());
        }
        // SAFETY: as above; only the descriptor's flags change.
        let set = unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) };
        if set < 0 {
            return not_open_is_fine();
        }
        Ok(())
    }

    fn not_open_is_fine() -> Result<(), c_int> {
        match std::io::Error::last_os_error().raw_os_error() {
            Some(libc::EBADF) => Ok(()),
            Some(errno) => Err(errno),
            None => Err(0),
        }
    }
}

#[cfg(all(test, unix))]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods,
    reason = "tests start their probes by hand"
)]
mod tests {
    use std::io::Write as _;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::process::{Command, Stdio};
    use std::sync::{Mutex, PoisonError};

    use super::*;

    /// `close_all_on_exec` marks every descriptor of the test process, other tests' too: the
    /// tests that need an inheritable descriptor take this lock with it.
    static SWEEP: Mutex<()> = Mutex::new(());

    /// A pipe whose ends are both inheritable (not close-on-exec).
    fn inheritable_pipe() -> (OwnedFd, OwnedFd) {
        let mut ends = [0; 2];
        // SAFETY: `ends` is two `c_int`s, which `pipe` fills with two new descriptors.
        assert_eq!(unsafe { libc::pipe(ends.as_mut_ptr()) }, 0, "{}", std::io::Error::last_os_error());
        // SAFETY: both were just opened here and nothing else owns them.
        let (read, write) = unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) };
        for fd in [&read, &write] {
            clear_close_on_exec(fd);
        }
        (read, write)
    }

    fn clear_close_on_exec(fd: &OwnedFd) {
        // SAFETY: flags of a descriptor this test owns.
        unsafe {
            let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFD);
            assert!(flags >= 0);
            assert_eq!(libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, flags & !libc::FD_CLOEXEC), 0);
        }
        assert!(!close_on_exec(fd));
    }

    fn close_on_exec(fd: &OwnedFd) -> bool {
        // SAFETY: flags of a descriptor this test owns.
        let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) };
        assert!(flags >= 0);
        flags & libc::FD_CLOEXEC != 0
    }

    /// A shell that says whether `fd` is open in it, echoes its input to its output, and
    /// writes to its error stream. `[` is the shell's own, so the process asked is the shell
    /// itself; `/dev/fd/N` exists only for an open N on macOS and on Linux.
    fn probe(fd: i32) -> Command {
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg(format!(
                "if [ -e /dev/fd/{fd} ]; then echo open; else echo closed; fi; read line; echo \"in:$line\"; echo err >&2"
            ))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn run(mut command: Command) -> (String, String) {
        let mut child = command.spawn().unwrap();
        child.stdin.take().unwrap().write_all(b"hello\n").unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
        (String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
    }

    #[test]
    fn a_program_started_holding_only_the_streams_is_left_no_other_descriptor() {
        let _alone = SWEEP.lock().unwrap_or_else(PoisonError::into_inner);
        let (read, write) = inheritable_pipe();

        // Without the hook the program is left both ends: the probe can see a leak.
        let (stdout, stderr) = run(probe(write.as_raw_fd()));
        assert_eq!(stdout, "open\nin:hello\n");
        assert_eq!(stderr, "err\n");

        let mut command = probe(write.as_raw_fd());
        hold_only_the_streams(&mut command);
        let (stdout, stderr) = run(command);
        assert_eq!(stdout, "closed\nin:hello\n", "the write end was inherited");
        assert_eq!(stderr, "err\n");
        let mut command = probe(read.as_raw_fd());
        hold_only_the_streams(&mut command);
        assert_eq!(run(command).0, "closed\nin:hello\n", "the read end was inherited");

        // This process's own copies are untouched.
        assert!(!close_on_exec(&read) && !close_on_exec(&write));
    }

    /// More descriptors than one listing holds (4,096): those past the listing are found by
    /// the scan above it.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_descriptor_past_a_full_listing_is_not_inherited_either() {
        let _alone = SWEEP.lock().unwrap_or_else(PoisonError::into_inner);
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: `limit` is a valid `rlimit` for the call to fill and then to read.
        unsafe {
            assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit), 0);
            if limit.rlim_cur < 8192 {
                limit.rlim_cur = limit.rlim_max.min(8192);
                assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &limit), 0, "{}", std::io::Error::last_os_error());
            }
        }
        let pipes: Vec<_> = (0..2100).map(|_| inheritable_pipe()).collect();
        let last = pipes.last().unwrap().1.as_raw_fd();
        assert!(last > 4096, "{last}");

        let mut command = probe(last);
        hold_only_the_streams(&mut command);
        assert_eq!(run(command).0, "closed\nin:hello\n", "a descriptor past the listing was inherited");
    }

    #[test]
    fn a_program_that_cannot_be_run_still_fails_to_start() {
        // std reports a failed exec over a close-on-exec pipe, which the hook leaves open.
        let mut command = Command::new("/nonexistent/cf-process-descriptor-probe");
        hold_only_the_streams(&mut command);
        let failed = command.spawn().map(|mut child| child.wait()).unwrap_err();
        assert_eq!(failed.kind(), std::io::ErrorKind::NotFound, "{failed}");
    }

    #[test]
    fn the_sweep_makes_an_inheritable_descriptor_close_on_exec() {
        let _alone = SWEEP.lock().unwrap_or_else(PoisonError::into_inner);
        let (read, write) = inheritable_pipe();
        let file = tempfile::tempfile().unwrap();
        let file = OwnedFd::from(file);
        clear_close_on_exec(&file);

        close_all_on_exec().unwrap();

        assert!(close_on_exec(&read), "the pipe's read end");
        assert!(close_on_exec(&write), "the pipe's write end");
        assert!(close_on_exec(&file), "the file");
        // The standard streams are left as they were: inheritable.
        // SAFETY: flags of the standard input, which this process holds.
        let stdin_flags = unsafe { libc::fcntl(0, libc::F_GETFD) };
        assert!(stdin_flags < 0 || stdin_flags & libc::FD_CLOEXEC == 0);
    }
}
