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
//! starter or its forker, an identity that was written down while that program lived:
//! [`theirs`] is that rule, the one place it is written.
//!
//! A process is asked to end, or ended, by its number **and** its version together
//! ([`ask_to_end`], [`end_now`]): the system delivers the signal only while both are that
//! process's own. A number that has passed to another process, or a process that has
//! since started another program, is not reached: whoever signals reads again and judges
//! again. Nothing here chooses whom to signal.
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

        /// The number of every process, written into `buffer`; how many there are, when
        /// asked with no buffer. (`libproc.h`, public.)
        pub fn proc_listallpids(buffer: *mut c_void, buffersize: c_int) -> c_int;

        /// Sends a signal to the process a token names: its number in the sixth of the
        /// token's eight words, its version in the eighth. Nought when it was sent, else
        /// the system's error number (`ESRCH`, 3: no process has that number and version).
        /// (`libproc.h`, public.)
        pub fn proc_signal_with_audittoken(audittoken: *mut [u32; 8], sig: c_int) -> c_int;
    }

    pub const ESRCH: c_int = 3;
    pub const SIGKILL: c_int = 9;
    pub const SIGTERM: c_int = 15;
}

/// How a signal sent to one process, by its number and version, went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sent {
    /// The system delivered it to that very process.
    Delivered,
    /// No process has that number and version now: it has ended, or has started another
    /// program since it was read, or the number is another process's.
    NotThere,
    /// The system refused, or this system has no such sending.
    Refused,
}

#[cfg(target_os = "macos")]
fn send(its: &Identity, signal: std::ffi::c_int) -> Sent {
    // Never the system's first processes, and never this program.
    if its.pid <= 1 || its.pid == std::process::id() {
        return Sent::Refused;
    }
    let mut token: [u32; 8] = [0, 0, 0, 0, 0, its.pid, 0, its.version];
    // SAFETY: the token is eight words of this function's own, alive for the call; the
    // system only reads it.
    match unsafe { sys::proc_signal_with_audittoken(&raw mut token, signal) } {
        0 => Sent::Delivered,
        sys::ESRCH => Sent::NotThere,
        _ => Sent::Refused,
    }
}

/// Asks the process with this number and version to end (`TERM`).
#[cfg(target_os = "macos")]
pub fn ask_to_end(its: &Identity) -> Sent {
    send(its, sys::SIGTERM)
}

/// Ends the process with this number and version without asking (`KILL`).
#[cfg(target_os = "macos")]
pub fn end_now(its: &Identity) -> Sent {
    send(its, sys::SIGKILL)
}

#[cfg(not(target_os = "macos"))]
pub fn ask_to_end(_its: &Identity) -> Sent {
    Sent::Refused
}

#[cfg(not(target_os = "macos"))]
pub fn end_now(_its: &Identity) -> Sent {
    Sent::Refused
}

/// Whether the sending can be trusted here: tried on a child of this program's own. With
/// another version than its own the child must not be reached; with its own it must end.
#[cfg(target_os = "macos")]
pub fn signals_work() -> bool {
    #[allow(
        clippy::disallowed_methods,
        reason = "a child of this program's own, to try the sending on"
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
    let works = of(child.id()).is_some_and(|its| {
        let another = Identity {
            version: its.version.wrapping_add(1),
            ..its
        };
        let spared = ask_to_end(&another) == Sent::NotThere
            && matches!(child.try_wait(), Ok(None))
            && of(its.pid).is_some_and(|now| now.unique == its.unique);
        spared && ask_to_end(&its) == Sent::Delivered
    });
    if !works {
        let _ = child.kill();
    }
    // Ended by the signal it was sent, and by nothing else.
    let ended = child.wait();
    works && ended.is_ok_and(|status| !status.success())
}

