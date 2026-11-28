pub use cf_process::Program;
mod tree {
//! Ending a whole process tree.
//!
//! A program started in a pane starts others: an agent's shell commands, their children,
//! servers left in the background. Some ignore the terminal going away, and some are put in a
//! process group of their own. Closing the pane has to end all of them, so the tree is read
//! while its root is still alive, every member is asked to end, and whichever is still there
//! after a moment is ended without being asked.
//!
//! A process is the tree's by who started it, by the terminal it is on, and by its process
//! group. Only the group outlasts the root: once the pane's program has ended, what it left
//! behind has the system's first process for a parent and no terminal, and is still in the
//! group the program led. The system gives a group's number to no new process while anyone
//! is in the group.
//!
//! What cannot be found: a process that left its group by itself (a daemon) after whoever
//! started it had ended. The system keeps no trace of where such a one came from.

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
            Some(Listed {
                pid,
                parent,
                group,
                tty,
                started,
            })
        })
        .collect()
}

/// Every process, with its terminal and without those that have already ended. The system
/// takes several times as long over this as over [`listed_quickly`].
#[cfg(unix)]
fn listed() -> Option<Vec<Listed>> {
    let done = Program::new("ps")
        .args(["-axo", "pid=,ppid=,pgid=,tty=,stat=,lstart="])
        .output()
        .ok()?;
    let all = parse(&String::from_utf8_lossy(&done.stdout));
    // A list with nobody in it is a list that could not be read.
    (done.success() && !all.is_empty()).then_some(all)
}

/// Every process, with who started it and when: enough to follow a process up to whoever
/// started it.
#[cfg(unix)]
fn listed_quickly() -> Option<Vec<Listed>> {
    let done = Program::new("ps")
        .args(["-axo", "pid=,ppid=,pgid=,lstart="])
        .output()
        .ok()?;
    let all = parse_as(&String::from_utf8_lossy(&done.stdout), false);
    (done.success() && !all.is_empty()).then_some(all)
}

/// The terminal one process is attached to.
#[cfg(unix)]
fn terminal_of(pid: u32) -> Option<String> {
    let done = Program::new("ps")
        .args(["-o", "tty=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    terminal(&String::from_utf8_lossy(&done.stdout))
}

/// A program this one started, as the system knows it: its number, when it started, the
/// terminal it was given and the process group it was in. Number and start time together name
/// one process, so a number the system has since given away is never taken for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    pub pid: u32,
    pub started: String,
    pub tty: Option<String>,
    /// A pane's program leads a group of its own: this is then its own number.
    pub group: u32,
}

/// A process group, and who led it when it was written down.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Group {
    id: u32,
    leader_started: String,
}

/// Whether `root` is still running: its number, and its start time with it.
fn alive(all: &[Listed], root: &Root) -> bool {
    all.iter().any(|p| p.pid == root.pid && p.started == root.started)
}

/// Whether a group is still the one that was written down. The system gives a group's number
/// to no new process while the group has members, so the number is another group's only when
/// a process has it now that is not the leader of then.
fn same_group_still(all: &[Listed], group: &Group) -> bool {
    all.iter()
        .find(|p| p.pid == group.id)
        .is_none_or(|p| p.started == group.leader_started)
}

/// The group `root` led, when it led one.
fn own_group(root: &Root) -> Option<Group> {
    (root.group == root.pid).then(|| Group {
        id: root.group,
        leader_started: root.started.clone(),
    })
}

/// The groups led by one of `members`. A group that a member is merely in is not among them:
/// it may hold processes that are nobody's here.
fn led_by(members: &[Listed]) -> Vec<Group> {
    members
        .iter()
        .filter(|p| p.group == p.pid)
        .map(|p| Group {
            id: p.pid,
            leader_started: p.started.clone(),
        })
        .collect()
}

/// `found`, with everything its members started and every process in a group one of them
/// leads, however far down.
fn with_what_they_started(all: &[Listed], mut found: HashSet<u32>, me: u32) -> Vec<Listed> {
    loop {
        let leaders: HashSet<u32> = all
            .iter()
            .filter(|p| found.contains(&p.pid) && p.group == p.pid)
            .map(|p| p.pid)
            .collect();
        let before = found.len();
        for p in all {
            if p.pid > 1
                && p.pid != me
                && (found.contains(&p.parent) || leaders.contains(&p.group))
            {
                found.insert(p.pid);
            }
        }
        if found.len() == before {
            break;
        }
    }
    all.iter()
        .filter(|p| found.contains(&p.pid))
        .cloned()
        .collect()
}

