//! Ending a whole process tree.
//!
//! A program started in a pane starts others: an agent's shell commands, their children,
//! servers left in the background. Some ignore the terminal going away, and some are put in a
//! process group of their own. Closing the pane has to end all of them, so the tree is read
//! while its root is still alive, every member is asked to end, and whichever is still there
//! after a moment is ended without being asked.
//!
//! A process is the tree's by who started it, by the terminal it is on, by its process
//! group, and by its session. A pane's program leads a session of its own, and the system
//! keeps every process it starts in that session, however far down, whatever group a shell's
//! job control puts it in, and after whoever started it has ended. So what a program left
//! behind when it ended is still found: it has the system's first process for a parent and no
//! terminal, and is in the session still. The system gives a session's or a group's number to
//! no new process while anyone is in it.
//!
//! What cannot be found: a process that started a session of its own (a daemon) when nobody
//! in the tree could be seen to have started it. The system keeps no trace of where such a
//! one came from.
//!
//! On Windows the reading of the list and the signals here are not used: `crate::windows`
//! does the same with a job and the system's own list.
#![cfg_attr(windows, allow(dead_code, unused_imports))]

use std::collections::HashSet;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::Program;

/// How long a process is given to end after being asked.
const GRACE: Duration = Duration::from_millis(700);
/// How often a tree that is ending is looked at again.
const LOOK: Duration = Duration::from_millis(100);
/// How many times what is left is ended without being asked, before it is given up on.
const KILL_PASSES: u32 = 30;

/// One process as the system lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Listed {
    pid: u32,
    parent: u32,
    group: u32,
    /// The session it is in, when the system said: the number of the process that began it.
    session: Option<u32>,
    /// The terminal it is attached to, as the system names it; `None` when it has none.
    tty: Option<String>,
    /// When it started, as the system prints it. With the pid it names one process, so a pid
    /// that was given to a new process in the meantime is never signalled.
    started: String,
}

/// A terminal's name as the system prints it; `None` for "no terminal", however it is written.
fn terminal(name: &str) -> Option<String> {
    let name = name.trim();
    (!name.is_empty() && !matches!(name, "??" | "?" | "-")).then(|| name.to_owned())
}

/// Reads a listing made with the terminal and the state of each process in it.
fn parse(listing: &str) -> Vec<Listed> {
    parse_as(listing, true)
}

fn parse_as(listing: &str, with_terminals: bool) -> Vec<Listed> {
    listing
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let pid = words.next()?.parse().ok()?;
            let parent = words.next()?.parse().ok()?;
            let group = words.next()?.parse().ok()?;
            let mut tty = None;
            if with_terminals {
                tty = terminal(words.next()?);
                // A process that has ended and only waits to be collected by its parent
                // does nothing more: it is not listed.
                if words.next()?.starts_with('Z') {
                    return None;
                }
            }
            let started = words.collect::<Vec<_>>().join(" ");
            Some(Listed { pid, parent, group, session: None, tty, started })
        })
        .collect()
}

/// Every process, with its terminal and without those that have already ended. The system
/// takes several times as long over this as over [`listed_quickly`].
#[cfg(unix)]
fn listed() -> Option<Vec<Listed>> {
    let done = Program::new("ps").args(["-axo", "pid=,ppid=,pgid=,tty=,stat=,lstart="]).output().ok()?;
    let all = parse(&String::from_utf8_lossy(&done.stdout));
    // A list with nobody in it is a list that could not be read.
    (done.success() && !all.is_empty()).then(|| with_sessions(all))
}

/// Parses the session ID from a Linux `/proc/<pid>/stat` line (`pid (comm) state ppid pgrp session ...`).
/// Kernel threads report session `0`, which returns `None` instead of invoking `rustix::process::getsid`
/// (whose `Pid::from_raw_unchecked(0)` panics in debug builds and is UB in release).
#[cfg(any(target_os = "linux", test))]
fn parse_linux_stat_session(stat: &str) -> Option<u32> {
    let after_comm = stat.rsplit_once(')')?.1;
    let sid: i64 = after_comm.split_whitespace().nth(3)?.parse().ok()?;
    u32::try_from(sid).ok().filter(|&n| n > 0)
}

/// The session a process is in, as the system says now; `None` when it has ended since (or is a
/// Linux kernel thread with session 0).
#[cfg(target_os = "linux")]
pub(crate) fn session_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_linux_stat_session(&stat)
}

/// The session a process is in, as the system says now; `None` when it has ended since.
#[cfg(all(unix, not(target_os = "linux")))]
pub(crate) fn session_of(pid: u32) -> Option<u32> {
    let pid = rustix::process::Pid::from_raw(i32::try_from(pid).ok()?)?;
    let session = rustix::process::getsid(Some(pid)).ok()?;
    u32::try_from(session.as_raw_nonzero().get()).ok()
}

/// The listing with each process's session. The listing program does not print it here, so
/// the system is asked for each.
#[cfg(unix)]
fn with_sessions(mut all: Vec<Listed>) -> Vec<Listed> {
    for p in &mut all {
        p.session = session_of(p.pid);
    }
    all
}

/// Every process, with who started it and when: enough to follow a process up to whoever
/// started it.
#[cfg(unix)]
fn listed_quickly() -> Option<Vec<Listed>> {
    let done = Program::new("ps").args(["-axo", "pid=,ppid=,pgid=,lstart="]).output().ok()?;
    let all = parse_as(&String::from_utf8_lossy(&done.stdout), false);
    (done.success() && !all.is_empty()).then(|| with_sessions(all))
}

