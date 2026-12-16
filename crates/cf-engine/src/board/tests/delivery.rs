//! What did not reach a member or was not read, and whom the board tells of it.

use super::*;

#[test]
fn a_task_that_did_not_reach_its_worker_is_told_of_once_with_what_went_wrong() {
    let demo = demo();
    let task = given(&demo);
    let worker = member_of(&demo.worker).id;
    assert!(demo.board.tell_of(worker, None, &NOT_READ).unwrap());
    let told = read(&demo, &demo.chief);
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].task_id, Some(task.id));
    for part in [
        "T-1 has not reached worker w1: it was told twice and has not read",
        "write to @w1 on the board about T-1",
        "tell the user what you need",
    ] {
        assert!(told[0].body.contains(part), "{part:?} is not in: {}", told[0].body);
    }
    // What only the person may run is not offered to the Chief. Nothing was changed
    // by a worker that has not read: no changes are offered either.
    for not in ["cf4 ", "person"] {
        assert!(!told[0].body.contains(not), "{not:?} is in: {}", told[0].body);
    }

    // Looked at again and again while it stays so: once is enough. Unread, it is not
    // reminded either.
    assert!(!demo.board.tell_of(worker, None, &NOT_READ).unwrap());
    assert!(!demo.board.turn_ended(worker, None).unwrap());
    assert!(read(&demo, &demo.chief).is_empty());
    assert_eq!(demo.board.reread(task.id).unwrap().state, TaskState::Queued);
}

#[test]
fn what_would_get_an_unreached_worker_going_is_said_as_it_is() {
    // Told and not read: a newer line is told to it. Told and no turn begun, or its
    // door stuck: nothing more is told until the person has had a hand in its terminal.
    // Not started: the person starts it. The Chief is never offered what it cannot do.
    for (gave_up, to_chief, not_to_chief) in [
        (GaveUp::NotRead, "write to @w1 on the board", "until the user"),
        (GaveUp::Stuck, "until the user interacts with its terminal", "write to @w1"),
        (GaveUp::Unconfirmed, "Only the user can stop and start it", "write to @w1"),
        (GaveUp::NotStarted, "Only the user can start it", "write to @w1"),
        (GaveUp::Stopped, "Only the user can start it", "write to @w1"),
    ] {
        let demo = demo();
        given(&demo);
        let worker = member_of(&demo.worker).id;
        assert!(demo.board.tell_of(worker, None, &Trouble::NotReached { why: "what the board saw", gave_up }).unwrap());
        let told = read(&demo, &demo.chief);
        let body = &told[0].body;
        // Of a member the person stopped, that is what the board saw, and it does not
        // say it gave up trying: it never starts such a member.
        let saw = if gave_up == GaveUp::Stopped {
            "the user stopped it. The board does not start stopped members."
        } else {
            "what the board saw. The board has stopped retrying automatically."
        };
        assert!(body.contains(&format!("T-1 has not reached worker w1: {saw}")), "{gave_up:?}: {body}");
        assert!(body.contains(to_chief), "{gave_up:?}: {body}");
        assert!(!body.contains(not_to_chief), "{gave_up:?}: {body}");
        assert!(body.contains("tell the user what you need"), "{gave_up:?}: {body}");
        assert!(!body.contains("cf4 "), "{gave_up:?}: {body}");
    }
}

