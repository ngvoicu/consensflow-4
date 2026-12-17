//! Processes on Windows: who a process is, whether it is a terminal's program's own, and the
//! ending of everything a terminal's program started.
//!
//! A process is named by its number and when it started: together they name one process, so a
//! number the system has since given to another is never taken for it.
//!
//! A terminal's program is put in a job of its own as soon as it has started, and so is
//! everything it starts from then on, however far down and after whoever started it has
//! ended. Closing the terminal ends the job. The job is the host's: when the host ends, so does
//! everything in it. What the program started in the moment before it was put in the job is
//! found by who started it, and ended with it.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, Thread32First, Thread32Next, PROCESSENTRY32W,
    TH32CS_SNAPPROCESS, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JobObjectBasicAccountingInformation,
    JobObjectExtendedLimitInformation, OpenJobObjectW, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, OpenThread, ResumeThread, TerminateProcess, WaitForSingleObject,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    THREAD_SUSPEND_RESUME,
};

use crate::tree::{Ending, Root};

/// How long an ending tree is given to be gone, and how often it is looked at meanwhile.
const GONE_WITHIN: Duration = Duration::from_secs(5);
const LOOK: Duration = Duration::from_millis(50);
/// What the system says of a process that has not ended.
const STILL_ACTIVE: u32 = 259;
/// Win32 `JOB_OBJECT_QUERY` access right (`winnt.h`).
const JOB_OBJECT_QUERY: u32 = 0x0004;

/// A handle the system gave, closed when dropped.
struct Handle(HANDLE);

// SAFETY: a handle is a number the system gives this process; it may be used from any thread.
unsafe impl Send for Handle {}
// SAFETY: Win32 kernel HANDLEs are immutable process-table tokens safe to query/terminate across threads;
// `CloseHandle` runs only once when the last owning `Arc<Handle>` drops.
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is this value's own, and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

impl Handle {
    fn opened(raw: HANDLE) -> Option<Self> {
        (!raw.is_null() && raw != INVALID_HANDLE_VALUE).then_some(Self(raw))
    }
}

fn open(pid: u32, access: u32) -> Option<Handle> {
    // SAFETY: a plain call; the handle returned is owned by the value made of it.
    Handle::opened(unsafe { OpenProcess(access, 0, pid) })
}

/// When a process started, in the system's own units: with its number, it names one process.
fn started_of(process: &Handle) -> Option<u64> {
    let mut times = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: the handle is open for this call; the times are written into locals.
    let told = unsafe { GetProcessTimes(process.0, created, exited, kernel, user) };
    (told != 0).then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

pub(crate) fn started(pid: u32) -> Option<u64> {
    let process = open(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE)
        .or_else(|| open(pid, PROCESS_QUERY_LIMITED_INFORMATION))?;
    if has_ended(&process) {
        return None;
    }
    started_of(&process)
}

fn has_ended(process: &Handle) -> bool {
    // Check kernel object signaled state first so an exited process whose EPROCESS is still kept
    // alive by a retained `Child` handle (or one that exited with status 259 / STILL_ACTIVE) is
    // ALWAYS reported as ended (`T-1660` #5).
    // SAFETY: `process` is a valid open handle; timeout 0 is a non-blocking poll.
    if unsafe { WaitForSingleObject(process.0, 0) } == WAIT_OBJECT_0 {
        return true;
    }
    let mut code = 0u32;
    // SAFETY: the handle is open for this call; the code is written into a local.
    let told = unsafe { GetExitCodeProcess(process.0, &mut code) };
    told != 0 && code != STILL_ACTIVE
}

/// Every process there is now: its number, and the number of whoever started it.
pub(crate) fn listed() -> Option<Vec<(u32, u32)>> {
    // SAFETY: a plain call; the snapshot is owned by the value made of it.
    let snapshot = Handle::opened(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })?;
    // SAFETY: a plain-data struct, all zeros before the system fills it.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = u32::try_from(std::mem::size_of::<PROCESSENTRY32W>()).ok()?;
    let mut all = Vec::new();
    // SAFETY: the snapshot is open; the entry is sized as the system asks.
    let mut more = unsafe { Process32FirstW(snapshot.0, &mut entry) } != 0;
    while more {
        all.push((entry.th32ProcessID, entry.th32ParentProcessID));
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.0, &mut entry) } != 0;
    }
    (!all.is_empty()).then_some(all)
}

