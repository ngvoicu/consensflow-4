//! Leads: their features, their turns, and handing their work over when one is removed.

use super::*;

#[test]
fn three_leads_share_two_workers_and_each_hears_only_of_the_work_it_gave() {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let project = board.project_add(&you, "/work/three", None).unwrap();
    for (name, role, tier) in [
        ("chief", MemberRole::Chief, None),
        ("lead1", MemberRole::Lead, None),
        ("lead2", MemberRole::Lead, None),
        ("lead3", MemberRole::Lead, None),
        ("w1", MemberRole::Worker, None),
        ("w2", MemberRole::Worker, Some(Tier::Complex)),
    ] {
        board.member_add_tiered(&you, &project, name, role, tier, "pi", None, &[], &format!("p-{name}")).unwrap();
    }
    let who = |name: &str| board.caller(Some(&format!("p-{name}"))).unwrap();
    let (chief, l1, l2, l3, w1, w2) = (who("chief"), who("lead1"), who("lead2"), who("lead3"), who("w1"), who("w2"));
    let id = |caller: &Caller| member_of(caller).id;
    let f1 = give_feature(&board, &chief, &project, &l1, "One", "one.txt");
    let f2 = give_feature(&board, &chief, &project, &l2, "Two", "two.txt");
    let f3 = give_feature(&board, &chief, &project, &l3, "Three", "three.txt");
    let t1 = board.task_new_given(&l1, &project, "one.txt", "Write one.", "w1").unwrap();
    let t2 = board.task_new_given(&l2, &project, "two.txt", "Write two.", "w2").unwrap();
    // w2 holds lead2's task, so lead3's task waits in w2's FIFO line until lead2 accepts t2 (`A2-01`).
    let t3 = board.task_new_given(&l3, &project, "three.txt", "Write three.", "w2").unwrap();
    assert_eq!(t3.state, TaskState::Lined);

    // w1's question goes to lead1, which gave its task; w2's result to lead2.
    board.inbox(&w1, &project).unwrap();
    let q = board.ask(&w1, None, "Which word?").unwrap();
    assert_eq!(q.to, Party::Member(id(&l1)));
    // Nobody else answers it, or decides on another lead's task.
    assert!(matches!(board.answer(&l2, &project, q.id, "two"), Err(BoardError::NotAllowed(_))));
    assert_eq!(board.inbox(&w2, &project).unwrap()[0].task_id, Some(t2.id));
    let done2 = board.task_finish(&w2, None, "wrote two").unwrap();
    assert!(board.may_accept(&l1, &project, done2.id).is_err());
    assert!(board.may_accept(&l3, &project, done2.id).is_err());
    assert_eq!(
        board.ledger().unread_for_member(id(&l2)).unwrap().iter().map(|m| (m.kind, m.task_id)).collect::<Vec<_>>(),
        [(MessageKind::Result, Some(t2.id))]
    );
    assert_eq!(
        board.ledger().unread_for_member(id(&l1)).unwrap().iter().map(|m| (m.kind, m.task_id)).collect::<Vec<_>>(),
        [(MessageKind::Question, Some(t1.id))]
    );
    assert!(board.ledger().unread_for_member(id(&l3)).unwrap().is_empty());

    // Accepting t2 automatically dispatches t3 from w2's line (`A2-01`).
    board.answer(&l1, &project, q.id, "one").unwrap();
    board.inbox(&w1, &project).unwrap();
    let done1 = board.task_finish(&w1, None, "wrote one").unwrap();
    board.accepted(board.may_accept(&l1, &project, done1.id).unwrap().id).unwrap();
    board.task_finish(&l1, Some(f1.id), "one.txt holds one").unwrap();
    board.accepted(board.may_accept(&l2, &project, done2.id).unwrap().id).unwrap();
    board.task_finish(&l2, Some(f2.id), "two.txt holds two").unwrap();
    assert_eq!(board.reread(t3.id).unwrap().state, TaskState::Queued);
    let w2_on_t3 = board.caller(Some(&format!("p-w2/{}", t3.id))).unwrap();
    assert_eq!(board.inbox(&w2_on_t3, &project).unwrap()[0].task_id, Some(t3.id));
    let done3 = board.task_finish(&w2_on_t3, None, "wrote three").unwrap();
    assert_eq!(done3.id, t3.id);
    board.accepted(board.may_accept(&l3, &project, done3.id).unwrap().id).unwrap();
    board.task_finish(&l3, Some(f3.id), "three.txt holds three").unwrap();
    // All three feature results go to the Chief.
    let results: Vec<Option<i64>> = board
        .ledger()
        .unread_for_member(id(&chief))
        .unwrap()
        .iter()
        .filter(|m| m.kind == MessageKind::Result)
        .map(|m| m.task_id)
        .collect();
    assert_eq!(results, [Some(f1.id), Some(f2.id), Some(f3.id)]);
}

#[test]
fn a_leads_explicit_finish_frees_it_and_brings_the_chief_one_result_and_nothing_else() {
    let l = leads(true);
    let a = l.feature_built_by("A", &l.w1);
    // Nothing of the worker's reached the Chief: routine work stays with the lead.
    assert!(l.unread_for(l.chief()).is_empty());

    let finished = l.board.task_finish(&l.lead, None, "hello.txt holds hi; I read it").unwrap();
    assert_eq!(finished.state, TaskState::Finished);
    let waiting = l.unread_for(l.chief());
    assert_eq!(waiting.len(), 1);
    assert_eq!((waiting[0].kind, waiting[0].task_id), (MessageKind::Result, Some(a.id)));
    assert_eq!(waiting[0].from, Party::Member(member_of(&l.lead).id));

    // The lead is free at once: it holds nothing, and opens its next feature.
    assert!(l.board.ledger().open_task_of(member_of(&l.lead).id).unwrap().is_none());
    let b = give_feature(&l.board, l.chief(), &l.project, &l.lead, "B", "Next.");
    assert_eq!(b.state, TaskState::Working);

    // Finished once: a second finish is refused and queues nothing.
    assert!(matches!(l.board.task_finish(&l.lead, Some(a.id), "again"), Err(BoardError::Refused(_))));
    assert_eq!(l.results_about(l.chief(), &a), 1);
    // And the lead decides nothing of its own feature.
    assert!(l.board.may_accept(&l.lead, &l.project, a.id).is_err());
    assert!(l.board.task_check(&l.lead, &l.project, a.id, "I checked it").is_err());
}

#[test]
fn a_feature_is_checked_only_by_its_owners_record_of_what_it_verified() {
    let l = leads(true);
    let a = l.feature_built_by("A", &l.w1);
    // Not finished yet: nothing to check.
    assert!(matches!(l.board.task_check(l.chief(), &l.project, a.id, "looked"), Err(BoardError::Refused(_))));
    l.board.task_finish(&l.lead, None, "hello.txt holds hi").unwrap();

    // An accept is not a check: the Chief is told how to record one.
    let Err(BoardError::Refused(why)) = l.board.may_accept(l.chief(), &l.project, a.id) else {
        panic!("a lead's finished feature is checked, not accepted")
    };
    assert!(why.contains("a feature is checked, not accepted") && !why.contains("cf4 "), "{why}");
    assert!(matches!(l.board.task_check(l.chief(), &l.project, a.id, "  "), Err(BoardError::Refused(_))));
    assert!(matches!(l.board.task_check(&l.w1, &l.project, a.id, "fine"), Err(BoardError::NotAllowed(_))));
    // A worker's task is accepted, not checked.
    let Err(BoardError::Refused(why)) = l.board.task_check(&l.lead, &l.project, 2, "fine") else {
        panic!("a worker's task is not checked")
    };
    assert!(why.contains("accept"), "{why}");

    let checked = l.board.task_check(l.chief(), &l.project, a.id, " read hello.txt: 2 bytes, 68 69 ").unwrap();
    assert_eq!(checked.state, TaskState::Checked);
    assert_eq!(
        checked.check,
        Some(Check { what: "read hello.txt: 2 bytes, 68 69".to_owned(), by: Party::Member(member_of(l.chief()).id) })
    );
    // Nothing is written to the person: the Chief tells the user itself, in its own terminal.
    assert!(l.board.ledger().unread_for_person(l.project.id).unwrap().is_empty());
}

#[test]
fn a_defect_in_a_finished_feature_goes_back_to_its_lead_and_the_feature_in_hand_stays_as_it_was() {
    let l = leads(true);
    let a = l.feature_built_by("A", &l.w1);
    l.board.task_finish(&l.lead, None, "hello.txt holds hi").unwrap();
    l.board.task_check(l.chief(), &l.project, a.id, "read it").unwrap();
    // The lead is at B, with a task of B's out with w2.
    let b = give_feature(&l.board, l.chief(), &l.project, &l.lead, "B", "Next.");
    let b_task = l.board.task_new_given(&l.lead, &l.project, "B: the file", "Write it.", "w2").unwrap();
    let b_before = (l.board.reread(b.id).unwrap(), l.board.reread(b_task.id).unwrap());

    let reopened = l.board.rework(l.chief(), &l.project, a.id, "hello.txt holds hi! now, not hi").unwrap();
    assert_eq!(reopened.state, TaskState::Reopened);
    assert_eq!(reopened.check, None, "a feature sent back is not checked");
    let defect = l.unread_for(&l.lead);
    assert_eq!(defect.len(), 1);
    assert_eq!(defect[0].task_id, Some(a.id));
    assert!(defect[0].body.contains("hello.txt holds hi! now, not hi"), "{}", defect[0].body);
    assert!(defect[0].body.contains("finish T-1 again") && !defect[0].body.contains("cf4 "), "{}", defect[0].body);
    assert_eq!(l.board.inbox(&l.lead, &l.project).unwrap().len(), 1);

    // B, and the task out under it, are as they were; B is the one in the lead's hand.
    let b_after = (l.board.reread(b.id).unwrap(), l.board.reread(b_task.id).unwrap());
    assert_eq!(b_after, b_before);
    assert_eq!(l.board.ledger().open_task_of(member_of(&l.lead).id).unwrap().map(|t| t.id), Some(b.id));
    assert_eq!(l.board.ledger().open_task_of(member_of(&l.w2).id).unwrap().map(|t| t.id), Some(b_task.id));

    // A finish that names no feature is refused while one is sent back: it names both.
    let Err(BoardError::Refused(why)) = l.board.task_finish(&l.lead, None, "fixed") else {
        panic!("which feature is finished is not guessed")
    };
    assert!(why.contains("T-1") && why.contains("T-3"), "{why}");
    // Named, A is finished again; the Chief is brought one new result, and B is untouched.
    let again = l.board.task_finish(&l.lead, Some(a.id), "hello.txt holds hi again").unwrap();
    assert_eq!(again.state, TaskState::Finished);
    assert_eq!(l.results_about(l.chief(), &a), 2);
    assert_eq!(l.board.reread(b.id).unwrap(), b_before.0);
    assert_eq!(l.board.ledger().open_task_of(member_of(&l.lead).id).unwrap().map(|t| t.id), Some(b.id));
    // A feature that is not finished is not sent back.
    assert!(matches!(l.board.rework(l.chief(), &l.project, b.id, "no"), Err(BoardError::Refused(_))));
}