#[test]
fn a_worker_that_reads_after_it_was_written_to_again_is_said_to_have_read() {
    // Told that its task did not reach its worker, the Chief writes to it again, as the
    // note says: a new round. This time it reads. The Chief, who was told it was not
    // reached, is told that it has read; and told once.
    let demo = demo();
    given(&demo);
    let worker = member_of(&demo.worker).id;
    assert!(demo.board.tell_of(worker, None, &NOT_READ).unwrap());
    read(&demo, &demo.chief);
    demo.board.say(&demo.chief, &demo.project, "w1", "Are you there?").unwrap();
    // Not reached again in the new round: told again, for this round.
    assert!(demo.board.tell_of(worker, None, &NOT_READ).unwrap());
    assert!(!demo.board.tell_of(worker, None, &NOT_READ).unwrap());
    assert_eq!(read(&demo, &demo.chief).len(), 1);
    // The person starts it: a new round again, and still not said to have read.
    demo.board.started_again(worker, None).unwrap();
    assert!(read(&demo, &demo.chief).is_empty());

    read(&demo, &demo.worker);
    let over = read(&demo, &demo.chief);
    assert_eq!(over.len(), 1);
    assert!(over[0].body.contains("Worker w1 has now read the pending message for T-1"), "{}", over[0].body);
    read(&demo, &demo.worker);
    assert!(read(&demo, &demo.chief).is_empty());
}

#[test]
fn a_refusal_for_quota_or_credit_is_told_of_once_with_why_and_what_its_harness_said() {
    let demo = demo();
    given(&demo);
    let worker = member_of(&demo.worker).id;
    let refused = Trouble::Refused(Cause::ProviderRefusal {
        kind: RefusalCause::Usage,
        detail: "its quota ran out, and resets in about 1 h 5 min",
        said: Some("You've hit your usage limit."),
        backup_why: None,
    });
    assert!(demo.board.tell_of(worker, None, &refused).unwrap());
    assert!(!demo.board.tell_of(worker, None, &refused).unwrap(), "once for the round");
    // Chief receives non-diagnostic wording (no quota/reset/provider quote); Person receives the
    // single technical diagnostic note with the full refusal/reset/harness detail (`m-4431`).
    let told = read(&demo, &demo.chief);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(
        !told[0].body.contains("quota") && !told[0].body.contains("resets") && !told[0].body.contains("usage limit"),
        "{}",
        told[0].body
    );
    let for_person = demo.board.ledger().unread_for_person(demo.project.id).unwrap();
    assert_eq!(for_person.len(), 1, "{for_person:?}");
    assert_eq!(
        for_person[0].body,
        "Worker w1's provider refused its turn while holding T-1: its quota ran out, and \
         resets in about 1 h 5 min.\nWhat its harness said (not a report):\n> You've hit your \
         usage limit.\nT-1 is still open: nothing was reported for it. Look at its terminal: \
         cf4 screen w1 T-1. Once resolved, send a message to resume: cf4 say w1 --task T-1 \
         \"<what to do>\"."
    );
}