struct TrackedJob {
    pid: u32,
    started: u64,
    job: Arc<Handle>,
    /// Pinned jobs (`known_contained`, e.g. managed/manual browser processes) stay in `JOBS`
    /// after clean exit until their owner explicitly calls `forget_job` or `end`, so starting an
    /// unrelated terminal or browser never evicts an exited manual browser's job before
    /// `active_job_processes` confirms clean handover (`T-1661` #5). Unpinned terminal jobs
    /// (`known_terminal_program`) remain prunable so `JOBS` stays bounded (`ARCH-28`).
    pinned: bool,
}

/// The job each terminal's or browser's program was put in, by its number and when it started.
static JOBS: Mutex<Vec<TrackedJob>> = Mutex::new(Vec::new());
/// Host-scoped named Job Object (`Local\consensflow4-host-<pid>-<started>`) holding every
/// terminal program started by this host so a separate proxy process (such as `LocalCliProxy`)
/// can confirm ancestry via `OpenJobObjectW` + `IsProcessInJob` even after an intermediate parent
/// exits (`T-134 F-02`). Nested jobs are supported natively on Windows 8 / Server 2012 and newer.
static HOST_JOB: Mutex<Option<Handle>> = Mutex::new(None);

fn host_job_name(pid: u32, started_at: &str) -> Vec<u16> {
    format!("Local\\consensflow4-host-{pid}-{started_at}\0").encode_utf16().collect()
}

fn assign_to_host_job(process: &Handle) {
    let mut slot = HOST_JOB.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if slot.is_none() {
        let Some(me_started) = started(std::process::id()) else {
            return;
        };
        let name = host_job_name(std::process::id(), &me_started.to_string());
        // SAFETY: `name` is NUL-terminated UTF-16; default security attributes scope `Local\` to
        // the calling logon session. No kill-on-close limit is placed here because each terminal
        // carries its own kill-on-close nested job in `JOBS`.
        *slot = Handle::opened(unsafe { CreateJobObjectW(std::ptr::null(), name.as_ptr()) });
    }
    if let Some(job) = slot.as_ref() {
        // SAFETY: both handles remain open for this call (`slot` guards `job`).
        let _ = unsafe { AssignProcessToJobObject(job.0, process.0) };
    }
}

fn with_jobs<T>(f: impl FnOnce(&mut Vec<TrackedJob>) -> T) -> T {
    let mut jobs = JOBS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    f(&mut jobs)
}

/// Prunes any unpinned Job Object handles whose root and child processes have already exited
/// naturally so `JOBS` stays bounded even if a terminal caller never invokes `end` (`ARCH-28`).
/// Pinned browser containment jobs (`known_contained`) are retained until explicit `forget_job`
/// or `end` (`T-1661` #5).
fn prune_idle_jobs() {
    with_jobs(|jobs| {
        jobs.retain(|entry| {
            if entry.pinned {
                return true;
            }
            let root_alive = started(entry.pid) == Some(entry.started);
            let active = active_in(&entry.job).unwrap_or(1);
            root_alive || active > 0
        });
    });
}

fn root_of(pid: u32, started: u64) -> Root {
    Root { pid, started: started.to_string(), tty: None, group: pid, session: pid }
}

/// The process `pid`, a program this one has just started, as the system knows it.
pub fn known(pid: u32) -> Option<Root> {
    let started = started(pid)?;
    Some(Root { session: 0, ..root_of(pid, started) })
}

