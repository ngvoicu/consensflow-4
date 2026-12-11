//! Backups, failover to them, and members resting on a cooldown.

use super::*;

#[test]
fn a_backup_is_a_member_of_its_own_one_a_member_and_none_for_a_coordinator_the_image_designer_or_a_backup() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let you = Caller::Person;
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    // On any harness; named after its member when no name is given.
    let backup = board.member_backup(&you, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    assert_eq!((backup.name.as_str(), backup.backup_of, backup.harness.as_str()), ("w1-backup", Some(w1.id), "codex"));
    assert_eq!((backup.role, backup.tier, backup.roles.clone()), (MemberRole::Worker, Some(Tier::Standard), vec![]));
    // It holds no slot: the slot stays w1's, and a task by role and tier goes to w1.
    let task = board.task_new_routed(&lead, &project, "One", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!(holder(&board, &task).as_deref(), Some("w1"));
    // A backup does not occupy one of the 5 primary slot instances: w2..w5 still fit alongside w1 + w1-backup.
    for n in 2..=MemberRole::Worker.slot_cap() {
        board
            .member_add_tiered(
                &you,
                &project,
                &format!("w{n}"),
                MemberRole::Worker,
                Some(Tier::Standard),
                "pi",
                None,
                &[],
                &format!("p-w{n}"),
            )
            .unwrap();
    }
    let taken = board
        .member_add_tiered(&you, &project, "w6", MemberRole::Worker, Some(Tier::Standard), "pi", None, &[], "p-w6")
        .unwrap_err();
    assert!(taken.to_string().contains("the standard worker slot is full (5/5 instances:"), "{taken}");
    for n in 2..=MemberRole::Worker.slot_cap() {
        board.member_remove(&you, &project, &format!("w{n}")).unwrap();
    }
    // Its tier is its member's, moved with it; it has no role of its own to give.
    assert!(board
        .member_tier(&you, &project, "w1-backup", Tier::Light)
        .unwrap_err()
        .to_string()
        .contains("its tier is its member's"));
    board.member_tier(&you, &project, "w1", Tier::Complex).unwrap();
    assert_eq!(board.ledger().member_by_name(project.id, "w1-backup").unwrap().unwrap().tier, Some(Tier::Complex));
    // One a member; none of a backup, of a coordinator, or of the image designer.
    let second = board.member_backup(&you, &project, "w1", Some("other"), &runs_on("pi"), "p-b2").unwrap_err();
    assert!(second.to_string().contains("w1 has a backup, @w1-backup"), "{second}");
    assert!(board
        .member_backup(&you, &project, "w1-backup", None, &runs_on("pi"), "p-b3")
        .unwrap_err()
        .to_string()
        .contains("a backup has no backup"));
    // Leads CAN have a backup; Chief, Counsel, backup rows, and the image designer CANNOT.
    let lead_backup = board.member_backup(&you, &project, "lead1", None, &runs_on("codex"), "p-b4").unwrap();
    assert_eq!(lead_backup.name, "lead1-backup");
    assert_eq!(lead_backup.role, MemberRole::Lead);
    assert_eq!(lead_backup.tier, None);
    assert!(board
        .member_backup(&you, &project, "chief", None, &runs_on("pi"), "p-b4c")
        .unwrap_err()
        .to_string()
        .contains("has no backup"));
    board.member_add(&you, &project, "counsel", MemberRole::Counsel, "pi", None, &[], "p-c1").unwrap();
    assert!(board
        .member_backup(&you, &project, "counsel", None, &runs_on("pi"), "p-b4n")
        .unwrap_err()
        .to_string()
        .contains("has no backup"));
    board
        .member_add_runs(
            &you,
            &project,
            "d1",
            MemberRole::Designer,
            None,
            &Runs { harness: "codex", ..runs_on("codex") },
            "p-d1",
        )
        .unwrap();
    assert!(board
        .member_backup(&you, &project, "d1", None, &runs_on("codex"), "p-b5")
        .unwrap_err()
        .to_string()
        .contains("has no backup"));
    // The person's alone.
    assert!(board.member_backup(&lead, &project, "w1", None, &runs_on("pi"), "p-b6").is_err());
}

#[test]
fn a_member_is_taken_off_the_team_with_its_backup_and_not_while_it_holds_work() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let you = Caller::Person;
    board.member_backup(&you, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let task = board.task_new_routed(&lead, &project, "One", "", MemberRole::Worker, Tier::Standard).unwrap();
    let held = board.member_remove(&you, &project, "w1").unwrap_err();
    assert!(held.to_string().contains(&format!("w1 holds {}", task_label(task.id))), "{held}");
    // Its task accepted, it goes, its backup with it; the slot is free.
    let w1 = board.caller(Some("p-w1")).unwrap();
    board.task_finish(&w1, Some(task.id), "done").unwrap();
    board.accepted(board.may_accept(&lead, &project, task.id).unwrap().id).unwrap();
    board.member_remove(&you, &project, "w1").unwrap();
    assert!(board.ledger().member_by_name(project.id, "w1").unwrap().is_none());
    assert!(board.ledger().member_by_name(project.id, "w1-backup").unwrap().is_none());
    assert!(board.caller(Some("p-w1")).is_err(), "its pass is no one's");
    board
        .member_add_tiered(&you, &project, "w2", MemberRole::Worker, Some(Tier::Standard), "pi", None, &[], "p-w2")
        .unwrap();
    // A backup is taken off alone; the Chief is never removed.
    board.member_backup(&you, &project, "w2", None, &runs_on("codex"), "p-b2").unwrap();
    board.member_remove(&you, &project, "w2-backup").unwrap();
    assert!(board.ledger().member_by_name(project.id, "w2").unwrap().is_some());
    assert!(matches!(board.member_remove(&you, &project, "chief"), Err(BoardError::Refused(_))));
    assert!(board.member_remove(&lead, &project, "w2").is_err(), "the person's alone");
}

#[test]
fn a_task_given_by_name_has_no_slot_and_is_never_given_by_name_to_a_backup() {
    let (board, project, lead) =
        tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi"), ("w2", MemberRole::Worker, Tier::Complex, "pi")]);
    let you = Caller::Person;
    board.member_backup(&you, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    // A task waiting for its slot, given to a member by name, is that member's: it has no
    // slot any more.
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    board.ledger().member_set_stopped(w1.id, true).unwrap();
    let waits = board.task_new_routed(&lead, &project, "One", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!(waits.state, TaskState::Lined);
    let (task, member) = board.may_assign(&lead, &project, waits.id, "w2").unwrap();
    let given = board.assigned(&lead, &task, &member).unwrap();
    assert_eq!((holder(&board, &given).as_deref(), given.route), (Some("w2"), None));
    // A backup takes its member's tasks only when the board moves one to it.
    let refused = board.task_new_given(&lead, &project, "Two", "", "w1-backup").unwrap_err();
    assert!(refused.to_string().contains("w1-backup is a backup"), "{refused}");
}

#[test]
fn a_task_its_member_cannot_run_starts_over_with_its_backup_finishes_there_and_its_giver_is_told_once() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let you = Caller::Person;
    let backup = board.member_backup(&you, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let task =
        board.task_new_routed(&lead, &project, "Build it", "As said.", MemberRole::Worker, Tier::Standard).unwrap();
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    // w1 read it and began: then its harness could not go on.
    let w1_in_task = board.caller(Some(&format!("p-w1/{}", task.id))).unwrap();
    board.inbox(&w1_in_task, &project).unwrap();
    assert_eq!(board.reread(task.id).unwrap().state, TaskState::Working);
    let moved = board.moved_to_backup(w1.id, task.id, "its harness ended as it started").unwrap();
    assert_eq!(moved.map(|m| m.name).as_deref(), Some("w1-backup"));
    // The backup holds it, given afresh, in a terminal of its own; it was first w1's.
    let now = board.reread(task.id).unwrap();
    assert_eq!((now.assignee, now.state, now.first_given_to), (Some(backup.id), TaskState::Queued, Some(w1.id)));
    let given = board.ledger().unread_for_member(backup.id).unwrap();
    assert_eq!((given.len(), given[0].task_id, given[0].from), (1, Some(task.id), Party::Member(member_of(&lead).id)));
    assert!(given[0].body.starts_with(&format!("{}: Build it\n\nAs said.", task_label(task.id))), "{}", given[0].body);
    assert!(
        given[0]
            .body
            .contains("@w1 began this task and could not go on: look in the project's folder for changes it made"),
        "{}",
        given[0].body
    );
    // Its giver is told, in one line.
    let told = board.ledger().unread_for_member(member_of(&lead).id).unwrap();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(
        told[0].body,
        format!("{} is moved to @w1-backup, w1's backup: w1 could not run it (its harness ended as it started). It finishes there.", task_label(task.id))
    );
    // Once moved, it finishes there: never moved again, nor back.
    assert!(board.moved_to_backup(backup.id, task.id, "again").unwrap().is_none());
    assert!(board.moved_to_backup(w1.id, task.id, "again").unwrap().is_none());
    assert_eq!(board.ledger().unread_for_member(member_of(&lead).id).unwrap().len(), 1, "told once");
    // While the backup still holds `task`, the slot is busy (`A2-01`): `second` waits in line
    // until `task` is accepted on the backup, then dispatches to w1.
    let second = board.task_new_routed(&lead, &project, "Another", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!((second.state, second.assignee), (TaskState::Lined, None));
    let backup_caller = board.caller(Some("p-b1")).unwrap();
    board.inbox(&backup_caller, &project).unwrap();
    board.task_finish(&backup_caller, Some(task.id), "finished on backup").unwrap();
    board.accepted(board.may_accept(&lead, &project, task.id).unwrap().id).unwrap();
    let second = board.reread(second.id).unwrap();
    assert_eq!((second.state, holder(&board, &second).as_deref()), (TaskState::Queued, Some("w1")));
    // A task not yet read starts with the backup with no word of changes.
    board.moved_to_backup(w1.id, second.id, "its terminal could not be started").unwrap().unwrap();
    let given = board.ledger().unread_for_member(backup.id).unwrap();
    assert_eq!(given.len(), 1);
    assert!(!given[0].body.contains("could not go on"), "{}", given[0].body);
    assert!(board.next_unread(w1.id, Some(second.id)).unwrap().is_none(), "nothing of it is w1's to read");
}

/// The owner, 2026-12-03: "carry my latest send-back correction to the backup". A task w1
/// reported done, sent back with a note, then moved as w1 cannot run it: the backup is given
/// the task with each note that sent it back, the latest last, and is told w1 had worked on it.
#[test]
fn a_task_sent_back_and_then_moved_carries_what_sent_it_back_to_the_backup() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let backup = board.member_backup(&Caller::Person, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let task = board
        .task_new_routed(&lead, &project, "Write hello.txt", "One word.", MemberRole::Worker, Tier::Standard)
        .unwrap();
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    let w1_in_task = board.caller(Some(&format!("p-w1/{}", task.id))).unwrap();
    board.inbox(&w1_in_task, &project).unwrap();
    board.task_finish(&w1_in_task, None, "wrote hi!").unwrap();
    board.rework(&lead, &project, task.id, "No exclamation mark.").unwrap();
    board.inbox(&w1_in_task, &project).unwrap();
    board.task_finish(&w1_in_task, None, "wrote hi.").unwrap();
    board.rework(&lead, &project, task.id, "No full stop either: just hi.").unwrap();
    // w1 never reads the second note: its harness cannot run it.
    assert_eq!(board.reread(task.id).unwrap().state, TaskState::Queued);
    board.moved_to_backup(w1.id, task.id, "its harness ended as it started").unwrap().unwrap();
    let given = board.ledger().unread_for_member(backup.id).unwrap();
    assert_eq!(given.len(), 1, "{given:?}");
    let body = &given[0].body;
    let label = task_label(task.id);
    let first = body.find(&format!("{label} needs more work: No exclamation mark.")).expect(body);
    let latest = body.find(&format!("{label} needs more work: No full stop either: just hi.")).expect(body);
    assert!(body.starts_with(&format!("{label}: Write hello.txt\n\nOne word.")) && first < latest, "{body}");
    assert!(body.contains("@w1 began this task and could not go on"), "{body}");
}

/// The owner, 2026-12-03: "make an outstanding question answerable after takeover". w1 asked
/// about its task, which then moved to its backup: the backup is told the question waits,
/// by its number; answered, the answer goes to the backup, which holds the task now, as the
/// answer to w1's question; whoever answers sees it went there.
#[test]
fn a_question_waiting_when_its_task_moves_is_answered_to_the_backup() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let backup = board.member_backup(&Caller::Person, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let task = board
        .task_new_routed(&lead, &project, "Write hello.txt", "One word.", MemberRole::Worker, Tier::Standard)
        .unwrap();
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    let w1_in_task = board.caller(Some(&format!("p-w1/{}", task.id))).unwrap();
    board.inbox(&w1_in_task, &project).unwrap();
    let asked = board.ask(&w1_in_task, None, "Which word?").unwrap();
    assert_eq!(board.reread(task.id).unwrap().state, TaskState::Waiting);
    board.moved_to_backup(w1.id, task.id, "its harness ended as it started").unwrap().unwrap();
    let label = task_label(task.id);
    let question = message_label(asked.id);
    let given = board.ledger().unread_for_member(backup.id).unwrap();
    assert!(
        given[0].body.contains(&format!(
            "@w1 asked {question}, which waits for its answer: \"Which word?\". Its answer comes to you."
        )),
        "{}",
        given[0].body
    );
    let answer = board.answer(&lead, &project, asked.id, "hi").unwrap();
    assert_eq!((answer.to, answer.task_id, answer.reply_to), (Party::Member(backup.id), Some(task.id), Some(asked.id)));
    assert_eq!(
        answer.body,
        format!("The answer to {question}, which @w1 asked on {label} before it moved to you (\"Which word?\"): hi")
    );
    assert!(board.ledger().unread_for_member(w1.id).unwrap().is_empty(), "nothing of it is w1's");
}

/// The order a broken harness has it in: the question is answered, w1's terminal is started
/// to read the answer and cannot be, and the task moves. The backup is given the answer w1
/// never read, with the question it answers; nothing of it is w1's.
#[test]
fn an_answer_its_member_never_read_goes_to_the_backup_with_the_task() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let backup = board.member_backup(&Caller::Person, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let task = board
        .task_new_routed(&lead, &project, "Write hello.txt", "One word.", MemberRole::Worker, Tier::Standard)
        .unwrap();
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    let w1_in_task = board.caller(Some(&format!("p-w1/{}", task.id))).unwrap();
    board.inbox(&w1_in_task, &project).unwrap();
    let asked = board.ask(&w1_in_task, None, "Which word?").unwrap();
    board.answer(&lead, &project, asked.id, "hi").unwrap();
    board.moved_to_backup(w1.id, task.id, "its terminal could not be started").unwrap().unwrap();
    let given = board.ledger().unread_for_member(backup.id).unwrap();
    assert_eq!(given.len(), 1, "{given:?}");
    assert!(
        given[0].body.contains(&format!("@w1 asked {}: \"Which word?\"; it was answered: hi", message_label(asked.id))),
        "{}",
        given[0].body
    );
    assert!(!given[0].body.contains("waits for its answer"), "{}", given[0].body);
    assert!(board.ledger().unread_for_member(w1.id).unwrap().is_empty(), "nothing of it is w1's");
}

/// The owner, 2026-12-03: "if I answer a task question and the primary reads it before
/// failing, the backup loses that decision. Please carry the task's questions and answers
/// into the handoff whether the primary read them or not." Each question of the task, in the
/// order asked, goes to the backup with its answer, read or not; one that waits says so.
#[test]
fn every_question_of_the_task_goes_to_the_backup_with_its_answer_read_or_not() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let backup = board.member_backup(&Caller::Person, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let task = board
        .task_new_routed(&lead, &project, "Write hello.txt", "One word.", MemberRole::Worker, Tier::Standard)
        .unwrap();
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    let w1_in_task = board.caller(Some(&format!("p-w1/{}", task.id))).unwrap();
    board.inbox(&w1_in_task, &project).unwrap();
    let read = board.ask(&w1_in_task, None, "Which word?").unwrap();
    board.answer(&lead, &project, read.id, "hi").unwrap();
    board.inbox(&w1_in_task, &project).unwrap();
    let unread = board.ask(&w1_in_task, None, "Capitals?").unwrap();
    board.answer(&Caller::Person, &project, unread.id, "No capitals").unwrap();
    let waits = board.ask(&w1_in_task, None, "Which folder?").unwrap();
    board.moved_to_backup(w1.id, task.id, "its quota ran out").unwrap().unwrap();
    let given = board.ledger().unread_for_member(backup.id).unwrap();
    assert_eq!(given.len(), 1, "{given:?}");
    let body = &given[0].body;
    let said = [
        format!("@w1 asked {}: \"Which word?\"; it was answered: hi", message_label(read.id)),
        format!("@w1 asked {}: \"Capitals?\"; it was answered: No capitals", message_label(unread.id)),
        format!("@w1 asked {}, which waits for its answer: \"Which folder?\"", message_label(waits.id)),
    ];
    let at: Vec<usize> =
        said.iter().map(|line| body.find(line.as_str()).unwrap_or_else(|| panic!("{line:?} not in {body}"))).collect();
    assert!(at.windows(2).all(|pair| pair[0] < pair[1]), "in the order asked: {body}");
    assert!(board.ledger().unread_for_member(w1.id).unwrap().is_empty(), "nothing of it is w1's");
}

/// A worker that asked about a task it no longer holds, and that no backup holds either: the
/// answer is refused, and the refusal says why as it is (finished, or held by another).
#[test]
fn an_answer_to_a_task_no_longer_held_is_refused_saying_why() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let task = board
        .task_new_routed(&lead, &project, "Write hello.txt", "One word.", MemberRole::Worker, Tier::Standard)
        .unwrap();
    let w1_in_task = board.caller(Some(&format!("p-w1/{}", task.id))).unwrap();
    board.inbox(&w1_in_task, &project).unwrap();
    let asked = board.ask(&w1_in_task, None, "Which word?").unwrap();
    board.task_finish(&w1_in_task, None, "wrote hi").unwrap();
    board.accepted(board.may_accept(&lead, &project, task.id).unwrap().id).unwrap();
    let Err(BoardError::Refused(why)) = board.answer(&lead, &project, asked.id, "hi") else {
        panic!("an answer to a finished task's question was sent");
    };
    assert!(why.contains(&format!("{}, which is finished", task_label(task.id))), "{why}");
}

#[test]
fn a_task_given_by_name_or_whose_member_has_no_backup_free_is_not_moved() {
    let (board, project, lead) =
        tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi"), ("w2", MemberRole::Worker, Tier::Complex, "pi")]);
    let you = Caller::Person;
    let backup = board.member_backup(&you, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    // By name: w1's, whatever becomes of it.
    let named = board.task_new_given(&lead, &project, "Mine", "", "w1").unwrap();
    assert!(board.moved_to_backup(w1.id, named.id, "its harness ended as it started").unwrap().is_none());
    assert_eq!(board.reread(named.id).unwrap().assignee, Some(w1.id));
    // No backup: nothing to move it to.
    let w2 = board.ledger().member_by_name(project.id, "w2").unwrap().unwrap();
    let complex = board.task_new_routed(&lead, &project, "Hard", "", MemberRole::Worker, Tier::Complex).unwrap();
    assert!(board.moved_to_backup(w2.id, complex.id, "its harness ended as it started").unwrap().is_none());
    // A backup the person stopped is not given it.
    board.ledger().member_set_stopped(backup.id, true).unwrap();
    let routed = board.task_new_routed(&lead, &project, "By tier", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert!(board.moved_to_backup(w1.id, routed.id, "its harness ended as it started").unwrap().is_none());
    assert!(board.ledger().unread_for_member(member_of(&lead).id).unwrap().is_empty(), "nobody is told of a move");
}

#[test]
fn a_new_projects_team_names_a_backup_after_its_member() {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let spec = |name: &str, role: MemberRole, tier: Option<Tier>, backup_of: Option<&str>| MemberSpec {
        name: name.to_owned(),
        role,
        harness: "pi".to_owned(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
        own_hands: false,
        tier,
        backup_of: backup_of.map(str::to_owned),
    };
    let passes = ["p1", "p2", "p3"].map(str::to_owned);
    // Named before its member: refused whole.
    let early = [
        spec("chief", MemberRole::Chief, None, None),
        spec("b1", MemberRole::Worker, None, Some("w1")),
        spec("w1", MemberRole::Worker, Some(Tier::Light), None),
    ];
    let refused = board.project_start(&Caller::Person, "/work/b", None, &early, &passes).unwrap_err();
    assert!(refused.to_string().contains("b1 is a backup of w1, named before it"), "{refused}");
    assert!(board.ledger().projects().unwrap().is_empty());
    let team = [
        spec("chief", MemberRole::Chief, None, None),
        spec("w1", MemberRole::Worker, Some(Tier::Light), None),
        spec("b1", MemberRole::Worker, None, Some("w1")),
    ];
    let (_, added) = board.project_start(&Caller::Person, "/work/b", None, &team, &passes).unwrap();
    assert_eq!((added[2].backup_of, added[2].tier), (Some(added[1].id), Some(Tier::Light)));
}

#[test]
fn failover_candidate_and_blocked_notice_keep_task_on_original_owner_until_stop_confirmed() {
    let demo = demo();
    let w1_id = member_of(&demo.worker).id;
    let _backup = demo
        .board
        .member_backup(
            &Caller::Person,
            &demo.project,
            "w1",
            Some("w1-backup"),
            &Runs { harness: "pi", model: None, effort: None, model_name: None, args: &[] },
            "pass-b1",
        )
        .unwrap();
    let t1 = demo
        .board
        .task_new_routed(&demo.chief, &demo.project, "Build", "Do it.", MemberRole::Worker, Tier::Standard)
        .unwrap();
    assert_eq!(t1.assignee, Some(w1_id));

    let candidate = demo.board.failover_candidate(w1_id, t1.id, false).unwrap().unwrap();
    assert_eq!(candidate.name, "w1-backup");

    // When outgoing terminal exit cannot be confirmed, failover_blocked_notice alerts both
    // person and task owner while leaving the task assigned to w1 (no dual writers!).
    demo.board.failover_blocked_notice(w1_id, t1.id, &candidate.name, "quota ran out").unwrap();
    assert_eq!(demo.board.ledger().task(t1.id).unwrap().unwrap().assignee, Some(w1_id));
    let for_person = demo.board.ledger().unread_for_person(demo.project.id).unwrap();
    assert!(for_person.iter().any(|m| m.body.contains("NOT moved to backup @w1-backup")), "{for_person:?}");
}

#[test]
fn manual_failover_candidate_allows_a_stopped_primary_worker_and_named_tasks() {
    let demo = demo();
    let w1_id = member_of(&demo.worker).id;
    demo.board
        .member_backup(
            &Caller::Person,
            &demo.project,
            "w1",
            Some("w1-backup"),
            &Runs { harness: "pi", model: None, effort: None, model_name: None, args: &[] },
            "pass-b1",
        )
        .unwrap();
    // Given by name: never an automatic move, a manual one all the same.
    let t1 = demo.board.task_new(&demo.chief, &demo.project, "Build", "Do it.").unwrap();
    demo.board.assigned(&demo.chief, &t1, member_of(&demo.worker)).unwrap();
    assert!(demo.board.failover_candidate(w1_id, t1.id, false).unwrap().is_none());
    assert_eq!(demo.board.failover_candidate(w1_id, t1.id, true).unwrap().unwrap().name, "w1-backup");

    // The person stopped w1: automatic failover holds back, `cf4 team use-backup` still moves it.
    demo.board.ledger().member_set_stopped(w1_id, true).unwrap();
    assert!(demo.board.failover_candidate(w1_id, t1.id, false).unwrap().is_none());
    assert_eq!(demo.board.failover_candidate(w1_id, t1.id, true).unwrap().unwrap().name, "w1-backup");
    let moved = demo.board.moved_to_backup_with(w1_id, t1.id, "switched to backup by you", true, None).unwrap();
    assert_eq!(moved.map(|backup| backup.name).as_deref(), Some("w1-backup"));
    let task = demo.board.ledger().task(t1.id).unwrap().unwrap();
    assert_ne!(task.assignee, Some(w1_id));
}

#[test]
fn lead_backup_exchange_preserves_member_id_given_by_and_enforces_cooldown_and_auth() {
    let clock = Arc::new(ManualClock::at(10_000));
    let board = Board::new(Ledger::in_memory().unwrap(), clock.clone());
    let you = Caller::Person;
    let project = board.project_add(&you, "/work/swap", None).unwrap();
    let chief_m = board.member_add(&you, &project, "chief", MemberRole::Chief, "claude", None, &[], "p-chief").unwrap();
    let lead_args = vec!["--flag-a".to_owned()];
    let lead_runs = Runs {
        harness: "claude",
        model: Some("opus"),
        effort: Some("high"),
        model_name: Some("Opus"),
        args: &lead_args,
    };
    let lead_m = board.member_add_runs(&you, &project, "lead1", MemberRole::Lead, None, &lead_runs, "p-l1").unwrap();
    let b_args = vec!["--flag-b".to_owned()];
    let b_runs = Runs {
        harness: "codex",
        model: Some("gpt-5"),
        effort: Some("medium"),
        model_name: Some("GPT-5"),
        args: &b_args,
    };
    let backup_m = board.member_backup(&you, &project, "lead1", None, &b_runs, "p-l1b").unwrap();
    let w1_m = board
        .member_add_tiered(&you, &project, "w1", MemberRole::Worker, Some(Tier::Standard), "pi", None, &[], "p-w1")
        .unwrap();
    let wb_m = board.member_backup(&you, &project, "w1", None, &runs_on("codex"), "p-w1b").unwrap();
    let lead2_m = board.member_add(&you, &project, "lead2", MemberRole::Lead, "pi", None, &[], "p-l2").unwrap();
    let (chief, lead1, lead2, w1) = (
        Caller::Member(chief_m),
        Caller::Member(lead_m.clone()),
        Caller::Member(lead2_m),
        Caller::Member(w1_m.clone()),
    );

    // Lead1 owns a feature and delegates a named task to w1.
    let feat = give_feature(&board, &chief, &project, &lead1, "Auth", "Ship auth");
    let wt = board.task_new_given(&lead1, &project, "Named work", "Do it", "w1").unwrap();

    // Auth matrix for member_to_backup.
    assert!(board.member_to_backup(&you, &project, "lead1").is_ok());
    assert!(board.member_to_backup(&chief, &project, "lead1").is_ok());
    assert!(matches!(board.member_to_backup(&lead1, &project, "lead1"), Err(BoardError::NotAllowed(_))));
    assert!(board.member_to_backup(&lead1, &project, "w1").is_ok());
    assert!(matches!(board.member_to_backup(&lead2, &project, "w1"), Err(BoardError::NotAllowed(_))));
    assert!(matches!(board.member_to_backup(&w1, &project, "w1"), Err(BoardError::NotAllowed(_))));
    assert!(matches!(board.member_to_backup(&you, &project, "lead1-backup"), Err(BoardError::Refused(_))));
    assert!(matches!(board.member_to_backup(&you, &project, "chief"), Err(BoardError::Refused(_))));
    assert!(matches!(board.member_to_backup(&you, &project, "lead2"), Err(BoardError::Refused(_))));

    // Automatic failover exchanges runs + args atomically and rests the moved-out runs on backup row.
    let live_b = board.backup_to_use(&lead_m).unwrap().unwrap();
    assert_eq!(live_b.id, backup_m.id);
    let to_runs = Runs {
        harness: &live_b.harness,
        model: live_b.model.as_deref(),
        effort: live_b.effort.as_deref(),
        model_name: live_b.model_name.as_deref(),
        args: &live_b.args,
    };
    let swapped = board
        .member_switch(
            lead_m.id,
            &super::Switching {
                to: to_runs,
                from_words: "claude / opus",
                to_words: "codex / gpt-5",
                from_model: Some("Opus"),
                from_effort: Some("high"),
                cut: false,
                cut_began_ms: None,
                read_in_cut_turn: None,
                cut_by: text::CutBy::Host,
                cause: &super::SwitchCause::Failed {
                    why: "quota exhausted".to_owned(),
                    cooldown_until_ms: 10_000 + 60_000,
                },
                exchange_with: Some(live_b.id),
                skip_history: false,
            },
        )
        .unwrap();
    assert_eq!(swapped.id, lead_m.id);
    assert_eq!(
        (swapped.harness.as_str(), swapped.model.as_deref(), swapped.args.as_slice()),
        ("codex", Some("gpt-5"), b_args.as_slice())
    );
    let b_after = board.ledger().member(backup_m.id).unwrap().unwrap();
    assert_eq!(
        (b_after.harness.as_str(), b_after.model.as_deref(), b_after.args.as_slice()),
        ("claude", Some("opus"), lead_args.as_slice())
    );
    // Feature assignee and worker subtask given_by stay on lead_m.id!
    assert_eq!(board.reread(feat.id).unwrap().assignee, Some(lead_m.id));
    assert_eq!(board.reread(wt.id).unwrap().given_by, Some(lead_m.id));
    // Its task stays the feature's, and one the switched lead writes now is that feature's too.
    assert_eq!(board.reread(wt.id).unwrap().parent_feature_id, Some(feat.id));
    let after_switch = board.task_new(&Caller::Member(swapped.clone()), &project, "After switch", "Do").unwrap();
    assert_eq!(after_switch.parent_feature_id, Some(feat.id));
    // Double-failover blocked while backup row rests (rule B3)!
    assert!(board.backup_to_use(&swapped).unwrap().is_none());
    // Manual switch IS still permitted while backup rests (rule B5) and clears cooldown on both rows.
    assert!(board.member_to_backup(&chief, &project, "lead1").is_ok());

    // Automatic worker failover skips named (--to) task; manual moved_to_backup_with(..., true) moves it
    // even when backup is resting and clears the backup's cooldown.
    board.ledger().member_cooldown_set(wb_m.id, 10_000 + 60_000, "earlier quota").unwrap();
    assert!(board.moved_to_backup(w1_m.id, wt.id, "quota").unwrap().is_none());
    let moved = board.moved_to_backup_with(w1_m.id, wt.id, "switched by @lead1", true, None).unwrap().unwrap();
    assert_eq!(moved.id, wb_m.id);
    assert_eq!(board.reread(wt.id).unwrap().assignee, Some(wb_m.id));
    assert_eq!(board.reread(wt.id).unwrap().parent_feature_id, Some(feat.id), "moved to a backup, still the feature's");
    assert!(board.ledger().member_cooldown_active(wb_m.id, 10_000).unwrap().is_none());
    // Lead backup row NEVER receives routed features even when primary rests.
    board.ledger().member_cooldown_set(lead_m.id, 10_000 + 60_000, "rest").unwrap();
    assert!(matches!(board.say(&chief, &project, "lead1-backup", "hi"), Err(BoardError::Refused(_))));
    assert!(matches!(board.say(&you, &project, "lead1", "hi"), Err(BoardError::Refused(_))));
    assert!(matches!(board.say(&lead1, &project, "person", "hi"), Err(BoardError::Refused(_))));
    // Lead2 cannot message a worker holding lead1's task; lead1 can.
    assert!(matches!(board.say(&lead2, &project, "w1-backup", "hi"), Err(BoardError::Refused(_))));
    assert!(board.say(&lead1, &project, "w1-backup", "keep going").is_ok());
}

/// `A11-06`: a resting runner takes no routed task, whatever its role: a lead on cooldown is
/// skipped for a free lead, and a worker on cooldown with no backup leaves the task in line;
/// the slot of a busy lead shows `Busy` though a resting lead is idle; and the rest ending
/// (cleared, or seen to be over) gives the task.
#[test]
fn a11_06_a_resting_runner_takes_no_routed_task_and_its_slot_shows_busy_until_the_rest_ends() {
    let clock = Arc::new(ManualClock::at(10_000));
    let board = Board::new(Ledger::in_memory().unwrap(), clock.clone());
    let you = Caller::Person;
    let project = board.project_add(&you, "/work/rest", None).unwrap();
    for (name, role, tier) in [
        ("chief", MemberRole::Chief, None),
        ("lead1", MemberRole::Lead, None),
        ("lead2", MemberRole::Lead, None),
        ("w1", MemberRole::Worker, Some(Tier::Standard)),
    ] {
        board.member_add_tiered(&you, &project, name, role, tier, "pi", None, &[], &format!("p-{name}")).unwrap();
    }
    let who = |name: &str| board.caller(Some(&format!("p-{name}"))).unwrap();
    let (chief, lead1) = (who("chief"), who("lead1"));
    let lead2 = member_of(&who("lead2")).clone();
    let w1 = member_of(&who("w1")).clone();

    // lead2 rests: F-1 goes to lead1, F-2 waits in line, and its slot is busy with lead1's.
    board.record_cooldown(lead2.id, 70_000, "quota").unwrap();
    assert_eq!(board.next_cooldown_expiry().unwrap(), None, "nothing waits in line yet");
    let f1 = board.task_new_routed_with_needs(&chief, &project, "F1", "", MemberRole::Lead, None, &[], None).unwrap();
    assert_eq!(holder(&board, &f1).as_deref(), Some("lead1"));
    let f2 = board.task_new_routed_with_needs(&chief, &project, "F2", "", MemberRole::Lead, None, &[], None).unwrap();
    assert_eq!((f2.state, f2.assignee), (TaskState::Lined, None));
    let busy = cf_proto::SlotWait::Busy { member: "lead1".to_owned(), holding: vec![task_label(f1.id)] };
    assert_eq!(board.task_view(&f2).unwrap().slot_wait, Some(busy.clone()));
    let all = board.ledger().tasks(project.id).unwrap();
    let shown = board.task_views(project.id, &all).unwrap();
    assert_eq!(shown.iter().find(|t| t.id == task_label(f2.id)).unwrap().slot_wait, Some(busy));
    assert_eq!(board.next_cooldown_expiry().unwrap(), Some(70_000));

    // The rest is over by the clock: nothing gives F-2 until the board is asked to.
    clock.advance(60_000);
    assert_eq!(board.next_cooldown_expiry().unwrap(), None);
    assert_eq!(board.reread(f2.id).unwrap().state, TaskState::Lined);
    let given = board.give_all_in_line().unwrap();
    assert_eq!(given.iter().map(|p| p.id).collect::<Vec<_>>(), [project.id]);
    assert_eq!(holder(&board, &board.reread(f2.id).unwrap()).as_deref(), Some("lead2"));

    // A worker without a backup, resting: a routed task waits for it; cleared, it is given.
    board.inbox(&lead1, &project).unwrap();
    board.record_cooldown(w1.id, 200_000, "quota").unwrap();
    let t = board.task_new_routed(&lead1, &project, "Work", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!((t.state, t.assignee), (TaskState::Lined, None));
    assert_eq!(board.next_cooldown_expiry().unwrap(), Some(200_000));
    board.clear_cooldown(w1.id).unwrap();
    let t = board.reread(t.id).unwrap();
    assert_eq!((t.state, holder(&board, &t).as_deref()), (TaskState::Queued, Some("w1")));
}

/// `T-60`: when both a primary worker and its backup rest, a routed task stays in line
/// rather than going to the resting backup; when only the primary rests it still goes
/// to the backup, and the backup's rest ending gives the lined task.
#[test]
fn a_resting_backup_takes_no_routed_task_while_its_primary_rests() {
    let clock = Arc::new(ManualClock::at(10_000));
    let board = Board::new(Ledger::in_memory().unwrap(), clock.clone());
    let you = Caller::Person;
    let project = board.project_add(&you, "/work/resting-backup", None).unwrap();
    for (name, role, tier) in [
        ("chief", MemberRole::Chief, None),
        ("lead1", MemberRole::Lead, None),
        ("w1", MemberRole::Worker, Some(Tier::Standard)),
    ] {
        board.member_add_tiered(&you, &project, name, role, tier, "pi", None, &[], &format!("p-{name}")).unwrap();
    }
    let who = |name: &str| board.caller(Some(&format!("p-{name}"))).unwrap();
    let (chief, lead) = (who("chief"), who("lead1"));
    give_feature(&board, &chief, &project, &lead, "The feature", "");
    let backup = board.member_backup(&you, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();

    // Both the primary and its backup rest: the routed task stays lined, not on the backup.
    board.record_cooldown(w1.id, 70_000, "quota").unwrap();
    board.record_cooldown(backup.id, 40_000, "quota").unwrap();
    let lined = board.task_new_routed(&lead, &project, "Work", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!((lined.state, lined.assignee), (TaskState::Lined, None));
    assert!(board.ledger().open_task_of(backup.id).unwrap().is_none(), "resting backup must stay idle");
    // The earliest rest holding work back is the backup's, so the host wakes then.
    assert_eq!(board.next_cooldown_expiry().unwrap(), Some(40_000));

    // The backup's rest ends (the primary's has not): the lined task goes to the backup.
    clock.advance(30_000);
    let given = board.give_all_in_line().unwrap();
    assert_eq!(given.iter().map(|p| p.id).collect::<Vec<_>>(), [project.id]);
    let dispatched = board.reread(lined.id).unwrap();
    assert_eq!((dispatched.state, holder(&board, &dispatched).as_deref()), (TaskState::Queued, Some("w1-backup")));

    // Free the slot; the primary still rests and the backup does not: a new routed
    // task still dispatches straight to the backup as before.
    let backup_caller = board.caller(Some("p-b1")).unwrap();
    board.task_finish(&backup_caller, Some(lined.id), "done").unwrap();
    board.accepted(board.may_accept(&lead, &project, lined.id).unwrap().id).unwrap();
    let second = board.task_new_routed(&lead, &project, "More work", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!((second.state, holder(&board, &second).as_deref()), (TaskState::Queued, Some("w1-backup")));
}

/// `A11-06`: a Switch of a member to another harness or model ends its rest, and what waited
/// in line for it goes to it; one to the same harness and model keeps the rest.
#[test]
fn a11_06_a_switch_to_another_model_ends_the_rest_and_gives_what_waited() {
    let clock = Arc::new(ManualClock::at(10_000));
    let board = Board::new(Ledger::in_memory().unwrap(), clock);
    let you = Caller::Person;
    let project = board.project_add(&you, "/work/switch", None).unwrap();
    let chief = board.member_add(&you, &project, "chief", MemberRole::Chief, "pi", None, &[], "p-chief").unwrap();
    let lead = board.member_add(&you, &project, "lead1", MemberRole::Lead, "pi", None, &[], "p-l1").unwrap();
    board.record_cooldown(lead.id, 99_000, "quota").unwrap();
    let f1 = board
        .task_new_routed_with_needs(&Caller::Member(chief), &project, "F1", "", MemberRole::Lead, None, &[], None)
        .unwrap();
    assert_eq!(f1.state, TaskState::Lined);
    let switch = |model: Option<&str>| {
        board
            .member_switch(
                lead.id,
                &super::Switching {
                    to: Runs { harness: "pi", model, effort: None, model_name: model, args: &[] },
                    from_words: "Pi",
                    to_words: "Pi",
                    from_model: None,
                    from_effort: None,
                    cut: false,
                    cut_began_ms: None,
                    read_in_cut_turn: None,
                    cut_by: text::CutBy::Host,
                    cause: &super::SwitchCause::Person,
                    exchange_with: None,
                    skip_history: false,
                },
            )
            .unwrap()
    };
    switch(None);
    assert!(board.active_cooldown(lead.id).unwrap().is_some(), "the same runs rest on");
    assert_eq!(board.reread(f1.id).unwrap().state, TaskState::Lined);
    switch(Some("other-model"));
    assert!(board.active_cooldown(lead.id).unwrap().is_none());
    assert_eq!(holder(&board, &board.reread(f1.id).unwrap()).as_deref(), Some("lead1"));
}

/// `A11-06`: a task moved to the backup carries every note and answer written to its member
/// on it, read or not, in the order written beside what sent it back; never the board's own,
/// nor one withheld.
#[test]
fn a11_06_a_task_moved_to_the_backup_carries_the_notes_and_answers_written_on_it() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let backup = board.member_backup(&Caller::Person, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let task = board
        .task_new_routed(&lead, &project, "Write hello.txt", "One word.", MemberRole::Worker, Tier::Standard)
        .unwrap();
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    let w1_in_task = board.caller(Some(&format!("p-w1/{}", task.id))).unwrap();
    board.inbox(&w1_in_task, &project).unwrap();
    board.say_about(&lead, &project, "w1", "Use lowercase.", Some(task.id)).unwrap();
    board.inbox(&w1_in_task, &project).unwrap();
    board.task_finish(&w1_in_task, None, "wrote Hi").unwrap();
    board.rework(&lead, &project, task.id, "Lowercase, as said.").unwrap();
    board.inbox(&w1_in_task, &project).unwrap();
    // The board's own line on the task, and the person's note w1 never read.
    assert!(board.started_again(w1.id, Some(task.id)).unwrap());
    board.say_about(&Caller::Person, &project, "w1", "No trailing newline.", Some(task.id)).unwrap();
    board.moved_to_backup(w1.id, task.id, "its harness ended as it started").unwrap().unwrap();
    let given = board.ledger().unread_for_member(backup.id).unwrap();
    assert_eq!(given.len(), 1, "{given:?}");
    let body = &given[0].body;
    let label = task_label(task.id);
    let note = body.find("- @lead1 wrote: Use lowercase.").expect(body);
    let back = body.find(&format!("- {label} needs more work: Lowercase, as said.")).expect(body);
    let person = body.find("- the user wrote: No trailing newline.").expect(body);
    assert!(note < back && back < person, "{body}");
    assert!(!body.contains("terminal restarted"), "the board's own line stays behind: {body}");
    assert!(board.ledger().unread_for_member(w1.id).unwrap().is_empty(), "nothing of it is w1's");
}

#[test]
fn slot_wait_resting_when_primary_and_backup_rest_and_when_primary_rests_alone() {
    // Both the primary and its backup rest: the routed task stays lined and reports Resting,
    // until the backup's rest ends, the sooner of the two: the backup then takes it.
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let you = Caller::Person;
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    let backup = board.member_backup(&you, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    board.record_cooldown(w1.id, 90_000, "quota").unwrap();
    board.record_cooldown(backup.id, 70_000, "quota").unwrap();
    let lined = board.task_new_routed(&lead, &project, "Work", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!((lined.state, lined.assignee), (TaskState::Lined, None));
    let resting = Some(cf_proto::SlotWait::Resting { member: "w1".to_owned(), until_ms: Some(70_000) });
    assert_eq!(board.task_view(&lined).unwrap().slot_wait, resting);
    let all = board.ledger().tasks(project.id).unwrap();
    let shown = board.task_views(project.id, &all).unwrap();
    assert_eq!(shown.iter().find(|t| t.id == task_label(lined.id)).unwrap().slot_wait, resting);
    // The primary waking sooner than its backup: its own rest's end is the one said.
    board.record_cooldown(w1.id, 50_000, "quota").unwrap();
    assert_eq!(
        board.task_view(&lined).unwrap().slot_wait,
        Some(cf_proto::SlotWait::Resting { member: "w1".to_owned(), until_ms: Some(50_000) })
    );

    // A primary resting with no backup also reports Resting.
    let (board2, project2, lead2) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let w1_alone = board2.ledger().member_by_name(project2.id, "w1").unwrap().unwrap();
    board2.record_cooldown(w1_alone.id, 70_000, "quota").unwrap();
    let lined2 = board2.task_new_routed(&lead2, &project2, "Work", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!((lined2.state, lined2.assignee), (TaskState::Lined, None));
    assert_eq!(
        board2.task_view(&lined2).unwrap().slot_wait,
        Some(cf_proto::SlotWait::Resting { member: "w1".to_owned(), until_ms: Some(70_000) })
    );

    // A primary resting while its backup is healthy: the backup takes the task, so there
    // is no resting wait (slot_wait is None and the task is not lined).
    let (board3, project3, lead3) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let w1_third = board3.ledger().member_by_name(project3.id, "w1").unwrap().unwrap();
    board3.member_backup(&you, &project3, "w1", None, &runs_on("codex"), "p-b3").unwrap();
    board3.record_cooldown(w1_third.id, 70_000, "quota").unwrap();
    let given = board3.task_new_routed(&lead3, &project3, "Work", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!((given.state, holder(&board3, &given).as_deref()), (TaskState::Queued, Some("w1-backup")));
    assert_eq!(board3.task_view(&given).unwrap().slot_wait, None);
}

/// A `Resting` wait says when its slot frees next: the earliest end among the rests holding it
/// back, across the slot's members in parallel; a continuation's, its own member's alone, since
/// it never goes to the backup.
#[test]
fn slot_wait_resting_says_the_earliest_end_among_the_rests_that_hold_the_slot_back() {
    let (board, project, lead) =
        tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi"), ("w2", MemberRole::Worker, Tier::Standard, "pi")]);
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    let w2 = board.ledger().member_by_name(project.id, "w2").unwrap().unwrap();
    board.record_cooldown(w1.id, 90_000, "quota").unwrap();
    board.record_cooldown(w2.id, 80_000, "quota").unwrap();
    let lined = board.task_new_routed(&lead, &project, "Work", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!((lined.state, lined.assignee), (TaskState::Lined, None));
    let resting = Some(cf_proto::SlotWait::Resting { member: "w1, w2".to_owned(), until_ms: Some(80_000) });
    assert_eq!(board.task_view(&lined).unwrap().slot_wait, resting);
    let all = board.ledger().tasks(project.id).unwrap();
    let shown = board.task_views(project.id, &all).unwrap();
    assert_eq!(shown.iter().find(|t| t.id == task_label(lined.id)).unwrap().slot_wait, resting);

    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let backup = board.member_backup(&Caller::Person, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    let w1_caller = board.caller(Some("p-w1")).unwrap();
    let t1 = board.task_new_given(&lead, &project, "Part 1", "", "w1").unwrap();
    board.task_finish(&w1_caller, Some(t1.id), "part 1").unwrap();
    board.accepted(board.may_accept(&lead, &project, t1.id).unwrap().id).unwrap();
    board.record_cooldown(w1.id, 90_000, "quota").unwrap();
    board.record_cooldown(backup.id, 60_000, "quota").unwrap();
    let t2 = board.task_new_after(&lead, &project, "Part 2", "", t1.id, None, &[], None).unwrap();
    assert_eq!((t2.state, t2.assignee), (TaskState::Lined, Some(w1.id)));
    assert_eq!(
        board.task_view(&t2).unwrap().slot_wait,
        Some(cf_proto::SlotWait::Resting { member: "w1".to_owned(), until_ms: Some(90_000) }),
        "the backup's sooner end frees nothing for a continuation"
    );
}

/// `#3`: a task given by name to a resting member goes to its free backup at once, keeping who
/// it was given to; the same call made again is that task, not a new one.
#[test]
fn a_task_given_by_name_to_a_resting_member_goes_to_its_free_backup() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let backup = board.member_backup(&Caller::Person, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    board.record_cooldown(w1.id, 70_000, "quota").unwrap();

    let task = board.task_new_given(&lead, &project, "Fix", "Do it.", "w1").unwrap();
    assert_eq!((task.state, task.assignee, task.first_given_to), (TaskState::Queued, Some(backup.id), Some(w1.id)));
    let given = board.ledger().unread_for_member(backup.id).unwrap();
    assert_eq!(given.iter().map(|m| (m.kind, m.task_id)).collect::<Vec<_>>(), [(MessageKind::Task, Some(task.id))]);
    assert!(board.ledger().unread_for_member(w1.id).unwrap().is_empty(), "nothing of it is w1's");

    let Err(BoardError::Refused(why)) = board.task_new_given(&lead, &project, "Fix", "Do it.", "w1") else {
        panic!("the same call made again is the same task")
    };
    assert!(why.contains(&task_label(task.id)) && why.contains("given to w1-backup since"), "{why}");
    assert_eq!(board.ledger().tasks(project.id).unwrap().len(), 2, "the feature, its task, and no other");
}

/// `#3`: with no backup free to run it, a task given by name to a resting member waits in that
/// member's line, said to wait for its rest; once its backup is free (or the rest ends) it goes.
#[test]
fn a_task_given_by_name_to_a_resting_member_with_no_free_backup_waits_resting() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    board.record_cooldown(w1.id, 70_000, "quota").unwrap();
    let resting = Some(cf_proto::SlotWait::Resting { member: "w1".to_owned(), until_ms: Some(70_000) });

    // No backup at all: it waits for w1, and goes to w1 when its rest is cleared.
    let alone = board.task_new_given(&lead, &project, "Alone", "", "w1").unwrap();
    assert_eq!((alone.state, alone.assignee), (TaskState::Lined, Some(w1.id)));
    assert_eq!(board.task_view(&alone).unwrap().slot_wait, resting);
    let all = board.ledger().tasks(project.id).unwrap();
    let shown = board.task_views(project.id, &all).unwrap();
    assert_eq!(shown.iter().find(|t| t.id == task_label(alone.id)).unwrap().slot_wait, resting);
    board.clear_cooldown(w1.id).unwrap();
    let alone = board.reread(alone.id).unwrap();
    assert_eq!((alone.state, alone.assignee), (TaskState::Queued, Some(w1.id)));
    let w1_caller = board.caller(Some("p-w1")).unwrap();
    board.task_finish(&w1_caller, Some(alone.id), "done").unwrap();
    board.accepted(board.may_accept(&lead, &project, alone.id).unwrap().id).unwrap();

    // A backup resting too: it waits; the backup's rest cleared, the board moves it there.
    let backup = board.member_backup(&Caller::Person, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    board.record_cooldown(w1.id, 70_000, "quota").unwrap();
    board.record_cooldown(backup.id, 70_000, "quota").unwrap();
    let both = board.task_new_given(&lead, &project, "Both rest", "", "w1").unwrap();
    assert_eq!((both.state, both.assignee), (TaskState::Lined, Some(w1.id)));
    assert_eq!(board.task_view(&both).unwrap().slot_wait, resting);
    board.clear_cooldown(backup.id).unwrap();
    let both = board.reread(both.id).unwrap();
    assert_eq!((both.state, both.assignee, both.first_given_to), (TaskState::Queued, Some(backup.id), Some(w1.id)));
}

/// `#3`: a task in line for a member by name, its member resting by the time its slot is free,
/// goes to the member's free backup.
#[test]
fn a_named_task_in_line_goes_to_the_backup_when_its_member_rests_by_the_time_the_slot_frees() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let backup = board.member_backup(&Caller::Person, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    let w1_caller = board.caller(Some("p-w1")).unwrap();
    let first = board.task_new_given(&lead, &project, "First", "", "w1").unwrap();
    let second = board.task_new_given(&lead, &project, "Second", "", "w1").unwrap();
    assert_eq!((second.state, second.assignee), (TaskState::Lined, Some(w1.id)));

    board.record_cooldown(w1.id, 70_000, "quota").unwrap();
    let busy = cf_proto::SlotWait::Busy { member: "w1".to_owned(), holding: vec![task_label(first.id)] };
    assert_eq!(board.task_view(&second).unwrap().slot_wait, Some(busy));
    board.task_finish(&w1_caller, Some(first.id), "done").unwrap();
    board.accepted(board.may_accept(&lead, &project, first.id).unwrap().id).unwrap();
    let second = board.reread(second.id).unwrap();
    assert_eq!(
        (second.state, second.assignee, second.first_given_to),
        (TaskState::Queued, Some(backup.id), Some(w1.id))
    );
}

/// `#3 × #4`: a continuation (`--after`) is never moved to a resting member's backup: its
/// archived session is the member's. It waits, said to wait for the rest though the backup is
/// free, and lets a task behind it in the same line go to the backup meanwhile.
#[test]
fn a_continuation_waits_for_its_resting_member_and_is_never_moved_to_the_backup() {
    // Given after a finished task while its member rests: written as a continuation before it
    // is given, so it waits rather than going to the backup.
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let backup = board.member_backup(&Caller::Person, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    let w1_caller = board.caller(Some("p-w1")).unwrap();
    let resting = Some(cf_proto::SlotWait::Resting { member: "w1".to_owned(), until_ms: Some(70_000) });
    let t1 = board.task_new_given(&lead, &project, "Part 1", "", "w1").unwrap();
    board.task_finish(&w1_caller, Some(t1.id), "part 1").unwrap();
    board.accepted(board.may_accept(&lead, &project, t1.id).unwrap().id).unwrap();
    board.record_cooldown(w1.id, 70_000, "quota").unwrap();
    let t2 = board.task_new_after(&lead, &project, "Part 2", "", t1.id, None, &[], None).unwrap();
    assert_eq!((t2.state, t2.assignee, t2.continue_from_task_id), (TaskState::Lined, Some(w1.id), Some(t1.id)));
    assert_eq!(board.task_view(&t2).unwrap().slot_wait, resting);
    assert!(board.ledger().open_task_of(backup.id).unwrap().is_none());
    board.clear_cooldown(w1.id).unwrap();
    let t2 = board.reread(t2.id).unwrap();
    assert_eq!((t2.state, t2.assignee), (TaskState::Queued, Some(w1.id)));

    // In line ahead of a task by name when its member starts resting: the continuation waits,
    // and the task behind it goes to the backup.
    board.task_finish(&w1_caller, Some(t2.id), "part 2").unwrap();
    let t3 = board.task_new_after(&lead, &project, "Part 3", "", t2.id, None, &[], None).unwrap();
    let other = board.task_new_given(&lead, &project, "Other", "", "w1").unwrap();
    assert_eq!((t3.state, other.state), (TaskState::Lined, TaskState::Lined));
    board.record_cooldown(w1.id, 70_000, "quota").unwrap();
    board.accepted(board.may_accept(&lead, &project, t2.id).unwrap().id).unwrap();
    let (t3, other) = (board.reread(t3.id).unwrap(), board.reread(other.id).unwrap());
    assert_eq!((t3.state, t3.assignee), (TaskState::Lined, Some(w1.id)));
    assert_eq!((other.state, other.assignee), (TaskState::Queued, Some(backup.id)));
    let backup_caller = board.caller(Some("p-b1")).unwrap();
    board.task_finish(&backup_caller, Some(other.id), "other").unwrap();
    board.accepted(board.may_accept(&lead, &project, other.id).unwrap().id).unwrap();
    let t3 = board.reread(t3.id).unwrap();
    assert_eq!((t3.state, t3.assignee), (TaskState::Lined, Some(w1.id)), "the free backup does not take it");
    assert_eq!(board.task_view(&t3).unwrap().slot_wait, resting);
    board.clear_cooldown(w1.id).unwrap();
    assert_eq!(board.reread(t3.id).unwrap().state, TaskState::Queued);
}

/// `#3 × #4`: a continuation (`--after`) in line for the backup that ran the task it continues
/// waits while the backup's member holds the slot they share: that member is said to be busy.
#[test]
fn an_after_in_line_for_a_backup_says_its_member_is_busy_while_the_member_holds_their_slot() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let backup = board.member_backup(&Caller::Person, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    let backup_caller = board.caller(Some("p-b1")).unwrap();
    board.record_cooldown(w1.id, 70_000, "quota").unwrap();
    let t1 = board.task_new_given(&lead, &project, "Part 1", "", "w1").unwrap();
    assert_eq!(t1.assignee, Some(backup.id));
    board.task_finish(&backup_caller, Some(t1.id), "part 1").unwrap();
    board.accepted(board.may_accept(&lead, &project, t1.id).unwrap().id).unwrap();
    board.clear_cooldown(w1.id).unwrap();
    let held = board.task_new_given(&lead, &project, "Other", "", "w1").unwrap();
    assert_eq!((held.state, held.assignee), (TaskState::Queued, Some(w1.id)));

    let t2 = board.task_new_after(&lead, &project, "Part 2", "", t1.id, None, &[], None).unwrap();
    assert_eq!((t2.state, t2.assignee), (TaskState::Lined, Some(backup.id)));
    let busy = cf_proto::SlotWait::Busy { member: "w1".to_owned(), holding: vec![task_label(held.id)] };
    assert_eq!(board.task_view(&t2).unwrap().slot_wait, Some(busy));
}

/// `#3 × #4`: a task its backup ran is continued (`--after`) by that backup, whose archived
/// session it is; a task given by name to the backup is still refused.
#[test]
fn an_after_on_a_task_its_backup_ran_goes_to_the_backup_and_naming_the_backup_stays_refused() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let backup = board.member_backup(&Caller::Person, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    let backup_caller = board.caller(Some("p-b1")).unwrap();
    board.record_cooldown(w1.id, 70_000, "quota").unwrap();
    let t1 = board.task_new_given(&lead, &project, "Part 1", "", "w1").unwrap();
    assert_eq!(t1.assignee, Some(backup.id));
    board.task_finish(&backup_caller, Some(t1.id), "part 1").unwrap();
    board.accepted(board.may_accept(&lead, &project, t1.id).unwrap().id).unwrap();

    let t2 = board.task_new_after(&lead, &project, "Part 2", "", t1.id, None, &[], None).unwrap();
    assert_eq!((t2.state, t2.assignee, t2.continue_from_task_id), (TaskState::Queued, Some(backup.id), Some(t1.id)));
    let Err(BoardError::Refused(why)) =
        board.task_new_given_as(&lead, &project, "Other", "", "w1-backup", None, &[], None)
    else {
        panic!("a task by name to a backup is refused")
    };
    assert!(why.contains("w1-backup is a backup") && why.contains("Give it to w1"), "{why}");
}
