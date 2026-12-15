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
    // Their history still reads them as about the task.
    assert_eq!(demo.board.ledger().history_message(asked.id).unwrap().unwrap().task_id, Some(t1.id));
    let archived = demo.board.ledger().history_earlier_conversations(w1).unwrap();
    assert!(
        archived.iter().any(|c| c.name.as_deref() == Some("sess-del-1") && c.task_id == Some(t1.id)),
        "{archived:?}"
    );
}

/// `m-3480`: a task deleted, alone or with every finished one, keeps its log as it was: the task
/// given, the worker's question, the Chief's approval (its text names no task) with the question
/// it answers, and the result, each still about the task, in the whole log and in the log by the
/// task, read whole or a message at a time. What was about it is over: nothing is brought again,
/// its question is closed, and a Counsel's draft about it still waits for the person, about no
/// task on the board. Another project's log by its id, and a sibling Counsel's message, stay out.
#[test]
fn a_deleted_task_keeps_its_log_alone_or_with_every_finished_one() {
    for with_every_finished in [false, true] {
        let demo = demo();
        let you = Caller::Person;
        let ledger = demo.board.ledger();
        let other = demo.board.project_add(&you, "/work/other", None).unwrap();
        demo.board.member_add(&you, &demo.project, "c1", MemberRole::Counsel, "pi", None, &[], "p-c1").unwrap();
        let sibling = demo.board.member_add(&you, &demo.project, "c2", MemberRole::Counsel, "pi", None, &[], "p-c2");
        let sibling = sibling.unwrap();
        let counsel = demo.board.caller(Some("p-c1")).unwrap();
        let task = given(&demo);
        demo.board.inbox(&demo.worker, &demo.project).unwrap();
        let question = demo.board.ask(&demo.worker, Some(task.id), "May I proceed?").unwrap();
        let approval =
            demo.board.answer(&demo.chief, &demo.project, question.id, "Approved. Proceed with the change.").unwrap();
        assert!(!approval.body.contains(&task_label(task.id)));
        assert_eq!(demo.board.inbox(&demo.worker, &demo.project).unwrap()[0].id, approval.id);
        let draft = match demo.board.say_or_tell(&counsel, &demo.project, "chief", "A second look?", Some(task.id)) {
            Ok(Said::Message(draft)) => draft,
            other => panic!("{other:?}"),
        };
        demo.board.task_finish(&demo.worker, Some(task.id), "Review complete").unwrap();
        demo.board.accepted(demo.board.may_accept(&demo.chief, &demo.project, task.id).unwrap().id).unwrap();
        let private = NewMessage {
            project_id: demo.project.id,
            to: Party::Member(sibling.id),
            from: Party::Person,
            task_id: Some(task.id),
            kind: MessageKind::Note,
            body: "Sibling only",
            reply_to: None,
        };
        let private = ledger.message_add(&private, 1_001).unwrap();

        // The log as its reader is shown it: all but when each was read.
        let log = |caller: &Caller, project: &Project, by_task: bool, before: Option<i64>, limit: Option<u32>| {
            let (page, more) =
                demo.board.log_page(caller, project, by_task.then_some(task.id), before, limit, None).unwrap();
            let views = demo.board.message_views(project.id, &page).unwrap();
            let shown: Vec<_> = views
                .into_iter()
                .map(|v| (v.id, v.from, v.to, v.kind, v.body, v.reply_to, v.task_id, v.withheld, v.revision))
                .collect();
            (shown, more)
        };
        // Read back a message at a time, the newest first.
        let one_at_a_time = |caller: &Caller| {
            let (mut read, mut before) = (Vec::new(), None);
            loop {
                let (page, more) = log(caller, &demo.project, true, before, Some(1));
                before = page.first().and_then(|m| cf_proto::board::parse_label('m', &m.0));
                read.extend(page);
                if !more {
                    return read;
                }
            }
        };
        let by_task = |caller: &Caller| log(caller, &demo.project, true, None, Some(100)).0;
        let whole = |caller: &Caller| log(caller, &demo.project, false, None, Some(100)).0;
        let label = Some(task_label(task.id));
        let was = (by_task(&counsel), whole(&counsel), whole(&you), one_at_a_time(&counsel));
        let approval_shown = was.0.iter().find(|m| m.0 == message_label(approval.id)).unwrap();
        assert_eq!(
            (approval_shown.3, &approval_shown.5, &approval_shown.6),
            (MessageKind::Answer, &Some(message_label(question.id)), &label)
        );
        assert!(was.0.iter().any(|m| m.3 == MessageKind::Result && m.4.contains("Review complete")));
        assert!(was.0.iter().all(|m| m.0 != message_label(private.id)), "a sibling Counsel's message");
        assert!(was.2.iter().any(|m| m.0 == message_label(private.id)), "the person reads it");
        assert_eq!(was.3.len(), was.0.len());

        if with_every_finished {
            assert_eq!(demo.board.tasks_delete_finished(&you, &demo.project).unwrap(), (vec![task.id], Vec::new()));
        } else {
            assert_eq!(demo.board.task_delete(&you, &demo.project, task.id).unwrap(), task_label(task.id));
        }

        assert!(ledger.tasks(demo.project.id).unwrap().is_empty());
        let now = (by_task(&counsel), whole(&counsel), whole(&you), one_at_a_time(&counsel));
        assert_eq!(now, was, "with every finished: {with_every_finished}");
        assert!(log(&you, &other, true, None, None).0.is_empty(), "another project's log by the same id");
        assert!(matches!(
            demo.board.log_page(&counsel, &other, Some(task.id), None, None, None),
            Err(BoardError::NotAllowed(_))
        ));
        assert!(matches!(
            demo.board.log_page(&demo.worker, &demo.project, Some(task.id), None, None, None),
            Err(BoardError::NotAllowed(_))
        ));

        // What was about it is over, and about no task on the board.
        assert!(ledger.question_closed(question.id).unwrap());
        assert!(demo.board.answer(&demo.chief, &demo.project, question.id, "Late reply").is_err());
        assert!(demo.board.inbox(&demo.worker, &demo.project).unwrap().is_empty());
        assert!(demo.board.inbox(&demo.chief, &demo.project).unwrap().is_empty());
        let waiting = ledger.pending_approvals(demo.project.id).unwrap();
        assert_eq!(waiting.iter().map(|m| (m.id, m.task_id)).collect::<Vec<_>>(), [(draft.id, None)]);
        assert!(ledger.messages_of(demo.project.id).unwrap().iter().all(|m| m.task_id.is_none()));
    }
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

/// QM-05: `task`'s current assignee's own usage attempt on it, held with no backup to move it
/// to, as the ledger records it. No refusal pipeline runs here.
fn hold(board: &Board, task: &Task) -> cf_ledger::Refusal {
    let fact = cf_ledger::Refusal {
        member_id: task.assignee.unwrap(),
        task_id: Some(task.id),
        kind: cf_ledger::RefusalKind::Usage,
        heading: "Usage limit reached".into(),
        at_ms: 1_000,
        provider_reset_ms: None,
        coverage: cf_ledger::RefusalCoverage::Held(cf_ledger::HeldWhy::NoBackup),
        to_member_id: None,
        told: false,
        stage_id: None,
    };
    board.ledger().refusal_record(&fact).unwrap();
    fact
}

/// QM-A32's T-9: a task lead1 gave w1, read and under way, then held there for a usage limit.
/// The Chief, two leads (each with a feature open) and three workers.
fn held_on_w1() -> (Board, Project, [Caller; 5], Task, cf_ledger::Refusal) {
    let (board, project, callers) = two_leads_three_workers();
    let task = board.task_new_given(&callers[0], &project, "Build", "Write it.", "w1").unwrap();
    board.inbox(&callers[2], &project).unwrap();
    let task = board.reread(task.id).unwrap();
    assert_eq!(task.state, TaskState::Working);
    let fact = hold(&board, &task);
    (board, project, callers, task, fact)
}

/// Everything a validation or a refused assignment must leave as it was: every task and message
/// of the project, every member's facts, and `task`'s stage and latest stop.
#[allow(clippy::type_complexity, reason = "a snapshot compared whole")]
fn qm05_state(
    board: &Board,
    project: &Project,
    task: &Task,
) -> (
    Vec<Task>,
    Vec<Message>,
    Vec<Vec<cf_ledger::Refusal>>,
    Option<cf_ledger::PendingHandoff>,
    Option<cf_ledger::StopProtection>,
) {
    let ledger = board.ledger();
    let facts = ledger.members(project.id).unwrap().iter().map(|m| ledger.member_refusals(m.id).unwrap()).collect();
    (
        ledger.tasks(project.id).unwrap(),
        ledger.messages_of(project.id).unwrap(),
        facts,
        ledger.pending_handoff_get(task.id).unwrap(),
        task.assignee.and_then(|holder| ledger.latest_stop(holder, Some(task.id)).unwrap()),
    )
}

/// QM-05: no ordinary path gives a held task to another member, so none can leave two
/// executors or skip the hold's confirmed stop: not the ordinary validation, not a direct
/// `assigned` (refused before any change), not a rework (only a done task is sent back, to its
/// own member), and not a task continuing after it (it waits in line behind it).
#[test]
fn qm05_no_ordinary_path_gives_a_held_task_to_another_member() {
    let (board, project, [l1, _l2, _w1, w2, _w3], task, fact) = held_on_w1();
    let label = task_label(task.id);
    let before = qm05_state(&board, &project, &task);

    let Err(BoardError::Refused(why)) = board.may_assign(&l1, &project, task.id, "w2") else {
        panic!("the ordinary validation gave a held task on")
    };
    assert_eq!(why, format!("{label} is already given out"));
    let direct = board.assigned(&l1, &task, member_of(&w2));
    let Err(BoardError::Refused(why)) = direct else { panic!("assigned gave a held task on: {direct:?}") };
    assert_eq!(why, format!("{label} is on hold on w1: it is given to another member only once its stop is confirmed"));
    assert_eq!(qm05_state(&board, &project, &task), before);

    let Err(BoardError::Refused(why)) = board.rework(&l1, &project, task.id, "Again.") else {
        panic!("a held task was sent back")
    };
    assert!(why.contains("only a done task is sent back"), "{why}");
    assert_eq!(qm05_state(&board, &project, &task), before);

    let next = board.task_new_after(&l1, &project, "Continue", "Then this.", task.id, None, &[], None).unwrap();
    assert_eq!((next.state, next.assignee), (TaskState::Lined, task.assignee));
    assert_eq!(board.reread(task.id).unwrap(), task);
    assert_eq!(board.ledger().refusal(fact.member_id, Some(task.id)).unwrap(), Some(fact));
}

/// QM-05, QM-A32: a held task is validated for the person and for the coordinator that owns
/// it (the lead that gave it; the Chief, for one the Chief gave), to a free worker or a busy
/// one (there it would wait at the end of the line), and for nobody else. Validating changes
/// nothing, and the ordinary validation still refuses it.
#[test]
fn qm05_a_held_task_is_validated_for_its_owner_or_the_person_to_a_free_or_busy_worker() {
    let (board, project, [l1, _l2, _w1, w2, _w3], task, fact) = held_on_w1();
    let you = Caller::Person;
    let chief = board.caller(Some("p-chief")).unwrap();
    // w3 busy with a task of its own; w2 under way on one the Chief gave it, held there too.
    let busy = board.task_new_given(&l1, &project, "Busy", "", "w3").unwrap();
    assert_eq!(busy.state, TaskState::Queued);
    let chiefs = board.task_new_given(&chief, &project, "Chief's", "", "w2").unwrap();
    board.inbox(&w2, &project).unwrap();
    let chiefs = board.reread(chiefs.id).unwrap();
    let chiefs_fact = hold(&board, &chiefs);
    let before = qm05_state(&board, &project, &task);

    for (caller, held, to, fact) in [
        (&l1, &task, "w2", &fact),
        (&you, &task, "w3", &fact),
        (&chief, &chiefs, "w3", &chiefs_fact),
        (&you, &chiefs, "w1", &chiefs_fact),
    ] {
        let (given, member, found) = board.may_assign_held(caller, &project, held.id, to).unwrap();
        assert_eq!((&given, member.name.as_str(), &found), (held, to, fact));
    }
    assert_eq!(qm05_state(&board, &project, &task), before);

    let Err(BoardError::Refused(why)) = board.may_assign_held(&chief, &project, task.id, "w3") else {
        panic!("the Chief gave on a task lead1 owns")
    };
    assert_eq!(why, format!("{} is lead1's to give out: its result goes to lead1", task_label(task.id)));
    let Err(BoardError::Refused(why)) = board.may_assign_held(&l1, &project, chiefs.id, "w3") else {
        panic!("lead1 gave on a task the Chief owns")
    };
    assert_eq!(why, format!("{} is chief's to give out: its result goes to chief", task_label(chiefs.id)));
    for held in [&task, &chiefs] {
        let Err(BoardError::Refused(why)) = board.may_assign(&you, &project, held.id, "w3") else {
            panic!("the ordinary validation gave a held task on")
        };
        assert_eq!(why, format!("{} is already given out", task_label(held.id)));
    }
    assert_eq!(qm05_state(&board, &project, &task), before);
}

/// QM-05, QM-A32, QM-A33: a held task stays eligible by the same checks while its member waits
/// for an answer, while the hold's own stop is still ending (no proof yet), while a stage
/// joined to that stop is pending with its reply reserved (the fact stays `held`, never
/// `moving`), and once that stage is blocked. Validating begins, joins, finishes and writes
/// nothing; a direct assignment is refused all along.
#[test]
fn qm05_a_held_task_stays_eligible_while_its_stop_is_ending_staged_or_blocked() {
    use cf_ledger::{HandoffOutcome, HandoffRequest, HandoffRun, RefusalCoverage, Reservation, StopRun};
    let (board, project, [l1, _l2, w1, w2, _w3], task, fact) = held_on_w1();
    let ledger = board.ledger();
    let eligible = |to: &str| {
        let before = qm05_state(&board, &project, &task);
        let (given, member, held) = board.may_assign_held(&l1, &project, task.id, to).unwrap();
        assert_eq!(qm05_state(&board, &project, &task), before, "validating changed something");
        assert_eq!((given.id, given.assignee, member.name.as_str()), (task.id, task.assignee, to));
        held
    };
    board.ask(&w1, Some(task.id), "Which file?").unwrap();
    assert_eq!(board.reread(task.id).unwrap().state, TaskState::Waiting);
    assert_eq!(eligible("w2"), fact);

    let run = StopRun {
        member_id: fact.member_id,
        task_id: Some(task.id),
        pane_id: "original".into(),
        run_gen: 1,
        host_open: ledger.host_open(),
    };
    ledger.protect_stop(&run).unwrap();
    assert!(ledger.stop_unproven(fact.member_id, Some(task.id)).unwrap());
    assert_eq!(eligible("w2"), fact);

    let request = HandoffRequest {
        task_id: task.id,
        from_member: fact.member_id,
        to_member: member_of(&w2).id,
        why: "move",
        asked_by: Party::Member(member_of(&l1).id),
        run: HandoffRun::Join(&run),
        reservation: Some(Reservation {
            caller_scope: "lead1",
            op_id: "X",
            request_digest: "X",
            interrupted_json: "{}",
        }),
    };
    let stage = ledger.pending_handoff_stage(request, None, None, 1_000).unwrap();
    assert_eq!(ledger.refusal(fact.member_id, Some(task.id)).unwrap(), Some(fact.clone()));
    assert_eq!(eligible("w2"), fact);
    assert_eq!(eligible("w3"), fact);

    ledger.pending_handoff_finish(task.id, stage, HandoffOutcome::Blocked, Some("{}"), 1_000).unwrap();
    let blocked = eligible("w2");
    assert_eq!(
        (blocked.member_id, blocked.coverage, blocked.stage_id),
        (fact.member_id, RefusalCoverage::Blocked, Some(stage))
    );
    assert_eq!(eligible("w3"), blocked);
    assert!(matches!(board.may_assign(&l1, &project, task.id, "w2"), Err(BoardError::Refused(_))));
    let direct = board.assigned(&l1, &board.reread(task.id).unwrap(), member_of(&w2));
    assert!(matches!(direct, Err(BoardError::Refused(ref why)) if why.contains("is on hold on w1")), "{direct:?}");
    assert_eq!(board.reread(task.id).unwrap().assignee, task.assignee);
}

/// QM-05, QM-A32: refused before anything changes: a worker (the held one too) and a
/// coordinator that does not own it; naming the held worker (Try again resumes it), its backup
/// (Move to backup moves it there), another member's backup, a lead, the Chief, Counsel or
/// nobody.
#[test]
fn qm05_held_assignment_refuses_other_callers_and_targets_and_says_what_to_use() {
    let (board, project, [l1, l2, w1, w2, _w3], task, _) = held_on_w1();
    let you = Caller::Person;
    let chief = board.caller(Some("p-chief")).unwrap();
    let w1_backup = board.member_backup(&you, &project, "w1", None, &runs_on("codex"), "p-w1b").unwrap();
    let w2_backup = board.member_backup(&you, &project, "w2", None, &runs_on("codex"), "p-w2b").unwrap();
    board.member_add(&you, &project, "counsel", MemberRole::Counsel, "pi", None, &[], "p-counsel").unwrap();
    let before = qm05_state(&board, &project, &task);
    let label = task_label(task.id);
    let refusal = |caller: &Caller, to: &str| board.may_assign_held(caller, &project, task.id, to).unwrap_err();

    for worker in [&w1, &w2] {
        assert!(matches!(refusal(worker, "w3"), BoardError::NotAllowed(_)));
    }
    for other in [&l2, &chief] {
        let error = refusal(other, "w3");
        assert!(matches!(error, BoardError::Refused(_)), "{error:?}");
        assert_eq!(error.to_string(), format!("{label} is lead1's to give out: its result goes to lead1"));
    }
    let to_a_lead = format!("{label} is a worker's task on hold: it is given to another worker, not to a lead");
    for (to, says) in [
        ("w1", format!("Use Try again to resume {label} on @w1")),
        (w1_backup.name.as_str(), format!("@{} is @w1's backup: use Move to backup to move {label} to it", w1_backup.name)),
        (
            w2_backup.name.as_str(),
            format!(
                "{} is a backup: it takes w2's tasks only when the board moves one to it, as w2 cannot run it. Give it to w2",
                w2_backup.name
            ),
        ),
        ("lead1", to_a_lead.clone()),
        ("lead2", to_a_lead.clone()),
        ("chief", "a task is given to a worker or to a lead; the Chief gives tasks out".to_owned()),
        ("counsel", "a task cannot be given to Counsel: Counsel is the person's read-only advisor".to_owned()),
    ] {
        for caller in [&l1, &you] {
            let error = refusal(caller, to);
            assert!(matches!(error, BoardError::Refused(_)), "{error:?}");
            assert_eq!(error.to_string(), says);
        }
    }
    assert!(matches!(refusal(&l1, "nobody"), BoardError::NotFound(_)));
    assert_eq!(qm05_state(&board, &project, &task), before);
}

/// QM-05: only the current assignee's own `held` or `blocked` fact on this very task, given
/// out, makes it eligible. Each other case is refused with where the task stands, and nothing
/// changes: ordinary work under way or waiting for an answer, a rate pause, a fact on no task
/// or on other work, another member's fact on it, a backlog or lined task (given the ordinary
/// way), another project's task, one being moved, and a stale `moved` fact: on its own member,
/// or on the member it was moved from.
#[test]
fn qm05_only_the_assignees_own_hold_on_the_task_makes_it_eligible() {
    use cf_ledger::{HandoffOutcome, HandoffRequest, HandoffRun, Refusal, RefusalCoverage, StopRun};
    let (board, project, [l1, _l2, w1, w2, w3]) = two_leads_three_workers();
    let you = Caller::Person;
    let ledger = board.ledger();
    let id = |who: &Caller| member_of(who).id;
    let refusal = |task: &Task, to: &str| {
        let before = qm05_state(&board, &project, task);
        let error = board.may_assign_held(&l1, &project, task.id, to).unwrap_err();
        assert_eq!(qm05_state(&board, &project, task), before, "refusing changed something");
        error.to_string()
    };
    let work = board.task_new_given(&l1, &project, "Work", "", "w1").unwrap();
    board.inbox(&w1, &project).unwrap();
    let work = board.reread(work.id).unwrap();
    let ordinary = |says: &str| {
        format!("{} is already given out, and not on hold for a usage or credit limit: {says}", task_label(work.id))
    };
    assert_eq!(refusal(&work, "w2"), ordinary("w1 holds it"));

    board.record_cooldown(id(&w1), 999_999, "rate limit").unwrap();
    assert_eq!(refusal(&work, "w2"), ordinary("w1 holds it"));
    let fact = |member: i64, task: Option<i64>| Refusal {
        member_id: member,
        task_id: task,
        kind: cf_ledger::RefusalKind::Credit,
        heading: "Account out of credit".into(),
        at_ms: 1_000,
        provider_reset_ms: None,
        coverage: RefusalCoverage::Held(cf_ledger::HeldWhy::NoBackup),
        to_member_id: None,
        told: false,
        stage_id: None,
    };
    ledger.refusal_record(&fact(id(&w1), None)).unwrap();
    assert_eq!(refusal(&work, "w2"), ordinary("w1 holds it"));
    let lined = board.task_new_given(&l1, &project, "Next", "", "w1").unwrap();
    assert_eq!(lined.state, TaskState::Lined);
    ledger.refusal_record(&fact(id(&w1), Some(lined.id))).unwrap();
    assert_eq!(refusal(&work, "w2"), ordinary("w1 holds it"));
    ledger.refusal_record(&fact(id(&w2), Some(work.id))).unwrap();
    assert_eq!(refusal(&work, "w2"), ordinary("w1 holds it"));
    board.ask(&w1, Some(work.id), "Which file?").unwrap();
    let work = board.reread(work.id).unwrap();
    assert_eq!(refusal(&work, "w2"), ordinary("w1 waits for an answer"));

    // Backlog and lined work is given the ordinary way, as before.
    assert_eq!(refusal(&lined, "w2"), format!("{} is not on hold: it is waiting in line", task_label(lined.id)));
    assert_eq!(board.may_assign(&l1, &project, lined.id, "w2").unwrap().0, lined);
    let backlog = board.task_new(&l1, &project, "Later", "").unwrap();
    assert_eq!(
        refusal(&backlog, "w2"),
        format!("{} is not on hold: it is not given to anyone yet", task_label(backlog.id))
    );
    let other = board.project_add(&you, "/work/other", None).unwrap();
    let elsewhere = board.task_new(&you, &other, "Elsewhere", "").unwrap();
    assert_eq!(refusal(&elsewhere, "w2"), format!("{} is not on this board", task_label(elsewhere.id)));

    // Being moved by the board: its stage began the stop, and the fact is `moving`.
    let moving = board.task_new_given(&l1, &project, "Moving", "", "w3").unwrap();
    board.inbox(&w3, &project).unwrap();
    let moving = board.reread(moving.id).unwrap();
    let run = StopRun {
        member_id: id(&w3),
        task_id: Some(moving.id),
        pane_id: "p".into(),
        run_gen: 1,
        host_open: ledger.host_open(),
    };
    let request = HandoffRequest {
        task_id: moving.id,
        from_member: id(&w3),
        to_member: id(&w2),
        why: "move",
        asked_by: Party::Board,
        run: HandoffRun::Begin(&run),
        reservation: None,
    };
    let stage = ledger.pending_handoff_stage(request, None, None, 1_000).unwrap();
    let on_w3 = Refusal {
        coverage: RefusalCoverage::Moving,
        to_member_id: Some(id(&w2)),
        stage_id: Some(stage),
        ..fact(id(&w3), Some(moving.id))
    };
    ledger.refusal_record(&on_w3).unwrap();
    let label = task_label(moving.id);
    assert_eq!(refusal(&moving, "w1"), format!("{label} is being moved from w3 to w2"));
    // Moved: a stale `moved` fact on its own member, then on the member it was moved from.
    assert!(ledger.record_stop_proof(&run, 1_000).unwrap());
    ledger.pending_handoff_finish(moving.id, stage, HandoffOutcome::Moved, None, 1_000).unwrap();
    assert!(matches!(ledger.refusal(id(&w3), Some(moving.id)).unwrap().unwrap().coverage, RefusalCoverage::Moved(_)));
    assert_eq!(
        refusal(&moving, "w1"),
        format!("{label} is already given out, and not on hold for a usage or credit limit: w3 holds it")
    );
    ledger.task_set_assignee(moving.id, Some(id(&w2)), 1_000).unwrap();
    let moved = board.reread(moving.id).unwrap();
    assert_eq!(
        refusal(&moved, "w1"),
        format!("{label} was moved from w3 to w2 already, and is not on hold: w2 holds it")
    );
}

/// QM-05: the hold's own run, its stop protected as the hold began it; its proof recorded when
/// `proven`, as that stop's confirmed end records it. Seeded: no terminal runs here.
fn hold_stop(board: &Board, task: &Task, proven: bool) -> cf_ledger::StopRun {
    let ledger = board.ledger();
    let run = hold_stop_run(board, task);
    ledger.protect_stop(&run).unwrap();
    if proven {
        assert!(ledger.record_stop_proof(&run, 1_000).unwrap());
    }
    run
}

/// The run of `task`'s terminal on its member: pane `original`, its first run.
fn hold_stop_run(board: &Board, task: &Task) -> cf_ledger::StopRun {
    cf_ledger::StopRun {
        member_id: task.assignee.unwrap(),
        task_id: Some(task.id),
        pane_id: "original".into(),
        run_gen: 1,
        host_open: board.ledger().host_open(),
    }
}

/// The host's stage of a held task's move to `to`, asked by `by`: joined to the hold's own stop
/// `run`, its reply reserved under `op` when one came with it, replacing `replacing` (whose
/// reserved reply, when it has one, is finished as the second value says).
fn stage_held(
    board: &Board,
    run: &cf_ledger::StopRun,
    to: i64,
    by: Party,
    op: Option<&str>,
    replacing: Option<(i64, Option<&str>)>,
) -> i64 {
    let request = cf_ledger::HandoffRequest {
        task_id: run.task_id.unwrap(),
        from_member: run.member_id,
        to_member: to,
        why: "usage limit",
        asked_by: by,
        run: cf_ledger::HandoffRun::Join(run),
        reservation: op.map(|op| cf_ledger::Reservation {
            caller_scope: "caller",
            op_id: op,
            request_digest: op,
            interrupted_json: "interrupted",
        }),
    };
    let (expected, superseded) = replacing.map_or((None, None), |(stage, said)| (Some(stage), said));
    board.ledger().pending_handoff_stage(request, expected, superseded, 1_000).unwrap()
}

/// The host's reply in these tests: the task's view, as the store holds it when asked, written out.
fn view_reply(board: &Board) -> impl Fn(&Task) -> Result<String, BoardError> + '_ {
    move |task| Ok(format!("{:?}", board.task_view(task)?))
}