#[test]
fn a_harness_error_is_told_of_once_for_a_round_with_what_the_harness_said() {
    let demo = demo();
    let task = given(&demo);
    let worker = member_of(&demo.worker).id;
    // Before the worker has read its task, and after: work is under way either way.
    let error =
        Trouble::HarnessError(Cause::HarnessError { said: Some("API Error: 529 overloaded"), rested_note: None });
    assert!(demo.board.tell_of(worker, None, &error).unwrap());
    assert!(!demo.board.tell_of(worker, None, &error).unwrap(), "once for the round");
    // Chief receives sanitized wording (no raw harness quote, no unverified retry promise);
    // Person receives the single diagnostic note with the harness quote (`m-4431`).
    let told = read(&demo, &demo.chief);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(
        told[0].body,
        "Worker w1's harness reported an error while holding T-1. This is a harness error, \
         not a question waiting for an answer. T-1 is still open: nothing was reported for it. \
         Only the user can inspect its terminal: tell the user what you need."
    );
    let for_person = demo.board.ledger().unread_for_person(demo.project.id).unwrap();
    assert_eq!(for_person.len(), 1, "{for_person:?}");
    assert!(
        for_person[0].body.contains("What the harness said (not a report):\n> API Error: 529 overloaded\n"),
        "{}",
        for_person[0].body
    );
    assert_eq!(demo.board.ledger().task(task.id).unwrap().unwrap().state, TaskState::Queued);
    // The Chief writes to it: a new round, and an error after that is told of again,
    // this time with nothing the harness said.
    let empty_err = Trouble::HarnessError(Cause::HarnessError { said: None, rested_note: None });
    demo.board.say(&demo.chief, &demo.project, "w1", "Try again.").unwrap();
    assert!(demo.board.tell_of(worker, None, &empty_err).unwrap());
    let told = read(&demo, &demo.chief);
    assert!(told[0].body.starts_with("Worker w1's harness reported an error while holding T-1. This is a harness error, not a question waiting for an answer. T-1 is still open"), "{}", told[0].body);
    // The worker has read its task by now (the Chief's line came with it): what it
    // changed so far is offered.
    assert!(!told[0].body.contains("cf4 task diff"), "not read yet: {}", told[0].body);
    read(&demo, &demo.worker);
    demo.board.say(&demo.chief, &demo.project, "w1", "And again.").unwrap();
    assert!(demo.board.tell_of(worker, None, &empty_err).unwrap());
    assert!(!read(&demo, &demo.chief)[0].body.contains("cf4 task diff"));
    // A member that holds no work under way is told of to nobody.
    read(&demo, &demo.worker);
    demo.board.task_finish(&demo.worker, None, "done").unwrap();
    read(&demo, &demo.chief);
    assert!(!demo.board.tell_of(worker, None, &error).unwrap());
    // Sent back after a result, and its harness errors before it reads that: the note
    // does not say that nothing was reported, when a result was.
    demo.board.rework(&demo.chief, &demo.project, task.id, "Say hello instead.").unwrap();
    assert!(demo.board.tell_of(worker, None, &empty_err).unwrap());
    let told = read(&demo, &demo.chief);
    assert!(
        told[0].body.contains("T-1 is still open: no new result has been reported since it was sent back."),
        "{}",
        told[0].body
    );
    assert!(!told[0].body.contains("nothing was reported"), "{}", told[0].body);
    assert!(!demo.board.tell_of(member_of(&demo.chief).id, None, &error).unwrap());
}

#[test]
fn read_after_all_is_said_of_the_message_that_had_not_arrived_and_of_no_other() {
    // w1 is at work; the Chief writes it a line, which does not get to it, and the
    // Chief is told so. Then the person writes to w1, and that goes ahead. w1 reads
    // one message: the person's. The Chief's line still waits.
    let demo = demo();
    given(&demo);
    let worker = member_of(&demo.worker).id;
    read(&demo, &demo.worker);
    demo.board.say(&demo.chief, &demo.project, "w1", "Use tabs.").unwrap();
    assert!(demo.board.tell_of(worker, None, &NOT_READ).unwrap());
    assert_eq!(read(&demo, &demo.chief).len(), 1);
    demo.board.say(&Caller::Person, &demo.project, "w1", "Hello from the person.").unwrap();

    let brought = demo.board.inbox(&demo.worker, &demo.project).unwrap();
    assert_eq!(brought[0].body, "Hello from the person.");
    assert_eq!(demo.board.waiting_for(worker, None).unwrap(), 1);
    // Nothing is said to have been read that was not.
    assert!(read(&demo, &demo.chief).is_empty());

    // The Chief's line is brought, and read: now it is said, once.
    let brought = demo.board.inbox(&demo.worker, &demo.project).unwrap();
    assert_eq!(brought[0].body, "Use tabs.");
    let over = read(&demo, &demo.chief);
    assert_eq!(over.len(), 1);
    // The Chief's line was scoped to T-1 (`ARCH-19`): T-1 is named with it.
    assert!(
        over[0].body.contains("Worker w1 has now read the pending message for T-1. The earlier alert is resolved."),
        "{}",
        over[0].body
    );
    assert_eq!(over[0].task_id, Some(1));
    assert!(read(&demo, &demo.chief).is_empty());
}

