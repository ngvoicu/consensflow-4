//! Integration suite: concurrent board calls, accept/start races, and retry idempotency.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;

#[test]
#[ignore = "the body of a host that other tests start as a process of its own"]
fn the_host_as_a_process_of_its_own() {
    common::run_host_as_a_process_of_its_own();
}

/// A task written and given in one call (`cf4 task new --to`) is one change. A host that
/// ends between the writing and the giving keeps nothing of it, and the call made again
/// makes one task, given, with its brief in the worker's inbox once.
#[test]
fn a_task_given_as_it_is_written_is_kept_whole_or_not_at_all_and_its_retry_makes_one() {
    let mut scene = Scene::apart_crashing_at("a task written, not yet given");
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    let (ok, _, _) = scene.cf4_raw(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    assert!(!ok, "the host ended before it answered");
    scene.host.wait_ended();
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });

    let board = scene.board();
    assert!(board.tasks.is_empty(), "nothing of the interrupted call is kept: {:?}", board.tasks);
    assert_eq!(member_shown(&scene, "w1").unread, 0, "and nothing is in w1's inbox");

    scene.cf4(&["project", "resume"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    let board = scene.board();
    assert_eq!(board.tasks.len(), 1, "{:?}", board.tasks);
    assert_eq!((board.tasks[0].assignee.as_deref(), board.tasks[0].state), (Some("w1"), TaskState::Queued));
    assert_eq!(member_shown(&scene, "w1").unread, 1, "its brief, once");
}

/// A task written and given by a host that ends before it answers: the call made again is
/// refused, naming the task the worker already has from the same giver, and the board has the
/// one task.
#[test]
fn a_task_given_whose_answer_was_lost_is_not_made_twice_by_its_retry() {
    let mut scene = Scene::apart_crashing_at("a task given, not yet answered");
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    let (ok, _, _) = scene.cf4_raw(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    assert!(!ok, "the host ended before it answered");
    scene.host.wait_ended();
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });

    let (ok, _, why) = scene.cf4_raw(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    assert!(!ok && why.contains("T-1 is this task, from you"), "{why}");
    let board = scene.board();
    assert_eq!(board.tasks.len(), 1, "{:?}", board.tasks);
    assert_eq!((board.tasks[0].id.as_str(), board.tasks[0].assignee.as_deref()), ("T-1", Some("w1")));
    assert_eq!(member_shown(&scene, "w1").unread, 1, "its brief, once");
}

#[test]
fn a_read_whose_answer_was_lost_is_answered_again_with_the_same_message() {
    // The board marks a message read when it hands it over. If the answer never arrives
    // (the command was cut off, a tool call's reply was dropped), the agent asks again in
    // the same turn. Told "nothing more", it had a message marked read that nobody saw.
    let scene = Scene::bare_new(Door::TypedLine);
    let read = scene.o("chief-read.txt");
    scene.start_chief(
        // The first read's answer is thrown away, as a lost one is; then it reads again,
        // twice more.
        &[&format!("cf4 inbox > /dev/null; cf4 inbox > {read}; echo '-- once more' >> {read}; cf4 inbox >> {read}")],
    );
    scene.cf4(&["say", "chief", "The one thing you must not miss."]);
    wait(20, "the Chief to have read", || scene.out("chief-read.txt").contains("-- once more"));
    wait(5, "its last read to be written", || scene.out("chief-read.txt").matches("must not miss").count() == 2);
    let read = scene.out("chief-read.txt");
    let (again, once_more) = read.split_once("-- once more").unwrap();
    for answer in [again, once_more] {
        assert!(answer.contains("The one thing you must not miss."), "{answer}");
        // Said to be what it was brought already, so that it is not taken for a new one.
        assert!(answer.contains("You were brought this earlier in this turn"), "{answer}");
    }
    assert_eq!(member_shown(&scene, "chief").unread, 0);

    // What came with the lost answer comes again too: a member that reads its place on the
    // board with its first read has it once for its terminal, and that once was lost.
    let unbriefed = Scene::with_chief(
        Scripted { door: Door::TypedLine, start: Start::Normal, briefed: false, says: Says::Nothing },
        &[],
    );
    unbriefed.member(
        "w1",
        "worker",
        &[&format!("cf4 inbox > /dev/null; cf4 inbox > {} && cf4 task finish done", unbriefed.o("again.txt"))],
    );
    unbriefed.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    unbriefed.wait_task("T-1", TaskState::Done);
    let again = unbriefed.out("again.txt");
    assert!(again.starts_with("You are **@w1**, a Worker on this project."), "{again}");
    assert!(again.contains("T-1: Say hi") && again.contains("You were brought this earlier in this turn"), "{again}");
}

/// The lead's finish and its result for the Chief are one change: a host that ends between
/// them keeps neither, and the lead's finish made again brings the Chief one result.
#[test]
fn a_leads_finish_and_its_result_are_kept_whole_or_not_at_all() {
    let harness = Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing };
    let mut scene = Scene::on_chief(
        |root| Host::apart_crashing_at(root, &harness.words(), "a task reported, its result not yet queued"),
        &[],
    );
    let (first, again) = (scene.o("finish-1.txt"), scene.o("finish-2.txt"));
    // The Chief's stand-in is silent (no `cf4 inbox`) so `team start chief` below cannot
    // race ahead of `team stop chief` and mark `Result(T-1)` read before `waiting_for`.
    scene.member(
        "lead1",
        "lead",
        &[
            &format!(
                "cf4 inbox > /dev/null && cf4 task finish 'hello.txt holds hi' > {first} 2>&1"
            ),
            &format!("cf4 inbox > /dev/null; cf4 task finish 'hello.txt holds hi' > {again} 2>&1; cf4 task finish T-1 'again' >> {again} 2>&1"),
        ],
    );
    scene.cf4_as_chief(&["task", "new", "Say hi", "--brief", "hello.txt holding hi", "--role", "lead"]);
    scene.cf4(&["team", "stop", "chief"]);
    scene.host.wait_ended();
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    // The feature was opened in a change of its own and stays; its finish was not kept, and
    // nor was its result.
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Working), "the finish was not kept");
    assert!(waiting_for(&scene, "chief").is_empty(), "nor its result");
    scene.cf4(&["project", "resume"]);
    scene.cf4(&["team", "start", "chief"]);
    scene.cf4_as_chief(&["say", "lead1", "Finish it again."]);
    scene.cf4(&["team", "stop", "chief"]);
    wait(30, "the lead's finish made again", || scene.out("finish-2.txt").contains("finished already"));
    let said = scene.out("finish-2.txt");
    assert!(said.starts_with("T-1  finished by lead1  lead1  Say hi"), "{said}");
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Finished));
    // One result for the Chief; the finish made a second time was refused, and queued none.
    // Only results are counted: the host that came back requeued T-1 to lead1 (its turn was
    // cut), so "Finish it again." waits behind it, and the stand-in has no third `cf4 inbox`
    // to read it; whether the board has yet told the Chief so (a note of its own, on no task)
    // depends on timing, and is not what this test is about.
    let results: Vec<_> =
        waiting_for(&scene, "chief").into_iter().filter(|(kind, _)| *kind == cf_proto::MessageKind::Result).collect();
    assert_eq!(results, [(cf_proto::MessageKind::Result, Some(1))]);
}