/// Every message of `kind` written about `task` to `to`, oldest first.
fn written(board: &Board, project: &Project, task: &Task, to: Party, kind: MessageKind) -> Vec<Message> {
    let all = board.ledger().messages_of(project.id).unwrap();
    all.into_iter().filter(|m| m.task_id == Some(task.id) && m.to == to && m.kind == kind).collect()
}

/// QM-A32, free destination: T-9, which lead1 gave w1 with a need already met, held on w1, is
/// given by lead1 to w2, free, once the hold's own stop is proven. One change: it keeps its ID,
/// giver, feature and need, and goes to w2 at once with the move's re-brief: the task, the note
/// written to w1, each question w1 asked with its answer (read or not) and the one never
/// answered. w1's fact becomes `moved` to w2 by lead1, the stage ends and its reserved reply is
/// finished with the task as recorded. lead1 is written one line; the person nothing; no stop
/// is begun. The brief the line would give later is the same one.
#[test]
fn qm05_a_held_task_given_to_a_free_worker_moves_once_with_its_decisions_after_its_proven_stop() {
    let (board, project, [l1, _l2, w1, w2, w3]) = two_leads_three_workers();
    let ledger = board.ledger();
    let id = |who: &Caller| member_of(who).id;
    let met = board.task_new_given(&l1, &project, "Met", "", "w3").unwrap();
    board.inbox(&w3, &project).unwrap();
    board.task_finish(&w3, Some(met.id), "met").unwrap();
    board.accepted(board.may_accept(&l1, &project, met.id).unwrap().id).unwrap();
    let task = board.task_new_given_as(&l1, &project, "Build", "Write it.", "w1", None, &[met.id], None).unwrap();
    board.inbox(&w1, &project).unwrap();
    let read = board.ask(&w1, Some(task.id), "Which file?").unwrap();
    board.answer(&l1, &project, read.id, "a.txt").unwrap();
    board.inbox(&w1, &project).unwrap();
    let unread = board.ask(&w1, Some(task.id), "Capitals?").unwrap();
    board.answer(&Caller::Person, &project, unread.id, "No capitals").unwrap();
    let waits = board.ask(&w1, Some(task.id), "Which folder?").unwrap();
    board.say_about(&l1, &project, "w1", "Use tabs.", Some(task.id)).unwrap();
    let task = board.reread(task.id).unwrap();
    let fact = hold(&board, &task);
    let run = hold_stop(&board, &task, true);
    let stop = ledger.latest_stop(id(&w1), Some(task.id)).unwrap();
    let to_person = ledger.messages_for_person(project.id).unwrap();
    let lines_before = written(&board, &project, &task, Party::Member(id(&l1)), MessageKind::Note);
    let stage = stage_held(&board, &run, id(&w2), Party::Member(id(&l1)), Some("X"), None);

    let reply = view_reply(&board);
    let (moved, said) = board.move_held_task(&l1, &project, &run, id(&w2), stage, Some(&reply)).unwrap();
    let label = task_label(task.id);
    assert_eq!(
        (moved.id, moved.state, moved.assignee, moved.given_by, moved.parent_feature_id, moved.route),
        (task.id, TaskState::Queued, Some(id(&w2)), task.given_by, task.parent_feature_id, None)
    );
    assert_eq!((moved.first_given_to, ledger.task_dependencies_of(task.id).unwrap()), (Some(id(&w1)), vec![met.id]));
    assert_eq!(board.reread(task.id).unwrap(), moved);
    // The fact: moved to w2, by lead1; the stage gone; the reply as the store holds the task.
    let now = ledger.refusal(id(&w1), Some(task.id)).unwrap().unwrap();
    assert_eq!(
        (now.coverage, now.to_member_id, now.heading.as_str(), now.at_ms),
        (cf_ledger::RefusalCoverage::Moved(Party::Member(id(&l1))), Some(id(&w2)), fact.heading.as_str(), fact.at_ms)
    );
    assert_eq!(ledger.task_refusal(task.id).unwrap(), Some(now));
    assert!(!ledger.task_held(task.id).unwrap());
    assert!(ledger.pending_handoff_get(task.id).unwrap().is_none());
    assert_eq!(said, Some(format!("{:?}", board.task_view(&moved).unwrap())));
    let receipt = ledger.operation_receipt_get("caller", "X").unwrap().unwrap();
    assert_eq!((Some(receipt.reply_json), receipt.pending_stage), (said, None));

    // w2 is given it once: the move's re-brief, with every decision, read or not.
    let given = written(&board, &project, &task, Party::Member(id(&w2)), MessageKind::Task);
    assert_eq!(given.len(), 1, "{given:?}");
    let mut brief = format!("Moved to you from @w1 — same task, same coordinator.\n\n{label}: Build\n\nWrite it.");
    brief.push_str("\n\nSince it was given to @w1, it was told, the latest last:");
    brief.push_str(&text::told_line("@lead1", "wrote", "Use tabs."));
    brief.push_str("\n\n@w1 began this task and could not go on: look in the project's folder for changes it made, keep what is right, and go on from there.");
    brief.push_str(&format!("\n\n@w1 asked {}: \"Which file?\"; it was answered: a.txt", message_label(read.id)));
    brief.push_str(&format!("\n\n@w1 asked {}: \"Capitals?\"; it was answered: No capitals", message_label(unread.id)));
    brief.push_str(&format!(
        "\n\n@w1 asked {}, which waits for its answer: \"Which folder?\". Its answer comes to you.",
        message_label(waits.id)
    ));
    assert_eq!((given[0].body.as_str(), given[0].from), (brief.as_str(), Party::Member(id(&l1))));
    assert_eq!(board.given_body(&moved).unwrap(), brief, "the line gives the same re-brief");
    assert!(ledger.unread_for_member(id(&w1)).unwrap().iter().all(|m| m.task_id != Some(task.id)));

    // lead1 moved it itself: no line to it, nothing to the person, and no stop begun. The task's
    // history keeps the move: the board's record of it, written to w1 (read: nothing is woken),
    // about the task as w1 was given it.
    let lines = written(&board, &project, &task, Party::Member(id(&l1)), MessageKind::Note);
    assert_eq!(lines, lines_before, "no echo to the coordinator that moved it");
    assert_eq!(ledger.messages_for_person(project.id).unwrap(), to_person);
    let given_w1 = written(&board, &project, &task, Party::Member(id(&w1)), MessageKind::Task);
    let records = written(&board, &project, &task, Party::Member(id(&w1)), MessageKind::Note);
    let record = records.iter().filter(|m| m.from == Party::Board).collect::<Vec<_>>();
    assert_eq!(record.len(), 1, "{records:?}");
    assert_eq!(
        (record[0].body.as_str(), record[0].reply_to, record[0].read_at_ms.is_some()),
        (
            format!("{label} is moved from @w1 to @w2, as @lead1 asked: @w1 could not run it (Usage limit reached). It finishes there.")
                .as_str(),
            Some(given_w1[0].id),
            true
        )
    );
    assert_eq!(ledger.latest_stop(id(&w1), Some(task.id)).unwrap(), stop);
    assert_eq!(ledger.latest_stop(id(&w2), Some(task.id)).unwrap(), None);

    // The same request again finds nothing to move, and changes nothing.
    let before = qm05_state(&board, &project, &moved);
    let again = board.move_held_task(&l1, &project, &run, id(&w2), stage, Some(&reply));
    assert!(matches!(again, Err(BoardError::Refused(_))), "{again:?}");
    assert_eq!(qm05_state(&board, &project, &moved), before);

    // The question w1 left waiting is answered after the move: the answer reaches w2, which holds
    // the task now, once; w1 is written nothing, and the question waits no more.
    let answer = board.answer(&l1, &project, waits.id, "src/").unwrap();
    assert_eq!((answer.to, answer.read_at_ms, answer.task_id), (Party::Member(id(&w2)), None, Some(task.id)));
    assert_eq!(
        answer.body,
        text::moved_question_answer(&message_label(waits.id), "w1", &label, "Which folder?", "src/")
    );
    let answers = |member: &Caller| {
        let unread = ledger.unread_for_member(id(member)).unwrap();
        unread.into_iter().filter(|m| m.kind == MessageKind::Answer).map(|m| m.id).collect::<Vec<_>>()
    };
    assert_eq!((answers(&w2), answers(&w1)), (vec![answer.id], vec![]));
    assert!(!board.question_waits(&ledger.message(waits.id).unwrap().unwrap()).unwrap());
}