#[test]
fn a_lead_that_ends_its_turn_with_its_feature_open_and_nothing_out_is_asked_once() {
    let l = leads(true);
    let lead = member_of(&l.lead).id;
    let a = give_feature(&l.board, l.chief(), &l.project, &l.lead, "A", "As briefed.");
    let task = l.board.task_new_given(&l.lead, &l.project, "A: the file", "Write it.", "w1").unwrap();
    // A task of its own is out: the lead waits for it, and is asked nothing.
    assert!(!l.board.turn_end_counts(lead, None).unwrap());
    assert!(!l.board.turn_ended(lead, None).unwrap());
    l.board.inbox(&l.w1, &l.project).unwrap();
    l.board.task_finish(&l.w1, None, "written").unwrap();
    l.board.inbox(&l.lead, &l.project).unwrap();
    // Reported, not yet accepted: still out.
    assert!(!l.board.turn_ended(lead, None).unwrap());
    l.board.accepted(l.board.may_accept(&l.lead, &l.project, task.id).unwrap().id).unwrap();

    // Nothing out, nothing to read, the feature open: asked once whether it is finished.
    assert!(l.board.turn_end_counts(lead, None).unwrap());
    assert!(l.board.turn_ended(lead, None).unwrap());
    let asked = l.unread_for(&l.lead);
    assert_eq!(asked.len(), 1);
    assert_eq!((asked[0].kind, asked[0].task_id), (MessageKind::Nudge, Some(a.id)));
    assert!(asked[0].body.contains("finish it by its task id") && !asked[0].body.contains("cf4 "), "{}", asked[0].body);
    // Asking finishes nothing.
    assert_eq!(l.board.reread(a.id).unwrap().state, TaskState::Working);
    l.board.inbox(&l.lead, &l.project).unwrap();
    // Still quiet after its one nudge: escalates once to the Chief (`ARCH-21`), then stays quiet.
    assert!(l.board.turn_end_counts(lead, None).unwrap());
    assert!(l.board.turn_ended(lead, None).unwrap());
    assert!(l.unread_for(&l.lead).is_empty());
    let escalated = l.unread_for(l.chief());
    assert_eq!(escalated.len(), 1);
    assert!(escalated[0].body.contains("Lead lead1") && escalated[0].body.contains("T-1"), "{}", escalated[0].body);
    assert!(l.board.ledger().unread_for_person(l.project.id).unwrap().is_empty());
    l.board.inbox(l.chief(), &l.project).unwrap();
    // Third silent turn: neither nudged nor escalated again.
    assert!(!l.board.turn_end_counts(lead, None).unwrap());
    assert!(!l.board.turn_ended(lead, None).unwrap());
    assert!(l.unread_for(&l.lead).is_empty());
    assert!(l.unread_for(l.chief()).is_empty());
}

/// A lead that holds B with A sent back to it: A finished, checked and reopened with a
/// defect the lead has read; B open, with its task (T-4) out with w2.
fn a_reopened_beside_b(l: &Leads) -> (Task, Task, Task) {
    let a = l.feature_built_by("A", &l.w1);
    l.board.task_finish(&l.lead, None, "hello.txt holds hi").unwrap();
    let b = give_feature(&l.board, l.chief(), &l.project, &l.lead, "B", "Next.");
    let b_task = l.board.task_new_given(&l.lead, &l.project, "B: the file", "Write it.", "w2").unwrap();
    l.board.rework(l.chief(), &l.project, a.id, "hello.txt holds hi!").unwrap();
    assert_eq!(l.board.inbox(&l.lead, &l.project).unwrap().len(), 1, "the defect, read");
    (l.board.reread(a.id).unwrap(), l.board.reread(b.id).unwrap(), l.board.reread(b_task.id).unwrap())
}

#[test]
fn a_question_about_a_reopened_feature_leaves_the_feature_in_hand_as_it_was_and_its_answer_returns_to_it() {
    let l = leads(true);
    let (a, b, b_task) = a_reopened_beside_b(&l);
    // Which feature is not guessed: a question that names none is refused, naming both.
    let Err(BoardError::Refused(why)) = l.board.ask(&l.lead, None, "Which bytes?") else {
        panic!("a question is about one feature")
    };
    assert!(why.contains("T-1") && why.contains("T-3") && why.contains("by its task id"), "{why}");
    assert!(!why.contains("cf4 "), "{why}");

    let asked = l.board.ask(&l.lead, Some(a.id), "Is a line end after hi a defect too?").unwrap();
    assert_eq!((asked.task_id, asked.to), (Some(a.id), Party::Member(member_of(l.chief()).id)));
    // A stays sent back; B and its worker's task are as they were.
    assert_eq!(l.board.reread(a.id).unwrap().state, TaskState::Reopened);
    assert_eq!((l.board.reread(b.id).unwrap(), l.board.reread(b_task.id).unwrap()), (b.clone(), b_task.clone()));

    let answer = l.board.answer(l.chief(), &l.project, asked.id, "Yes: exactly the two bytes hi.").unwrap();
    assert_eq!((answer.task_id, answer.to), (Some(a.id), Party::Member(member_of(&l.lead).id)));
    let read = l.board.inbox(&l.lead, &l.project).unwrap();
    assert_eq!((read.len(), read[0].kind, read[0].task_id), (1, MessageKind::Answer, Some(a.id)));
    assert_eq!(l.board.reread(a.id).unwrap().state, TaskState::Reopened);
    assert_eq!((l.board.reread(b.id).unwrap(), l.board.reread(b_task.id).unwrap()), (b, b_task));

    // A question about B, named, is B's: B waits for its answer.
    let about_b = l.board.ask(&l.lead, Some(3), "Bye with a capital B?").unwrap();
    assert_eq!(about_b.task_id, Some(3));
    assert_eq!(l.board.reread(3).unwrap().state, TaskState::Waiting);
    // And a lead asks only about what it holds.
    assert!(matches!(l.board.ask(&l.lead, Some(2), "w1's?"), Err(BoardError::Refused(_))));
}

#[test]
fn no_lead_is_asked_whether_it_is_finished_while_a_question_of_its_is_outstanding() {
    let l = leads(true);
    let lead = member_of(&l.lead).id;
    // A sent back while the lead holds nothing else, and its question about A put.
    let a = l.feature_built_by("A", &l.w1);
    l.board.task_finish(&l.lead, None, "hello.txt holds hi").unwrap();
    l.board.rework(l.chief(), &l.project, a.id, "hello.txt holds hi!").unwrap();
    l.board.inbox(&l.lead, &l.project).unwrap();
    let asked = l.board.ask(&l.lead, None, "Is a line end a defect too?").unwrap();
    assert_eq!(asked.task_id, Some(a.id), "the one open feature, unnamed");
    assert!(!l.board.turn_end_counts(lead, None).unwrap());
    assert!(!l.board.turn_ended(lead, None).unwrap());
    assert!(l.unread_for(&l.lead).is_empty());

    // Answered and read: now, quiet with A open, it is asked once.
    l.board.answer(l.chief(), &l.project, asked.id, "Yes.").unwrap();
    l.board.inbox(&l.lead, &l.project).unwrap();
    assert!(l.board.turn_ended(lead, None).unwrap());
    let nudge = l.unread_for(&l.lead);
    assert_eq!((nudge.len(), nudge[0].kind, nudge[0].task_id), (1, MessageKind::Nudge, Some(a.id)));

    // With B in hand and a question about reopened A outstanding: nothing either.
    let l = leads(true);
    let (a, _, _) = a_reopened_beside_b(&l);
    let lead = member_of(&l.lead).id;
    // B's task reported and accepted, and the report read: nothing is out.
    l.board.inbox(&l.w2, &l.project).unwrap();
    let done = l.board.task_finish(&l.w2, None, "written").unwrap();
    l.board.inbox(&l.lead, &l.project).unwrap();
    l.board.accepted(l.board.may_accept(&l.lead, &l.project, done.id).unwrap().id).unwrap();
    assert!(l.board.turn_end_counts(lead, None).unwrap(), "without the question, it would be asked");
    l.board.ask(&l.lead, Some(a.id), "Line end?").unwrap();
    assert!(!l.board.turn_end_counts(lead, None).unwrap());
    assert!(!l.board.turn_ended(lead, None).unwrap());
}

#[test]
fn a_question_about_a_feature_finished_since_does_not_silence_the_lead_for_its_next() {
    let l = leads(true);
    let lead = member_of(&l.lead).id;
    let a = l.feature_built_by("A", &l.w1);
    l.board.task_finish(&l.lead, None, "hello.txt holds hi").unwrap();
    l.board.rework(l.chief(), &l.project, a.id, "hello.txt holds hi!").unwrap();
    l.board.inbox(&l.lead, &l.project).unwrap();
    l.board.ask(&l.lead, Some(a.id), "Line end too?").unwrap();
    // The Chief says it rather than answering the question, and the lead finishes A.
    l.board.say(l.chief(), &l.project, "lead1", "Yes, no line end.").unwrap();
    l.board.inbox(&l.lead, &l.project).unwrap();
    l.board.task_finish(&l.lead, Some(a.id), "hello.txt holds hi").unwrap();
    // B, quiet with nothing out: the question about A, finished, holds nothing back.
    give_feature(&l.board, l.chief(), &l.project, &l.lead, "B", "Next.");
    assert!(l.board.turn_end_counts(lead, None).unwrap());
    assert!(l.board.turn_ended(lead, None).unwrap());
}

#[test]
fn a_lead_waiting_for_an_answer_is_not_asked_whether_it_is_finished() {
    let l = leads(true);
    let lead = member_of(&l.lead).id;
    give_feature(&l.board, l.chief(), &l.project, &l.lead, "A", "As briefed.");
    l.board.ask(&l.lead, None, "Which file?").unwrap();
    assert!(!l.board.turn_end_counts(lead, None).unwrap());
    assert!(!l.board.turn_ended(lead, None).unwrap());
    assert!(l.unread_for(&l.lead).is_empty());
}

#[test]
fn legacy_no_chief_store_keeps_finishing_existing_feature_to_person_and_blocks_new_person_assign() {
    let l = leads(false);
    // Person can no longer assign new features to a Lead even in a legacy Chief-less store.
    assert!(matches!(
        l.board.task_new_given(&Caller::Person, &l.project, "Blocked", "", "lead1"),
        Err(BoardError::Refused(_))
    ));
    // A pre-existing feature already held by lead1 (from before upgrade) can still finish cleanly.
    let f = l.board.ledger().task_add(l.project.id, "A", "Legacy.", 1_000).unwrap();
    l.board.ledger().task_set_assignee(f.id, Some(member_of(&l.lead).id), 1_000).unwrap();
    l.board.ledger().task_set_state(f.id, TaskState::Working, 1_000).unwrap();
    l.board.task_finish(&l.lead, Some(f.id), "hello.txt holds hi").unwrap();
    let told = l.board.ledger().unread_for_person(l.project.id).unwrap();
    assert_eq!(told.len(), 1);
    assert_eq!((told[0].kind, told[0].task_id), (MessageKind::Result, Some(f.id)));
    let checked = l.board.task_check(&Caller::Person, &l.project, f.id, "read it myself").unwrap();
    assert_eq!(checked.state, TaskState::Checked);
    assert_eq!(checked.check.map(|c| c.by), Some(Party::Person));
}