/// Runs the same `cf4` call from several threads at one moment, as the person. Gives back how
/// each ended and what it said.
fn at_once(scene: &Scene, calls: Vec<Vec<String>>) -> Vec<(bool, String)> {
    let start = Arc::new(std::sync::Barrier::new(calls.len()));
    let threads: Vec<_> = calls
        .into_iter()
        .map(|args| {
            let start = Arc::clone(&start);
            let (project, socket) = (scene.project.clone(), scene.host.socket.clone());
            std::thread::spawn(move || {
                start.wait();
                let done = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
                    .args(args)
                    .cwd(&project)
                    .env("CF4_SOCKET", &socket)
                    .output()
                    .unwrap();
                let ok = done.success();
                let said = [done.stdout, done.stderr].concat();
                (ok, String::from_utf8_lossy(&said).into_owned())
            })
        })
        .collect();
    threads.into_iter().map(|thread| thread.join().unwrap()).collect()
}

#[test]
fn calls_made_at_the_same_moment_give_a_worker_one_active_task_and_line_the_rest() {
    // An agent's harness makes tool calls side by side; so can two people's hands.
    let scene = Scene::new(Door::TypedLine);
    // Each active task finishes once it reads its inbox.
    scene.member("w1", "worker", &["cf4 inbox > /dev/null && cf4 task finish done > /dev/null"; 8]);
    let calls = (1..=4)
        .map(|n| ["task", "new", &format!("Job {n}"), "--brief", "Do it.", "--to", "w1"].map(str::to_owned).to_vec())
        .collect();
    let ended = at_once(&scene, calls);
    assert!(ended.iter().all(|(ok, _)| *ok), "{ended:?}");
    // Four tasks created once: exactly 1 active in w1's hand (1 terminal started), and 3 in line.
    let board = scene.board();
    assert_eq!(board.tasks.len(), 4, "{:?}", board.tasks);
    assert!(board.tasks.iter().all(|task| task.assignee.as_deref() == Some("w1")));
    let active: Vec<_> = board.tasks.iter().filter(|task| task.state != TaskState::Lined).collect();
    let lined: Vec<_> = board.tasks.iter().filter(|task| task.state == TaskState::Lined).collect();
    assert_eq!((active.len(), lined.len()), (1, 3), "{:?}", board.tasks);
    wait(20, "one terminal of w1's running", || {
        let shown = member_shown(&scene, "w1");
        shown.terminals.len() == 1 && shown.terminals[0].running
    });
    // Accepting each active task dispatches the next lined task in FIFO order until all 4 finish.
    for id in ["T-1", "T-2", "T-3", "T-4"] {
        scene.wait_task(id, TaskState::Done);
        scene.accept(id);
    }
    let store = store_of(&scene);
    let briefs: Vec<Option<i64>> = store
        .messages_of(store.projects().unwrap()[0].id)
        .unwrap()
        .iter()
        .filter(|message| message.kind == cf_proto::MessageKind::Task)
        .map(|message| message.task_id)
        .collect();
    let mut each = briefs.clone();
    each.sort_unstable();
    each.dedup();
    assert_eq!((briefs.len(), each.len()), (4, 4), "{briefs:?}");
    let starts = std::fs::read_to_string(scene.root.join("w1.steps.starts")).unwrap();
    assert_eq!(starts.lines().count(), 4, "{starts}");
}