/// QM-A32, lined destination: w2 busy with a task of its own and one more in its line. T-9,
/// held on w1, goes to the end of w2's line, given to nobody, and lead1 is told it waits there.
/// The answer to w1's question that came while the move was staged, and what lead1 tells the
/// task in line, are in the brief w2 is given once the two before it are done: the same
/// re-brief, given once, and no later pass gives it again.
#[test]
fn qm05_a_held_task_given_to_a_busy_worker_waits_at_the_end_of_its_line_and_is_given_the_re_brief_once() {
    let (board, project, [l1, _l2, w1, w2, _w3]) = two_leads_three_workers();
    let ledger = board.ledger();
    let id = |who: &Caller| member_of(who).id;
    let task = board.task_new_given(&l1, &project, "Build", "Write it.", "w1").unwrap();
    board.inbox(&w1, &project).unwrap();
    let asked = board.ask(&w1, Some(task.id), "Which file?").unwrap();
    let open = board.ask(&w1, Some(task.id), "Which folder?").unwrap();
    let task = board.reread(task.id).unwrap();
    hold(&board, &task);
    let busy = board.task_new_given(&l1, &project, "Busy", "", "w2").unwrap();
    let second = board.task_new_given(&l1, &project, "Second", "", "w2").unwrap();
    assert_eq!((busy.state, second.state), (TaskState::Queued, TaskState::Lined));
    let run = hold_stop(&board, &task, true);
    let stage = stage_held(&board, &run, id(&w2), Party::Member(id(&l1)), Some("X"), None);
    // Answered while the move waits: to w1, which holds it still.
    let answer = board.answer(&l1, &project, asked.id, "a.txt").unwrap();
    assert_eq!(answer.to, Party::Member(id(&w1)));
    let lines_before = written(&board, &project, &task, Party::Member(id(&l1)), MessageKind::Note);

    let reply = view_reply(&board);
    let (moved, said) = board.move_held_task(&l1, &project, &run, id(&w2), stage, Some(&reply)).unwrap();
    let label = task_label(task.id);
    assert_eq!((moved.state, moved.assignee), (TaskState::Lined, Some(id(&w2))));
    assert!(moved.lined_seq > board.reread(second.id).unwrap().lined_seq, "at the end of w2's line");
    assert_eq!(said, Some(format!("{:?}", board.task_view(&moved).unwrap())));
    assert!(matches!(
        ledger.refusal(id(&w1), Some(task.id)).unwrap().unwrap().coverage,
        cf_ledger::RefusalCoverage::Moved(Party::Member(by)) if by == id(&l1)
    ));
    let given = || written(&board, &project, &task, Party::Member(id(&w2)), MessageKind::Task);
    assert!(given().is_empty());
    // lead1 moved it itself: no line to it. The history keeps the move, and says it waits in line.
    assert_eq!(written(&board, &project, &task, Party::Member(id(&l1)), MessageKind::Note), lines_before);
    let records = written(&board, &project, &task, Party::Member(id(&w1)), MessageKind::Note);
    assert_eq!(
        records.iter().filter(|m| m.from == Party::Board).map(|m| (m.body.as_str(), m.read_at_ms.is_some())).collect::<Vec<_>>(),
        vec![(
            format!("{label} is moved from @w1 to @w2, as @lead1 asked: @w1 could not run it (Usage limit reached). It waits in @w2's line, and finishes there.")
                .as_str(),
            true
        )]
    );
    // w1 goes on with new work. The question it left waits for w2, and its answer, given while
    // the task waits in line, wakes nobody: not w2 at its own work, not w1 at its next task.
    let next = board.task_new_given(&l1, &project, "Next", "", "w1").unwrap();
    assert_eq!((next.state, next.assignee), (TaskState::Queued, Some(id(&w1))));
    let late = board.answer(&Caller::Person, &project, open.id, "src/").unwrap();
    assert_eq!((late.to, late.read_at_ms.is_some()), (Party::Member(id(&w2)), true));
    assert!(ledger.unread_for_member(id(&w2)).unwrap().iter().all(|m| m.task_id != Some(task.id)));
    assert!(ledger.unread_for_member(id(&w1)).unwrap().iter().all(|m| m.task_id == Some(next.id)));
    assert!(!board.question_waits(&ledger.message(open.id).unwrap().unwrap()).unwrap());
    let said_to_it = board.say_or_tell(&l1, &project, &label, "Mind the tabs.", None).unwrap();
    assert!(matches!(said_to_it, Said::Brief(_)), "{said_to_it:?}");
    board.give_next_in_line(id(&w2)).unwrap();
    assert!(given().is_empty());

    // The two before it, done in turn: then it is given, once, with the re-brief.
    for (done, next) in [(&busy, &second), (&second, &task)] {
        board.inbox(&w2, &project).unwrap();
        board.task_finish(&w2, Some(done.id), "done").unwrap();
        board.accepted(board.may_accept(&l1, &project, done.id).unwrap().id).unwrap();
        assert_eq!(board.reread(next.id).unwrap().state, TaskState::Queued);
    }
    let now = board.reread(task.id).unwrap();
    assert_eq!((now.state, now.assignee), (TaskState::Queued, Some(id(&w2))));
    for member in [&w1, &w2] {
        board.give_next_in_line(id(member)).unwrap();
    }
    let given = given();
    assert_eq!(given.len(), 1, "{given:?}");
    let body = &given[0].body;
    assert!(body.starts_with(&format!("Moved to you from @w1 — same task, same coordinator.\n\n{label}: Build\n\n")));
    assert!(body.contains("Mind the tabs."), "{body}");
    assert!(body.contains(&format!("@w1 asked {}: \"Which file?\"; it was answered: a.txt", message_label(asked.id))));
    assert!(body.contains(&format!("@w1 asked {}: \"Which folder?\"; it was answered: src/", message_label(open.id))));
    assert_eq!(body.matches("src/").count(), 1, "{body}");
    assert_eq!(board.given_body(&now).unwrap(), *body);
}

/// QM-A32, blocked by needs: T-9 needs a task not yet done. The person gives it, held on w1, to
/// w3, free: it waits in w3's line, given to nobody, through a later pass. With no reply
/// reserved, a reply given is refused and nothing is written. lead1, which owns it, is told
/// it waits there; the person is written nothing. Once its need is accepted it is given once,
/// to w3, with the re-brief.
#[test]
fn qm05_a_held_task_needing_unfinished_work_waits_in_the_free_workers_line_and_is_given_once() {
    let (board, project, [l1, _l2, w1, w2, w3], task, _) = held_on_w1();
    let ledger = board.ledger();
    let id = |who: &Caller| member_of(who).id;
    let you = Caller::Person;
    let need = board.task_new(&l1, &project, "Need", "").unwrap();
    // Seeded: a need added to the task under way, as a store may hold it.
    ledger.task_dependencies_add(task.id, &[need.id]).unwrap();
    let run = hold_stop(&board, &task, true);
    let stage = stage_held(&board, &run, id(&w3), Party::Person, None, None);
    let to_person = ledger.messages_for_person(project.id).unwrap();
    let before = qm05_state(&board, &project, &task);
    let reply = view_reply(&board);
    assert!(board.move_held_task(&you, &project, &run, id(&w3), stage, Some(&reply)).is_err());
    assert_eq!(qm05_state(&board, &project, &task), before);

    let (moved, said) = board.move_held_task(&you, &project, &run, id(&w3), stage, None).unwrap();
    let label = task_label(task.id);
    assert_eq!((moved.state, moved.assignee, said), (TaskState::Lined, Some(id(&w3)), None));
    assert!(matches!(
        ledger.refusal(id(&w1), Some(task.id)).unwrap().unwrap().coverage,
        cf_ledger::RefusalCoverage::Moved(Party::Person)
    ));
    assert_eq!(ledger.open_task_of(id(&w3)).unwrap(), None);
    board.give_next_in_line(id(&w3)).unwrap();
    let given = || written(&board, &project, &task, Party::Member(id(&w3)), MessageKind::Task);
    assert!(given().is_empty());
    let line = written(&board, &project, &task, Party::Member(id(&l1)), MessageKind::Note);
    let moved_line = format!("{label} is moved from @w1 to @w3, as the user asked: @w1 could not run it (Usage limit reached). It waits in @w3's line, and finishes there.");
    assert_eq!(line.iter().filter(|m| m.from == Party::Board).map(|m| &m.body).collect::<Vec<_>>(), vec![&moved_line]);
    assert_eq!(line.last().unwrap().read_at_ms, None, "lead1 is told: the person moved it");
    assert_eq!(ledger.messages_for_person(project.id).unwrap(), to_person);
    // The task's history keeps the move apart from lead1's line.
    let records = written(&board, &project, &task, Party::Member(id(&w1)), MessageKind::Note);
    assert_eq!(
        records
            .iter()
            .filter(|m| m.from == Party::Board)
            .map(|m| (&m.body, m.read_at_ms.is_some()))
            .collect::<Vec<_>>(),
        vec![(&moved_line, true)]
    );

    let (need, member) = board.may_assign(&l1, &project, need.id, "w2").unwrap();
    board.assigned(&l1, &need, &member).unwrap();
    board.inbox(&w2, &project).unwrap();
    board.task_finish(&w2, Some(need.id), "done").unwrap();
    board.accepted(board.may_accept(&l1, &project, need.id).unwrap().id).unwrap();
    for member in [&w1, &w3] {
        board.give_next_in_line(id(member)).unwrap();
    }
    let now = board.reread(task.id).unwrap();
    assert_eq!((now.state, now.assignee), (TaskState::Queued, Some(id(&w3))));
    let given = given();
    assert_eq!(given.len(), 1, "{given:?}");
    assert!(given[0]
        .body
        .starts_with(&format!("Moved to you from @w1 — same task, same coordinator.\n\n{label}: Build")));
    assert_eq!(board.given_body(&now).unwrap(), given[0].body);
}

/// QM-05, QM-A33 identity: nothing is written for a request that is not the current one, as
/// things are now: unproven; the earlier stage X that a fresh Y replaced for the same member;
/// another member named; another caller (another lead, the Chief, the person, a worker);
/// another run; no reply for the one reserved; or a move its caller's own change then undoes.
/// Only Y, proven, moves T-9, once; afterwards X and Y again change nothing.
#[test]
fn qm05_a_stale_replaced_or_unproven_held_move_writes_nothing_and_only_the_current_one_commits() {
    let (board, project, [l1, l2, w1, w2, w3], task, _) = held_on_w1();
    let ledger = board.ledger();
    let id = |who: &Caller| member_of(who).id;
    let chief = board.caller(Some("p-chief")).unwrap();
    let lead1 = Party::Member(id(&l1));
    let run = hold_stop(&board, &task, false);
    let x = stage_held(&board, &run, id(&w2), lead1, Some("X"), None);
    let reply = view_reply(&board);
    let state = || {
        (
            qm05_state(&board, &project, &task),
            ledger.operation_receipt_get("caller", "X").unwrap(),
            ledger.operation_receipt_get("caller", "Y").unwrap(),
        )
    };
    let unchanged = |result: Result<(Task, Option<String>), BoardError>, before: &_| -> BoardError {
        assert_eq!(&state(), before);
        result.unwrap_err()
    };

    let before = state();
    let error = unchanged(board.move_held_task(&l1, &project, &run, id(&w2), x, Some(&reply)), &before);
    assert_eq!(
        error.to_string(),
        format!("{} was not moved: @w1's terminal did not confirm its stop", task_label(task.id))
    );
    assert!(ledger.record_stop_proof(&run, 1_000).unwrap());
    let y = stage_held(&board, &run, id(&w2), lead1, Some("Y"), Some((x, Some("superseded"))));
    assert_ne!(x, y);
    assert_eq!(ledger.operation_receipt_get("caller", "X").unwrap().unwrap().reply_json, "superseded");

    let before = state();
    let stale = format!("{}'s move is no longer the one asked for: nothing was done", task_label(task.id));
    let other_run = cf_ledger::StopRun { run_gen: 2, ..run.clone() };
    for (caller, run, to, stage) in [
        (&l1, &run, id(&w2), x),
        (&l1, &run, id(&w3), y),
        (&Caller::Person, &run, id(&w2), y),
        (&l1, &other_run, id(&w2), y),
    ] {
        let error = unchanged(board.move_held_task(caller, &project, run, to, stage, Some(&reply)), &before);
        assert_eq!(error.to_string(), stale);
    }
    for other in [&l2, &chief] {
        let error = unchanged(board.move_held_task(other, &project, &run, id(&w2), y, Some(&reply)), &before);
        assert!(matches!(error, BoardError::Refused(ref why) if why.contains("is lead1's to give out")), "{error:?}");
    }
    for worker in [&w1, &w2] {
        let error = unchanged(board.move_held_task(worker, &project, &run, id(&w2), y, Some(&reply)), &before);
        assert!(matches!(error, BoardError::NotAllowed(_)), "{error:?}");
    }
    let error = unchanged(board.move_held_task(&l1, &project, &run, id(&w2), y, None), &before);
    assert!(matches!(error, BoardError::Ledger(_)), "{error:?}");
    let undone = ledger.atomic::<(), BoardError>(|| {
        board.move_held_task(&l1, &project, &run, id(&w2), y, Some(&reply))?;
        Err(BoardError::Refused("undone".into()))
    });
    assert_eq!(unchanged(undone.map(|()| (task.clone(), None)), &before).to_string(), "undone");

    let (moved, said) = board.move_held_task(&l1, &project, &run, id(&w2), y, Some(&reply)).unwrap();
    assert_eq!((moved.assignee, moved.state), (Some(id(&w2)), TaskState::Queued));
    let receipt = ledger.operation_receipt_get("caller", "Y").unwrap().unwrap();
    assert_eq!((Some(receipt.reply_json), receipt.pending_stage), (said, None));
    assert_eq!(ledger.operation_receipt_get("caller", "X").unwrap().unwrap().reply_json, "superseded");
    assert_eq!(written(&board, &project, &task, Party::Member(id(&w2)), MessageKind::Task).len(), 1);
    let after = (qm05_state(&board, &project, &moved), ledger.operation_receipt_get("caller", "Y").unwrap());
    for stage in [x, y] {
        assert!(board.move_held_task(&l1, &project, &run, id(&w2), stage, Some(&reply)).is_err());
        assert_eq!((qm05_state(&board, &project, &moved), ledger.operation_receipt_get("caller", "Y").unwrap()), after);
    }
}

/// QM-A33: the hold's stop not confirmed. The move is blocked in one change: the fact becomes
/// `blocked` to w2 under its stage, the stage is kept, frozen, and the reply is finished from
/// the task as recorded (still w1's); nothing else is written. That frozen stage never
/// commits, not even once the proof comes. A new request, a stage replacing it, does, once:
/// and only then (a proven stop is not blocked).
#[test]
fn qm05_a_blocked_held_move_commits_only_under_a_new_stage_after_the_proof() {
    let (board, project, [l1, _l2, w1, w2, _w3], task, _) = held_on_w1();
    let ledger = board.ledger();
    let id = |who: &Caller| member_of(who).id;
    let lead1 = Party::Member(id(&l1));
    let run = hold_stop(&board, &task, false);
    let x = stage_held(&board, &run, id(&w2), lead1, Some("X"), None);
    let messages = ledger.messages_of(project.id).unwrap();
    let reply = view_reply(&board);

    let (blocked, said) = board.block_held_move(&l1, &project, &run, id(&w2), x, Some(&reply)).unwrap();
    assert_eq!(blocked, task, "the task stays with w1");
    assert_eq!(said, Some(format!("{:?}", board.task_view(&blocked).unwrap())));
    let fact = ledger.refusal(id(&w1), Some(task.id)).unwrap().unwrap();
    assert_eq!(
        (fact.coverage, fact.to_member_id, fact.stage_id),
        (cf_ledger::RefusalCoverage::Blocked, Some(id(&w2)), Some(x))
    );
    assert!(ledger.task_held(task.id).unwrap());
    let staged = ledger.pending_handoff_get(task.id).unwrap().unwrap();
    assert!(staged.blocked && staged.stage_id == x);
    let receipt = ledger.operation_receipt_get("caller", "X").unwrap().unwrap();
    assert_eq!((Some(receipt.reply_json), receipt.pending_stage), (said, None));
    assert_eq!(ledger.messages_of(project.id).unwrap(), messages, "no note, no delivery");

    // Frozen: neither blocked again nor moved, even with the proof.
    let before = qm05_state(&board, &project, &task);
    assert!(board.block_held_move(&l1, &project, &run, id(&w2), x, None).is_err());
    assert!(ledger.record_stop_proof(&run, 1_000).unwrap());
    let before_proof = qm05_state(&board, &project, &task);
    assert_ne!(before, before_proof);
    assert!(board.move_held_task(&l1, &project, &run, id(&w2), x, None).is_err());
    assert_eq!(qm05_state(&board, &project, &task), before_proof);

    // A fresh request: its own stage, which the blocked fact takes; proven, it is not blocked.
    let y = stage_held(&board, &run, id(&w2), lead1, Some("Y"), Some((x, None)));
    assert_eq!(ledger.refusal(id(&w1), Some(task.id)).unwrap().unwrap().stage_id, Some(y));
    let before = qm05_state(&board, &project, &task);
    let error = board.block_held_move(&l1, &project, &run, id(&w2), y, Some(&reply)).unwrap_err();
    assert!(error.to_string().contains("terminal confirmed its stop"), "{error}");
    assert_eq!(qm05_state(&board, &project, &task), before);
    let (moved, said) = board.move_held_task(&l1, &project, &run, id(&w2), y, Some(&reply)).unwrap();
    assert_eq!((moved.assignee, moved.state), (Some(id(&w2)), TaskState::Queued));
    assert!(matches!(
        ledger.refusal(id(&w1), Some(task.id)).unwrap().unwrap().coverage,
        cf_ledger::RefusalCoverage::Moved(Party::Member(by)) if by == id(&l1)
    ));
    assert_eq!(ledger.operation_receipt_get("caller", "Y").unwrap().unwrap().reply_json, said.unwrap());
}