#[test]
fn a_line_sent_during_a_task_blocks_finish_until_read_and_never_leaks_past_accept() {
    let demo = demo();
    let first = given(&demo);
    let worker = member_of(&demo.worker).id;
    assert_eq!(demo.board.inbox(&demo.worker, &demo.project).unwrap()[0].kind, MessageKind::Task);
    demo.board.say(&demo.chief, &demo.project, "w1", "Use tabs.").unwrap();
    assert!(demo.board.tell_of(worker, None, &NOT_READ).unwrap());
    // Cannot finish T-1 while "Use tabs." is still unread.
    let refused = demo.board.task_finish(&demo.worker, None, "done").unwrap_err();
    assert!(matches!(refused, BoardError::UnreadBeforeFinish(_)), "{refused:?}");
    assert_eq!(refused.code(), "refused");
    assert_eq!(demo.board.inbox(&demo.worker, &demo.project).unwrap()[0].body, "Use tabs.");
    demo.board.task_finish(&demo.worker, None, "done").unwrap();
    demo.board.accepted(first.id).unwrap();
    read(&demo, &demo.chief);
    let second = demo.board.task_new(&demo.chief, &demo.project, "Say bye", "Write bye.").unwrap();
    let (second, member) = demo.board.may_assign(&demo.chief, &demo.project, second.id, "w1").unwrap();
    demo.board.assigned(&demo.chief, &second, &member).unwrap();

    // T-2 sees only its own brief — nothing leaked from T-1.
    assert_eq!(demo.board.inbox(&demo.worker, &demo.project).unwrap()[0].kind, MessageKind::Task);
    assert!(demo.board.inbox(&demo.worker, &demo.project).unwrap().is_empty());

    // A task that did not arrive is named when it is read: the note was about it.
    let demo = self::demo();
    given(&demo);
    let worker = member_of(&demo.worker).id;
    assert!(demo.board.tell_of(worker, None, &NOT_READ).unwrap());
    read(&demo, &demo.chief);
    read(&demo, &demo.worker);
    let over = read(&demo, &demo.chief);
    assert!(over[0].body.contains("Worker w1 has now read the pending message for T-1"), "{}", over[0].body);
}

#[test]
fn unread_before_finish_wording_distinguishes_single_and_multiple_notes() {
    let demo = demo();
    let task = given(&demo);
    assert_eq!(demo.board.inbox(&demo.worker, &demo.project).unwrap()[0].kind, MessageKind::Task);

    // Single unread follow-up note keeps the established prefix and single-note phrasing.
    let first = demo.board.say(&demo.chief, &demo.project, "w1", "First correction.").unwrap();
    let single = demo.board.task_finish(&demo.worker, None, "done").unwrap_err();
    assert_eq!(single.code(), "refused");
    assert!(
        matches!(
            &single,
            BoardError::UnreadBeforeFinish(msg)
                if msg == &format!(
                    "{} has 1 unread message ({}) — read your inbox before finishing so you do not miss follow-up instructions",
                    task_label(task.id),
                    message_label(first.id),
                )
        ),
        "{single:?}"
    );

    // Multiple unread follow-up notes clarify one-per-turn delivery so the worker ends its turn
    // after reading the first note without retrying task finish prematurely.
    let second = demo.board.say(&demo.chief, &demo.project, "w1", "Second correction.").unwrap();
    let multi = demo.board.task_finish(&demo.worker, None, "done").unwrap_err();
    assert_eq!(multi.code(), "refused");
    assert!(
        matches!(
            &multi,
            BoardError::UnreadBeforeFinish(msg)
                if msg == &format!(
                    "{} has 2 unread messages ({}, {}) — read your inbox before finishing. Notes are delivered one per turn: after reading the first note, end your turn without calling task finish so the next note arrives cleanly",
                    task_label(task.id),
                    message_label(first.id),
                    message_label(second.id),
                )
        ),
        "{multi:?}"
    );

    // Reading the first note drops back to the single-note wording for the remaining second note.
    assert_eq!(demo.board.inbox(&demo.worker, &demo.project).unwrap()[0].id, first.id);
    let remaining = demo.board.task_finish(&demo.worker, None, "done").unwrap_err();
    assert!(
        matches!(
            &remaining,
            BoardError::UnreadBeforeFinish(msg)
                if msg.starts_with(&format!(
                    "{} has 1 unread message ({}) — read your inbox before finishing",
                    task_label(task.id),
                    message_label(second.id),
                ))
        ),
        "{remaining:?}"
    );
}