#[test]
fn a_task_accepted_from_three_sides_at_once_is_accepted_once() {
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null && echo hi > hello.txt && cf4 task finish 'hello.txt says hi'"],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    // The person accepts three times at once: one is the accept, and the others are told
    // it was accepted before.
    let accept = ["task", "accept", "T-1"].map(str::to_owned).to_vec();
    let ended = at_once(&scene, vec![accept.clone(), accept.clone(), accept]);
    let accepted: Vec<&(bool, String)> = ended.iter().filter(|(ok, _)| *ok).collect();
    assert_eq!(accepted.len(), 1, "{ended:?}");
    assert!(accepted[0].1.contains("T-1 is accepted"), "{ended:?}");
    for (ok, said) in &ended {
        if !ok {
            assert!(said.contains("T-1 is finished"), "{said}");
        }
    }
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Finished));
}

#[test]
fn a_member_is_not_started_again_while_its_task_is_being_accepted() {
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &["cf4 inbox > /dev/null && echo hi > hello.txt && cf4 task finish 'hello.txt says hi'"],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    wait(10, "the worker's turn to end", || {
        member_shown(&scene, "w1").status.is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });

    // Something for the worker that it has not been told of: the person has unsent text in
    // its terminal, so the board holds its line.
    type_into(&scene, "w1", b"half a thought");
    scene.cf4(&["say", "w1", "One more thing."]);
    wait(10, "the message to be held", || {
        member_shown(&scene, "w1").held.is_some_and(|why| why.starts_with("you have unsent text in the terminal"))
    });

    // Accepting ends the worker's terminal. While that is under way the member has something
    // unread and no terminal: it must not be given a new one, for a task that is finished.
    let accepted = scene.accept("T-1");
    assert!(accepted.contains("T-1 is accepted"), "{accepted}");
    std::thread::sleep(Duration::from_millis(1500));
    let starts = std::fs::read_to_string(scene.root.join("w1.steps.starts")).unwrap();
    assert_eq!(starts.lines().count(), 1, "started again while its task was being accepted");
    assert!(!member_shown(&scene, "w1").running);
}