/// QM-A32: w1's slot, freed by the move, gives its next task in line: the fresh routed task
/// that waited for that one slot, in FIFO order, before the one named for w1 later. Nothing
/// spills to the free complex worker, and the task after it keeps waiting.
#[test]
fn qm05_the_slot_a_held_task_leaves_gives_its_own_next_task_and_nothing_spills_to_another_tier() {
    let (board, project, lead) = tiered(&[
        ("w1", MemberRole::Worker, Tier::Standard, "pi"),
        ("w-light", MemberRole::Worker, Tier::Light, "pi"),
        ("w-complex", MemberRole::Worker, Tier::Complex, "pi"),
    ]);
    let ledger = board.ledger();
    let id = |name: &str| ledger.member_by_name(project.id, name).unwrap().unwrap().id;
    let (w1, light, complex) = (id("w1"), id("w-light"), id("w-complex"));
    let routed =
        |title: &str| board.task_new_routed(&lead, &project, title, "", MemberRole::Worker, Tier::Standard).unwrap();
    let held = routed("Held");
    board.inbox(&board.caller(Some("p-w1")).unwrap(), &project).unwrap();
    let held = board.reread(held.id).unwrap();
    hold(&board, &held);
    let fresh = routed("Fresh");
    let later = routed("Later");
    let named = board.task_new_given(&lead, &project, "Named", "", "w1").unwrap();
    for waiting in [&fresh, &later, &named] {
        assert_eq!(waiting.state, TaskState::Lined);
    }
    let run = hold_stop(&board, &held, true);
    let stage = stage_held(&board, &run, light, Party::Member(member_of(&lead).id), None, None);

    let (moved, _) = board.move_held_task(&lead, &project, &run, light, stage, None).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Queued, Some(light)));
    let fresh = board.reread(fresh.id).unwrap();
    assert_eq!((fresh.state, fresh.assignee), (TaskState::Queued, Some(w1)));
    assert_eq!(written(&board, &project, &fresh, Party::Member(w1), MessageKind::Task).len(), 1);
    for waiting in [&later, &named] {
        let waiting = board.reread(waiting.id).unwrap();
        assert_eq!(waiting.state, TaskState::Lined, "{waiting:?}");
    }
    assert_eq!(ledger.open_task_of(complex).unwrap(), None);
    assert_eq!(ledger.open_tasks_of(w1).unwrap().iter().map(|t| t.id).collect::<Vec<_>>(), [fresh.id]);
}

/// QM-05, QM-A01's notes for a held move: in a project with no Chief, work the person gave is
/// the person's. The person moves T-9, held on w1, to w2, free, and T-10, held on w3, to w2,
/// busy now: the first is given at once, the second waits in w2's line. Neither move writes the
/// person anything, nor any member a line: each is kept in the task's history only, as the
/// board's record written to the member it was moved from, read.
#[test]
fn qm05_a_held_move_of_the_persons_own_work_tells_nobody_and_its_history_keeps_it() {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let project = board.project_add(&you, "/work/own", None).unwrap();
    for name in ["w1", "w2", "w3"] {
        board.member_add(&you, &project, name, MemberRole::Worker, "pi", None, &[], &format!("p-{name}")).unwrap();
    }
    let ledger = board.ledger();
    let caller = |name: &str| board.caller(Some(&format!("p-{name}"))).unwrap();
    let id = |name: &str| member_of(&caller(name)).id;
    let held = |on: &str, title: &str| {
        let task = board.task_new_given(&you, &project, title, "Write it.", on).unwrap();
        board.inbox(&caller(on), &project).unwrap();
        let task = board.reread(task.id).unwrap();
        assert_eq!((task.given_by, board.owner_of(&task).unwrap()), (None, Party::Person));
        hold(&board, &task);
        task
    };
    let first = held("w1", "First");
    let second = held("w3", "Second");
    let to_person = ledger.messages_for_person(project.id).unwrap();
    let notes = |task: &Task| {
        let all = ledger.messages_of(project.id).unwrap();
        all.into_iter().filter(|m| m.task_id == Some(task.id) && m.kind == MessageKind::Note).collect::<Vec<_>>()
    };
    assert!(notes(&first).is_empty() && notes(&second).is_empty());

    let run = hold_stop(&board, &first, true);
    let stage = stage_held(&board, &run, id("w2"), Party::Person, None, None);
    let (moved, _) = board.move_held_task(&you, &project, &run, id("w2"), stage, None).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Queued, Some(id("w2"))));
    // w3's own terminal: another pane than w1's.
    let run = cf_ledger::StopRun { pane_id: "w3's".into(), ..hold_stop_run(&board, &second) };
    ledger.protect_stop(&run).unwrap();
    assert!(ledger.record_stop_proof(&run, 1_000).unwrap());
    let stage = stage_held(&board, &run, id("w2"), Party::Person, None, None);
    let (lined, _) = board.move_held_task(&you, &project, &run, id("w2"), stage, None).unwrap();
    assert_eq!((lined.state, lined.assignee), (TaskState::Lined, Some(id("w2"))));

    assert_eq!(ledger.messages_for_person(project.id).unwrap(), to_person, "the person is written nothing");
    for (task, from, there) in
        [(&first, "w1", "It finishes there."), (&second, "w3", "It waits in @w2's line, and finishes there.")]
    {
        let label = task_label(task.id);
        let notes = notes(task);
        assert_eq!(
            notes.iter().map(|m| (m.to, m.from, m.body.clone(), m.read_at_ms.is_some())).collect::<Vec<_>>(),
            vec![(
                Party::Member(id(from)),
                Party::Board,
                format!("{label} is moved from @{from} to @w2, as the user asked: @{from} could not run it (Usage limit reached). {there}"),
                true
            )],
            "only the move's record, in the task's history"
        );
    }
    for name in ["w1", "w2", "w3"] {
        let unread = ledger.unread_for_member(id(name)).unwrap();
        assert!(unread.iter().all(|m| m.kind == MessageKind::Task), "{name}: {unread:?}");
    }
}

/// QM-05 step 5, given on from the line: T-9, held on w1 with a question it left waiting, is
/// moved by lead1 to w2, busy, and waits in w2's line; lead1 then gives it on to w3, busy too.
/// That ends the move's fact (no stale destination, no new refusal), w2 is given nothing, and
/// once w3 is free it is given T-9 once, with the move's re-brief from w1, its question still
/// open; later passes give it nobody again, and no stop is begun. The answer to w1's question
/// then reaches w3, which holds it, once.
#[test]
fn qm05_a_moved_task_given_on_from_the_line_ends_its_move_and_is_given_its_re_brief_once() {
    let (board, project, [l1, _l2, w1, w2, w3]) = two_leads_three_workers();
    let ledger = board.ledger();
    let id = |who: &Caller| member_of(who).id;
    let task = board.task_new_given(&l1, &project, "Build", "Write it.", "w1").unwrap();
    board.inbox(&w1, &project).unwrap();
    let open = board.ask(&w1, Some(task.id), "Which folder?").unwrap();
    let task = board.reread(task.id).unwrap();
    hold(&board, &task);
    let busy2 = board.task_new_given(&l1, &project, "Busy two", "", "w2").unwrap();
    let busy3 = board.task_new_given(&l1, &project, "Busy three", "", "w3").unwrap();
    assert_eq!((busy2.state, busy3.state), (TaskState::Queued, TaskState::Queued));
    let run = hold_stop(&board, &task, true);
    let stop = ledger.latest_stop(id(&w1), Some(task.id)).unwrap();
    let stage = stage_held(&board, &run, id(&w2), Party::Member(id(&l1)), None, None);
    let (moved, _) = board.move_held_task(&l1, &project, &run, id(&w2), stage, None).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Lined, Some(id(&w2))));
    let label = task_label(task.id);

    // Given on from w2's line to w3's: the move's fact ends with it.
    let (lined, member) = board.may_assign(&l1, &project, task.id, "w3").unwrap();
    let onward = board.assigned(&l1, &lined, &member).unwrap();
    assert_eq!((onward.state, onward.assignee), (TaskState::Lined, Some(id(&w3))));
    assert_eq!(ledger.refusal(id(&w1), Some(task.id)).unwrap(), None, "the move's fact ended");
    assert_eq!(ledger.task_refusal(task.id).unwrap(), None);
    assert!(ledger.member_refusals(id(&w1)).unwrap().is_empty());
    assert!(!ledger.task_held(task.id).unwrap());
    let given = |to: &Caller| written(&board, &project, &task, Party::Member(id(to)), MessageKind::Task);
    assert!(given(&w2).is_empty() && given(&w3).is_empty());
    board.give_next_in_line(id(&w3)).unwrap();
    assert!(given(&w3).is_empty(), "w3 is busy");

    // w3 done with its own: T-9 is given to w3, once, with the move's re-brief.
    board.inbox(&w3, &project).unwrap();
    board.task_finish(&w3, Some(busy3.id), "done").unwrap();
    board.accepted(board.may_accept(&l1, &project, busy3.id).unwrap().id).unwrap();
    for member in [&w1, &w2, &w3] {
        board.give_next_in_line(id(member)).unwrap();
    }
    let now = board.reread(task.id).unwrap();
    assert_eq!((now.state, now.assignee), (TaskState::Queued, Some(id(&w3))));
    let to_w3 = given(&w3);
    assert_eq!(to_w3.len(), 1, "{to_w3:?}");
    let mut brief = format!("Moved to you from @w1 — same task, same coordinator.\n\n{label}: Build\n\nWrite it.");
    brief.push_str("\n\n@w1 began this task and could not go on: look in the project's folder for changes it made, keep what is right, and go on from there.");
    brief.push_str(&format!(
        "\n\n@w1 asked {}, which waits for its answer: \"Which folder?\". Its answer comes to you.",
        message_label(open.id)
    ));
    assert_eq!((to_w3[0].body.as_str(), to_w3[0].from), (brief.as_str(), Party::Member(id(&l1))));
    assert_eq!(board.given_body(&now).unwrap(), brief);
    assert!(given(&w2).is_empty());
    assert_eq!(ledger.task_refusal(task.id).unwrap(), None);
    assert_eq!(ledger.latest_stop(id(&w1), Some(task.id)).unwrap(), stop);
    assert_eq!(ledger.latest_stop(id(&w2), Some(task.id)).unwrap(), None);
    assert_eq!(ledger.latest_stop(id(&w3), Some(task.id)).unwrap(), None);

    // The answer to w1's question reaches w3, once; w1 and w2 are written nothing of it.
    let answer = board.answer(&l1, &project, open.id, "src/").unwrap();
    assert_eq!((answer.to, answer.read_at_ms), (Party::Member(id(&w3)), None));
    for member in [&w1, &w2] {
        assert!(ledger.unread_for_member(id(member)).unwrap().iter().all(|m| m.task_id != Some(task.id)));
    }
    assert!(!board.question_waits(&ledger.message(open.id).unwrap().unwrap()).unwrap());
}

/// The task briefs `to` was given about `task`: each delivery of it.
fn deliveries(board: &Board, project: &Project, to: &Caller, task: &Task) -> Vec<String> {
    board
        .ledger()
        .messages_of(project.id)
        .unwrap()
        .into_iter()
        .filter(|m| {
            m.to == Party::Member(member_of(to).id) && m.kind == MessageKind::Task && m.task_id == Some(task.id)
        })
        .map(|m| m.body)
        .collect()
}

/// `BCC-A3`: T-2 waits in w2's line on T-1, which is cancelled. Its owner replaces T-1 with a
/// valid T-3, and corrects its brief, in one edit: its needs are [T-3], the unread warning about
/// T-1 is retired, and w2 is given nothing while T-3 is unfinished, or done and not accepted.
/// Once T-3 is accepted, T-2 is given to w2 exactly once, with its corrected brief.
#[test]
fn a_cancelled_need_replaced_holds_its_dependent_until_the_new_need_is_accepted_then_gives_it_once() {
    let l = leads(true);
    let (board, project, chief) = (&l.board, &l.project, l.chief());
    let t1 = board.task_new_given(chief, project, "Needed", "First.", "w1").unwrap();
    let t2 = board.task_new_given_as(chief, project, "Depends", "Old brief.", "w2", None, &[t1.id], None).unwrap();
    assert_eq!(t2.state, TaskState::Lined);
    board.task_cancel(chief, project, t1.id, None).unwrap();
    let warning = board.next_unread(member_of(chief).id, None).unwrap().unwrap();
    assert!(Board::is_cancel_note(&board.ledger().message(warning).unwrap().unwrap()));
    let t3 = board.task_new_given(chief, project, "Replacement", "Do it instead.", "w1").unwrap();

    let edited = board.task_edit(chief, project, t2.id, Some("  New brief.  "), Some(&[t3.id, t3.id])).unwrap();
    assert_eq!((edited.state, edited.assignee, edited.brief.as_str()), (TaskState::Lined, t2.assignee, "New brief."));
    assert_eq!(board.ledger().task_dependencies_of(t2.id).unwrap(), [t3.id]);
    assert!(board.ledger().message(warning).unwrap().unwrap().read_at_ms.is_some(), "nobody waits on T-1 now");
    assert!(deliveries(board, project, &l.w2, &t2).is_empty());

    // Unfinished, then done and not accepted yet: T-2 still waits, with nothing given.
    assert_eq!(board.inbox(&l.w1, project).unwrap().len(), 1);
    board.task_finish(&l.w1, Some(t3.id), "done").unwrap();
    assert_eq!(board.reread(t3.id).unwrap().state, TaskState::Done);
    assert_eq!(board.reread(t2.id).unwrap().state, TaskState::Lined);
    assert!(deliveries(board, project, &l.w2, &t2).is_empty());

    let accepted = board.may_accept(chief, project, t3.id).unwrap();
    board.accepted(accepted.id).unwrap();
    assert_eq!(board.reread(t2.id).unwrap().state, TaskState::Queued);
    let given = deliveries(board, project, &l.w2, &t2);
    assert_eq!(given.len(), 1, "{given:?}");
    assert!(given[0].contains("New brief.") && !given[0].contains("Old brief."), "{}", given[0]);
}

/// `BCC-A3`: a need that is already checked (or finished) is met, so an edit naming it gives the
/// task in line at once, exactly once.
#[test]
fn an_edit_to_a_checked_need_gives_the_task_in_line_at_once() {
    let l = leads(true);
    let (board, project, chief) = (&l.board, &l.project, l.chief());
    let t1 = board.task_new(chief, project, "Never done", "").unwrap();
    let t2 = board.task_new_given_as(chief, project, "Depends", "", "w2", None, &[t1.id], None).unwrap();
    let checked = board.task_new(chief, project, "Verified", "").unwrap();
    board.ledger().task_set_state(checked.id, TaskState::Checked, 1_000).unwrap();
    board.task_edit(chief, project, t2.id, None, Some(&[checked.id])).unwrap();
    assert_eq!(board.reread(t2.id).unwrap().state, TaskState::Queued);
    assert_eq!(deliveries(board, project, &l.w2, &t2).len(), 1);
}

/// `BCC-A3`: clearing every need of a task in line lets it go in its place in the line, once: a
/// task lined up after it for the same busy member waits behind it. The unread warning about its
/// cancelled need is retired.
#[test]
fn clearing_needs_lets_a_task_go_once_in_its_place_in_the_line() {
    let l = leads(true);
    let (board, project, chief) = (&l.board, &l.project, l.chief());
    let busy = board.task_new_given(chief, project, "Busy", "", "w2").unwrap();
    let t1 = board.task_new(chief, project, "Needed", "").unwrap();
    let first = board.task_new_given_as(chief, project, "First", "", "w2", None, &[t1.id], None).unwrap();
    let second = board.task_new_given(chief, project, "Second", "", "w2").unwrap();
    assert_eq!([first.state, second.state], [TaskState::Lined, TaskState::Lined]);
    board.task_cancel(chief, project, t1.id, None).unwrap();
    let warning = board.next_unread(member_of(chief).id, None).unwrap().unwrap();

    board.task_edit(chief, project, first.id, None, Some(&[])).unwrap();
    assert!(board.ledger().task_dependencies_of(first.id).unwrap().is_empty());
    assert!(board.ledger().message(warning).unwrap().unwrap().read_at_ms.is_some());
    // w2 is busy: both wait, and nothing more is given.
    assert_eq!(board.reread(first.id).unwrap().state, TaskState::Lined);
    assert!(deliveries(board, project, &l.w2, &first).is_empty());

    assert_eq!(board.inbox(&l.w2, project).unwrap().len(), 1);
    board.task_finish(&l.w2, Some(busy.id), "done").unwrap();
    let done = board.may_accept(chief, project, busy.id).unwrap();
    board.accepted(done.id).unwrap();
    assert_eq!(board.reread(first.id).unwrap().state, TaskState::Queued);
    assert_eq!(board.reread(second.id).unwrap().state, TaskState::Lined);
    assert_eq!(deliveries(board, project, &l.w2, &first).len(), 1);
    assert!(deliveries(board, project, &l.w2, &second).is_empty());
}