#[test]
fn a_chief_is_said_to_have_read_when_it_reads_what_had_not_arrived() {
    // A worker's line waits at a Chief that does not read, and the person is told.
    // The person writes to the Chief; that goes ahead, and the Chief reads it. What
    // had not arrived still waits: nothing is said until that is read.
    let demo = demo();
    let chief = member_of(&demo.chief).id;
    demo.board.say(&demo.worker, &demo.project, "chief", "A worker's line.").unwrap();
    assert!(demo.board.tell_of_member(chief, None, "it was told twice and has not read", GaveUp::NotRead).unwrap());
    assert_eq!(read(&demo, &Caller::Person).len(), 1);
    demo.board.say(&Caller::Person, &demo.project, "chief", "Are you there?").unwrap();
    assert_eq!(demo.board.inbox(&demo.chief, &demo.project).unwrap()[0].body, "Are you there?");
    assert!(read(&demo, &Caller::Person).is_empty());
    assert_eq!(demo.board.inbox(&demo.chief, &demo.project).unwrap()[0].body, "A worker's line.");
    let over = read(&demo, &Caller::Person);
    assert_eq!(over.len(), 1);
    assert!(over[0].body.contains("The Chief (chief) has now read the pending message"), "{}", over[0].body);
}

#[test]
fn a_task_sent_back_that_does_not_arrive_is_said_to_be_sent_back() {
    // It read its task and reported; the Chief sent it back, and that did not arrive.
    // The task reached it once: what has not is the sending back.
    let demo = demo();
    given(&demo);
    let worker = member_of(&demo.worker).id;
    read(&demo, &demo.worker);
    demo.board.task_finish(&demo.worker, None, "wrote hi").unwrap();
    read(&demo, &demo.chief);
    demo.board.rework(&demo.chief, &demo.project, 1, "Add bye.").unwrap();
    assert!(demo.board.tell_of(worker, None, &NOT_READ).unwrap());
    let body = read(&demo, &demo.chief)[0].body.clone();
    assert!(
        body.contains("T-1, sent back to worker w1, has not reached it: it was told twice and has not read"),
        "{body}"
    );
}

#[test]
fn a_worker_that_does_not_read_in_the_middle_of_its_task_is_not_said_to_be_unreached() {
    // It read its task, worked, ended its turn silent, and never reads its reminder.
    let demo = demo();
    let task = given(&demo);
    let worker = member_of(&demo.worker).id;
    read(&demo, &demo.worker);
    assert!(demo.board.turn_ended(worker, None).unwrap());
    assert!(demo.board.tell_of(worker, None, &NOT_READ).unwrap());
    let told = read(&demo, &demo.chief);
    assert_eq!(told.len(), 1);
    for part in [
        "Worker w1, working on T-1, has not read the last message: \
         it was told twice and has not read",
        // The task did reach it, and it may have changed something.
        "write to @w1 on the board about T-1",
    ] {
        assert!(told[0].body.contains(part), "{part:?} is not in: {}", told[0].body);
    }
    assert!(!told[0].body.contains("has not reached"), "{}", told[0].body);

    // It reads the reminder at last: what the Chief was told is over, and the Chief is
    // told so. Silent after that, it is told of as any silent worker is.
    assert_eq!(read(&demo, &demo.worker)[0].kind, MessageKind::Nudge);
    let over = read(&demo, &demo.chief);
    assert_eq!(over.len(), 1);
    assert!(over[0].body.contains("Worker w1 has now read the pending message"), "{}", over[0].body);
    assert!(demo.board.turn_ended(worker, None).unwrap());
    let silent = read(&demo, &demo.chief);
    assert_eq!(silent.len(), 1);
    assert!(silent[0].body.contains("ended its turn on T-1 without reporting a result"), "{}", silent[0].body);
    assert!(!demo.board.turn_ended(worker, None).unwrap());
    assert_eq!(demo.board.reread(task.id).unwrap().state, TaskState::Working);
}

