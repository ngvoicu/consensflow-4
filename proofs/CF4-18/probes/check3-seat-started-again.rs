// Two tests the third check added to the end of crates/cf4/tests/contract.rs at 3262fd5.

// ---- Review of T-5 (scratch only) ----

/// FAILS. The worker reported its task and its harness was then gone (closed, or the host
/// restarted). The task is sent back. The new pane's first read holds the note, a message of
/// the kind `task`, so it is taken to be "reading its task now" and is not told the task as
/// it stands: all it learns is "T-1 needs more work: ...", with no title and no brief.
#[test]
fn review_a_seat_started_again_after_its_task_was_sent_back_is_told_the_task_and_the_note() {
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox && cf4 task finish done && kill -9 $PPID",
            &format!("cf4 inbox > {}", scene.o("after.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    wait(10, "the worker's harness to be gone", || {
        scene.board().seats.iter().any(|seat| seat.name == "w1" && !seat.running)
    });
    scene.cf4(&["task", "rework", "T-1", "Make it louder."]);
    wait(20, "the worker to read the note", || !scene.out("after.txt").is_empty());
    let after = scene.out("after.txt");
    assert!(after.contains("Make it louder."), "{after}");
    assert!(after.contains("Write hi."), "a new session is told only what to change:\n{after}");
}

/// Shows what a worker started again after its question was answered is told: the task and
/// the answer, and not the question it asked.
#[test]
fn review_a_seat_started_again_after_its_question_was_answered() {
    let scene = Scene::new(Door::TypedLine);
    scene.seat(
        "w1",
        "worker",
        &[
            "cf4 inbox && cf4 ask 'Which greeting, hi or hello?' && kill -9 $PPID",
            &format!("cf4 inbox > {}", scene.o("after.txt")),
        ],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Waiting);
    wait(10, "the worker's harness to be gone", || {
        scene.board().seats.iter().any(|seat| seat.name == "w1" && !seat.running)
    });
    let inbox = scene.cf4(&["inbox"]);
    let id = inbox
        .split_whitespace()
        .find(|word| word.starts_with("m-"))
        .unwrap()
        .to_owned();
    scene.cf4(&["answer", &id, "hello"]);
    wait(20, "the worker to read the answer", || !scene.out("after.txt").is_empty());
    let after = scene.out("after.txt");
    println!("--- what the new pane read ---\n{after}");
    assert!(after.contains("You hold T-1"), "{after}");
    assert!(after.contains("hello"), "{after}");
    assert!(after.contains("Which greeting"), "the answer comes without its question:\n{after}");
}