#[test]
fn adding_a_chief_to_a_legacy_leads_only_project_takes_no_existing_work_from_leads() {
    let l = leads(false);
    let you = Caller::Person;
    let lead2 = Caller::Member(
        l.board.member_add(&you, &l.project, "lead2", MemberRole::Lead, "pi", None, &[], "p-l2").unwrap(),
    );
    let f1 = l.board.ledger().task_add(l.project.id, "Legacy feature", "In flight.", 1_000).unwrap();
    l.board.ledger().task_set_assignee(f1.id, Some(member_of(&l.lead).id), 1_000).unwrap();
    l.board.ledger().task_set_state(f1.id, TaskState::Working, 1_000).unwrap();
    let w_task =
        l.board.task_new_routed(&l.lead, &l.project, "Subtask 1", "Do it", MemberRole::Worker, Tier::Standard).unwrap();
    let q = l.board.ask(&l.w1, Some(w_task.id), "Which format?").unwrap();
    assert_eq!(q.to, Party::Member(member_of(&l.lead).id));

    // Add a Chief to restore a legacy Chief-less store: lead1's existing work stays untouched.
    let chief = Caller::Member(
        l.board.member_add(&you, &l.project, "chief", MemberRole::Chief, "pi", None, &[], "p-ch").unwrap(),
    );
    assert_eq!(l.board.ledger().task(f1.id).unwrap().unwrap().assignee, Some(member_of(&l.lead).id));
    assert_eq!(
        l.board.owner_of(&l.board.ledger().task(w_task.id).unwrap().unwrap()).unwrap(),
        Party::Member(member_of(&l.lead).id)
    );

    // lead1 still answers its worker, accepts its worker's task, and finishes F1; F1's result now
    // routes to the newly added Chief!
    l.board.answer(&l.lead, &l.project, q.id, "JSON").unwrap();
    while !l.board.inbox(&l.w1, &l.project).unwrap().is_empty() {}
    l.board.task_finish(&l.w1, Some(w_task.id), "done").unwrap();
    let acc = l.board.may_accept(&l.lead, &l.project, w_task.id).unwrap();
    l.board.accepted(acc.id).unwrap();
    l.board.task_finish(&l.lead, Some(f1.id), "F1 complete").unwrap();
    let chief_unread = l.board.ledger().unread_for_member(member_of(&chief).id).unwrap();
    assert_eq!(chief_unread.len(), 1);
    assert_eq!(chief_unread[0].kind, MessageKind::Result);
    assert_eq!(chief_unread[0].task_id, Some(f1.id));
    assert!(l.board.ledger().unread_for_member(member_of(&lead2).id).unwrap().is_empty());
}

#[test]
fn removing_a_lead_hands_over_to_chosen_lead_or_defaults_to_queue_and_chief_and_chief_cannot_be_removed() {
    let demo = demo();
    let you = Caller::Person;
    let lead1_m =
        demo.board.member_add(&you, &demo.project, "lead1", MemberRole::Lead, "pi", None, &[], "p-l1").unwrap();
    let lead2_m =
        demo.board.member_add(&you, &demo.project, "lead2", MemberRole::Lead, "pi", None, &[], "p-l2").unwrap();
    let lead1 = Caller::Member(lead1_m.clone());
    let lead2 = Caller::Member(lead2_m.clone());

    let f0 = give_feature(&demo.board, &demo.chief, &demo.project, &lead1, "Reopened feat", "Old");
    demo.board.task_finish(&lead1, Some(f0.id), "first try").unwrap();
    demo.board.rework(&demo.chief, &demo.project, f0.id, "fix edge case").unwrap();
    demo.board.inbox(&lead1, &demo.project).unwrap();

    let f1 = give_feature(&demo.board, &demo.chief, &demo.project, &lead1, "Active feat", "New");
    // Holding reopened F0 beside F1, lead1 names the feature its task is for.
    let w_task = demo
        .board
        .task_new_given_as(&lead1, &demo.project, "Worker job", "Do it", "w1", None, &[], Some(f1.id))
        .unwrap();
    assert_eq!(w_task.parent_feature_id, Some(f1.id));
    let q1 = demo.board.ask(&demo.worker, Some(w_task.id), "Which port?").unwrap();
    demo.board.ledger().mark_read(&[q1.id], 5_000).unwrap();
    let n1 = demo.board.say(&demo.chief, &demo.project, "lead1", "Keep it simple").unwrap();

    // Handover to self, to a worker, or to Chief is refused.
    assert!(demo.board.member_remove_with(&you, &demo.project, "lead1", Some("lead1")).is_err());
    assert!(demo.board.member_remove_with(&you, &demo.project, "lead1", Some("w1")).is_err());
    assert!(demo.board.member_remove_with(&you, &demo.project, "lead1", Some("chief")).is_err());

    // Handover to lead2 transfers everything atomically and sends a Handover summary message.
    let removal = demo.board.member_remove_with(&you, &demo.project, "lead1", Some("lead2")).unwrap();
    assert_eq!(removal.handed_over_to.as_ref().map(|m| m.name.as_str()), Some("lead2"));
    assert_eq!(removal.handed_over_tasks, 3);
    assert!(removal.handed_over_messages >= 2);
    assert!(demo.board.ledger().member_by_name(demo.project.id, "lead1").unwrap().is_none());

    assert_eq!(demo.board.ledger().task(f0.id).unwrap().unwrap().assignee, Some(lead2_m.id));
    assert_eq!(demo.board.ledger().task(f1.id).unwrap().unwrap().assignee, Some(lead2_m.id));
    let w_after = demo.board.ledger().task(w_task.id).unwrap().unwrap();
    assert_eq!(w_after.given_by, Some(lead2_m.id));
    assert_eq!(w_after.parent_feature_id, Some(f1.id), "a task stays its feature's across the handover");
    assert_eq!(demo.board.owner_of(&w_after).unwrap(), Party::Member(lead2_m.id));

    let l2_unread = demo.board.ledger().unread_for_member(lead2_m.id).unwrap();
    assert!(l2_unread.iter().any(|m| m.kind == MessageKind::Handover && m.body.contains("lead1")));
    assert!(l2_unread.iter().any(|m| m.id == q1.id));
    assert!(l2_unread.iter().any(|m| m.id == n1.id));

    demo.board.answer(&lead2, &demo.project, q1.id, "Use 8080").unwrap();
    while !demo.board.inbox(&demo.worker, &demo.project).unwrap().is_empty() {}
    demo.board.task_finish(&demo.worker, Some(w_task.id), "port 8080 set").unwrap();
    let acc = demo.board.may_accept(&lead2, &demo.project, w_task.id).unwrap();
    demo.board.accepted(acc.id).unwrap();
    assert!(demo.board.task_finish(&lead2, None, "ambiguous").is_err());
    demo.board.task_finish(&lead2, Some(f0.id), "F0 fixed").unwrap();
    demo.board.task_finish(&lead2, Some(f1.id), "F1 done").unwrap();

    // Removing the Chief is unconditionally refused, even when idle and another Lead exists.
    let ch_msgs: Vec<i64> =
        demo.board.ledger().unread_for_member(member_of(&demo.chief).id).unwrap().iter().map(|m| m.id).collect();
    demo.board.ledger().mark_read(&ch_msgs, 6_000).unwrap();
    assert!(matches!(demo.board.member_remove_with(&you, &demo.project, "chief", None), Err(BoardError::Refused(_))));
    assert!(matches!(
        demo.board.member_remove_with(&you, &demo.project, "chief", Some("lead2")),
        Err(BoardError::Refused(_))
    ));
}

/// A project with a Chief and leads `lead1` and `lead2`, `lead1` holding `F1`, finished and sent
/// back by the Chief (`Reopened`), and `F2` at work.
fn lead_with_reopened_feature() -> (Demo, Caller, Caller, Task, Task) {
    let demo = demo();
    let you = Caller::Person;
    let lead1 = Caller::Member(
        demo.board.member_add(&you, &demo.project, "lead1", MemberRole::Lead, "pi", None, &[], "p-l1").unwrap(),
    );
    let lead2 = Caller::Member(
        demo.board.member_add(&you, &demo.project, "lead2", MemberRole::Lead, "pi", None, &[], "p-l2").unwrap(),
    );
    let f1 = give_feature(&demo.board, &demo.chief, &demo.project, &lead1, "Login", "Build the login page.");
    demo.board.task_finish(&lead1, Some(f1.id), "login built").unwrap();
    demo.board.rework(&demo.chief, &demo.project, f1.id, "The submit button does nothing.").unwrap();
    assert_eq!(demo.board.reread(f1.id).unwrap().state, TaskState::Reopened);
    let f2 = give_feature(&demo.board, &demo.chief, &demo.project, &lead1, "Signup", "Build the signup page.");
    assert!(matches!(demo.board.reread(f2.id).unwrap().state, TaskState::Queued | TaskState::Working));
    (demo, lead1, lead2, f1, f2)
}

#[test]
fn an_idle_lead_given_a_removed_leads_features_gets_each_brief_and_its_latest_defect() {
    let (demo, _lead1, lead2, f1, f2) = lead_with_reopened_feature();
    let lead2_id = member_of(&lead2).id;
    demo.board.member_remove_with(&Caller::Person, &demo.project, "lead1", Some("lead2")).unwrap();

    assert_eq!(demo.board.reread(f1.id).unwrap().assignee, Some(lead2_id));
    assert_eq!(demo.board.reread(f2.id).unwrap().assignee, Some(lead2_id));
    let unread = demo.board.ledger().unread_for_member(lead2_id).unwrap();
    let given = |task: &Task| {
        unread
            .iter()
            .find(|m| m.kind == MessageKind::Task && m.task_id == Some(task.id))
            .map(|m| m.body.clone())
            .unwrap_or_else(|| panic!("{} is not given to lead2: {unread:?}", task_label(task.id)))
    };
    let f1_body = given(&f1);
    assert!(f1_body.contains("Build the login page."), "{f1_body}");
    assert!(f1_body.contains("The submit button does nothing."), "{f1_body}");
    let f2_body = given(&f2);
    assert!(f2_body.contains("Build the signup page."), "{f2_body}");
    // Each feature's own instructions travel with it, once; none is moved over a second time.
    assert_eq!(unread.iter().filter(|m| m.kind == MessageKind::Task).count(), 2, "{unread:?}");

    let handover = unread.iter().find(|m| m.kind == MessageKind::Handover).unwrap();
    assert!(handover.body.contains("(sent back, to be fixed)"), "{}", handover.body);
    let f2_line =
        format!("{} ({}): Signup", task_label(f2.id), super::state_word(demo.board.reread(f2.id).unwrap().state));
    assert!(handover.body.contains(&f2_line), "{}", handover.body);
    for debug in ["Reopened", "Working", "Queued", "Question", "Task)"] {
        assert!(!handover.body.contains(debug), "{debug} in {}", handover.body);
    }
}