/// The processes that are `root`'s, `root` included while it runs: every process on the
/// terminal it was given, every process in the group it led, and whatever those started. A
/// pane's program has a terminal and a group of its own, so what was started there and then
/// lost whoever started it is still found; and what it left behind when it ended is found by
/// the group alone.
///
/// A process that has `root`'s number and another start time is someone else's: the system
/// has given the number away. Nothing is `root`'s by that number then.
fn tree_of(all: &[Listed], root: &Root, me: u32) -> Vec<Listed> {
    let mut found: HashSet<u32> = HashSet::new();
    if alive(all, root) {
        found.insert(root.pid);
        let terminal = all
            .iter()
            .find(|p| p.pid == root.pid)
            .and_then(|p| p.tty.as_deref());
        if let Some(terminal) = terminal {
            for p in all {
                if p.pid > 1 && p.pid != me && p.tty.as_deref() == Some(terminal) {
                    found.insert(p.pid);
                }
            }
        }
    }
    if let Some(group) = own_group(root).filter(|group| same_group_still(all, group)) {
        for p in all {
            if p.pid > 1 && p.pid != me && p.group == group.id {
                found.insert(p.pid);
            }
        }
    }
    with_what_they_started(all, found, me)
}

/// What is left of a tree that was asked to end: the processes written down then that are
/// still there, whoever is in a group that one of them led, and whatever those have started
/// since.
fn left_of(now: &[Listed], known: &[Listed], groups: &[Group], me: u32) -> Vec<Listed> {
    let found: HashSet<u32> = now
        .iter()
        .filter(|p| p.pid > 1 && p.pid != me)
        .filter(|p| {
            known.iter().any(|was| was.pid == p.pid && was.started == p.started)
                || groups
                    .iter()
                    .any(|group| p.group == group.id && same_group_still(now, group))
        })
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
fn under(
    all: &[Listed],
    pid: u32,
    on_terminal: Option<&str>,
    roots: &[Root],
    me: u32,
) -> bool {
    roots.iter().any(|root| {
        tree_of(all, root, me).iter().any(|member| member.pid == pid)
            // A terminal's name is used again once its program has ended: it says whose a
            // process is only while that program runs.
            || (alive(all, root) && on_terminal.is_some() && on_terminal == root.tty.as_deref())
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

#[cfg(not(unix))]
pub fn is_under(_pid: u32, _roots: &[Root]) -> Option<bool> {
    None
}

/// The process `pid`, a program this one has just started, as the system knows it: for
/// [`end`] and [`is_under`] to know it by later.
#[cfg(unix)]
pub fn known(pid: u32) -> Option<Root> {
    let done = Program::new("ps")
        .args(["-o", "pgid=,tty=,lstart=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let line = String::from_utf8_lossy(&done.stdout);
    let mut words = line.split_whitespace();
    let group = words.next()?.parse().ok()?;
    let tty = terminal(words.next()?);
    let started = words.collect::<Vec<_>>().join(" ");
    (!started.is_empty()).then_some(Root {
        pid,
        started,
        tty,
        group,
    })
}

#[cfg(not(unix))]
pub fn known(_pid: u32) -> Option<Root> {
    None
}

#[cfg(unix)]
fn signal(name: &str, all: &[Listed], chosen: &[Listed], me: u32) {
    let pids: Vec<String> = chosen
        .iter()
        .filter(|p| may_signal(all, p.pid, me))
        .map(|p| p.pid.to_string())
        .collect();
    if pids.is_empty() {
        return;
    }
    let _ = Program::new("kill").arg(format!("-{name}")).args(pids).output();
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
    // The groups are written down now, while their leaders can be seen: a process started
    // by one that is on its way out is in its group still, and has no other mark of it.
    let mut groups = led_by(&tree);
    if let Some(own) = own_group(root).filter(|own| same_group_still(&all, own)) {
        if !groups.contains(&own) {
            groups.push(own);
        }
    }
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
                let left = left_of(&now, &known, &groups, me);
                if left.is_empty() {
                    return true;
                }
                for group in led_by(&left) {
                    if !groups.contains(&group) {
                        groups.push(group);
                    }
                }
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

/// Ending a tree on Windows is done with a Job Object, which this crate does not have yet.
#[cfg(not(unix))]
pub fn end(_root: &Root) -> Ending {
    Ending::Unknown
}


pub fn exercise() {
  // Only the current snapshot is available. The first owner at 09:00
  // and the next owner at 11:00 have both exited. A job of the latter remains.
  let all=parse("1 0 1 ?? S begin
100 1 100 ?? S before
450 1 300 ?? S later");
  let old=Root {pid:300,group:300,started:"09:00".into(),tty:Some("ttys001".into())};
  let chosen=tree_of(&all,&old,100);
  let inside=under(&all,450,None,&[old],100);
  let allowed=may_signal(&all,450,100);
  println!("unrelated remaining member of reused leaderless group: selected={}, classified_inside={}, may_signal={}",chosen.iter().any(|p|p.pid==450),inside,allowed);
}
}
fn main() { tree::exercise() }
