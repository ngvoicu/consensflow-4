//! Integration suite: host crashes, orderly stops, leftover cleanup, pause/resume, and conversation resume.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;

#[test]
#[ignore = "the body of a host that other tests start as a process of its own"]
fn the_host_as_a_process_of_its_own() {
    common::run_host_as_a_process_of_its_own();
}

/// A command of the stand-in agent's that outlives its terminal as Codex's and Devin's
/// do: it runs in a session of its own, with no terminal. It writes its number into `at`.
fn a_command_in_a_session_of_its_own(at: &str) -> String {
    format!("perl -MPOSIX -e 'POSIX::setsid(); open(F, \">\", $ARGV[0]); print F $$; close F; sleep 600' {at}")
}

fn number_in(file: &Path) -> Option<u32> {
    std::fs::read_to_string(file).ok()?.trim().parse().ok()
}

/// Ends a process a test left running, at the test's end, if it is still the test's: its
/// command line holds the scene's own folder.
struct EndsItsOwn {
    files: Vec<PathBuf>,
    mark: String,
}

impl Drop for EndsItsOwn {
    fn drop(&mut self) {
        for pid in self.files.iter().filter_map(|file| number_in(file)) {
            let named = Program::new("ps")
                .args(["-o", "command=", "-p", &pid.to_string()])
                .output()
                .map(|done| String::from_utf8_lossy(&done.stdout).into_owned())
                .unwrap_or_default();
            if named.contains(&self.mark) {
                let _ = Program::new("kill").args(["-9", &pid.to_string()]).output();
            }
        }
    }
}

#[test]
fn a_host_killed_outright_takes_its_terminals_with_it_and_not_a_command_in_a_session_of_its_own() {
    // What a crash leaves, as it was seen with real harnesses: the harness ends with its
    // terminal; a command its agent was running in a session of its own goes on.
    let mut scene = Scene::apart();
    let (own, left) = (scene.out.join("standin.pid"), scene.out.join("left.pid"));
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: scene.out.to_string_lossy().into_owned() };
    scene.member(
        "w1",
        "worker",
        &[&format!(
            "cf4 inbox > /dev/null; echo $$ > {}; {}",
            own.display(),
            a_command_in_a_session_of_its_own(&left.to_string_lossy())
        )],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the agent's command to run", || number_in(&left).is_some());
    let (standin, command) = (number_in(&own).unwrap(), number_in(&left).unwrap());
    assert!(is_running(standin) && is_running(command));

    scene.kill_host();
    wait(10, "the stand-in to end with its terminal", || !is_running(standin));
    assert!(is_running(command), "the command in a session of its own went with the host");

    // Opened again on the same store: the board is as it was left.
    scene.open_again(&STAND_IN);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working));
    assert!(is_running(command));
}

#[cfg(target_os = "macos")]
fn recorded_processes(scene: &Scene, member: &str) -> Vec<cf_ledger::SeenProcess> {
    let store = store_of(scene);
    let project = store.projects().unwrap().remove(0);
    let member = store.member_by_name(project.id, member).unwrap().unwrap();
    store.member_processes(member.id).unwrap()
}

/// The processes running now that the scene's store says are of a member's terminals: by
/// what was written down while they lived and by the rule the host itself goes by, as a
/// host that comes later finds them.
#[cfg(target_os = "macos")]
fn running_and_written_down_as(scene: &Scene, member: &str) -> Vec<u32> {
    use cf_process::identity;
    let boot = identity::boot().unwrap();
    let seen: Vec<identity::Seen> = recorded_processes(scene, member)
        .into_iter()
        .filter(|row| row.boot == boot)
        .map(|row| identity::Seen { unique: row.unique, version: row.version })
        .collect();
    let mut named: Vec<u32> =
        identity::theirs(&identity::all().unwrap(), &seen, None, &|_| true).iter().map(|p| p.pid).collect();
    named.sort_unstable();
    named
}

#[cfg(target_os = "macos")]
#[test]
fn what_a_killed_hosts_terminal_left_is_known_by_what_was_written_down_and_a_stranger_is_not() {
    // The owner, 2026-11-29: "end a surviving process only when ownership is established,
    // leave unrelated processes alone". This is the establishing, and it ends nothing: the
    // command a worker was running is known as the worker's to a host that comes after the
    // one that was killed, and a process of someone else's in the same folder is not.
    let mut scene = Scene::apart();
    let (own, left, strange) =
        (scene.out.join("standin.pid"), scene.out.join("left.pid"), scene.out.join("stranger.pid"));
    let _ends =
        EndsItsOwn { files: vec![left.clone(), strange.clone()], mark: scene.out.to_string_lossy().into_owned() };
    scene.member(
        "w1",
        "worker",
        &[&format!(
            "cf4 inbox > /dev/null; echo $$ > {}; {}",
            own.display(),
            a_command_in_a_session_of_its_own(&left.to_string_lossy())
        )],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the agent's command to run", || number_in(&left).is_some());
    let (standin, command) = (number_in(&own).unwrap(), number_in(&left).unwrap());

    // Someone else's process, working in the very folder the task's copy is: the person's
    // own, say, started from a terminal of theirs.
    let copy = scene.project.clone();
    let stranger = a_stranger_working_in(&copy, &strange, &scene.out.join("a-stranger"));
    assert!(is_running(standin) && is_running(command) && is_running(stranger));

    // Written down while the host lives: at each report of the harness, and four times a
    // second through a turn. While its shell runs, the command is the member's through it
    // (the shell is the stand-in's child); once the command itself is in the store, it is
    // the member's with the shell gone. That is what is waited for: the stand-in's shell
    // ends with the terminal, as a real harness's does not always.
    assert!(running_and_written_down_as(&scene, "w1").contains(&command), "by its shell, at once");
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    let while_it_lived = running_and_written_down_as(&scene, "w1");
    assert!(while_it_lived.contains(&standin), "{while_it_lived:?}");
    assert!(!while_it_lived.contains(&stranger), "{while_it_lived:?}");
    assert!(!while_it_lived.contains(&std::process::id()), "{while_it_lived:?}");

    scene.kill_host();
    wait(10, "the stand-in to end with its terminal", || !is_running(standin));
    // What the terminal left, as a host that comes later finds it: the command, alone.
    assert_eq!(running_and_written_down_as(&scene, "w1"), [command]);
    // Both work in the project's folder. A folder says nothing of whose a process is.
    let there = cf_process::tree::working_in(&copy).expect("who works in the project's folder");
    assert!(there.contains(&command) && there.contains(&stranger), "{there:?}");

    // Opened again on the same store: what was written down is still there, and still
    // names the command alone. Nothing is ended by any of it.
    scene.open_again(&STAND_IN);
    assert_eq!(running_and_written_down_as(&scene, "w1"), [command]);
    assert!(is_running(command) && is_running(stranger));
}

/// A macOS exec changes the version without changing the pid. Wait for the
/// host to record the program now running, even if it already saw its shell.
#[cfg(target_os = "macos")]
fn is_written_down_as(scene: &Scene, member: &str, pid: u32) -> bool {
    let Some(now) = cf_process::identity::of(pid) else { return false };
    recorded_processes(scene, member).iter().any(|row| row.pid == pid && row.version == now.version)
}

/// A claim that nothing was recorded must still catch an earlier exec or a process that exited.
#[cfg(target_os = "macos")]
fn has_recorded_pid(scene: &Scene, member: &str, pid: u32) -> bool {
    recorded_processes(scene, member).iter().any(|row| row.pid == pid)
}

/// Someone else's process, working in `folder`: the person's own, say, started from a
/// terminal of theirs. Its number is written into `at`.
#[cfg(target_os = "macos")]
fn a_stranger_working_in(folder: &Path, at: &Path, mark: &Path) -> u32 {
    let started = Program::new("/bin/sh")
        .args(["-c", "cd \"$0\"; perl -e 'sleep 600' \"$1\" < /dev/null > /dev/null 2>&1 & echo $!"])
        .args([folder.as_os_str(), mark.as_os_str()])
        .output()
        .unwrap();
    std::fs::write(at, &started.stdout).unwrap();
    number_in(at).expect("the stranger's number")
}

#[cfg(target_os = "macos")]
#[test]
fn a_resume_ends_what_the_killed_hosts_terminal_left_and_leaves_a_stranger_in_the_same_folder() {
    // The owner, 2026-11-29: "kill the host while a worker command is running, reopen,
    // press Resume, and show that the worker continues the same task in the same
    // conversation, its old command is gone, and an unrelated process in the same folder
    // is still running."
    let mut scene = Scene::apart();
    let (own, left, strange) =
        (scene.out.join("standin.pid"), scene.out.join("left.pid"), scene.out.join("stranger.pid"));
    let _ends =
        EndsItsOwn { files: vec![left.clone(), strange.clone()], mark: scene.out.to_string_lossy().into_owned() };
    let w1_read = scene.o("w1-read.txt");
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $$ > {}; {}",
                own.display(),
                a_command_in_a_session_of_its_own(&left.to_string_lossy())
            ),
            &format!("cf4 inbox > {w1_read}; echo hi > hello.txt; cf4 task finish 'done after coming back'"),
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the agent's command to run", || number_in(&left).is_some());
    let (standin, command) = (number_in(&own).unwrap(), number_in(&left).unwrap());
    let copy = scene.project.clone();
    let stranger = a_stranger_working_in(&copy, &strange, &scene.out.join("a-stranger"));
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));

    scene.kill_host();
    wait(10, "the stand-in to end with its terminal", || !is_running(standin));
    assert!(is_running(command) && is_running(stranger));

    // Opened again: paused, and nothing is ended by opening.
    scene.open_again(&STAND_IN);
    std::thread::sleep(Duration::from_secs(1));
    assert!(is_running(command) && is_running(stranger));

    // Resume: the old command is gone before the worker's terminal is back; the stranger
    // in the same folder runs on; and the worker goes on with the same task.
    let resumed = {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    assert!(resumed.contains("w1"), "{resumed}");
    wait(20, "the old command to be ended", || !is_running(command));
    scene.wait_task("T-1", TaskState::Done);
    assert!(scene.out("w1-read.txt").contains("T-1"), "{}", scene.out("w1-read.txt"));
    // The agent is told, with its first read, what was ended, so that it runs it again.
    assert!(
        scene.out("w1-read.txt").contains(&format!(
            "Those commands were stopped before restart: perl (pid {command}) from T-1. Check what completed and re-run anything still needed."
        )),
        "{}",
        scene.out("w1-read.txt")
    );
    assert!(is_running(stranger), "the stranger was ended");
    // In the same conversation: started on a name, and taken up on that same name.
    let started = std::fs::read_to_string(scene.root.join("w1.steps.conversations")).unwrap();
    let lines: Vec<&str> = started.lines().collect();
    assert_eq!(lines.len(), 2, "{started}");
    let (first, again) = (lines[0].strip_prefix("new ").unwrap(), lines[1].strip_prefix("taken up ").unwrap());
    assert!(!first.is_empty() && first == again, "{started}");

    // And w1's line says what was ended, by its number. Of the stranger nothing is said:
    // it was never written down for w1's terminal, and working in the same folder makes
    // it nobody's (every member works there, and so does the person).
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert_eq!(said, format!("leftover asked to end, and it is gone: perl (pid {command}) from T-1"));
    assert!(!said.contains(&format!("pid {stranger})")) && !said.contains("a-stranger"), "{said}");
    assert!(scene.cf4(&["board"]).contains(&format!("pid {command})")));
}

/// Everything that works in the project's folder, or under it, now, and that the store
/// holds for none of `members`: each by the system's own id of it. What a start of one of
/// those members may not touch.
#[cfg(target_os = "macos")]
fn at_work_in_the_folder_and_written_down_for_none_of(
    scene: &Scene,
    members: &[&str],
) -> Vec<cf_process::identity::Identity> {
    use cf_process::identity::{self, Folder};
    let folder = std::fs::canonicalize(&scene.project).unwrap();
    let store = store_of(scene);
    let project = store.projects().unwrap().remove(0);
    let written: Vec<u64> = members
        .iter()
        .flat_map(|member| {
            let member = store.member_by_name(project.id, member).unwrap().unwrap();
            store.member_processes(member.id).unwrap()
        })
        .map(|row| row.unique)
        .collect();
    identity::all()
        .unwrap()
        .into_iter()
        .filter(|its| !written.contains(&its.unique))
        .filter(|its| matches!(identity::folder_of(its), Folder::In(dir) if dir.starts_with(&folder)))
        .collect()
}

