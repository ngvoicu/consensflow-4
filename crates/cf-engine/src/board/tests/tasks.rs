//! A task's course: given, worked by one terminal, finished, accepted, deleted.

use super::*;

#[test]
fn a_task_goes_from_the_chief_to_a_worker_and_back_to_be_accepted() {
    let demo = demo();
    let task = given(&demo);
    assert_eq!(task.state, TaskState::Queued);

    // Reading the task is what starts it: the receipt.
    let read = demo.board.inbox(&demo.worker, &demo.project).unwrap();
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].kind, MessageKind::Task);
    assert!(read[0].body.contains("T-1: Say hi"));
    assert_eq!(demo.board.reread(task.id).unwrap().state, TaskState::Working);
    assert!(demo.board.inbox(&demo.worker, &demo.project).unwrap().is_empty());

    // Not done yet: nothing to accept.
    assert!(matches!(demo.board.may_accept(&demo.chief, &demo.project, task.id), Err(BoardError::Refused(_))));

    let done = demo.board.task_finish(&demo.worker, None, "hello.txt says hi").unwrap();
    assert_eq!(done.state, TaskState::Done);
    let told = demo.board.inbox(&demo.chief, &demo.project).unwrap();
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].kind, MessageKind::Result);
    assert_eq!(told[0].body, "T-1 is done: hello.txt says hi");

    let task = demo.board.may_accept(&demo.chief, &demo.project, task.id).unwrap();
    let finished = demo.board.accepted(task.id).unwrap();
    assert_eq!(finished.state, TaskState::Finished);
    // The worker is free for the next task.
    assert!(demo.board.ledger().open_task_of(member_of(&demo.worker).id).unwrap().is_none());
}

/// `T-419`: task IDs are one sequence for all projects. A prerequisite that is not on this
/// board (counted up from another ID, or another project's) is refused with what to do
/// instead, and nothing is written.
#[test]
fn a_prerequisite_not_on_this_board_is_refused_with_how_to_name_one() {
    let demo = demo();
    let you = Caller::Person;
    let other = demo.board.project_add(&you, "/work/other", None).unwrap();
    let elsewhere = demo.board.task_new(&you, &other, "Elsewhere", "Not here").unwrap();
    for need in [elsewhere.id, elsewhere.id + 40] {
        // Written as it is, given to a member by name, and routed by tier and role.
        let (board, chief, project) = (&demo.board, &demo.chief, &demo.project);
        for err in [
            board.task_new_with_needs(chief, project, "Next", "After", &[need], None).unwrap_err(),
            board.task_new_given_as(chief, project, "Next", "After", "w1", None, &[need], None).unwrap_err(),
            board
                .task_new_routed_with_needs(chief, project, "Next", "After", MemberRole::Worker, None, &[need], None)
                .unwrap_err(),
        ] {
            assert!(matches!(err, BoardError::NotFound(_)), "{err:?}");
            assert_eq!(
                err.to_string(),
                format!(
                    "T-{need} is not on this board (task IDs are not consecutive: create prerequisite tasks first and \
                 pass the ID the board returned)"
                ),
            );
            assert!(!err.to_string().contains("cf4 "), "{err}");
        }
    }
    assert!(demo.board.ledger().tasks(demo.project.id).unwrap().is_empty());
}

#[test]
fn a_worker_cannot_do_what_is_the_chiefs_to_do() {
    let demo = demo();
    let task = given(&demo);
    let not_allowed = |result: Result<(), BoardError>| {
        assert!(matches!(result, Err(BoardError::NotAllowed(_))), "{result:?}");
    };
    not_allowed(demo.board.task_new(&demo.worker, &demo.project, "Mine", "").map(|_| ()));
    demo.board.inbox(&demo.worker, &demo.project).unwrap();
    demo.board.task_finish(&demo.worker, None, "done").unwrap();
    // A worker does not accept its own work, or send it back.
    not_allowed(demo.board.may_accept(&demo.worker, &demo.project, task.id).map(|_| ()));
    not_allowed(demo.board.rework(&demo.worker, &demo.project, task.id, "again").map(|_| ()));
    // Only the person sets a project up.
    not_allowed(
        demo.board.member_add(&demo.chief, &demo.project, "w2", MemberRole::Worker, "pi", None, &[], "p").map(|_| ()),
    );
    // A pass nobody holds is nobody, never the person.
    assert!(matches!(demo.board.caller(Some("made-up")), Err(BoardError::NotAllowed(_))));
    // The Chief does not finish a worker's task for it.
    assert!(demo.board.task_finish(&demo.chief, Some(task.id), "I say it is done").is_err());
}

#[test]
fn a_worker_holds_one_active_task_at_a_time_and_extra_tasks_line_up_and_a_task_is_given_out_once() {
    let demo = demo();
    let first = given(&demo);
    let second = demo.board.task_new(&demo.chief, &demo.project, "Second", "").unwrap();
    // It holds the first: the second lines up in FIFO order (`A2-01`).
    let (task, member) = demo.board.may_assign(&demo.chief, &demo.project, second.id, "w1").unwrap();
    let lined = demo.board.assigned(&demo.chief, &task, &member).unwrap();
    assert_eq!(lined.state, TaskState::Lined);
    let held: Vec<i64> = demo.board.ledger().open_tasks_of(member.id).unwrap().iter().map(|t| t.id).collect();
    assert_eq!(held, [first.id]);
    // Accepting the first automatically dispatches the second.
    let on_first = demo.board.caller(Some(&format!("pass-w1/{}", first.id))).unwrap();
    assert_eq!(demo.board.task_finish(&on_first, None, "did the first").unwrap().id, first.id);
    demo.board.accepted(demo.board.may_accept(&demo.chief, &demo.project, first.id).unwrap().id).unwrap();
    assert_eq!(demo.board.reread(second.id).unwrap().state, TaskState::Queued);
    let again = demo.board.may_assign(&demo.chief, &demo.project, first.id, "w1");
    assert!(matches!(again, Err(BoardError::Refused(_))));
    let to_chief = demo.board.may_assign(&demo.chief, &demo.project, second.id, "chief");
    assert!(matches!(to_chief, Err(BoardError::Refused(_))));
}

#[test]
fn a_terminal_of_a_task_calls_as_that_task_and_only_while_its_member_holds_it() {
    let demo = demo();
    let first = given(&demo);
    let second = seed_upgraded_second_open_task(&demo);
    let w1 = member_of(&demo.worker).id;
    // A task's terminal is handed its member's pass and the task's number: its calls are
    // that task's.
    let Caller::Member(on_second) = demo.board.caller(Some(&format!("pass-w1/{}", second.id))).unwrap() else {
        panic!("a team member")
    };
    assert_eq!((on_second.id, on_second.scope), (w1, Some(second.id)));
    assert_eq!(demo.board.held_task(&on_second).unwrap().map(|t| t.id), Some(second.id));
    // A call that names no terminal is the member's oldest task's.
    assert_eq!(demo.board.held_task(member_of(&demo.worker)).unwrap().map(|t| t.id), Some(first.id));
    assert_eq!(demo.board.task_of(&on_second).unwrap().id, second.id);
    // Another's task, a task it no longer holds, a task that is not there: refused, and so is
    // a task's number on the Chief's pass, whose terminal is its own.
    let other = demo.board.task_new(&demo.chief, &demo.project, "Nobody's", "").unwrap();
    for pass in [format!("pass-w1/{}", other.id), "pass-w1/99".to_owned(), format!("pass-chief/{}", first.id)] {
        match demo.board.caller(Some(&pass)) {
            Err(BoardError::Refused(why)) => {
                assert!(why.contains("is not this team member's open task"), "{pass}: {why}")
            }
            other => panic!("{pass}: {other:?}"),
        }
    }
    assert!(matches!(demo.board.caller(Some("pass-w1/two")), Err(BoardError::NotAllowed(_))));
    assert!(matches!(demo.board.caller(Some("nobody/1")), Err(BoardError::NotAllowed(_))));
    // Accepted, its terminal's calls are refused; the other terminal goes on.
    let on_first = demo.board.caller(Some(&format!("pass-w1/{}", first.id))).unwrap();
    demo.board.inbox(&on_first, &demo.project).unwrap();
    demo.board.task_finish(&on_first, None, "did the first").unwrap();
    demo.board.accepted(first.id).unwrap();
    let gone = demo.board.caller(Some(&format!("pass-w1/{}", first.id))).unwrap_err();
    assert!(
        gone.to_string()
            .contains(&format!("this terminal's task, {}, is not this team member's open task", task_label(first.id))),
        "{gone}"
    );
    assert!(demo.board.caller(Some(&format!("pass-w1/{}", second.id))).is_ok());
    // Now the oldest it holds, the second is what a call naming no terminal is about.
    assert_eq!(demo.board.held_task(member_of(&demo.worker)).unwrap().map(|t| t.id), Some(second.id));
}