#[test]
fn a_member_that_may_not_accept_is_refused_at_once_whoever_is_working() {
    let scene = Scene::new(Door::TypedLine);
    scene.member("w1", "worker", &["cf4 inbox > /dev/null; sleep 6; cf4 task finish done"]);
    scene.member_tiered(
        "w2",
        "worker",
        "complex",
        &[&format!(
            "cf4 inbox > /dev/null; began=$(date +%s); cf4 task accept T-1 > {out} 2>&1; \
             echo \"took=$(( $(date +%s) - began ))\" >> {out}; cf4 task finish done",
            out = scene.o("accept.txt")
        )],
    );
    scene.cf4(&["task", "new", "A long one", "--brief", "x", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    scene.cf4(&["task", "new", "A short one", "--brief", "x", "--to", "w2"]);
    scene.wait_task("T-2", TaskState::Done);
    // Refused for what it is, and not after waiting for the other member's turn to end.
    let said = scene.out("accept.txt");
    assert!(said.contains("only the Chief, a lead or the person"), "{said}");
    assert!(said.contains("took=0") || said.contains("took=1"), "{said}");
}

#[test]
fn a_task_is_not_accepted_while_a_terminal_is_being_started_for_its_member() {
    let scene = Scene::new(Door::TypedLine);
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null && echo hi > hello.txt && cf4 task finish 'hello.txt says hi' \
             && kill -9 $PPID",
            "cf4 inbox > /dev/null",
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    wait(10, "the worker's harness to be gone", || !member_shown(&scene, "w1").running);

    // The next message starts its terminal again, and the start is held half
    // way: the board has decided to start it there and has not yet.
    std::fs::write(scene.root.join("hold-launch"), "").unwrap();
    scene.cf4(&["say", "w1", "One more thing."]);
    wait(10, "the start to be under way", || scene.root.join("launch-under-way").exists());

    // Accepting now would finish the task under the terminal that is about to be started
    // for it. The accept waits for the start to be over.
    let accept = cf4_meanwhile(&scene, &["task", "accept", "T-1"]);
    std::thread::sleep(Duration::from_millis(800));
    assert!(!accept.is_finished(), "accepted in the middle of the start");
    std::fs::remove_file(scene.root.join("hold-launch")).unwrap();
    std::fs::write(scene.root.join("release-launch"), "").unwrap();

    // The terminal was the member's by the time the accept went on, and ended with the task.
    let (ok, said) = accept.join().unwrap();
    assert!(ok, "{said}");
    assert!(said.contains("T-1 is accepted"), "{said}");
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!member_shown(&scene, "w1").running, "a terminal runs for a task that is finished");
}