/// The terminal one process is attached to.
#[cfg(unix)]
fn terminal_of(pid: u32) -> Option<String> {
    let done = Program::new("ps").args(["-o", "tty=", "-p", &pid.to_string()]).output().ok()?;
    terminal(&String::from_utf8_lossy(&done.stdout))
}

/// A program this one started, as the system knows it: its number, when it started, the
/// terminal it was given, and the process group and session it was in. Number and start time
/// together name one process, so a number the system has since given away is never taken
/// for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    pub pid: u32,
    pub started: String,
    pub tty: Option<String>,
    /// A pane's program leads a group of its own: this is then its own number.
    pub group: u32,
    /// A pane's program leads a session of its own: this is then its own number. `0` when
    /// the system did not say.
    pub session: u32,
}

/// A process group or a session, and who led it when it was written down. Its number is
/// the number of the process that began it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Led {
    id: u32,
    leader_started: String,
}

/// Whether `root` is still running: its number, and its start time with it.
fn alive(all: &[Listed], root: &Root) -> bool {
    all.iter().any(|p| p.pid == root.pid && p.started == root.started)
}

/// Whether a group or a session is still the one that was written down. The system gives its
/// number to no new process while it has members, so the number is another's only when a
/// process has it now that is not the leader of then.
fn same_still(all: &[Listed], led: &Led) -> bool {
    all.iter().find(|p| p.pid == led.id).is_none_or(|p| p.started == led.leader_started)
}

/// The group `root` led, when it led one.
fn own_group(root: &Root) -> Option<Led> {
    (root.group == root.pid).then(|| Led { id: root.group, leader_started: root.started.clone() })
}

/// The session `root` led, when it led one.
fn own_session(root: &Root) -> Option<Led> {
    (root.session == root.pid).then(|| Led { id: root.session, leader_started: root.started.clone() })
}

/// The groups led by one of `members`. A group that a member is merely in is not among them:
/// it may hold processes that are nobody's here.
fn groups_led_by(members: &[Listed]) -> Vec<Led> {
    members.iter().filter(|p| p.group == p.pid).map(|p| Led { id: p.pid, leader_started: p.started.clone() }).collect()
}

/// The sessions led by one of `members`: a member that began a session of its own, seen
/// while it could still be told whose it was.
fn sessions_led_by(members: &[Listed]) -> Vec<Led> {
    members
        .iter()
        .filter(|p| p.session == Some(p.pid))
        .map(|p| Led { id: p.pid, leader_started: p.started.clone() })
        .collect()
}

/// What was written down of a tree while its members could be seen: the groups and the
/// sessions they led. These outlast the members themselves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Marks {
    groups: Vec<Led>,
    sessions: Vec<Led>,
}

impl Marks {
    fn of(all: &[Listed], root: &Root, tree: &[Listed]) -> Self {
        let mut marks = Self::default();
        marks.add(tree);
        for (own, into) in [(own_group(root), &mut marks.groups), (own_session(root), &mut marks.sessions)] {
            if let Some(own) = own.filter(|own| same_still(all, own)) {
                if !into.contains(&own) {
                    into.push(own);
                }
            }
        }
        marks
    }

    fn add(&mut self, members: &[Listed]) {
        for group in groups_led_by(members) {
            if !self.groups.contains(&group) {
                self.groups.push(group);
            }
        }
        for session in sessions_led_by(members) {
            if !self.sessions.contains(&session) {
                self.sessions.push(session);
            }
        }
    }

    /// Whether a process is in one of the groups or sessions, each still the one it was.
    fn hold(&self, all: &[Listed], p: &Listed) -> bool {
        self.groups.iter().any(|group| p.group == group.id && same_still(all, group))
            || self.sessions.iter().any(|session| p.session == Some(session.id) && same_still(all, session))
    }
}

/// `found`, with everything its members started and every process in a group or session one of
/// them leads, however far down.
fn with_what_they_started(all: &[Listed], mut found: HashSet<u32>, me: u32) -> Vec<Listed> {
    loop {
        let leaders: HashSet<u32> =
            all.iter().filter(|p| found.contains(&p.pid) && p.group == p.pid).map(|p| p.pid).collect();
        let sessions: HashSet<u32> =
            all.iter().filter(|p| found.contains(&p.pid) && p.session == Some(p.pid)).map(|p| p.pid).collect();
        let before = found.len();
        for p in all {
            if p.pid > 1
                && p.pid != me
                && (found.contains(&p.parent)
                    || leaders.contains(&p.group)
                    || p.session.is_some_and(|sid| sessions.contains(&sid)))
            {
                found.insert(p.pid);
            }
        }
        if found.len() == before {
            break;
        }
    }
    all.iter().filter(|p| found.contains(&p.pid)).cloned().collect()
}