#[test]
fn each_terminal_of_a_worker_reads_and_is_reminded_of_its_own_task_alone() {
    let demo = demo();
    let first = given(&demo);
    let second = seed_upgraded_second_open_task(&demo);
    let w1 = member_of(&demo.worker).id;
    let on = |task: &Task| demo.board.caller(Some(&format!("pass-w1/{}", task.id))).unwrap();
    // With two open tasks, omitting `--task` is refused as ambiguous (`ARCH-19`).
    let ambiguous = demo.board.say(&Caller::Person, &demo.project, "w1", "Use tabs.").unwrap_err();
    assert!(ambiguous.to_string().contains("name the task you are writing about"), "{ambiguous}");
    // Naming the task routes the note directly to that task's terminal.
    demo.board.say_about(&Caller::Person, &demo.project, "w1", "Use tabs.", Some(first.id)).unwrap();
    assert_eq!(demo.board.waiting_for(w1, Some(first.id)).unwrap(), 2);
    assert_eq!(demo.board.waiting_for(w1, Some(second.id)).unwrap(), 1);
    // Each terminal reads its own task, one message at a time.
    let read = demo.board.inbox(&on(&second), &demo.project).unwrap();
    assert_eq!((read[0].kind, read[0].task_id), (MessageKind::Task, Some(second.id)));
    assert!(demo.board.inbox(&on(&second), &demo.project).unwrap().is_empty());
    assert_eq!(demo.board.inbox(&on(&first), &demo.project).unwrap()[0].task_id, Some(first.id));
    assert_eq!(demo.board.inbox(&on(&first), &demo.project).unwrap()[0].body, "Use tabs.");
    // A question from the second's terminal is about the second; its answer comes back there.
    let asked = demo.board.ask(&on(&second), None, "Which file?").unwrap();
    assert_eq!(asked.task_id, Some(second.id));
    demo.board.answer(&demo.chief, &demo.project, asked.id, "hello.txt").unwrap();
    assert_eq!(demo.board.next_unread(w1, Some(first.id)).unwrap(), None);
    assert!(demo.board.next_unread(w1, Some(second.id)).unwrap().is_some());
    demo.board.inbox(&on(&second), &demo.project).unwrap();
    // The second's turn ends with nothing reported: the second is nudged, in its terminal,
    // and the first is not.
    assert!(demo.board.turn_end_counts(w1, Some(second.id)).unwrap());
    assert!(demo.board.turn_ended(w1, Some(second.id)).unwrap());
    let nudge = demo.board.next_unread(w1, Some(second.id)).unwrap().unwrap();
    assert_eq!(demo.board.ledger().message(nudge).unwrap().unwrap().task_id, Some(second.id));
    assert!(!demo.board.reread(first.id).unwrap().nudged);
    assert_eq!(demo.board.next_unread(w1, Some(first.id)).unwrap(), None);
    // A terminal that is gone in the middle of its task is the person's to start: said of
    // that task, and of no other.
    demo.board.inbox(&on(&second), &demo.project).unwrap();
    let member = member_of(&demo.worker);
    assert_eq!(
        demo.board.under_way_with_nothing_to_read(member, Some(second.id)).unwrap().map(|t| t.id),
        Some(second.id)
    );
    assert!(demo.board.started_again(w1, Some(second.id)).unwrap());
    assert_eq!(demo.board.next_unread(w1, Some(first.id)).unwrap(), None);

    // The first reported and accepted: a question about it answered after that is refused,
    // though its worker holds the second still.
    let about_first = demo.board.ask(&on(&first), None, "A README too?").unwrap();
    demo.board.task_finish(&on(&first), None, "done").unwrap();
    demo.board.accepted(first.id).unwrap();
    match demo.board.answer(&demo.chief, &demo.project, about_first.id, "Yes.") {
        Err(BoardError::Refused(why)) => {
            assert!(why.contains(&format!("{}, which is finished", task_label(first.id))), "{why}")
        }
        other => panic!("{other:?}"),
    }
    // What is about no open task waits in the oldest one's terminal: the second's now.
    demo.board.say(&demo.chief, &demo.project, "w1", "One more thing.").unwrap();
    assert_eq!(demo.board.waiting_for(w1, Some(second.id)).unwrap(), 2);
}

#[test]
fn a_worker_started_again_in_the_middle_of_its_task_is_written_one_line_and_only_then() {
    let demo = demo();
    let task = given(&demo);
    let worker_id = member_of(&demo.worker).id;
    // The task itself still waits to be read: that is what a new terminal is told of.
    assert!(!demo.board.started_again(worker_id, None).unwrap());
    // Read, the task is under way and nothing waits: a line is written, once.
    demo.board.inbox(&demo.worker, &demo.project).unwrap();
    assert!(demo.board.started_again(worker_id, None).unwrap());
    assert!(!demo.board.started_again(worker_id, None).unwrap(), "a second line beside an unread one");
    let line = demo.board.inbox(&demo.worker, &demo.project).unwrap();
    assert_eq!(line.len(), 1);
    assert_eq!((line[0].kind, line[0].from), (MessageKind::Nudge, Party::Board));
    assert_eq!(line[0].task_id, Some(task.id));
    assert!(line[0].body.contains("terminal restarted while T-1 was in progress"), "{}", line[0].body);
    // A task that is reported is not under way; nor is a Chief ever written the line.
    demo.board.task_finish(&demo.worker, None, "done").unwrap();
    assert!(!demo.board.started_again(worker_id, None).unwrap());
    assert!(!demo.board.started_again(member_of(&demo.chief).id, None).unwrap());
}