#[test]
fn a_reopened_feature_put_back_in_line_reaches_the_next_lead_with_its_brief_and_defect() {
    let (demo, _lead1, lead2, f1, f2) = lead_with_reopened_feature();
    let lead2_id = member_of(&lead2).id;
    // lead2 is busy with a feature of its own: lead1's go back in line, the oldest first.
    let f0 = give_feature(&demo.board, &demo.chief, &demo.project, &lead2, "Profile", "Build the profile page.");
    demo.board.member_remove_with(&Caller::Person, &demo.project, "lead1", None).unwrap();
    assert_eq!(demo.board.reread(f1.id).unwrap().state, TaskState::Lined);
    assert_eq!(demo.board.reread(f2.id).unwrap().state, TaskState::Lined);

    demo.board.task_finish(&lead2, Some(f0.id), "profile built").unwrap();
    let f1_now = demo.board.reread(f1.id).unwrap();
    assert_eq!((f1_now.state, f1_now.assignee), (TaskState::Queued, Some(lead2_id)));
    let unread = demo.board.ledger().unread_for_member(lead2_id).unwrap();
    let body = &unread.iter().find(|m| m.kind == MessageKind::Task && m.task_id == Some(f1.id)).unwrap().body;
    assert!(body.contains("Build the login page."), "{body}");
    assert!(body.contains("The submit button does nothing."), "{body}");
}

#[test]
fn removing_a_lead_with_no_chief_hands_its_unread_and_questions_to_the_person() {
    let leads = leads(false);
    let (board, project) = (&leads.board, &leads.project);
    let lead_id = member_of(&leads.lead).id;
    // A feature lead1 held from before the upgrade (a Chief-less store cannot give new ones).
    let feature = board.ledger().task_add(project.id, "Feature", "Build it.", 1_000).unwrap();
    board.ledger().task_set_assignee(feature.id, Some(lead_id), 1_000).unwrap();
    board.ledger().task_set_state(feature.id, TaskState::Working, 1_000).unwrap();
    let sub = board.task_new_given(&leads.lead, project, "Sub", "Do it.", "w1").unwrap();
    let question = board.ask(&leads.w1, Some(sub.id), "Which port?").unwrap();
    assert_eq!(question.to, Party::Member(lead_id));
    // A note waiting unread for the lead (a worker's own `say` goes to whoever it answers to).
    let note = board
        .ledger()
        .message_add(
            &NewMessage {
                project_id: project.id,
                to: Party::Member(lead_id),
                from: Party::Member(member_of(&leads.w2).id),
                task_id: None,
                kind: MessageKind::Note,
                body: "A note for the lead.",
                reply_to: None,
            },
            1_000,
        )
        .unwrap();

    let removal = board.member_remove_with(&Caller::Person, project, "lead1", None).unwrap();
    assert!(removal.handed_over_to.is_none());
    assert_eq!(removal.handed_over_messages, 2);
    // Nothing stays addressed to the departed lead.
    assert!(board.ledger().unread_for_member(lead_id).unwrap().is_empty());
    assert!(board.ledger().unanswered_questions_to(lead_id).unwrap().is_empty());
    let for_person = board.ledger().unread_for_person(project.id).unwrap();
    assert!(for_person.iter().any(|m| m.id == question.id), "{for_person:?}");
    assert!(for_person.iter().any(|m| m.id == note.id), "{for_person:?}");
    assert!(for_person.iter().any(|m| m.kind == MessageKind::Handover && m.body.contains("lead1")), "{for_person:?}");
    assert_eq!(board.reread(sub.id).unwrap().given_by, None);
    assert_eq!(board.reread(feature.id).unwrap().state, TaskState::Backlog);
    // The person answers the worker's question.
    board.answer(&Caller::Person, project, question.id, "8080").unwrap();
}

#[test]
fn removing_last_lead_without_handover_returns_feature_to_backlog_and_delegates_to_chief() {
    let demo = demo();
    let you = Caller::Person;
    let lead1 = Caller::Member(
        demo.board.member_add(&you, &demo.project, "lead1", MemberRole::Lead, "pi", None, &[], "p-l1").unwrap(),
    );
    let f1 = give_feature(&demo.board, &demo.chief, &demo.project, &lead1, "Core feature", "Ship it");
    let w_task = demo.board.task_new_given(&lead1, &demo.project, "Subtask", "Do it", "w1").unwrap();
    let q1 = demo.board.ask(&demo.worker, Some(w_task.id), "Which port?").unwrap();

    // Explicit --handover chief is refused.
    assert!(matches!(
        demo.board.member_remove_with(&you, &demo.project, "lead1", Some("chief")),
        Err(BoardError::Refused(_))
    ));

    // Default removal (no --handover) returns F1 to backlog (no other Lead) and gives W1 + Q1 + Handover to Chief.
    let removal = demo.board.member_remove_with(&you, &demo.project, "lead1", None).unwrap();
    assert_eq!(removal.handed_over_to.as_ref().map(|m| m.name.as_str()), Some("chief"));
    let f1_after = demo.board.reread(f1.id).unwrap();
    assert_eq!((f1_after.state, f1_after.assignee), (TaskState::Backlog, None));
    let w_after = demo.board.reread(w_task.id).unwrap();
    assert_eq!(w_after.given_by, Some(member_of(&demo.chief).id));
    let ch_unread = demo.board.ledger().unread_for_member(member_of(&demo.chief).id).unwrap();
    assert!(ch_unread.iter().any(|m| m.id == q1.id));
    assert!(ch_unread.iter().any(|m| m.kind == MessageKind::Handover && m.body.contains("lead1")));
}

#[test]
fn two_leads_with_overlapping_work_cannot_accept_or_rework_each_others_tasks() {
    let demo = demo();
    let you = Caller::Person;
    let lead1 = Caller::Member(
        demo.board.member_add(&you, &demo.project, "lead1", MemberRole::Lead, "pi", None, &[], "p-l1").unwrap(),
    );
    let lead2 = Caller::Member(
        demo.board.member_add(&you, &demo.project, "lead2", MemberRole::Lead, "pi", None, &[], "p-l2").unwrap(),
    );
    let f1 = give_feature(&demo.board, &demo.chief, &demo.project, &lead1, "Edit shared.rs part A", "A");
    let f2 = give_feature(&demo.board, &demo.chief, &demo.project, &lead2, "Edit shared.rs part B", "B");
    let w2 = demo
        .board
        .member_add_tiered(
            &you,
            &demo.project,
            "w2",
            MemberRole::Worker,
            Some(Tier::Complex),
            "pi",
            None,
            &[],
            "pass-w2",
        )
        .unwrap();
    let w2_caller = Caller::Member(w2);
    let t1 = demo.board.task_new_given(&lead1, &demo.project, "Shared A", "Edit shared.rs", "w1").unwrap();
    let t2 = demo.board.task_new_given(&lead2, &demo.project, "Shared B", "Edit shared.rs", "w2").unwrap();
    demo.board.task_finish(&demo.worker, Some(t1.id), "A done").unwrap();
    demo.board.task_finish(&w2_caller, Some(t2.id), "B done").unwrap();

    // Neither lead can accept or rework the other's worker task; refusal names the actual owner.
    let e1 = demo.board.may_accept(&lead2, &demo.project, t1.id).unwrap_err().to_string();
    assert!(e1.contains("lead1"), "{e1}");
    let e2 = demo.board.rework(&lead2, &demo.project, t1.id, "nope").unwrap_err().to_string();
    assert!(e2.contains("lead1"), "{e2}");
    let e3 = demo.board.may_accept(&lead1, &demo.project, t2.id).unwrap_err().to_string();
    assert!(e3.contains("lead2"), "{e3}");
    let e4 = demo.board.rework(&lead1, &demo.project, t2.id, "nope").unwrap_err().to_string();
    assert!(e4.contains("lead2"), "{e4}");

    // Each lead accepts its own task and finishes its own feature; neither can check the other's.
    demo.board.accepted(demo.board.may_accept(&lead1, &demo.project, t1.id).unwrap().id).unwrap();
    demo.board.accepted(demo.board.may_accept(&lead2, &demo.project, t2.id).unwrap().id).unwrap();
    demo.board.task_finish(&lead1, Some(f1.id), "A shipped").unwrap();
    demo.board.task_finish(&lead2, Some(f2.id), "B shipped").unwrap();
    let e5 = demo.board.task_check(&lead1, &demo.project, f2.id, "tried").unwrap_err().to_string();
    assert!(e5.contains("chief"), "{e5}");

    // Chief independently checks both.
    let c1 = demo.board.task_check(&demo.chief, &demo.project, f1.id, "verified A in shared.rs").unwrap();
    let c2 = demo.board.task_check(&demo.chief, &demo.project, f2.id, "verified B in shared.rs").unwrap();
    assert_eq!(c1.state, TaskState::Checked);
    assert_eq!(c2.state, TaskState::Checked);
}

#[test]
fn five_leads_shared_fifo_queue_with_needs_dispatches_all_without_stranding() {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let project = board.project_add(&you, "/work/leads5", None).unwrap();
    board.member_add(&you, &project, "chief", MemberRole::Chief, "pi", None, &[], "p-chief").unwrap();
    for n in 1..=5 {
        board
            .member_add(&you, &project, &format!("lead{n}"), MemberRole::Lead, "pi", None, &[], &format!("p-l{n}"))
            .unwrap();
    }
    let chief = board.caller(Some("p-chief")).unwrap();
    let lead1 = board.caller(Some("p-l1")).unwrap();
    // Only the Chief can route `--role lead`; person and a lead are refused.
    assert!(board.task_new_routed_with_needs(&you, &project, "No", "", MemberRole::Lead, None, &[], None).is_err());
    assert!(board.task_new_routed_with_needs(&lead1, &project, "No", "", MemberRole::Lead, None, &[], None).is_err());

    // Queue 5 immediate features + 2 dependent (--needs) features across 5 Leads.
    let mut feats = Vec::new();
    for n in 1..=5 {
        let f = board
            .task_new_routed_with_needs(&chief, &project, &format!("F{n}"), "build", MemberRole::Lead, None, &[], None)
            .unwrap();
        assert_eq!(f.state, TaskState::Queued);
        assert_eq!(holder(&board, &f).as_deref(), Some(format!("lead{n}").as_str()));
        feats.push(f);
    }
    let f6 = board
        .task_new_routed_with_needs(&chief, &project, "F6", "after F1", MemberRole::Lead, None, &[feats[0].id], None)
        .unwrap();
    let f7 = board
        .task_new_routed_with_needs(&chief, &project, "F7", "after F2", MemberRole::Lead, None, &[feats[1].id], None)
        .unwrap();
    assert_eq!((f6.state, f6.assignee), (TaskState::Lined, None));
    assert_eq!((f7.state, f7.assignee), (TaskState::Lined, None));

    // Finish F1 on lead1 -> F6 immediately unblocks and dispatches to lead1 (no stranding!).
    board.inbox(&lead1, &project).unwrap();
    board.task_finish(&lead1, Some(feats[0].id), "F1 done").unwrap();
    let f6_now = board.reread(f6.id).unwrap();
    assert_eq!((f6_now.state, holder(&board, &f6_now).as_deref()), (TaskState::Queued, Some("lead1")));
    assert_eq!(board.reread(f7.id).unwrap().state, TaskState::Lined);

    // Finish F2 on lead2 -> F7 dispatches to lead2.
    let lead2 = board.caller(Some("p-l2")).unwrap();
    board.inbox(&lead2, &project).unwrap();
    board.task_finish(&lead2, Some(feats[1].id), "F2 done").unwrap();
    let f7_now = board.reread(f7.id).unwrap();
    assert_eq!((f7_now.state, holder(&board, &f7_now).as_deref()), (TaskState::Queued, Some("lead2")));

    // Removing lead1 with no --handover puts F6 at the head of the Lead queue (dispatches to a free Lead).
    let lead3 = board.caller(Some("p-l3")).unwrap();
    board.inbox(&lead3, &project).unwrap();
    board.task_finish(&lead3, Some(feats[2].id), "F3 done").unwrap();
    let f8 =
        board.task_new_routed_with_needs(&chief, &project, "F8", "later", MemberRole::Lead, None, &[], None).unwrap();
    assert_eq!(holder(&board, &f8).as_deref(), Some("lead3"));
    let f9 =
        board.task_new_routed_with_needs(&chief, &project, "F9", "waiting", MemberRole::Lead, None, &[], None).unwrap();
    assert_eq!(f9.state, TaskState::Lined);
    board.member_remove_with(&you, &project, "lead1", None).unwrap();
    assert_eq!(board.reread(f6.id).unwrap().state, TaskState::Lined);
    // When lead4 finishes F4, F6 (placed at head on lead1 removal) dispatches BEFORE F9!
    let lead4 = board.caller(Some("p-l4")).unwrap();
    board.inbox(&lead4, &project).unwrap();
    board.task_finish(&lead4, Some(feats[3].id), "F4 done").unwrap();
    assert_eq!(holder(&board, &board.reread(f6.id).unwrap()).as_deref(), Some("lead4"));
    assert_eq!(board.reread(f9.id).unwrap().state, TaskState::Lined);
}

