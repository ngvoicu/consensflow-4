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
        pub fn proc_pidinfo(pid: c_int, flavor: c_int, arg: u64, buffer: *mut c_void, buffersize: c_int) -> c_int;

        /// The number of every process, written into `buffer`; how many there are, when
        /// asked with no buffer. (`libproc.h`, public.)
        pub fn proc_listallpids(buffer: *mut c_void, buffersize: c_int) -> c_int;

        /// Sends a signal to the process a token names: its number in the sixth of the
        /// token's eight words, its version in the eighth. Nought when it was sent, else
        /// the system's error number (`ESRCH`, 3: no process has that number and version).
        /// (`libproc.h`, public.)
        pub fn proc_signal_with_audittoken(audittoken: *mut [u32; 8], sig: c_int) -> c_int;
    }

    /// `PROC_PIDVNODEPATHINFO`: a process's working folder and root folder, each as what
    /// the system says of the folder (`struct vnode_info`, 152 bytes) and its path
    /// (`MAXPATHLEN`, 1024 bytes). (`sys/proc_info.h`, public.)
    pub const PROC_PIDVNODEPATHINFO: c_int = 9;
    pub const VNODE_INFO: usize = 152;
    pub const PATH_MAX: usize = 1024;
    pub const VNODE_PATH_INFO: usize = 2 * (VNODE_INFO + PATH_MAX);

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

/// Packs a monotonic start timestamp (42 bits) and process ID (22 bits) into a collision-free
/// per-boot unique identifier used by Linux (`/proc/<pid>/stat` starttime) and Windows
/// (`GetProcessTimes` creation time) process identity implementations (`ARCH-28`).
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) fn encode_time_unique(time_units: u64, pid: u32) -> u64 {
    ((time_units & 0x03ff_ffff_ffff) << 22) | (u64::from(pid) & 0x003f_ffff)
}

/// Parsed Linux `/proc/<pid>/stat` fields needed for live identity and zombie/orphan-group
/// verification, scanning from the last `')'` so process names containing spaces or parentheses
/// are parsed unambiguously (`ARCH-28`, `T-1725`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LinuxProcStat {
    is_dead_or_zombie: bool,
    ppid: u32,
    pgrp: u32,
    starttime: u64,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_linux_proc_stat_full(contents: &str) -> Option<LinuxProcStat> {
    let after_comm = contents.rsplit_once(')')?.1;
    let mut fields = after_comm.split_whitespace();
    let state = fields.next()?;
    let is_dead_or_zombie = matches!(state, "Z" | "X" | "x");
    let ppid: u32 = fields.next()?.parse().ok()?;
    let pgrp: u32 = fields.next()?.parse().ok()?;
    // Field 5 is pgrp (index 2 after ')'); field 22 is starttime (index 19 after ')').
    let starttime: u64 = fields.nth(16)?.parse().ok()?;
    Some(LinuxProcStat { is_dead_or_zombie, ppid, pgrp, starttime })
}

/// Parses Linux `/proc/<pid>/stat` extracting `(ppid, starttime_ticks)` for live processes,
/// rejecting zombie/dead states (`Z`, `X`, `x`) and handling arbitrary process names containing
/// spaces or parentheses by scanning from the last `')'` (`ARCH-28`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_linux_proc_stat(contents: &str) -> Option<(u32, u64)> {
    let stat = parse_linux_proc_stat_full(contents)?;
    (!stat.is_dead_or_zombie).then_some((stat.ppid, stat.starttime))
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn linux_identity_matches(pid: u32, starttime: u64, unique: u64, version: u32) -> bool {
    encode_time_unique(starttime, pid) == unique && ((starttime as u32) ^ pid) == version
}

/// Result of inspecting a recorded Linux process-group leader after [`of`] returned `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxRecordedLeaderState {
    /// `/proc/<pid>/stat` is still present as a zombie/dead (`Z`/`X`/`x`) process matching the
    /// exact recorded `(unique, version)` (never a reused PID).
    ///
    /// Only `ZombieMatching { has_live_group_members: true }` proves the recorded leader still
    /// owns its process group and authorizes signalling live helpers in `group`.
    ZombieMatching {
        /// Whether at least one live (non-zombie/dead) process currently runs in the recorded
        /// process group (`group == pid`, `pgrp == group`, `starttime >= leader.starttime`).
        has_live_group_members: bool,
    },
    /// `/proc/<pid>/stat` is absent (already reaped), `confirmed_same_boot` holds, `group == pid`,
    /// `(unique, version)` is a valid Linux identity encoding for `pid`, and at least one live
    /// process currently runs in `group` with `starttime >= recorded_leader_starttime`.
    ///
    /// Ownership is UNCONFIRMED because PGID `pid` could have been reused on the same boot and
    /// its new leader also reaped. Callers MUST NEVER signal this process group without
    /// independent surviving ownership proof; retain recovery state safely until the group
    /// empties ([`Self::GoneOrReused`]) or after reboot (`T-1728`).
    ReapedWithUnconfirmedGroupMembers,
    /// `/proc/<pid>/stat` belongs to a different/reused process, or the leader is gone with no
    /// live members in its process group, or this platform is not Linux.
    GoneOrReused,
}