/// As [`known_terminal_program`], but fails closed (`None`) unless `pid` is successfully attached
/// to an owned `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` Job Object so surviving helper descendants
/// (e.g. Chromium renderers/GPU workers after a launcher exits) are always detected and killed.
pub fn known_contained(pid: u32) -> Option<Root> {
    let process =
        open(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_SET_QUOTA | PROCESS_TERMINATE)?;
    if has_ended(&process) {
        return None;
    }
    let started_at = started_of(&process)?;
    prune_idle_jobs();
    assign_to_host_job(&process);
    let job = new_job()?;
    // SAFETY: both handles are open for this call.
    if unsafe { AssignProcessToJobObject(job.0, process.0) } == 0 {
        return None;
    }
    with_jobs(|jobs| jobs.push(TrackedJob { pid, started: started_at, job: Arc::new(job), pinned: true }));
    Some(root_of(pid, started_at))
}

/// Resumes the suspended thread(s) of a child spawned with `CREATE_SUSPENDED` after Job Object
/// containment and recovery metadata have been recorded (`T-1660` #5). Returns `true` iff at
/// least one thread of `pid` was successfully resumed (`ResumeThread != u32::MAX`).
pub fn resume_suspended_process(pid: u32) -> bool {
    // SAFETY: plain ToolHelp thread snapshot owned by `Handle`.
    let Some(snapshot) = Handle::opened(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }) else {
        return false;
    };
    // SAFETY: plain-data Win32 struct zeroed before initializing `dwSize`.
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    let Ok(size) = u32::try_from(std::mem::size_of::<THREADENTRY32>()) else {
        return false;
    };
    entry.dwSize = size;
    let mut resumed_any = false;
    // SAFETY: `snapshot` is open and `entry.dwSize` is initialized.
    let mut more = unsafe { Thread32First(snapshot.0, &mut entry) } != 0;
    while more {
        if entry.th32OwnerProcessID == pid {
            // SAFETY: returned handle is owned by `Handle` and closed on drop.
            if let Some(thread) = Handle::opened(unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) }) {
                // SAFETY: `thread` is open with `THREAD_SUSPEND_RESUME`.
                if unsafe { ResumeThread(thread.0) } != u32::MAX {
                    resumed_any = true;
                }
            }
        }
        entry.dwSize = size;
        // SAFETY: as above.
        more = unsafe { Thread32Next(snapshot.0, &mut entry) } != 0;
    }
    resumed_any
}

/// Returns the active process count inside `root`'s owned Windows Job Object without terminating
/// or detaching the job (`None` if no job exists for `root` or the query failed).
pub fn active_job_processes(root: &Root) -> Option<u32> {
    let job = with_jobs(|jobs| {
        jobs.iter()
            .find(|entry| entry.pid == root.pid && entry.started.to_string() == root.started)
            .map(|entry| Arc::clone(&entry.job))
    })?;
    active_in(&job)
}

/// As [`known`], for a terminal's program: it is put in a job of its own, and so is everything
/// it starts from now on. A program that cannot be put in one is still known; what it starts
/// is then found by who started it.
pub fn known_terminal_program(pid: u32) -> Option<Root> {
    let process = open(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA | PROCESS_TERMINATE)?;
    let started_at = started_of(&process)?;
    prune_idle_jobs();
    assign_to_host_job(&process);
    if let Some(job) = new_job() {
        // SAFETY: both handles are open for this call.
        if unsafe { AssignProcessToJobObject(job.0, process.0) } != 0 {
            with_jobs(|jobs| jobs.push(TrackedJob { pid, started: started_at, job: Arc::new(job), pinned: false }));
        }
    }
    Some(root_of(pid, started_at))
}

/// Removes and closes the Windows Job Object for `root` once its pane has exited naturally
/// and has zero active processes left in the job (`ARCH-28`).
pub fn forget_job(root: &Root) {
    with_jobs(|jobs| {
        if let Some(at) = jobs.iter().position(|entry| {
            entry.pid == root.pid && entry.started.to_string() == root.started && active_in(&entry.job) == Some(0)
        }) {
            // Dropping the `Handle` calls `CloseHandle` and releases the OS Job Object.
            let _ = jobs.swap_remove(at);
        }
    });
}