#[test]
fn removing_lead_with_waiting_feature_resets_to_queued_includes_open_question_and_routes_answer() {
    let demo = demo();
    let you = Caller::Person;
    let lead1_m =
        demo.board.member_add(&you, &demo.project, "lead1", MemberRole::Lead, "pi", None, &[], "p-l1").unwrap();
    let lead2_m =
        demo.board.member_add(&you, &demo.project, "lead2", MemberRole::Lead, "pi", None, &[], "p-l2").unwrap();
    let lead1 = Caller::Member(lead1_m.clone());
    let lead2 = Caller::Member(lead2_m.clone());

    let f1 = give_feature(&demo.board, &demo.chief, &demo.project, &lead1, "Auth flow", "Implement login");
    let q1 = demo.board.ask(&lead1, Some(f1.id), "OAuth or magic link?").unwrap();
    assert_eq!(demo.board.reread(f1.id).unwrap().state, TaskState::Waiting);

    // Hand over to idle lead2: feature resets from Waiting -> Queued and brief carries open question.
    demo.board.member_remove_with(&you, &demo.project, "lead1", Some("lead2")).unwrap();
    let f1_after = demo.board.reread(f1.id).unwrap();
    assert_eq!((f1_after.state, f1_after.assignee), (TaskState::Queued, Some(lead2_m.id)));
    let l2_unread = demo.board.ledger().unread_for_member(lead2_m.id).unwrap();
    let task_msg = l2_unread.iter().find(|m| m.kind == MessageKind::Task && m.task_id == Some(f1.id)).unwrap();
    assert!(task_msg.body.contains("OAuth or magic link?"), "{}", task_msg.body);

    // Reading inbox delivers the handover note and task instruction (1 message per turn),
    // advancing lead2's handed-over feature from Queued -> Working.
    for _ in 0..l2_unread.len() {
        demo.board.inbox(&lead2, &demo.project).unwrap();
    }
    assert_eq!(demo.board.reread(f1.id).unwrap().state, TaskState::Working);

    // Answering lead1's question redirects to lead2 (never the departed lead1 row).
    demo.board.answer(&demo.chief, &demo.project, q1.id, "Magic link.").unwrap();
    assert!(demo.board.ledger().unread_for_member(lead1_m.id).unwrap().is_empty());
    let redirected = demo.board.ledger().unread_for_member(lead2_m.id).unwrap();
    assert!(
        redirected.iter().any(|m| m.kind == MessageKind::Answer
            && m.body.contains("Magic link.")
            && m.body.contains("OAuth or magic link?")),
        "{redirected:?}"
    );

    // Removing the last lead with a waiting feature puts it in backlog; answering its question is refused cleanly.
    let q2 = demo.board.ask(&lead2, Some(f1.id), "Token TTL?").unwrap();
    demo.board.member_remove_with(&you, &demo.project, "lead2", None).unwrap();
    assert_eq!(demo.board.reread(f1.id).unwrap().state, TaskState::Backlog);
    assert!(matches!(demo.board.answer(&demo.chief, &demo.project, q2.id, "24h"), Err(BoardError::Refused(_))));
    assert!(demo.board.ledger().unread_for_member(lead2_m.id).unwrap().is_empty());
}

#[test]
fn coordinator_attention_for_a_lead_offers_a_backup_switch_only_with_an_active_backup() {
    // No backup at all: the backup CTA is omitted.
    let l = leads(true);
    let lead_id = member_of(&l.lead).id;
    assert!(l.board.tell_coordinator_attention(lead_id, "quota reached", Some("quota")).unwrap());
    let told = l.unread_for(l.chief());
    assert_eq!(told.len(), 1);
    assert!(!told[0].body.contains("Switch @lead1 to its backup now"), "{}", told[0].body);
    assert!(
        told[0].body.contains("Ask the user to inspect @lead1's terminal or switch its harness or model."),
        "{}",
        told[0].body
    );

    // An active backup: the backup CTA is included.
    let l = leads(true);
    let lead_id = member_of(&l.lead).id;
    l.board.member_backup(&Caller::Person, &l.project, "lead1", None, &runs_on("codex"), "p-b1").unwrap();
    assert!(l.board.tell_coordinator_attention(lead_id, "quota reached", None).unwrap());
    let told = l.unread_for(l.chief());
    assert_eq!(told.len(), 1);
    assert!(told[0].body.contains("Switch @lead1 to its backup now"), "{}", told[0].body);

    // Only a stopped backup: the backup CTA is omitted again.
    let l = leads(true);
    let lead_id = member_of(&l.lead).id;
    let backup = l.board.member_backup(&Caller::Person, &l.project, "lead1", None, &runs_on("codex"), "p-b1").unwrap();
    l.board.ledger().member_set_stopped(backup.id, true).unwrap();
    assert!(l.board.tell_coordinator_attention(lead_id, "quota reached", None).unwrap());
    let told = l.unread_for(l.chief());
    assert_eq!(told.len(), 1);
    assert!(!told[0].body.contains("Switch @lead1 to its backup now"), "{}", told[0].body);
    assert!(
        told[0].body.contains("Ask the user to inspect @lead1's terminal or switch its harness or model."),
        "{}",
        told[0].body
    );

    // Only a removed backup: the backup CTA is omitted again.
    let l = leads(true);
    let lead_id = member_of(&l.lead).id;
    l.board.member_backup(&Caller::Person, &l.project, "lead1", None, &runs_on("codex"), "p-b1").unwrap();
    l.board.member_remove(&Caller::Person, &l.project, "lead1-backup").unwrap();
    assert!(l.board.tell_coordinator_attention(lead_id, "quota reached", None).unwrap());
    let told = l.unread_for(l.chief());
    assert_eq!(told.len(), 1);
    assert!(!told[0].body.contains("Switch @lead1 to its backup now"), "{}", told[0].body);
    assert!(
        told[0].body.contains("Ask the user to inspect @lead1's terminal or switch its harness or model."),
        "{}",
        told[0].body
    );
}

/// One way a lead writes a task, for the feature it names (`None`: none).
type WriteFor<'a> = dyn Fn(Option<i64>) -> Result<Task, BoardError> + 'a;

/// Unread notes from the board about `task`, for `to`.
fn notes_about(board: &Board, to: &Caller, task: i64) -> Vec<Message> {
    board
        .ledger()
        .unread_for_member(member_of(to).id)
        .unwrap()
        .into_iter()
        .filter(|m| m.kind == MessageKind::Note && m.from == Party::Board && m.task_id == Some(task))
        .collect()
}