/// The processes that are `root`'s, `root` included while it runs: every process on the
/// terminal it was given, every process in the session and in the group it led, and whatever
/// those started. A pane's program has a terminal, a session and a group of its own, so what
/// was started there and then lost whoever started it is still found; and what it left
/// behind when it ended is found by the session.
///
/// A process that has `root`'s number and another start time is someone else's: the system
/// has given the number away. Nothing is `root`'s by that number then.
fn tree_of(all: &[Listed], root: &Root, me: u32) -> Vec<Listed> {
    let mut found: HashSet<u32> = HashSet::new();
    if alive(all, root) {
        found.insert(root.pid);
        // Only a root that leads a session of its own (a pane's PTY) owns its terminal: a
        // piped child (`Program::converse`) inherits its starter's controlling terminal, and
        // must not treat sibling processes on that terminal as part of its tree.
        let my_tty = all.iter().find(|p| p.pid == me).and_then(|p| p.tty.as_deref());
        let terminal = (root.session == root.pid)
            .then(|| all.iter().find(|p| p.pid == root.pid).and_then(|p| p.tty.as_deref()))
            .flatten()
            .filter(|t| Some(*t) != my_tty);
        if let Some(terminal) = terminal {
            for p in all {
                if p.pid > 1 && p.pid != me && p.tty.as_deref() == Some(terminal) {
                    found.insert(p.pid);
                }
            }
        }
    }
    let own =
        Marks { groups: own_group(root).into_iter().collect(), sessions: own_session(root).into_iter().collect() };
    for p in all {
        if p.pid > 1 && p.pid != me && own.hold(all, p) {
            found.insert(p.pid);
        }
    }
    with_what_they_started(all, found, me)
}

/// What is left of a tree that was asked to end: the processes written down then that are
/// still there, whoever is in a group or a session that one of them led, and whatever those
/// have started since.
fn left_of(now: &[Listed], known: &[Listed], marks: &Marks, me: u32) -> Vec<Listed> {
    let found: HashSet<u32> = now
        .iter()
        .filter(|p| p.pid > 1 && p.pid != me)
        .filter(|p| known.iter().any(|was| was.pid == p.pid && was.started == p.started) || marks.hold(now, p))
        .map(|p| p.pid)
        .collect();
    with_what_they_started(now, found, me)
}

/// Whether a process may be signalled at all, whatever chose it: never this program, never
/// the system's first process, and never anyone this program was started under. Kept apart
/// from the choosing, so that a mistake there ends nothing it must not.
fn may_signal(all: &[Listed], pid: u32, me: u32) -> bool {
    if pid <= 1 || pid == me {
        return false;
    }
    let mut at = me;
    for _ in 0..64 {
        let Some(parent) = all.iter().find(|p| p.pid == at).map(|p| p.parent) else {
            break;
        };
        if parent == pid {
            return false;
        }
        if parent <= 1 {
            break;
        }
        at = parent;
    }
    true
}

/// Whether `pid` is inside one of the trees whose programs are `roots`. `on_terminal` is the
/// terminal `pid` is attached to: a process left on a running root's own terminal is that
/// root's, whoever started it has ended since.
fn under(all: &[Listed], pid: u32, on_terminal: Option<&str>, roots: &[Root], me: u32) -> bool {
    let my_tty = all.iter().find(|p| p.pid == me).and_then(|p| p.tty.as_deref());
    roots.iter().any(|root| {
        tree_of(all, root, me).iter().any(|member| member.pid == pid)
            // A terminal's name is used again once its program has ended: it says whose a
            // process is only while that program runs, and only when it owns that terminal.
            || (alive(all, root)
                && root.session == root.pid
                && on_terminal.is_some()
                && on_terminal != my_tty
                && on_terminal == root.tty.as_deref())
    })
}

/// Whether the process `pid` was started, however far down, by one of `roots`: programs this
/// one started, each as [`known`] gave it. A root that has ended still holds what it left in
/// its group. `None` when that cannot be told: the system's list of processes could not be
/// read, or `pid` is not in it.
#[cfg(unix)]
pub fn is_under(pid: u32, roots: &[Root]) -> Option<bool> {
    let all = listed_quickly()?;
    if !all.iter().any(|p| p.pid == pid) {
        return None;
    }
    let on_terminal = terminal_of(pid);
    Some(under(&all, pid, on_terminal.as_deref(), roots, std::process::id()))
}

#[cfg(windows)]
pub fn is_under(pid: u32, roots: &[Root]) -> Option<bool> {
    crate::windows::is_under(pid, roots)
}

/// The process `pid`, a program this one has just started, as the system knows it: for
/// [`end`] and [`is_under`] to know it by later.
#[cfg(unix)]
pub fn known(pid: u32) -> Option<Root> {
    let done = Program::new("ps").args(["-o", "pgid=,tty=,lstart=", "-p", &pid.to_string()]).output().ok()?;
    let line = String::from_utf8_lossy(&done.stdout);
    let mut words = line.split_whitespace();
    let group = words.next()?.parse().ok()?;
    let tty = terminal(words.next()?);
    let started = words.collect::<Vec<_>>().join(" ");
    (!started.is_empty()).then_some(Root { pid, started, tty, group, session: session_of(pid).unwrap_or(0) })
}

#[cfg(windows)]
pub fn known(pid: u32) -> Option<Root> {
    crate::windows::known(pid)
}

/// As [`known`], for a program this one has just started as the leader of a session of its
/// own, as a terminal's program is. Its session and its group are its own number by that,
/// whether or not it can still be asked: one that has ended and is not yet collected still
/// has its number and its start time, and no longer says what session it was in.
///
/// On Windows, where there are no sessions of that kind, it is put in a job of its own, and so
/// is everything it starts from then on.
#[cfg(windows)]
pub fn known_session_leader(pid: u32) -> Option<Root> {
    crate::windows::known_terminal_program(pid)
}

#[cfg(unix)]
pub fn known_session_leader(pid: u32) -> Option<Root> {
    known(pid).map(|root| Root { group: pid, session: pid, ..root })
}