#[test]
fn a_turn_that_ends_without_the_task_finished_is_nudged_once() {
    let demo = demo();
    let task = given(&demo);
    let worker = member_of(&demo.worker).id;

    // Not read yet: the task itself is still waiting to be read, so no nudge.
    assert!(!demo.board.turn_ended(worker, None).unwrap());

    demo.board.inbox(&demo.worker, &demo.project).unwrap();
    assert!(demo.board.turn_ended(worker, None).unwrap());
    let nudge = demo.board.inbox(&demo.worker, &demo.project).unwrap();
    assert_eq!(nudge.len(), 1);
    assert_eq!(nudge[0].kind, MessageKind::Nudge);
    assert_eq!(nudge[0].from, Party::Board);
    // What is wrong is stored; how to finish is said on read, in the worker's channel.
    assert!(nudge[0].body.contains("finish T-1 with your result") && !nudge[0].body.contains("cf4 "));

    // Once is enough for the worker: silent again, it is the Chief who is told, and the
    // worker is written nothing more.
    assert!(demo.board.turn_ended(worker, None).unwrap());
    assert!(demo.board.inbox(&demo.worker, &demo.project).unwrap().is_empty());
    assert_eq!(demo.board.inbox(&demo.chief, &demo.project).unwrap().len(), 1);
    assert!(!demo.board.turn_ended(worker, None).unwrap());
    // The Chief's turns ending are nobody's business.
    assert!(!demo.board.turn_ended(member_of(&demo.chief).id, None).unwrap());

    // Sent back with a note, the member may be nudged once more for the new round.
    demo.board.task_finish(&demo.worker, None, "done").unwrap();
    assert!(!demo.board.turn_ended(worker, None).unwrap());
    demo.board.rework(&demo.chief, &demo.project, task.id, "also say bye").unwrap();
    let back = demo.board.inbox(&demo.worker, &demo.project).unwrap();
    assert_eq!(back[0].body, "T-1 needs more work: also say bye");
    assert_eq!(demo.board.reread(task.id).unwrap().state, TaskState::Working);
    assert!(demo.board.turn_ended(worker, None).unwrap());
}

#[test]
fn a_question_makes_the_task_wait_until_its_answer_is_read() {
    let demo = demo();
    let task = given(&demo);
    let worker = member_of(&demo.worker).id;
    demo.board.inbox(&demo.worker, &demo.project).unwrap();

    let question = demo.board.ask(&demo.worker, None, "Which greeting?").unwrap();
    assert_eq!(question.to, Party::Member(member_of(&demo.chief).id));
    assert_eq!(demo.board.reread(task.id).unwrap().state, TaskState::Waiting);
    // A member that waits for an answer is not nudged.
    assert!(!demo.board.turn_ended(worker, None).unwrap());

    // Only who was asked, or the person, answers.
    assert!(matches!(
        demo.board.answer(&demo.worker, &demo.project, question.id, "hi"),
        Err(BoardError::NotAllowed(_))
    ));
    let answer = demo.board.answer(&demo.chief, &demo.project, question.id, "Use hi.").unwrap();
    assert_eq!(answer.to, Party::Member(worker));
    assert_eq!(answer.reply_to, Some(question.id));
    assert_eq!(demo.board.reread(task.id).unwrap().state, TaskState::Waiting);

    let read = demo.board.inbox(&demo.worker, &demo.project).unwrap();
    assert_eq!(read[0].kind, MessageKind::Answer);
    assert_eq!(demo.board.reread(task.id).unwrap().state, TaskState::Working);

    // The Chief's own question goes to the person.
    let up = demo.board.ask(&demo.chief, None, "Ship it?").unwrap();
    assert_eq!(up.to, Party::Person);
    let mine = demo.board.inbox(&Caller::Person, &demo.project).unwrap();
    assert_eq!(mine.len(), 1);
    demo.board.answer(&Caller::Person, &demo.project, up.id, "Yes.").unwrap();
}

#[test]
fn a_member_reading_its_task_for_the_first_time_is_told_nothing_beside_it() {
    let demo = demo();
    given(&demo);
    let read = demo.board.inbox(&demo.worker, &demo.project).unwrap();
    // The task itself is in what it reads.
    assert_eq!(demo.board.standing_task(member_of(&demo.worker), &read, text::Channel::Cli).unwrap(), None);
}

#[test]
fn a_member_started_again_in_the_middle_of_its_task_is_told_the_task() {
    let demo = demo();
    given(&demo);
    demo.board.inbox(&demo.worker, &demo.project).unwrap();
    // A new pane: its first read holds nothing, and it remembers nothing.
    let read = demo.board.inbox(&demo.worker, &demo.project).unwrap();
    assert!(read.is_empty());
    let standing = demo.board.standing_task(member_of(&demo.worker), &read, text::Channel::Cli).unwrap().unwrap();
    assert!(standing.contains("You hold T-1: Say hi"), "{standing}");
    assert!(standing.contains("Write hi into hello.txt."), "{standing}");
    assert!(standing.contains("cf4 task finish"), "{standing}");
}

#[test]
fn a_member_started_again_after_its_task_was_sent_back_is_told_the_task_with_the_note() {
    let demo = demo();
    let task = given(&demo);
    demo.board.inbox(&demo.worker, &demo.project).unwrap();
    demo.board.task_finish(&demo.worker, None, "done").unwrap();
    demo.board.rework(&demo.chief, &demo.project, task.id, "Make it louder.").unwrap();
    demo.board.inbox(&demo.worker, &demo.project).unwrap();
    demo.board.task_finish(&demo.worker, None, "louder").unwrap();
    // Its harness is gone. The task is sent back a second time.
    demo.board.rework(&demo.chief, &demo.project, task.id, "And add a full stop.").unwrap();

    // The new pane reads the second note. A note is not the task: it is told the task
    // as it stands, and what it was told to change before, each once.
    let read = demo.board.inbox(&demo.worker, &demo.project).unwrap();
    assert_eq!(read.len(), 1);
    assert!(read[0].body.contains("And add a full stop."));
    let standing = demo.board.standing_task(member_of(&demo.worker), &read, text::Channel::Cli).unwrap().unwrap();
    assert!(standing.contains("You hold T-1: Say hi"), "{standing}");
    assert!(standing.contains("Write hi into hello.txt."), "{standing}");
    assert!(standing.contains("Make it louder."), "{standing}");
    assert!(!standing.contains("And add a full stop."), "what it reads now is not said twice:\n{standing}");
    assert!(standing.contains("cf4 task finish"), "{standing}");
}

#[test]
fn a_member_started_again_after_it_reported_is_told_what_it_reported() {
    let demo = demo();
    given(&demo);
    demo.board.inbox(&demo.worker, &demo.project).unwrap();
    demo.board.task_finish(&demo.worker, None, "hello.txt says hi").unwrap();
    // Its harness is gone, and the Chief asks it something about the work.
    demo.board.say(&demo.chief, &demo.project, "w1", "Which file did you change?").unwrap();
    let read = demo.board.inbox(&demo.worker, &demo.project).unwrap();
    assert_eq!(read.len(), 1);
    let standing = demo.board.standing_task(member_of(&demo.worker), &read, text::Channel::Cli).unwrap().unwrap();
    assert!(standing.contains("You hold T-1: Say hi"), "{standing}");
    assert!(standing.contains("hello.txt says hi"), "{standing}");
    // It is not told to do the work again.
    assert!(!standing.contains("cf4 task finish"), "{standing}");
}

#[test]
fn a_member_that_holds_no_task_is_told_of_none() {
    let demo = demo();
    assert_eq!(demo.board.standing_task(member_of(&demo.worker), &[], text::Channel::Cli).unwrap(), None);
    assert_eq!(demo.board.standing_task(member_of(&demo.chief), &[], text::Channel::Cli).unwrap(), None);
}