#[test]
fn a_leads_new_task_is_for_the_feature_it_holds_and_with_two_or_more_for_the_one_it_names() {
    let you = Caller::Person;
    let one = leads(true);
    // Holding none: a task is no feature's, and naming one is refused.
    assert_eq!(one.board.task_new(&one.lead, &one.project, "Loose", "").unwrap().parent_feature_id, None);
    let Err(BoardError::Refused(why)) =
        one.board.task_new_with_needs(&one.lead, &one.project, "Loose", "", &[], Some(1))
    else {
        panic!("a lead holding no feature names none")
    };
    assert!(why.contains("holds no feature") && why.contains("T-1"), "{why}");

    // Holding one: its tasks are that feature's, named or not; another named is refused.
    let a = give_feature(&one.board, one.chief(), &one.project, &one.lead, "A", "Build A.");
    let auto = one.board.task_new(&one.lead, &one.project, "A: one", "").unwrap();
    assert_eq!(auto.parent_feature_id, Some(a.id));
    let named = one.board.task_new_with_needs(&one.lead, &one.project, "A: two", "", &[], Some(a.id)).unwrap();
    assert_eq!(named.parent_feature_id, Some(a.id));
    let Err(BoardError::Refused(why)) =
        one.board.task_new_with_needs(&one.lead, &one.project, "A: three", "", &[], Some(auto.id))
    else {
        panic!("a lead's task is for a feature it holds")
    };
    assert!(why.contains(&format!("{} is not a feature lead1 holds", task_label(auto.id))), "{why}");

    // Holding two (B in hand, A sent back): which is not guessed, on every way a task is written.
    let l = leads(true);
    let (a, b, b_task) = a_reopened_beside_b(&l);
    let both = format!("{} and {}", task_label(a.id), task_label(b.id));
    let ways: [(&str, Box<WriteFor<'_>>); 4] = [
        ("backlog", Box::new(|named| l.board.task_new_with_needs(&l.lead, &l.project, "Fix", "", &[], named))),
        ("named", Box::new(|named| l.board.task_new_given_as(&l.lead, &l.project, "Fix", "", "w1", None, &[], named))),
        (
            "routed",
            Box::new(|named| {
                l.board.task_new_routed_with_needs(
                    &l.lead,
                    &l.project,
                    "Fix",
                    "",
                    MemberRole::Worker,
                    Some(Tier::Complex),
                    &[],
                    named,
                )
            }),
        ),
        (
            "after",
            Box::new(|named| l.board.task_new_after(&l.lead, &l.project, "Fix", "", b_task.id, None, &[], named)),
        ),
    ];
    for (way, write) in &ways {
        let Err(BoardError::Refused(why)) = write(None) else { panic!("{way}: which feature is not guessed") };
        assert!(why.contains(&both) && why.contains("name the feature"), "{way}: {why}");
        assert!(!why.contains("cf4 "), "{way}: {why}");
        let Err(BoardError::Refused(why)) = write(Some(b_task.id)) else { panic!("{way}: not a feature it holds") };
        assert!(why.contains(&format!("it holds {both}")), "{way}: {why}");
    }
    // Named, each is the feature named: the one sent back, or the one in hand.
    let for_a = ways[1].1(Some(a.id)).unwrap();
    assert_eq!(for_a.parent_feature_id, Some(a.id));
    let for_b = ways[3].1(Some(b.id)).unwrap();
    assert_eq!((for_b.parent_feature_id, for_b.continue_from_task_id), (Some(b.id), Some(b_task.id)));
    assert_eq!(ways[0].1(Some(a.id)).unwrap().parent_feature_id, Some(a.id));

    // Only a lead names the feature a task is for: never the Chief nor the person, and a worker
    // writes no task at all.
    for (who, caller) in [("chief", l.chief()), ("person", &you)] {
        let Err(BoardError::Refused(why)) = l.board.task_new_with_needs(caller, &l.project, "X", "", &[], Some(a.id))
        else {
            panic!("{who} names no feature")
        };
        assert_eq!(why, "only a lead names the feature a task is for", "{who}");
    }
    assert!(l.board.task_new_with_needs(&l.w1, &l.project, "X", "", &[], Some(a.id)).is_err());
}

#[test]
fn cancelling_a_feature_cancels_its_unfinished_tasks_in_one_change_and_tells_its_lead_once() {
    let (board, project, [lead1, lead2, w1, w2, w3]) = two_leads_three_workers();
    let you = Caller::Person;
    board
        .member_add_tiered(&you, &project, "w4", MemberRole::Worker, Some(Tier::Critical), "pi", None, &[], "p-w4")
        .unwrap();
    let w4 = board.caller(Some("p-w4")).unwrap();
    let chief = board.caller(Some("p-chief")).unwrap();
    let one = board.reread(1).unwrap();
    let give = |title: &str, to: &str| board.task_new_given(&lead1, &project, title, "Do it.", to).unwrap();
    // One of the feature's tasks in each unfinished state, oldest first.
    let done = give("Done", "w1");
    board.inbox(&w1, &project).unwrap();
    board.task_finish(&w1, Some(done.id), "half of it").unwrap();
    let working = give("Working", "w2");
    board.inbox(&w2, &project).unwrap();
    let waiting = give("Waiting", "w3");
    board.inbox(&w3, &project).unwrap();
    let question = board.ask(&w3, Some(waiting.id), "Which file?").unwrap();
    let queued = give("Queued", "w4");
    // In w1's line, needing `working`: a `--needs` inside the feature.
    let lined = board.task_new_given_as(&lead1, &project, "Lined", "Do.", "w1", None, &[working.id], None).unwrap();
    let backlog = board.task_new(&lead1, &project, "Backlog", "Later.").unwrap();
    // Finished and checked: left as they are.
    let finished = board.task_new(&lead1, &project, "Finished", "").unwrap();
    board.ledger().task_set_state(finished.id, TaskState::Finished, 1_000).unwrap();
    let checked = board.task_new(&lead1, &project, "Checked", "").unwrap();
    board.ledger().task_set_state(checked.id, TaskState::Checked, 1_000).unwrap();
    // The other feature's: one needing `working` (a `--needs` across features), one in w1's line,
    // and a third feature waiting for a lead.
    let across = board.task_new_with_needs(&lead2, &project, "Across", "After it.", &[working.id], None).unwrap();
    let next_for_w1 = board.task_new_given(&lead2, &project, "Next for w1", "Do.", "w1").unwrap();
    let three =
        board.task_new_routed_with_needs(&chief, &project, "Three", "", MemberRole::Lead, None, &[], None).unwrap();
    assert_eq!(
        [queued.state, lined.state, backlog.state, next_for_w1.state, three.state],
        [TaskState::Queued, TaskState::Lined, TaskState::Backlog, TaskState::Lined, TaskState::Lined]
    );
    assert_eq!(board.reread(waiting.id).unwrap().state, TaskState::Waiting);
    // Unread on the feature's tasks: a note to w2, w3's question to lead1, and a line to the person.
    board.say_or_tell(&lead1, &project, "w2", "Mind the tests.", Some(working.id)).unwrap();
    let to_person = board
        .ledger()
        .message_add(
            &NewMessage {
                project_id: project.id,
                to: Party::Person,
                from: Party::Board,
                task_id: Some(working.id),
                kind: MessageKind::Note,
                body: "for the person",
                reply_to: None,
            },
            1_000,
        )
        .unwrap();

    let (cancelled, cascaded) = board.task_cancel(&chief, &project, one.id, Some("scope changed")).unwrap();
    assert_eq!(
        (cancelled.state, cancelled.result.as_deref()),
        (TaskState::Cancelled, Some("Cancelled: scope changed"))
    );
    let ids: Vec<i64> = cascaded.iter().map(|task| task.id).collect();
    assert_eq!(ids, [done.id, working.id, waiting.id, queued.id, lined.id, backlog.id]);
    assert!(cascaded.iter().all(|task| task.state == TaskState::Cancelled), "{cascaded:?}");
    // A result kept says what cancelled it; one with none stays without.
    assert_eq!(board.reread(done.id).unwrap().result.as_deref(), Some("half of it\n\n[Cancelled with T-1]"));
    assert_eq!(board.reread(working.id).unwrap().result, None);
    assert_eq!(board.reread(finished.id).unwrap().state, TaskState::Finished);
    assert_eq!(board.reread(checked.id).unwrap().state, TaskState::Checked);

    // Nothing of them waits for a team member; the person's line does.
    for worker in [&w1, &w2, &w3, &w4] {
        let left: Vec<Message> = board
            .ledger()
            .unread_for_member(member_of(worker).id)
            .unwrap()
            .into_iter()
            .filter(|m| m.task_id.is_some_and(|task| ids.contains(&task)))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }
    assert!(board.ledger().message(question.id).unwrap().unwrap().read_at_ms.is_some());
    assert!(board.ledger().unread_for_person(project.id).unwrap().iter().any(|m| m.id == to_person.id));

    // Its lead is told once, with each task cancelled with it; the Chief, who cancelled it, is not.
    let told = notes_about(&board, &lead1, one.id);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(
        told[0].body,
        "T-1 was cancelled (scope changed), and with it its unfinished tasks T-3, T-4, T-5, T-6, T-7 and T-8."
    );
    assert!(notes_about(&board, &chief, one.id).is_empty());
    // A `--needs` inside the feature is no one's concern; one from another feature is told, as before.
    let needs: Vec<String> = board
        .ledger()
        .messages_of(project.id)
        .unwrap()
        .into_iter()
        .filter(|m| m.body.contains("still needs it"))
        .map(|m| m.body)
        .collect();
    assert_eq!(
        needs,
        [format!(
            "{} was cancelled, but {} still needs it and will wait until cancelled or reassigned.",
            task_label(working.id),
            task_label(across.id)
        )]
    );
    assert_eq!(board.reread(across.id).unwrap().state, TaskState::Backlog);

    // The slots it freed are given what waits for them: w1 the other feature's task, lead1 a feature.
    assert_eq!(board.reread(next_for_w1.id).unwrap().state, TaskState::Queued);
    let three = board.reread(three.id).unwrap();
    assert_eq!((three.state, three.assignee), (TaskState::Queued, Some(member_of(&lead1).id)));
    // The other lead's feature is as it was.
    assert_eq!(board.reread(2).unwrap().state, TaskState::Working);
}

#[test]
fn a_features_cancel_is_told_to_whoever_did_not_cancel_it_and_a_lead_may_cancel_its_own() {
    let (board, project, [lead1, lead2, w1, _w2, _w3]) = two_leads_three_workers();
    let you = Caller::Person;
    let chief = board.caller(Some("p-chief")).unwrap();
    // A lead cancels its own feature: the Chief is told, with its task; the lead is not.
    let mine = board.task_new_given(&lead1, &project, "Mine", "Do.", "w1").unwrap();
    let (one, cascaded) = board.task_cancel(&lead1, &project, 1, None).unwrap();
    assert_eq!((one.state, cascaded.len(), cascaded[0].id), (TaskState::Cancelled, 1, mine.id));
    let told = notes_about(&board, &chief, 1);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].body, format!("T-1 was cancelled, and with it its unfinished task {}.", task_label(mine.id)));
    assert!(notes_about(&board, &lead1, 1).is_empty());
    assert!(board.ledger().unread_for_member(member_of(&w1).id).unwrap().is_empty());

    // The person cancels one: its lead and the Chief are each told once.
    let theirs = board.task_new_given(&lead2, &project, "Theirs", "Do.", "w2").unwrap();
    board.task_cancel(&you, &project, 2, Some("not now")).unwrap();
    let body = format!("T-2 was cancelled (not now), and with it its unfinished task {}.", task_label(theirs.id));
    for who in [&lead2, &chief] {
        let told = notes_about(&board, who, 2);
        assert_eq!(told.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(), [body.as_str()]);
    }
    // A feature with no task of its own is told as before.
    let four = give_feature(&board, &chief, &project, &lead1, "Four", "");
    board.task_cancel(&chief, &project, four.id, None).unwrap();
    let told = notes_about(&board, &lead1, four.id);
    assert_eq!(
        told.iter().map(|m| m.body.clone()).collect::<Vec<_>>(),
        [format!("{} was cancelled.", task_label(four.id))]
    );
}

#[test]
fn a_cancelled_feature_cancelled_again_cancels_what_of_it_was_left_and_only_by_whoever_may() {
    let (board, project, [lead1, lead2, w1, _w2, _w3]) = two_leads_three_workers();
    let chief = board.caller(Some("p-chief")).unwrap();
    let left = board.task_new_given(&lead1, &project, "Left", "Do.", "w1").unwrap();
    // Neither a worker nor the other lead cancels lead1's feature.
    assert!(matches!(board.task_cancel(&w1, &project, 1, None), Err(BoardError::NotAllowed(_))));
    assert!(matches!(board.task_cancel(&lead2, &project, 1, None), Err(BoardError::NotAllowed(_))));
    // Cancelled by a board of before, which left its tasks as they were.
    board.ledger().task_set_state(1, TaskState::Cancelled, 1_000).unwrap();
    assert!(matches!(board.task_cancel(&w1, &project, 1, None), Err(BoardError::NotAllowed(_))));
    assert!(matches!(board.task_cancel(&lead2, &project, 1, None), Err(BoardError::NotAllowed(_))));
    assert_eq!(board.reread(left.id).unwrap().state, TaskState::Queued);

    // Its own lead cancels it again: only what was left is cancelled now, and the Chief is told.
    let (one, cascaded) = board.task_cancel(&lead1, &project, 1, Some("tidy up")).unwrap();
    assert_eq!(one.state, TaskState::Cancelled);
    assert_eq!(one.result, None, "the feature cancelled before keeps what it had");
    assert_eq!(cascaded.iter().map(|task| task.id).collect::<Vec<_>>(), [left.id]);
    let told = notes_about(&board, &chief, 1);
    assert_eq!(
        told.iter().map(|m| m.body.clone()).collect::<Vec<_>>(),
        [format!("T-1 was cancelled before; its unfinished task {} is cancelled now (tidy up).", task_label(left.id))]
    );
    // Nothing of it is left: cancelling it again is refused, as before.
    let Err(BoardError::Refused(why)) = board.task_cancel(&chief, &project, 1, None) else {
        panic!("nothing of it is left to cancel")
    };
    assert!(why.contains("T-1 is already cancelled"), "{why}");
}