#[test]
fn a_worker_said_to_be_unreached_that_reads_late_and_forgets_is_told_of_as_silent() {
    // The board gave up on its task getting to it, and the Chief was told so. Then it
    // read after all. What the Chief was told is no longer so: the Chief is told that
    // too, and it does not stand in the way of what comes next.
    let demo = demo();
    let task = given(&demo);
    let worker = member_of(&demo.worker).id;
    assert!(demo.board.tell_of(worker, None, &NOT_READ).unwrap());
    assert_eq!(read(&demo, &demo.chief).len(), 1);

    read(&demo, &demo.worker);
    let over = read(&demo, &demo.chief);
    assert_eq!(over.len(), 1);
    assert_eq!((over[0].kind, over[0].from, over[0].task_id), (MessageKind::Note, Party::Board, Some(task.id)));
    assert!(over[0].body.contains("Worker w1 has now read the pending message for T-1"), "{}", over[0].body);
    // Once: reading again says nothing more.
    read(&demo, &demo.worker);
    assert!(read(&demo, &demo.chief).is_empty());

    assert!(demo.board.turn_ended(worker, None).unwrap());
    assert!(read(&demo, &demo.chief).is_empty());
    read(&demo, &demo.worker);
    assert!(demo.board.turn_ended(worker, None).unwrap());
    let told = read(&demo, &demo.chief);
    assert_eq!(told.len(), 1);
    assert!(told[0].body.contains("Worker w1 ended its turn on T-1 without reporting a result"), "{}", told[0].body);
    assert!(!demo.board.turn_ended(worker, None).unwrap());
}

#[test]
fn a_worker_whose_terminal_ended_is_told_of_to_the_chief_once() {
    // The Chief is told, and that a line of its own starts the terminal again.
    // Not that only the person can: a member with something to read is started.
    let demo = demo();
    given(&demo);
    let worker = member_of(&demo.worker).id;
    read(&demo, &demo.worker);
    assert!(demo.board.tell_of(worker, None, &Trouble::TerminalEnded).unwrap());
    let told = read(&demo, &demo.chief);
    assert!(told[0].body.contains("Worker w1's terminal ended while T-1 was in progress"), "{}", told[0].body);
    assert!(
        told[0].body.contains("Send a message to restart it: write to @w1 on the board about T-1"),
        "{}",
        told[0].body
    );
    assert!(!told[0].body.contains("Only the user"), "{}", told[0].body);
    assert!(!told[0].body.contains("cf4 "), "{}", told[0].body);
    assert!(!demo.board.tell_of(worker, None, &Trouble::TerminalEnded).unwrap());
}

#[test]
fn a_terminal_that_ended_and_was_started_by_the_person_begins_a_new_round() {
    // Its terminal ended in the middle of its task, and the Chief was told. The person
    // started it again. What it does from here is told of anew: the earlier notice is
    // about a terminal that is no more.
    let demo = demo();
    given(&demo);
    let worker = member_of(&demo.worker).id;
    read(&demo, &demo.worker);
    assert!(demo.board.tell_of(worker, None, &Trouble::TerminalEnded).unwrap());
    assert_eq!(read(&demo, &demo.chief).len(), 1);

    assert!(demo.board.started_again(worker, None).unwrap());
    read(&demo, &demo.worker);
    // A new terminal remembers nothing: silent, it is reminded as any is, once.
    assert!(demo.board.turn_ended(worker, None).unwrap());
    assert!(read(&demo, &demo.chief).is_empty());
    assert_eq!(read(&demo, &demo.worker)[0].kind, MessageKind::Nudge);
    assert!(demo.board.turn_ended(worker, None).unwrap());
    let told = read(&demo, &demo.chief);
    assert_eq!(told.len(), 1);
    assert!(told[0].body.contains("Worker w1 ended its turn on T-1 without reporting a result"), "{}", told[0].body);
    assert!(!demo.board.turn_ended(worker, None).unwrap());
}