#[test]
fn a_task_scoped_terminal_cannot_finish_or_ask_about_a_sibling_task_and_revoked_grants_are_rejected() {
    let demo = demo();
    let t1 = demo.board.task_new_given(&demo.chief, &demo.project, "First", "One.", "w1").unwrap();
    let t2 = seed_upgraded_second_open_task(&demo);
    let worker_id = member_of(&demo.worker).id;

    // Issue revocable per-run grants bound to T-1 and T-2.
    demo.board.ledger().run_grant_issue("rg-t1", worker_id, Some(t1.id), 1, 100).unwrap();
    demo.board.ledger().run_grant_issue("rg-t2", worker_id, Some(t2.id), 2, 100).unwrap();

    let caller_t1 = demo.board.caller(Some("rg-t1")).unwrap();
    let caller_t2 = demo.board.caller(Some("rg-t2")).unwrap();

    // T-1's terminal naming T-2 explicitly must be refused on both task_finish and ask.
    let err_finish = demo.board.task_finish(&caller_t1, Some(t2.id), "hijacked").unwrap_err();
    assert!(err_finish.to_string().contains("scoped to T-1"), "{err_finish}");
    let err_ask = demo.board.ask(&caller_t1, Some(t2.id), "stalling sibling?").unwrap_err();
    assert!(err_ask.to_string().contains("scoped to T-1"), "{err_ask}");
    assert_eq!(demo.board.ledger().task(t2.id).unwrap().unwrap().state, TaskState::Queued);

    // T-1's terminal finishing its own task succeeds.
    let done1 = demo.board.task_finish(&caller_t1, Some(t1.id), "finished T-1").unwrap();
    assert_eq!(done1.state, TaskState::Done);

    // Revoking T-2's grant immediately rejects delayed calls from the replaced terminal.
    demo.board.ledger().run_grant_revoke_for(worker_id, Some(t2.id), 200).unwrap();
    let revoked = demo.board.caller(Some("rg-t2")).unwrap_err();
    assert!(revoked.to_string().contains("revoked"), "{revoked}");
    let _ = caller_t2;
    assert_eq!(demo.board.ledger().task(t2.id).unwrap().unwrap().state, TaskState::Queued);
}

#[test]
fn a2_04_accept_cancel_and_failover_archive_conversations_and_task_new_after_serializes() {
    let demo = demo();
    let you = Caller::Person;
    let w1 = member_of(&demo.worker).id;
    let t1 = given(&demo);
    demo.board.ledger().conversation_set(w1, Some(t1.id), "codex", "sess-t1", 100).unwrap();

    // `--after T-1` while T-1 is still in progress: auto-adds T-1 to `needs` and lines up on w1.
    let t2 = demo
        .board
        .task_new_after(&demo.chief, &demo.project, "Follow-up 1", "Continue", t1.id, None, &[], None)
        .unwrap();
    assert_eq!(t2.state, TaskState::Lined);
    assert_eq!(t2.assignee, Some(w1));
    assert_eq!(t2.continue_from_task_id, Some(t1.id));
    assert_eq!(demo.board.ledger().task_dependencies_of(t2.id).unwrap(), vec![t1.id]);

    // A second `--after T-1` also adds unfinished T-2 to `needs` so follow-ups serialize cleanly!
    let t3 = demo
        .board
        .task_new_after(&demo.chief, &demo.project, "Follow-up 2", "Continue again", t1.id, None, &[], None)
        .unwrap();
    assert_eq!(t3.state, TaskState::Lined);
    assert_eq!(demo.board.ledger().task_dependencies_of(t3.id).unwrap(), vec![t1.id, t2.id]);

    // Accepting T-1 archives its conversation under `task_id = t1.id` and dispatches T-2!
    demo.board.task_finish(&demo.worker, Some(t1.id), "part 1").unwrap();
    demo.board.accepted(demo.board.may_accept(&demo.chief, &demo.project, t1.id).unwrap().id).unwrap();
    assert_eq!(demo.board.ledger().conversation_of(w1, Some(t1.id)).unwrap(), None);
    assert_eq!(
        demo.board.ledger().earlier_conversation_for_task(w1, t1.id, "codex").unwrap().as_deref(),
        Some("sess-t1")
    );
    assert_eq!(demo.board.reread(t2.id).unwrap().state, TaskState::Queued);
    assert_eq!(demo.board.reread(t3.id).unwrap().state, TaskState::Lined);

    // Cancelling T-2 archives its conversation too and refuses `--after T-2` afterwards!
    demo.board.ledger().conversation_set(w1, Some(t2.id), "codex", "sess-t2", 200).unwrap();
    demo.board.task_cancel(&demo.chief, &demo.project, t2.id, Some("stop")).unwrap();
    assert_eq!(
        demo.board.ledger().earlier_conversation_for_task(w1, t2.id, "codex").unwrap().as_deref(),
        Some("sess-t2")
    );
    let cancelled_err =
        demo.board.task_new_after(&demo.chief, &demo.project, "Bad", "No", t2.id, None, &[], None).unwrap_err();
    assert!(cancelled_err.to_string().contains("cancelled"), "{cancelled_err}");

    // Wrong role rejected cleanly.
    let role_err = demo
        .board
        .task_new_after(&demo.chief, &demo.project, "Wrong role", "No", t1.id, Some(MemberRole::Reviewer), &[], None)
        .unwrap_err();
    assert!(role_err.to_string().contains("not a reviewer"), "{role_err}");

    // Failover archives outgoing member's conversation instead of deleting it!
    demo.board.task_cancel(&demo.chief, &demo.project, t3.id, Some("clear")).unwrap();
    let runs = Runs { harness: "pi", model: None, effort: None, model_name: None, args: &[] };
    demo.board.member_backup(&you, &demo.project, "w1", Some("w1-bak"), &runs, "p-bak").unwrap();
    let t4 = demo
        .board
        .task_new_routed(&demo.chief, &demo.project, "Failover", "Do", MemberRole::Worker, Tier::Standard)
        .unwrap();
    demo.board.ledger().conversation_set(w1, Some(t4.id), "pi", "sess-t4", 300).unwrap();
    let moved = demo.board.moved_to_backup(w1, t4.id, "quota").unwrap();
    assert!(moved.is_some());
    assert_eq!(demo.board.ledger().earlier_conversation_for_task(w1, t4.id, "pi").unwrap().as_deref(), Some("sess-t4"));
}

#[test]
fn task_delete_removes_single_terminal_task_and_preserves_history() {
    let demo = demo();
    let you = Caller::Person;
    let w1 = member_of(&demo.worker).id;

    let t1 = given(&demo);
    demo.board.ledger().conversation_set(w1, Some(t1.id), "codex", "sess-del-1", 100).unwrap();
    let asked = demo.board.ask(&demo.worker, Some(t1.id), "Keep me?").unwrap();

    // Non-person callers are refused.
    assert!(matches!(demo.board.task_delete(&demo.chief, &demo.project, t1.id), Err(BoardError::NotAllowed(_))));
    assert!(matches!(demo.board.task_delete(&demo.worker, &demo.project, t1.id), Err(BoardError::NotAllowed(_))));
    assert!(matches!(demo.board.tasks_delete_finished(&demo.chief, &demo.project), Err(BoardError::NotAllowed(_))));

    // Active/unfinished task cannot be deleted until finished or cancelled.
    assert!(matches!(demo.board.task_delete(&you, &demo.project, t1.id), Err(BoardError::Refused(_))));

    demo.board.task_finish(&demo.worker, Some(t1.id), "all done").unwrap();
    assert!(matches!(demo.board.task_delete(&you, &demo.project, t1.id), Err(BoardError::Refused(_))));

    demo.board.accepted(demo.board.may_accept(&demo.chief, &demo.project, t1.id).unwrap().id).unwrap();
    let deleted = demo.board.task_delete(&you, &demo.project, t1.id).unwrap();
    assert_eq!(deleted, format!("T-{}", t1.id));
    assert!(demo.board.ledger().tasks(demo.project.id).unwrap().is_empty());

    // Message log and archived conversation survive with `task_id` detached to `None`.
    let msgs = demo.board.ledger().messages_of(demo.project.id).unwrap();
    let preserved = msgs.iter().find(|m| m.id == asked.id).expect("message must survive task delete");
    assert_eq!(preserved.task_id, None);
    let archived = demo.board.ledger().earlier_conversations(w1).unwrap();
    assert!(archived.iter().any(|c| c.name.as_deref() == Some("sess-del-1") && c.task_id.is_none()), "{archived:?}");
}