#[test]
fn the_same_task_for_another_feature_is_a_new_task_on_every_way_it_is_written() {
    let l = leads(true);
    let (a, b, _) = a_reopened_beside_b(&l);
    let is_this_task = |written: Result<Task, BoardError>| matches!(written, Err(BoardError::Refused(why)) if why.contains("is this task"));
    // By name (`--to`): w1, free, takes the first; the second, for B, waits in its line.
    let to_w1 = |feature| l.board.task_new_given_as(&l.lead, &l.project, "Same", "Do.", "w1", None, &[], Some(feature));
    let for_a = to_w1(a.id).unwrap();
    let for_b = to_w1(b.id).unwrap();
    assert_eq!((for_a.parent_feature_id, for_b.parent_feature_id), (Some(a.id), Some(b.id)));
    assert!(is_this_task(to_w1(a.id)));
    // By role and tier: w2 is busy, both wait for the slot, nobody's yet.
    let routed = |feature| {
        l.board.task_new_routed_with_needs(
            &l.lead,
            &l.project,
            "Routed",
            "Do.",
            MemberRole::Worker,
            Some(Tier::Complex),
            &[],
            Some(feature),
        )
    };
    let routed_a = routed(a.id).unwrap();
    assert_eq!((routed_a.state, routed_a.assignee), (TaskState::Lined, None));
    assert_eq!(routed(b.id).unwrap().parent_feature_id, Some(b.id));
    assert!(is_this_task(routed(a.id)));
    // After that routed task (`--after`), in line behind it.
    let after =
        |feature| l.board.task_new_after(&l.lead, &l.project, "After", "Do.", routed_a.id, None, &[], Some(feature));
    assert_eq!(after(a.id).unwrap().parent_feature_id, Some(a.id));
    assert_eq!(after(b.id).unwrap().parent_feature_id, Some(b.id));
    assert!(is_this_task(after(a.id)));
}

#[test]
fn a_leads_task_given_to_another_lead_is_a_feature_of_its_own_and_not_cancelled_with_the_first() {
    let (board, project, [lead1, lead2, _w1, _w2, _w3]) = two_leads_three_workers();
    let chief = board.caller(Some("p-chief")).unwrap();
    // Written by lead1 for its feature, then given by the Chief to lead2: no longer lead1's.
    let written = board.task_new(&lead1, &project, "Its own", "Build it.").unwrap();
    assert_eq!(written.parent_feature_id, Some(1));
    let (task, to) = board.may_assign(&chief, &project, written.id, "lead2").unwrap();
    let given = board.assigned(&chief, &task, &to).unwrap();
    assert_eq!((given.parent_feature_id, given.assignee), (None, Some(member_of(&lead2).id)));
    // The Chief's now: lead1, who wrote it, may not cancel it; cancelled by the Chief, lead2 is told.
    assert_eq!(given.given_by, Some(member_of(&chief).id));
    let Err(BoardError::NotAllowed(_)) = board.task_cancel(&lead1, &project, given.id, None) else {
        panic!("lead1 no longer owns what the Chief gave lead2")
    };
    board.task_cancel(&chief, &project, given.id, None).unwrap();
    assert_eq!(notes_about(&board, &lead2, given.id).len(), 1);
    assert!(notes_about(&board, &lead1, given.id).is_empty());

    // One linked before links were cleared on giving: a lead holds it, so it is not lead1's to
    // cancel, nor to sweep.
    let nested = board.task_new(&lead1, &project, "Nested", "").unwrap();
    board.ledger().task_set_assignee(nested.id, Some(member_of(&lead2).id), 1_000).unwrap();
    board.ledger().task_set_state(nested.id, TaskState::Working, 1_000).unwrap();
    let mine = board.task_new_given(&lead1, &project, "Mine", "Do.", "w1").unwrap();
    let (_, cascaded) = board.task_cancel(&chief, &project, 1, None).unwrap();
    assert_eq!(cascaded.iter().map(|task| task.id).collect::<Vec<_>>(), [mine.id]);
    assert_eq!(board.reread(nested.id).unwrap().state, TaskState::Working);
    assert!(notes_about(&board, &lead2, 1).is_empty());
    let Err(BoardError::Refused(why)) = board.task_cancel(&chief, &project, 1, None) else {
        panic!("what a lead holds is not left of the feature")
    };
    assert!(why.contains("T-1 is already cancelled"), "{why}");
    assert_eq!(board.reread(nested.id).unwrap().state, TaskState::Working);
}

#[test]
fn a_cancel_is_told_to_the_lead_that_holds_it_and_to_its_owner_never_to_whoever_cancelled_it() {
    let (board, project, [lead1, lead2, w1, _w2, _w3]) = two_leads_three_workers();
    let you = Caller::Person;
    let chief = board.caller(Some("p-chief")).unwrap();
    let bodies =
        |to: &Caller, task: i64| -> Vec<String> { notes_about(&board, to, task).into_iter().map(|m| m.body).collect() };
    // The person cancels a feature waiting in line for a lead, nobody's yet: the Chief is told.
    let three =
        board.task_new_routed_with_needs(&chief, &project, "Three", "", MemberRole::Lead, None, &[], None).unwrap();
    assert_eq!((three.state, three.assignee), (TaskState::Lined, None));
    board.task_cancel(&you, &project, three.id, None).unwrap();
    assert_eq!(bodies(&chief, three.id), [format!("{} was cancelled.", task_label(three.id))]);
    assert!(bodies(&lead1, three.id).is_empty() && bodies(&lead2, three.id).is_empty());

    // The Chief, or the person, cancels a lead's worker task: the lead, its owner, is told.
    for (by, why) in [(&chief, "by the Chief"), (&you, "by the person")] {
        let task = board.task_new_given(&lead1, &project, why, "Do.", "w1").unwrap();
        board.task_cancel(by, &project, task.id, Some(why)).unwrap();
        assert_eq!(bodies(&lead1, task.id), [format!("{} was cancelled ({why}).", task_label(task.id))]);
        assert!(bodies(&chief, task.id).is_empty(), "{why}");
    }
    // A coordinator cancelling its own worker task tells nobody.
    let lead_own = board.task_new_given(&lead1, &project, "Lead's own", "Do.", "w1").unwrap();
    board.task_cancel(&lead1, &project, lead_own.id, None).unwrap();
    let chief_own = board.task_new_given(&chief, &project, "Chief's own", "Do.", "w3").unwrap();
    board.task_cancel(&chief, &project, chief_own.id, None).unwrap();
    for task in [lead_own.id, chief_own.id] {
        for who in [&lead1, &lead2, &chief, &w1] {
            assert!(bodies(who, task).is_empty(), "{}", task_label(task));
        }
    }
}

#[test]
fn a_leads_handover_brings_no_question_about_a_cancelled_task_back() {
    let (board, project, [lead1, lead2, w1, w2, _w3]) = two_leads_three_workers();
    let chief = board.caller(Some("p-chief")).unwrap();
    let gone = board.task_new_given(&lead1, &project, "Gone", "Do.", "w1").unwrap();
    board.inbox(&w1, &project).unwrap();
    let about_gone = board.ask(&w1, Some(gone.id), "Which file?").unwrap();
    board.task_cancel(&chief, &project, 1, None).unwrap();
    // A question about a task still under way goes over.
    let live = board.task_new_given(&lead1, &project, "Live", "Do.", "w2").unwrap();
    board.inbox(&w2, &project).unwrap();
    let about_live = board.ask(&w2, Some(live.id), "Which port?").unwrap();
    board.inbox(&lead1, &project).unwrap();

    board.member_remove_with(&Caller::Person, &project, "lead1", Some("lead2")).unwrap();
    let unread: Vec<i64> =
        board.ledger().unread_for_member(member_of(&lead2).id).unwrap().iter().map(|m| m.id).collect();
    assert!(unread.contains(&about_live.id), "{unread:?}");
    assert!(!unread.contains(&about_gone.id), "{unread:?}");
    let kept = board.ledger().message(about_gone.id).unwrap().unwrap();
    assert!(kept.read_at_ms.is_some() && kept.to == Party::Member(member_of(&lead1).id), "{kept:?}");
}

#[test]
fn a_cancel_leaves_nothing_unfinished_under_anything_it_cancels() {
    let (board, project, [lead1, lead2, w1, w2, _w3]) = two_leads_three_workers();
    let chief = board.caller(Some("p-chief")).unwrap();
    let ids = |tasks: &[Task]| tasks.iter().map(|task| task.id).collect::<Vec<_>>();
    let state = |id: i64| board.reread(id).unwrap().state;
    let link = |id: i64, under: i64| board.ledger().task_set_parent_feature(id, Some(under)).unwrap();
    // T-1 is lead1's feature. Under it, as rows from before links were cleared: a feature put back
    // unassigned when its lead went, with a task of its own under way; and lead2's T-2, held.
    let nested = board.task_new(&chief, &project, "Nested", "Build it.").unwrap();
    link(nested.id, 1);
    let under_nested = board.task_new_given(&chief, &project, "Under nested", "Do.", "w1").unwrap();
    link(under_nested.id, nested.id);
    board.inbox(&w1, &project).unwrap();
    assert_eq!(state(under_nested.id), TaskState::Working);
    link(2, 1);
    let under_two = board.task_new_given(&lead2, &project, "Under two", "Do.", "w2").unwrap();
    assert_eq!(under_two.parent_feature_id, Some(2));
    board.inbox(&w2, &project).unwrap();

    // The engine cancels what its scope says, and the scope is everything unfinished below.
    assert_eq!(ids(&board.cancel_scope(&project, 1).unwrap()), [nested.id, under_nested.id]);
    let (_, cascaded) = board.task_cancel(&chief, &project, 1, None).unwrap();
    assert_eq!(ids(&cascaded), [nested.id, under_nested.id]);
    for id in [1, nested.id, under_nested.id] {
        assert_eq!(state(id), TaskState::Cancelled, "{}", task_label(id));
    }
    // What a lead holds is a feature of its own: it, and all under it, go on.
    assert_eq!((state(2), state(under_two.id)), (TaskState::Working, TaskState::Working));
    assert_eq!(notes_about(&board, &lead1, 1).len(), 1);
    assert!(notes_about(&board, &lead2, 1).is_empty(), "lead2's feature goes on");

    // A task left open under a task cancelled before is reached by the sweep, at any depth.
    let left = board.task_new(&chief, &project, "Left", "").unwrap();
    link(left.id, nested.id);
    let (_, swept) = board.task_cancel(&chief, &project, 1, None).unwrap();
    assert_eq!(ids(&swept), [left.id]);
    let Err(BoardError::Refused(why)) = board.task_cancel(&chief, &project, 1, None) else {
        panic!("nothing is left under it")
    };
    assert!(why.contains("T-1 is already cancelled"), "{why}");

    // Links that come round again end: each task is looked at once.
    let (a, b, c) = (
        board.task_new(&chief, &project, "A", "").unwrap(),
        board.task_new(&chief, &project, "B", "").unwrap(),
        board.task_new(&chief, &project, "C", "").unwrap(),
    );
    link(a.id, b.id);
    link(b.id, a.id);
    link(c.id, c.id);
    assert_eq!(ids(&board.task_cancel(&chief, &project, a.id, None).unwrap().1), [b.id]);
    assert!(board.task_cancel(&chief, &project, c.id, None).unwrap().1.is_empty());
}

