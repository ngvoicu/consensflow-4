//! What the system itself keeps to tell one process from every other, and whose it is.
//!
//! A process's number is given to another process once it has ended, and its session, its
//! group, its folder, its name and its start time say nothing of where it came from once
//! whoever started it is gone: a command an agent ran in a session of its own, left
//! running when its harness and the host ended, has the system's first process for a
//! parent and nothing of its terminal. The variables it was started with cannot be read
//! from outside either, for a program of the system's own (`/bin/sh`, `/bin/sleep`).
//!
//! macOS keeps three things that do say it, and keeps them after the starter is dead:
//!
//! - a **unique id** for each process, never given to another while the machine stays up;
//! - the unique id of whoever **started** it (lost only when it starts another program
//!   itself after its starter has ended);
//! - a **version**, counted up at each fork and each start of a program, and the version of
//!   whoever **forked** it, which it keeps whatever it does afterwards.
//!
//! So a process is known to have come from a terminal's program when it names, as its
//! starter or its forker, an identity that was written down while that program lived.
//! This module only reads. It ends nothing.
//!
//! Read with `proc_pidinfo` and its flavor 17 (`PROC_PIDUNIQIDENTIFIERINFO`), which the
//! system's headers keep private; its layout is from Apple's published kernel source, and
//! [`works`] tries it on a child of this program's own before anything trusts it. On any
//! other system nothing is read and [`works`] says no.

/// One process as the system tells it from every other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub pid: u32,
    /// Never given to another process while the machine stays up.
    pub unique: u64,
    /// The unique id of whoever started it.
    pub starter: u64,
    /// With the number, one process at one moment: counted up at each fork and each start
    /// of a program.
    pub version: u32,
    /// The version of whoever forked it, kept whatever it does afterwards.
    pub forker_version: u32,
}

#[cfg(target_os = "macos")]
mod sys {
    use std::ffi::{c_int, c_void};

    /// `struct proc_uniqidentifierinfo` (xnu, `bsd/sys/proc_info.h`): 56 bytes.
    #[repr(C)]
    #[derive(Default)]
    pub struct UniqueIdentifierInfo {
        pub uuid: [u8; 16],
        pub uniqueid: u64,
        pub puniqueid: u64,
        pub idversion: i32,
        pub orig_ppidversion: i32,
        pub reserve3: u64,
        pub reserve4: u64,
    }

    pub const PROC_PIDUNIQIDENTIFIERINFO: c_int = 17;

    extern "C" {
        /// From the system's own library, which every program on macOS is linked with.
        pub fn proc_pidinfo(
            pid: c_int,
            flavor: c_int,
            arg: u64,
            buffer: *mut c_void,
            buffersize: c_int,
        ) -> c_int;
    }
}

/// The identity of the process with this number now; `None` when there is none, when it is
/// another person's and may not be read, or on a system that has no such reading.
#[cfg(target_os = "macos")]
pub fn of(pid: u32) -> Option<Identity> {
    use std::ffi::{c_int, c_void};
    let mut info = sys::UniqueIdentifierInfo::default();
    let size = c_int::try_from(std::mem::size_of::<sys::UniqueIdentifierInfo>()).ok()?;
    // SAFETY: `info` is a plain struct of the size given, alive for the call, and the
    // system writes at most that many bytes into it; nothing else is touched.
    let wrote = unsafe {
        sys::proc_pidinfo(
            c_int::try_from(pid).ok()?,
            sys::PROC_PIDUNIQIDENTIFIERINFO,
            0,
            std::ptr::from_mut(&mut info).cast::<c_void>(),
            size,
        )
    };
    // All of it or nothing: a short answer is no answer.
    (wrote == size && info.uniqueid != 0).then(|| Identity {
        pid,
        unique: info.uniqueid,
        starter: info.puniqueid,
        version: info.idversion.cast_unsigned(),
        forker_version: info.orig_ppidversion.cast_unsigned(),
    })
}

#[cfg(not(target_os = "macos"))]
pub fn of(_pid: u32) -> Option<Identity> {
    None
}