/// Releases OS-level terminal process-group/job tracking resources (such as a Windows Job Object)
/// after a pane's process exits naturally (`ARCH-28`).
#[cfg(windows)]
pub fn forget_terminal(root: &Root) {
    crate::windows::forget_job(root);
}

#[cfg(not(windows))]
pub fn forget_terminal(_root: &Root) {}

#[cfg(unix)]
fn signal(name: &str, all: &[Listed], chosen: &[Listed], me: u32) {
    let sig = match name {
        "TERM" => rustix::process::Signal::TERM,
        "KILL" => rustix::process::Signal::KILL,
        _ => return,
    };
    for p in chosen.iter().filter(|p| may_signal(all, p.pid, me)) {
        if let Some(pid) = i32::try_from(p.pid).ok().and_then(rustix::process::Pid::from_raw) {
            let _ = rustix::process::kill_process(pid, sig);
        }
    }
}

/// What a process was started as, for whoever is told of it: its command line, on one
/// line. Shown and never gone by: nothing is anyone's, and nothing is ended, on a name.
#[cfg(unix)]
pub fn command_of(pid: u32) -> Option<String> {
    let done = Program::new("ps").args(["-o", "command=", "-p", &pid.to_string()]).output().ok()?;
    let line = String::from_utf8_lossy(&done.stdout).split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty()).then_some(line)
}

#[cfg(not(unix))]
pub fn command_of(_pid: u32) -> Option<String> {
    None
}

/// The name of the program a process runs: the last part of its executable's path, as the
/// system gives that path whole (a path may hold spaces). Shown and never gone by.
#[cfg(unix)]
pub fn program_of(pid: u32) -> Option<String> {
    let done = Program::new("ps").args(["-o", "comm=", "-p", &pid.to_string()]).output().ok()?;
    let path = String::from_utf8_lossy(&done.stdout).trim().to_owned();
    let name = path.rsplit('/').next().unwrap_or_default().to_owned();
    (!name.is_empty()).then_some(name)
}

#[cfg(not(unix))]
pub fn program_of(_pid: u32) -> Option<String> {
    None
}

/// The processes whose working folder is `dir` or inside it, this program left out. `None`
/// when that cannot be told. This asks nothing about who started them: it is for whoever is
/// about to remove the folder, as a look of its own beside everything known about trees.
#[cfg(unix)]
pub fn working_in(dir: &std::path::Path) -> Option<Vec<u32>> {
    let Ok(dir) = std::fs::canonicalize(dir) else {
        // No such folder: nobody works in it.
        return Some(Vec::new());
    };
    let me = std::process::id();
    let proc_dir = std::path::Path::new("/proc");
    if proc_dir.join("self/cwd").exists() {
        // Linux says it for each process by itself.
        let found = std::fs::read_dir(proc_dir)
            .ok()?
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
                let cwd = std::fs::read_link(entry.path().join("cwd")).ok()?;
                (pid != me && cwd.starts_with(&dir)).then_some(pid)
            })
            .collect();
        return Some(found);
    }
    let lsof =
        ["/usr/sbin/lsof", "/usr/bin/lsof"].into_iter().find(|at| std::path::Path::new(at).is_file()).unwrap_or("lsof");
    // One look at a time: a lister stands in the folder it looks at, and two that look at
    // one folder at once would each take the other for somebody working there.
    static LOOKING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one_at_a_time = LOOKING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // The lister is started in the folder itself, and lists itself among the others. It
    // writes a name in a way of its own (a backslash doubled, and whatever is not plain
    // ASCII as `\xNN` or as it is, by the language set), so the folder's name is not
    // compared with what it writes: its own line says how it writes this folder, and the
    // others are compared with that. It ends badly when one process could not be read and
    // still lists the rest.
    let (lister, done) = Program::new(lsof)
        .args(["-a", "-d", "cwd", "-FpRn"])
        .cwd(&dir)
        // One way of writing names, whatever language this program was started with.
        .env("LC_ALL", "C")
        .output_and_pid()
        .ok()?;
    working_where(&String::from_utf8_lossy(&done.stdout), lister, me)
}

#[cfg(not(unix))]
pub fn working_in(_dir: &std::path::Path) -> Option<Vec<u32>> {
    None
}

/// Who works in the folder the lister itself was started in, by its own listing. The lister,
/// whatever it started for its own work, and `me` are left out. `None` when the lister is
/// not in its own list: how it writes the folder's name is then not known.
fn working_where(listing: &str, lister: u32, me: u32) -> Option<Vec<u32>> {
    let found = working_folders(listing);
    let here = found.iter().find(|at| at.pid == lister).map(|at| at.folder.clone())?;
    // Inside it is whatever begins with its name and a slash: a folder beside it whose name
    // only begins the same is another folder.
    let inside = format!("{}/", here.trim_end_matches('/'));
    Some(
        found
            .into_iter()
            .filter(|at| {
                at.pid != me
                    && at.pid != lister
                    && at.parent != Some(lister)
                    && (at.folder == here || at.folder.starts_with(&inside))
            })
            .map(|at| at.pid)
            .collect(),
    )
}

/// A process and the folder it works in, as the lister wrote them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WorksIn {
    pid: u32,
    /// Who started it, when the lister said.
    parent: Option<u32>,
    folder: String,
}