/// `BCC-A3`: a brief alone is corrected, its needs left as they are; both are corrected in one
/// edit. Only the person or the coordinator that owns the task edits it.
#[test]
fn an_edit_corrects_a_brief_alone_or_with_its_needs() {
    let l = leads(true);
    let (board, project, chief) = (&l.board, &l.project, l.chief());
    let need = board.task_new(chief, project, "Need", "").unwrap();
    let other = board.task_new(chief, project, "Other", "").unwrap();
    let task = board.task_new_with_needs(chief, project, "Task", "Old.", &[need.id], None).unwrap();

    let edited = board.task_edit(chief, project, task.id, Some("Brief only."), None).unwrap();
    assert_eq!((edited.brief.as_str(), edited.state), ("Brief only.", TaskState::Backlog));
    assert_eq!(board.ledger().task_dependencies_of(task.id).unwrap(), [need.id]);

    let edited = board.task_edit(&Caller::Person, project, task.id, Some("Both."), Some(&[other.id, need.id])).unwrap();
    assert_eq!(edited.brief, "Both.");
    assert_eq!(board.ledger().task_dependencies_of(task.id).unwrap(), [need.id, other.id]);
    // A lead edits what it gave: a task it wrote for its feature.
    let feature = give_feature(board, chief, project, &l.lead, "Feature", "");
    let its_own = board.task_new(&l.lead, project, "Its own", "Old.").unwrap();
    assert_eq!(its_own.parent_feature_id, Some(feature.id));
    assert_eq!(board.task_edit(&l.lead, project, its_own.id, Some("New."), None).unwrap().brief, "New.");
}

/// `BCC-A3`: each refusal changes nothing (the task, its needs, every message): a caller that
/// does not own the task, a need on another project, a cancelled need, a cycle of one, two or
/// three tasks, a task given out already or over, and an edit of nothing or of an empty brief.
/// Everything is checked before anything is written: a valid brief with an invalid need is kept
/// back whole.
#[test]
fn an_edit_refused_changes_nothing() {
    let (board, project, [lead1, lead2, w1, _w2, w3]) = two_leads_three_workers();
    let chief = board.caller(Some("p-chief")).unwrap();
    board.member_add(&Caller::Person, &project, "counsel1", MemberRole::Counsel, "pi", None, &[], "p-counsel").unwrap();
    let counsel = board.caller(Some("p-counsel")).unwrap();
    let other_project = board.project_add(&Caller::Person, "/work/elsewhere", None).unwrap();
    let elsewhere = board.task_new(&Caller::Person, &other_project, "Elsewhere", "").unwrap();
    // lead1's chain: a ← b ← c (c needs b, b needs a); `gone` cancelled.
    let a = board.task_new(&lead1, &project, "A", "Keep.").unwrap();
    let b = board.task_new_with_needs(&lead1, &project, "B", "", &[a.id], None).unwrap();
    let c = board.task_new_with_needs(&lead1, &project, "C", "", &[b.id], None).unwrap();
    let gone = board.task_new(&lead1, &project, "Gone", "").unwrap();
    board.task_cancel(&lead1, &project, gone.id, None).unwrap();

    let state = |id: i64| {
        (
            board.reread(id).unwrap(),
            board.ledger().task_dependencies_of(id).unwrap(),
            board.ledger().messages_of(project.id).unwrap(),
        )
    };
    let refused_unchanged = |caller: &Caller, id: i64, brief: Option<&str>, needs: Option<&[i64]>, says: &str| {
        let before = state(id);
        let error = board.task_edit(caller, &project, id, brief, needs).unwrap_err();
        assert!(error.to_string().contains(says), "{says:?} not in {error}");
        assert_eq!(state(id), before, "refused, yet changed: {error}");
    };
    let label = |task: &Task| task_label(task.id);

    // Not its owner: the other lead, the Chief (lead1 owns it), a worker, Counsel.
    let lead1s = format!("{} is lead1's to edit", label(&a));
    refused_unchanged(&lead2, a.id, Some("Mine."), None, &lead1s);
    refused_unchanged(&chief, a.id, Some("Mine."), None, &lead1s);
    for caller in [&w1, &counsel] {
        refused_unchanged(caller, a.id, Some("Mine."), None, "only the Chief, a lead or the person may edit a task");
    }
    // Needs: on another project, cancelled, itself, two- and three-task cycles. A valid brief
    // and a valid first need with them are kept back too.
    refused_unchanged(&lead1, c.id, Some("New."), Some(&[a.id, elsewhere.id]), "is not on this board");
    refused_unchanged(&lead1, c.id, Some("New."), Some(&[a.id, gone.id]), "is cancelled and cannot be a prerequisite");
    refused_unchanged(&lead1, a.id, Some("New."), Some(&[a.id]), "cannot depend on itself");
    refused_unchanged(&lead1, a.id, Some("New."), Some(&[b.id]), "dependency cycle");
    refused_unchanged(&lead1, a.id, Some("New."), Some(&[c.id]), "dependency cycle");
    // Nothing to edit; an empty brief.
    refused_unchanged(&lead1, a.id, None, None, "say what to edit");
    refused_unchanged(&lead1, a.id, Some("  "), None, "is empty");

    // Given out already, or over: queued, working, done, finished, cancelled.
    let out = board.task_new_given(&lead1, &project, "Out", "", &member_of(&w3).name).unwrap();
    let given_out = |state: TaskState| format!("{} is {}", label(&out), super::state_word(state));
    refused_unchanged(&lead1, out.id, Some("New."), None, &given_out(TaskState::Queued));
    board.inbox(&w3, &project).unwrap();
    refused_unchanged(&lead1, out.id, Some("New."), None, &given_out(TaskState::Working));
    board.task_finish(&w3, Some(out.id), "done").unwrap();
    refused_unchanged(&lead1, out.id, None, Some(&[]), &given_out(TaskState::Done));
    let accepted = board.may_accept(&lead1, &project, out.id).unwrap();
    board.accepted(accepted.id).unwrap();
    refused_unchanged(&lead1, out.id, None, Some(&[]), &given_out(TaskState::Finished));
    refused_unchanged(&lead1, gone.id, Some("New."), None, &format!("{} is cancelled", label(&gone)));
    // After all that, a valid edit of `a` still goes through: replacing edges makes no false cycle.
    board.task_edit(&lead1, &project, c.id, None, Some(&[a.id])).unwrap();
    assert_eq!(board.ledger().task_dependencies_of(c.id).unwrap(), [a.id]);
}

/// `BCC-A3`: a continuation (`--after`) keeps the task it continues. Its needs may change around
/// it; dropping it is refused while it is unfinished, and allowed once it is accepted, the
/// continuation kept. Once it was cancelled, dropping it ends the continuation, and the task in
/// line goes to its member at once.
#[test]
fn an_edit_keeps_the_continuation_until_the_task_it_continues_is_cancelled() {
    let l = leads(true);
    let (board, project, chief) = (&l.board, &l.project, l.chief());
    let prev = board.task_new_given(chief, project, "Prev", "", "w1").unwrap();
    let extra = board.task_new(chief, project, "Extra", "").unwrap();
    let after = board.task_new_after(chief, project, "After", "", prev.id, None, &[], None).unwrap();
    assert_eq!((after.state, after.continue_from_task_id), (TaskState::Lined, Some(prev.id)));

    let edited = board.task_edit(chief, project, after.id, None, Some(&[prev.id, extra.id])).unwrap();
    assert_eq!(edited.continue_from_task_id, Some(prev.id));
    assert_eq!(board.ledger().task_dependencies_of(after.id).unwrap(), [prev.id, extra.id]);
    let before = board.reread(after.id).unwrap();
    let error = board.task_edit(chief, project, after.id, None, Some(&[extra.id])).unwrap_err();
    let (p, a) = (task_label(prev.id), task_label(after.id));
    assert_eq!(
        error.to_string(),
        format!("{a} continues {p} (--after {p}) and must keep {p} in its needs while it is unfinished")
    );
    assert_eq!(board.reread(after.id).unwrap(), before);
    assert_eq!(board.ledger().task_dependencies_of(after.id).unwrap(), [prev.id, extra.id]);

    // Accepted: it may be dropped, and the continuation stays.
    board.inbox(&l.w1, project).unwrap();
    board.task_finish(&l.w1, Some(prev.id), "done").unwrap();
    let done = board.may_accept(chief, project, prev.id).unwrap();
    board.accepted(done.id).unwrap();
    let edited = board.task_edit(chief, project, after.id, None, Some(&[extra.id])).unwrap();
    assert_eq!((edited.state, edited.continue_from_task_id), (TaskState::Lined, Some(prev.id)));
    assert_eq!(board.ledger().task_dependencies_of(after.id).unwrap(), [extra.id]);

    // Cancelled: dropping it ends the continuation, and the task goes to w2 at once.
    let prev2 = board.task_new_given(chief, project, "Prev 2", "", "w2").unwrap();
    let after2 = board.task_new_after(chief, project, "After 2", "", prev2.id, None, &[], None).unwrap();
    board.task_cancel(chief, project, prev2.id, None).unwrap();
    let warnings: Vec<Message> =
        board.ledger().messages_of(project.id).unwrap().into_iter().filter(Board::is_cancel_note).collect();
    assert_eq!(warnings.iter().map(|m| m.task_id).collect::<Vec<_>>(), [Some(prev2.id)]);
    let warning = warnings[0].id;
    let edited = board.task_edit(chief, project, after2.id, None, Some(&[])).unwrap();
    assert_eq!((edited.state, edited.continue_from_task_id), (TaskState::Queued, None));
    assert_eq!(deliveries(board, project, &l.w2, &after2).len(), 1);
    assert!(board.ledger().message(warning).unwrap().unwrap().read_at_ms.is_some());
}

