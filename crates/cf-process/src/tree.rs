//! Ending a whole process tree.
//!
//! A program started in a pane starts others: an agent's shell commands, their children,
//! servers left in the background. Some ignore the terminal going away, and some are put in a
//! process group of their own. Closing the pane has to end all of them, so the tree is read
//! while its root is still alive, every member is asked to end, and whichever is still there
//! after a moment is ended without being asked.

use std::collections::HashSet;
use std::thread::JoinHandle;
use std::time::Duration;

use crate::Program;

/// How long a process is given to end after being asked.
const GRACE: Duration = Duration::from_millis(700);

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
fn listed() -> Vec<Listed> {
    Program::new("ps")
        .args(["-axo", "pid=,ppid=,pgid=,tty=,stat=,lstart="])
        .output()
        .map(|done| parse(&String::from_utf8_lossy(&done.stdout)))
        .unwrap_or_default()
}

/// Every process, with who started it and when: enough to follow a process up to whoever
/// started it.
#[cfg(unix)]
fn listed_quickly() -> Vec<Listed> {
    Program::new("ps")
        .args(["-axo", "pid=,ppid=,pgid=,lstart="])
        .output()
        .map(|done| parse_as(&String::from_utf8_lossy(&done.stdout), false))
        .unwrap_or_default()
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

/// A program this one started, as the system knows it: its number, when it started, and the
/// terminal it was given. Number and start time together name one process, so a number the
/// system has since given away is never taken for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    pub pid: u32,
    pub started: String,
    pub tty: Option<String>,
}