/// Reads `lsof -FpRn`: a line `p<number>` for each process, `R<who started it>`, then
/// `n<its working folder>`.
fn working_folders(listing: &str) -> Vec<WorksIn> {
    let mut found = Vec::new();
    let mut pid = None;
    let mut parent = None;
    for line in listing.lines() {
        if let Some(number) = line.strip_prefix('p') {
            pid = number.parse::<u32>().ok();
            parent = None;
        } else if let Some(number) = line.strip_prefix('R') {
            parent = number.parse::<u32>().ok();
        } else if let (Some(folder), Some(pid)) = (line.strip_prefix('n'), pid) {
            found.push(WorksIn { pid, parent, folder: folder.to_owned() });
        }
    }
    found
}

/// A tree that was asked to end.
pub enum Ending {
    /// Nothing of the root's was running.
    Nothing,
    /// Under way. The handle is done when the tree is gone, and says whether it is: `false`
    /// when something of it could not be ended, or could no longer be looked for.
    Under(JoinHandle<bool>),
    /// The system's list of processes could not be read: what runs is not known.
    Unknown,
}

/// Asks every process that is `root`'s to end, `root` included, and ends without asking
/// whichever is still there after a moment. Returns at once.
///
/// `root` must be a program this one started, as [`known`] gave it then: a number that has
/// since passed to another process is left alone. A root that has ended by itself is still
/// asked about: what it left behind in its group is ended.
#[cfg(unix)]
pub fn end(root: &Root) -> Ending {
    let me = std::process::id();
    if root.pid <= 1 || root.pid == me {
        return Ending::Unknown;
    }
    let Some(all) = listed() else {
        return Ending::Unknown;
    };
    let tree = tree_of(&all, root, me);
    if tree.is_empty() {
        return Ending::Nothing;
    }
    // The groups and sessions are written down now, while their leaders can be seen: a
    // process started by one that is on its way out is in them still, and has no other mark.
    let mut marks = Marks::of(&all, root, &tree);
    signal("TERM", &all, &tree, me);
    std::thread::Builder::new()
        .name("cf-tree-end".to_owned())
        .spawn(move || {
            let asked = Instant::now();
            let mut known = tree;
            let mut passes = 0;
            loop {
                std::thread::sleep(LOOK);
                let Some(now) = listed() else {
                    return false;
                };
                let left = left_of(&now, &known, &marks, me);
                if left.is_empty() {
                    return true;
                }
                marks.add(&left);
                if asked.elapsed() >= GRACE {
                    if passes == KILL_PASSES {
                        return false;
                    }
                    passes += 1;
                    signal("KILL", &now, &left, me);
                }
                known = left;
            }
        })
        .map_or(Ending::Unknown, Ending::Under)
}