/// What names this run of the machine: unique ids and versions begin again when it is
/// started, so what was written down in another run names nothing in this one.
#[cfg(target_os = "macos")]
pub fn boot() -> Option<String> {
    let done = crate::Program::new("/usr/sbin/sysctl")
        .args(["-n", "kern.bootsessionuuid"])
        .output()
        .ok()?;
    let id = String::from_utf8_lossy(&done.stdout).trim().to_owned();
    (done.success() && !id.is_empty()).then_some(id)
}

#[cfg(not(target_os = "macos"))]
pub fn boot() -> Option<String> {
    None
}

/// Whether the reading can be trusted here: tried on a child of this program's own, which
/// must name this program as its starter and as its forker. The layout read is the
/// system's private one, and a system that changed it would fail this.
#[cfg(unix)]
pub fn works() -> bool {
    let Some(me) = of(std::process::id()) else {
        return false;
    };
    // A child of our own, held by its handle and ended by it: nothing else is signalled.
    #[allow(
        clippy::disallowed_methods,
        reason = "a child of this program's own, to try the reading on"
    )]
    let child = crate::while_starting(|| {
        std::process::Command::new("/bin/sleep")
            .arg("5")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
    });
    let Ok(mut child) = child else {
        return false;
    };
    let its = of(child.id());
    let _ = child.kill();
    let _ = child.wait();
    its.is_some_and(|its| {
        its.unique != me.unique && its.starter == me.unique && its.forker_version == me.version
    })
}

#[cfg(not(unix))]
pub fn works() -> bool {
    false
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn the_layout_is_the_systems_and_the_reading_holds_on_a_child_of_our_own() {
        assert_eq!(std::mem::size_of::<sys::UniqueIdentifierInfo>(), 56);
        assert!(works());
        assert!(boot().is_some_and(|id| id.len() >= 32), "{:?}", boot());
        // No such process: nothing is read.
        assert_eq!(of(0x7fff_fff0), None);
    }

    #[test]
    fn a_process_keeps_naming_who_started_and_forked_it_after_that_one_is_gone() {
        // A shell starts a command in a session of its own and ends; the command goes on,
        // with the system's first process for a parent. It still names the shell.
        let pid_file = std::env::temp_dir().join(format!("cf4-identity-{}.pid", std::process::id()));
        let _ = std::fs::remove_file(&pid_file);
        let script = format!(
            "echo $$ > {0}.shell; perl -MPOSIX -e 'POSIX::setsid(); open(F, \">\", $ARGV[0]); print F $$; close F; sleep 20' {0} < /dev/null > /dev/null 2>&1 &\n\
             while [ ! -s {0} ]; do sleep 0.05; done; sleep 0.3",
            pid_file.display()
        );
        // The shell is read while it lives: started here on a thread, with its number left
        // in a file as it begins.
        let shell_file = pid_file.with_extension("pid.shell");
        let _ = std::fs::remove_file(&shell_file);
        let run = std::thread::spawn(move || crate::Program::new("/bin/sh").args(["-c", &script]).output());
        let number = |file: &std::path::Path| -> Option<u32> { std::fs::read_to_string(file).ok()?.trim().parse().ok() };
        let mut shell = None;
        for _ in 0..200 {
            shell = number(&shell_file).and_then(of);
            if shell.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let shell = shell.expect("the shell was not read while it lived");
        run.join().unwrap().unwrap();
        let left = number(&pid_file).expect("the command's number");
        // The shell is gone, and its number names nothing of it any more.
        assert_ne!(of(shell.pid).map(|now| now.unique), Some(shell.unique));
        let its = of(left).expect("the command is still running");
        assert_eq!(its.forker_version, shell.version, "who forked it");
        assert_eq!(its.starter, shell.unique, "who started it");
        // Ended by its own number, which this test wrote and has just read as its own.
        let _ = crate::Program::new("kill").args(["-9", &left.to_string()]).output();
        let _ = std::fs::remove_file(&pid_file);
        let _ = std::fs::remove_file(&shell_file);
    }
}