#[test]
fn tasks_delete_finished_clears_terminal_states_and_keeps_referenced_ones() {
    let l = leads(true);
    let you = Caller::Person;
    let w1 = member_of(&l.w1).id;

    // Checked lead feature (a) + its finished worker subtask — both deletable.
    let feat = l.feature_built_by("A", &l.w1);
    l.board.task_finish(&l.lead, None, "verified").unwrap();
    l.board.task_check(l.chief(), &l.project, feat.id, "checked").unwrap();

    // Plain cancelled task — deletable.
    let cancelled_free = l.board.task_new(l.chief(), &l.project, "Drop me", "Unused").unwrap();
    l.board.task_cancel(l.chief(), &l.project, cancelled_free.id, Some("no longer needed")).unwrap();

    // Cancelled prerequisite needed by an unfinished task — MUST be kept so waiting task stays blocked.
    let cancelled_needed = l.board.task_new(l.chief(), &l.project, "Cancelled dep", "Dep").unwrap();
    let blocked = l
        .board
        .task_new_with_needs(l.chief(), &l.project, "Blocked", "Needs dep", &[cancelled_needed.id], None)
        .unwrap();
    l.board.task_cancel(l.chief(), &l.project, cancelled_needed.id, Some("halted")).unwrap();

    // Finished prerequisite needed by an unfinished task — safe to delete (already satisfied).
    let finished_dep = l.board.task_new_given(l.chief(), &l.project, "Done dep", "Do", "w1").unwrap();
    l.board.task_finish(&l.w1, Some(finished_dep.id), "done").unwrap();
    l.board.accepted(l.board.may_accept(l.chief(), &l.project, finished_dep.id).unwrap().id).unwrap();
    let after_done_dep = l
        .board
        .task_new_with_needs(l.chief(), &l.project, "Ready", "Needs done dep", &[finished_dep.id], None)
        .unwrap();

    // Finished task pending `--after` continuation by an unstarted task — MUST be kept.
    let finished_cont = l.board.task_new_given(l.chief(), &l.project, "Cont source", "Part 1", "w1").unwrap();
    l.board.ledger().conversation_set(w1, Some(finished_cont.id), "codex", "sess-cont", 500).unwrap();
    l.board.task_finish(&l.w1, Some(finished_cont.id), "part 1").unwrap();
    l.board.accepted(l.board.may_accept(l.chief(), &l.project, finished_cont.id).unwrap().id).unwrap();
    let continuer = l
        .board
        .task_new_after(l.chief(), &l.project, "Cont follow-up", "Part 2", finished_cont.id, None, &[], None)
        .unwrap();

    // Individual deletes on the two kept tasks are refused with the keep reason.
    let err_dep = l.board.task_delete(&you, &l.project, cancelled_needed.id).unwrap_err();
    assert!(err_dep.to_string().contains(&format!("needed by unfinished T-{}", blocked.id)), "{err_dep}");
    let err_cont = l.board.task_delete(&you, &l.project, finished_cont.id).unwrap_err();
    assert!(err_cont.to_string().contains(&format!("pending continuation by T-{}", continuer.id)), "{err_cont}");

    // Bulk delete clears all deletable terminal tasks and keeps the two referenced ones + all unfinished tasks.
    let (deleted, kept) = l.board.tasks_delete_finished(&you, &l.project).unwrap();
    assert!(deleted.contains(&feat.id), "{deleted:?}");
    assert!(deleted.contains(&cancelled_free.id), "{deleted:?}");
    assert!(deleted.contains(&finished_dep.id), "{deleted:?}");
    assert!(!deleted.contains(&cancelled_needed.id), "{deleted:?}");
    assert!(!deleted.contains(&finished_cont.id), "{deleted:?}");

    assert_eq!(kept.len(), 2, "{kept:?}");
    assert!(kept
        .iter()
        .any(|k| k.id == format!("T-{}", cancelled_needed.id)
            && k.why == format!("needed by unfinished T-{}", blocked.id)));
    assert!(kept
        .iter()
        .any(|k| k.id == format!("T-{}", finished_cont.id)
            && k.why == format!("pending continuation by T-{}", continuer.id)));

    let remaining: Vec<i64> = l.board.ledger().tasks(l.project.id).unwrap().into_iter().map(|t| t.id).collect();
    for id in [cancelled_needed.id, blocked.id, after_done_dep.id, finished_cont.id, continuer.id] {
        assert!(remaining.contains(&id), "expected T-{id} in {remaining:?}");
    }
    assert_eq!(remaining.len(), 5, "{remaining:?}");
}

/// A finished task stays on the board while a task continuing it (`--after`) is unfinished, under
/// way or done as much as not started: the continuation, if sent back, still finds the task whose
/// conversation it took up. Once the continuation is finished, the earlier task can go.
#[test]
fn a_finished_task_stays_while_its_continuation_is_unfinished_even_under_way() {
    let demo = demo();
    let you = Caller::Person;
    let t1 = given(&demo);
    demo.board.task_finish(&demo.worker, Some(t1.id), "part 1").unwrap();
    demo.board.accepted(demo.board.may_accept(&demo.chief, &demo.project, t1.id).unwrap().id).unwrap();
    let t2 =
        demo.board.task_new_after(&demo.chief, &demo.project, "Part 2", "Continue", t1.id, None, &[], None).unwrap();
    demo.board.inbox(&demo.worker, &demo.project).unwrap();
    assert_eq!(demo.board.reread(t2.id).unwrap().state, TaskState::Working);
    let kept_for = format!("pending continuation by T-{}", t2.id);

    let refused = demo.board.task_delete(&you, &demo.project, t1.id).unwrap_err();
    assert!(refused.to_string().contains(&kept_for), "{refused}");
    let (deleted, kept) = demo.board.tasks_delete_finished(&you, &demo.project).unwrap();
    assert!(deleted.is_empty(), "{deleted:?}");
    assert!(kept.iter().any(|k| k.id == format!("T-{}", t1.id) && k.why == kept_for), "{kept:?}");

    // Done, and not yet accepted: still unfinished.
    demo.board.task_finish(&demo.worker, Some(t2.id), "part 2").unwrap();
    let refused = demo.board.task_delete(&you, &demo.project, t1.id).unwrap_err();
    assert!(refused.to_string().contains(&kept_for), "{refused}");

    demo.board.accepted(demo.board.may_accept(&demo.chief, &demo.project, t2.id).unwrap().id).unwrap();
    assert_eq!(demo.board.task_delete(&you, &demo.project, t1.id).unwrap(), format!("T-{}", t1.id));
}

/// `A11-07`: a finish takes what else waits on the task with it (a board's nudge): nothing
/// stays unread on a member that is done; and a task deleted reads what waited on it, so it
/// never comes back as a message of no task.
#[test]
fn a11_07_a_finish_and_a_delete_leave_nothing_unread_of_the_task() {
    let demo = demo();
    let task = given(&demo);
    let worker = member_of(&demo.worker).id;
    demo.board.inbox(&demo.worker, &demo.project).unwrap();
    assert!(demo.board.turn_ended(worker, None).unwrap(), "nudged");
    assert_eq!(demo.board.ledger().unread_for_member(worker).unwrap().len(), 1);
    demo.board.task_finish(&demo.worker, None, "done").unwrap();
    assert!(demo.board.ledger().unread_for_member(worker).unwrap().is_empty());

    // The Chief never read the result; the task is accepted and deleted.
    demo.board.accepted(task.id).unwrap();
    let chief = member_of(&demo.chief).id;
    assert!(demo.board.ledger().unread_for_member(chief).unwrap().iter().any(|m| m.task_id == Some(task.id)));
    demo.board.task_delete(&Caller::Person, &demo.project, task.id).unwrap();
    let left: Vec<(MessageKind, Option<i64>)> =
        demo.board.ledger().unread_for_member(chief).unwrap().iter().map(|m| (m.kind, m.task_id)).collect();
    assert!(left.iter().all(|(_, task_id)| task_id.is_some()), "{left:?}");
}