/// Terminates `pid` only if its handle's `GetProcessTimes` creation time still matches
/// `expected_version` (`(creation_100ns as u32)`), avoiding PID-reuse races (`ARCH-28`).
pub(crate) fn terminate_verified(pid: u32, expected_unique: u64, expected_version: u32) -> crate::identity::Sent {
    if pid <= 4 || pid == std::process::id() {
        return crate::identity::Sent::Refused;
    }
    let Some(process) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE) else {
        return crate::identity::Sent::NotThere;
    };
    let Some(creation) = started_of(&process) else {
        return crate::identity::Sent::NotThere;
    };
    let unique = crate::identity::encode_time_unique(creation >> 10, pid);
    let version = (creation & 0xffff_ffff) as u32;
    if unique != expected_unique || version != expected_version || has_ended(&process) {
        return crate::identity::Sent::NotThere;
    }
    // SAFETY: the handle is open for this call and verified against creation time.
    if unsafe { TerminateProcess(process.0, 1) } != 0 {
        crate::identity::Sent::Delivered
    } else {
        crate::identity::Sent::Refused
    }
}

/// A job whose processes are all ended when the last handle to it is closed: when the host
/// ends, nothing of its terminals' is left.
fn new_job() -> Option<Handle> {
    // SAFETY: a plain call with no name and no security attributes.
    let job = Handle::opened(unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) })?;
    // SAFETY: a plain-data struct, all zeros but for the one limit set.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let size = u32::try_from(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()).ok()?;
    // SAFETY: the job is open; the limits are read from a local of the size given.
    let set = unsafe {
        SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, std::ptr::from_ref(&limits).cast(), size)
    };
    (set != 0).then_some(job)
}

/// Whether a process is in the job of one of the roots.
fn in_a_job_of(pid: u32, roots: &[Root]) -> bool {
    let Some(process) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
        return false;
    };
    with_jobs(|jobs| {
        jobs.iter()
            .filter(|entry| roots.iter().any(|root| root.pid == entry.pid && root.started == entry.started.to_string()))
            .any(|entry| {
                let mut inside = 0;
                // SAFETY: both handles are open for this call; the answer is written into a local.
                let told = unsafe { IsProcessInJob(process.0, entry.job.0, &mut inside) };
                told != 0 && inside != 0
            })
    })
}

/// Whether `pid` belongs to the named host-scoped job of any process in `roots`, allowing
/// cross-process ancestry checks (from `LocalCliProxy`) to survive exited intermediate parents.
fn in_named_host_job(pid: u32, roots: &[Root]) -> bool {
    let Some(process) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
        return false;
    };
    roots.iter().any(|root| {
        let name = host_job_name(root.pid, &root.started);
        // SAFETY: `name` is NUL-terminated UTF-16; the returned handle is closed on drop.
        let Some(job) = Handle::opened(unsafe { OpenJobObjectW(JOB_OBJECT_QUERY, 0, name.as_ptr()) }) else {
            return false;
        };
        let mut inside = 0;
        // SAFETY: both handles are open for this call; the answer is written into a local.
        let told = unsafe { IsProcessInJob(process.0, job.0, &mut inside) };
        told != 0 && inside != 0
    })
}

/// Whether the process `pid` was started by one of the roots, however far down: it is in a
/// root's job, or each one that started it, up to a root, is still there and started before
/// it. `None` when the system's list of processes could not be read, or `pid` is not in it.
pub fn is_under(pid: u32, roots: &[Root]) -> Option<bool> {
    let all = listed()?;
    if !all.iter().any(|(p, _)| *p == pid) {
        return None;
    }
    if in_a_job_of(pid, roots) || in_named_host_job(pid, roots) {
        return Some(true);
    }
    let parents: HashMap<u32, u32> = all.into_iter().collect();
    let mut at = pid;
    let Some(mut at_started) = started(at) else {
        return Some(false);
    };
    for _ in 0..parents.len() {
        if roots.iter().any(|root| root.pid == at && root.started == at_started.to_string()) {
            return Some(true);
        }
        let Some(&parent) = parents.get(&at) else {
            return Some(false);
        };
        // A starter that is gone left its number free; one that started after this one is
        // another process with that number.
        let Some(parent_started) = (parent != 0 && parent != at).then(|| started(parent)).flatten() else {
            return Some(false);
        };
        if parent_started > at_started {
            return Some(false);
        }
        at = parent;
        at_started = parent_started;
    }
    Some(false)
}

