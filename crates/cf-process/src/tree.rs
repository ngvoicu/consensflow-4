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
    /// When it started, as the system prints it. With the pid it names one process, so a pid
    /// that was given to a new process in the meantime is never signalled.
    started: String,
}

fn parse(listing: &str) -> Vec<Listed> {
    listing
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let pid = words.next()?.parse().ok()?;
            let parent = words.next()?.parse().ok()?;
            let group = words.next()?.parse().ok()?;
            let started = words.collect::<Vec<_>>().join(" ");
            Some(Listed {
                pid,
                parent,
                group,
                started,
            })
        })
        .collect()
}

#[cfg(unix)]
fn listed() -> Vec<Listed> {
    Program::new("ps")
        .args(["-axo", "pid=,ppid=,pgid=,lstart="])
        .output()
        .map(|done| parse(&String::from_utf8_lossy(&done.stdout)))
        .unwrap_or_default()
}

/// The processes under `root`, `root` included: its descendants, and every process in a
/// process group that one of them leads (a member whose own parent has already ended is
/// found that way).
fn members(all: &[Listed], root: u32, me: u32) -> Vec<Listed> {
    let mut found: HashSet<u32> = HashSet::new();
    if all.iter().any(|p| p.pid == root) {
        found.insert(root);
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

/// Whether `pid` is inside one of the trees whose programs are `roots`, each given with when
/// it started.
fn under(all: &[Listed], pid: u32, roots: &[(u32, String)], me: u32) -> bool {
    roots.iter().any(|(root, started)| {
        tree_of(all, *root, started, me)
            .iter()
            .any(|member| member.pid == pid)
    })
}

/// Whether the process `pid` was started, however far down, by one of `roots`: programs this
/// one started, each with what [`started_at`] said of it.
#[cfg(unix)]
pub fn is_under(pid: u32, roots: &[(u32, String)]) -> bool {
    under(&listed(), pid, roots, std::process::id())
}

#[cfg(not(unix))]
pub fn is_under(_pid: u32, _roots: &[(u32, String)]) -> bool {
    false
}

/// When the process `pid` started, as the system prints it, for [`end`] to know it by later.
#[cfg(unix)]
pub fn started_at(pid: u32) -> Option<String> {
    let done = Program::new("ps")
        .args(["-o", "lstart=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let started = String::from_utf8_lossy(&done.stdout)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (!started.is_empty()).then_some(started)
}

#[cfg(not(unix))]
pub fn started_at(_pid: u32) -> Option<String> {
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
/// `root` must be a process this program started, and `started` what [`started_at`] said of it
/// then: a number that has since passed to another process is left alone.
#[cfg(unix)]
pub fn end(root: u32, started: &str) -> Option<JoinHandle<()>> {
    let me = std::process::id();
    if root <= 1 || root == me {
        return None;
    }
    let tree = tree_of(&listed(), root, started, me);
    if tree.is_empty() {
        return None;
    }
    signal("TERM", &tree.iter().map(|p| p.pid).collect::<Vec<_>>());
    std::thread::Builder::new()
        .name("cf-tree-end".to_owned())
        .spawn(move || {
            std::thread::sleep(GRACE);
            let now = listed();
            let left: Vec<u32> = tree
                .iter()
                .filter(|was| now.iter().any(|p| p.pid == was.pid && p.started == was.started))
                .map(|p| p.pid)
                .collect();
            signal("KILL", &left);
        })
        .ok()
}

/// Ending a tree on Windows is done with a Job Object, which this crate does not have yet.
#[cfg(not(unix))]
pub fn end(_root: u32, _started: &str) -> Option<JoinHandle<()>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Listed> {
        parse(
            "    1     0     1 Fri Nov 27 09:00:00 2026
  100     1   100 Fri Nov 27 10:00:00 2026
  200   100   200 Fri Nov 27 10:00:01 2026
  201   200   200 Fri Nov 27 10:00:02 2026
  202   201   202 Fri Nov 27 10:00:03 2026
  203     1   202 Fri Nov 27 10:00:04 2026
  300   100   300 Fri Nov 27 10:00:05 2026
  301   300   300 Fri Nov 27 10:00:06 2026
",
        )
    }

    fn pids(of: &[Listed]) -> Vec<u32> {
        of.iter().map(|p| p.pid).collect()
    }

    #[test]
    fn a_listing_is_read_with_the_start_time_kept_whole() {
        let all = all();
        assert_eq!(all.len(), 8);
        assert_eq!(
            all[2],
            Listed {
                pid: 200,
                parent: 100,
                group: 200,
                started: "Fri Nov 27 10:00:01 2026".to_owned()
            }
        );
        assert!(parse("garbage\n\n  x y z\n").is_empty());
    }

    #[test]
    fn a_tree_is_its_root_its_descendants_and_the_groups_they_lead() {
        // 200 is the pane's program. 201 is its child; 202 leads a group of its own; 203 is
        // in that group though its own parent has already ended. 300 and 301 belong to a
        // different pane; 100 is the host.
        assert_eq!(pids(&members(&all(), 200, 100)), [200, 201, 202, 203]);
        assert_eq!(pids(&members(&all(), 300, 100)), [300, 301]);
        // A root that is gone has no tree.
        assert!(members(&all(), 999, 100).is_empty());
        // The program that asks is never a member, even when it sits inside the tree.
        assert_eq!(pids(&members(&all(), 100, 300)), [100, 200, 201, 202, 203]);
    }

    #[test]
    fn a_process_is_known_to_be_inside_a_tree_or_outside_all_of_them() {
        let panes = [
            (200, "Fri Nov 27 10:00:01 2026".to_owned()),
            (300, "Fri Nov 27 10:00:05 2026".to_owned()),
        ];
        // A command an agent ran, three levels down, and one whose own parent has ended.
        assert!(under(&all(), 202, &panes, 100));
        assert!(under(&all(), 203, &panes, 100));
        assert!(under(&all(), 301, &panes, 100));
        // The host itself, and a process that is under none of them.
        assert!(!under(&all(), 100, &panes, 100));
        assert!(!under(&all(), 1, &panes, 100));
        assert!(!under(&all(), 999, &panes, 100));
        // A pane whose program has ended, its number since given away, holds nobody.
        let gone = [(200, "Thu Nov 26 08:00:00 2026".to_owned())];
        assert!(!under(&all(), 201, &gone, 100));
    }

    #[test]
    fn a_pid_that_has_passed_to_another_program_is_not_the_panes_tree() {
        // The pane's program was 200, started at 10:00:01, and is still that process.
        assert_eq!(
            pids(&tree_of(&all(), 200, "Fri Nov 27 10:00:01 2026", 100)),
            [200, 201, 202, 203]
        );
        // The pane's program ended long ago and the system gave its number to something
        // else, which has children of its own. None of that is the pane's to end.
        assert!(tree_of(&all(), 200, "Thu Nov 26 08:00:00 2026", 100).is_empty());
    }
}