/// `#4`: `--after` a task still waiting in line for a slot: the continuation waits, nobody's,
/// chains (`T-1 → T-2 → T-3`) before T-1 starts, and on each accept follows whoever ran the task
/// it continues. A backlog task, a lead's feature in line, or a role the slot is not, is refused.
#[test]
fn an_after_on_a_task_in_line_for_a_slot_waits_nobodys_then_follows_whoever_ran_it() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let chief = board.caller(Some("p-chief")).unwrap();
    let w1_caller = board.caller(Some("p-w1")).unwrap();
    let w1 = member_of(&w1_caller).id;
    let routed = |title: &str| board.task_new_routed(&lead, &project, title, "", MemberRole::Worker, Tier::Standard);
    let t0 = routed("Busy").unwrap();
    let t1 = routed("Part 1").unwrap();
    assert_eq!((t1.state, t1.assignee), (TaskState::Lined, None));

    let t2 = board.task_new_after(&lead, &project, "Part 2", "", t1.id, None, &[], None).unwrap();
    assert_eq!((t2.state, t2.assignee, t2.route), (TaskState::Lined, None, None));
    assert_eq!(t2.continue_from_task_id, Some(t1.id));
    assert_eq!(board.ledger().task_dependencies_of(t2.id).unwrap(), vec![t1.id]);
    let t3 = board.task_new_after(&lead, &project, "Part 3", "", t2.id, Some(MemberRole::Worker), &[], None).unwrap();
    assert_eq!((t3.state, t3.assignee, t3.continue_from_task_id), (TaskState::Lined, None, Some(t2.id)));
    assert_eq!(board.ledger().task_dependencies_of(t3.id).unwrap(), vec![t2.id]);
    let shown = board.task_view(&t2).unwrap();
    assert_eq!((shown.assignee, shown.continue_from), (None, Some(task_label(t1.id))));

    // Refused: a role its slot is not, a backlog task, a lead's feature waiting in line.
    let wrong =
        board.task_new_after(&lead, &project, "No", "", t1.id, Some(MemberRole::Reviewer), &[], None).unwrap_err();
    assert!(wrong.to_string().contains("waits for the standard workers, not a reviewer"), "{wrong}");
    let backlog = board.task_new(&lead, &project, "Backlog", "").unwrap();
    let unheld = board.task_new_after(&lead, &project, "No", "", backlog.id, None, &[], None).unwrap_err();
    assert!(unheld.to_string().contains("has no team member assigned"), "{unheld}");
    let feature =
        board.task_new_routed_with_needs(&chief, &project, "F2", "", MemberRole::Lead, None, &[], None).unwrap();
    assert_eq!((feature.state, feature.assignee), (TaskState::Lined, None));
    let of_lead = board.task_new_after(&chief, &project, "No", "", feature.id, None, &[], None).unwrap_err();
    assert!(of_lead.to_string().contains("waits for the leads"), "{of_lead}");

    // T-1 runs on w1; on its accept T-2 follows w1, and T-3 waits on, nobody's, for T-2.
    board.task_finish(&w1_caller, Some(t0.id), "busy").unwrap();
    board.accepted(board.may_accept(&lead, &project, t0.id).unwrap().id).unwrap();
    assert_eq!(board.reread(t1.id).unwrap().assignee, Some(w1));
    assert_eq!(board.reread(t2.id).unwrap().assignee, None, "nobody's until T-1 is accepted");
    board.task_finish(&w1_caller, Some(t1.id), "part 1").unwrap();
    board.accepted(board.may_accept(&lead, &project, t1.id).unwrap().id).unwrap();
    let (t2, t3) = (board.reread(t2.id).unwrap(), board.reread(t3.id).unwrap());
    assert_eq!((t2.state, t2.assignee), (TaskState::Queued, Some(w1)));
    assert_eq!((t3.state, t3.assignee), (TaskState::Lined, None));
    board.task_finish(&w1_caller, Some(t2.id), "part 2").unwrap();
    board.accepted(board.may_accept(&lead, &project, t2.id).unwrap().id).unwrap();
    let t3 = board.reread(t3.id).unwrap();
    assert_eq!((t3.state, t3.assignee), (TaskState::Queued, Some(w1)));
}

/// `#4`: the same `--after` asked for again while the task it continues waits in line for a
/// slot (a retry) is refused, naming the one already in line; nothing new is made. Another
/// title or brief is another task.
#[test]
fn an_after_asked_again_on_a_task_in_line_for_a_slot_is_refused_and_makes_nothing() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let routed = |title: &str| board.task_new_routed(&lead, &project, title, "", MemberRole::Worker, Tier::Standard);
    let _busy = routed("Busy").unwrap();
    let t1 = routed("Part 1").unwrap();
    assert_eq!((t1.state, t1.assignee), (TaskState::Lined, None));
    let t2 = board.task_new_after(&lead, &project, "Part 2", "Continue", t1.id, None, &[], None).unwrap();
    assert_eq!((t2.state, t2.assignee), (TaskState::Lined, None));
    let count = || board.ledger().tasks(project.id).unwrap().len();
    let before = count();

    let again = board.task_new_after(&lead, &project, " Part 2 ", "Continue\n", t1.id, None, &[], None).unwrap_err();
    assert_eq!(
        again.to_string(),
        format!(
            "{} is this task, from you, with this title and brief (it waits in line behind {}). Nothing new was made",
            task_label(t2.id),
            task_label(t1.id)
        )
    );
    assert_eq!(count(), before, "nothing new was made");

    let other = board.task_new_after(&lead, &project, "Part 3", "Continue", t1.id, None, &[], None).unwrap();
    let other_brief = board.task_new_after(&lead, &project, "Part 2", "Continue more", t1.id, None, &[], None).unwrap();
    assert_eq!((other.continue_from_task_id, other_brief.continue_from_task_id), (Some(t1.id), Some(t1.id)));
    assert_eq!(count(), before + 2);
}

/// `#4`: a task moved to the backup while it ran is continued by the backup: the task after
/// it follows the backup on its accept, whose archived session it continues.
#[test]
fn an_after_follows_the_backup_its_task_moved_to_before_it_was_accepted() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let backup = board.member_backup(&Caller::Person, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let w1_caller = board.caller(Some("p-w1")).unwrap();
    let w1 = member_of(&w1_caller).id;
    let routed = |title: &str| board.task_new_routed(&lead, &project, title, "", MemberRole::Worker, Tier::Standard);
    let t0 = routed("Busy").unwrap();
    let t1 = routed("Part 1").unwrap();
    let t2 = board.task_new_after(&lead, &project, "Part 2", "", t1.id, None, &[], None).unwrap();
    assert_eq!((t2.state, t2.assignee), (TaskState::Lined, None));

    board.task_finish(&w1_caller, Some(t0.id), "busy").unwrap();
    board.accepted(board.may_accept(&lead, &project, t0.id).unwrap().id).unwrap();
    assert_eq!(board.reread(t1.id).unwrap().assignee, Some(w1));
    board.moved_to_backup(w1, t1.id, "quota").unwrap().unwrap();
    assert_eq!(board.reread(t1.id).unwrap().assignee, Some(backup.id));
    let backup_caller = board.caller(Some("p-b1")).unwrap();
    board.task_finish(&backup_caller, Some(t1.id), "part 1").unwrap();
    board.accepted(board.may_accept(&lead, &project, t1.id).unwrap().id).unwrap();
    let t2 = board.reread(t2.id).unwrap();
    assert_eq!((t2.state, t2.assignee), (TaskState::Queued, Some(backup.id)));
}