/// The root and everything found under it now by who started it: each one is still there, and
/// started after whoever started it.
fn tree_of(root: &Root) -> Vec<(u32, u64)> {
    let Some(all) = listed() else {
        return Vec::new();
    };
    let mut found = Vec::new();
    if started(root.pid).is_some_and(|started| started.to_string() == root.started) {
        if let Ok(started) = root.started.parse::<u64>() {
            found.push((root.pid, started));
        }
    }
    let mut seen: HashSet<u32> = found.iter().map(|(pid, _)| *pid).collect();
    let mut at = 0;
    while at < found.len() {
        let (parent, parent_started) = found[at];
        for &(pid, starter) in &all {
            if starter == parent && !seen.contains(&pid) {
                if let Some(started) = started(pid).filter(|started| *started >= parent_started) {
                    seen.insert(pid);
                    found.push((pid, started));
                }
            }
        }
        at += 1;
    }
    found
}

/// Ends without asking the process `pid`, if it is still the one that started at `started`.
fn terminate(pid: u32, started: u64) {
    if pid == std::process::id() {
        return;
    }
    let Some(process) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE) else {
        return;
    };
    if started_of(&process) == Some(started) && !has_ended(&process) {
        // SAFETY: the handle is open for this call.
        unsafe { TerminateProcess(process.0, 1) };
    }
}

fn active_in(job: &Handle) -> Option<u32> {
    // SAFETY: a plain-data struct, all zeros before the system fills it.
    let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
    let size = u32::try_from(std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>()).ok()?;
    // SAFETY: the job is open; the answer is written into a local of the size given.
    let told = unsafe {
        QueryInformationJobObject(
            job.0,
            JobObjectBasicAccountingInformation,
            std::ptr::from_mut(&mut info).cast(),
            size,
            std::ptr::null_mut(),
        )
    };
    (told != 0).then_some(info.ActiveProcesses)
}