/// Those of `picture` that run no more, or whose number is another process's now.
#[cfg(target_os = "macos")]
fn gone_of(picture: &[cf_process::identity::Identity]) -> Vec<String> {
    picture
        .iter()
        .filter(|its| cf_process::identity::of(its.pid).is_none_or(|now| now.unique != its.unique))
        .map(|its| format!("pid {}", its.pid))
        .collect()
}

#[cfg(target_os = "macos")]
#[test]
fn after_a_killed_host_each_members_own_command_is_ended_and_whatever_else_works_in_the_folder_runs_on() {
    // Every member works in the project's folder, and so does the person. The host is killed
    // while the Chief and two workers each run a command there. At Resume each member's own
    // command is ended at that member's own start, and said on that member's own line; and
    // whatever else worked in the folder, or under it, and was written down for no member
    // runs on. Not told by the folder: all of them work in the same one.
    let mut scene = Scene::bare_apart();
    let out = scene.out.clone();
    let at = |name: &str| out.join(format!("{name}.pid"));
    let _ends = EndsItsOwn {
        files: ["chief", "w1", "w2", "person", "person-below"].iter().map(|name| at(name)).collect(),
        mark: out.to_string_lossy().into_owned(),
    };
    let members = ["chief", "w1", "w2"];
    for name in members {
        let first =
            format!("cf4 inbox > /dev/null; {}", a_command_in_a_session_of_its_own(&at(name).to_string_lossy()));
        if name == "chief" {
            scene.start_chief(&[&first, "cf4 inbox > /dev/null"]);
        } else {
            scene.member_tiered(
                name,
                "worker",
                if name == "w1" { "standard" } else { "complex" },
                &[&first, "cf4 inbox > /dev/null; cf4 task finish 'done after coming back'"],
            );
        }
    }
    scene.cf4(&["say", "chief", "Hello."]);
    scene.cf4(&["task", "new", "One", "--brief", "Run it.", "--to", "w1"]);
    scene.cf4(&["task", "new", "Two", "--brief", "Run it.", "--to", "w2"]);
    for name in members {
        wait(20, "each team member's command to run", || number_in(&at(name)).is_some());
    }
    let command = |name: &str| number_in(&at(name)).unwrap();
    for name in members {
        wait(10, "each command to be written down as its team member's", || {
            is_written_down_as(&scene, name, command(name))
        });
    }
    // The person's own: one in the folder, one under it.
    std::fs::create_dir_all(scene.project.join("below")).unwrap();
    let person = a_stranger_working_in(&scene.project, &at("person"), &out.join("a-stranger"));
    let below = a_stranger_working_in(&scene.project.join("below"), &at("person-below"), &out.join("a-stranger"));

    scene.kill_host();
    std::thread::sleep(Duration::from_secs(1));
    for name in members {
        assert!(is_running(command(name)), "{name}'s command went with the host");
    }
    let picture = at_work_in_the_folder_and_written_down_for_none_of(&scene, &members);
    for pid in [person, below] {
        assert!(picture.iter().any(|its| its.pid == pid), "the picture misses pid {pid}");
    }

    scene.open_again(&STAND_IN);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    for name in members {
        wait(20, "each team member's command to be ended", || !is_running(command(name)));
    }
    scene.wait_task("T-1", TaskState::Done);
    scene.wait_task("T-2", TaskState::Done);
    assert_eq!(gone_of(&picture), Vec::<String>::new(), "ended, and written down for no team member");
    // Each member's line names its own command, and nobody else's, with the task it is left of:
    // the Chief's is of none.
    for (name, task) in [("chief", ""), ("w1", " from T-1"), ("w2", " from T-2")] {
        assert_eq!(
            member_shown(&scene, name).note.unwrap_or_default(),
            format!("leftover asked to end, and it is gone: perl (pid {}){task}", command(name)),
            "{name}"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn when_a_harness_ended_by_itself_its_next_start_ends_its_own_command_and_nothing_of_its_neighbours_at_work() {
    // The host lives. w1's harness crashes with its command running; w2 is at work in the
    // same folder with a command of its own; the Chief's harness runs there; the person
    // works there too. w1 is written to and starts again: its old command is ended, and
    // whatever else works in the folder and was not written down for w1 runs on.
    let scene = Scene::apart_chief(&["cf4 inbox > /dev/null; sleep 600"]);
    let out = scene.out.clone();
    let at = |name: &str| out.join(format!("{name}.pid"));
    let _ends = EndsItsOwn {
        files: ["w1", "w2", "person"].iter().map(|name| at(name)).collect(),
        mark: out.to_string_lossy().into_owned(),
    };
    let detach = a_command_whose_starter_goes(&out);
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $PPID > {}; /bin/sh {} {}; sleep 600",
                at("w1-standin").display(),
                detach.display(),
                at("w1").display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
    scene.member_tiered(
        "w2",
        "worker",
        "complex",
        &[&format!("cf4 inbox > /dev/null; {}", a_command_in_a_session_of_its_own(&at("w2").to_string_lossy()))],
    );
    scene.cf4(&["say", "chief", "Hello."]);
    scene.cf4(&["task", "new", "One", "--brief", "Run it.", "--to", "w1"]);
    scene.cf4(&["task", "new", "Two", "--brief", "Run it.", "--to", "w2"]);
    wait(20, "w1's command to run", || number_in(&at("w1")).is_some());
    wait(20, "w2's command to run", || number_in(&at("w2")).is_some());
    let (mine, neighbours) = (number_in(&at("w1")).unwrap(), number_in(&at("w2")).unwrap());
    wait(10, "w1's command to be written down as w1's", || is_written_down_as(&scene, "w1", mine));
    wait(10, "w2's command to be written down as w2's", || is_written_down_as(&scene, "w2", neighbours));
    wait(10, "the Chief to be at work", || member_shown(&scene, "chief").unread == 0);
    let person = a_stranger_working_in(&scene.project, &at("person"), &out.join("a-stranger"));
    std::thread::sleep(Duration::from_secs(2));
    // The harness crashes: the stand-in, a process of this test's own, is ended outright.
    let standin = number_in(&at("w1-standin")).unwrap();
    let named = Program::new("ps").args(["-o", "command=", "-p", &standin.to_string()]).output().unwrap();
    assert!(String::from_utf8_lossy(&named.stdout).contains("w1.steps"), "not the stand-in: {named:?}");
    let _ = Program::new("kill").args(["-9", &standin.to_string()]).output();
    wait(10, "w1's terminal to be seen gone", || !member_shown(&scene, "w1").running);
    std::thread::sleep(Duration::from_secs(2));
    assert!(is_running(mine), "the command went with its harness");

    let picture = at_work_in_the_folder_and_written_down_for_none_of(&scene, &["w1"]);
    for pid in [neighbours, person] {
        assert!(picture.iter().any(|its| its.pid == pid), "the picture misses pid {pid}");
    }
    // The stand-ins of w2 and of the Chief are in it too: beside the two above, at least.
    assert!(picture.len() >= 4, "{picture:?}");

    // The person writes to w1: it is started again, on the same task.
    scene.cf4(&["say", "w1", "go on"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(!is_running(mine), "the old command runs on: {said}");
    assert_eq!(gone_of(&picture), Vec::<String>::new(), "ended, and not written down for w1");
    assert_eq!(said, format!("leftover asked to end, and it is gone: perl (pid {mine}) from T-1"));
    assert!(member_shown(&scene, "w2").running && member_shown(&scene, "chief").running);
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Working));
}

#[cfg(target_os = "macos")]
#[test]
fn a_server_is_ended_at_its_team_members_next_start_with_what_it_ran_while_the_terminal_lived_and_not_what_it_started_after(
) {
    // What the board cannot tell apart, said as it is. w1's command starts a server that
    // works in the project's folder. The server runs a job there for w2 while w1's
    // terminal lives: it is written down as w1's, as everything w1's terminal started is.
    // w1's harness crashes; then the server runs a job for the person. w1 is written to
    // and starts again: the server and w2's job are ended, as what was seen under w1's
    // terminal, and named. The person's job was seen by nobody: it is named, and left.
    // Nothing tells a job a server runs for somebody else from a command of the team
    // member's own. That width is the owner's yes of 2026-11-30.
    let scene = Scene::apart();
    let out = scene.out.clone();
    let _ends = EndsItsOwn {
        files: vec![out.join("server.pid"), out.join("job.pid"), out.join("job-for-w2.pid")],
        mark: out.to_string_lossy().into_owned(),
    };
    let (client, server) = a_build_server(&out);
    let (o, project) = (out.display(), scene.project.display());
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $PPID > {o}/w1-standin.pid; /bin/sh {} {} {o} {project}; sleep 600",
                client.display(),
                server.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
    scene.member_tiered(
        "w2",
        "worker",
        "complex",
        &[&format!("cf4 inbox > /dev/null; echo \"$PWD\" > {o}/request; sleep 600")],
    );
    scene.cf4(&["task", "new", "Start", "--brief", "Build.", "--to", "w1"]);
    wait(20, "the server to run", || number_in(&out.join("server.pid")).is_some());
    let server_pid = number_in(&out.join("server.pid")).unwrap();
    wait(10, "the server to be written down as w1's", || is_written_down_as(&scene, "w1", server_pid));
    // A job for w2, which asks from the project's folder, where it works.
    scene.cf4(&["task", "new", "Job", "--brief", "Run a job.", "--to", "w2"]);
    wait(20, "w2's job to run", || number_in(&out.join("job.pid")).is_some());
    let for_w2 = number_in(&out.join("job.pid")).unwrap();
    std::fs::rename(out.join("job.pid"), out.join("job-for-w2.pid")).unwrap();
    std::thread::sleep(Duration::from_secs(1));

    // The harness crashes: the stand-in, a process of this test's own, is ended outright.
    let standin = number_in(&out.join("w1-standin.pid")).unwrap();
    let named = Program::new("ps").args(["-o", "command=", "-p", &standin.to_string()]).output().unwrap();
    assert!(String::from_utf8_lossy(&named.stdout).contains("w1.steps"), "not the stand-in: {named:?}");
    let _ = Program::new("kill").args(["-9", &standin.to_string()]).output();
    wait(10, "w1's terminal to be seen gone", || !member_shown(&scene, "w1").running);
    // A job for the person, asked for once w1's terminal is gone: no terminal of w1's ran
    // while it was started.
    std::fs::write(out.join("request"), format!("{project}\n")).unwrap();
    wait(20, "the person's job to run", || number_in(&out.join("job.pid")).is_some());
    let for_the_person = number_in(&out.join("job.pid")).unwrap();
    assert!(is_running(server_pid) && is_running(for_w2) && is_running(for_the_person));

    scene.cf4(&["say", "w1", "go on"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    for pid in [server_pid, for_w2] {
        assert!(!is_running(pid), "pid {pid} runs on: {said}");
    }
    assert!(is_running(for_the_person), "the person's job, which nobody saw start, was ended: {said}");
    let ended = said.split("; ").find(|part| part.contains("asked to end, and it is gone")).unwrap_or_default();
    for pid in [server_pid, for_w2] {
        assert!(ended.contains(&format!("pid {pid})")), "{said}");
    }
    let not_seen = said.split("; ").find(|part| part.contains("possible leftover left alone")).unwrap_or_default();
    assert!(
        not_seen.contains(&format!("pid {for_the_person})")) && !ended.contains(&format!("pid {for_the_person})")),
        "{said}"
    );
    // w2 itself is not touched: its harness runs, and its task is as it was.
    assert!(member_shown(&scene, "w2").running);
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Working));
}

#[cfg(target_os = "macos")]
#[test]
fn what_a_left_shell_started_after_the_host_was_killed_is_named_and_left_alone() {
    // A shell the worker's agent ran in a session of its own; it starts a command only
    // after the host is gone, so no host ever saw that command. At Resume the shell,
    // written down while its terminal lived, is ended. The command was seen by nobody:
    // whose job it is cannot be told (a server runs the jobs of whoever calls it), so it
    // is named on the line and left alone. All that is written down of it then is that it was
    // said: under no terminal, and as nothing that is ever ended.
    let mut scene = Scene::apart();
    let (own, left) = (scene.out.join("standin.pid"), scene.out.join("left.pid"));
    let (shell_at, go) = (scene.out.join("left.pid.shell"), scene.out.join("left.pid.go"));
    let _ends =
        EndsItsOwn { files: vec![left.clone(), shell_at.clone()], mark: scene.out.to_string_lossy().into_owned() };
    let script = scene.out.join("stubborn.sh");
    std::fs::write(
        &script,
        "echo $$ > \"$1.shell\"\n\
         while [ ! -e \"$1.go\" ]; do sleep 0.1; done\n\
         perl -e '$SIG{TERM}=\"IGNORE\"; open(F,\">\",$ARGV[0]); print F $$; close F; sleep 600' \"$1\"\n\
         :\n",
    )
    .unwrap();
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $$ > {}; perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' /bin/sh {} {}",
                own.display(),
                script.display(),
                left.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'done after coming back'",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the agent's shell to run", || number_in(&shell_at).is_some());
    let (standin, shell) = (number_in(&own).unwrap(), number_in(&shell_at).unwrap());
    wait(10, "the shell to be written down as w1's", || is_written_down_as(&scene, "w1", shell));

    scene.kill_host();
    wait(10, "the stand-in to end with its terminal", || !is_running(standin));
    // Only now does the shell start its command: no host is there to see it.
    std::fs::write(&go, "").unwrap();
    wait(10, "the command to run", || number_in(&left).is_some());
    let command = number_in(&left).unwrap();
    assert!(is_running(shell) && is_running(command));
    assert!(!has_recorded_pid(&scene, "w1", command));

    scene.open_again(&STAND_IN);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    wait(20, "the shell to be ended", || !is_running(shell));
    scene.wait_task("T-1", TaskState::Done);
    assert!(is_running(command), "what nobody saw start was ended");
    let of_command: Vec<_> = recorded_processes(&scene, "w1")
        .iter()
        .filter(|row| row.pid == command)
        .map(|row| (row.terminal, row.closed, row.task_id, row.left_alone_said))
        .collect();
    assert_eq!(of_command, [(0, cf_ledger::Closed::ByAHost, Some(1), true)]);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    let ended = said.split("; ").find(|part| part.contains("asked to end, and it is gone")).unwrap_or_default();
    assert!(ended.contains(&format!("pid {shell})")) && !ended.contains(&format!("pid {command})")), "{said}");
    let not_seen = said.split("; ").find(|part| part.contains("possible leftover left alone")).unwrap_or_default();
    assert!(not_seen.contains(&format!("pid {command})")), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn a_job_a_dispatcher_started_for_the_person_after_the_host_was_killed_is_left_alone() {
    // w1's command starts a dispatcher in a folder of its own and in a session of its
    // own; it is written down as w1's. The host is killed. The person then asks the
    // dispatcher for a job in the project's folder; it starts the job and ends normally.
    // The job's starter was written down and runs no more, and nobody saw the job start:
    // at Resume it is named on w1's line and left running.
    use cf_process::identity::{folder_of, of, Folder};
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let at = |leaf: &str| out.join(leaf);
    let _ends = EndsItsOwn { files: vec![at("server.pid"), at("job.pid")], mark: out.to_string_lossy().into_owned() };
    let (client, server) = a_build_server(&out);
    // A dispatcher for one request, which ends as soon as its job is started.
    let script = std::fs::read_to_string(&server).unwrap().replace(" &\n", " &\nexit 0\n");
    assert!(script.contains("exit 0"));
    std::fs::write(&server, script).unwrap();
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; cd {0}; /bin/sh {1} {2} {0} {0}; sleep 600",
                out.display(),
                client.display(),
                server.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
    scene.cf4(&["task", "new", "One", "--brief", "Run it.", "--to", "w1"]);
    wait(10, "the dispatcher to run", || number_in(&at("server.pid")).is_some());
    let dispatcher = of(number_in(&at("server.pid")).unwrap()).unwrap();
    assert_eq!(folder_of(&dispatcher), Folder::In(out.clone()));
    wait(10, "the dispatcher to be written down as w1's", || is_written_down_as(&scene, "w1", dispatcher.pid));

    scene.kill_host();
    // The person's request, after w1 and its host have gone.
    std::fs::write(at("request"), format!("{}\n", scene.project.display())).unwrap();
    wait(10, "the person's job to run", || number_in(&at("job.pid")).is_some());
    wait(10, "the dispatcher to end", || of(dispatcher.pid).is_none());
    assert!(has_recorded_pid(&scene, "w1", dispatcher.pid));
    let job = of(number_in(&at("job.pid")).unwrap()).unwrap();
    assert!(!has_recorded_pid(&scene, "w1", job.pid));
    let picture = at_work_in_the_folder_and_written_down_for_none_of(&scene, &["w1"]);
    assert!(picture.iter().any(|one| one.unique == job.unique));

    scene.open_again(&STAND_IN);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    scene.wait_task("T-1", TaskState::Done);
    assert_eq!(gone_of(&picture), Vec::<String>::new(), "ended, and written down for no team member");
    let expected = format!("possible leftover left alone, still running: perl (pid {}) from T-1", job.pid);
    // The note is written as w1's terminal ends, which may come a moment after its task is done.
    let deadline = Instant::now() + Duration::from_secs(10) * LOADED;
    loop {
        let note = member_shown(&scene, "w1").note;
        if note.as_deref() == Some(expected.as_str()) {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for w1's note {expected:?}, saw {note:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_job_a_server_runs_in_a_team_members_terminal_session_is_that_terminals_and_is_ended_with_it() {
    // w1's command leaves a server in the background, in its terminal's session, working
    // in a folder of its own. The person asks it for a job, which works in the project's
    // folder and is in that session too: it is written down as w1's, as everything in
    // the terminal's session is (ConsensFlow 3's close ends it as well). The host is
    // killed: at Resume the server and the person's job are both ended at w1's start, and
    // named. That width is the owner's yes of 2026-11-30.
    use cf_process::identity::{folder_of, of, Folder};
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let at = |leaf: &str| out.join(leaf);
    let _ends = EndsItsOwn { files: vec![at("server.pid"), at("job.pid")], mark: out.to_string_lossy().into_owned() };
    std::fs::write(
        at("serve.pl"),
        r#"
my ($out, $project) = @ARGV;
$SIG{HUP} = 'IGNORE';
open(my $f, '>', "$out/server.pid") or die; print $f $$; close $f;
while (!-f "$out/request") { select undef, undef, undef, 0.1 }
my $kid = fork();
if (!$kid) {
    chdir $project or die;
    open(my $j, '>', "$out/job.pid") or die; print $j $$; close $j;
    sleep 90; exit 0;
}
sleep 90;
"#,
    )
    .unwrap();
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; cd {0}; perl {0}/serve.pl {0} {1} < /dev/null > /dev/null 2>&1 & sleep 90",
                out.display(),
                scene.project.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
    scene.cf4(&["task", "new", "One", "--brief", "Run it.", "--to", "w1"]);
    wait(10, "the server to run", || number_in(&at("server.pid")).is_some());
    let server = of(number_in(&at("server.pid")).unwrap()).unwrap();
    wait(10, "the server to be written down as w1's", || is_written_down_as(&scene, "w1", server.pid));
    assert_eq!(folder_of(&server), Folder::In(out.clone()));
    std::fs::write(at("request"), "the person").unwrap();
    wait(10, "the person's job to run", || number_in(&at("job.pid")).is_some());
    let job = of(number_in(&at("job.pid")).unwrap()).unwrap();
    wait(10, "the job to be written down as w1's", || is_written_down_as(&scene, "w1", job.pid));

    scene.kill_host();
    assert!(of(job.pid).is_some() && of(server.pid).is_some());
    scene.open_again(&STAND_IN);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(of(job.pid).is_none() && of(server.pid).is_none(), "{said}");
    let ended = said.split("; ").find(|part| part.contains("asked to end, and it is gone")).unwrap_or_default();
    assert!(ended.contains(&format!("pid {})", server.pid)) && ended.contains(&format!("pid {})", job.pid)), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn a_leftover_that_changes_its_folder_when_asked_to_end_is_ended_all_the_same() {
    // Two processes of w1's, written down while its terminal lived: one in the project's
    // folder, which moves out of it when asked to end and goes on; one outside it, which
    // moves in. Where a process works says nothing of whose it is: both are ended, and
    // every process the line says was ended is gone.
    use cf_process::identity::{folder_of, of, Folder};
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let at = |leaf: &str| out.join(leaf);
    let _ends = EndsItsOwn { files: vec![at("a.pid"), at("b.pid")], mark: out.to_string_lossy().into_owned() };
    let script = at("work.pl");
    std::fs::write(
        &script,
        r#"
use POSIX;
POSIX::setsid();
my ($out, $project) = @ARGV;
my $child = fork(); die unless defined $child;
if (!$child) {
    chdir $out or die;
    open(my $f, ">", "$out/b.pid") or die; print $f $$; close $f;
    while (!-e "$out/draining") { select undef, undef, undef, 0.02; }
    chdir $project or die; sleep 90; exit;
}
$SIG{TERM} = sub {
    chdir $out or die; open(my $f, ">", "$out/draining") or die; print $f POSIX::getcwd(); close $f;
};
open(my $f, ">", "$out/a.pid") or die; print $f $$; close $f;
while (1) { sleep 90; }
"#,
    )
    .unwrap();
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > /dev/null; perl {} {} {}", script.display(), out.display(), scene.project.display()),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
    scene.cf4(&["task", "new", "One", "--brief", "Run it.", "--to", "w1"]);
    wait(10, "both to run", || number_in(&at("a.pid")).is_some() && number_in(&at("b.pid")).is_some());
    let (a, b) = (of(number_in(&at("a.pid")).unwrap()).unwrap(), of(number_in(&at("b.pid")).unwrap()).unwrap());
    wait(10, "both to be written down as w1's", || {
        is_written_down_as(&scene, "w1", a.pid) && is_written_down_as(&scene, "w1", b.pid)
    });
    assert_eq!(folder_of(&a), Folder::In(scene.project.clone()));
    assert_eq!(folder_of(&b), Folder::In(out.clone()));

    scene.kill_host();
    scene.open_again(&STAND_IN);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(of(a.pid).is_none() && of(b.pid).is_none(), "{said}");
    let ended = said.split("; ").find(|part| part.contains("asked to end, and it is gone")).unwrap_or_default();
    assert!(ended.contains(&format!("pid {})", a.pid)) && ended.contains(&format!("pid {})", b.pid)), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn a_program_is_named_by_its_executables_name_though_its_folder_has_a_space() {
    // The line said "Build (pid …)" for a program at ".../Build Tools/sleep": the
    // command line was cut at its first space.
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let at = out.join("sleep.pid");
    let _ends = EndsItsOwn { files: vec![at.clone()], mark: out.to_string_lossy().into_owned() };
    let tools = out.join("Build Tools");
    std::os::unix::fs::symlink("/bin", &tools).unwrap();
    let program = tools.join("sleep");
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; perl -MPOSIX -e 'POSIX::setsid(); open(F,\">\",$ARGV[0]); print F $$; close F; exec $ARGV[1], 90' {} '{}'",
                at.display(),
                program.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
    scene.cf4(&["task", "new", "One", "--brief", "Run it.", "--to", "w1"]);
    wait(10, "the command to run", || number_in(&at).is_some());
    let pid = number_in(&at).unwrap();
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", pid));
    scene.kill_host();
    scene.open_again(&STAND_IN);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(said.contains(&format!(": sleep (pid {pid})")), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn what_a_terminal_left_starts_after_it_is_gone_is_written_down_for_nobody() {
    // w1's command leaves a loop in a session of its own. The host is killed; a host that
    // only lists opens the store, and at Resume the loop is named and left running. While
    // w1's next terminal is in a turn the loop starts a job. Nobody saw the loop start
    // it while the terminal that started the loop lived: it is written down for no
    // terminal, so no later start can take it for w1's.
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let left = out.join("loop.pid");
    let job_at = out.join("loop.pid.job");
    let _ends = EndsItsOwn { files: vec![left.clone(), job_at.clone()], mark: out.to_string_lossy().into_owned() };
    let starter = a_loop_that_starts_jobs(&out);
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > /dev/null; /bin/sh {} {}; sleep 600", starter.display(), left.display()),
            "cf4 inbox > /dev/null; sleep 600",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(20, "the loop to run", || number_in(&left).is_some());
    let looper = number_in(&left).unwrap();
    wait(10, "the loop to be written down as w1's", || is_written_down_as(&scene, "w1", looper));

    scene.kill_host();
    std::thread::sleep(Duration::from_secs(1));
    scene.open_again_only_listing(&STAND_IN);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    wait(20, "w1's next terminal to be in its turn", || {
        member_shown(&scene, "w1").status.is_some_and(|status| status.state == cf_proto::ProgramState::Working)
    });
    assert!(is_running(looper));
    std::fs::write(out.join("loop.pid.go"), "").unwrap();
    wait(10, "the job to run", || number_in(&job_at).is_some());
    let job = number_in(&job_at).unwrap();
    // Many write-downs' time.
    std::thread::sleep(Duration::from_secs(2));
    assert!(!has_recorded_pid(&scene, "w1", job), "what a gone terminal's leftover started was written down as w1's");
}

#[cfg(target_os = "macos")]
#[test]
fn a_leftover_that_finishes_by_itself_when_asked_is_not_said_to_have_been_ended() {
    // From the look at the rule as it now is (T-80): a job that does not end when asked,
    // and finishes its work a moment later, was said on the line to have been ended, and
    // the agent was told what it would have printed is gone. The board asked it to end,
    // and it is gone: that, and no more, is said.
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let (at, result) = (out.join("job.pid"), out.join("job.result"));
    let _ends = EndsItsOwn { files: vec![at.clone()], mark: out.to_string_lossy().into_owned() };
    let read = scene.o("w1-read.txt");
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; perl -MPOSIX -e 'POSIX::setsid(); open(F, \">\", $ARGV[0]); print F $$; close F; \
                 our $asked = 0; $SIG{{TERM}} = sub {{ $asked = 1 }}; until ($asked) {{ select(undef, undef, undef, 0.05) }} \
                 select(undef, undef, undef, 0.3); open(R, \">\", $ARGV[1]); print R \"done\"; close R; exit 0' {} {}",
                at.display(),
                result.display()
            ),
            &format!("cf4 inbox > {read}; cf4 task finish 'went on'"),
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(10, "the job to run", || number_in(&at).is_some());
    let job = number_in(&at).unwrap();
    wait(10, "the job to be written down as w1's", || is_written_down_as(&scene, "w1", job));

    scene.kill_host();
    scene.open_again(&STAND_IN);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    scene.wait_task("T-1", TaskState::Done);
    // It finished its work, by itself.
    assert_eq!(std::fs::read_to_string(&result).unwrap_or_default(), "done");
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(!said.contains("it was ended"), "{said}");
    assert!(said.contains(&format!("asked to end, and it is gone: perl (pid {job})")), "{said}");
    let told = scene.out("w1-read.txt");
    assert!(
        told.contains(&format!("Those commands were stopped before restart: perl (pid {job}) from T-1.")),
        "{told}"
    );
    assert!(!told.contains("What they would have printed is gone"), "{told}");
}

#[cfg(target_os = "macos")]
#[test]
fn a_member_started_on_a_new_conversation_is_still_told_what_was_asked_to_end() {
    // From the look at the rule as it now is (T-80): the terminal started to take the
    // conversation up ends at once, the member is started once more on a new conversation,
    // and the line still said what was asked to end, but the agent was told nothing of it.
    let harness = Scripted { door: Door::TypedLine, start: Start::CannotTakeUp, briefed: true, says: Says::Nothing };
    let mut scene = Scene::on(|root| Host::apart(root, &harness));
    let out = scene.out.clone();
    let left = out.join("left.pid");
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: out.to_string_lossy().into_owned() };
    let read = scene.o("w1-read.txt");
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > /dev/null; {}", a_command_in_a_session_of_its_own(&left.to_string_lossy())),
            &format!("cf4 inbox > {read}; cf4 task finish 'went on'"),
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(10, "the command to run", || number_in(&left).is_some());
    let command = number_in(&left).unwrap();
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));

    scene.kill_host();
    scene.open_again(&harness);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    scene.wait_task("T-1", TaskState::Done);
    assert!(!is_running(command));
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(
        said.contains("previous session couldn't be resumed") && said.contains(&format!("pid {command})")),
        "{said}"
    );
    let told = scene.out("w1-read.txt");
    assert!(
        told.contains(&format!("Those commands were stopped before restart: perl (pid {command}) from T-1.")),
        "{told}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn a_chief_started_on_a_new_conversation_reads_what_was_asked_to_end_with_its_first_read() {
    let harness = Scripted { door: Door::TypedLine, start: Start::CannotTakeUp, briefed: true, says: Says::Nothing };
    let mut scene = Scene::make(None, |root| Host::apart(root, &harness));
    let left = scene.out.join("command.pid");
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: scene.o("") };
    scene.start_chief(&[
        &format!("cf4 inbox >/dev/null; {}", a_command_in_a_session_of_its_own(&left.to_string_lossy())),
        &format!("cf4 inbox > {}", scene.o("inbox")),
    ]);
    scene.cf4(&["say", "chief", "One."]);
    wait(10, "recorded command", || number_in(&left).is_some_and(|p| is_written_down_as(&scene, "chief", p)));
    let pid = number_in(&left).unwrap();
    scene.kill_host();
    scene.open_again(&harness);
    scene.cf4(&["say", "chief", "Two."]);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    wait(20, "read", || scene.out("inbox").contains("Two."));
    let note = member_shown(&scene, "chief").note.unwrap_or_default();
    let saw = scene.out("inbox").contains(&format!("pid {pid})"));
    assert!(!is_running(pid) && saw, "{note}");
}

#[cfg(target_os = "macos")]
#[test]
fn a_leftover_that_starts_another_program_when_asked_is_named_by_its_number_alone() {
    let mut scene = Scene::apart();
    let left = scene.out.join("command.pid");
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: scene.o("") };
    let work = scene.out.join("work.pl");
    std::fs::write(
        &work,
        r#"use POSIX; POSIX::setsid();
$SIG{TERM}=sub { exec '/bin/sleep','15'; die; };
open(F,">$ARGV[0]"); print F $$; close F;
while (1) { sleep 20; }
"#,
    )
    .unwrap();
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox >/dev/null; perl {} {}", work.display(), left.display()),
            &format!("cf4 inbox > {}; cf4 task finish done", scene.o("inbox")),
        ],
    );
    scene.cf4(&["task", "new", "One", "--brief", "Run it.", "--to", "w1"]);
    wait(10, "recorded command", || number_in(&left).is_some_and(|p| is_written_down_as(&scene, "w1", p)));
    let pid = number_in(&left).unwrap();
    let first = cf_process::identity::of(pid).unwrap();
    scene.kill_host();
    scene.open_again(&STAND_IN);
    scene.ensure_stopped_chief();
    let res = cf4_meanwhile(&scene, &["project", "resume"]);
    wait(8, "exec to sleep", || cf_process::tree::program_of(pid).as_deref() == Some("sleep"));
    let second = cf_process::identity::of(pid).unwrap();
    assert!(res.join().unwrap().0);
    scene.wait_task("T-1", TaskState::Done);
    let note = member_shown(&scene, "w1").note.unwrap_or_default();
    // The same process, by its unique id, running another program.
    assert_eq!(first.unique, second.unique);
    assert_ne!(first.version, second.version);
    // Asked to end as perl, ended without asking as sleep: by its number alone, which is
    // true of both (T-81).
    assert!(note.contains(&format!("gone: pid {pid}")), "{note}");
    assert!(!note.contains(&format!("perl (pid {pid})")) && !note.contains(&format!("sleep (pid {pid})")), "{note}");
}

#[cfg(target_os = "macos")]
#[test]
fn a_child_of_a_process_that_ended_before_its_terminal_is_not_said_to_have_been_left_by_it() {
    let mut scene = Scene::bare_apart();
    let left = scene.out.join("parent.pid");
    let child = scene.out.join("child.pid");
    let _ends = EndsItsOwn { files: vec![child.clone(), left.clone()], mark: scene.o("") };
    let script = scene.out.join("task.pl");
    let out = &scene.out;
    std::fs::write(
        &script,
        r#"use POSIX; POSIX::setsid(); my $d=$ARGV[0];
open(F,">$d/parent.pid"); print F $$; close F;
sleep 4;
my $p=fork(); exit 0 if $p; open(F,">$d/child.pid"); print F $$; close F; sleep 60;
"#,
    )
    .unwrap();
    scene.start_chief(&[
        &format!(
            "cf4 inbox >/dev/null; perl {} {} </dev/null >/dev/null 2>&1 & sleep 1.3",
            script.display(),
            out.display()
        ),
        "cf4 inbox >/dev/null",
    ]);
    scene.cf4(&["say", "chief", "Run it."]);
    wait(10, "recorded parent", || number_in(&left).is_some_and(|p| is_written_down_as(&scene, "chief", p)));
    wait(10, "parent exited", || number_in(&child).is_some() && !is_running(number_in(&left).unwrap()));
    let pid = number_in(&child).unwrap();
    let parent = number_in(&left).unwrap();
    assert!(!has_recorded_pid(&scene, "chief", pid));
    let running = member_shown(&scene, "chief").running;
    assert!(running);
    scene.kill_host();
    scene.open_again(&STAND_IN);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    let note = member_shown(&scene, "chief").note.unwrap_or_default();
    assert!(!is_running(parent));
    assert!(!note.contains("had left") && note.contains(&format!("pid {pid})")), "{note}");
}

#[cfg(target_os = "macos")]
#[test]
fn each_leftover_has_its_whole_grace_from_when_it_was_asked_however_many_there_are() {
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let dir = out.display();
    let files: Vec<_> = (0..=64).map(|n| out.join(format!("job{n}.pid"))).collect();
    let _ends = EndsItsOwn { files: files.clone(), mark: scene.o("") };
    let script = out.join("batch.pl");
    std::fs::write(
        &script,
        r#"use POSIX; use Time::HiRes qw(time sleep);
my $d=shift; POSIX::setsid();
sub put { my($n,$v)=@_; open(my $f, ">", "$d/$n") or die; print $f $v; close $f; }
for my $n (1..64) { my $p=fork(); die unless defined $p; if(!$p) {put("job$n.pid",$$); sleep 30; exit; } }
$SIG{TERM}=sub {my $t=time(); put('asked',$t); while(time()<$t+1.97) {sleep 0.005;} put('saved','yes'); exit;};
put('job0.pid',$$); sleep 30;"#,
    )
    .unwrap();
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox >/dev/null; perl {} {dir}", script.display()),
            "cf4 inbox >/dev/null; cf4 task finish done",
        ],
    );
    scene.cf4(&["task", "new", "One", "--brief", "Run.", "--to", "w1"]);
    wait(15, "batch recorded", || {
        let rows = recorded_processes(&scene, "w1");
        files.iter().all(|f| number_in(f).is_some_and(|pid| rows.iter().any(|r| r.pid == pid)))
    });
    let parent = number_in(&files[0]).unwrap();
    scene.kill_host();
    scene.open_again(&STAND_IN);
    scene.ensure_stopped_chief();
    let res = cf4_meanwhile(&scene, &["project", "resume"]);
    while cf_process::identity::of(parent).is_some() {
        std::thread::sleep(Duration::from_millis(2));
    }
    let now = cf_base::time::Clock::now_ms(&cf_base::time::SystemClock) as f64 / 1000.0;
    assert!(res.join().unwrap().0);
    scene.wait_task("T-1", TaskState::Done);
    let asked = scene.out("asked").parse::<f64>().unwrap();
    let saved = out.join("saved").exists();
    assert!(now - asked >= 1.9, "gone {:.3} s after it was asked", now - asked);
    assert!(saved);
}

#[cfg(target_os = "macos")]
#[test]
fn a_preview_left_by_a_stop_is_said_once_when_the_member_comes_back_on_a_new_conversation() {
    let harness = Scripted { door: Door::TypedLine, start: Start::CannotTakeUp, briefed: true, says: Says::Nothing };
    let mut scene = Scene::make(None, |root| Host::apart(root, &harness));
    let left = scene.out.join("preview");
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: scene.o("") };
    let starter = a_command_whose_starter_goes(&scene.out);
    scene.start_chief(&[
        &format!(
            "cf4 inbox >/dev/null; sh {} {}; echo ready > {}",
            starter.display(),
            left.display(),
            scene.o("ready")
        ),
        &format!("cf4 inbox > {}", scene.o("answer")),
    ]);
    scene.cf4(&["say", "chief", "One."]);
    wait(10, "preview orphaned and recorded", || {
        scene.out.join("ready").is_file() && number_in(&left).is_some_and(|p| is_written_down_as(&scene, "chief", p))
    });
    let pid = number_in(&left).unwrap();
    scene.cf4(&["team", "stop", "chief"]);
    assert!(is_running(pid));
    scene.kill_host();
    scene.open_again(&harness);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    scene.cf4(&["say", "chief", "Two."]);
    scene.cf4(&["team", "start", "chief"]);
    wait(15, "fallback read", || scene.out("answer").contains("Two."));
    let note = member_shown(&scene, "chief").note.unwrap_or_default();
    let mentions = note.matches(&format!("pid {pid})")).count();
    assert_eq!(mentions, 1);
}

#[cfg(target_os = "macos")]
#[test]
fn a_leftover_that_became_another_program_is_named_by_the_program_it_was_when_it_was_ended() {
    // Each child's TERM handler runs the moment TERM arrives (`safe(0)`), and writes that it
    // was asked. Perl's ordinary handler waits for a safe point, and an `exec` in between
    // loses it. A TERM the system took for perl while the exec was under way reaches the new
    // program before it runs a line, and ends it: the board asked perl then. The new program
    // writes that it started first of all, so only a child that ran as it counts as one that
    // became another program unasked.
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let dir = out.display();
    let paths: Vec<_> = (0..=48).map(|n| out.join(format!("p{n}"))).collect();
    let _ends = EndsItsOwn { files: paths.clone(), mark: scene.o("") };
    let script = out.join("pipeline.pl");
    std::fs::write(&script,r#"use POSIX;use Time::HiRes qw(time sleep);
POSIX::setsid();my $d=shift;sub put {my ($n,$v)=@_;open(my $f,">","$d/$n");print $f $v;close $f;}
for my $n (1..48){my $p=fork();die unless defined $p;if(!$p){
my $act=POSIX::SigAction->new(sub{put("asked$n","perl");POSIX::_exit(0);});$act->safe(0);POSIX::sigaction(POSIX::SIGTERM(),$act);put("p$n",$$);
my $t;while(!defined $t){if(open(my $f,"<","$d/start")){$t=<$f>;close $f;}sleep 0.002;}
while(time() < $t+($n%17)*0.018){sleep 0.001;}put("exec$n","sleep");
exec '/bin/sh','-c','echo started > "$0"; exec /bin/sleep 15',"$d/started$n";put("failed$n","failed");exit;}}
put('p0',$$);sleep 30;"#).unwrap();
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox >/dev/null; perl {} {dir}", script.display()),
            "cf4 inbox >/dev/null; cf4 task finish done",
        ],
    );
    scene.cf4(&["task", "new", "One", "--brief", "Run.", "--to", "w1"]);
    wait(10, "recorded batch", || {
        let store = store_of(&scene);
        let m = store.member_by_name(store.projects().unwrap()[0].id, "w1").unwrap().unwrap();
        let rows = store.member_processes(m.id).unwrap();
        paths.iter().all(|f| number_in(f).is_some_and(|pid| rows.iter().any(|r| r.pid == pid)))
    });
    scene.kill_host();
    scene.open_again(&STAND_IN);
    let now = cf_base::time::Clock::now_ms(&cf_base::time::SystemClock) as f64 / 1000.0;
    std::fs::write(out.join("tmp"), format!("{}", now + 0.060)).unwrap();
    std::fs::rename(out.join("tmp"), out.join("start")).unwrap();
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    scene.wait_task("T-1", TaskState::Done);
    let note = member_shown(&scene, "w1").note.unwrap_or_default();
    let mut wrong = Vec::new();
    let mut execs = 0;
    for (n, path) in paths.iter().enumerate().skip(1) {
        let pid = number_in(path).unwrap();
        assert!(!is_running(pid));
        // Ran as the other program: it began it and wrote so. A TERM the board sent to perl
        // as the exec was under way ends the new program before it writes anything; the
        // board asked perl then, and says so truly.
        let ran_as_another = out.join(format!("started{n}")).exists();
        if out.join(format!("exec{n}")).exists()
            && ran_as_another
            && !out.join(format!("failed{n}")).exists()
            && !out.join(format!("asked{n}")).exists()
        {
            execs += 1;
            if note.contains(&format!("perl (pid {pid})")) {
                wrong.push(pid);
            }
        }
    }
    // What this run tried: how many children became the other program and ran as it, unasked.
    // With none, the run shows nothing of what the test is for.
    println!("children that ran as another program unasked: {execs}");
    assert!(
        wrong.is_empty(),
        "{execs} became another program unasked; named by the program they were: {wrong:?}\nthe line: {note}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn a_server_one_member_started_does_not_get_another_members_job_ended() {
    // From the first look at the ending (T-57): a build server that a member's command
    // started lives on in a folder of its own, and runs the next caller's job in the
    // caller's folder (Gradle's daemon, sccache's server). When the first member was started
    // again, the other member's job was ended as the first member's. Now: the board ended the
    // first member's terminal itself (its task was accepted), so what that terminal left is
    // left alone; and w2's job, started after that terminal was gone, was written down for
    // nobody.
    let scene = Scene::new(Door::TypedLine);
    let out = scene.out.clone();
    let _ends = EndsItsOwn {
        files: vec![out.join("server.pid"), out.join("job.pid")],
        mark: out.to_string_lossy().into_owned(),
    };
    // The server: a session and a folder of its own; for each request, a job that works
    // in the folder the request names.
    let server = out.join("server.pl");
    std::fs::write(
        &server,
        "use POSIX; POSIX::setsid(); my $home = $ARGV[0]; chdir($home);\n\
         open(F, '>', \"$home/server.pid\"); print F $$; close F;\n\
         while (1) {\n\
           if (-e \"$home/request\") {\n\
             open(R, '<', \"$home/request\"); my $dir = <R>; close R; chomp $dir; unlink \"$home/request\";\n\
             my $pid = fork();\n\
             if ($pid == 0) { chdir($dir); open(J, '>', \"$home/job.pid\"); print J $$; close J; sleep 600; exit 0; }\n\
           }\n\
           select(undef, undef, undef, 0.1);\n\
         }\n",
    )
    .unwrap();
    let (o, server) = (out.display(), server.display());
    scene.member(
        "w1",
        "worker",
        &[
            // Its command starts the server, which is seen and written down while the
            // turn goes on, and then the task is finished.
            &format!(
                "cf4 inbox > /dev/null; perl {server} {o} < /dev/null > /dev/null 2>&1 & \
                 while [ ! -s {o}/server.pid ]; do sleep 0.1; done; sleep 1.5; cf4 task finish 'served'"
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'again'",
        ],
    );
    scene.member_tiered(
        "w2",
        "worker",
        "complex",
        &[&format!(
            // It has the server run a job in its own copy, and waits for that job.
            "cf4 inbox > /dev/null; pwd > {o}/request; while [ ! -s {o}/job.pid ]; do sleep 0.1; done; \
             while kill -0 $(cat {o}/job.pid) 2> /dev/null; do sleep 0.2; done; echo ended > {o}/job-ended; \
             cf4 task finish 'my job ended under me'"
        )],
    );
    scene.cf4(&["task", "new", "Serve", "--brief", "Start it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    let served = number_in(&out.join("server.pid")).unwrap();
    wait(10, "the server to be written down as w1's", || is_written_down_as(&scene, "w1", served));
    scene.cf4(&["task", "accept", "T-1"]);
    assert!(is_running(served), "the server went with w1's terminal");

    scene.cf4(&["task", "new", "Build", "--brief", "Build it.", "--to", "w2"]);
    wait(20, "w2's job to run", || number_in(&out.join("job.pid")).is_some());
    let job = number_in(&out.join("job.pid")).unwrap();

    // w1 is started again, for another task: what its terminals left is looked for.
    scene.cf4(&["task", "new", "Again", "--brief", "Once more.", "--to", "w1"]);
    scene.wait_task("T-3", TaskState::Done);
    assert!(is_running(job), "w2's job was ended as w1's");
    assert!(!out.join("job-ended").exists());
    assert!(is_running(served), "the server, left by a terminal the board ended itself, was ended");
    assert!(!has_recorded_pid(&scene, "w1", job), "w2's job was written down as w1's");
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Working));
    // And nothing of w2's job is on w1's line: not its number, not its command line.
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(!said.contains(&format!("pid {job})")) && !said.contains("sleep 600"), "{said}");
    assert!(!said.contains("asked to end, and it is gone"), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn what_ends_by_itself_while_it_is_looked_for_is_not_said_to_be_left_running() {
    // From the first look at the ending (T-57): a leftover that runs short commands, as a
    // build does. A command that had already ended by the time its folder was read was
    // said to be left running somewhere else. It is not spoken of.
    let mut scene = Scene::apart();
    let (own, left) = (scene.out.join("standin.pid"), scene.out.join("left.pid"));
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: scene.out.to_string_lossy().into_owned() };
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $$ > {}; perl -MPOSIX -e 'POSIX::setsid(); open(F, \">\", $ARGV[0]); print F $$; close F; \
                 while (1) {{ system(\"/bin/sleep 0.03\"); }}' {}",
                own.display(),
                left.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'done after coming back'",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the agent's command to run", || number_in(&left).is_some());
    let (standin, command) = (number_in(&own).unwrap(), number_in(&left).unwrap());
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    scene.kill_host();
    wait(10, "the stand-in to end with its terminal", || !is_running(standin));

    scene.open_again(&STAND_IN);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    wait(20, "the loop to be ended", || !is_running(command));
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(said.contains("asked to end, and it is gone") && said.contains(&format!("pid {command})")), "{said}");
    assert!(!said.contains("outside the project's folder") && !said.contains("could not be told"), "{said}");
}

/// A build server's two scripts, in `out`: a client that starts the server in a session of
/// its own and lives two seconds more (as a build's client does), and the server, which
/// works in `$2` and, for each folder written into `out/request`, runs a job there and
/// writes the job's number into `out/job.pid`.
#[cfg(target_os = "macos")]
fn a_build_server(out: &Path) -> (PathBuf, PathBuf) {
    let server = out.join("server.sh");
    std::fs::write(
        &server,
        "cd \"$2\"; echo $$ > \"$1/server.pid\"\n\
         while :; do\n\
           if [ -s \"$1/request\" ]; then d=$(cat \"$1/request\"); rm -f \"$1/request\"\n\
             (cd \"$d\" && exec perl -e 'open(F,\">\",$ARGV[0]); print F $$; close F; sleep 600' \"$1/job.pid\") &\n\
           fi\n\
           sleep 0.1\n\
         done\n",
    )
    .unwrap();
    let client = out.join("client.sh");
    std::fs::write(
        &client,
        "perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' /bin/sh \"$1\" \"$2\" \"$3\" < /dev/null > /dev/null 2>&1 &\n\
         sleep 2\n",
    )
    .unwrap();
    (client, server)
}

#[cfg(target_os = "macos")]
#[test]
fn after_a_killed_host_a_server_a_team_member_started_is_ended_with_the_jobs_it_ran_while_its_terminal_lived() {
    // The server w1's command started works in a folder of its own, and runs a job for w2
    // in the project's folder while w1's terminal lives. The host is killed with both at
    // work. What w1's terminal started, and what that started while it lived, was written
    // down as w1's, wherever it works: at Resume the server and w2's job are ended at w1's
    // start, and named on w1's line. As ConsensFlow 3's close: what a terminal started is
    // the terminal's. That width is the owner's yes of 2026-11-30.
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let _ends = EndsItsOwn {
        files: vec![out.join("server.pid"), out.join("job.pid")],
        mark: out.to_string_lossy().into_owned(),
    };
    let (client, server) = a_build_server(&out);
    let o = out.display();
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > /dev/null; /bin/sh {} {} {o} {o}; sleep 600", client.display(), server.display()),
            "cf4 inbox > /dev/null; cf4 task finish 'done after coming back'",
        ],
    );
    scene.member_tiered(
        "w2",
        "worker",
        "complex",
        &[
            &format!("cf4 inbox > /dev/null; echo \"$PWD\" > {o}/request; sleep 600"),
            "cf4 inbox > /dev/null; cf4 task finish 'done after coming back'",
        ],
    );
    scene.cf4(&["task", "new", "Start", "--brief", "Build.", "--to", "w1"]);
    wait(20, "the server to run", || number_in(&out.join("server.pid")).is_some());
    let server_pid = number_in(&out.join("server.pid")).unwrap();
    wait(10, "the server to be written down as w1's", || is_written_down_as(&scene, "w1", server_pid));
    scene.cf4(&["task", "new", "Job", "--brief", "Run a job.", "--to", "w2"]);
    wait(20, "w2's job to run", || number_in(&out.join("job.pid")).is_some());
    let job = number_in(&out.join("job.pid")).unwrap();
    std::thread::sleep(Duration::from_secs(1));

    scene.kill_host();
    std::thread::sleep(Duration::from_secs(1));
    scene.open_again(&STAND_IN);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    scene.wait_task("T-1", TaskState::Done);
    scene.wait_task("T-2", TaskState::Done);
    assert!(!is_running(job) && !is_running(server_pid));
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    let ended = said.split("; ").find(|part| part.contains("asked to end, and it is gone")).unwrap_or_default();
    assert!(ended.contains(&format!("pid {server_pid})")) && ended.contains(&format!("pid {job})")), "{said}");
    // w2's own line says nothing of it: the job was never written down as w2's.
    assert!(!member_shown(&scene, "w2").note.unwrap_or_default().contains(&format!("pid {job})")));
}

/// A command that ends up as Codex's and Devin's do once their harness is gone: in a
/// session of its own, its starter gone. A helper that lives a second and a half starts
/// it, so that both are seen and written down in the turn. Its number goes into `$1`.
#[cfg(target_os = "macos")]
fn a_command_whose_starter_goes(out: &Path) -> PathBuf {
    let script = out.join("detach.sh");
    std::fs::write(
        &script,
        "perl -MPOSIX -e 'POSIX::setsid(); open(F,\">\",$ARGV[0]); print F $$; close F; sleep 600' \"$1\" < /dev/null > /dev/null 2>&1 &\n\
         sleep 1.5\n",
    )
    .unwrap();
    script
}

#[cfg(target_os = "macos")]
#[test]
fn after_a_harness_that_ended_by_itself_its_command_is_ended_at_the_members_next_start() {
    // From the third look at the ending (T-61): the harness ends by itself (a crash) while
    // its agent's command runs in a session of its own. The host sees the terminal end and
    // ends what it finds of it, which is not the command: its starter is gone. That is the
    // owner's own case with the harness gone in place of the host, and the command was
    // neither ended nor said: what was written down had been forgotten as the terminal
    // ended. It is kept for a terminal that ended by itself, and ended at the next start.
    let scene = Scene::apart();
    let out = scene.out.clone();
    let (left, standin_at) = (out.join("left.pid"), out.join("standin.pid"));
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: out.to_string_lossy().into_owned() };
    let detach = a_command_whose_starter_goes(&out);
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $PPID > {}; /bin/sh {} {}; sleep 600",
                standin_at.display(),
                detach.display(),
                left.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(20, "the command to run", || number_in(&left).is_some());
    let command = number_in(&left).unwrap();
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    std::thread::sleep(Duration::from_secs(2));
    // The harness crashes: the stand-in, a process of this test's own, is ended outright.
    let standin = number_in(&standin_at).unwrap();
    let named = Program::new("ps").args(["-o", "command=", "-p", &standin.to_string()]).output().unwrap();
    assert!(String::from_utf8_lossy(&named.stdout).contains("w1.steps"), "not the stand-in: {named:?}");
    let _ = Program::new("kill").args(["-9", &standin.to_string()]).output();
    wait(10, "w1's terminal to be seen gone", || !member_shown(&scene, "w1").running);
    std::thread::sleep(Duration::from_secs(2));
    assert!(is_running(command), "the command went with its harness");
    // The person writes to w1: it is started again, on the same task.
    scene.cf4(&["say", "w1", "go on"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(!is_running(command), "the old command runs on: {said}");
    assert!(said.contains("asked to end, and it is gone") && said.contains(&format!("pid {command})")), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn after_an_orderly_stop_a_command_that_had_lost_its_starter_is_said_at_resume_and_left_alone() {
    // From the third look at the ending (T-61): the host is stopped as the person stops it.
    // It ends what it finds of each terminal; a command that had already lost its starter
    // is out of its reach and runs on. Everything written down had been forgotten at the
    // stop, so at Resume nothing even said it was there. What a host itself ended is
    // marked as that: what still runs of it is said at the member's next start, and left
    // alone (the host may have left it on purpose).
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let left = out.join("left.pid");
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: out.to_string_lossy().into_owned() };
    let detach = a_command_whose_starter_goes(&out);
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > /dev/null; /bin/sh {} {}; sleep 600", detach.display(), left.display()),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(20, "the command to run", || number_in(&left).is_some());
    let command = number_in(&left).unwrap();
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    std::thread::sleep(Duration::from_secs(2));
    scene.host.stop();
    assert!(is_running(command), "the stop ended it");
    scene.open_again(&STAND_IN);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(is_running(command), "what an orderly stop left was ended at Resume: {said}");
    assert!(
        said.starts_with("leftover left alone, still running: ") && said.contains(&format!("pid {command})")),
        "{said}"
    );
}

/// The stand-in of a member, as its step wrote its number into `at`: ended outright, as a
/// harness that crashes ends. Only a process whose command line names the member's steps.
#[cfg(target_os = "macos")]
fn crash_the_stand_in(at: &Path, member: &str) {
    let standin = number_in(at).unwrap();
    let named = Program::new("ps").args(["-o", "command=", "-p", &standin.to_string()]).output().unwrap();
    assert!(String::from_utf8_lossy(&named.stdout).contains(&format!("{member}.steps")), "not the stand-in: {named:?}");
    let _ = Program::new("kill").args(["-9", &standin.to_string()]).output();
}

/// A member whose first step runs a command that loses its starter, writes the stand-in's
/// number, and sleeps; with `finishes`, it finishes its task before sleeping.
#[cfg(target_os = "macos")]
fn a_member_whose_command_outlives_its_harness(scene: &Scene, left: &Path, standin_at: &Path, finishes: bool) {
    let detach = a_command_whose_starter_goes(&scene.out);
    let then = if finishes { "echo hi > hello.txt; cf4 task finish 'done, the watcher runs'; " } else { "" };
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $PPID > {}; /bin/sh {} {}; {then}sleep 600",
                standin_at.display(),
                detach.display(),
                left.display()
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'went on'",
        ],
    );
}

#[cfg(target_os = "macos")]
#[test]
fn a_stop_after_a_harness_ended_by_itself_does_not_make_its_command_the_boards_doing() {
    // The harness ends by itself while its agent's command runs on. Before the member's
    // next start, the person stops the member and starts it again. The stop found no
    // terminal to end, and marked every row of the member as of a terminal the host itself
    // ended: the command was left alone and said to be the board's doing (T-63).
    let scene = Scene::apart();
    let out = scene.out.clone();
    let (left, standin_at) = (out.join("left.pid"), out.join("standin.pid"));
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: out.to_string_lossy().into_owned() };
    a_member_whose_command_outlives_its_harness(&scene, &left, &standin_at, false);
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(20, "the command to run", || number_in(&left).is_some());
    let command = number_in(&left).unwrap();
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    std::thread::sleep(Duration::from_secs(2));
    crash_the_stand_in(&standin_at, "w1");
    wait(10, "w1's terminal to be seen gone", || !member_shown(&scene, "w1").running);
    std::thread::sleep(Duration::from_secs(2));
    assert!(is_running(command), "the command went with its harness");
    scene.cf4(&["team", "stop", "w1"]);
    scene.cf4(&["team", "start", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(!said.contains("left alone"), "said to be of a terminal the board ended: {said}");
    assert!(!is_running(command), "the command of a terminal that ended by itself runs on: {said}");
    assert!(said.contains("asked to end, and it is gone") && said.contains(&format!("pid {command})")), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn an_orderly_stop_after_a_harness_ended_by_itself_does_not_make_its_command_the_boards_doing() {
    // The same with the app quit and opened again: the host's orderly end marked every
    // row, of terminals it had not ended too.
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let (left, standin_at) = (out.join("left.pid"), out.join("standin.pid"));
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: out.to_string_lossy().into_owned() };
    a_member_whose_command_outlives_its_harness(&scene, &left, &standin_at, false);
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(20, "the command to run", || number_in(&left).is_some());
    let command = number_in(&left).unwrap();
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    std::thread::sleep(Duration::from_secs(2));
    crash_the_stand_in(&standin_at, "w1");
    wait(10, "w1's terminal to be seen gone", || !member_shown(&scene, "w1").running);
    std::thread::sleep(Duration::from_secs(2));
    scene.host.stop();
    assert!(is_running(command), "the stop ended it");
    scene.open_again(&STAND_IN);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(!said.contains("left alone"), "said to be of a terminal the board ended: {said}");
    assert!(!is_running(command), "the command of a terminal that ended by itself runs on: {said}");
    assert!(said.contains("asked to end, and it is gone"), "{said}");
}

/// A loop that, once started, starts a job in its own folder each time `go` appears beside
/// its number file; started as [`a_command_whose_starter_goes`] starts its command (a
/// session of its own, a starter that goes after 1.5 s). Writes its number into `$1` and
/// each job's into `$1.job`.
#[cfg(target_os = "macos")]
fn a_loop_that_starts_jobs(out: &Path) -> PathBuf {
    let looping = out.join("loop.sh");
    std::fs::write(
        &looping,
        "echo $$ > \"$1\"\n\
         while :; do\n\
           if [ -e \"$1.go\" ]; then rm -f \"$1.go\"\n\
             perl -e 'open(F,\">\",$ARGV[0]); print F $$; close F; sleep 600' \"$1.job\" &\n\
           fi\n\
           sleep 0.2\n\
         done\n",
    )
    .unwrap();
    let starter = out.join("start-loop.sh");
    std::fs::write(
        &starter,
        format!(
            "perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' /bin/sh {} \"$1\" < /dev/null > /dev/null 2>&1 &\nsleep 1.5\n",
            looping.display()
        ),
    )
    .unwrap();
    starter
}

#[cfg(target_os = "macos")]
#[test]
fn what_a_host_ended_terminal_left_starts_a_job_while_the_next_terminal_runs_and_both_are_left_alone() {
    // w1's first terminal leaves a loop in the project's folder; the person stops w1 (the host ends
    // that terminal while it lives: its rows are marked) and starts it again; while the
    // second terminal is in a turn, the loop starts a job. The job is not written down as
    // the second terminal's, nor as the first's, which is gone. The loop is said on the
    // second terminal's line, as left alone. The host is killed: at Resume the loop is left
    // alone and not said again, as it was said while it ran; the job, which nobody saw start
    // and whose starter still runs, is left alone and not spoken of.
    let mut scene = Scene::apart();
    let out = scene.out.clone();
    let left = out.join("loop.pid");
    let job_at = out.join("loop.pid.job");
    let _ends = EndsItsOwn { files: vec![left.clone(), job_at.clone()], mark: out.to_string_lossy().into_owned() };
    let starter = a_loop_that_starts_jobs(&out);
    scene.member(
        "w1",
        "worker",
        &[
            &format!("cf4 inbox > /dev/null; /bin/sh {} {}; sleep 600", starter.display(), left.display()),
            "cf4 inbox > /dev/null; sleep 600",
            "cf4 inbox > /dev/null; cf4 task finish 'back'",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    wait(20, "the loop to run", || number_in(&left).is_some());
    let looper = number_in(&left).unwrap();
    wait(10, "the loop to be written down as w1's", || is_written_down_as(&scene, "w1", looper));
    std::thread::sleep(Duration::from_secs(2));
    scene.cf4(&["team", "stop", "w1"]);
    assert!(is_running(looper), "the stop ended the loop");
    scene.cf4(&["team", "start", "w1"]);
    wait(20, "w1's second terminal", || member_shown(&scene, "w1").running);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert_eq!(said, format!("leftover left alone, still running: loop.sh (sh, pid {looper}) from T-1"));
    std::thread::sleep(Duration::from_secs(2));
    // The loop starts a job while the second terminal is in its turn.
    std::fs::write(out.join("loop.pid.go"), "").unwrap();
    wait(10, "the job to run", || number_in(&job_at).is_some());
    let job = number_in(&job_at).unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let rows = recorded_processes(&scene, "w1");
    let of =
        |pid: u32| rows.iter().filter(|row| row.pid == pid).map(|row| (row.terminal, row.closed)).collect::<Vec<_>>();
    assert!(of(job).is_empty(), "the job was written down: {:?}", of(job));
    scene.kill_host();
    std::thread::sleep(Duration::from_secs(1));
    scene.open_again(&STAND_IN);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    scene.wait_task("T-1", TaskState::Done);
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(is_running(looper) && is_running(job), "what a host-ended terminal left was ended: {said}");
    assert!(!said.contains(&format!("pid {looper})")) && !said.contains(&format!("pid {job})")), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn a_host_that_only_lists_ends_nothing_and_says_what_it_found() {
    let mut scene = Scene::apart();
    let (own, left) = (scene.out.join("standin.pid"), scene.out.join("left.pid"));
    let _ends = EndsItsOwn { files: vec![left.clone()], mark: scene.out.to_string_lossy().into_owned() };
    scene.member(
        "w1",
        "worker",
        &[
            &format!(
                "cf4 inbox > /dev/null; echo $$ > {}; {}",
                own.display(),
                a_command_in_a_session_of_its_own(&left.to_string_lossy())
            ),
            "cf4 inbox > /dev/null; cf4 task finish 'done after coming back'",
        ],
    );
    scene.cf4(&["task", "new", "Run long", "--brief", "Run it.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    wait(10, "the agent's command to run", || number_in(&left).is_some());
    let (standin, command) = (number_in(&own).unwrap(), number_in(&left).unwrap());
    wait(10, "the command to be written down as w1's", || is_written_down_as(&scene, "w1", command));
    scene.kill_host();
    wait(10, "the stand-in to end with its terminal", || !is_running(standin));

    // The host that comes after it only lists.
    scene.open_again_only_listing(&STAND_IN);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    scene.wait_task("T-1", TaskState::Done);
    assert!(is_running(command), "a host that only lists ended it");
    let said = member_shown(&scene, "w1").note.unwrap_or_default();
    assert!(
        said.contains("leftover still running, only listed") && said.contains(&format!("pid {command})")),
        "{said}"
    );
}

const STAND_IN: Scripted = Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing };

#[test]
fn a_project_opens_paused_and_one_resume_brings_its_members_back() {
    // The owner, 2026-11-29: "Projects reopen paused. One Resume brings back the Chief and
    // each worker with unfinished work, in their own conversations. A member I explicitly
    // stopped stays stopped."
    let mut scene = Scene::bare_apart();
    let (chief_read, w1_read) = (scene.o("chief-read.txt"), scene.o("w1-read.txt"));
    scene.start_chief(&["cf4 inbox > /dev/null", &format!("cf4 inbox > {chief_read}")]);
    scene.member(
        "w1",
        "worker",
        &[
            // In the middle of its task when the host goes.
            "cf4 inbox > /dev/null; sleep 600",
            &format!("cf4 inbox > {w1_read}; echo hi > hello.txt; cf4 task finish 'done after coming back'"),
        ],
    );
    scene.member_tiered("w2", "worker", "complex", &["cf4 inbox > /dev/null; sleep 600"; 4]);
    scene.cf4(&["say", "chief", "Hello."]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.cf4(&["task", "new", "Wait", "--brief", "Wait.", "--to", "w2"]);
    scene.wait_task("T-1", TaskState::Working);
    scene.wait_task("T-2", TaskState::Working);
    wait(10, "the Chief to have read", || member_shown(&scene, "chief").unread == 0);
    // The person stops w2 themselves.
    scene.cf4(&["team", "stop", "w2"]);

    scene.kill_host();
    scene.open_again(&STAND_IN);

    // Paused: nothing is started, though something waits for the Chief; and it is said.
    scene.cf4(&["say", "chief", "Are you there?"]);
    std::thread::sleep(Duration::from_secs(2));
    let board = scene.cf4(&["board"]);
    assert!(board.contains("Paused"), "{board}");
    assert!(board.contains("cf4 project resume"), "{board}");
    for name in ["chief", "w1", "w2"] {
        assert!(!member_shown(&scene, name).running, "{name} was started in a paused project\n{board}");
    }
    let chief = member_shown(&scene, "chief");
    assert_eq!(chief.availability, cf_proto::Availability::Paused);
    assert_eq!(chief.held, None);
    // And nobody is told that a member was not reached: nothing was tried.
    assert_eq!(scene.cf4(&["inbox"]), "Nothing new.\n");

    // One Resume: the Chief is back and reads what waited; the worker with unfinished work
    // is back in the project's folder, is told to go on, and finishes. The member the person stopped
    // stays stopped.
    let resumed = {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    assert!(resumed.contains("chief") && resumed.contains("w1"), "{resumed}");
    assert!(!scene.cf4(&["board"]).contains("Paused"));
    wait(20, "the Chief to read what waited", || scene.out("chief-read.txt").contains("Are you there?"));
    scene.wait_task("T-1", TaskState::Done);
    assert!(scene.out("w1-read.txt").contains("T-1"), "{}", scene.out("w1-read.txt"));
    // Nothing of its earlier terminal was ended, and nothing of that is said to it.
    assert!(
        !scene.out("w1-read.txt").contains("asked to end before this terminal started"),
        "{}",
        scene.out("w1-read.txt")
    );
    let w2 = member_shown(&scene, "w2");
    assert!(!w2.running && w2.stopped, "{w2:?}");
    assert_eq!(scene.task_state("T-2"), Some(TaskState::Working));

    // Each in its own conversation: the stand-in was started on a name, and taken up on
    // that same name.
    for name in ["chief", "w1"] {
        let started = std::fs::read_to_string(scene.root.join(format!("{name}.steps.conversations"))).unwrap();
        let lines: Vec<&str> = started.lines().collect();
        assert_eq!(lines.len(), 2, "{name}: {started}");
        let (first, again) = (lines[0].strip_prefix("new ").unwrap(), lines[1].strip_prefix("taken up ").unwrap());
        assert!(!first.is_empty() && first == again, "{name}: {started}");
    }

    // Closed with a worker in the middle of its task: its terminals end and it is paused
    // again; no member is marked stopped by it, and nobody is told that a terminal ended in
    // the middle of a task. It was the person's doing.
    scene.member_tiered(
        "w3",
        "worker",
        "light",
        &["cf4 inbox > /dev/null; sleep 600", "cf4 inbox > /dev/null; cf4 task finish 'went on'"],
    );
    scene.cf4(&["task", "new", "Wait too", "--brief", "Wait.", "--to", "w3"]);
    scene.wait_task("T-3", TaskState::Working);
    let waiting_for_the_chief = member_shown(&scene, "chief").unread;
    let closed = scene.cf4(&["project", "close"]);
    assert!(closed.contains("chief") && closed.contains("w3"), "{closed}");
    assert!(scene.cf4(&["board"]).contains("Paused"));
    std::thread::sleep(Duration::from_millis(1500));
    for name in ["chief", "w3"] {
        let member = member_shown(&scene, name);
        assert!(!member.running && !member.stopped, "{member:?}");
    }
    assert_eq!(
        member_shown(&scene, "chief").unread,
        waiting_for_the_chief,
        "the Chief was told of a terminal the person closed"
    );
    assert!(!scene.cf4(&["inbox"]).contains("terminal ended"));
    // Resumed once more, the worker that was in the middle goes on, and finishes.
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    scene.wait_task("T-3", TaskState::Done);
}

#[test]
fn a_harness_that_names_its_own_session_is_taken_up_by_the_name_the_board_heard() {
    // Codex names its own session; the board hears the name with the agent's first call,
    // and that is the name its conversation is taken up by.
    let harness = Scripted { door: Door::Command, start: Start::Normal, briefed: true, says: Says::Nothing };
    let mut scene = Scene::make(None, |root| Host::apart(root, &harness));
    let read = scene.o("chief-read.txt");
    scene.start_chief(&["cf4 inbox > /dev/null", &format!("cf4 inbox > {read}")]);
    scene.cf4(&["say", "chief", "Hello."]);
    wait(10, "the Chief to have read", || member_shown(&scene, "chief").unread == 0);

    scene.kill_host();
    // Written down as it was heard: the stand-in calls its session "sess-1".
    assert_eq!(store_of(&scene).conversation_of(1, None).unwrap(), Some(("scripted".to_owned(), "sess-1".to_owned())));
    scene.open_again(&harness);
    scene.cf4(&["say", "chief", "Are you there?"]);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    wait(20, "the Chief to read what waited", || scene.out("chief-read.txt").contains("Are you there?"));
    let started = std::fs::read_to_string(scene.root.join("chief.steps.conversations")).unwrap();
    let lines: Vec<&str> = started.lines().collect();
    assert_eq!(lines.len(), 2, "{started}");
    assert!(lines[0].starts_with("new "), "{started}");
    assert_eq!(lines[1], "taken up sess-1");
}

/// Devin names its own session and hands the name to no command: it writes the conversation it
/// is in, under its name, to the one record the launch names, whichever conversation that is.
/// The board reads the name there as each turn ends, and takes the conversation up by it; one
/// begun anew in its terminal (`/new`) is followed. What was said in it is in its history.
#[test]
fn a_harness_that_names_its_conversation_in_its_record_is_followed_and_taken_up_by_that_name() {
    let harness =
        Scripted { door: Door::TypedLine, start: Start::NamesInItsRecord, briefed: true, says: Says::Nothing };
    let mut scene = Scene::make(None, |root| Host::apart(root, &harness));
    let read = scene.o("chief-read.txt");
    let own = scene.root.join("chief.steps.own-session");
    scene.start_chief(&[
        "cf4 inbox > /dev/null",
        &format!("cf4 inbox > {read}"),
        // Begun anew, as by `/new`: its log names the new one at once, as Devin's does.
        &format!(
            "echo rec-anew > {}; printf 'session\\trec-anew\\n' >> \"$STANDIN_SESSION_LOG\"; cf4 inbox > /dev/null",
            own.display()
        ),
    ]);
    let named = |scene: &Scene, name: &str| {
        store_of(scene).conversation_of(1, None).unwrap() == Some(("scripted".to_owned(), name.to_owned()))
    };
    scene.cf4(&["say", "chief", "Hello."]);
    wait(10, "the Chief's conversation named as its record names it", || named(&scene, "rec-1"));
    wait(10, "its first turn in its history", || scene.cf4(&["history", "--of", "chief"]).contains("turn 1"));

    scene.kill_host();
    scene.open_again(&harness);
    scene.cf4(&["say", "chief", "Are you there?"]);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    wait(20, "the Chief to read what waited", || scene.out("chief-read.txt").contains("Are you there?"));
    let started = std::fs::read_to_string(scene.root.join("chief.steps.conversations")).unwrap();
    let lines: Vec<&str> = started.lines().collect();
    assert_eq!(lines.len(), 2, "{started}");
    assert!(lines[0].starts_with("new "), "{started}");
    assert_eq!(lines[1], "taken up rec-1");
    wait(10, "its second turn in its history", || scene.cf4(&["history", "--of", "chief"]).contains("turn 2"));

    // A conversation begun anew in its terminal is followed as its turn ends.
    scene.cf4(&["say", "chief", "Once more."]);
    wait(10, "the Chief's new conversation named as its record names it", || named(&scene, "rec-anew"));
    wait(10, "its third turn in its history", || scene.cf4(&["history", "--of", "chief"]).contains("turn 3"));
    // The conversation it left is kept for its history, as one a Switch ends is, with what was
    // said in it.
    let history = scene.cf4(&["history", "--of", "chief"]);
    let (earlier, now) = history.split_once("── the Chief on scripted, now").unwrap_or_else(|| panic!("{history}"));
    assert!(earlier.contains("── the Chief on scripted, ") && earlier.contains("turn 1"), "{history}");
    assert!(earlier.contains("turn 2") && !earlier.contains("turn 3"), "{history}");
    // Its record has moved on to the new conversation: what was copied of the one it left is all
    // of it, and its heading says nothing is missing.
    assert!(!earlier.contains("(when it was last copied") && !earlier.contains("another conversation"), "{history}");
    assert!(now.contains("turn 3") && !now.contains("turn 1"), "{history}");
    assert_eq!(store_of(&scene).earlier_conversations(1).unwrap().len(), 1);
}

/// Devin writes its record only as a turn ends, and names the session it is in in its wire log
/// from the moment it is in it: read as each turn begins, a terminal stopped in the middle of
/// its first turn comes back to that conversation.
#[test]
fn a_terminal_stopped_in_its_first_turn_is_taken_up_by_the_name_its_log_gave() {
    let harness =
        Scripted { door: Door::TypedLine, start: Start::NamesInItsRecord, briefed: true, says: Says::Nothing };
    let mut scene = Scene::make(None, |root| Host::apart(root, &harness));
    let read = scene.o("chief-read.txt");
    let busy = scene.o("busy");
    scene.start_chief(&[&format!("cf4 inbox > /dev/null; touch {busy}; sleep 60"), &format!("cf4 inbox > {read}")]);
    scene.cf4(&["say", "chief", "Hello."]);
    wait(10, "the Chief in its first turn", || scene.out.join("busy").exists());
    wait(10, "the Chief's conversation named as its turn began", || {
        store_of(&scene).conversation_of(1, None).unwrap() == Some(("scripted".to_owned(), "rec-1".to_owned()))
    });
    scene.kill_host();
    scene.open_again(&harness);
    scene.cf4(&["say", "chief", "Are you there?"]);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    wait(20, "the Chief to read what waited", || scene.out("chief-read.txt").contains("Are you there?"));
    let started = std::fs::read_to_string(scene.root.join("chief.steps.conversations")).unwrap();
    let lines: Vec<&str> = started.lines().collect();
    assert_eq!(lines.len(), 2, "{started}");
    assert!(lines[0].starts_with("new "), "{started}");
    assert_eq!(lines[1], "taken up rec-1");
}

#[test]
fn a_conversation_that_cannot_be_taken_up_gets_one_start_as_a_new_one() {
    // Claude Code ends at once when it is asked to resume a name it has no conversation
    // for: one that never had a turn, or one it was kept from saving. The member would sit
    // there with "its harness ended as it started". It is started once more, on a new
    // conversation, and its line says so.
    let harness = Scripted { door: Door::TypedLine, start: Start::CannotTakeUp, briefed: true, says: Says::Nothing };
    let mut scene = Scene::make(None, |root| Host::apart(root, &harness));
    let read = scene.o("chief-read.txt");
    scene.start_chief(&["cf4 inbox > /dev/null", &format!("cf4 inbox > {read}")]);
    scene.cf4(&["say", "chief", "Hello."]);
    wait(10, "the Chief to have read", || member_shown(&scene, "chief").unread == 0);

    scene.kill_host();
    scene.open_again(&harness);
    scene.cf4(&["say", "chief", "Are you there?"]);
    {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    wait(20, "the Chief to read on a new conversation", || scene.out("chief-read.txt").contains("Are you there?"));

    // Started on a name; taken up on it, which ended at once; started on another.
    let started = std::fs::read_to_string(scene.root.join("chief.steps.conversations")).unwrap();
    let lines: Vec<&str> = started.lines().collect();
    assert_eq!(lines.len(), 3, "{started}");
    let first = lines[0].strip_prefix("new ").unwrap();
    assert_eq!(lines[1], format!("taken up {first}"));
    let second = lines[2].strip_prefix("new ").unwrap_or_else(|| panic!("{started}"));
    assert_ne!(first, second);
    // Said on its line, and nobody is told that a terminal ended or could not be started.
    let chief = member_shown(&scene, "chief");
    assert!(chief.running, "{chief:?}");
    assert_eq!(chief.note.as_deref(), Some("Started a fresh session — previous session couldn't be resumed"));
    assert!(scene.cf4(&["board"]).contains("note: Started a fresh session"));
    assert_eq!(scene.cf4(&["inbox"]), "Nothing new.\n");
}

/// A host killed while two worker slots each hold a task in the middle of a turn (and a third task
/// waits in line behind the first): started again and resumed, it brings each active terminal back
/// on that task's own conversation, and accepting the first dispatches the lined task.
#[test]
fn a_host_killed_while_workers_hold_tasks_brings_each_back_on_its_own_conversation_and_dispatches_lined() {
    let mut scene = Scene::apart();
    // A terminal's first turn reads its task and works on; one started again finishes it.
    let then = format!(
        "if [ -f {out}/went-$t ]; then cf4 inbox > {out}/again-$t.txt; cf4 task finish \"did T-$t\" > /dev/null; \
         else touch {out}/went-$t; cf4 inbox > {out}/read-$t.txt; sleep 60; fi",
        out = scene.out.display()
    );
    let steps = steps_of_each_task(&scene, &then);
    let step_refs: Vec<&str> = steps.iter().map(String::as_str).collect();
    scene.member_tiered("w1", "worker", "standard", &step_refs);
    scene.member_tiered("w2", "worker", "light", &step_refs);
    scene.cf4(&["task", "new", "A", "--brief", "Do A.", "--tier", "standard"]);
    scene.cf4(&["task", "new", "B", "--brief", "Do B.", "--tier", "light"]);
    scene.cf4(&["task", "new", "C", "--brief", "Do C.", "--to", "w1"]);
    assert_eq!(scene.task_state("T-3"), Some(TaskState::Lined));
    wait(20, "both active terminals to read their tasks", || {
        scene.out.join("went-1").exists() && scene.out.join("went-2").exists()
    });
    scene.wait_task("T-1", TaskState::Working);
    scene.wait_task("T-2", TaskState::Working);
    let store = store_of(&scene);
    let proj_id = store.projects().unwrap()[0].id;
    let w1 = store.member_by_name(proj_id, "w1").unwrap().unwrap();
    let w2 = store.member_by_name(proj_id, "w2").unwrap().unwrap();
    wait(20, "each task's conversation to be written down", || {
        store.conversation_of(w1.id, Some(1)).unwrap().is_some()
            && store.conversation_of(w2.id, Some(2)).unwrap().is_some()
    });
    drop(store);

    scene.kill_host();
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    let resumed = {
        scene.ensure_stopped_chief();
        scene.cf4(&["project", "resume"])
    };
    assert!(resumed.contains("w1") && resumed.contains("w2"), "{resumed}");
    scene.wait_task("T-1", TaskState::Done);
    scene.wait_task("T-2", TaskState::Done);
    assert_eq!(scene.task_state("T-3"), Some(TaskState::Lined));
    // Each terminal took its own task's conversation up, by its name, and was told its own
    // task as it stands.
    let conversations = conversations_of_each_task(&scene);
    for task in ["1", "2"] {
        let of_it: Vec<&str> = conversations.iter().filter(|(t, _)| t == task).map(|(_, c)| c.as_str()).collect();
        assert_eq!(of_it.len(), 2, "T-{task}: {conversations:?}");
        assert_eq!(of_it[1].strip_prefix("taken up "), of_it[0].strip_prefix("new "), "T-{task}: {conversations:?}");
        let again = scene.out(&format!("again-{task}.txt"));
        let other = if task == "1" { "T-2" } else { "T-1" };
        assert!(again.contains(&format!("You hold T-{task}")) && !again.contains(other), "T-{task}: {again}");
    }
    scene.accept("T-1");
    scene.accept("T-2");
    // Accepting T-1 auto-dispatched T-3 to w1!
    wait(20, "T-3 to start after T-1 accepted", || scene.out.join("went-3").exists());
    assert_eq!(scene.task_state("T-3"), Some(TaskState::Working));
    assert!(member_shown(&scene, "w2").terminals.is_empty());
}

#[test]
fn what_a_members_terminal_left_running_when_it_ended_is_still_inside_it() {
    // The harness is gone. A job it left in the background has nobody left who started it
    // and no terminal, and no pass either: it is still not the person.
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[&format!(
            // The job says when it is set up, and only then is the harness ended: it is not
            // asked to end before it can ignore that. It waits until the harness is gone.
            "cf4 inbox > /dev/null; \
             (trap '' TERM HUP; touch {ready}; while kill -0 $PPID 2>/dev/null; do sleep 0.05; done; \
             env -u CF4_MEMBER cf4 task new Left --brief x > {o} 2>&1; \
             echo \"exit=$?\" >> {o}) < /dev/null > /dev/null 2>&1 & \
             while [ ! -e {ready} ]; do sleep 0.02; done; kill -9 $PPID",
            ready = scene.o("ready"),
            o = scene.o("left.txt")
        )],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    wait(10, "the job that was left to have asked", || scene.out("left.txt").contains("exit="));
    let said = scene.out("left.txt");
    assert!(said.contains("exit=1"), "{said}");
    assert!(said.contains("from inside a team member's terminal"), "{said}");
    assert_eq!(scene.board().tasks.len(), 1);
}

#[test]
fn a_job_a_worker_left_in_a_group_of_its_own_is_still_its_members_and_ends_with_its_terminal() {
    // The worker's shell has job control, which puts a background job in a group of its own.
    // The harness then ends by itself. Nothing but its session ties the job to the member: no
    // parent, no terminal, another group. It is still inside the member's terminal for the
    // board, and it is ended with it.
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[&format!(
            "cf4 inbox > /dev/null; echo hi > hello.txt; set -m; \
             sh -c 'trap \"\" HUP TERM; echo $$ > {pid}; \
             while kill -0 $1 2>/dev/null; do sleep 0.02; done; \
             env -u CF4_MEMBER cf4 task new Left --brief x > {o} 2>&1; echo \"exit=$?\" >> {o}; \
             sleep 2; echo final > late.txt' job $PPID < /dev/null > /dev/null 2>&1 & \
             while [ ! -s {pid} ]; do sleep 0.02; done; \
             cf4 task finish 'hello.txt says hi'; kill -9 $PPID",
            pid = scene.o("job.pid"),
            o = scene.o("left.txt")
        )],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    // With no pass, it is not the person.
    wait(10, "the job that was left to have asked", || scene.out("left.txt").contains("exit="));
    let said = scene.out("left.txt");
    assert!(said.contains("exit=1"), "{said}");
    assert!(said.contains("from inside a team member's terminal"), "{said}");
    assert_eq!(scene.board().tasks.len(), 1);

    // It is ended with the terminal it was left by, though it ignores being asked.
    let pid = scene.out("job.pid").trim().to_owned();
    let running = || Program::new("kill").args(["-0", &pid]).output().is_ok_and(|done| done.success());
    wait(10, "the job that was left to be ended", || !running());

    let accepted = scene.accept("T-1");
    assert!(accepted.contains("T-1 is accepted"), "{accepted}");
}

#[cfg(unix)]
#[path = "common/mini_host.rs"]
mod mini_host;

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn imported_counsel_keeps_its_exact_pi_file_brief_and_team_across_host_restart() {
    use cf_harness::{Conversation, HarnessMeta, Named};
    use cf_proto::{BoardCall, MemberRole};
    use mini_host::{board_call, start_project, IdleHarness, MiniHost};
    use std::fs;

    struct SavedPi;
    impl Harness for SavedPi {
        fn id(&self) -> &'static str {
            "pi"
        }
        fn meta(&self) -> HarnessMeta {
            mini_host::sh_meta("pi", false)
        }
        fn flags(&self) -> &'static [Flag] {
            &[]
        }
        fn launch(&self, launch: &MemberLaunch<'_>) -> LaunchSpec {
            let mut spec = IdleHarness::boxed("pi", false).launch(launch);
            let Some(Conversation::TakeUpFile { name, path }) = launch.conversation else {
                panic!("unexpected fresh start")
            };
            spec.conversation = Named::AsAsked;
            spec.files.push(LaunchFile {
                path: launch.launch_dir.join("resume.txt"),
                contents: format!("{name}\n{path}\n{}", launch.role_brief),
            });
            spec
        }
    }

    let mut host = MiniHost::start_with_lines(
        tempfile::tempdir().unwrap(),
        vec![IdleHarness::boxed("stand", false), Arc::new(SavedPi)],
    )
    .await;
    let (client, _) = HostClient::connect(&host.socket, "owner").await.unwrap();
    let slug = start_project(
        &client,
        &host.project_dir,
        "continuity",
        &[("chief", MemberRole::Chief, None, "stand"), ("helper", MemberRole::Worker, None, "stand")],
    )
    .await;
    let cwd = host.project_dir.canonicalize().unwrap();
    let dir = host
        .home
        .join(".pi/agent/sessions")
        .join(format!("--{}--", cwd.to_str().unwrap().trim_start_matches('/').replace('/', "-")));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("2026-01-02T03-04-05-000Z_saved.jsonl");
    fs::write(&file, format!("{}\n", serde_json::json!({"type":"session","id":"saved","cwd":cwd}))).unwrap();
    let hire = |role| BoardCall::MemberAdd {
        name: "guide".into(),
        role,
        tier: None,
        harness: "pi".into(),
        model: None,
        effort: None,
        read: None,
        args: vec![],
        session_id: Some("saved".into()),
        is_consensus_coordinator: false,
        in_consensus: false,
    };
    let refused = board_call(&client, None, Some(&slug), hire(MemberRole::Worker)).await;
    assert!(matches!(refused, HostResponse::Error { .. }), "{refused:?}");
    let added = board_call(&client, None, Some(&slug), hire(MemberRole::Counsel)).await;
    assert!(matches!(added, HostResponse::Board { .. }), "{added:?}");
    drop(client);
    let launch = host.home.join("launches").join(&slug).join("guide");
    let mut previous = None;
    for restart in [false, true] {
        if restart {
            host.restart().await;
        }
        let (client, _) = HostClient::connect(&host.socket, "owner").await.unwrap();
        if restart {
            let response = board_call(&client, None, Some(&slug), BoardCall::ProjectResume).await;
            assert!(matches!(response, HostResponse::Board { .. }), "{response:?}");
        }
        let grant = host.live_grant(&slug, "guide", None).await;
        assert_ne!(previous.as_ref(), Some(&grant));
        let role = fs::read_to_string(launch.join("resume.txt")).unwrap();
        assert!(role.starts_with(&format!("saved\n{}\n", file.canonicalize().unwrap().display())));
        assert!(role.contains("@chief") && role.contains("@guide") && role.contains("Counsel"));
        assert!(!launch.join("typed.log").exists());
        let reply = board_call(
            &client,
            Some(&grant),
            Some(&slug),
            BoardCall::TeamNews { told: None, compacted: false, starts: false, ends: false },
        )
        .await;
        let HostResponse::Board { reply, .. } = reply else { panic!("{reply:?}") };
        assert!(matches!(*reply,BoardReply::TeamNews{news:Some(ref news),..} if news.contains("@chief")), "{reply:?}");
        previous = Some(grant);
    }
    host.stop().await;
}