/// `BCC-03`: a continuation of a routed task nobody held yet waits in line, nobody's, with no
/// route of its own. Its task cancelled, an edit dropping it ends the continuation; the board then
/// gives it to nobody by itself (it has no member and no route), and its owner gives it with
/// `task assign`, once.
#[test]
fn a_nobodys_continuation_freed_by_an_edit_is_given_by_its_owner() {
    let l = leads(true);
    let (board, project, chief) = (&l.board, &l.project, l.chief());
    board.task_new_given(chief, project, "Busy", "", "w1").unwrap();
    let prev = board.task_new_routed(chief, project, "Prev", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!((prev.state, prev.assignee), (TaskState::Lined, None));
    let after = board.task_new_after(chief, project, "After", "", prev.id, None, &[], None).unwrap();
    assert_eq!((after.state, after.assignee, after.route), (TaskState::Lined, None, None));
    board.task_cancel(chief, project, prev.id, None).unwrap();

    let edited = board.task_edit(chief, project, after.id, None, Some(&[])).unwrap();
    assert_eq!((edited.state, edited.assignee, edited.continue_from_task_id), (TaskState::Lined, None, None));
    board.dispatch_all_free_slots(project.id).unwrap();
    assert_eq!(board.reread(after.id).unwrap().state, TaskState::Lined);
    assert!(deliveries(board, project, &l.w2, &after).is_empty());

    let (task, w2) = board.may_assign(chief, project, after.id, "w2").unwrap();
    board.assigned(chief, &task, &w2).unwrap();
    assert_eq!(board.reread(after.id).unwrap().state, TaskState::Queued);
    assert_eq!(deliveries(board, project, &l.w2, &after).len(), 1);
}

/// `BCC-01` / `BCC-A1` adapted `T-786` control scenario:
/// - Ordinary `Queued`, `Working`, `Waiting`, `Done`, reworked `Queued` (`result.is_some()` or
///   previously read/sent by `w1`), `GaveUp::Stopped`, `GaveUp::NotStarted`, stopped member,
///   quota/credit held (`QM-05`), unproven stop, active pending handoff, non-owner, same holder,
///   backups, and Lead/Chief/Counsel targets are all refused with nothing changed.
/// - `Board::may_assign` and `Board::assigned` still refuse `Queued` (both ordinary and exhausted).
/// - Once `Telling` exhausts (`Stuck` / `NotRead`) and the board marks `task.told && said_unreached`,
///   `may_assign_exhausted` + `move_exhausted_task` moves `T-1` to `w2`, delivered once, preserving
///   task ID, coordinator, ownership, `first_given_to`, `needs`, `continue_from_task_id`, unread
///   follow-up notes, and history, retiring `w1`'s unread task message with `Withheld::Replaced`
///   (NOT `read_at_ms`, never triggering `is_move_record` / `held_moved_brief`), and dispatching
///   `w1`'s next FIFO lined task.
#[test]
fn bcc01_exhausted_unread_reassignment_control_and_refusals() {
    use crate::delivery::GaveUp;
    use crate::telling::{Telling, Way, ENTER_AGAIN, TYPED_GRACE_MS};
    use crate::{ExhaustedDispatch, ExhaustedStage};
    use cf_ledger::{HandoffRequest, HandoffRun, StopRun};
    use cf_proto::Withheld;

    let (board, project, [l1, l2, w1, w2, _w3]) = two_leads_three_workers();
    let you = Caller::Person;
    let chief = board.caller(Some("p-chief")).unwrap();
    let w1_backup = board.member_backup(&you, &project, "w1", None, &runs_on("codex"), "p-w1b").unwrap();
    let w2_backup = board.member_backup(&you, &project, "w2", None, &runs_on("codex"), "p-w2b").unwrap();
    board.member_add(&you, &project, "counsel", MemberRole::Counsel, "pi", None, &[], "p-counsel").unwrap();

    // T-1 given to w1 (with an accepted prerequisite + continuation so we verify preservation).
    let prereq = board.task_new_given(&l1, &project, "Prereq", "Base.", "w2").unwrap();
    board.inbox(&w2, &project).unwrap();
    board.task_finish(&w2, Some(prereq.id), "ok").unwrap();
    let accepted = board.may_accept(&l1, &project, prereq.id).unwrap();
    board.accepted(accepted.id).unwrap();

    let t1 = board.task_new_given(&l1, &project, "Feature work", "Initial brief.", "w1").unwrap();
    board.ledger().task_dependencies_add(t1.id, &[prereq.id]).unwrap();
    board.ledger().task_set_continue_from(t1.id, Some(prereq.id)).unwrap();
    // Queue a second task in w1's line so freeing w1's slot dispatches it FIFO.
    let lined_on_w1 = board.task_new_given(&l1, &project, "Next on w1", "FIFO next.", "w1").unwrap();
    assert_eq!(lined_on_w1.state, TaskState::Lined);

    let sole_id = board.ledger().task_instructions(t1.id).unwrap()[0].id;

    // 1. Ordinary Queued (not exhausted): refused on both ordinary and exhausted paths!
    assert!(matches!(board.may_assign(&l1, &project, t1.id, "w2"), Err(BoardError::Refused(_))));
    assert!(matches!(board.assigned(&l1, &t1, member_of(&w2)), Err(BoardError::Refused(_))));
    assert!(matches!(
        board.may_assign_exhausted(&l1, &project, t1.id, "w2", ExhaustedDispatch::Telling(GaveUp::Stuck)),
        Err(BoardError::Refused(_))
    ));
    assert!(matches!(
        board.may_assign_exhausted(&l1, &project, t1.id, "w2", ExhaustedDispatch::StartFailed),
        Err(BoardError::Refused(_))
    ));

    // Advance Telling to NotStarted (GaveUp::Stuck), matching T-786's simulated 17,300 ms exhaustion,
    // and record the board's NotReached notice (`task.told = true`, `sole.said_unreached = true`).
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 250 }, 500, 0);
    telling.status(0, Some(cf_proto::ProgramState::Idle));
    let mut now = 1_000;
    assert_eq!(telling.next(now, Some(sole_id), false), crate::Step::TypeLine { upto: sole_id });
    telling.line_typed(now, sole_id);
    now += 250;
    assert_eq!(telling.next(now, Some(sole_id), false), crate::Step::PressEnter);
    telling.enter_pressed(now);
    for _ in 0..ENTER_AGAIN {
        now += TYPED_GRACE_MS;
        assert_eq!(telling.next(now, Some(sole_id), false), crate::Step::PressEnter);
        telling.enter_pressed(now);
    }
    now += TYPED_GRACE_MS;
    assert_eq!(telling.next(now, Some(sole_id), false), crate::Step::Nothing);
    let gave_up = telling.exhausted_unread(now, Some(sole_id)).expect("proven stuck");
    assert_eq!(gave_up, GaveUp::Stuck);
    assert!(board
        .tell_of(member_of(&w1).id, Some(t1.id), &Trouble::NotReached { why: "notified, but no turn started", gave_up })
        .unwrap());

    // Even when exhausted, ordinary `may_assign` and `assigned` STILL refuse `Queued`!
    assert!(matches!(board.may_assign(&l1, &project, t1.id, "w2"), Err(BoardError::Refused(_))));
    assert!(matches!(board.assigned(&l1, &board.reread(t1.id).unwrap(), member_of(&w2)), Err(BoardError::Refused(_))));

    // Refused proofs: Telling(Stopped) and Telling(NotStarted).
    for bad in [ExhaustedDispatch::Telling(GaveUp::Stopped), ExhaustedDispatch::Telling(GaveUp::NotStarted)] {
        assert!(matches!(board.may_assign_exhausted(&l1, &project, t1.id, "w2", bad), Err(BoardError::Refused(_))));
    }

    // Refused callers and targets: worker, non-owner (lead2, chief), same holder, backups, lead, chief, counsel.
    let proof = ExhaustedDispatch::Telling(GaveUp::Stuck);
    assert!(matches!(board.may_assign_exhausted(&w1, &project, t1.id, "w2", proof), Err(BoardError::NotAllowed(_))));
    for non_owner in [&l2, &chief] {
        assert!(matches!(
            board.may_assign_exhausted(non_owner, &project, t1.id, "w2", proof),
            Err(BoardError::Refused(_))
        ));
    }
    for bad_target in ["w1", w1_backup.name.as_str(), w2_backup.name.as_str(), "lead1", "lead2", "chief", "counsel"] {
        assert!(
            matches!(board.may_assign_exhausted(&l1, &project, t1.id, bad_target, proof), Err(BoardError::Refused(_))),
            "target {bad_target} should be refused"
        );
    }

    // Refused when holder is stopped (`GaveUp::Stopped` trap).
    board.ledger().member_set_stopped(member_of(&w1).id, true).unwrap();
    assert!(matches!(board.may_assign_exhausted(&l1, &project, t1.id, "w2", proof), Err(BoardError::Refused(_))));
    board.ledger().member_set_stopped(member_of(&w1).id, false).unwrap();

    // Refused when QM-05 quota/credit refusal is present on (w1, t1).
    let fact = hold(&board, &t1);
    assert!(matches!(board.may_assign_exhausted(&l1, &project, t1.id, "w2", proof), Err(BoardError::Refused(_))));
    board.ledger().refusal_end(fact.member_id, fact.task_id).unwrap();

    // Refused when an active in-flight pending handoff or unproven stop exists.
    let fake_run = StopRun {
        member_id: member_of(&w1).id,
        task_id: Some(t1.id),
        pane_id: "p-old".into(),
        run_gen: 1,
        host_open: board.ledger().host_open(),
    };
    let tmp_stage = board
        .ledger()
        .pending_handoff_stage(
            HandoffRequest {
                task_id: t1.id,
                from_member: member_of(&w1).id,
                to_member: member_of(&w2).id,
                why: "test",
                asked_by: l1.party(),
                run: HandoffRun::Begin(&fake_run),
                reservation: None,
            },
            None,
            None,
            1_000,
        )
        .unwrap();
    assert!(matches!(board.may_assign_exhausted(&l1, &project, t1.id, "w2", proof), Err(BoardError::Refused(_))));
    assert!(board.ledger().record_stop_proof(&fake_run, 1_000).unwrap());
    board.ledger().pending_handoff_discard(t1.id, tmp_stage).unwrap();

    // Add an unread follow-up Note directly on (w1, t1) to verify it folds via `brief_told` and
    // is retired with `Withheld::Replaced` (NOT `read_at_ms`).
    let note = board
        .ledger()
        .message_add(
            &NewMessage {
                project_id: project.id,
                to: Party::Member(member_of(&w1).id),
                from: l1.party(),
                task_id: Some(t1.id),
                kind: MessageKind::Note,
                body: "Also check edge cases.",
                reply_to: None,
            },
            1_000,
        )
        .unwrap();

    // Now person reassigns T-1 to free w2!
    let (checked, holder, target, sole) = board.may_assign_exhausted(&you, &project, t1.id, "w2", proof).unwrap();
    assert_eq!((checked.id, holder.id, target.id, sole.id), (t1.id, member_of(&w1).id, member_of(&w2).id, sole_id));

    let moved = board.move_exhausted_task(&you, &project, t1.id, "w2", proof, ExhaustedStage::None).unwrap();
    assert_eq!(moved.id, t1.id);
    assert_eq!(moved.state, TaskState::Queued);
    assert_eq!(moved.assignee, Some(member_of(&w2).id));
    assert_eq!(moved.given_by, Some(member_of(&l1).id));
    assert_eq!(board.owner_of(&moved).unwrap(), Party::Member(member_of(&l1).id));
    assert_eq!(moved.first_given_to, Some(member_of(&w1).id));
    assert_eq!(moved.continue_from_task_id, Some(prereq.id));
    assert_eq!(board.ledger().task_dependencies_of(t1.id).unwrap(), vec![prereq.id]);
    assert!(
        moved.brief.contains("Initial brief.") && moved.brief.contains("Also check edge cases."),
        "{}",
        moved.brief
    );

    // Old unread Task message and follow-up Note were retired with Withheld::Replaced (NOT read_at_ms!).
    let old_sole = board.ledger().message(sole_id).unwrap().unwrap();
    assert_eq!(old_sole.withheld, Some(Withheld::Replaced));
    assert_eq!(old_sole.read_at_ms, None);
    assert!(!old_sole.said_unreached);
    let old_note = board.ledger().message(note.id).unwrap().unwrap();
    assert_eq!(old_note.withheld, Some(Withheld::Replaced));
    assert_eq!(old_note.read_at_ms, None);

    // Delivered ONCE to w2, with clean initial task body (NOT QM-05's `held_moved_brief`!).
    let w2_deliveries = deliveries(&board, &project, &w2, &moved);
    assert_eq!(w2_deliveries.len(), 1);
    assert!(!w2_deliveries[0].contains("began this task"), "{}", w2_deliveries[0]);
    assert!(!w2_deliveries[0].contains("Moved to you from"), "{}", w2_deliveries[0]);
    assert!(w2_deliveries[0].contains("Also check edge cases."), "{}", w2_deliveries[0]);
    // `held_move_of` must remain `None` (audit note did NOT trigger `is_move_record`).
    assert!(board.held_move_of(&moved).unwrap().is_none());

    // Read Board audit note exists on history for w1; owning lead (l1) notified because person moved it;
    // person was NOT notified.
    let history = board.task_history(&moved).unwrap();
    assert!(history.iter().any(|m| {
        m.from == Party::Board
            && m.to == Party::Member(member_of(&w1).id)
            && m.reply_to == Some(sole_id)
            && m.read_at_ms.is_some()
    }));
    assert!(history.iter().any(|m| m.from == Party::Board
        && m.to == Party::Member(member_of(&l1).id)
        && m.body.contains("reassigned from @w1 to @w2")));
    assert!(!history.iter().any(|m| m.from == Party::Board && m.to == Party::Person && m.body.contains("reassigned")));

    // w1's freed slot automatically dispatched its next FIFO lined task!
    let next_on_w1 = board.reread(lined_on_w1.id).unwrap();
    assert_eq!(next_on_w1.state, TaskState::Queued);
    assert_eq!(next_on_w1.assignee, Some(member_of(&w1).id));
    assert_eq!(deliveries(&board, &project, &w1, &next_on_w1).len(), 1);

    // T-786 control assertions on unmoved task (`next_on_w1`) & reworked task:
    // Working, Waiting, Done, and reworked Queued (`result.is_some()`) are ALL refused!
    board.inbox(&w1, &project).unwrap();
    assert_eq!(board.reread(next_on_w1.id).unwrap().state, TaskState::Working);
    assert!(matches!(
        board.may_assign_exhausted(&l1, &project, next_on_w1.id, "w3", proof),
        Err(BoardError::Refused(_))
    ));

    board.ask(&w1, Some(next_on_w1.id), "Need input?").unwrap();
    assert_eq!(board.reread(next_on_w1.id).unwrap().state, TaskState::Waiting);
    assert!(matches!(
        board.may_assign_exhausted(&l1, &project, next_on_w1.id, "w3", proof),
        Err(BoardError::Refused(_))
    ));
    let q_id = board.ledger().unanswered_questions_on_task(next_on_w1.id).unwrap()[0].id;
    board.answer(&l1, &project, q_id, "Proceed.").unwrap();
    board.inbox(&w1, &project).unwrap();
    board.task_finish(&w1, Some(next_on_w1.id), "First try.").unwrap();
    assert_eq!(board.reread(next_on_w1.id).unwrap().state, TaskState::Done);
    assert!(matches!(
        board.may_assign_exhausted(&l1, &project, next_on_w1.id, "w3", proof),
        Err(BoardError::Refused(_))
    ));

    // Rework puts task back into `Queued` with a new unread `MessageKind::Task`, but `result.is_some()`
    // and earlier messages were read/sent by w1 -> MUST be refused even if delivery later exhausts!
    board.rework(&l1, &project, next_on_w1.id, "Fix bug.").unwrap();
    assert_eq!(board.reread(next_on_w1.id).unwrap().state, TaskState::Queued);
    assert!(board
        .tell_of(member_of(&w1).id, Some(next_on_w1.id), &Trouble::NotReached { why: "stuck", gave_up: GaveUp::Stuck })
        .unwrap());
    assert!(matches!(
        board.may_assign_exhausted(&l1, &project, next_on_w1.id, "w3", ExhaustedDispatch::Telling(GaveUp::Stuck)),
        Err(BoardError::Refused(_))
    ));
    assert!(matches!(
        board.may_assign_exhausted(&l1, &project, next_on_w1.id, "w3", ExhaustedDispatch::BoardLink),
        Err(BoardError::Refused(_))
    ));
}

/// `BCC-01` / `BCC-A1`: reassigning to a busy worker parks `Lined` with 0 messages and delivers
/// cleanly once the busy worker's slot frees; `BoardLink` does not require `task.told`/`said_unreached`,
/// and `StartFailed` + `NotRead` both work; owning coordinator moving its own task receives no echo.
#[test]
fn bcc01_busy_target_lines_without_moved_brief_and_all_proof_variants_work() {
    use crate::delivery::GaveUp;
    use crate::{ExhaustedDispatch, ExhaustedStage};

    let (board, project, [l1, _l2, w1, w2, w3]) = two_leads_three_workers();
    // Make w2 busy with its own task.
    let busy = board.task_new_given(&l1, &project, "Busy", "Hold w2.", "w2").unwrap();
    board.inbox(&w2, &project).unwrap();

    // T-2 on w1: BoardLink proof (note: `tell_of_board_link` does NOT set `task.told`/`said_unreached`).
    let t2 = board.task_new_given(&l1, &project, "Link task", "Link brief.", "w1").unwrap();
    assert!(!t2.told);
    let moved = board
        .move_exhausted_task(&l1, &project, t2.id, "w2", ExhaustedDispatch::BoardLink, ExhaustedStage::None)
        .unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Lined, Some(member_of(&w2).id)));
    assert_eq!(deliveries(&board, &project, &w2, &moved).len(), 0);
    // Lead1 moved its own task -> zero echo note to Lead1!
    assert!(!board
        .task_history(&moved)
        .unwrap()
        .iter()
        .any(|m| m.from == Party::Board && m.to == Party::Member(member_of(&l1).id) && m.body.contains("reassigned")));

    // Accept w2's busy task -> T-2 dispatches once from the line with clean initial body (no QM-05 re-brief!).
    board.task_finish(&w2, Some(busy.id), "done").unwrap();
    board.accepted(busy.id).unwrap();
    assert_eq!(board.reread(t2.id).unwrap().state, TaskState::Queued);
    let w2_msgs = deliveries(&board, &project, &w2, &moved);
    assert_eq!(w2_msgs.len(), 1);
    assert!(!w2_msgs[0].contains("began this task"), "{}", w2_msgs[0]);
    assert!(w2_msgs[0].contains("Link brief."), "{}", w2_msgs[0]);

    // T-3 on w1: StartFailed proof -> moves to free w3 once.
    let t3 = board.task_new_given(&l1, &project, "Start fail", "Brief 3.", "w1").unwrap();
    board
        .tell_of(
            member_of(&w1).id,
            Some(t3.id),
            &Trouble::NotReached { why: "not installed", gave_up: GaveUp::NotStarted },
        )
        .unwrap();
    let moved3 = board
        .move_exhausted_task(&l1, &project, t3.id, "w3", ExhaustedDispatch::StartFailed, ExhaustedStage::None)
        .unwrap();
    assert_eq!((moved3.state, moved3.assignee), (TaskState::Queued, Some(member_of(&w3).id)));
    assert_eq!(deliveries(&board, &project, &w3, &moved3).len(), 1);

    // T-3 on w3: Telling(NotRead) -> moves back to free w1 once (chained reassignment).
    board
        .tell_of(
            member_of(&w3).id,
            Some(t3.id),
            &Trouble::NotReached { why: "notified twice without reading its inbox", gave_up: GaveUp::NotRead },
        )
        .unwrap();
    let moved3_again = board
        .move_exhausted_task(
            &l1,
            &project,
            t3.id,
            "w1",
            ExhaustedDispatch::Telling(GaveUp::NotRead),
            ExhaustedStage::None,
        )
        .unwrap();
    assert_eq!((moved3_again.state, moved3_again.assignee), (TaskState::Queued, Some(member_of(&w1).id)));
    assert_eq!(moved3_again.first_given_to, Some(member_of(&w1).id));
    assert_eq!(deliveries(&board, &project, &w1, &moved3_again).len(), 2); // 1 replaced + 1 live
    assert_eq!(board.ledger().task_instructions(t3.id).unwrap().len(), 1);

    // Nit 2: T-3 gets stuck AGAIN on w1 (`w1 -> w3 -> w1 -> w2`). The prior read `Party::Board`
    // audit note addressed to w1 on T-3 must NOT block reassigning off w1 a second time.
    // Free w2's slot from T-2 first so T-3 dispatches immediately to w2.
    board.inbox(&w2, &project).unwrap();
    board.task_finish(&w2, Some(t2.id), "done 2").unwrap();
    board.accepted(t2.id).unwrap();
    board
        .tell_of(
            member_of(&w1).id,
            Some(t3.id),
            &Trouble::NotReached { why: "notified, but no turn started", gave_up: GaveUp::Stuck },
        )
        .unwrap();
    let moved3_third = board
        .move_exhausted_task(
            &l1,
            &project,
            t3.id,
            "w2",
            ExhaustedDispatch::Telling(GaveUp::Stuck),
            ExhaustedStage::None,
        )
        .unwrap();
    assert_eq!((moved3_third.state, moved3_third.assignee), (TaskState::Queued, Some(member_of(&w2).id)));
    assert_eq!(deliveries(&board, &project, &w2, &moved3_third).len(), 1);
    assert_eq!(board.ledger().task_instructions(t3.id).unwrap().len(), 1);
}

/// `BCC-01`: `move_exhausted_task` with a staged `StopGuard` handoff refuses while the stop is
/// unproven or stale, and commits + finishes the stage atomically once proven.
#[test]
fn bcc01_move_exhausted_task_requires_proven_staged_stop_when_staged() {
    use crate::delivery::GaveUp;
    use crate::{ExhaustedDispatch, ExhaustedStage};
    use cf_ledger::{HandoffRequest, HandoffRun, StopRun};

    let (board, project, [l1, _l2, w1, w2, _w3]) = two_leads_three_workers();
    let t1 = board.task_new_given(&l1, &project, "Staged", "Brief.", "w1").unwrap();
    board
        .tell_of(member_of(&w1).id, Some(t1.id), &Trouble::NotReached { why: "stuck", gave_up: GaveUp::Stuck })
        .unwrap();
    let proof = ExhaustedDispatch::Telling(GaveUp::Stuck);
    let run = StopRun {
        member_id: member_of(&w1).id,
        task_id: Some(t1.id),
        pane_id: "pane-1".into(),
        run_gen: 1,
        host_open: board.ledger().host_open(),
    };
    let stage = board
        .ledger()
        .pending_handoff_stage(
            HandoffRequest {
                task_id: t1.id,
                from_member: member_of(&w1).id,
                to_member: member_of(&w2).id,
                why: proof.handoff_why(),
                asked_by: l1.party(),
                run: HandoffRun::Begin(&run),
                reservation: None,
            },
            None,
            None,
            1_000,
        )
        .unwrap();
    // Unproven stop -> refused, nothing changed.
    assert!(matches!(
        board.move_exhausted_task(
            &l1,
            &project,
            t1.id,
            "w2",
            proof,
            ExhaustedStage::Live { stage_id: stage, run: &run },
        ),
        Err(BoardError::Refused(_))
    ));
    assert_eq!(board.reread(t1.id).unwrap().assignee, Some(member_of(&w1).id));
    assert!(deliveries(&board, &project, &w2, &t1).is_empty());

    // Record stop proof -> wrong stage id still refused; matching stage commits and clears stage.
    assert!(board.ledger().record_stop_proof(&run, 1_000).unwrap());
    assert!(matches!(
        board.move_exhausted_task(
            &l1,
            &project,
            t1.id,
            "w2",
            proof,
            ExhaustedStage::Live { stage_id: stage + 99, run: &run },
        ),
        Err(BoardError::Refused(_))
    ));
    let moved = board
        .move_exhausted_task(&l1, &project, t1.id, "w2", proof, ExhaustedStage::Live { stage_id: stage, run: &run })
        .unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Queued, Some(member_of(&w2).id)));
    assert_eq!(deliveries(&board, &project, &w2, &moved).len(), 1);
    assert!(board.ledger().pending_handoff_get(t1.id).unwrap().is_none());
}