#[cfg(not(target_os = "macos"))]
pub fn signals_work() -> bool {
    false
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

/// The number of every process there is now; `None` when the system would not say.
#[cfg(target_os = "macos")]
pub fn numbers() -> Option<Vec<u32>> {
    use std::ffi::{c_int, c_void};
    // Asked for how many there are, then for them with room for those started meanwhile;
    // asked again, with more room, for as long as the room was filled.
    let mut room = 256;
    for _ in 0..4 {
        // SAFETY: with no buffer the system writes nothing and says how many there are.
        let count = unsafe { sys::proc_listallpids(std::ptr::null_mut(), 0) };
        let count = usize::try_from(count).ok().filter(|count| *count > 0)?;
        let mut pids: Vec<c_int> = vec![0; count + room];
        let size = c_int::try_from(pids.len() * std::mem::size_of::<c_int>()).ok()?;
        // SAFETY: `pids` is alive for the call and is `size` bytes long, which is what the
        // system is told; it writes at most that.
        let got = unsafe { sys::proc_listallpids(pids.as_mut_ptr().cast::<c_void>(), size) };
        let got = usize::try_from(got).ok().filter(|got| *got > 0)?;
        if got < pids.len() {
            pids.truncate(got);
            return Some(
                pids.into_iter()
                    .filter_map(|pid| u32::try_from(pid).ok())
                    .filter(|pid| *pid > 0)
                    .collect(),
            );
        }
        room *= 4;
    }
    None
}

#[cfg(not(target_os = "macos"))]
pub fn numbers() -> Option<Vec<u32>> {
    None
}

/// Every process there is now, each as the system tells it from every other. Each one's
/// number, ids and versions are read in one asking: they are of one process, whichever
/// has the number at that moment.
pub fn all() -> Option<Vec<Identity>> {
    Some(numbers()?.into_iter().filter_map(of).collect())
}

/// The processes in the session `leader` leads, while it lives: what runs on a terminal
/// whose program it is, whoever started each. Each is taken only if it is in that session
/// before and after it is read, with the leader still the one it was: a number that has
/// passed to another process in between is not taken for it.
#[cfg(unix)]
pub fn in_session_of(leader: &Identity) -> Vec<Identity> {
    let in_it = |pid: u32| crate::tree::session_of(pid) == Some(leader.pid);
    let still_leads = || of(leader.pid).is_some_and(|now| now.unique == leader.unique);
    if !still_leads() {
        return Vec::new();
    }
    numbers()
        .unwrap_or_default()
        .into_iter()
        .filter(|pid| in_it(*pid))
        .filter_map(of)
        .filter(|its| in_it(its.pid) && still_leads())
        .collect()
}

#[cfg(not(unix))]
pub fn in_session_of(_leader: &Identity) -> Vec<Identity> {
    Vec::new()
}

/// One process as it was written down while it could be seen: its unique id, and its
/// version then.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Seen {
    pub unique: u64,
    pub version: u32,
}

/// How far apart, in unique ids, a process and the one whose version it names as its
/// forker's may be. A version is 32 bits, counted up at each fork and each start of a
/// program, and begins again at nought when they are used up (seen on a busy Mac: about
/// forty million a day, so a hundred days). A unique id is counted up at each fork and
/// never begins again; so two processes this close in unique ids are of one round of
/// versions, with room for four starts of a program to each fork.
const NEAR: u64 = 1 << 30;