/// `T-378`: a worker asks about T-1, which is cancelled and deleted, and the worker starts T-2.
/// The question, about no task now, is not answered into T-2's terminal: whoever answers is
/// refused and nothing is sent, whether the Chief or a lead was asked.
#[test]
fn an_answer_to_a_question_about_a_deleted_task_never_reaches_the_workers_next_task() {
    let you = Caller::Person;
    // Asked of the Chief.
    let demo = demo();
    let w1 = member_of(&demo.worker).id;
    let t1 = given(&demo);
    demo.board.inbox(&demo.worker, &demo.project).unwrap();
    let question = demo.board.ask(&demo.worker, Some(t1.id), "Which greeting?").unwrap();
    assert_eq!(question.to, Party::Member(member_of(&demo.chief).id));
    demo.board.task_cancel(&demo.chief, &demo.project, t1.id, None).unwrap();
    demo.board.task_delete(&you, &demo.project, t1.id).unwrap();
    let t2 = given(&demo);
    demo.board.inbox(&demo.worker, &demo.project).unwrap();
    assert_eq!(demo.board.reread(t2.id).unwrap().state, TaskState::Working);
    for by in [&demo.chief, &you] {
        let refused = demo.board.answer(by, &demo.project, question.id, "Hello").unwrap_err();
        assert!(matches!(refused, BoardError::Refused(_)) && refused.to_string().contains("deleted"), "{refused}");
    }
    let messages = demo.board.ledger().messages_of(demo.project.id).unwrap();
    assert!(!messages.iter().any(|m| m.reply_to == Some(question.id)), "{messages:?}");
    assert!(demo.board.ledger().unread_for_member(w1).unwrap().is_empty());
    assert_eq!(demo.board.reread(t2.id).unwrap().state, TaskState::Working);

    // Asked of a lead.
    let (board, project, [lead1, _lead2, w1, _w2, _w3]) = two_leads_three_workers();
    let chief = board.caller(Some("p-chief")).unwrap();
    let t1 = board.task_new_given(&lead1, &project, "First", "Do.", "w1").unwrap();
    board.inbox(&w1, &project).unwrap();
    let question = board.ask(&w1, Some(t1.id), "Which file?").unwrap();
    assert_eq!(question.to, Party::Member(member_of(&lead1).id));
    board.task_cancel(&chief, &project, t1.id, None).unwrap();
    board.task_delete(&you, &project, t1.id).unwrap();
    let t2 = board.task_new_given(&lead1, &project, "Second", "Do.", "w1").unwrap();
    board.inbox(&w1, &project).unwrap();
    assert_eq!(board.reread(t2.id).unwrap().state, TaskState::Working);
    let refused = board.answer(&lead1, &project, question.id, "main.rs").unwrap_err();
    assert!(matches!(refused, BoardError::Refused(_)) && refused.to_string().contains("deleted"), "{refused}");
    let messages = board.ledger().messages_of(project.id).unwrap();
    assert!(!messages.iter().any(|m| m.reply_to == Some(question.id)), "{messages:?}");
    assert!(board.ledger().unread_for_member(member_of(&w1).id).unwrap().is_empty());
}

/// `T-378`: a question answered once, and then its task cancelled and deleted, is closed with the
/// task too. Answered again after the worker started another task, the answer is refused and
/// never reaches the new task's terminal.
#[test]
fn a_second_answer_to_a_question_about_a_deleted_task_never_reaches_the_next_task() {
    let demo = demo();
    let t1 = given(&demo);
    demo.board.inbox(&demo.worker, &demo.project).unwrap();
    let question = demo.board.ask(&demo.worker, Some(t1.id), "Which database?").unwrap();
    let first = demo.board.answer(&demo.chief, &demo.project, question.id, "Postgres").unwrap();
    assert_eq!(demo.board.inbox(&demo.worker, &demo.project).unwrap()[0].id, first.id);
    demo.board.task_cancel(&demo.chief, &demo.project, t1.id, None).unwrap();
    demo.board.task_delete(&Caller::Person, &demo.project, t1.id).unwrap();
    assert!(demo.board.ledger().question_closed(question.id).unwrap());
    let t2 = given(&demo);
    let in_t2 = demo.board.caller(Some(&format!("pass-w1/{}", t2.id))).unwrap();
    assert_eq!(demo.board.inbox(&in_t2, &demo.project).unwrap()[0].task_id, Some(t2.id));

    let refused = demo.board.answer(&demo.chief, &demo.project, question.id, "SQLite, after all").unwrap_err();
    assert!(matches!(refused, BoardError::Refused(_)) && refused.to_string().contains("deleted"), "{refused}");
    assert!(demo.board.inbox(&in_t2, &demo.project).unwrap().is_empty());
    let answers = demo.board.ledger().messages_of(demo.project.id).unwrap();
    assert_eq!(answers.iter().filter(|m| m.reply_to == Some(question.id)).count(), 1);
}

/// `T-378`: the Chief reads a worker's question, and its turn is cut by a Switch after the task
/// the question is about was cancelled, or cancelled and deleted. The question is not brought
/// again: it stays read, and the hand-over does not give it as a brief that still needs its
/// attention. One about a task still under way is brought again, as before.
#[test]
fn a_cut_switch_brings_again_only_a_question_that_still_waits() {
    for end in ["cancelled", "deleted", "under way"] {
        let demo = demo();
        let chief = member_of(&demo.chief).id;
        let t1 = given(&demo);
        demo.board.inbox(&demo.worker, &demo.project).unwrap();
        let question = demo.board.ask(&demo.worker, Some(t1.id), "Which database?").unwrap();
        assert_eq!(demo.board.inbox(&demo.chief, &demo.project).unwrap()[0].id, question.id);
        if end != "under way" {
            demo.board.task_cancel(&demo.chief, &demo.project, t1.id, None).unwrap();
        }
        if end == "deleted" {
            demo.board.task_delete(&Caller::Person, &demo.project, t1.id).unwrap();
        }

        let handover = handover_after_a_switch(&demo.board, &demo.chief, Some(question.id));
        assert!(handover.contains("cut off in the middle of a turn"), "{end}: {handover}");
        let read = demo.board.ledger().message(question.id).unwrap().unwrap().read_at_ms;
        let brought = demo.board.ledger().unread_for_member(chief).unwrap().iter().any(|m| m.id == question.id);
        let quoted = handover.contains("still needs your attention") || handover.contains("brought it again");
        let waits = end == "under way";
        assert_eq!((read.is_none(), brought, quoted), (waits, waits, waits), "{end}: {handover}");
    }
}