/// `BCC-01`: every eligible [`ExhaustedDispatch`] variant round-trips cleanly through its
/// shared handoff `why` string, while unrelated handoff reasons never match.
#[test]
fn bcc01_exhausted_dispatch_why_round_trip() {
    use crate::delivery::GaveUp;
    use crate::ExhaustedDispatch;

    for proof in [
        ExhaustedDispatch::Telling(GaveUp::Stuck),
        ExhaustedDispatch::Telling(GaveUp::NotRead),
        ExhaustedDispatch::StartFailed,
        ExhaustedDispatch::BoardLink,
    ] {
        let why = proof.handoff_why();
        assert_eq!(ExhaustedDispatch::from_handoff_why(why), Some(proof), "why = {why}");
    }
    for non_bcc in ["", "quota reached", "switched to backup by the user", "exhausted delivery (unknown)"] {
        assert_eq!(ExhaustedDispatch::from_handoff_why(non_bcc), None, "non_bcc = {non_bcc}");
    }
}

/// `BCC-01`: a proven blocked BCC stage permits retrying reassignment even while the holder is
/// stopped (after `team stop`), dispatching 0 tasks to the stopped holder; without a proven
/// blocked BCC stage, a stopped holder stays refused. Also verifies `reassignment_blocked_notice`
/// never calls the target worker a "backup".
#[test]
fn bcc01_proven_blocked_retry_allows_stopped_holder_and_notice_never_says_backup() {
    use crate::delivery::GaveUp;
    use crate::{ExhaustedDispatch, ExhaustedStage};
    use cf_ledger::{HandoffOutcome, HandoffRequest, HandoffRun, StopRun};

    let (board, project, [l1, _l2, w1, w2, _w3]) = two_leads_three_workers();
    let w1_id = member_of(&w1).id;
    let w2_id = member_of(&w2).id;
    let t1 = board.task_new_given(&l1, &project, "Stuck", "Brief 1.", "w1").unwrap();
    let lined_on_w1 = board.task_new_given(&l1, &project, "Queued behind", "Brief 2.", "w1").unwrap();
    assert_eq!(lined_on_w1.state, TaskState::Lined);

    let proof = ExhaustedDispatch::Telling(GaveUp::Stuck);
    board.tell_of(w1_id, Some(t1.id), &Trouble::NotReached { why: "stuck", gave_up: GaveUp::Stuck }).unwrap();

    // Ordinary stopped holder (no blocked BCC stage) is refused by `exhausted_holder` and `may_assign_exhausted`.
    board.ledger().member_set_stopped(w1_id, true).unwrap();
    assert!(matches!(board.exhausted_holder(&l1, &project, t1.id), Err(BoardError::Refused(_))));
    assert!(matches!(board.may_assign_exhausted(&l1, &project, t1.id, "w2", proof), Err(BoardError::Refused(_))));
    board.ledger().member_set_stopped(w1_id, false).unwrap();

    // Stage and block a BCC-01 handoff, and verify `reassignment_blocked_notice` wording.
    let run = StopRun {
        member_id: w1_id,
        task_id: Some(t1.id),
        pane_id: "pane-blocked".into(),
        run_gen: 1,
        host_open: board.ledger().host_open(),
    };
    let old_stage = board
        .ledger()
        .pending_handoff_stage(
            HandoffRequest {
                task_id: t1.id,
                from_member: w1_id,
                to_member: w2_id,
                why: proof.handoff_why(),
                asked_by: l1.party(),
                run: HandoffRun::Begin(&run),
                reservation: None,
            },
            None,
            None,
            1_000,
        )
        .unwrap();
    board.ledger().pending_handoff_finish(t1.id, old_stage, HandoffOutcome::Blocked, None, 1_100).unwrap();
    board.reassignment_blocked_notice(w1_id, t1.id, "w2", proof.handoff_why()).unwrap();
    let notices: Vec<_> = board
        .ledger()
        .messages_of(project.id)
        .unwrap()
        .into_iter()
        .filter(|m| m.from == Party::Board && m.task_id == Some(t1.id) && m.body.contains("NOT reassigned"))
        .collect();
    assert_eq!(notices.len(), 2); // person + l1
    for notice in &notices {
        assert!(notice.body.contains("was NOT reassigned to @w2 (exhausted delivery (stuck))"), "{}", notice.body);
        assert!(!notice.body.contains("backup"), "must never mention backup: {}", notice.body);
    }

    // Operator stops w1 and proves the stop.
    board.ledger().member_set_stopped(w1_id, true).unwrap();
    assert!(matches!(board.exhausted_holder(&l1, &project, t1.id), Err(BoardError::Refused(_))));
    assert!(board.ledger().record_stop_proof(&run, 1_200).unwrap());

    // Now `exhausted_holder` and `may_assign_exhausted` allow the stopped holder via the proven blocked stage!
    let (_, _, proven) = board.exhausted_holder(&l1, &project, t1.id).unwrap();
    assert_eq!(proven, Some((proof, old_stage, run.clone())));
    board.may_assign_exhausted(&l1, &project, t1.id, "w2", proof).unwrap();

    // Joining the proven stop and committing with `ExhaustedStage::ProvenRetry` succeeds while w1 stays stopped!
    let new_stage = board
        .ledger()
        .pending_handoff_stage(
            HandoffRequest {
                task_id: t1.id,
                from_member: w1_id,
                to_member: w2_id,
                why: proof.handoff_why(),
                asked_by: l1.party(),
                run: HandoffRun::Join(&run),
                reservation: None,
            },
            Some(old_stage),
            None,
            1_300,
        )
        .unwrap();
    let moved = board
        .move_exhausted_task(
            &l1,
            &project,
            t1.id,
            "w2",
            proof,
            ExhaustedStage::ProvenRetry { stage_id: new_stage, run: &run },
        )
        .unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Queued, Some(w2_id)));
    assert_eq!(deliveries(&board, &project, &w2, &moved).len(), 1);
    assert!(board.ledger().pending_handoff_get(t1.id).unwrap().is_none());
    // Stopped w1's lined task stays Lined with 0 deliveries!
    let still_lined = board.reread(lined_on_w1.id).unwrap();
    assert_eq!((still_lined.state, still_lined.assignee), (TaskState::Lined, Some(w1_id)));
    assert!(deliveries(&board, &project, &w1, &still_lined).is_empty());
}

/// `TO-02`/`TO-04`: worker execution outcomes are recorded explicitly (never inferred from free
/// text), preserved or overridden at `accepted_with_outcome`, cleared on rework/cancel, hold
/// `--needs` dependents on `partial`/`blocked` while unrelated tasks dispatch, notify each
/// dependent's owner with `BCC-02`/`BCC-03` refresh/retire semantics, and dispatch resolved
/// dependents exactly once.
#[test]
fn to02_worker_outcomes_hold_dependents_notify_owners_and_allow_accept_override() {
    use cf_proto::TaskOutcome;

    let (board, project, [l1, _l2, w1, w2, w3]) = two_leads_three_workers();
    let chief = board.caller(Some("p-chief")).unwrap();
    let outcome_notes = || -> Vec<Message> {
        board.ledger().messages_of(project.id).unwrap().into_iter().filter(Board::is_outcome_note).collect()
    };

    // Free-text "BLOCKED" with omitted outcome MUST record `Success` (never infer from text).
    let text_only = board.task_new_given(&chief, &project, "Text only", "Do it.", "w1").unwrap();
    board.inbox(&w1, &project).unwrap();
    let done = board.task_finish_with_outcome(&w1, Some(text_only.id), "BLOCKED on push", None).unwrap();
    assert_eq!((done.state, done.outcome), (TaskState::Done, Some(TaskOutcome::Success)));
    let result_msg = board
        .ledger()
        .task_messages(text_only.id)
        .unwrap()
        .into_iter()
        .find(|m| m.kind == MessageKind::Result)
        .unwrap();
    assert_eq!(result_msg.body, format!("{} is done: BLOCKED on push", task_label(text_only.id)));
    let accepted = board.accepted_with_outcome(text_only.id, None).unwrap();
    assert_eq!((accepted.state, accepted.outcome), (TaskState::Finished, Some(TaskOutcome::Success)));

    // Explicit `Blocked`, cleared on rework, then `Partial` holding dependents owned by Chief & l1.
    let prereq = board.task_new_given(&chief, &project, "Prereq", "Build base.", "w1").unwrap();
    board.inbox(&w1, &project).unwrap();
    let done_blocked =
        board.task_finish_with_outcome(&w1, Some(prereq.id), "Push denied", Some(TaskOutcome::Blocked)).unwrap();
    assert_eq!((done_blocked.state, done_blocked.outcome), (TaskState::Done, Some(TaskOutcome::Blocked)));
    let blocked_msg =
        board.ledger().task_messages(prereq.id).unwrap().into_iter().rfind(|m| m.kind == MessageKind::Result).unwrap();
    assert_eq!(blocked_msg.body, format!("{} is done (blocked): Push denied", task_label(prereq.id)));

    // Rework clears outcome back to `None`.
    let reworked = board.rework(&chief, &project, prereq.id, "Try another way").unwrap();
    assert_eq!((reworked.state, reworked.outcome), (TaskState::Queued, None));
    board.inbox(&w1, &project).unwrap();

    // Two dependents owned by different coordinators (Chief and lead1), plus an unrelated lined task on w1.
    let dep_chief = board
        .task_new_given_as(&chief, &project, "Chief dep", "After prereq.", "w2", None, &[prereq.id], None)
        .unwrap();
    let dep_lead =
        board.task_new_given_as(&l1, &project, "Lead dep", "After prereq.", "w3", None, &[prereq.id], None).unwrap();
    let unrelated = board.task_new_given(&chief, &project, "Unrelated", "Go next.", "w1").unwrap();
    assert_eq!(
        (dep_chief.state, dep_lead.state, unrelated.state),
        (TaskState::Lined, TaskState::Lined, TaskState::Lined)
    );

    let done_partial =
        board.task_finish_with_outcome(&w1, Some(prereq.id), "Half done", Some(TaskOutcome::Partial)).unwrap();
    assert_eq!((done_partial.state, done_partial.outcome), (TaskState::Done, Some(TaskOutcome::Partial)));

    // Accept without override preserves `Partial`, holds both dependents, notifies each owner,
    // and STILL dispatches unrelated `unrelated` onto freed w1!
    let finished = board.accepted_with_outcome(prereq.id, None).unwrap();
    assert_eq!((finished.state, finished.outcome), (TaskState::Finished, Some(TaskOutcome::Partial)));
    assert_eq!(board.reread(unrelated.id).unwrap().state, TaskState::Queued);
    assert_eq!(deliveries(&board, &project, &w1, &unrelated).len(), 1);
    assert_eq!(board.reread(dep_chief.id).unwrap().state, TaskState::Lined);
    assert_eq!(board.reread(dep_lead.id).unwrap().state, TaskState::Lined);
    assert!(deliveries(&board, &project, &w2, &dep_chief).is_empty());
    assert!(deliveries(&board, &project, &w3, &dep_lead).is_empty());

    // Subsequent dispatches and reassigning dep_chief do NOT release held dependents.
    board.dispatch_all_free_slots(project.id).unwrap();
    assert_eq!(board.reread(dep_chief.id).unwrap().state, TaskState::Lined);
    assert!(deliveries(&board, &project, &w2, &dep_chief).is_empty());

    // Separate outcome-held notices went to Chief (for dep_chief) and l1 (for dep_lead).
    let notes = outcome_notes();
    assert_eq!(notes.len(), 2, "{notes:?}");
    let chief_note = notes.iter().find(|m| m.to == Party::Member(member_of(&chief).id)).unwrap();
    let lead_note = notes.iter().find(|m| m.to == Party::Member(member_of(&l1).id)).unwrap();
    assert_eq!(
        chief_note.body,
        text::outcome_still_needed_body(&task_label(prereq.id), TaskOutcome::Partial, &[task_label(dep_chief.id)])
    );
    assert_eq!(
        lead_note.body,
        text::outcome_still_needed_body(&task_label(prereq.id), TaskOutcome::Partial, &[task_label(dep_lead.id)])
    );

    // Editing dep_chief's needs away retires Chief's unread notice (leaving l1's unread!) and
    // dispatches dep_chief exactly once.
    let edited = board.task_edit(&chief, &project, dep_chief.id, None, Some(&[])).unwrap();
    assert_eq!(edited.state, TaskState::Queued);
    assert_eq!(deliveries(&board, &project, &w2, &dep_chief).len(), 1);
    assert!(board.ledger().message(chief_note.id).unwrap().unwrap().read_at_ms.is_some());
    assert!(board.ledger().message(lead_note.id).unwrap().unwrap().read_at_ms.is_none());

    // Cancelling dep_lead retires l1's unread notice.
    board.task_cancel(&l1, &project, dep_lead.id, None).unwrap();
    assert!(board.ledger().message(lead_note.id).unwrap().unwrap().read_at_ms.is_some());

    // Accept override: default Success overridden to Blocked holds dependent; Blocked overridden
    // to Success releases dependent exactly once.
    board.inbox(&w2, &project).unwrap();
    board.task_finish(&w2, Some(dep_chief.id), "ok").unwrap();
    board.accepted(dep_chief.id).unwrap();

    let override_block = board.task_new_given(&chief, &project, "Override block", "Do.", "w2").unwrap();
    let held_dep =
        board.task_new_given_as(&chief, &project, "Held dep", "Wait.", "w3", None, &[override_block.id], None).unwrap();
    board.inbox(&w2, &project).unwrap();
    board.task_finish(&w2, Some(override_block.id), "Claimed done").unwrap();
    let acc_blocked = board.accepted_with_outcome(override_block.id, Some(TaskOutcome::Blocked)).unwrap();
    assert_eq!(acc_blocked.outcome, Some(TaskOutcome::Blocked));
    assert_eq!(board.reread(held_dep.id).unwrap().state, TaskState::Lined);
    assert!(deliveries(&board, &project, &w3, &held_dep).is_empty());

    let override_ok = board.task_new_given(&chief, &project, "Override ok", "Do.", "w2").unwrap();
    let released_dep =
        board.task_new_given_as(&chief, &project, "Released dep", "Go.", "w3", None, &[override_ok.id], None).unwrap();
    board.inbox(&w2, &project).unwrap();
    board.task_finish_with_outcome(&w2, Some(override_ok.id), "Minor caveat", Some(TaskOutcome::Blocked)).unwrap();
    let acc_ok = board.accepted_with_outcome(override_ok.id, Some(TaskOutcome::Success)).unwrap();
    assert_eq!(acc_ok.outcome, Some(TaskOutcome::Success));
    assert_eq!(board.reread(released_dep.id).unwrap().state, TaskState::Queued);
    assert_eq!(deliveries(&board, &project, &w3, &released_dep).len(), 1);

    // Cancelling a Done task clears its recorded outcome back to `None`.
    let cancel_done = board.task_new_given(&chief, &project, "Cancel done", "Do.", "w2").unwrap();
    board.inbox(&w2, &project).unwrap();
    board.task_finish_with_outcome(&w2, Some(cancel_done.id), "Blocked", Some(TaskOutcome::Blocked)).unwrap();
    assert_eq!(board.reread(cancel_done.id).unwrap().outcome, Some(TaskOutcome::Blocked));
    let (cancelled, _) = board.task_cancel(&chief, &project, cancel_done.id, Some("dropped")).unwrap();
    assert_eq!((cancelled.state, cancelled.outcome), (TaskState::Cancelled, None));
}