#[test]
fn a_chief_that_does_not_read_is_told_of_to_the_person() {
    // A worker's result waits at a Chief whose terminal took nothing: everything
    // stands still, and only the person can do something about it.
    let demo = demo();
    let chief = member_of(&demo.chief).id;
    let worker = member_of(&demo.worker).id;
    assert!(!demo.board.work_under_way(chief, None).unwrap());
    for (gave_up, says, not) in [
        (GaveUp::NotRead, "cf4 say chief ", "cf4 team start"),
        (GaveUp::Stuck, "until you interact with its terminal", "cf4 say chief "),
        (
            GaveUp::Unconfirmed,
            "Stop and start it to notify it again: cf4 team stop chief, then cf4 team start chief.",
            "cf4 say chief ",
        ),
        (GaveUp::NotStarted, "Start it with: cf4 team start chief", "cf4 say chief "),
    ] {
        assert!(demo.board.tell_of_member(chief, None, "what the board saw", gave_up).unwrap());
        let told = read(&demo, &Caller::Person);
        assert_eq!(told.len(), 1, "{gave_up:?}");
        assert_eq!((told[0].kind, told[0].from, told[0].task_id), (MessageKind::Note, Party::Board, None));
        let body = &told[0].body;
        assert!(body.contains("The Chief (chief) has not read the last message: what the board saw"), "{body}");
        assert!(body.contains(says), "{gave_up:?}: {body}");
        assert!(!body.contains(not), "{gave_up:?}: {body}");
    }
    // The Chief itself is written nothing of it.
    assert!(read(&demo, &demo.chief).is_empty());

    // A worker that holds no task and does not read what the Chief wrote: the Chief
    // is told, with what the Chief can do.
    assert!(!demo.board.work_under_way(worker, None).unwrap());
    assert!(demo.board.tell_of_member(worker, None, "it was told twice and has not read", GaveUp::NotRead).unwrap());
    let told = read(&demo, &demo.chief);
    assert_eq!(told.len(), 1);
    assert!(
        told[0].body.contains("Worker w1 has not read the last message: it was told twice and has not read"),
        "{}",
        told[0].body
    );
    assert!(told[0].body.contains("tell the user what you need"), "{}", told[0].body);
    assert!(!told[0].body.contains("cf4 "), "{}", told[0].body);

    // A worker in the middle of its task is told of by its task, and not this way.
    given(&demo);
    assert!(demo.board.work_under_way(worker, None).unwrap());
    assert!(!demo.board.tell_of_member(worker, None, "anything", GaveUp::NotRead).unwrap());
    assert!(read(&demo, &demo.chief).is_empty());
}

#[test]
fn nobody_is_told_of_a_member_that_holds_no_work_or_whose_work_is_reported() {
    let demo = demo();
    let worker = member_of(&demo.worker).id;
    let chief = member_of(&demo.chief).id;
    // No task, and the Chief, who holds none.
    assert!(!demo.board.tell_of(worker, None, &Trouble::TerminalEnded).unwrap());
    assert!(!demo.board.tell_of(chief, None, &Trouble::TerminalEnded).unwrap());
    // A task reported done waits for whoever decides, not for its worker.
    given(&demo);
    read(&demo, &demo.worker);
    demo.board.task_finish(&demo.worker, None, "done").unwrap();
    read(&demo, &demo.chief);
    assert!(!demo.board.tell_of(worker, None, &Trouble::TerminalEnded).unwrap());
    assert!(!demo.board.tell_of(worker, None, &NOT_READ).unwrap());
    assert!(read(&demo, &demo.chief).is_empty());
}