/// Of the processes there are now (`live`), those that are of the ones written down
/// (`seen`): the rule that says whose a process is, for whoever writes them down and for
/// whoever looks for what a terminal left.
///
/// A process is theirs when it **is** one that was written down (its unique id is one of
/// theirs: no other process has had it in this run of the machine); when whoever
/// **started** it is one of them; when whoever **forked** it is one of them (it names a
/// version one of them had, and came after it, near enough for the version to be of the
/// same round); or when whoever started or forked it is itself theirs by this rule, and
/// running. Nothing else: not a name, a folder, a command line, a terminal's name, a
/// number.
///
/// `not` is whoever asks, by its unique id: it is never named, and nothing is theirs
/// through it. (A host that was started from inside what a terminal left would otherwise
/// find itself, and every terminal it starts, among the leftovers.)
pub fn theirs(live: &[Identity], seen: &[Seen], not: Option<u64>) -> Vec<Identity> {
    use std::collections::{HashMap, HashSet};
    let forked_by = |versions: &HashMap<u32, Vec<u64>>, p: &Identity| {
        versions.get(&p.forker_version).is_some_and(|forkers| {
            forkers
                .iter()
                .any(|forker| *forker < p.unique && p.unique - forker < NEAR)
        })
    };
    let mut uniques: HashSet<u64> = seen.iter().map(|seen| seen.unique).collect();
    let mut versions: HashMap<u32, Vec<u64>> = HashMap::new();
    for seen in seen {
        versions.entry(seen.version).or_default().push(seen.unique);
    }
    if let Some(not) = not {
        uniques.remove(&not);
        for forkers in versions.values_mut() {
            forkers.retain(|forker| *forker != not);
        }
    }
    let mut named: Vec<Identity> = Vec::new();
    let mut named_ids: HashSet<u64> = HashSet::new();
    loop {
        let before = named.len();
        for p in live {
            if Some(p.unique) == not || named_ids.contains(&p.unique) {
                continue;
            }
            // Whoever started a process came before it: a unique id is counted up.
            let started_by_one = p.starter < p.unique && uniques.contains(&p.starter);
            if uniques.contains(&p.unique) || started_by_one || forked_by(&versions, p) {
                named_ids.insert(p.unique);
                named.push(*p);
            }
        }
        if named.len() == before {
            return named;
        }
        // What was just named vouches, as it is now, for what it started and forked.
        for p in &named[before..] {
            uniques.insert(p.unique);
            versions.entry(p.version).or_default().push(p.unique);
        }
    }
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

    fn one(pid: u32, unique: u64, starter: u64, version: u32, forker_version: u32) -> Identity {
        Identity { pid, unique, starter, version, forker_version }
    }

    #[test]
    fn a_process_is_theirs_by_being_one_or_by_who_started_or_forked_it_however_far_down() {
        // Written down while its terminal lived: the harness (unique 100), once as it was
        // forked (version 7) and once after it started its program (version 9).
        let seen = [Seen { unique: 100, version: 7 }, Seen { unique: 100, version: 9 }];
        let live = [
            // The harness itself, were it still running.
            one(10, 100, 50, 9, 3),
            // A command it started: it names the harness as its starter.
            one(11, 110, 100, 12, 9),
            // What that command started, and what that one started: theirs through it.
            one(12, 120, 110, 14, 12),
            one(13, 130, 120, 16, 14),
            // A command that started another program after the harness had ended: its
            // starter is the system's first process now; it still names who forked it.
            one(14, 140, 1, 18, 9),
            // Someone else's: started by a shell of the person's, in the same folder or not.
            one(15, 150, 60, 20, 19),
            one(16, 160, 150, 22, 20),
            // The system's first process, which everything orphaned names as its parent.
            one(1, 1, 0, 1, 0),
        ];
        let named: Vec<u32> = theirs(&live, &seen, None).iter().map(|p| p.pid).collect();
        assert_eq!(named.len(), 5, "{named:?}");
        for pid in [10, 11, 12, 13, 14] {
            assert!(named.contains(&pid), "{pid} of {named:?}");
        }
        // Nothing written down: nothing is theirs.
        assert!(theirs(&live, &[], None).is_empty());
    }

    #[test]
    fn a_version_from_another_round_and_a_starter_that_came_later_name_nobody() {
        let seen = [Seen { unique: 100, version: 9 }];
        // The same version, handed out again after all of them were used up: the process
        // that names it came a round of versions later.
        let far = one(20, 100 + NEAR + 5, 1, 30, 9);
        // A process older than the one written down cannot have been forked by it.
        let older = one(21, 90, 1, 4, 9);
        // One that names it as its starter, and came before it: not so.
        let before = one(22, 95, 100, 5, 2);
        assert!(theirs(&[far, older, before], &seen, None).is_empty());
        // Near, and after it: forked by it.
        let near = one(23, 100 + NEAR - 1, 1, 31, 9);
        assert_eq!(theirs(&[near], &seen, None), [near]);
    }

    #[test]
    fn whoever_asks_is_never_named_and_nothing_is_theirs_through_it() {
        // A host started by a command that a terminal left: the host is that command's
        // child, and the terminals it starts are the host's.
        let seen = [Seen { unique: 100, version: 9 }];
        let leftover = one(11, 110, 100, 12, 9);
        let host = one(30, 300, 110, 40, 12);
        let its_terminal = one(31, 310, 300, 42, 40);
        let named = theirs(&[leftover, host, its_terminal], &seen, Some(300));
        assert_eq!(named, [leftover]);
        // And were the host itself written down by mistake, it vouches for nothing.
        let seen = [Seen { unique: 300, version: 40 }];
        assert!(theirs(&[host, its_terminal], &seen, Some(300)).is_empty());
    }

    #[test]
    fn every_process_is_read_and_no_two_are_told_alike() {
        let all = all().expect("the system's list");
        assert!(all.len() > 10, "{}", all.len());
        let me = of(std::process::id()).unwrap();
        assert!(all.contains(&me));
        let mut uniques: Vec<u64> = all.iter().map(|p| p.unique).collect();
        let mut versions: Vec<u32> = all.iter().map(|p| p.version).collect();
        uniques.sort_unstable();
        versions.sort_unstable();
        let (ids, vers) = (uniques.len(), versions.len());
        uniques.dedup();
        versions.dedup();
        assert_eq!((uniques.len(), versions.len()), (ids, vers), "two processes told alike");
        // This program is theirs who wrote down whoever started it, and not theirs who
        // wrote down nobody of its line.
        let by_starter = [Seen { unique: me.starter, version: 0 }];
        assert!(theirs(&all, &by_starter, None).contains(&me));
        assert!(!theirs(&all, &[Seen { unique: u64::MAX - 1, version: 0 }], None).contains(&me));
        assert!(!theirs(&all, &by_starter, Some(me.unique)).contains(&me));
    }

    #[test]
    fn a_signal_reaches_a_process_only_by_its_own_number_and_version() {
        assert!(signals_work());
        // A process that has started another program since it was read is not reached by
        // what was read: whoever signals reads again.
        let file = std::env::temp_dir().join(format!("cf4-identity-signal-{}.pid", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let script = format!("echo $$ > {}; sleep 0.4; exec /bin/sleep 20", file.display());
        let run = std::thread::spawn(move || crate::Program::new("/bin/sh").args(["-c", &script]).output());
        let number = || -> Option<u32> { std::fs::read_to_string(&file).ok()?.trim().parse().ok() };
        let mut as_shell = None;
        for _ in 0..200 {
            as_shell = number().and_then(of);
            if as_shell.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let as_shell = as_shell.expect("the shell was not read");
        std::thread::sleep(std::time::Duration::from_millis(900));
        assert_eq!(ask_to_end(&as_shell), Sent::NotThere);
        let as_sleep = of(as_shell.pid).expect("it runs on, as another program");
        assert_eq!(as_sleep.unique, as_shell.unique);
        assert_eq!(end_now(&as_sleep), Sent::Delivered);
        let done = run.join().unwrap().unwrap();
        assert!(!done.success(), "it was not ended");
        // Gone: nothing has its unique id now, and a signal by what was read reaches nobody.
        assert_ne!(of(as_sleep.pid).map(|now| now.unique), Some(as_sleep.unique));
        assert_eq!(end_now(&as_sleep), Sent::NotThere);
        // Never this program, never the system's first process.
        assert_eq!(ask_to_end(&of(std::process::id()).unwrap()), Sent::Refused);
        assert_eq!(ask_to_end(&one(1, 1, 0, 1, 0)), Sent::Refused);
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn a_process_keeps_its_unique_id_and_gets_a_new_version_when_it_starts_another_program() {
        let file = std::env::temp_dir().join(format!("cf4-identity-exec-{}.pid", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let script = format!("echo $$ > {}; sleep 0.4; exec /bin/sleep 3", file.display());
        let run = std::thread::spawn(move || crate::Program::new("/bin/sh").args(["-c", &script]).output());
        let number = || -> Option<u32> { std::fs::read_to_string(&file).ok()?.trim().parse().ok() };
        let mut as_shell = None;
        for _ in 0..200 {
            as_shell = number().and_then(of);
            if as_shell.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let as_shell = as_shell.expect("the shell was not read");
        std::thread::sleep(std::time::Duration::from_millis(900));
        let as_sleep = of(as_shell.pid).expect("it is still running, as another program");
        assert_eq!(as_sleep.unique, as_shell.unique);
        assert_ne!(as_sleep.version, as_shell.version);
        assert_eq!(as_sleep.forker_version, as_shell.forker_version);
        // Its session is this test program's, which leads none of its own here or does:
        // either way the shell is in whatever session this program is in.
        run.join().unwrap().unwrap();
        let _ = std::fs::remove_file(&file);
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