/// `TO-02`/`TO-04`: Lead features finished with `partial`/`blocked` hold dependents BEFORE
/// `task check` runs, notify dependent owners, update unread notices on `task check` outcome
/// change, release dependents once Chief overrides `--outcome success` on `task check`, and clear
/// outcome + retire unread notices on `rework`.
#[test]
fn to02_lead_feature_outcomes_hold_before_check_and_release_on_check_override_or_rework() {
    use cf_proto::TaskOutcome;

    let (board, project, [l1, l2, w1, w2, w3]) = two_leads_three_workers();
    let chief = board.caller(Some("p-chief")).unwrap();
    let outcome_notes_for = |tid: i64| -> Vec<Message> {
        board.ledger().task_messages(tid).unwrap().into_iter().filter(Board::is_outcome_note).collect()
    };

    // `two_leads_three_workers` already gave `lead1` an active feature (`T-1`).
    let f1 = board.ledger().open_task_of(member_of(&l1).id).unwrap().unwrap();
    let dep1 = board.task_new_given_as(&chief, &project, "Dep 1", "After F1.", "w1", None, &[f1.id], None).unwrap();
    let dep2 = board.task_new_given_as(&l2, &project, "Dep 2", "After F1.", "w2", None, &[f1.id], None).unwrap();
    let f_next = board.task_new_given(&chief, &project, "Feature next", "Next on lead1.", "lead1").unwrap();
    assert_eq!((dep1.state, dep2.state, f_next.state), (TaskState::Lined, TaskState::Lined, TaskState::Lined));

    // Lead finishes F1 as `partial` (enters `Finished` before `task check` runs).
    let finished = board
        .task_finish_with_outcome(&l1, Some(f1.id), "Core done; docs pending", Some(TaskOutcome::Partial))
        .unwrap();
    assert_eq!((finished.state, finished.outcome), (TaskState::Finished, Some(TaskOutcome::Partial)));
    // Result message mentions `(partial)`, lead1 gets next feature f_next, dependents stay Lined!
    let res = board.ledger().task_messages(f1.id).unwrap().into_iter().find(|m| m.kind == MessageKind::Result).unwrap();
    assert!(
        res.body.starts_with(&format!("{} is finished (partial) by its lead, lead1:", task_label(f1.id))),
        "{}",
        res.body
    );
    assert_eq!(board.reread(f_next.id).unwrap().state, TaskState::Queued);
    assert_eq!(
        (board.reread(dep1.id).unwrap().state, board.reread(dep2.id).unwrap().state),
        (TaskState::Lined, TaskState::Lined)
    );
    assert!(deliveries(&board, &project, &w1, &dep1).is_empty());
    assert!(deliveries(&board, &project, &w2, &dep2).is_empty());

    let notes = outcome_notes_for(f1.id);
    assert_eq!(notes.len(), 2);
    assert!(notes.iter().all(|m| m.read_at_ms.is_none() && m.body.contains("outcome partial")));

    // Chief checks F1 overriding to `blocked`: unread notices update in place (still 2, not 4!),
    // dependents remain Lined.
    let checked_blocked =
        board.task_check_with_outcome(&chief, &project, f1.id, "Still blocked", Some(TaskOutcome::Blocked)).unwrap();
    assert_eq!((checked_blocked.state, checked_blocked.outcome), (TaskState::Checked, Some(TaskOutcome::Blocked)));
    let notes_after_block = outcome_notes_for(f1.id);
    assert_eq!(notes_after_block.len(), 2, "must refresh in place without duplicates");
    assert!(notes_after_block.iter().all(|m| m.read_at_ms.is_none() && m.body.contains("outcome blocked")));
    assert_eq!(
        (board.reread(dep1.id).unwrap().state, board.reread(dep2.id).unwrap().state),
        (TaskState::Lined, TaskState::Lined)
    );

    // Chief re-checks F1 overriding to `success`: unread notices are retired and both dependents
    // dispatch exactly once!
    let checked_ok = board
        .task_check_with_outcome(&chief, &project, f1.id, "Verified complete", Some(TaskOutcome::Success))
        .unwrap();
    assert_eq!((checked_ok.state, checked_ok.outcome), (TaskState::Checked, Some(TaskOutcome::Success)));
    assert!(outcome_notes_for(f1.id).iter().all(|m| m.read_at_ms.is_some()));
    assert_eq!(
        (board.reread(dep1.id).unwrap().state, board.reread(dep2.id).unwrap().state),
        (TaskState::Queued, TaskState::Queued)
    );
    assert_eq!(deliveries(&board, &project, &w1, &dep1).len(), 1);
    assert_eq!(deliveries(&board, &project, &w2, &dep2).len(), 1);

    // Second feature finished `blocked` -> rework clears outcome & retires unread notice;
    // re-finishing as `success` releases dependent exactly once.
    board.inbox(&l1, &project).unwrap();
    let dep3 =
        board.task_new_given_as(&chief, &project, "Dep 3", "After f_next.", "w3", None, &[f_next.id], None).unwrap();
    board.task_finish_with_outcome(&l1, Some(f_next.id), "Blocked on spec", Some(TaskOutcome::Blocked)).unwrap();
    assert_eq!(board.reread(dep3.id).unwrap().state, TaskState::Lined);
    let f_next_notes = outcome_notes_for(f_next.id);
    assert_eq!(f_next_notes.len(), 1);
    assert!(f_next_notes[0].read_at_ms.is_none());

    let reopened = board.rework(&chief, &project, f_next.id, "Spec clarified, finish it").unwrap();
    assert_eq!((reopened.state, reopened.outcome), (TaskState::Reopened, None));
    assert!(board.ledger().message(f_next_notes[0].id).unwrap().unwrap().read_at_ms.is_some());

    let finished_ok = board.task_finish_with_outcome(&l1, Some(f_next.id), "Complete now", None).unwrap();
    assert_eq!((finished_ok.state, finished_ok.outcome), (TaskState::Finished, Some(TaskOutcome::Success)));
    assert_eq!(board.reread(dep3.id).unwrap().state, TaskState::Queued);
    assert_eq!(deliveries(&board, &project, &w3, &dep3).len(), 1);
}

/// `TO-02`/`m-3576`: both single `task_delete` and batch `tasks_delete_finished` refuse deleting
/// any `partial` or `blocked` task (`Finished` or `Checked`) while needed by an unfinished task,
/// and allow deleting once the dependent edits away that need, cancels, or finishes.
#[test]
fn to02_delete_guard_blocks_partial_and_blocked_prerequisites_until_resolved() {
    use cf_proto::TaskOutcome;

    let (board, project, [l1, _l2, w1, _w2, _w3]) = two_leads_three_workers();
    let you = Caller::Person;
    let chief = board.caller(Some("p-chief")).unwrap();

    // 1. Worker task accepted as `partial`
    let p_partial = board.task_new_given(&chief, &project, "Partial", "Do.", "w1").unwrap();
    board.inbox(&w1, &project).unwrap();
    board.task_finish_with_outcome(&w1, Some(p_partial.id), "half", Some(TaskOutcome::Partial)).unwrap();
    board.accepted_with_outcome(p_partial.id, None).unwrap();

    // 2. Worker task accepted as `blocked`
    let p_blocked = board.task_new_given(&chief, &project, "Blocked", "Do.", "w1").unwrap();
    board.inbox(&w1, &project).unwrap();
    board.task_finish_with_outcome(&w1, Some(p_blocked.id), "stuck", Some(TaskOutcome::Blocked)).unwrap();
    board.accepted_with_outcome(p_blocked.id, None).unwrap();

    // 3. Lead feature finished & checked as `partial` (`lead1` already holds `T-1` from fixture)
    let p_lead = board.ledger().open_task_of(member_of(&l1).id).unwrap().unwrap();
    board.task_finish_with_outcome(&l1, Some(p_lead.id), "partial feature", Some(TaskOutcome::Partial)).unwrap();
    board.task_check_with_outcome(&chief, &project, p_lead.id, "checked partial", None).unwrap();

    // 4. Worker task accepted as `success` (even with a Backlog dependent, success satisfies need!)
    let p_success = board.task_new_given(&chief, &project, "Success", "Do.", "w1").unwrap();
    board.inbox(&w1, &project).unwrap();
    board.task_finish(&w1, Some(p_success.id), "all good").unwrap();
    board.accepted(p_success.id).unwrap();

    // Unfinished dependents: Lined for p_partial and p_blocked, Backlog for p_lead and p_success.
    let dep_partial =
        board.task_new_given_as(&chief, &project, "Dep partial", "Wait.", "w2", None, &[p_partial.id], None).unwrap();
    let dep_blocked =
        board.task_new_given_as(&chief, &project, "Dep blocked", "Wait.", "w3", None, &[p_blocked.id], None).unwrap();
    let dep_lead = board.task_new_with_needs(&chief, &project, "Dep lead", "Wait.", &[p_lead.id], None).unwrap();
    let _dep_success = board.task_new_with_needs(&chief, &project, "Dep ok", "Ok.", &[p_success.id], None).unwrap();

    // Single `task_delete` MUST refuse all three non-success prerequisites with exact reason!
    for (prereq, dep) in [(&p_partial, &dep_partial), (&p_blocked, &dep_blocked), (&p_lead, &dep_lead)] {
        let err = board.task_delete(&you, &project, prereq.id).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("cannot delete {}: needed by unfinished {}", task_label(prereq.id), task_label(dep.id))
        );
    }

    // Batch `tasks_delete_finished` MUST delete `p_success` and keep all three non-success prereqs!
    let (deleted, kept) = board.tasks_delete_finished(&you, &project).unwrap();
    assert_eq!(deleted, vec![p_success.id]);
    assert_eq!(
        kept,
        vec![
            cf_proto::KeptTask {
                id: task_label(p_lead.id),
                why: format!("needed by unfinished {}", task_label(dep_lead.id)),
            },
            cf_proto::KeptTask {
                id: task_label(p_partial.id),
                why: format!("needed by unfinished {}", task_label(dep_partial.id)),
            },
            cf_proto::KeptTask {
                id: task_label(p_blocked.id),
                why: format!("needed by unfinished {}", task_label(dep_blocked.id)),
            },
        ]
    );

    // 1. Edit dep_partial to drop p_partial -> single `task_delete` on p_partial now succeeds!
    board.task_edit(&chief, &project, dep_partial.id, None, Some(&[])).unwrap();
    assert_eq!(board.task_delete(&you, &project, p_partial.id).unwrap(), task_label(p_partial.id));

    // 2. Cancel dep_blocked -> `tasks_delete_finished` deletes p_blocked (and cancelled dep_blocked)!
    board.task_cancel(&chief, &project, dep_blocked.id, None).unwrap();
    let (deleted, kept) = board.tasks_delete_finished(&you, &project).unwrap();
    assert!(deleted.contains(&p_blocked.id) && deleted.contains(&dep_blocked.id), "{deleted:?}");
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].id, task_label(p_lead.id));

    // 3. Check p_lead with `--outcome success` -> p_lead now satisfies need, single delete succeeds!
    board.task_check_with_outcome(&chief, &project, p_lead.id, "now ok", Some(TaskOutcome::Success)).unwrap();
    assert_eq!(board.task_delete(&you, &project, p_lead.id).unwrap(), task_label(p_lead.id));
}

/// `T-1155`: lowering a Lead feature's outcome via `task check --outcome partial|blocked` AFTER a
/// dependent is already `Working` emits zero false held-notices, leaves `outcome_needs` and
/// `cancelled_needs` empty on the already-started dependent, while `finished_task_keep_reason`
/// still refuses deleting the lowered prerequisite while the dependent is unfinished.
#[test]
fn to02_lowering_lead_feature_outcome_after_dependent_started_skips_held_notice_and_outcome_needs() {
    use cf_proto::{OutcomeNeed, TaskOutcome};

    let (board, project, [l1, _l2, w1, _w2, _w3]) = two_leads_three_workers();
    let you = Caller::Person;
    let chief = board.caller(Some("p-chief")).unwrap();
    let outcome_notes_for = |tid: i64| -> Vec<Message> {
        board.ledger().task_messages(tid).unwrap().into_iter().filter(Board::is_outcome_note).collect()
    };
    let same_view = |task_id: i64| {
        let now = board.reread(task_id).unwrap();
        let alone = board.task_view(&now).unwrap();
        let all = board.ledger().tasks(project.id).unwrap();
        let batched = board.task_views(project.id, &all).unwrap();
        assert_eq!(batched.iter().find(|v| v.id == alone.id), Some(&alone));
        alone
    };

    // Lead1 finishes feature F1 (`T-1`) as `success`, releasing dependent `dep_working` onto `w1`.
    let f1 = board.ledger().open_task_of(member_of(&l1).id).unwrap().unwrap();
    let dep_working =
        board.task_new_given_as(&chief, &project, "Working dep", "After F1.", "w1", None, &[f1.id], None).unwrap();
    assert_eq!(dep_working.state, TaskState::Lined);

    let finished = board.task_finish(&l1, Some(f1.id), "Shipped").unwrap();
    assert_eq!((finished.state, finished.outcome), (TaskState::Finished, Some(TaskOutcome::Success)));
    assert_eq!(board.reread(dep_working.id).unwrap().state, TaskState::Queued);
    board.inbox(&w1, &project).unwrap();
    assert_eq!(board.reread(dep_working.id).unwrap().state, TaskState::Working);

    // Lower F1's outcome to `partial`, then `blocked` via `task check`.
    for outcome in [TaskOutcome::Partial, TaskOutcome::Blocked] {
        let checked = board.task_check_with_outcome(&chief, &project, f1.id, "Found gap", Some(outcome)).unwrap();
        assert_eq!((checked.state, checked.outcome), (TaskState::Checked, Some(outcome)));

        // Zero false held-notice for the already-Working dependent.
        assert!(outcome_notes_for(f1.id).is_empty(), "{outcome:?}: unexpected outcome-held notice");
        // Empty `outcome_needs` and `cancelled_needs` on the already-Working dependent.
        let view = same_view(dep_working.id);
        assert!(view.outcome_needs.is_empty(), "{outcome:?}: {:?}", view.outcome_needs);
        assert!(view.cancelled_needs.is_empty(), "{outcome:?}: {:?}", view.cancelled_needs);

        // `finished_task_keep_reason` MUST still refuse deleting F1 while `dep_working` is unfinished (`m-3576`).
        let expected_why = format!("needed by unfinished {}", task_label(dep_working.id));
        let err = board.task_delete(&you, &project, f1.id).unwrap_err();
        assert_eq!(err.to_string(), format!("cannot delete {}: {expected_why}", task_label(f1.id)));
        let (deleted, kept) = board.tasks_delete_finished(&you, &project).unwrap();
        assert!(deleted.is_empty(), "{outcome:?}: {deleted:?}");
        assert_eq!(kept, vec![cf_proto::KeptTask { id: task_label(f1.id), why: expected_why }]);
    }

    // Adding a pre-dispatch `Lined` dependent alongside `dep_working` and re-checking as `partial`
    // notifies ONLY about the pre-dispatch `Lined` dependent (never naming `dep_working`) and
    // populates `outcome_needs` ONLY on the `Lined` dependent.
    let dep_lined =
        board.task_new_given_as(&chief, &project, "Lined dep", "Also after F1.", "w2", None, &[f1.id], None).unwrap();
    assert_eq!(dep_lined.state, TaskState::Lined);
    board.task_check_with_outcome(&chief, &project, f1.id, "Still partial", Some(TaskOutcome::Partial)).unwrap();

    let notes = outcome_notes_for(f1.id);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(
        notes[0].body,
        text::outcome_still_needed_body(&task_label(f1.id), TaskOutcome::Partial, &[task_label(dep_lined.id)])
    );
    assert!(same_view(dep_working.id).outcome_needs.is_empty());
    assert_eq!(
        same_view(dep_lined.id).outcome_needs,
        vec![OutcomeNeed { id: task_label(f1.id), outcome: TaskOutcome::Partial }]
    );

    // Cancelling `dep_lined` retires the unread outcome-held notice even while `dep_working` stays `Working`.
    board.task_cancel(&chief, &project, dep_lined.id, None).unwrap();
    assert!(board.ledger().message(notes[0].id).unwrap().unwrap().read_at_ms.is_some());
    assert!(board.inbox(&chief, &project).unwrap().iter().all(|m| m.id != notes[0].id));
}

/// `T-1155`: `--after` on an already-finished `partial` or `blocked` task starts immediately (does
/// not implicitly inject `prev.id` into `needs`), while an explicit `--needs <prev>` still holds it
/// in `Lined` and `task_delete` still refuses deleting `prev` while the continuation is unfinished.
#[test]
fn to02_task_new_after_partial_or_blocked_starts_immediately_while_explicit_needs_holds_and_delete_guards() {
    use cf_proto::{OutcomeNeed, TaskOutcome};

    let (board, project, [_l1, _l2, w1, w2, _w3]) = two_leads_three_workers();
    let you = Caller::Person;
    let chief = board.caller(Some("p-chief")).unwrap();

    for (outcome, worker_name, worker) in [(TaskOutcome::Partial, "w1", &w1), (TaskOutcome::Blocked, "w2", &w2)] {
        let prev = board.task_new_given(&chief, &project, "First pass", "Try it.", worker_name).unwrap();
        board.inbox(worker, &project).unwrap();
        board.task_finish_with_outcome(worker, Some(prev.id), "Stopped short", Some(outcome)).unwrap();
        let finished = board.accepted_with_outcome(prev.id, None).unwrap();
        assert_eq!((finished.state, finished.outcome), (TaskState::Finished, Some(outcome)));

        // Natural follow-up `--after <prev>` without explicit `--needs <prev>` starts immediately.
        let cont = board
            .task_new_after(&chief, &project, "Finish the rest", "Complete it.", prev.id, None, &[], None)
            .unwrap();
        assert_eq!(
            (cont.state, cont.assignee, cont.continue_from_task_id),
            (TaskState::Queued, Some(member_of(worker).id), Some(prev.id)),
            "{outcome:?}: continuation should start immediately on {worker_name}"
        );
        assert!(board.ledger().task_dependencies_of(cont.id).unwrap().is_empty());
        assert_eq!(deliveries(&board, &project, worker, &cont).len(), 1);

        // `task_delete` MUST still refuse deleting `prev` while the continuation is unfinished.
        let err = board.task_delete(&you, &project, prev.id).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("cannot delete {}: pending continuation by {}", task_label(prev.id), task_label(cont.id))
        );

        // Finish and accept `cont` so `worker_name` is free again.
        board.inbox(worker, &project).unwrap();
        board.task_finish(worker, Some(cont.id), "All done").unwrap();
        board.accepted(cont.id).unwrap();

        // Explicit `--needs <prev>` alongside `--after <prev>` still holds the task in `Lined`.
        let held =
            board.task_new_after(&chief, &project, "Needs prev", "Wait.", prev.id, None, &[prev.id], None).unwrap();
        assert_eq!(
            (held.state, held.assignee, held.continue_from_task_id),
            (TaskState::Lined, Some(member_of(worker).id), Some(prev.id)),
            "{outcome:?}: explicit --needs must still hold in Lined"
        );
        assert_eq!(board.ledger().task_dependencies_of(held.id).unwrap(), vec![prev.id]);
        assert!(deliveries(&board, &project, worker, &held).is_empty());
        assert_eq!(
            board.task_view(&held).unwrap().outcome_needs,
            vec![OutcomeNeed { id: task_label(prev.id), outcome }]
        );

        board.task_cancel(&chief, &project, held.id, None).unwrap();
        assert_eq!(board.task_delete(&you, &project, prev.id).unwrap(), task_label(prev.id));
    }
}