/// `T-378`: a worker asks the Chief, then reports, and the Chief accepts the task before it read
/// the question: the question is read with the accept. The Chief is not brought it, nor told in
/// a hand-over that it waits; it is answered no more. A lead's question about its own feature is
/// read so once the lead finishes the feature.
#[test]
fn a_question_about_a_task_accepted_or_a_feature_finished_is_not_brought_to_the_chief() {
    let demo = demo();
    let chief = member_of(&demo.chief).id;
    let t1 = given(&demo);
    demo.board.inbox(&demo.worker, &demo.project).unwrap();
    let question = demo.board.ask(&demo.worker, Some(t1.id), "Which database?").unwrap();
    demo.board.task_finish(&demo.worker, Some(t1.id), "done without it").unwrap();
    demo.board.accepted(demo.board.may_accept(&demo.chief, &demo.project, t1.id).unwrap().id).unwrap();
    assert!(demo.board.ledger().message(question.id).unwrap().unwrap().read_at_ms.is_some());
    let waiting = demo.board.ledger().unread_for_member(chief).unwrap();
    assert!(!waiting.iter().any(|m| m.id == question.id), "{waiting:?}");

    let handover = handover_after_a_switch(&demo.board, &demo.chief, None);
    assert!(!handover.contains(&listed(&question)), "{handover}");
    let count = waiting.len();
    let said = format!("{count} message{} wait", if count == 1 { "" } else { "s" });
    assert!(handover.contains(&said), "{said:?} in {handover}");
    let mut brought = Vec::new();
    loop {
        let read = demo.board.inbox(&demo.chief, &demo.project).unwrap();
        if read.is_empty() {
            break;
        }
        brought.extend(read.into_iter().map(|m| m.id));
    }
    assert!(!brought.contains(&question.id), "{brought:?}");
    let refused = demo.board.answer(&demo.chief, &demo.project, question.id, "Postgres").unwrap_err();
    assert!(matches!(refused, BoardError::Refused(_)), "{refused}");

    // A lead's question about its feature, which it finishes before the Chief reads it.
    let l = leads(true);
    let feature = give_feature(&l.board, l.chief(), &l.project, &l.lead, "Feature", "Build it.");
    let asked = l.board.ask(&l.lead, Some(feature.id), "Which branch?").unwrap();
    l.board.task_finish(&l.lead, Some(feature.id), "built").unwrap();
    assert!(l.board.ledger().message(asked.id).unwrap().unwrap().read_at_ms.is_some());
    assert!(!l.unread_for(l.chief()).iter().any(|m| m.id == asked.id));
}

/// `T-378`: with no Chief, a worker's question goes to the person, who is shown it until they
/// answer it. Once its task is cancelled, it is shown once more, read as it is shown, and not
/// again: it is answered no more. One about a task under way stays until it is answered.
#[test]
fn the_person_is_shown_a_question_about_a_cancelled_task_once() {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let project = board.project_add(&you, "/work/alone", None).unwrap();
    let mut asked = Vec::new();
    for (name, title) in [("w1", "Gone"), ("w2", "Live")] {
        let pass = format!("pass-{name}");
        let tier = if name == "w1" { Tier::Standard } else { Tier::Complex };
        board.member_add_tiered(&you, &project, name, MemberRole::Worker, Some(tier), "pi", None, &[], &pass).unwrap();
        let worker = board.caller(Some(&pass)).unwrap();
        let task = board.task_new_given(&you, &project, title, "Do.", name).unwrap();
        board.inbox(&worker, &project).unwrap();
        let question = board.ask(&worker, Some(task.id), &format!("{title}: which file?")).unwrap();
        assert_eq!(question.to, Party::Person);
        asked.push((task.id, question.id));
    }
    let [(gone, about_gone), (_, about_live)] = asked[..] else { unreachable!() };
    board.task_cancel(&you, &project, gone, None).unwrap();
    assert!(matches!(board.question_dismiss(&you, &project, about_gone), Err(BoardError::Refused(_))));
    assert!(board.ledger().message(about_gone).unwrap().unwrap().read_at_ms.is_none());

    let shown = |read: &[Message], id: i64| read.iter().find(|m| m.id == id).map(|m| m.read_at_ms.is_some());
    let first = board.inbox(&you, &project).unwrap();
    assert_eq!((shown(&first, about_gone), shown(&first, about_live)), (Some(true), Some(false)), "{first:?}");
    let second = board.inbox(&you, &project).unwrap();
    assert_eq!((shown(&second, about_gone), shown(&second, about_live)), (None, Some(false)), "{second:?}");
    let refused = board.answer(&you, &project, about_gone, "main.rs").unwrap_err();
    assert!(matches!(refused, BoardError::Refused(_)), "{refused}");
    board.answer(&you, &project, about_live, "lib.rs").unwrap();
    let third = board.inbox(&you, &project).unwrap();
    assert_eq!(shown(&third, about_live), None, "{third:?}");
}

/// `T-378`: a lead holding no feature asks the Chief about no task; holding a feature since, it
/// asks about that feature too, and the feature waits. The Chief answers the first question: the
/// lead reads that answer, and the feature still waits for the answer to its own question. Read,
/// that one sets it to work again.
#[test]
fn an_answer_to_a_question_about_no_task_leaves_a_waiting_feature_waiting() {
    let l = leads(true);
    let about_nothing = l.board.ask(&l.lead, None, "Anything for me?").unwrap();
    assert_eq!(about_nothing.task_id, None);
    let feature = give_feature(&l.board, l.chief(), &l.project, &l.lead, "Feature", "Build it.");
    let about_feature = l.board.ask(&l.lead, Some(feature.id), "Which branch?").unwrap();
    assert_eq!(l.board.reread(feature.id).unwrap().state, TaskState::Waiting);

    let first = l.board.answer(l.chief(), &l.project, about_nothing.id, "Not yet.").unwrap();
    assert_eq!(first.task_id, None);
    let read = l.board.inbox(&l.lead, &l.project).unwrap();
    assert_eq!(read.iter().map(|m| m.id).collect::<Vec<_>>(), [first.id]);
    assert_eq!(l.board.reread(feature.id).unwrap().state, TaskState::Waiting);

    let second = l.board.answer(l.chief(), &l.project, about_feature.id, "main").unwrap();
    assert_eq!(l.board.inbox(&l.lead, &l.project).unwrap()[0].id, second.id);
    assert_eq!(l.board.reread(feature.id).unwrap().state, TaskState::Working);
}

/// `T-378`: a store written before questions were read as their task ended: a worker's question
/// to the Chief was left unread when the Chief accepted the task. It waits for no answer, so the
/// Chief is not brought it, and it is not counted among what waits for the Chief, in its
/// terminal or in a hand-over; what else waits is, as before.
#[test]
fn a_question_left_unread_on_a_task_accepted_before_t378_is_not_brought_nor_counted() {
    let demo = demo();
    let chief = member_of(&demo.chief).id;
    let t1 = given(&demo);
    demo.board.inbox(&demo.worker, &demo.project).unwrap();
    let question = demo.board.ask(&demo.worker, Some(t1.id), "Which database?").unwrap();
    demo.board.task_finish(&demo.worker, Some(t1.id), "done without it").unwrap();
    demo.board.accepted(demo.board.may_accept(&demo.chief, &demo.project, t1.id).unwrap().id).unwrap();
    demo.board.ledger().mark_unread(question.id).unwrap();
    let in_store = demo.board.ledger().unread_for_member(chief).unwrap();
    assert!(in_store.iter().any(|m| m.id == question.id), "{in_store:?}");
    let others = in_store.len() - 1;
    assert!(others > 0, "the worker's result waits too: {in_store:?}");

    assert_eq!(demo.board.waiting_for(chief, None).unwrap(), others);
    assert_ne!(demo.board.next_unread(chief, None).unwrap(), Some(question.id));
    let handover = handover_after_a_switch(&demo.board, &demo.chief, None);
    let said = format!("- {others} message{} wait", if others == 1 { "" } else { "s" });
    assert!(handover.contains(&said), "{said:?} in {handover}");
    let mut brought = Vec::new();
    loop {
        let read = demo.board.inbox(&demo.chief, &demo.project).unwrap();
        if read.is_empty() {
            break;
        }
        brought.extend(read.into_iter().map(|m| m.id));
    }
    assert!(!brought.contains(&question.id), "{brought:?}");
    assert_eq!(demo.board.waiting_for(chief, None).unwrap(), 0);
}