/// The processes under `root`, `root` included: its descendants, every process in a process
/// group that one of them leads, and every process on the terminal `root` is attached to. A
/// pane's program has a terminal of its own, so what was started there and then lost its
/// parent and its group's leader is still found by it.
fn members(all: &[Listed], root: u32, me: u32) -> Vec<Listed> {
    let mut found: HashSet<u32> = HashSet::new();
    let terminal = all
        .iter()
        .find(|p| p.pid == root)
        .and_then(|p| p.tty.as_deref());
    if all.iter().any(|p| p.pid == root) {
        found.insert(root);
    }
    if let Some(terminal) = terminal {
        for p in all {
            if p.pid > 1 && p.pid != me && p.tty.as_deref() == Some(terminal) {
                found.insert(p.pid);
            }
        }
    }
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

/// The tree to end for a pane whose program was `root`, started at `started`. A process with
/// that number and another start time is someone else's: the pane's program has ended and the
/// system has given its number away. Nothing is the pane's to end then.
fn tree_of(all: &[Listed], root: u32, started: &str, me: u32) -> Vec<Listed> {
    if !all.iter().any(|p| p.pid == root && p.started == started) {
        return Vec::new();
    }
    members(all, root, me)
}

/// Whether `pid` is inside one of the trees whose programs are `roots`. `on_terminal` is the
/// terminal `pid` is attached to: a process left on a root's own terminal is that root's,
/// whoever started it has ended since.
fn under(
    all: &[Listed],
    pid: u32,
    on_terminal: Option<&str>,
    roots: &[Root],
    me: u32,
) -> bool {
    roots.iter().any(|root| {
        let tree = tree_of(all, root.pid, &root.started, me);
        // An empty tree: the root has ended, and nothing is its any more.
        !tree.is_empty()
            && (tree.iter().any(|member| member.pid == pid)
                || (on_terminal.is_some() && on_terminal == root.tty.as_deref()))
    })
}

/// Whether the process `pid` was started, however far down, by one of `roots`: programs this
/// one started, each as [`known`] gave it. `None` when that cannot be told: the system's list
/// of processes could not be read, or `pid` is not in it.
#[cfg(unix)]
pub fn is_under(pid: u32, roots: &[Root]) -> Option<bool> {
    let all = listed_quickly();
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
        .args(["-o", "tty=,lstart=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let line = String::from_utf8_lossy(&done.stdout);
    let mut words = line.split_whitespace();
    let tty = terminal(words.next()?);
    let started = words.collect::<Vec<_>>().join(" ");
    (!started.is_empty()).then_some(Root { pid, started, tty })
}

#[cfg(not(unix))]
pub fn known(_pid: u32) -> Option<Root> {
    None
}

#[cfg(unix)]
fn signal(name: &str, pids: &[u32]) {
    if pids.is_empty() {
        return;
    }
    let _ = Program::new("kill")
        .arg(format!("-{name}"))
        .args(pids.iter().map(u32::to_string))
        .output();
}

/// Asks every process under `root` to end, `root` included, and ends without asking whichever
/// is still there after a moment. Returns at once; the handle is done when the tree is gone.
/// `root` must be a program this one started, as [`known`] gave it then: a number that has
/// since passed to another process is left alone.
#[cfg(unix)]
pub fn end(root: &Root) -> Option<JoinHandle<()>> {
    let me = std::process::id();
    if root.pid <= 1 || root.pid == me {
        return None;
    }
    let tree = tree_of(&listed(), root.pid, &root.started, me);
    if tree.is_empty() {
        return None;
    }
    signal("TERM", &tree.iter().map(|p| p.pid).collect::<Vec<_>>());
    std::thread::Builder::new()
        .name("cf-tree-end".to_owned())
        .spawn(move || {
            std::thread::sleep(GRACE);
            // Ended without being asked, and looked at again until none is left: the same
            // processes, known by number and start time, and whatever they started since.
            let mut tree = tree;
            for _ in 0..30 {
                let now = listed();
                let mut left: Vec<Listed> = tree
                    .iter()
                    .filter(|was| now.iter().any(|p| p.pid == was.pid && p.started == was.started))
                    .cloned()
                    .collect();
                for survivor in left.clone() {
                    for child in members(&now, survivor.pid, me) {
                        if !left.iter().any(|p| p.pid == child.pid) {
                            left.push(child);
                        }
                    }
                }
                if left.is_empty() {
                    break;
                }
                signal("KILL", &left.iter().map(|p| p.pid).collect::<Vec<_>>());
                tree = left;
                std::thread::sleep(Duration::from_millis(100));
            }
        })
        .ok()
}

/// Ending a tree on Windows is done with a Job Object, which this crate does not have yet.
#[cfg(not(unix))]
pub fn end(_root: &Root) -> Option<JoinHandle<()>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Listed> {
        parse(
            "    1     0     1 ??      Fri Nov 27 09:00:00 2026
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
        assert_eq!(pids(&members(&all(), 200, 100)), [200, 201, 202, 203, 400]);
        assert_eq!(pids(&members(&all(), 300, 100)), [300, 301]);
        // A root that is gone has no tree.
        assert!(members(&all(), 999, 100).is_empty());
        // The program that asks is never a member, even when it sits inside the tree.
        assert_eq!(pids(&members(&all(), 100, 300)), [100, 200, 201, 202, 203]);
    }

    #[test]
    fn a_process_left_behind_on_the_panes_terminal_is_still_the_panes() {
        // 400 was started by something in the pane 200 that has since ended, and so has the
        // leader of its group: nothing but the terminal it is attached to says whose it is.
        assert!(pids(&members(&all(), 200, 100)).contains(&400));
        // 401 is on a terminal of the person's own, and 402 on none: neither is the pane's.
        assert!(!pids(&members(&all(), 200, 100)).contains(&401));
        assert!(!pids(&members(&all(), 200, 100)).contains(&402));
        assert!(!pids(&members(&all(), 300, 100)).contains(&400));
    }

    #[test]
    fn a_process_is_known_to_be_inside_a_tree_or_outside_all_of_them() {
        let root = |pid, started: &str, tty: &str| Root {
            pid,
            started: started.to_owned(),
            tty: Some(tty.to_owned()),
        };
        let panes = [
            root(200, "Fri Nov 27 10:00:01 2026", "ttys001"),
            root(300, "Fri Nov 27 10:00:05 2026", "ttys002"),
        ];
        // The quick listing, as `is_under` reads it: who started whom, and no terminals.
        let all: Vec<Listed> = all()
            .into_iter()
            .map(|p| Listed { tty: None, ..p })
            .collect();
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
        assert_eq!(
            pids(&tree_of(&all(), 200, "Fri Nov 27 10:00:01 2026", 100)),
            [200, 201, 202, 203, 400]
        );
        // The pane's program ended long ago and the system gave its number to something
        // else, which has children of its own. None of that is the pane's to end.
        assert!(tree_of(&all(), 200, "Thu Nov 26 08:00:00 2026", 100).is_empty());
    }
}