/// On Windows, the root's job is ended, and whatever is found under it by who started it.
#[cfg(windows)]
pub fn end(root: &Root) -> Ending {
    crate::windows::end(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Listed> {
        parse(
            "    1     0     1 ??      S   Fri Nov 27 09:00:00 2026
  100     1   100 ??      S   Fri Nov 27 10:00:00 2026
  200   100   200 ttys001 S   Fri Nov 27 10:00:01 2026
  201   200   200 ttys001 S   Fri Nov 27 10:00:02 2026
  202   201   202 ttys001 S   Fri Nov 27 10:00:03 2026
  203     1   202 ttys001 S   Fri Nov 27 10:00:04 2026
  300   100   300 ttys002 S   Fri Nov 27 10:00:05 2026
  301   300   300 ttys002 S   Fri Nov 27 10:00:06 2026
  400     1   999 ttys001 S   Fri Nov 27 10:00:07 2026
  401     1   401 ttys009 S   Fri Nov 27 10:00:08 2026
  402     1   402 ??      S   Fri Nov 27 10:00:09 2026
  403   200   200 ttys001 Z   Fri Nov 27 10:00:10 2026
",
        )
    }

    fn pids(of: &[Listed]) -> Vec<u32> {
        of.iter().map(|p| p.pid).collect()
    }

    fn root(pid: u32, started: &str, tty: &str) -> Root {
        Root { pid, started: started.to_owned(), tty: Some(tty.to_owned()), group: pid, session: pid }
    }

    /// The two panes' programs of the listing above.
    fn pane_200() -> Root {
        root(200, "Fri Nov 27 10:00:01 2026", "ttys001")
    }

    fn pane_300() -> Root {
        root(300, "Fri Nov 27 10:00:05 2026", "ttys002")
    }

    /// The listing without some processes: they have ended.
    fn without(gone: &[u32]) -> Vec<Listed> {
        all().into_iter().filter(|p| !gone.contains(&p.pid)).collect()
    }

    #[test]
    fn a_listing_is_read_with_the_start_time_kept_whole() {
        let all = all();
        assert_eq!(all.len(), 11);
        assert_eq!(
            all[2],
            Listed {
                pid: 200,
                parent: 100,
                group: 200,
                session: None,
                tty: Some("ttys001".to_owned()),
                started: "Fri Nov 27 10:00:01 2026".to_owned()
            }
        );
        // A process with no terminal has none, however the system writes that.
        assert_eq!(all[0].tty, None);
        // One that has ended and waits to be collected is not listed: 403.
        assert!(all.iter().all(|p| p.pid != 403));
        assert!(parse("garbage\n\n  x y z\n").is_empty());
    }

    #[test]
    fn a_tree_is_its_root_its_descendants_and_the_groups_they_lead() {
        // 200 is the pane's program. 201 is its child; 202 leads a group of its own; 203 is
        // in that group though its own parent has already ended. 300 and 301 belong to a
        // different pane; 100 is the host.
        // 400 is on the pane's terminal with no parent and no group left (see below).
        assert_eq!(pids(&tree_of(&all(), &pane_200(), 100)), [200, 201, 202, 203, 400]);
        assert_eq!(pids(&tree_of(&all(), &pane_300(), 100)), [300, 301]);
        // A root that is gone, with nobody left in its group, has no tree.
        let nobody = root(999, "Fri Nov 27 10:00:00 2026", "ttys007");
        assert!(tree_of(&without(&[400]), &nobody, 100).is_empty());
        // The program that asks is never a member, even when it sits inside the tree.
        let host = Root { tty: None, ..root(100, "Fri Nov 27 10:00:00 2026", "") };
        assert_eq!(pids(&tree_of(&all(), &host, 300)), [100, 200, 201, 202, 203]);
    }

    #[test]
    fn a_process_left_behind_on_the_panes_terminal_is_still_the_panes() {
        // 400 was started by something in the pane 200 that has since ended, and so has the
        // leader of its group: nothing but the terminal it is attached to says whose it is.
        assert!(pids(&tree_of(&all(), &pane_200(), 100)).contains(&400));
        // 401 is on a terminal of the person's own, and 402 on none: neither is the pane's.
        assert!(!pids(&tree_of(&all(), &pane_200(), 100)).contains(&401));
        assert!(!pids(&tree_of(&all(), &pane_200(), 100)).contains(&402));
        assert!(!pids(&tree_of(&all(), &pane_300(), 100)).contains(&400));
        // A piped child that did not start its own session (as `Program::converse` runs)
        // inherits its starter's controlling terminal and must not claim siblings on it.
        let piped = Root { session: 100, ..pane_200() };
        assert!(!pids(&tree_of(&all(), &piped, 100)).contains(&400));
        assert!(pids(&tree_of(&all(), &piped, 100)).contains(&200));
    }

    #[test]
    fn what_a_program_left_in_its_group_when_it_ended_is_still_its() {
        // The pane's program 300 has ended. 301 was started by it and is in its group: it
        // has the system's first process for a parent now, and no terminal any more.
        let after: Vec<Listed> = without(&[300])
            .into_iter()
            .map(|p| match p.pid {
                301 => Listed { parent: 1, tty: None, ..p },
                _ => p,
            })
            .collect();
        assert_eq!(pids(&tree_of(&after, &pane_300(), 100)), [301]);
        assert!(under(&after, 301, None, &[pane_300()], 100));
        // The other pane's are not its, and neither is a process in no pane's group.
        assert!(!under(&after, 201, None, &[pane_300()], 100));
        assert!(!under(&after, 402, None, &[pane_300()], 100));

        // The system has since given the number 300 to a new program, which leads a group
        // of its own under the same number: nobody in that group is the pane's.
        let reused = parse(
            "  100     1   100 ??      S   Fri Nov 27 10:00:00 2026
  300     1   300 ttys005 S   Sat Nov 28 08:00:00 2026
  302   300   300 ttys005 S   Sat Nov 28 08:00:01 2026
",
        );
        assert!(tree_of(&reused, &pane_300(), 100).is_empty());
        assert!(!under(&reused, 302, None, &[pane_300()], 100));
    }

    #[test]
    fn a_process_is_known_to_be_inside_a_tree_or_outside_all_of_them() {
        let panes = [pane_200(), pane_300()];
        // The quick listing, as `is_under` reads it: who started whom, and no terminals.
        let all: Vec<Listed> = all().into_iter().map(|p| Listed { tty: None, ..p }).collect();
        // A command an agent ran, three levels down, and one whose own parent has ended.
        assert!(under(&all, 202, None, &panes, 100));
        assert!(under(&all, 203, None, &panes, 100));
        assert!(under(&all, 301, None, &panes, 100));
        // One with no parent and no group left, known only by the pane's terminal.
        assert!(!under(&all, 400, None, &panes, 100));
        assert!(under(&all, 400, Some("ttys001"), &panes, 100));
        // The host itself, the person's own terminal, and a process under none of them.
        assert!(!under(&all, 100, None, &panes, 100));
        assert!(!under(&all, 401, Some("ttys009"), &panes, 100));
        assert!(!under(&all, 1, None, &panes, 100));
        // A pane whose program has ended, its number since given away, holds nobody: not
        // by who started whom, and not by a terminal's name that is in use again.
        let gone = [root(200, "Thu Nov 26 08:00:00 2026", "ttys001")];
        assert!(!under(&all, 201, None, &gone, 100));
        assert!(!under(&all, 400, Some("ttys001"), &gone, 100));
    }

    #[test]
    fn a_pid_that_has_passed_to_another_program_is_not_the_panes_tree() {
        // The pane's program was 200, started at 10:00:01, and is still that process.
        assert_eq!(pids(&tree_of(&all(), &pane_200(), 100)), [200, 201, 202, 203, 400]);
        // The pane's program ended long ago and the system gave its number to something
        // else, which has children of its own. None of that is the pane's to end.
        let long_ago = root(200, "Thu Nov 26 08:00:00 2026", "ttys001");
        assert!(tree_of(&all(), &long_ago, 100).is_empty());
    }

    #[test]
    fn what_a_program_starts_while_it_is_ending_is_found_by_its_group() {
        // The tree of pane 300 was asked to end: 300 and 301, with the group 300 leads.
        let before = all();
        let known = tree_of(&before, &pane_300(), 100);
        let marks = Marks::of(&before, &pane_300(), &known);
        assert_eq!(marks.groups.len(), 1);
        // Both have ended. On its way out 300 started 350, which saves something: it has no
        // parent left and no terminal, and is in the group still.
        let now = parse(
            "  100     1   100 ??      S   Fri Nov 27 10:00:00 2026
  350     1   300 ??      S   Fri Nov 27 10:30:00 2026
  351   350   300 ??      S   Fri Nov 27 10:30:01 2026
  360     1   360 ??      S   Fri Nov 27 10:30:02 2026
",
        );
        assert_eq!(pids(&left_of(&now, &known, &marks, 100)), [350, 351]);
        // With those gone too, nothing is left.
        let later = parse(
            "  100     1   100 ??      S   Fri Nov 27 10:00:00 2026
  360     1   360 ??      S   Fri Nov 27 10:30:02 2026
",
        );
        assert!(left_of(&later, &known, &marks, 100).is_empty());
        // A group's number that has passed to a new leader is a new group: not the tree's.
        let passed_on = parse(
            "  100     1   100 ??      S   Fri Nov 27 10:00:00 2026
  300     1   300 ttys004 S   Sat Nov 28 08:00:00 2026
  370   300   300 ttys004 S   Sat Nov 28 08:00:01 2026
",
        );
        assert!(left_of(&passed_on, &known, &marks, 100).is_empty());
    }

    /// The listing with some processes' sessions said, as the system says them.
    fn in_sessions(mut all: Vec<Listed>, sessions: &[(u32, u32)]) -> Vec<Listed> {
        for p in &mut all {
            p.session = sessions.iter().find(|(pid, _)| *pid == p.pid).map(|(_, session)| *session);
        }
        all
    }

    #[test]
    fn a_job_a_shell_put_in_a_group_of_its_own_is_the_panes_by_its_session() {
        // The pane's program 300 ran a shell with job control, which put its background job
        // 380 in a group of its own. Then 300 ended by itself. The job has the system's first
        // process for a parent, no terminal and its own group; it is in 300's session still.
        let after = in_sessions(
            parse(
                "    1     0     1 ??      S   Fri Nov 27 09:00:00 2026
  100     1   100 ??      S   Fri Nov 27 10:00:00 2026
  380     1   380 ??      S   Fri Nov 27 10:20:00 2026
  381   380   380 ??      S   Fri Nov 27 10:20:01 2026
  402     1   402 ??      S   Fri Nov 27 10:00:09 2026
",
            ),
            &[(1, 1), (100, 100), (380, 300), (381, 300), (402, 402)],
        );
        assert_eq!(pids(&tree_of(&after, &pane_300(), 100)), [380, 381]);
        assert!(under(&after, 380, None, &[pane_300()], 100));
        // One in a session of its own is not the pane's.
        assert!(!under(&after, 402, None, &[pane_300()], 100));
        // And it is still there for whoever waits for the tree to be gone.
        let marks = Marks::of(&after, &pane_300(), &[]);
        assert_eq!(pids(&left_of(&after, &[], &marks, 100)), [380, 381]);

        // The number 300 has since passed to a new program that began a session of its own
        // under it: nobody in that session is the pane's.
        let reused = in_sessions(
            parse(
                "  100     1   100 ??      S   Fri Nov 27 10:00:00 2026
  300     1   300 ttys005 S   Sat Nov 28 08:00:00 2026
  302   300   302 ttys005 S   Sat Nov 28 08:00:01 2026
",
            ),
            &[(100, 100), (300, 300), (302, 300)],
        );
        assert!(tree_of(&reused, &pane_300(), 100).is_empty());
        assert!(!under(&reused, 302, None, &[pane_300()], 100));
    }

    #[test]
    fn a_member_that_began_a_session_of_its_own_is_followed_by_that_session() {
        // 301, started by the pane's program, began a session of its own while it could
        // still be seen to be the pane's. Asked to end, it starts 390 and ends: 390 has no
        // parent left, and is in 301's session.
        let before = in_sessions(all(), &[(300, 300), (301, 301)]);
        let known = tree_of(&before, &pane_300(), 100);
        assert_eq!(pids(&known), [300, 301]);
        let marks = Marks::of(&before, &pane_300(), &known);
        let now = in_sessions(
            parse(
                "  100     1   100 ??      S   Fri Nov 27 10:00:00 2026
  390     1   390 ??      S   Fri Nov 27 10:30:00 2026
",
            ),
            &[(100, 100), (390, 301)],
        );
        assert_eq!(pids(&left_of(&now, &known, &marks, 100)), [390]);
    }

    #[test]
    fn nothing_this_program_was_started_under_is_ever_signalled() {
        // Whatever was chosen: not this program (201), not who started it (200) or who
        // started that (100), and not the system's first process.
        let all = all();
        assert!(!may_signal(&all, 201, 201));
        assert!(!may_signal(&all, 200, 201));
        assert!(!may_signal(&all, 100, 201));
        assert!(!may_signal(&all, 1, 201));
        assert!(!may_signal(&all, 0, 201));
        // Its own children and strangers may be.
        assert!(may_signal(&all, 202, 201));
        assert!(may_signal(&all, 301, 201));
    }

    #[test]
    fn a_list_of_working_folders_is_read_process_by_process() {
        let listing = "p250\nR1\nfcwd\nn/Users/me/project\np410\nfcwd\nn/\np7\nR250\nfcwd\nn/copies/demo/T-1/sub dir\n";
        let at = |pid, parent, folder: &str| WorksIn { pid, parent, folder: folder.to_owned() };
        assert_eq!(
            working_folders(listing),
            [at(250, Some(1), "/Users/me/project"), at(410, None, "/"), at(7, Some(250), "/copies/demo/T-1/sub dir")]
        );
        assert!(working_folders("").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_program_working_in_a_folder_is_found_whoever_started_it() {
        let tmp = tempfile::tempdir().unwrap();
        let inside = tmp.path().join("deep");
        std::fs::create_dir_all(&inside).unwrap();
        assert_eq!(working_in(tmp.path()), Some(Vec::new()));
        // A folder that is not there has nobody in it.
        assert_eq!(working_in(&tmp.path().join("gone")), Some(Vec::new()));

        // Started in a group of its own and left to itself, as a shell's background job is.
        let pid_file = tmp.path().join("pid");
        let done = Program::new("/bin/sh")
            .args([
                "-c",
                "set -m; sh -c 'trap \"\" HUP; cd deep; echo $$ > ../pid; exec sleep 30' </dev/null >/dev/null 2>&1 &",
            ])
            .cwd(tmp.path())
            .output()
            .unwrap();
        assert!(done.success());
        let mut pid = String::new();
        for _ in 0..100 {
            pid = std::fs::read_to_string(&pid_file).unwrap_or_default().trim().to_owned();
            if !pid.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let pid: u32 = pid.parse().unwrap();
        let found = working_in(tmp.path());
        let _ = Program::new("kill").args(["-KILL", &pid.to_string()]).output();
        assert_eq!(found, Some(vec![pid]));
    }

    #[cfg(unix)]
    #[test]
    fn a_program_working_in_a_folder_is_found_however_the_folders_name_is_written() {
        // The system's lister writes a name in its own way: a backslash doubled, a tab as
        // two characters, and a letter that is not plain ASCII as `\xNN` when no language is
        // set, as it is for a host started from the desktop. A folder so named has somebody
        // in it all the same.
        let tmp = tempfile::tempdir().unwrap();
        let named = tmp.path().join("wörk\\in\tg 日本");
        std::fs::create_dir_all(named.join("deep")).unwrap();
        assert_eq!(working_in(&named), Some(Vec::new()));

        let pid_file = tmp.path().join("pid");
        let done = Program::new("/bin/sh")
            .args([
                "-c",
                "set -m; sh -c 'trap \"\" HUP; cd deep; echo $$ > \"$PID_FILE\"; exec sleep 30' </dev/null >/dev/null 2>&1 &",
            ])
            .cwd(&named)
            .env("PID_FILE", &pid_file)
            .output()
            .unwrap();
        assert!(done.success());
        let mut pid = String::new();
        for _ in 0..100 {
            pid = std::fs::read_to_string(&pid_file).unwrap_or_default().trim().to_owned();
            if !pid.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let pid: u32 = pid.parse().unwrap();
        let found = working_in(&named);
        // And a folder beside it whose name begins the same is another folder.
        let beside = tmp.path().join("wörk");
        std::fs::create_dir_all(&beside).unwrap();
        let found_beside = working_in(&beside);
        let _ = Program::new("kill").args(["-KILL", &pid.to_string()]).output();
        assert_eq!(found, Some(vec![pid]));
        assert_eq!(found_beside, Some(Vec::new()));
    }

    #[test]
    fn who_works_in_a_folder_is_read_by_the_listers_own_name_for_it() {
        // The lister (process 900) was started in the folder, and its own line says how it
        // writes the folder's name. Here: no language set, so `é` is two `\xNN`.
        let listing = "p250\nfcwd\nn/Users/me/project\n\
                       p7\nfcwd\nn/copies/d\\xc3\\xa9mo/T-1/sub dir\n\
                       p8\nfcwd\nn/copies/d\\xc3\\xa9mo/T-1\n\
                       p9\nfcwd\nn/copies/d\\xc3\\xa9mo/T-10\n\
                       p900\nfcwd\nn/copies/d\\xc3\\xa9mo/T-1\n\
                       p33\nfcwd\nn/copies/d\\xc3\\xa9mo/T-1/a\n";
        // Process 33 is whoever asks: it is not counted, and neither is the lister.
        assert_eq!(working_where(listing, 900, 33), Some(vec![7, 8]));
        // A listing in which the lister is not found says nothing about the folder: its
        // name for it is not known, and nobody can be said to be out of it.
        assert_eq!(working_where(listing, 901, 33), None);
        assert_eq!(working_where("", 900, 33), None);
    }

    #[test]
    fn what_the_lister_itself_started_is_not_somebody_working_in_the_folder() {
        // The lister may do part of its work in a process of its own, which stands where
        // the lister stands. It names who started each process (`R`).
        let listing = "p900\nR400\nfcwd\nn/copies/demo/T-1\n\
                       p901\nR900\nfcwd\nn/copies/demo/T-1\n\
                       p7\nR1\nfcwd\nn/copies/demo/T-1\n";
        assert_eq!(working_where(listing, 900, 33), Some(vec![7]));
    }

    #[test]
    fn linux_proc_stat_session_parses_processes_and_ignores_kernel_thread_zero() {
        // Regular process whose comm contains spaces and parentheses.
        assert_eq!(parse_linux_stat_session("1234 (kworker (a) b) S 100 200 300 0 -1"), Some(300));
        // Linux kernel thread (kthreadd, sid == 0) must return None rather than panic.
        assert_eq!(parse_linux_stat_session("2 (kthreadd) S 0 0 0 0 -1"), None);
        assert_eq!(parse_linux_stat_session("malformed"), None);
    }
}