/// Ends everything that is the root's: its job, and whatever is found under it by who started
/// it. Nothing is asked first: Windows has no polite way to ask a program to end. Returns at
/// once; the handle says whether all of it is gone.
pub fn end(root: &Root) -> Ending {
    let job = with_jobs(|jobs| {
        jobs.iter()
            .find(|entry| entry.pid == root.pid && entry.started.to_string() == root.started)
            .map(|entry| Arc::clone(&entry.job))
    });
    let tree = tree_of(root);
    let busy_job = job.as_ref().is_some_and(|job| active_in(job).is_none_or(|n| n > 0));
    if tree.is_empty() && !busy_job {
        forget_job(root);
        return Ending::Nothing;
    }
    if let Some(job) = &job {
        // SAFETY: the job is open for this call.
        unsafe { TerminateJobObject(job.0, 1) };
    }
    for &(pid, started) in &tree {
        terminate(pid, started);
    }
    let root_for_cleanup = root.clone();
    std::thread::Builder::new()
        .name("cf-tree-end".to_owned())
        .spawn(move || {
            let give_up = Instant::now() + GONE_WITHIN;
            loop {
                let job_empty = job.as_ref().is_none_or(|job| active_in(job) == Some(0));
                let tree_gone = tree.iter().all(|&(pid, started)| {
                    open(pid, PROCESS_QUERY_LIMITED_INFORMATION)
                        .is_none_or(|p| has_ended(&p) || started_of(&p) != Some(started))
                });
                if job_empty && tree_gone {
                    forget_job(&root_for_cleanup);
                    return true;
                }
                if Instant::now() >= give_up {
                    return false;
                }
                std::thread::sleep(LOOK);
            }
        })
        .map_or(Ending::Unknown, Ending::Under)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program started apart from any pane, as a terminal's program is started.
    #[allow(clippy::disallowed_methods)]
    fn started_apart(line: &str) -> std::process::Child {
        std::process::Command::new("cmd.exe").args(["/c", line]).spawn().unwrap()
    }

    /// A program started suspended with no console window so its Job Object can be attached
    /// before execution begins (`T-1660` #5 / `T-1661` #5).
    #[allow(clippy::disallowed_methods)]
    fn started_suspended(line: &str) -> std::process::Child {
        use std::os::windows::process::CommandExt as _;
        const CREATE_SUSPENDED: u32 = 0x0000_0004;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("cmd.exe")
            .args(["/C", line])
            .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
            .spawn()
            .unwrap()
    }

    fn running(pid: u32) -> bool {
        open(pid, PROCESS_QUERY_LIMITED_INFORMATION).is_some_and(|p| !has_ended(&p))
    }

    fn children_of(pid: u32) -> Vec<u32> {
        listed().unwrap().into_iter().filter(|(_, parent)| *parent == pid).map(|(p, _)| p).collect()
    }

    fn wait_for(secs: u64, mut done: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            if done() {
                return true;
            }
            std::thread::sleep(LOOK);
        }
        done()
    }

    #[test]
    fn what_a_terminals_program_starts_is_its_own_and_this_program_is_not() {
        let mut child = started_apart("ping -n 30 127.0.0.1 > nul");
        let root = known_terminal_program(child.id()).unwrap();
        let mut ping = None;
        assert!(wait_for(5, || {
            ping = children_of(child.id()).into_iter().find(|p| running(*p));
            ping.is_some()
        }));
        let ping = ping.unwrap();
        assert_eq!(is_under(ping, std::slice::from_ref(&root)), Some(true));
        assert_eq!(is_under(child.id(), std::slice::from_ref(&root)), Some(true));
        assert_eq!(is_under(std::process::id(), std::slice::from_ref(&root)), Some(false));

        let Ending::Under(done) = end(&root) else { panic!("nothing was being ended") };
        assert!(done.join().unwrap(), "the tree was not gone");
        assert!(!running(ping), "what the program started is still running");
        let _ = child.wait();
    }

    #[test]
    fn what_was_left_by_a_starter_that_has_ended_is_still_the_terminals() {
        // cmd waits a second, starts ping in a window of its own, and ends: ping is left
        // with nobody that started it.
        let mut child = started_apart("ping -n 2 127.0.0.1 > nul & start /min ping -n 30 127.0.0.1");
        let cmd = child.id();
        let root = known_terminal_program(cmd).unwrap();
        assert!(wait_for(10, || child.try_wait().is_ok_and(|ended| ended.is_some())), "cmd did not end");
        // What is still running of what cmd started: the second ping, the first having ended.
        let mut left = None;
        assert!(wait_for(5, || {
            left = children_of(cmd).into_iter().find(|p| running(*p));
            left.is_some()
        }));
        let left = left.unwrap();
        assert_eq!(is_under(left, std::slice::from_ref(&root)), Some(true), "its job says it is the terminal's");

        match end(&root) {
            Ending::Under(done) => assert!(done.join().unwrap()),
            Ending::Nothing => panic!("the job still had a process in it"),
            Ending::Unknown => panic!("unknown"),
        }
        assert!(!running(left), "what the program left is still running");
    }

    /// As the pane and the host ask it: the terminal's program is known, what it starts is
    /// under it, the person's own program is not, and closing it ends all of it.
    #[test]
    fn the_tree_functions_know_a_terminals_program_and_end_it() {
        let mut child = started_apart("ping -n 30 127.0.0.1 > nul");
        let root = crate::tree::known_session_leader(child.id()).expect("the terminal's program is known");
        let mut ping = None;
        assert!(wait_for(5, || {
            ping = children_of(child.id()).into_iter().find(|p| running(*p));
            ping.is_some()
        }));
        let roots = [root.clone()];
        assert_eq!(crate::tree::is_under(ping.unwrap(), &roots), Some(true));
        assert_eq!(crate::tree::is_under(std::process::id(), &roots), Some(false));
        let Ending::Under(done) = crate::tree::end(&root) else { panic!("not ended") };
        assert!(done.join().unwrap());
        let _ = child.wait();
    }

    #[test]
    fn a_number_given_to_a_new_process_is_not_taken_for_the_old_one() {
        let mut child = started_apart("exit 0");
        let _ = child.wait();
        let root = Root { pid: child.id(), started: "1".to_owned(), tty: None, group: child.id(), session: child.id() };
        assert!(matches!(end(&root), Ending::Nothing));
    }

    #[test]
    fn a_terminal_program_is_visible_in_its_hosts_named_job_object() {
        let mut child = started_apart("ping -n 30 127.0.0.1 > nul");
        let term = known_terminal_program(child.id()).expect("terminal registered");
        let host = known(std::process::id()).expect("current host root");
        assert!(in_named_host_job(child.id(), std::slice::from_ref(&host)));
        assert!(!in_named_host_job(std::process::id(), std::slice::from_ref(&host)));
        let Ending::Under(done) = end(&term) else { panic!("not ended") };
        assert!(done.join().unwrap());
        let _ = child.wait();
    }

    #[test]
    fn suspended_spawn_contains_immediate_helper_and_exited_handle_disappears_from_started() {
        // 1. Clean exit while Child handle is STILL retained: `started(pid)` / `identity::of(pid)`
        //    must return `None` once signaled, even before `child` is dropped!
        let mut clean = started_suspended("exit 0");
        let clean_pid = clean.id();
        let clean_root = known_contained(clean_pid).expect("suspended process must attach to Job Object");
        assert!(started(clean_pid).is_some(), "suspended process must report creation time");
        assert!(resume_suspended_process(clean_pid), "suspended process must resume cleanly");
        assert!(clean.wait().unwrap().success());

        // Starting another terminal or contained process (which runs `prune_idle_jobs()`) after
        // clean exit and BEFORE handover MUST NOT evict the pinned `known_contained` job (`T-1661` #5)!
        let mut unrelated = started_apart("exit 0");
        let _unrelated_root = known_terminal_program(unrelated.id()).expect("unrelated terminal registered");
        let _ = unrelated.wait();
        let mut second_contained = started_suspended("exit 0");
        let second_root = known_contained(second_contained.id()).expect("second contained process attached");
        assert!(resume_suspended_process(second_contained.id()));
        assert!(second_contained.wait().unwrap().success());
        forget_job(&second_root);

        assert_eq!(
            active_job_processes(&clean_root),
            Some(0),
            "pinned known_contained job must survive prune_idle_jobs() until explicit forget_job"
        );
        assert!(
            started(clean_pid).is_none(),
            "exited process with retained Child handle must not report live started()"
        );
        assert!(
            crate::identity::of(clean_pid).is_none(),
            "exited process with retained Child handle must not report live Identity"
        );
        forget_job(&clean_root);
        assert_eq!(active_job_processes(&clean_root), None);

        // 2. Immediate helper spawned on the very first command line: because the Job Object was
        //    assigned BEFORE resume, the helper can NEVER escape the job!
        let mut launcher = started_suspended("start /b ping -n 30 127.0.0.1 > nul & exit 0");
        let launcher_root = known_contained(launcher.id()).expect("suspended launcher must attach to Job Object");
        assert!(resume_suspended_process(launcher.id()));
        assert!(launcher.wait().unwrap().success());
        assert!(wait_for(5, || active_job_processes(&launcher_root).is_some_and(|n| n >= 1)));
        let Ending::Under(done) = end(&launcher_root) else { panic!("expected active job helper to end") };
        assert!(done.join().unwrap());
    }
}