impl LinuxRecordedLeaderState {
    /// Whether `/proc/<pid>/stat` positively proves this exact recorded leader still owns its
    /// process group and has live helper processes that may be signalled.
    ///
    /// Returns `true` ONLY for [`Self::ZombieMatching { has_live_group_members: true }`].
    /// Leaderless groups ([`Self::ReapedWithUnconfirmedGroupMembers`]) NEVER authorize signalling
    /// because a reused-then-reaped PGID on the same boot cannot be distinguished from an orphaned
    /// group without independent surviving ownership proof (`T-1728`).
    #[must_use]
    pub const fn authorizes_group_signal(self) -> bool {
        matches!(self, Self::ZombieMatching { has_live_group_members: true })
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, Clone, Copy)]
struct LinuxLeaderQuery {
    pid: u32,
    group: u32,
    unique: u64,
    version: u32,
    confirmed_same_boot: bool,
    exclude_pid: u32,
    exclude_pgrp: Option<u32>,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn classify_linux_recorded_leader(
    query: LinuxLeaderQuery,
    leader_stat: Option<LinuxProcStat>,
    other_procs: impl IntoIterator<Item = (u32, LinuxProcStat)>,
) -> LinuxRecordedLeaderState {
    if query.pid <= 1 || query.pid == query.exclude_pid {
        return LinuxRecordedLeaderState::GoneOrReused;
    }
    let leader_starttime = query.unique >> 22;
    if !linux_identity_matches(query.pid, leader_starttime, query.unique, query.version) {
        return LinuxRecordedLeaderState::GoneOrReused;
    }
    let owns_safe_group = query.group == query.pid
        && query.group > 1
        && query.group != query.exclude_pid
        && query.exclude_pgrp != Some(query.group);

    let has_live_member = |min_starttime: u64| -> bool {
        owns_safe_group
            && other_procs.into_iter().any(|(pid, p)| {
                pid > 1
                    && pid != query.exclude_pid
                    && pid != query.pid
                    && !p.is_dead_or_zombie
                    && p.pgrp == query.group
                    && p.starttime >= min_starttime
            })
    };

    match leader_stat {
        Some(stat) => {
            if !stat.is_dead_or_zombie
                || !linux_identity_matches(query.pid, stat.starttime, query.unique, query.version)
            {
                return LinuxRecordedLeaderState::GoneOrReused;
            }
            let has_live_group_members = has_live_member(stat.starttime);
            LinuxRecordedLeaderState::ZombieMatching { has_live_group_members }
        }
        None => {
            if query.confirmed_same_boot && owns_safe_group && has_live_member(leader_starttime) {
                return LinuxRecordedLeaderState::ReapedWithUnconfirmedGroupMembers;
            }
            LinuxRecordedLeaderState::GoneOrReused
        }
    }
}

#[cfg(target_os = "linux")]
fn read_linux_proc_stat(pid: u32) -> Option<LinuxProcStat> {
    let contents = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_linux_proc_stat_full(&contents)
}

/// Inspects Linux `/proc` when [`of`] returned `None` for a recorded process-group leader so
/// orphan cleanup can terminate live helpers still running in a confirmed matching zombie leader's
/// process group, while reporting already-reaped leaderless groups with live members as
/// unconfirmed (never signalling them) and rejecting reused or mismatched PIDs (`T-1725`, `T-1728`).
#[cfg(target_os = "linux")]
pub fn inspect_linux_recorded_leader(
    pid: u32,
    group: u32,
    recorded_unique: u64,
    recorded_version: u32,
    confirmed_same_boot: bool,
) -> LinuxRecordedLeaderState {
    let me = std::process::id();
    if pid <= 1 || pid == me {
        return LinuxRecordedLeaderState::GoneOrReused;
    }
    let leader_starttime = recorded_unique >> 22;
    if !linux_identity_matches(pid, leader_starttime, recorded_unique, recorded_version) {
        return LinuxRecordedLeaderState::GoneOrReused;
    }
    let my_pgrp = read_linux_proc_stat(me).map(|s| s.pgrp);
    let owns_safe_group = group == pid && group > 1 && group != me && my_pgrp != Some(group);
    let leader_stat = read_linux_proc_stat(pid);

    match leader_stat {
        Some(stat) => {
            if !stat.is_dead_or_zombie
                || !linux_identity_matches(pid, stat.starttime, recorded_unique, recorded_version)
            {
                return LinuxRecordedLeaderState::GoneOrReused;
            }
            if !owns_safe_group {
                return LinuxRecordedLeaderState::ZombieMatching { has_live_group_members: false };
            }
        }
        None => {
            if !confirmed_same_boot || !owns_safe_group {
                return LinuxRecordedLeaderState::GoneOrReused;
            }
        }
    }

    let other_procs: Vec<(u32, LinuxProcStat)> = numbers()
        .unwrap_or_default()
        .into_iter()
        .filter(|&p| p > 1 && p != me && p != pid)
        .filter_map(|p| read_linux_proc_stat(p).map(|st| (p, st)))
        .collect();
    let verdict = classify_linux_recorded_leader(
        LinuxLeaderQuery {
            pid,
            group,
            unique: recorded_unique,
            version: recorded_version,
            confirmed_same_boot,
            exclude_pid: me,
            exclude_pgrp: my_pgrp,
        },
        leader_stat,
        other_procs,
    );
    // Re-verify `/proc/<pid>/stat` after scanning `/proc` to prevent any PID-reuse TOCTOU race
    // where `pid` was allocated to a different process (or our matching zombie was reaped) while
    // we scanned `/proc`.
    match read_linux_proc_stat(pid) {
        Some(after)
            if !after.is_dead_or_zombie
                || !linux_identity_matches(pid, after.starttime, recorded_unique, recorded_version) =>
        {
            return LinuxRecordedLeaderState::GoneOrReused;
        }
        None if verdict.authorizes_group_signal() => {
            return LinuxRecordedLeaderState::ReapedWithUnconfirmedGroupMembers;
        }
        _ => {}
    }
    verdict
}

/// Non-Linux stub returning [`LinuxRecordedLeaderState::GoneOrReused`].
#[cfg(not(target_os = "linux"))]
pub fn inspect_linux_recorded_leader(
    _pid: u32,
    _group: u32,
    _recorded_unique: u64,
    _recorded_version: u32,
    _confirmed_same_boot: bool,
) -> LinuxRecordedLeaderState {
    LinuxRecordedLeaderState::GoneOrReused
}

#[cfg(target_os = "linux")]
fn linux_send(its: &Identity, sig: rustix::process::Signal) -> Sent {
    if its.pid <= 1 || its.pid == std::process::id() {
        return Sent::Refused;
    }
    let Some(now) = of(its.pid) else {
        return Sent::NotThere;
    };
    if now.unique != its.unique || now.version != its.version {
        return Sent::NotThere;
    }
    let Some(pid) = i32::try_from(its.pid).ok().and_then(rustix::process::Pid::from_raw) else {
        return Sent::Refused;
    };
    match rustix::process::kill_process(pid, sig) {
        Ok(()) => Sent::Delivered,
        Err(rustix::io::Errno::SRCH) => Sent::NotThere,
        Err(_) => Sent::Refused,
    }
}

#[cfg(target_os = "linux")]
pub fn ask_to_end(its: &Identity) -> Sent {
    linux_send(its, rustix::process::Signal::TERM)
}

#[cfg(target_os = "linux")]
pub fn end_now(its: &Identity) -> Sent {
    linux_send(its, rustix::process::Signal::KILL)
}

#[cfg(windows)]
pub fn ask_to_end(its: &Identity) -> Sent {
    crate::windows::terminate_verified(its.pid, its.unique, its.version)
}

#[cfg(windows)]
pub fn end_now(its: &Identity) -> Sent {
    crate::windows::terminate_verified(its.pid, its.unique, its.version)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn ask_to_end(_its: &Identity) -> Sent {
    Sent::Refused
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn end_now(_its: &Identity) -> Sent {
    Sent::Refused
}

/// Whether the sending can be trusted here: tried on a child of this program's own. With
/// another version than its own the child must not be reached; with its own it must end.
#[cfg(target_os = "macos")]
pub fn signals_work() -> bool {
    #[allow(clippy::disallowed_methods, reason = "a child of this program's own, to try the sending on")]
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
        let another = Identity { version: its.version.wrapping_add(1), ..its };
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

#[cfg(target_os = "linux")]
pub fn signals_work() -> bool {
    let sleep_bin = if std::path::Path::new("/bin/sleep").is_file() { "/bin/sleep" } else { "/usr/bin/sleep" };
    #[allow(clippy::disallowed_methods, reason = "a child of this program's own, to try the sending on")]
    let child = crate::while_starting(|| {
        std::process::Command::new(sleep_bin)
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
        let another = Identity { version: its.version.wrapping_add(1), ..its };
        let spared = ask_to_end(&another) == Sent::NotThere
            && matches!(child.try_wait(), Ok(None))
            && of(its.pid).is_some_and(|now| now.unique == its.unique);
        spared && ask_to_end(&its) == Sent::Delivered
    });
    if !works {
        let _ = child.kill();
    }
    let ended = child.wait();
    works && ended.is_ok_and(|status| !status.success())
}

#[cfg(windows)]
pub fn signals_work() -> bool {
    #[allow(clippy::disallowed_methods, reason = "a child of this program's own, to try the sending on")]
    let child = crate::while_starting(|| {
        std::process::Command::new("cmd.exe")
            .args(["/c", "ping -n 6 127.0.0.1 > nul"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
    });
    let Ok(mut child) = child else {
        return false;
    };
    let works = of(child.id()).is_some_and(|its| {
        let another = Identity { version: its.version.wrapping_add(1), ..its };
        let spared = ask_to_end(&another) == Sent::NotThere
            && matches!(child.try_wait(), Ok(None))
            && of(its.pid).is_some_and(|now| now.unique == its.unique);
        spared && ask_to_end(&its) == Sent::Delivered
    });
    if !works {
        let _ = child.kill();
    }
    let ended = child.wait();
    works && ended.is_ok_and(|status| !status.success())
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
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

#[cfg(target_os = "linux")]
fn linux_raw(pid: u32) -> Option<(u32, u64, u64, u32)> {
    let contents = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (ppid, starttime) = parse_linux_proc_stat(&contents)?;
    let unique = encode_time_unique(starttime, pid);
    let version = (starttime as u32) ^ pid;
    Some((ppid, starttime, unique, version))
}

#[cfg(target_os = "linux")]
pub fn of(pid: u32) -> Option<Identity> {
    if pid == 0 {
        return None;
    }
    let (ppid, starttime, unique, version) = linux_raw(pid)?;
    let (starter, forker_version) = if ppid > 0 && ppid != pid {
        linux_raw(ppid)
            .filter(|(_, parent_start, parent_unique, _)| *parent_start <= starttime && *parent_unique < unique)
            .map_or((0, 0), |(_, _, parent_unique, parent_version)| (parent_unique, parent_version))
    } else {
        (0, 0)
    };
    Some(Identity { pid, unique, starter, version, forker_version })
}

#[cfg(windows)]
fn windows_identity(pid: u32, ppid: u32, started: impl Fn(u32) -> Option<u64>) -> Option<Identity> {
    if pid == 0 {
        return None;
    }
    let creation = started(pid)?;
    let unique = encode_time_unique(creation >> 10, pid);
    let version = (creation & 0xffff_ffff) as u32;
    let (starter, forker_version) = if ppid > 0 && ppid != pid {
        started(ppid)
            .filter(|&parent_creation| parent_creation <= creation)
            .map(|parent_creation| {
                (encode_time_unique(parent_creation >> 10, ppid), (parent_creation & 0xffff_ffff) as u32)
            })
            .filter(|(parent_unique, _)| *parent_unique < unique)
            .unwrap_or((0, 0))
    } else {
        (0, 0)
    };
    Some(Identity { pid, unique, starter, version, forker_version })
}

#[cfg(windows)]
pub fn of(pid: u32) -> Option<Identity> {
    if pid == 0 {
        return None;
    }
    let ppid = crate::windows::listed()?.into_iter().find(|(p, _)| *p == pid).map(|(_, ppid)| ppid).unwrap_or(0);
    windows_identity(pid, ppid, crate::windows::started)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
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
            return Some(pids.into_iter().filter_map(|pid| u32::try_from(pid).ok()).filter(|pid| *pid > 0).collect());
        }
        room *= 4;
    }
    None
}

#[cfg(target_os = "linux")]
pub fn numbers() -> Option<Vec<u32>> {
    let entries = std::fs::read_dir("/proc").ok()?;
    let mut pids = Vec::new();
    for entry in entries.flatten() {
        if let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()).filter(|&p| p > 0) {
            pids.push(pid);
        }
    }
    (!pids.is_empty()).then_some(pids)
}

#[cfg(windows)]
pub fn numbers() -> Option<Vec<u32>> {
    let pids: Vec<u32> = crate::windows::listed()?.into_iter().map(|(pid, _)| pid).filter(|&p| p > 0).collect();
    (!pids.is_empty()).then_some(pids)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn numbers() -> Option<Vec<u32>> {
    None
}

/// Every process there is now, each as the system tells it from every other. Each one's
/// number, ids and versions are read in one asking: they are of one process, whichever
/// has the number at that moment.
#[cfg(not(windows))]
pub fn all() -> Option<Vec<Identity>> {
    Some(numbers()?.into_iter().filter_map(of).collect())
}

/// Every process there is now, read from one process-list snapshot on Windows so callers do not
/// pay O(N^2) `CreateToolhelp32Snapshot` calls on busy machines.
#[cfg(windows)]
pub fn all() -> Option<Vec<Identity>> {
    let entries: Vec<(u32, u32)> = crate::windows::listed()?.into_iter().filter(|(pid, _)| *pid > 0).collect();
    if entries.is_empty() {
        return None;
    }
    let starts: std::collections::HashMap<u32, u64> =
        entries.iter().filter_map(|&(pid, _)| Some((pid, crate::windows::started(pid)?))).collect();
    Some(
        entries
            .into_iter()
            .filter_map(|(pid, ppid)| windows_identity(pid, ppid, |p| starts.get(&p).copied()))
            .collect(),
    )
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

/// Processes in the sessions led by `leaders`, computed from a single `live` process snapshot.
/// Each matched process is re-verified in that session with its leader still alive so PID reuse
/// between the snapshot and verification is never attributed to a leader.
#[cfg(unix)]
pub fn sessions_from(live: &[Identity], leaders: &[Identity]) -> std::collections::HashMap<u64, Vec<Identity>> {
    use std::collections::HashMap;
    let live_leaders: HashMap<u32, Identity> = leaders
        .iter()
        .copied()
        .filter(|leader| of(leader.pid).is_some_and(|now| now.unique == leader.unique))
        .map(|leader| (leader.pid, leader))
        .collect();
    if live_leaders.is_empty() {
        return HashMap::new();
    }
    let mut out: HashMap<u64, Vec<Identity>> = HashMap::new();
    for its in live {
        let Some(sid) = crate::tree::session_of(its.pid) else {
            continue;
        };
        let Some(leader) = live_leaders.get(&sid) else {
            continue;
        };
        if of(its.pid).is_some_and(|now| now.unique == its.unique)
            && crate::tree::session_of(its.pid) == Some(leader.pid)
            && of(leader.pid).is_some_and(|now| now.unique == leader.unique)
        {
            out.entry(leader.unique).or_default().push(*its);
        }
    }
    out
}

#[cfg(not(unix))]
pub fn sessions_from(_live: &[Identity], _leaders: &[Identity]) -> std::collections::HashMap<u64, Vec<Identity>> {
    std::collections::HashMap::new()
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
/// A process is theirs when:
///
/// 1. it **is** one that was written down (its unique id is one of theirs: no other
///    process has had it in this run of the machine); or
/// 2. whoever **started** or **forked** it is one that was written down and **runs no
///    more** (for a forker: it names a version one of them had, and came after it, near
///    enough for the version to be of the same round); or
/// 3. whoever started or forked it **is running**, is itself theirs by this rule, and
///    **vouches** for what it starts.
///
/// Nothing else: not a name, a command line, a terminal's name, a number.
///
/// `vouches` is asked of a running process that is theirs, and says whether what it starts
/// is theirs too; a process that runs no more is not asked. The host asks this rule twice:
/// while a terminal lives, every one of its processes vouches (what a terminal started, and
/// what that started, is the terminal's, as ConsensFlow 3's close takes it); when a member
/// is started again, none does: what a leftover that runs no more had started is named,
/// what one that still runs has started is not spoken of unless it was written down
/// itself, and neither is taken for the member's own through its starter.
///
/// `not` is whoever asks, by its unique id: it is never named, and nothing is theirs
/// through it. (A host that was started from inside what a terminal left would otherwise
/// find itself, and every terminal it starts, among the leftovers.)
pub fn theirs(
    live: &[Identity],
    seen: &[Seen],
    not: Option<u64>,
    vouches: &dyn Fn(&Identity) -> bool,
) -> Vec<Identity> {
    use std::collections::{HashMap, HashSet};
    let running: HashMap<u64, &Identity> = live.iter().map(|p| (p.unique, p)).collect();
    // What was written down, but for whoever asks: by unique id, and by version.
    let written: HashSet<u64> = seen.iter().map(|seen| seen.unique).filter(|unique| Some(*unique) != not).collect();
    let mut by_version: HashMap<u32, Vec<u64>> = HashMap::new();
    for seen in seen.iter().filter(|seen| Some(seen.unique) != not) {
        by_version.entry(seen.version).or_default().push(seen.unique);
    }
    let mut named: Vec<Identity> = Vec::new();
    let mut named_ids: HashSet<u64> = HashSet::new();
    // Whether each running one of theirs vouches: asked once.
    let mut asked: HashMap<u64, bool> = HashMap::new();
    loop {
        let before = named.len();
        for p in live {
            if Some(p.unique) == not || named_ids.contains(&p.unique) {
                continue;
            }
            // Through `by`, which started or forked `p`: one that runs no more and was
            // written down; or one that runs, is theirs, and vouches.
            let mut through = |by: u64| match running.get(&by) {
                None => written.contains(&by),
                Some(by) => named_ids.contains(&by.unique) && *asked.entry(by.unique).or_insert_with(|| vouches(by)),
            };
            // Whoever started or forked a process came before it: a unique id is counted
            // up. A version is believed only from one that is near.
            let came_from = |by: u64| by < p.unique && p.unique - by < NEAR;
            let started = p.starter < p.unique && Some(p.starter) != not && through(p.starter);
            let mut forked = || {
                // By a version that was written down, or the version one of theirs has now.
                let of_written = by_version.get(&p.forker_version).into_iter().flatten().copied();
                let of_named = named.iter().filter(|by| by.version == p.forker_version).map(|by| by.unique);
                let forkers: Vec<u64> = of_written.chain(of_named).collect();
                forkers.into_iter().any(|by| came_from(by) && through(by))
            };
            if written.contains(&p.unique) || started || forked() {
                named_ids.insert(p.unique);
                named.push(*p);
            }
        }
        if named.len() == before {
            return named;
        }
    }
}

/// Of what was written down, what still matters: a process that runs, or one that a
/// running process names as whoever started or forked it. The rest names nothing any
/// more and never will (nothing can be started by a process that is gone), and can be
/// forgotten.
pub fn still_matter(live: &[Identity], seen: &[Seen]) -> Vec<Seen> {
    use std::collections::HashSet;
    let (mut uniques, mut starters, mut forkers) = (HashSet::new(), HashSet::new(), HashSet::new());
    for p in live {
        uniques.insert(p.unique);
        starters.insert(p.starter);
        forkers.insert(p.forker_version);
    }
    seen.iter()
        .filter(|seen| {
            uniques.contains(&seen.unique) || starters.contains(&seen.unique) || forkers.contains(&seen.version)
        })
        .copied()
        .collect()
}

/// Where a process works: its working folder, as the system has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Folder {
    /// It works here.
    In(std::path::PathBuf),
    /// It runs no more: its number is nobody's, or another process's.
    Gone,
    /// It runs, and the system would not say where (another person's process).
    Unknown,
}

/// The working folder of the very process `its` is: read between two readings of who has
/// the number, so that a folder is never taken for the process when the number has passed
/// to another. (`proc_pidinfo`, flavor 9, `PROC_PIDVNODEPATHINFO`, public: about twenty
/// microseconds.)
#[cfg(target_os = "macos")]
pub fn folder_of(its: &Identity) -> Folder {
    use std::ffi::{c_int, c_void};
    let is_still = || of(its.pid).is_some_and(|now| now.unique == its.unique);
    if !is_still() {
        return Folder::Gone;
    }
    let mut info = vec![0_u8; sys::VNODE_PATH_INFO];
    let (Ok(pid), Ok(size)) = (c_int::try_from(its.pid), c_int::try_from(info.len())) else {
        return Folder::Unknown;
    };
    // SAFETY: `info` is alive for the call and is `size` bytes long, which is what the
    // system is told; it writes at most that.
    let wrote =
        unsafe { sys::proc_pidinfo(pid, sys::PROC_PIDVNODEPATHINFO, 0, info.as_mut_ptr().cast::<c_void>(), size) };
    if !is_still() {
        return Folder::Gone;
    }
    if wrote != size {
        return Folder::Unknown;
    }
    // The working folder's path follows what the system says of the folder itself, and
    // ends at a NUL.
    let path = &info[sys::VNODE_INFO..sys::VNODE_INFO + sys::PATH_MAX];
    let end = path.iter().position(|&b| b == 0).unwrap_or(path.len());
    if end == 0 {
        return Folder::Unknown;
    }
    let path = {
        use std::os::unix::ffi::OsStrExt;
        std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&path[..end]))
    };
    // The path is believed only when the folder at it is the folder the system means (its
    // device and number, which stand first in the answer). A path longer than the answer
    // has room for comes back as another path; a folder that was removed has none.
    let (device, number) = (
        u32::from_ne_bytes([info[0], info[1], info[2], info[3]]),
        u64::from_ne_bytes([info[8], info[9], info[10], info[11], info[12], info[13], info[14], info[15]]),
    );
    let is_that_folder = std::fs::metadata(&path).is_ok_and(|found| {
        use std::os::unix::fs::MetadataExt;
        // The device as the thirty-two bits it is on both sides: one side is given signed.
        found.ino() == number && found.dev() as u32 == device
    });
    if is_that_folder {
        Folder::In(path)
    } else {
        Folder::Unknown
    }
}

#[cfg(target_os = "linux")]
pub fn folder_of(its: &Identity) -> Folder {
    let is_still = || of(its.pid).is_some_and(|now| now.unique == its.unique);
    if !is_still() {
        return Folder::Gone;
    }
    let cwd = std::fs::read_link(format!("/proc/{}/cwd", its.pid));
    if !is_still() {
        return Folder::Gone;
    }
    match cwd {
        Ok(path) => Folder::In(path),
        Err(_) => Folder::Unknown,
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn folder_of(_its: &Identity) -> Folder {
    Folder::Unknown
}

/// What names this run of the machine: unique ids and versions begin again when it is
/// started, so what was written down in another run names nothing in this one.
#[cfg(target_os = "macos")]
pub fn boot() -> Option<String> {
    let done = crate::Program::new("/usr/sbin/sysctl").args(["-n", "kern.bootsessionuuid"]).output().ok()?;
    let id = String::from_utf8_lossy(&done.stdout).trim().to_owned();
    (done.success() && !id.is_empty()).then_some(id)
}

#[cfg(target_os = "linux")]
pub fn boot() -> Option<String> {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let trimmed = id.trim().to_owned();
    (!trimmed.is_empty()).then_some(trimmed)
}

#[cfg(windows)]
pub fn boot() -> Option<String> {
    #[repr(C)]
    struct SystemTimeOfDayInformation {
        boot_time: i64,
        current_time: i64,
        time_zone_bias: i64,
        time_zone_id: u32,
        reserved: u32,
        boot_time_bias: u64,
        sleep_time_bias: u64,
    }
    #[link(name = "ntdll")]
    extern "system" {
        fn NtQuerySystemInformation(
            info_class: u32,
            info: *mut std::ffi::c_void,
            length: u32,
            return_length: *mut u32,
        ) -> i32;
    }
    const SYSTEM_TIMEOFDAY_INFORMATION: u32 = 3;
    let mut info = SystemTimeOfDayInformation {
        boot_time: 0,
        current_time: 0,
        time_zone_bias: 0,
        time_zone_id: 0,
        reserved: 0,
        boot_time_bias: 0,
        sleep_time_bias: 0,
    };
    let size = u32::try_from(std::mem::size_of::<SystemTimeOfDayInformation>()).ok()?;
    // SAFETY: `info` is a plain-data struct of `size` bytes; `NtQuerySystemInformation` writes at most `size` bytes.
    let status = unsafe {
        NtQuerySystemInformation(
            SYSTEM_TIMEOFDAY_INFORMATION,
            std::ptr::from_mut(&mut info).cast(),
            size,
            std::ptr::null_mut(),
        )
    };
    if status < 0 || info.boot_time == 0 {
        return None;
    }
    let stable_boot = (info.boot_time as u64).wrapping_sub(info.boot_time_bias);
    Some(format!("win-boot-{stable_boot:016x}"))
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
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
    let sleep_bin = if std::path::Path::new("/bin/sleep").is_file() { "/bin/sleep" } else { "/usr/bin/sleep" };
    // A child of our own, held by its handle and ended by it: nothing else is signalled.
    #[allow(clippy::disallowed_methods, reason = "a child of this program's own, to try the reading on")]
    let child = crate::while_starting(|| {
        std::process::Command::new(sleep_bin)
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
    its.is_some_and(|its| its.unique != me.unique && its.starter == me.unique && its.forker_version == me.version)
}

#[cfg(windows)]
pub fn works() -> bool {
    let Some(me) = of(std::process::id()) else {
        return false;
    };
    #[allow(clippy::disallowed_methods, reason = "a child of this program's own, to try the reading on")]
    let child = crate::while_starting(|| {
        std::process::Command::new("cmd.exe")
            .args(["/c", "ping -n 6 127.0.0.1 > nul"])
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
    its.is_some_and(|its| its.unique != me.unique && its.starter == me.unique && its.forker_version == me.version)
}

#[cfg(not(any(unix, windows)))]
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
        let named: Vec<u32> = theirs(&live, &seen, None, &|_| true).iter().map(|p| p.pid).collect();
        assert_eq!(named.len(), 5, "{named:?}");
        for pid in [10, 11, 12, 13, 14] {
            assert!(named.contains(&pid), "{pid} of {named:?}");
        }
        // Nothing written down: nothing is theirs.
        assert!(theirs(&live, &[], None, &|_| true).is_empty());
    }

    #[test]
    fn a_server_that_lives_on_does_not_make_the_jobs_it_runs_for_others_theirs() {
        // A terminal's harness (100, gone) started a build server (200), which was seen
        // and written down, and lives on. It runs a job (300) for someone else, in their
        // folder; that job starts a compiler (310). The server works in a folder of its
        // own and does not vouch: the job and the compiler are the caller's.
        let seen = [Seen { unique: 100, version: 9 }, Seen { unique: 200, version: 20 }];
        let server = one(20, 200, 100, 20, 9);
        let job = one(30, 300, 200, 30, 20);
        let compiler = one(31, 310, 300, 32, 30);
        let live = [server, job, compiler];
        let does_not_vouch = |its: &Identity| its.unique != 200;
        assert_eq!(theirs(&live, &seen, None, &does_not_vouch), [server]);
        // Were the server one that vouches (it works in the member's own folder), they are.
        assert_eq!(theirs(&live, &seen, None, &|_| true).len(), 3);
        // A shell that was never written down, theirs through the harness that is gone,
        // which vouches: what it started is theirs; if it does not vouch, it alone is.
        let shell = one(40, 400, 100, 40, 9);
        let command = one(41, 410, 400, 42, 40);
        assert_eq!(theirs(&[shell, command], &seen, None, &|_| true), [shell, command]);
        assert_eq!(theirs(&[shell, command], &seen, None, &|_| false), [shell]);
        // What was started by one that was written down and runs no more is theirs,
        // whatever anyone would vouch for: nobody is there to ask.
        assert_eq!(theirs(&[job], &[Seen { unique: 200, version: 20 }], None, &|_| false), [job]);
        // Forked by the server, with another starter since (it started another program
        // after the server... which still runs): the server is asked all the same.
        let forked = one(50, 500, 1, 52, 20);
        assert!(theirs(&[server, forked], &seen, None, &does_not_vouch).iter().all(|p| p.unique != 500));
        assert!(theirs(&[server, forked], &seen, None, &|_| true).contains(&forked));
    }

    #[test]
    fn what_was_written_down_matters_while_it_runs_or_a_running_process_names_it() {
        let seen = [
            Seen { unique: 100, version: 9 },  // gone, and a running process names it as its starter
            Seen { unique: 200, version: 20 }, // running
            Seen { unique: 300, version: 30 }, // gone, and one names its version as its forker's
            Seen { unique: 400, version: 40 }, // gone, and nothing names it
        ];
        let live = [one(20, 200, 100, 20, 9), one(60, 600, 1, 60, 30)];
        assert_eq!(still_matter(&live, &seen), seen[..3]);
        assert!(still_matter(&[], &seen).is_empty());
    }

    #[test]
    fn where_a_process_works_is_read_for_that_very_process() {
        let me = of(std::process::id()).unwrap();
        let here = std::fs::canonicalize(std::env::current_dir().unwrap()).unwrap();
        assert_eq!(folder_of(&me), Folder::In(here));
        // A number that is another process's by now, or nobody's: gone.
        let not_me = Identity { unique: me.unique + 1, ..me };
        assert_eq!(folder_of(&not_me), Folder::Gone);
        assert_eq!(folder_of(&one(0x7fff_fff0, 1, 0, 1, 0)), Folder::Gone);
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
        assert!(theirs(&[far, older, before], &seen, None, &|_| true).is_empty());
        // Near, and after it: forked by it.
        let near = one(23, 100 + NEAR - 1, 1, 31, 9);
        assert_eq!(theirs(&[near], &seen, None, &|_| true), [near]);
    }

    #[test]
    fn whoever_asks_is_never_named_and_nothing_is_theirs_through_it() {
        // A host started by a command that a terminal left: the host is that command's
        // child, and the terminals it starts are the host's.
        let seen = [Seen { unique: 100, version: 9 }];
        let leftover = one(11, 110, 100, 12, 9);
        let host = one(30, 300, 110, 40, 12);
        let its_terminal = one(31, 310, 300, 42, 40);
        let named = theirs(&[leftover, host, its_terminal], &seen, Some(300), &|_| true);
        assert_eq!(named, [leftover]);
        // And were the host itself written down by mistake, it vouches for nothing.
        let seen = [Seen { unique: 300, version: 40 }];
        assert!(theirs(&[host, its_terminal], &seen, Some(300), &|_| true).is_empty());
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
        assert!(theirs(&all, &by_starter, None, &|_| true).contains(&me));
        assert!(!theirs(&all, &[Seen { unique: u64::MAX - 1, version: 0 }], None, &|_| true).contains(&me));
        assert!(!theirs(&all, &by_starter, Some(me.unique), &|_| true).contains(&me));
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
        let number =
            |file: &std::path::Path| -> Option<u32> { std::fs::read_to_string(file).ok()?.trim().parse().ok() };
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

#[cfg(test)]
mod cross_platform_tests {
    use super::*;

    #[test]
    fn parses_linux_proc_stat_including_spaces_and_parens_in_comm() {
        let stat = "4242 (my (weird) proc) S 1001 4242 1001 0 -1 4194304 100 0 0 0 1 2 0 0 20 0 1 0 987654 12345 67";
        assert_eq!(parse_linux_proc_stat(stat), Some((1001, 987654)));
        assert_eq!(parse_linux_proc_stat("malformed"), None);
    }

    #[test]
    fn rejects_linux_zombie_and_dead_proc_stat_states_while_accepting_live_states() {
        for dead in ["Z", "X", "x"] {
            let stat =
                format!("4242 (sleep) {dead} 1001 4242 1001 0 -1 4194304 100 0 0 0 1 2 0 0 20 0 1 0 987654 12345 67");
            assert_eq!(parse_linux_proc_stat(&stat), None, "state {dead:?} must be rejected as dead/zombie");
        }
        for live in ["S", "R", "D", "T"] {
            let stat =
                format!("4242 (sleep) {live} 1001 4242 1001 0 -1 4194304 100 0 0 0 1 2 0 0 20 0 1 0 987654 12345 67");
            assert_eq!(parse_linux_proc_stat(&stat), Some((1001, 987654)), "live state {live:?} must parse");
        }
    }

    #[test]
    fn encodes_monotonic_time_unique_ids_for_linux_and_windows() {
        let parent = encode_time_unique(1_000, 500);
        let child = encode_time_unique(1_001, 200);
        assert!(parent < child);
        assert_ne!(encode_time_unique(1_000, 500), encode_time_unique(1_000, 501));
    }

    #[test]
    fn classifies_linux_zombie_and_reaped_leaders_while_blocking_pid_reuse() {
        let leader_pid = 4242_u32;
        let leader_start = 987_654_u64;
        let unique = encode_time_unique(leader_start, leader_pid);
        let version = (leader_start as u32) ^ leader_pid;

        let make_stat = |pid: u32, comm: &str, state: &str, ppid: u32, pgrp: u32, start: u64| {
            let line = format!(
                "{pid} ({comm}) {state} {ppid} {pgrp} 1001 0 -1 4194304 100 0 0 0 1 2 0 0 20 0 1 0 {start} 12345 67"
            );
            parse_linux_proc_stat_full(&line).expect("synthetic /proc stat must parse")
        };

        let matching_zombie = make_stat(leader_pid, "node (adapter)", "Z", 1001, leader_pid, leader_start);
        let live_helper = make_stat(4243, "chrome (gpu)", "S", 1, leader_pid, leader_start + 5);
        let zombie_helper = make_stat(4244, "chrome", "Z", 1, leader_pid, leader_start + 5);
        let older_unrelated = make_stat(4245, "other", "S", 1, leader_pid, leader_start - 1);
        let other_group_proc = make_stat(4246, "unrelated", "S", 1, 9000, leader_start + 10);

        let base_query = LinuxLeaderQuery {
            pid: leader_pid,
            group: leader_pid,
            unique,
            version,
            confirmed_same_boot: true,
            exclude_pid: 9999,
            exclude_pgrp: Some(9999),
        };

        // 1. Matching zombie leader + live helper in recorded group -> ZombieMatching { has_live_group_members: true }.
        let zombie_with_helper = classify_linux_recorded_leader(
            base_query,
            Some(matching_zombie),
            [(4243, live_helper), (4246, other_group_proc)],
        );
        assert_eq!(zombie_with_helper, LinuxRecordedLeaderState::ZombieMatching { has_live_group_members: true });
        assert!(zombie_with_helper.authorizes_group_signal());
        // Works even if boot_id was absent because the zombie `/proc/<pid>/stat` proves exact identity!
        let zombie_without_boot = classify_linux_recorded_leader(
            LinuxLeaderQuery { confirmed_same_boot: false, ..base_query },
            Some(matching_zombie),
            [(4243, live_helper)],
        );
        assert_eq!(zombie_without_boot, LinuxRecordedLeaderState::ZombieMatching { has_live_group_members: true });
        assert!(zombie_without_boot.authorizes_group_signal());

        // 2. Matching zombie leader with NO live helpers (only zombie/unrelated/older) -> has_live_group_members: false.
        let zombie_empty = classify_linux_recorded_leader(
            base_query,
            Some(matching_zombie),
            [(4244, zombie_helper), (4245, older_unrelated), (4246, other_group_proc)],
        );
        assert_eq!(zombie_empty, LinuxRecordedLeaderState::ZombieMatching { has_live_group_members: false });
        assert!(!zombie_empty.authorizes_group_signal());

        // 3. PID reuse: `/proc/<pid>/stat` is a DIFFERENT process (live OR zombie) -> NEVER match!
        let reused_live = make_stat(leader_pid, "innocent", "S", 1001, leader_pid, leader_start + 500);
        let reused_zombie = make_stat(leader_pid, "innocent", "Z", 1001, leader_pid, leader_start + 500);
        assert_eq!(
            classify_linux_recorded_leader(base_query, Some(reused_live), [(4243, live_helper)]),
            LinuxRecordedLeaderState::GoneOrReused
        );
        assert_eq!(
            classify_linux_recorded_leader(base_query, Some(reused_zombie), [(4243, live_helper)]),
            LinuxRecordedLeaderState::GoneOrReused
        );

        // 4. Already-reaped leader (leader_stat == None) + confirmed_same_boot + live same-group helper ->
        //    ReapedWithUnconfirmedGroupMembers (UNCONFIRMED — NEVER authorizes signalling!).
        let reaped_unconfirmed = classify_linux_recorded_leader(base_query, None, [(4243, live_helper)]);
        assert_eq!(reaped_unconfirmed, LinuxRecordedLeaderState::ReapedWithUnconfirmedGroupMembers);
        assert!(!reaped_unconfirmed.authorizes_group_signal());
        // Without confirmed_same_boot -> GoneOrReused!
        assert_eq!(
            classify_linux_recorded_leader(
                LinuxLeaderQuery { confirmed_same_boot: false, ..base_query },
                None,
                [(4243, live_helper)],
            ),
            LinuxRecordedLeaderState::GoneOrReused
        );
        // Shared group (group != pid) or host's own group -> NEVER touch!
        assert_eq!(
            classify_linux_recorded_leader(LinuxLeaderQuery { group: 1001, ..base_query }, None, [(4243, live_helper)],),
            LinuxRecordedLeaderState::GoneOrReused
        );
        assert_eq!(
            classify_linux_recorded_leader(
                LinuxLeaderQuery { exclude_pgrp: Some(leader_pid), ..base_query },
                None,
                [(4243, live_helper)],
            ),
            LinuxRecordedLeaderState::GoneOrReused
        );
        // Corrupted/tampered `(unique, version)` -> GoneOrReused!
        assert_eq!(
            classify_linux_recorded_leader(
                LinuxLeaderQuery { version: version.wrapping_add(1), ..base_query },
                Some(matching_zombie),
                [(4243, live_helper)],
            ),
            LinuxRecordedLeaderState::GoneOrReused
        );
    }

    /// Regression for `T-1726` / `T-1728`:
    /// When PGID 4242 is reused on the same boot by an unrelated new leader that spawns live
    /// helper 4243 in PGID 4242 and is itself reaped (`leader_stat == None`),
    /// `classify_linux_recorded_leader` MUST classify the leaderless group as unconfirmed and
    /// NEVER authorize signalling helper 4243 — while clearing to `GoneOrReused` once helper 4243
    /// exits or after a reboot.
    #[test]
    fn reused_then_reaped_linux_pgid_never_authorizes_group_signaling() {
        let recorded_pid = 4242_u32;
        let recorded_start = 987_654_u64;
        let query = LinuxLeaderQuery {
            pid: recorded_pid,
            group: recorded_pid,
            unique: encode_time_unique(recorded_start, recorded_pid),
            version: (recorded_start as u32) ^ recorded_pid,
            confirmed_same_boot: true,
            exclude_pid: 9999,
            exclude_pgrp: Some(9999),
        };

        // Unrelated new leader reused PID/PGID 4242 at `recorded_start + 500`, spawned live
        // helper 4243 at `recorded_start + 505` with `pgrp == 4242`, and was then reaped so
        // `/proc/4242/stat` is absent (`leader_stat == None`).
        let unrelated_helper_stat = format!(
            "4243 (unrelated-svc) S 1 {recorded_pid} 1001 0 -1 4194304 100 0 0 0 1 2 0 0 20 0 1 0 {} 12345 67",
            recorded_start + 505
        );
        let unrelated_helper = parse_linux_proc_stat_full(&unrelated_helper_stat).expect("stat must parse");

        let verdict = classify_linux_recorded_leader(query, None, [(4243, unrelated_helper)]);
        assert_eq!(verdict, LinuxRecordedLeaderState::ReapedWithUnconfirmedGroupMembers);
        assert!(
            !verdict.authorizes_group_signal(),
            "leaderless reused-then-reaped PGID must NEVER authorize group signalling"
        );

        // Once live helper 4243 exits, the group is empty -> GoneOrReused (safe to clean record/temp).
        let after_exit = classify_linux_recorded_leader(query, None, []);
        assert_eq!(after_exit, LinuxRecordedLeaderState::GoneOrReused);
        assert!(!after_exit.authorizes_group_signal());

        // After a host reboot (`confirmed_same_boot == false`), stale record clears to GoneOrReused.
        let after_reboot = classify_linux_recorded_leader(
            LinuxLeaderQuery { confirmed_same_boot: false, ..query },
            None,
            [(4243, unrelated_helper)],
        );
        assert_eq!(after_reboot, LinuxRecordedLeaderState::GoneOrReused);
        assert!(!after_reboot.authorizes_group_signal());
    }
}