#[test]
fn a_feature_put_back_when_its_lead_goes_is_part_of_no_other() {
    let (board, project, _) = two_leads_three_workers();
    let you = Caller::Person;
    // Rows from before links were cleared on giving: each lead's feature linked under the other's.
    board.ledger().task_set_parent_feature(1, Some(2)).unwrap();
    board.ledger().task_set_parent_feature(2, Some(1)).unwrap();
    // lead1 goes while lead2 stands: T-1 waits in the lead line, a feature of its own.
    board.member_remove_with(&you, &project, "lead1", None).unwrap();
    let one = board.reread(1).unwrap();
    assert_eq!(one.state, TaskState::Lined);
    assert_eq!(one.route.map(|route| route.role), Some(MemberRole::Lead));
    assert_eq!(one.parent_feature_id, None);
    // lead2 goes, no lead left: T-2 is back in the backlog, a feature of its own.
    board.member_remove_with(&you, &project, "lead2", None).unwrap();
    let two = board.reread(2).unwrap();
    assert_eq!((two.state, two.route, two.parent_feature_id), (TaskState::Backlog, None, None));
}

/// `T-378`: a worker's question to its lead about a task finished, cancelled, or deleted since
/// (by `task delete` or `task delete --finished`) waits for nobody: the lead's Switch does not
/// list it as open, and the lead's removal does not bring it, unread, to the lead after it. A
/// deleted task's question stays in the log as it was asked. One about a task still under way is
/// listed, and goes over. So does nothing of a question detached before such a one was closed.
#[test]
fn a_leads_switch_and_removal_leave_questions_about_finished_or_deleted_tasks_behind() {
    let (board, project, [lead1, lead2, w1, w2, w3]) = two_leads_three_workers();
    let chief = board.caller(Some("p-chief")).unwrap();
    let you = Caller::Person;
    let asked = |worker: &Caller, title: &str, question: &str| {
        let task = board.task_new_given(&lead1, &project, title, "Do.", &member_of(worker).name).unwrap();
        board.inbox(worker, &project).unwrap();
        let question = board.ask(worker, Some(task.id), question).unwrap();
        assert_eq!(question.to, Party::Member(member_of(&lead1).id));
        (task.id, question)
    };
    let (cancelled, about_cancelled) = asked(&w1, "Cancelled", "Which file?");
    let (finished, about_finished) = asked(&w2, "Finished", "Which port?");
    board.task_cancel(&chief, &project, cancelled, None).unwrap();
    board.task_finish(&w2, Some(finished), "done anyway").unwrap();
    board.accepted(board.may_accept(&lead1, &project, finished).unwrap().id).unwrap();
    assert_eq!(board.task_delete(&you, &project, cancelled).unwrap(), task_label(cancelled));
    assert!(board.ledger().question_closed(about_cancelled.id).unwrap());
    assert_eq!(board.tasks_delete_finished(&you, &project).unwrap().0, [finished]);
    assert!(board.ledger().question_closed(about_finished.id).unwrap());
    // One detached by a delete before `T-378`, which closed nothing.
    board.ledger().message_set_withheld(about_finished.id, None).unwrap();
    assert!(!board.ledger().question_closed(about_finished.id).unwrap());
    // Finished, and still on the board.
    let (kept, about_kept) = asked(&w1, "Kept", "Which name?");
    board.task_finish(&w1, Some(kept), "named").unwrap();
    board.accepted(board.may_accept(&lead1, &project, kept).unwrap().id).unwrap();
    let (_live, about_live) = asked(&w3, "Live", "Which colour?");
    while !board.inbox(&lead1, &project).unwrap().is_empty() {}

    let handover = handover_after_a_switch(&board, &lead1, None);
    assert!(handover.contains(&listed(&about_live)), "{handover}");
    for gone in [&about_cancelled, &about_finished, &about_kept] {
        assert!(!handover.contains(&listed(gone)), "{handover}");
    }

    // Unread on the lead when it goes: the one detached before `T-378` (an earlier removal brought
    // it back so), and the one about a task finished since.
    for unread in [&about_finished, &about_kept] {
        board.ledger().mark_unread(unread.id).unwrap();
    }
    board.member_remove_with(&you, &project, "lead1", Some("lead2")).unwrap();
    let unread: Vec<i64> =
        board.ledger().unread_for_member(member_of(&lead2).id).unwrap().iter().map(|m| m.id).collect();
    assert!(unread.contains(&about_live.id), "{unread:?}");
    for gone in [&about_cancelled, &about_finished, &about_kept] {
        assert!(!unread.contains(&gone.id), "{unread:?}");
        let left = board.ledger().message(gone.id).unwrap().unwrap();
        assert!(left.read_at_ms.is_some() && left.to == Party::Member(member_of(&lead1).id), "{left:?}");
    }
    // Kept in the log as it was asked: the person reads it there still.
    let (log, _) = board.log_page(&you, &project, None, None, Some(200), None).unwrap();
    let shown = log.iter().find(|m| m.id == about_cancelled.id).expect("the question stays in the log");
    assert_eq!(
        (shown.kind, shown.body.as_str(), shown.task_id, shown.withheld),
        (MessageKind::Question, "Which file?", None, None)
    );
    // Nobody answers it now: not the person, for whom it waits on the departed lead.
    for gone in [&about_cancelled, &about_finished] {
        let refused = board.answer(&you, &project, gone.id, "Too late").unwrap_err();
        assert!(matches!(refused, BoardError::Refused(_)) && refused.to_string().contains("deleted"), "{refused}");
    }
}

/// `T-378`: the Chief's hand-over lists a question exactly while an answer to it would still
/// reach its asker. Not one about a feature cancelled and deleted since, nor one about a feature
/// checked; nor, from a store written before such questions were closed with their task, a
/// worker's question about no task (a worker asks only in a task's terminal: its task was
/// deleted) or a removed lead's about no feature. Each of those is refused when answered. A lead
/// holding no feature still asks about no task, is listed and answered; and the Chief's own
/// question about no task still goes to the person. A worker holding no task cannot ask at all.
#[test]
fn the_chiefs_handover_lists_questions_about_no_task_but_none_whose_task_went() {
    let (board, project, [lead1, lead2, w1, _w2, w3]) = two_leads_three_workers();
    let chief = board.caller(Some("p-chief")).unwrap();
    let you = Caller::Person;
    let add_lead = |name: &str| {
        let pass = format!("p-{name}");
        Caller::Member(board.member_add(&you, &project, name, MemberRole::Lead, "pi", None, &[], &pass).unwrap())
    };
    let (lead3, lead4) = (add_lead("lead3"), add_lead("lead4"));
    let about_deleted = board.ask(&lead1, Some(1), "Which database?").unwrap();
    let about_checked = board.ask(&lead2, Some(2), "Which branch?").unwrap();
    let lead_asks = board.ask(&lead3, None, "Anything for me?").unwrap();
    let chief_asks = board.ask(&chief, None, "Ship it tonight?").unwrap();
    assert_eq!(chief_asks.to, Party::Person);
    let refused = board.ask(&w3, None, "Shall I start?").unwrap_err();
    assert!(matches!(refused, BoardError::Refused(_)) && refused.to_string().contains("holds no task"), "{refused}");
    // Written before `T-378`: a worker's question and a lead's, each about a task deleted then,
    // which closed nothing; the lead was removed since.
    let old_task = board.task_new_given(&chief, &project, "Old task", "Do.", "w1").unwrap();
    board.inbox(&w1, &project).unwrap();
    let old_worker_asks = board.ask(&w1, Some(old_task.id), "Which file?").unwrap();
    let old_feature = give_feature(&board, &chief, &project, &lead4, "Old feature", "Build it.");
    let old_lead_asks = board.ask(&lead4, Some(old_feature.id), "Which port?").unwrap();
    for (task, question) in [(old_task.id, &old_worker_asks), (old_feature.id, &old_lead_asks)] {
        board.task_cancel(&chief, &project, task, None).unwrap();
        board.task_delete(&you, &project, task).unwrap();
        board.ledger().message_set_withheld(question.id, None).unwrap();
        assert!(!board.ledger().question_closed(question.id).unwrap());
    }
    board.member_remove_with(&you, &project, "lead4", None).unwrap();
    // w1 holds, and has read, a task again: an answer to its old question would be read there.
    let new_task = board.task_new_given(&chief, &project, "New task", "Do.", "w1").unwrap();
    let in_new_task = board.caller(Some(&format!("p-w1/{}", new_task.id))).unwrap();
    assert_eq!(board.inbox(&in_new_task, &project).unwrap()[0].task_id, Some(new_task.id));
    for question in [&about_deleted, &about_checked, &lead_asks, &old_worker_asks, &old_lead_asks] {
        assert_eq!(question.to, Party::Member(member_of(&chief).id), "{question:?}");
    }
    assert_eq!(lead_asks.task_id, None);

    board.task_cancel(&chief, &project, 1, None).unwrap();
    board.task_delete(&you, &project, 1).unwrap();
    board.task_finish(&lead2, Some(2), "built").unwrap();
    board.task_check(&chief, &project, 2, "verified by hand").unwrap();
    assert_eq!(board.reread(2).unwrap().state, TaskState::Checked);
    while !board.inbox(&chief, &project).unwrap().is_empty() {}

    let handover = handover_after_a_switch(&board, &chief, None);
    assert!(handover.contains(&listed(&lead_asks)), "{handover}");
    for gone in [&about_deleted, &about_checked, &old_worker_asks, &old_lead_asks] {
        assert!(!handover.contains(&listed(gone)), "{handover}");
        let refused = board.answer(&chief, &project, gone.id, "Too late").unwrap_err();
        assert!(matches!(refused, BoardError::Refused(_)), "{refused}");
    }
    let kept = board.ledger().message(about_deleted.id).unwrap().unwrap();
    assert_eq!((kept.task_id, kept.body.as_str(), kept.withheld), (None, "Which database?", None));
    let refused = board.answer(&chief, &project, about_deleted.id, "Postgres").unwrap_err();
    assert!(refused.to_string().contains("deleted"), "{refused}");
    let refused = board.answer(&chief, &project, about_checked.id, "main").unwrap_err();
    assert!(refused.to_string().contains("which is checked: @lead2 is done with it"), "{refused}");
    let refused = board.answer(&chief, &project, old_worker_asks.id, "main.rs").unwrap_err();
    assert!(refused.to_string().contains("deleted"), "{refused}");
    assert!(board.inbox(&in_new_task, &project).unwrap().is_empty());
    let messages = board.ledger().messages_of(project.id).unwrap();
    assert!(!messages.iter().any(|m| m.reply_to == Some(old_worker_asks.id)), "{messages:?}");
    let refused = board.answer(&chief, &project, old_lead_asks.id, "8080").unwrap_err();
    assert!(refused.to_string().contains("lead4 has left the team"), "{refused}");
    let answer = board.answer(&chief, &project, lead_asks.id, "Not yet.").unwrap();
    assert_eq!((answer.to, answer.reply_to), (Party::Member(member_of(&lead3).id), Some(lead_asks.id)));
    let answer = board.answer(&you, &project, chief_asks.id, "Yes.").unwrap();
    assert_eq!((answer.to, answer.reply_to), (Party::Member(member_of(&chief).id), Some(chief_asks.id)));
}
