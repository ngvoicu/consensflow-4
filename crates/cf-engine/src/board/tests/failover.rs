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
    let moved = board
        .moved_to_backup(w1.id, task.id, &Cause::TerminalFailure { why: "its harness ended as it started" })
        .unwrap();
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
    // Its giver (Lead) is told in one line without provider/harness cause (`m-4431`).
    let told = board.ledger().unread_for_member(member_of(&lead).id).unwrap();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(
        told[0].body,
        format!("{} is moved to @w1-backup, @w1's backup. It finishes there.", task_label(task.id))
    );
    // Once moved, it finishes there: never moved again, nor back.
    assert!(board.moved_to_backup(backup.id, task.id, &Cause::Board("again")).unwrap().is_none());
    assert!(board.moved_to_backup(w1.id, task.id, &Cause::Board("again")).unwrap().is_none());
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
    board
        .moved_to_backup(w1.id, second.id, &Cause::TerminalFailure { why: "its terminal could not be started" })
        .unwrap()
        .unwrap();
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
    board
        .moved_to_backup(w1.id, task.id, &Cause::TerminalFailure { why: "its harness ended as it started" })
        .unwrap()
        .unwrap();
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
    board
        .moved_to_backup(w1.id, task.id, &Cause::TerminalFailure { why: "its harness ended as it started" })
        .unwrap()
        .unwrap();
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
    board
        .moved_to_backup(w1.id, task.id, &Cause::TerminalFailure { why: "its terminal could not be started" })
        .unwrap()
        .unwrap();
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
    board
        .moved_to_backup(
            w1.id,
            task.id,
            &Cause::ProviderRefusal {
                kind: RefusalCause::Usage,
                detail: "its quota ran out",
                said: None,
                backup_why: None,
            },
        )
        .unwrap()
        .unwrap();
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
    assert!(board
        .moved_to_backup(w1.id, named.id, &Cause::TerminalFailure { why: "its harness ended as it started" })
        .unwrap()
        .is_none());
    assert_eq!(board.reread(named.id).unwrap().assignee, Some(w1.id));
    // No backup: nothing to move it to.
    let w2 = board.ledger().member_by_name(project.id, "w2").unwrap().unwrap();
    let complex = board.task_new_routed(&lead, &project, "Hard", "", MemberRole::Worker, Tier::Complex).unwrap();
    assert!(board
        .moved_to_backup(w2.id, complex.id, &Cause::TerminalFailure { why: "its harness ended as it started" })
        .unwrap()
        .is_none());
    // A backup the person stopped is not given it.
    board.ledger().member_set_stopped(backup.id, true).unwrap();
    let routed = board.task_new_routed(&lead, &project, "By tier", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert!(board
        .moved_to_backup(w1.id, routed.id, &Cause::TerminalFailure { why: "its harness ended as it started" })
        .unwrap()
        .is_none());
    assert!(board.ledger().unread_for_member(member_of(&lead).id).unwrap().is_empty(), "nobody is told of a move");
}

#[test]
fn a_new_projects_team_names_a_backup_after_its_member() {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let spec = |name: &str, role: MemberRole, tier: Option<Tier>, backup_of: Option<&str>| MemberSpec {
        tier,
        backup_of: backup_of.map(str::to_owned),
        ..spec(name, role)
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
    demo.board
        .failover_blocked_notice(
            w1_id,
            t1.id,
            &candidate.name,
            &Cause::ProviderRefusal {
                kind: RefusalCause::Usage,
                detail: "quota ran out",
                said: None,
                backup_why: None,
            },
        )
        .unwrap();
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
    let moved =
        demo.board.moved_to_backup_with(w1_id, t1.id, &Cause::Board("switched to backup by you"), true, None).unwrap();
    assert_eq!(moved.map(|backup| backup.name).as_deref(), Some("w1-backup"));
    let task = demo.board.ledger().task(t1.id).unwrap().unwrap();
    assert_ne!(task.assignee, Some(w1_id));
}

#[test]
fn lead_backup_exchange_preserves_member_id_given_by_and_enforces_cooldown_and_auth() {
    let clock = Arc::new(ManualClock::at(10_000));
    let board = Board::new(Ledger::in_memory().unwrap(), clock.clone());
    let you = Caller::Person;
    let project = started(&board, "/work/swap", None, "p-chief");
    let chief_m = board.ledger().chief(project.id).unwrap().unwrap();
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
    assert!(board.member_to_backup_with_hold(&you, &project, "lead1", |_| None).is_ok());
    assert!(board.member_to_backup_with_hold(&chief, &project, "lead1", |_| None).is_ok());
    assert!(matches!(
        board.member_to_backup_with_hold(&lead1, &project, "lead1", |_| None),
        Err(BoardError::NotAllowed(_))
    ));
    assert!(board.member_to_backup_with_hold(&lead1, &project, "w1", |_| None).is_ok());
    assert!(matches!(
        board.member_to_backup_with_hold(&lead2, &project, "w1", |_| None),
        Err(BoardError::NotAllowed(_))
    ));
    assert!(matches!(board.member_to_backup_with_hold(&w1, &project, "w1", |_| None), Err(BoardError::NotAllowed(_))));
    assert!(matches!(
        board.member_to_backup_with_hold(&you, &project, "lead1-backup", |_| None),
        Err(BoardError::Refused(_))
    ));
    assert!(matches!(board.member_to_backup_with_hold(&you, &project, "chief", |_| None), Err(BoardError::Refused(_))));
    assert!(matches!(board.member_to_backup_with_hold(&you, &project, "lead2", |_| None), Err(BoardError::Refused(_))));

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
                    cause: OwnedCause::ProviderRefusal {
                        kind: RefusalCause::Usage,
                        detail: "quota exhausted".to_owned(),
                        said: None,
                        backup_why: None,
                    },
                    cooldown_until_ms: 10_000 + 60_000,
                },
                exchange_with: Some(live_b.id),
                skip_history: false,
                active_specs: None,
                had_outgoing_session: false,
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
    assert!(board.member_to_backup_with_hold(&chief, &project, "lead1", |_| None).is_ok());

    // Automatic worker failover skips named (--to) task; manual moved_to_backup_with(..., true) moves it
    // even when backup is resting and clears the backup's cooldown.
    board.ledger().member_cooldown_set(wb_m.id, 10_000 + 60_000, "earlier quota").unwrap();
    assert!(board
        .moved_to_backup(
            w1_m.id,
            wt.id,
            &Cause::ProviderRefusal { kind: RefusalCause::Usage, detail: "quota", said: None, backup_why: None },
        )
        .unwrap()
        .is_none());
    let moved =
        board.moved_to_backup_with(w1_m.id, wt.id, &Cause::Board("switched by @lead1"), true, None).unwrap().unwrap();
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
    let project = started(&board, "/work/rest", None, "p-chief");
    for (name, role, tier) in [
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
    let project = started(&board, "/work/resting-backup", None, "p-chief");
    for (name, role, tier) in [("lead1", MemberRole::Lead, None), ("w1", MemberRole::Worker, Some(Tier::Standard))] {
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
    let project = started(&board, "/work/switch", None, "p-chief");
    let chief = board.ledger().chief(project.id).unwrap().unwrap();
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
                    active_specs: None,
                    had_outgoing_session: false,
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
    board
        .moved_to_backup(w1.id, task.id, &Cause::TerminalFailure { why: "its harness ended as it started" })
        .unwrap()
        .unwrap();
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

// A coordinator joins the stop already protecting the refused attempt.
fn stage_held_move(board: &Board, task: &Task, to_member: i64, lead: &Caller) -> (cf_ledger::StopRun, i64) {
    use cf_ledger::{HandoffRequest, HandoffRun, HeldWhy, Refusal, RefusalCoverage, RefusalKind, Reservation, StopRun};

    let ledger = board.ledger();
    let member_id = task.assignee.unwrap();
    let run = StopRun {
        member_id,
        task_id: Some(task.id),
        pane_id: "original".into(),
        run_gen: 1,
        host_open: ledger.host_open(),
    };
    ledger
        .refusal_record(&Refusal {
            member_id,
            task_id: run.task_id,
            kind: RefusalKind::Usage,
            heading: "Usage limit reached".into(),
            at_ms: 1000,
            provider_reset_ms: None,
            coverage: RefusalCoverage::Held(HeldWhy::MoveNotCommitted),
            to_member_id: None,
            told: false,
            stage_id: None,
        })
        .unwrap();
    ledger.protect_stop(&run).unwrap();
    let request = HandoffRequest {
        task_id: task.id,
        from_member: member_id,
        to_member,
        why: "move",
        asked_by: Party::Member(member_of(lead).id),
        run: HandoffRun::Join(&run),
        reservation: Some(Reservation {
            caller_scope: "lead",
            op_id: "move",
            request_digest: "digest",
            interrupted_json: "blocked",
        }),
    };
    let stage = ledger.pending_handoff_stage(request, None, None, 1000).unwrap();
    (run, stage)
}

#[test]
fn qm04_accept_ends_the_origin_refusal_and_continues_on_the_backup() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let backup = board.member_backup(&Caller::Person, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let task = board.task_new_routed(&lead, &project, "Build", "", MemberRole::Worker, Tier::Standard).unwrap();
    let next = board.task_new_after(&lead, &project, "Continue", "", task.id, None, &[], None).unwrap();
    assert_eq!((next.state, next.assignee), (TaskState::Lined, task.assignee));
    let ledger = board.ledger();
    let (run, stage) = stage_held_move(&board, &task, backup.id, &lead);
    assert!(ledger.record_stop_proof(&run, 1000).unwrap());
    ledger.pending_handoff_finish(task.id, stage, cf_ledger::HandoffOutcome::Moved, Some("moved"), 1000).unwrap();
    board
        .moved_to_backup(
            run.member_id,
            task.id,
            &Cause::ProviderRefusal { kind: RefusalCause::Usage, detail: "usage limit", said: None, backup_why: None },
        )
        .unwrap()
        .unwrap();
    let origin = ledger.task_refusal(task.id).unwrap().unwrap();
    assert_eq!((origin.member_id, origin.to_member_id), (run.member_id, Some(backup.id)));
    assert_eq!(origin.coverage, cf_ledger::RefusalCoverage::Moved(Party::Member(member_of(&lead).id)));

    let runner = board.caller(Some("p-b1")).unwrap();
    board.inbox(&runner, &project).unwrap();
    board.task_finish(&runner, Some(task.id), "finished on backup").unwrap();
    assert_eq!(board.reread(task.id).unwrap().state, TaskState::Done);
    assert_eq!(ledger.task_refusal(task.id).unwrap(), Some(origin));

    let finished = board.accepted(board.may_accept(&lead, &project, task.id).unwrap().id).unwrap();
    assert_eq!((finished.state, finished.result.as_deref()), (TaskState::Finished, Some("finished on backup")));
    assert_eq!((finished.first_given_to, finished.assignee), (task.assignee, Some(backup.id)));
    let next = board.reread(next.id).unwrap();
    assert_eq!(
        (next.state, next.assignee, next.continue_from_task_id),
        (TaskState::Queued, Some(backup.id), Some(task.id))
    );
    assert_eq!(ledger.refusal(run.member_id, Some(task.id)).unwrap(), None);
}

#[test]
fn qm04_cancel_discards_the_joined_stage_and_reservation_but_preserves_the_stop() {
    let (board, project, lead) = tiered(&[
        ("w1", MemberRole::Worker, Tier::Standard, "pi"),
        ("w2", MemberRole::Worker, Tier::Standard, "pi"),
        ("w3", MemberRole::Worker, Tier::Standard, "pi"),
    ]);
    let task = board.task_new_given(&lead, &project, "Build", "", "w1").unwrap();
    let other = board.task_new_given(&lead, &project, "Other", "", "w3").unwrap();
    let ledger = board.ledger();
    let target = ledger.member_by_name(project.id, "w2").unwrap().unwrap();
    let (run, stage) = stage_held_move(&board, &task, target.id, &lead);
    let receipt = || ledger.operation_receipt_get("lead", "move").unwrap();
    assert_eq!(receipt().unwrap().pending_stage, Some(stage));
    let held = ledger.task_refusal(task.id).unwrap().unwrap();
    let unrelated = cf_ledger::Refusal { member_id: other.assignee.unwrap(), task_id: Some(other.id), ..held.clone() };
    ledger.refusal_record(&unrelated).unwrap();
    let protection = ledger.stop_protection(&run).unwrap().unwrap();
    assert_eq!(protection.proven_at_ms, None);

    let cancel = || board.task_cancel(&lead, &project, task.id, Some("obsolete"));
    // A caller rolling back the cancellation must get the same pending operation back.
    let rollback = ledger.atomic::<(), BoardError>(|| {
        cancel()?;
        Err(BoardError::Refused("rollback".into()))
    });
    assert!(matches!(rollback, Err(BoardError::Refused(reason)) if reason == "rollback"));
    assert_eq!(board.reread(task.id).unwrap().state, task.state);
    assert_eq!(ledger.pending_handoff_get(task.id).unwrap().unwrap().stage_id, stage);
    assert_eq!(receipt().unwrap().pending_stage, Some(stage));
    assert_eq!(ledger.task_refusal(task.id).unwrap(), Some(held));

    let (cancelled, children) = cancel().unwrap();
    assert!(children.is_empty());
    assert_eq!((cancelled.state, cancelled.result.as_deref()), (TaskState::Cancelled, Some("Cancelled: obsolete")));
    assert_eq!(ledger.stop_protection(&run).unwrap(), Some(protection));
    assert_eq!(board.reread(other.id).unwrap().state, TaskState::Queued);
    assert_eq!(ledger.task_refusal(other.id).unwrap(), Some(unrelated));
    assert!(ledger.pending_handoff_get(task.id).unwrap().is_none());
    assert!(receipt().is_none());
    assert_eq!(ledger.task_refusal(task.id).unwrap(), None);
}

/// QM-05 after the board's own move: T-9 was moved by the board from w1 to its backup (the
/// automatic path, unchanged: the backup's brief says where it comes from), then held there as
/// already moved. Its backup, as its holder, stays refused; naming w1, a primary other than the
/// member holding it, is the lead's choice, not a return by the board. w1 is given it with the
/// re-brief from @w1-backup; w1-backup's fact is `moved` to w1 by the lead, and w1's earlier
/// origin ends, so the task shows this move, and one fact. w1 reports it done and is sent it
/// back, then is held in turn and the task moved on to w2: again only the latest origin is left,
/// and w1's backup is still refused. w2's brief has the task once, w1's decision and the note
/// written to it once each, the note that sent it back, and no earlier brief within it: w1's
/// second brief was the move's re-brief, not a note that sent it back.
#[test]
fn qm05_a_task_moved_on_again_from_a_backup_shows_only_its_latest_origin() {
    use cf_ledger::{HandoffRequest, HandoffRun, HeldWhy, Refusal, RefusalCoverage, RefusalKind, StopRun};
    let (board, project, lead) =
        tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi"), ("w2", MemberRole::Worker, Tier::Standard, "pi")]);
    let ledger = board.ledger();
    let backup = board.member_backup(&Caller::Person, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let id = |name: &str| ledger.member_by_name(project.id, name).unwrap().unwrap().id;
    let (w1, w2) = (id("w1"), id("w2"));
    let by = Party::Member(member_of(&lead).id);
    let task = board.task_new_given(&lead, &project, "Build", "Write it.", "w1").unwrap();
    let in_w1 = board.caller(Some("p-w1")).unwrap();
    board.inbox(&in_w1, &project).unwrap();
    let asked = board.ask(&in_w1, Some(task.id), "Which file?").unwrap();
    board.answer(&lead, &project, asked.id, "a.txt").unwrap();
    board.inbox(&in_w1, &project).unwrap();
    board.say_about(&lead, &project, "w1", "Use tabs.", Some(task.id)).unwrap();
    let run = |member: i64, pane: &str| StopRun {
        member_id: member,
        task_id: Some(task.id),
        pane_id: pane.into(),
        run_gen: 1,
        host_open: ledger.host_open(),
    };
    let fact = |member: i64, coverage: RefusalCoverage, to: Option<i64>, stage: Option<i64>| Refusal {
        member_id: member,
        task_id: Some(task.id),
        kind: RefusalKind::Usage,
        heading: "Usage limit reached".into(),
        at_ms: 1_000,
        provider_reset_ms: None,
        coverage,
        to_member_id: to,
        told: false,
        stage_id: stage,
    };
    // The board's own move to the backup: its stage begins the stop, which is proven.
    let first = run(w1, "p1");
    let request = HandoffRequest {
        task_id: task.id,
        from_member: w1,
        to_member: backup.id,
        why: "usage limit",
        asked_by: Party::Board,
        run: HandoffRun::Begin(&first),
        reservation: None,
    };
    let stage = ledger.pending_handoff_stage(request, None, None, 1_000).unwrap();
    ledger.refusal_record(&fact(w1, RefusalCoverage::Moving, Some(backup.id), Some(stage))).unwrap();
    assert!(ledger.record_stop_proof(&first, 1_000).unwrap());
    assert_eq!(board.move_refused_task(task.id, stage).unwrap().map(|b| b.id), Some(backup.id));
    let briefs = |to: i64| -> Vec<String> {
        let all = ledger.messages_of(project.id).unwrap();
        all.into_iter()
            .filter(|m| m.task_id == Some(task.id) && m.kind == MessageKind::Task && m.to == Party::Member(to))
            .map(|m| m.body)
            .collect()
    };
    assert!(briefs(backup.id)[0].starts_with("Moved to you from @w1 — same task, same coordinator."));
    board.inbox(&board.caller(Some("p-b1")).unwrap(), &project).unwrap();
    ledger.refusal_record(&fact(backup.id, RefusalCoverage::Held(HeldWhy::AlreadyMoved), None, None)).unwrap();
    let on_backup = run(backup.id, "p2");
    ledger.protect_stop(&on_backup).unwrap();
    assert!(ledger.record_stop_proof(&on_backup, 1_000).unwrap());

    let label = task_label(task.id);
    let Err(BoardError::Refused(why)) = board.may_assign_held(&lead, &project, task.id, &backup.name) else {
        panic!("its holder was named")
    };
    assert_eq!(why, format!("Use Try again to resume {label} on @w1-backup"));
    let stage = |from: &StopRun, to: i64| {
        let request = HandoffRequest {
            task_id: task.id,
            from_member: from.member_id,
            to_member: to,
            why: "usage limit",
            asked_by: by,
            run: HandoffRun::Join(from),
            reservation: None,
        };
        ledger.pending_handoff_stage(request, None, None, 1_000).unwrap()
    };
    let to_w1 = stage(&on_backup, w1);
    let (moved, _) = board.move_held_task(&lead, &project, &on_backup, w1, to_w1, None).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Queued, Some(w1)));
    let given = briefs(w1);
    assert_eq!(given.len(), 2, "its first brief, and the re-brief: {given:?}");
    assert!(
        given[1].starts_with(&format!("Moved to you from @w1-backup — same task, same coordinator.\n\n{label}: Build"))
    );
    let origin = ledger.refusal(backup.id, Some(task.id)).unwrap().unwrap();
    assert_eq!((origin.coverage, origin.to_member_id), (RefusalCoverage::Moved(by), Some(w1)));
    assert_eq!(ledger.refusal(w1, Some(task.id)).unwrap(), None, "w1's earlier origin ended");
    assert_eq!(ledger.task_refusal(task.id).unwrap(), Some(origin));
    assert!(ledger.member_refusals(w1).unwrap().is_empty());

    // Done, and sent back to w1; then held on w1 in turn, its backup still refused, and moved on
    // to w2.
    board.inbox(&in_w1, &project).unwrap();
    board.task_finish(&in_w1, Some(task.id), "wrote it").unwrap();
    board.rework(&lead, &project, task.id, "Lowercase.").unwrap();
    board.inbox(&in_w1, &project).unwrap();
    assert_eq!(briefs(w1).len(), 3, "its first brief, the re-brief, and the note that sent it back");
    ledger.refusal_record(&fact(w1, RefusalCoverage::Held(HeldWhy::AlreadyMoved), None, None)).unwrap();
    let on_w1 = run(w1, "p3");
    ledger.protect_stop(&on_w1).unwrap();
    assert!(ledger.record_stop_proof(&on_w1, 1_000).unwrap());
    let Err(BoardError::Refused(why)) = board.may_assign_held(&lead, &project, task.id, &backup.name) else {
        panic!("w1's backup was named")
    };
    assert!(why.contains("use Move to backup"), "{why}");
    let to_w2 = stage(&on_w1, w2);
    let (moved, _) = board.move_held_task(&lead, &project, &on_w1, w2, to_w2, None).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Queued, Some(w2)));
    let mut brief = format!("Moved to you from @w1 — same task, same coordinator.\n\n{label}: Build\n\nWrite it.");
    brief.push_str("\n\nSince it was given to @w1, it was told, the latest last:\n- @lead1 wrote: Use tabs.");
    brief.push_str(&format!("\n- {label} needs more work: Lowercase."));
    brief.push_str("\n\n@w1 began this task and could not go on: look in the project's folder for changes it made, keep what is right, and go on from there.");
    brief.push_str(&format!("\n\n@w1 asked {}: \"Which file?\"; it was answered: a.txt", message_label(asked.id)));
    let given = briefs(w2);
    assert_eq!(given, vec![brief.clone()]);
    for once in [format!("{label}: Build"), "Moved to you from".into(), "Use tabs.".into(), "Which file?".into()] {
        assert_eq!(brief.matches(&once).count(), 1, "{once}");
    }
    let origin = ledger.refusal(w1, Some(task.id)).unwrap().unwrap();
    assert_eq!((origin.coverage, origin.to_member_id), (RefusalCoverage::Moved(by), Some(w2)));
    assert_eq!(ledger.refusal(backup.id, Some(task.id)).unwrap(), None);
    assert_eq!(ledger.task_refusal(task.id).unwrap(), Some(origin));
}

/// The board's move of a task from `run`'s member to its backup, as the host makes it: its stage
/// begins `run`'s stop, the member's fact is `moving`, and the stop's proof is recorded.
fn board_moves_to_backup(board: &Board, run: &cf_ledger::StopRun, backup: i64) {
    let ledger = board.ledger();
    let task_id = run.task_id.unwrap();
    let request = cf_ledger::HandoffRequest {
        task_id,
        from_member: run.member_id,
        to_member: backup,
        why: "usage limit",
        asked_by: Party::Board,
        run: cf_ledger::HandoffRun::Begin(run),
        reservation: None,
    };
    let stage = ledger.pending_handoff_stage(request, None, None, 1_000).unwrap();
    ledger.refusal_record(&qm05_fact(run, cf_ledger::RefusalCoverage::Moving, Some(backup), Some(stage))).unwrap();
    assert!(ledger.record_stop_proof(run, 1_000).unwrap());
    assert_eq!(board.move_refused_task(task_id, stage).unwrap().map(|b| b.id), Some(backup));
}

/// `run`'s member's usage refusal of `run`'s task, as the host records it.
fn qm05_fact(
    run: &cf_ledger::StopRun,
    coverage: cf_ledger::RefusalCoverage,
    to: Option<i64>,
    stage: Option<i64>,
) -> cf_ledger::Refusal {
    cf_ledger::Refusal {
        member_id: run.member_id,
        task_id: run.task_id,
        kind: cf_ledger::RefusalKind::Usage,
        heading: "Usage limit reached".into(),
        at_ms: 1_000,
        provider_reset_ms: None,
        coverage,
        to_member_id: to,
        told: false,
        stage_id: stage,
    }
}

/// The hold of `run`'s task on `run`'s member, its stop proven, and its move to `to` staged by
/// `by`, joined to that stop: what the host has done when it commits the move.
fn qm05_held_and_staged(board: &Board, run: &cf_ledger::StopRun, why: cf_ledger::HeldWhy, to: i64, by: Party) -> i64 {
    qm05_held_and_staged_as(board, run, why, to, by, None)
}

/// As [`qm05_held_and_staged`], the stage's reply reserved under `op` when one came with it.
fn qm05_held_and_staged_as(
    board: &Board,
    run: &cf_ledger::StopRun,
    why: cf_ledger::HeldWhy,
    to: i64,
    by: Party,
    op: Option<&str>,
) -> i64 {
    let ledger = board.ledger();
    ledger.refusal_record(&qm05_fact(run, cf_ledger::RefusalCoverage::Held(why), None, None)).unwrap();
    ledger.protect_stop(run).unwrap();
    assert!(ledger.record_stop_proof(run, 1_000).unwrap());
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
    ledger.pending_handoff_stage(request, None, None, 1_000).unwrap()
}

/// QM-05 over several moves: T-9, given to w1, which asked two questions (one answered and read,
/// one left waiting) and was told to use tabs, is moved by the board to w1's backup, which asks
/// a question of its own and is held there. lead1 moves it by hand to w2, busy: it waits in
/// w2's line, and the answer to w1's waiting question, given then, wakes nobody. lead1 gives it
/// on to w3, free: w3 is given it once, with every decision of w1 and of the backup, once each,
/// and no earlier brief within it; no fact is left. The answer to the backup's question then
/// reaches w3, once, and no member before it.
#[test]
fn qm05_a_task_moved_by_hand_after_its_backup_keeps_every_decision_and_its_questions_reach_its_holder() {
    let (board, project, lead) = tiered(&[
        ("w1", MemberRole::Worker, Tier::Standard, "pi"),
        ("w2", MemberRole::Worker, Tier::Standard, "pi"),
        ("w3", MemberRole::Worker, Tier::Standard, "pi"),
    ]);
    let ledger = board.ledger();
    let backup = board.member_backup(&Caller::Person, &project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let id = |name: &str| ledger.member_by_name(project.id, name).unwrap().unwrap().id;
    let (w1, w2, w3) = (id("w1"), id("w2"), id("w3"));
    let caller = |pass: &str| board.caller(Some(pass)).unwrap();
    let task = board.task_new_given(&lead, &project, "Build", "Write it.", "w1").unwrap();
    board.inbox(&caller("p-w1"), &project).unwrap();
    let q1 = board.ask(&caller("p-w1"), Some(task.id), "Which file?").unwrap();
    board.answer(&lead, &project, q1.id, "a.txt").unwrap();
    board.inbox(&caller("p-w1"), &project).unwrap();
    board.say_about(&lead, &project, "w1", "Use tabs.", Some(task.id)).unwrap();
    let q2 = board.ask(&caller("p-w1"), Some(task.id), "Which folder?").unwrap();
    let run = |member: i64, pane: &str| cf_ledger::StopRun {
        member_id: member,
        task_id: Some(task.id),
        pane_id: pane.into(),
        run_gen: 1,
        host_open: ledger.host_open(),
    };
    board_moves_to_backup(&board, &run(w1, "p1"), backup.id);
    board.inbox(&caller("p-b1"), &project).unwrap();
    let q3 = board.ask(&caller("p-b1"), Some(task.id), "Capitals?").unwrap();
    let busy = board.task_new_given(&lead, &project, "Busy", "", "w2").unwrap();
    assert_eq!(busy.state, TaskState::Queued);
    let by = Party::Member(member_of(&lead).id);
    let on_backup = run(backup.id, "p2");
    let stage = qm05_held_and_staged(&board, &on_backup, cf_ledger::HeldWhy::AlreadyMoved, w2, by);
    let (moved, _) = board.move_held_task(&lead, &project, &on_backup, w2, stage, None).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Lined, Some(w2)));
    let on_task = |member: i64| {
        let unread = ledger.unread_for_member(member).unwrap();
        unread.into_iter().filter(|m| m.task_id == Some(task.id)).map(|m| m.id).collect::<Vec<_>>()
    };

    // w1's waiting question, answered while the task waits in w2's line: for w2, waking nobody.
    let a2 = board.answer(&lead, &project, q2.id, "src/").unwrap();
    assert_eq!((a2.to, a2.read_at_ms.is_some()), (Party::Member(w2), true));
    for member in [w1, backup.id, w2, w3] {
        assert_eq!(on_task(member), Vec::<i64>::new());
    }

    // Given on to w3, free: given at once, every decision once, no earlier brief nested.
    let (lined, member) = board.may_assign(&lead, &project, task.id, "w3").unwrap();
    let onward = board.assigned(&lead, &lined, &member).unwrap();
    assert_eq!((onward.state, onward.assignee), (TaskState::Queued, Some(w3)));
    let briefs = |to: i64| -> Vec<String> {
        let all = ledger.messages_of(project.id).unwrap();
        all.into_iter()
            .filter(|m| m.task_id == Some(task.id) && m.kind == MessageKind::Task && m.to == Party::Member(to))
            .map(|m| m.body)
            .collect()
    };
    let label = task_label(task.id);
    let mut brief =
        format!("Moved to you from @w1-backup — same task, same coordinator.\n\n{label}: Build\n\nWrite it.");
    brief.push_str("\n\nSince it was given to @w1, it was told, the latest last:\n- @lead1 wrote: Use tabs.");
    brief.push_str("\n\n@w1-backup began this task and could not go on: look in the project's folder for changes it made, keep what is right, and go on from there.");
    brief.push_str(&format!("\n\n@w1 asked {}: \"Which file?\"; it was answered: a.txt", message_label(q1.id)));
    brief.push_str(&format!("\n\n@w1 asked {}: \"Which folder?\"; it was answered: src/", message_label(q2.id)));
    brief.push_str(&format!(
        "\n\n@w1-backup asked {}, which waits for its answer: \"Capitals?\". Its answer comes to you.",
        message_label(q3.id)
    ));
    assert_eq!(briefs(w3), vec![brief]);
    assert!(briefs(w2).is_empty());
    assert_eq!(ledger.task_refusal(task.id).unwrap(), None);
    for member in [w1, backup.id, w2, w3] {
        assert_eq!(ledger.refusal(member, Some(task.id)).unwrap(), None);
    }

    // The backup's question, answered now: to w3, once; nobody before it.
    let a3 = board.answer(&lead, &project, q3.id, "No capitals").unwrap();
    assert_eq!((a3.to, a3.read_at_ms), (Party::Member(w3), None));
    assert_eq!(on_task(w3).len(), 2, "its brief and the answer");
    for member in [w1, backup.id, w2] {
        assert_eq!(on_task(member), Vec::<i64>::new());
    }
    for question in [&q2, &q3] {
        assert!(!board.question_waits(&ledger.message(question.id).unwrap().unwrap()).unwrap());
    }
}

/// QM-05, the member named keeps the task: w2 rests under a model hold, its backup free. Work
/// given to w2 by name in the ordinary way still goes to the backup. T-9, held on w1 and moved
/// by lead1 to w2, waits in w2's line through later passes, never given to the backup; once w2
/// rests no more, it is given to w2, once.
#[test]
fn qm05_a_task_moved_by_hand_to_a_resting_worker_waits_for_it_and_never_goes_to_its_backup() {
    let (board, project, lead) =
        tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi"), ("w2", MemberRole::Worker, Tier::Standard, "pi")]);
    let ledger = board.ledger();
    let backup = board.member_backup(&Caller::Person, &project, "w2", None, &runs_on("codex"), "p-b2").unwrap();
    let id = |name: &str| ledger.member_by_name(project.id, name).unwrap().unwrap().id;
    let (w1, w2) = (id("w1"), id("w2"));
    ledger.member_cooldown_set(w2, 1_000_000, "model").unwrap();
    assert!(ledger.member_cooldown_active(w2, 1_000).unwrap().is_some());
    let named = board.task_new_given(&lead, &project, "Named", "", "w2").unwrap();
    assert_eq!((named.state, named.assignee), (TaskState::Queued, Some(backup.id)), "ordinary named routing");
    let b2 = board.caller(Some("p-b2")).unwrap();
    board.inbox(&b2, &project).unwrap();
    board.task_finish(&b2, Some(named.id), "done").unwrap();
    board.accepted(board.may_accept(&lead, &project, named.id).unwrap().id).unwrap();

    let task = board.task_new_given(&lead, &project, "Build", "Write it.", "w1").unwrap();
    board.inbox(&board.caller(Some("p-w1")).unwrap(), &project).unwrap();
    let run = cf_ledger::StopRun {
        member_id: w1,
        task_id: Some(task.id),
        pane_id: "p1".into(),
        run_gen: 1,
        host_open: ledger.host_open(),
    };
    let by = Party::Member(member_of(&lead).id);
    let stage = qm05_held_and_staged(&board, &run, cf_ledger::HeldWhy::NoBackup, w2, by);
    let (moved, _) = board.move_held_task(&lead, &project, &run, w2, stage, None).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Lined, Some(w2)));
    let briefs = |to: i64| -> Vec<String> {
        let all = ledger.messages_of(project.id).unwrap();
        all.into_iter()
            .filter(|m| m.task_id == Some(task.id) && m.kind == MessageKind::Task && m.to == Party::Member(to))
            .map(|m| m.body)
            .collect()
    };
    for _ in 0..2 {
        board.give_next_in_line(w2).unwrap();
        board.give_next_in_line(backup.id).unwrap();
        let now = board.reread(task.id).unwrap();
        assert_eq!((now.state, now.assignee), (TaskState::Lined, Some(w2)), "still w2's, in line");
        assert!(briefs(backup.id).is_empty() && briefs(w2).is_empty());
        assert_eq!(ledger.open_task_of(backup.id).unwrap(), None);
    }

    ledger.member_cooldown_clear(w2).unwrap();
    board.give_next_in_line(w2).unwrap();
    board.give_next_in_line(w2).unwrap();
    let now = board.reread(task.id).unwrap();
    assert_eq!((now.state, now.assignee), (TaskState::Queued, Some(w2)));
    let given = briefs(w2);
    assert_eq!(given.len(), 1, "{given:?}");
    assert!(given[0].starts_with("Moved to you from @w1 — same task, same coordinator."));
    assert!(briefs(backup.id).is_empty());
}

/// `task` held on `run`'s member, its stop proven, and moved by `by` to `to`.
fn qm05_moved_by_hand(board: &Board, project: &Project, by: &Caller, run: &cf_ledger::StopRun, to: i64) -> Task {
    let stage = qm05_held_and_staged(board, run, cf_ledger::HeldWhy::NoBackup, to, Party::Member(member_of(by).id));
    board.move_held_task(by, project, run, to, stage, None).unwrap().0
}

/// What the task view and the board's batch of task views say `task_id` waits for, in that order.
fn qm05_waits_shown(
    board: &Board,
    project: &Project,
    task_id: i64,
) -> (Option<cf_proto::SlotWait>, Option<cf_proto::SlotWait>) {
    let alone = board.task_view(&board.reread(task_id).unwrap()).unwrap().slot_wait;
    let all = board.ledger().tasks(project.id).unwrap();
    let batch = board.task_views(project.id, &all).unwrap();
    (alone, batch.into_iter().find(|view| view.id == task_label(task_id)).unwrap().slot_wait)
}

/// QM-05, what is shown of a task moved by hand to a resting worker (T-920): w2 rests under a
/// model hold. T-9, held on w1 and moved by lead1 to w2, waits for w2 alone, as its line does:
/// both views say so, with w2's own rest's end, while w2's backup is free, and while it rests
/// for less. Work given to w2 by name in the ordinary way still goes to the free backup, shown
/// waiting for nothing; while it holds the slot T-9 waits for it. Once w2 rests no more, T-9 is
/// given to w2, once, and neither view says it waits.
#[test]
fn qm05_a_task_moved_by_hand_to_a_resting_worker_shows_that_workers_own_rest_in_both_views() {
    let (board, project, lead) =
        tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi"), ("w2", MemberRole::Worker, Tier::Standard, "pi")]);
    let ledger = board.ledger();
    let backup = board.member_backup(&Caller::Person, &project, "w2", None, &runs_on("codex"), "p-b2").unwrap();
    let id = |name: &str| ledger.member_by_name(project.id, name).unwrap().unwrap().id;
    let (w1, w2) = (id("w1"), id("w2"));
    board.record_cooldown(w2, 1_000_000, "model").unwrap();
    assert!(ledger.member_cooldown_active(w2, board.now()).unwrap().is_some());
    let task = board.task_new_given(&lead, &project, "Build", "Write it.", "w1").unwrap();
    board.inbox(&board.caller(Some("p-w1")).unwrap(), &project).unwrap();
    let run = cf_ledger::StopRun {
        member_id: w1,
        task_id: Some(task.id),
        pane_id: "p1".into(),
        run_gen: 1,
        host_open: ledger.host_open(),
    };
    let moved = qm05_moved_by_hand(&board, &project, &lead, &run, w2);
    assert_eq!((moved.state, moved.assignee), (TaskState::Lined, Some(w2)));
    let w2_rests = Some(cf_proto::SlotWait::Resting { member: "w2".to_owned(), until_ms: Some(1_000_000) });

    // The backup free.
    let backup_free = qm05_waits_shown(&board, &project, task.id);

    // Work given to w2 by name in the ordinary way: to the free backup, waiting for nothing.
    let named = board.task_new_given(&lead, &project, "Named", "", "w2").unwrap();
    assert_eq!((named.state, named.assignee), (TaskState::Queued, Some(backup.id)), "ordinary named routing");
    let named_shown = qm05_waits_shown(&board, &project, named.id);
    let slot_busy = qm05_waits_shown(&board, &project, task.id);
    let b2 = board.caller(Some("p-b2")).unwrap();
    board.inbox(&b2, &project).unwrap();
    board.task_finish(&b2, Some(named.id), "done").unwrap();
    board.accepted(board.may_accept(&lead, &project, named.id).unwrap().id).unwrap();
    let after_named = board.reread(task.id).unwrap();
    assert_eq!((after_named.state, after_named.assignee), (TaskState::Lined, Some(w2)), "never the backup's");

    // The backup resting for less: its sooner end frees nothing for T-9.
    board.record_cooldown(backup.id, 500_000, "model").unwrap();
    let backup_sooner = qm05_waits_shown(&board, &project, task.id);

    let busy = Some(cf_proto::SlotWait::Busy { member: "w2-backup".to_owned(), holding: vec![task_label(named.id)] });
    assert_eq!(
        [backup_free, named_shown, slot_busy, backup_sooner],
        [(w2_rests.clone(), w2_rests.clone()), (None, None), (busy.clone(), busy), (w2_rests.clone(), w2_rests)],
        "[backup free, ordinary named task, slot busy, backup resting for less]"
    );

    // w2 rests no more: T-9 is w2's, once, and waits for nothing.
    board.clear_cooldown(w2).unwrap();
    board.give_next_in_line(w2).unwrap();
    board.give_next_in_line(backup.id).unwrap();
    let now = board.reread(task.id).unwrap();
    assert_eq!((now.state, now.assignee), (TaskState::Queued, Some(w2)));
    assert_eq!(qm05_waits_shown(&board, &project, task.id), (None, None));
    let briefs = |to: i64| -> Vec<String> {
        let all = ledger.messages_of(project.id).unwrap();
        all.into_iter()
            .filter(|m| m.task_id == Some(task.id) && m.kind == MessageKind::Task && m.to == Party::Member(to))
            .map(|m| m.body)
            .collect()
    };
    let given = briefs(w2);
    assert_eq!(given.len(), 1, "{given:?}");
    assert!(given[0].starts_with("Moved to you from @w1 — same task, same coordinator."));
    assert!(briefs(backup.id).is_empty());
}

/// QM-05, a moved task given on in the ordinary way waits as any task by name does (T-920): T-9,
/// moved by lead1 to w2, resting, is given on to w3, resting too, its backup resting for less.
/// The move ends there: both views say w3's slot frees when the backup's rest ends, and then the
/// backup is given T-9.
#[test]
fn qm05_a_moved_task_given_on_in_the_ordinary_way_shows_the_ordinary_wait_in_both_views() {
    let (board, project, lead) = tiered(&[
        ("w1", MemberRole::Worker, Tier::Standard, "pi"),
        ("w2", MemberRole::Worker, Tier::Standard, "pi"),
        ("w3", MemberRole::Worker, Tier::Standard, "pi"),
    ]);
    let ledger = board.ledger();
    let backup = board.member_backup(&Caller::Person, &project, "w3", None, &runs_on("codex"), "p-b3").unwrap();
    let id = |name: &str| ledger.member_by_name(project.id, name).unwrap().unwrap().id;
    let (w1, w2, w3) = (id("w1"), id("w2"), id("w3"));
    board.record_cooldown(w2, 1_000_000, "model").unwrap();
    board.record_cooldown(w3, 900_000, "model").unwrap();
    board.record_cooldown(backup.id, 400_000, "model").unwrap();
    let task = board.task_new_given(&lead, &project, "Build", "Write it.", "w1").unwrap();
    board.inbox(&board.caller(Some("p-w1")).unwrap(), &project).unwrap();
    let run = cf_ledger::StopRun {
        member_id: w1,
        task_id: Some(task.id),
        pane_id: "p1".into(),
        run_gen: 1,
        host_open: ledger.host_open(),
    };
    let moved = qm05_moved_by_hand(&board, &project, &lead, &run, w2);
    assert_eq!((moved.state, moved.assignee), (TaskState::Lined, Some(w2)));
    let w2_rests = Some(cf_proto::SlotWait::Resting { member: "w2".to_owned(), until_ms: Some(1_000_000) });
    assert_eq!(qm05_waits_shown(&board, &project, task.id), (w2_rests.clone(), w2_rests));

    let (lined, member) = board.may_assign(&lead, &project, task.id, "w3").unwrap();
    let onward = board.assigned(&lead, &lined, &member).unwrap();
    assert_eq!((onward.state, onward.assignee), (TaskState::Lined, Some(w3)));
    assert_eq!(ledger.task_refusal(task.id).unwrap(), None, "the move ended");
    let w3_slot_rests = Some(cf_proto::SlotWait::Resting { member: "w3".to_owned(), until_ms: Some(400_000) });
    assert_eq!(qm05_waits_shown(&board, &project, task.id), (w3_slot_rests.clone(), w3_slot_rests));

    board.clear_cooldown(backup.id).unwrap();
    let now = board.reread(task.id).unwrap();
    assert_eq!((now.state, now.assignee), (TaskState::Queued, Some(backup.id)));
    assert_eq!(qm05_waits_shown(&board, &project, task.id), (None, None));
}

/// QM-05, a member given its task again across a move: w1, told to use tabs, reports T-9 done
/// and is sent it back once (a note that sent it back), then is held. lead1 moves it to w2,
/// busy (it waits in w2's line), and gives it back from there to w1, free: w1's brief comes
/// after the move's record, so it is the move's re-brief, not a second note sending it back.
/// Held on w1 again and moved to w3, w3's brief has the task once, the note to w1 and the one
/// that sent it back once each, in order, and no earlier brief within it.
#[test]
fn qm05_a_task_given_back_to_its_member_across_a_move_is_not_read_as_sent_back() {
    let (board, project, lead) = tiered(&[
        ("w1", MemberRole::Worker, Tier::Standard, "pi"),
        ("w2", MemberRole::Worker, Tier::Standard, "pi"),
        ("w3", MemberRole::Worker, Tier::Standard, "pi"),
    ]);
    let ledger = board.ledger();
    let id = |name: &str| ledger.member_by_name(project.id, name).unwrap().unwrap().id;
    let (w1, w2, w3) = (id("w1"), id("w2"), id("w3"));
    let by = Party::Member(member_of(&lead).id);
    let in_w1 = board.caller(Some("p-w1")).unwrap();
    let task = board.task_new_given(&lead, &project, "Build", "Write it.", "w1").unwrap();
    board.inbox(&in_w1, &project).unwrap();
    board.say_about(&lead, &project, "w1", "Use tabs.", Some(task.id)).unwrap();
    board.inbox(&in_w1, &project).unwrap();
    board.task_finish(&in_w1, Some(task.id), "wrote it").unwrap();
    board.rework(&lead, &project, task.id, "Lowercase.").unwrap();
    board.inbox(&in_w1, &project).unwrap();
    let busy = board.task_new_given(&lead, &project, "Busy", "", "w2").unwrap();
    assert_eq!(busy.state, TaskState::Queued);
    let run = |pane: &str| cf_ledger::StopRun {
        member_id: w1,
        task_id: Some(task.id),
        pane_id: pane.into(),
        run_gen: 1,
        host_open: ledger.host_open(),
    };
    let first = run("p1");
    let stage = qm05_held_and_staged(&board, &first, cf_ledger::HeldWhy::NoBackup, w2, by);
    let (moved, _) = board.move_held_task(&lead, &project, &first, w2, stage, None).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Lined, Some(w2)));
    let (lined, member) = board.may_assign(&lead, &project, task.id, "w1").unwrap();
    let back = board.assigned(&lead, &lined, &member).unwrap();
    assert_eq!((back.state, back.assignee), (TaskState::Queued, Some(w1)));
    let briefs = |to: i64| -> Vec<String> {
        let all = ledger.messages_of(project.id).unwrap();
        all.into_iter()
            .filter(|m| m.task_id == Some(task.id) && m.kind == MessageKind::Task && m.to == Party::Member(to))
            .map(|m| m.body)
            .collect()
    };
    assert_eq!(briefs(w1).len(), 3, "its brief, the note that sent it back, and the move's re-brief");

    board.inbox(&in_w1, &project).unwrap();
    let second = run("p2");
    let stage = qm05_held_and_staged(&board, &second, cf_ledger::HeldWhy::NoBackup, w3, by);
    let (moved, _) = board.move_held_task(&lead, &project, &second, w3, stage, None).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Queued, Some(w3)));
    let label = task_label(task.id);
    let mut brief = format!("Moved to you from @w1 — same task, same coordinator.\n\n{label}: Build\n\nWrite it.");
    brief.push_str("\n\nSince it was given to @w1, it was told, the latest last:\n- @lead1 wrote: Use tabs.");
    brief.push_str(&format!("\n- {label} needs more work: Lowercase."));
    brief.push_str("\n\n@w1 began this task and could not go on: look in the project's folder for changes it made, keep what is right, and go on from there.");
    assert_eq!(briefs(w3), vec![brief.clone()]);
    for once in [format!("{label}: Build"), "Moved to you from".into(), "Use tabs.".into(), "Lowercase.".into()] {
        assert_eq!(brief.matches(&once).count(), 1, "{once}");
    }
    assert!(briefs(w2).is_empty());
}

/// QM-05's return to the primary (T-921): T-9, given to w1 and read, moved by the board to w1's
/// backup, which reads it. Returns the backup, T-9 as the backup holds it, and its run there,
/// where it is held next. The board's move is as the host makes it, but for the rest the host
/// gives w1 with it: whether w1 rests, and for what, is each test's own.
fn qm05_on_the_backup(board: &Board, project: &Project, lead: &Caller) -> (Member, Task, cf_ledger::StopRun) {
    let ledger = board.ledger();
    let backup = board.member_backup(&Caller::Person, project, "w1", None, &runs_on("codex"), "p-b1").unwrap();
    let w1 = ledger.member_by_name(project.id, "w1").unwrap().unwrap().id;
    let task = board.task_new_given(lead, project, "Build", "Write it.", "w1").unwrap();
    board.inbox(&board.caller(Some("p-w1")).unwrap(), project).unwrap();
    let run = |member: i64, pane: &str| cf_ledger::StopRun {
        member_id: member,
        task_id: Some(task.id),
        pane_id: pane.into(),
        run_gen: 1,
        host_open: ledger.host_open(),
    };
    board_moves_to_backup(board, &run(w1, "p1"), backup.id);
    board.inbox(&board.caller(Some("p-b1")).unwrap(), project).unwrap();
    let task = board.reread(task.id).unwrap();
    assert_eq!((task.state, task.assignee), (TaskState::Working, Some(backup.id)));
    let on_backup = run(backup.id, "p2");
    (backup, task, on_backup)
}

/// How many task messages about `task` were written to `to`: each time it was given.
fn qm05_given(board: &Board, project: &Project, task: i64, to: i64) -> usize {
    let all = board.ledger().messages_of(project.id).unwrap();
    all.iter().filter(|m| m.task_id == Some(task) && m.kind == MessageKind::Task && m.to == Party::Member(to)).count()
}

/// QM-05, a task moved back by hand to its resting primary frees its slot at once (T-921): T-9,
/// moved by the board from w1 to its backup, is held there, and a task given to w1 by name, then
/// one routed to w1's slot, wait behind it. w1 rests under a model hold when lead1 moves T-9
/// back to it: T-9 waits for w1 alone, and the slot's next task goes in the same change, in
/// FIFO order, once: the one given to w1 by name, to the free backup, as any is while w1 rests.
/// The routed one keeps waiting, and T-9 is never given back to the backup. The reply is the
/// task as recorded, waiting behind that work. A try its caller's own change undoes writes
/// nothing; the same request again and later passes change nothing; no stop begins.
#[test]
fn qm05_a_task_moved_back_to_its_resting_primary_gives_the_slots_next_task_at_once() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let ledger = board.ledger();
    let w1 = ledger.member_by_name(project.id, "w1").unwrap().unwrap().id;
    let (backup, task, on_backup) = qm05_on_the_backup(&board, &project, &lead);
    let next = board.task_new_given(&lead, &project, "Next", "", "w1").unwrap();
    let after = board.task_new_routed(&lead, &project, "After", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!(
        [(next.state, next.assignee), (after.state, after.assignee)],
        [(TaskState::Lined, Some(w1)), (TaskState::Lined, None)]
    );
    board.record_cooldown(w1, 1_000_000, "model").unwrap();
    assert!(ledger.member_cooldown_active(w1, board.now()).unwrap().is_some());
    let by = Party::Member(member_of(&lead).id);
    let stage = qm05_held_and_staged_as(&board, &on_backup, cf_ledger::HeldWhy::AlreadyMoved, w1, by, Some("X"));
    let stop = ledger.latest_stop(backup.id, Some(task.id)).unwrap();
    let reply = |task: &Task| -> Result<String, BoardError> { Ok(format!("{:?}", board.task_view(task)?)) };
    let state = || {
        (
            ledger.tasks(project.id).unwrap(),
            ledger.messages_of(project.id).unwrap(),
            [w1, backup.id].map(|member| ledger.member_refusals(member).unwrap()),
            ledger.pending_handoff_get(task.id).unwrap(),
            ledger.operation_receipt_get("caller", "X").unwrap(),
        )
    };
    let before = state();
    let undone = ledger.atomic::<(), BoardError>(|| {
        board.move_held_task(&lead, &project, &on_backup, w1, stage, Some(&reply))?;
        Err(BoardError::Refused("undone".into()))
    });
    assert!(matches!(undone, Err(BoardError::Refused(why)) if why == "undone"));
    assert_eq!(state(), before, "a try its caller's own change undoes writes nothing");

    let (moved, said) = board.move_held_task(&lead, &project, &on_backup, w1, stage, Some(&reply)).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Lined, Some(w1)));
    let next = board.reread(next.id).unwrap();
    let after = board.reread(after.id).unwrap();
    assert_eq!(
        [(next.state, next.assignee), (after.state, after.assignee)],
        [(TaskState::Queued, Some(backup.id)), (TaskState::Lined, None)],
        "the slot's next task, in FIFO order, to the free backup while w1 rests; the routed one waits"
    );
    let fact = ledger.task_refusal(task.id).unwrap().unwrap();
    assert_eq!(
        (fact.member_id, fact.coverage, fact.to_member_id),
        (backup.id, cf_ledger::RefusalCoverage::Moved(by), Some(w1))
    );
    let view = board.task_view(&moved).unwrap();
    let busy = cf_proto::SlotWait::Busy { member: "w1-backup".to_owned(), holding: vec![task_label(next.id)] };
    assert_eq!(view.slot_wait, Some(busy));
    assert_eq!(said, Some(format!("{view:?}")), "the reply is the task as recorded");
    assert_eq!(ledger.operation_receipt_get("caller", "X").unwrap().unwrap().reply_json, said.unwrap());
    let given = |task: i64, to: i64| qm05_given(&board, &project, task, to);
    assert_eq!(
        [given(next.id, backup.id), given(next.id, w1), given(task.id, backup.id), given(task.id, w1)],
        [1, 0, 1, 1],
        "[the next task to the backup, to w1; T-9 to the backup (the board's move), to w1 (its first)]"
    );
    assert_eq!(ledger.latest_stop(backup.id, Some(next.id)).unwrap(), None, "no stop begins");
    assert_eq!(ledger.latest_stop(backup.id, Some(task.id)).unwrap(), stop);

    let committed = state();
    let again = board.move_held_task(&lead, &project, &on_backup, w1, stage, Some(&reply));
    assert!(matches!(again, Err(BoardError::Refused(_))), "{again:?}");
    for member in [w1, backup.id] {
        board.give_next_in_line(member).unwrap();
    }
    assert_eq!(state(), committed, "the same request again, and later passes, change nothing");
}

/// QM-05, a task moved back by hand to its primary while it needs unfinished work (T-921): T-9,
/// moved by the board from w1 to its backup, is given a need by lead1 there, and held. A task
/// given to w1 by name waits behind it. w1 rests no more when lead1 moves T-9 back to it: T-9
/// waits in w1's line for its need, and the task given to w1 by name goes to w1 in the same
/// change, once. Once both are accepted, T-9 is given to w1, once, with the move's re-brief
/// from the backup, the member that last held it.
#[test]
fn qm05_a_task_moved_back_to_its_primary_needing_unfinished_work_gives_the_slots_next_task_at_once() {
    let (board, project, lead) =
        tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi"), ("w2", MemberRole::Worker, Tier::Standard, "pi")]);
    let ledger = board.ledger();
    let w1 = ledger.member_by_name(project.id, "w1").unwrap().unwrap().id;
    let (backup, task, on_backup) = qm05_on_the_backup(&board, &project, &lead);
    let need = board.task_new(&lead, &project, "Need", "").unwrap();
    board.task_add_dependencies(&lead, &project, task.id, &[need.id]).unwrap();
    let next = board.task_new_given(&lead, &project, "Next", "", "w1").unwrap();
    assert_eq!((next.state, next.assignee), (TaskState::Lined, Some(w1)));
    assert!(ledger.member_cooldown_active(w1, board.now()).unwrap().is_none());
    let by = Party::Member(member_of(&lead).id);
    let stage = qm05_held_and_staged_as(&board, &on_backup, cf_ledger::HeldWhy::AlreadyMoved, w1, by, Some("X"));
    let reply = |task: &Task| -> Result<String, BoardError> { Ok(format!("{:?}", board.task_view(task)?)) };

    let (moved, said) = board.move_held_task(&lead, &project, &on_backup, w1, stage, Some(&reply)).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Lined, Some(w1)));
    assert_eq!(ledger.task_dependencies_unfinished(task.id).unwrap(), vec![need.id], "its need stays");
    let next = board.reread(next.id).unwrap();
    assert_eq!((next.state, next.assignee), (TaskState::Queued, Some(w1)), "given in the same change");
    let view = board.task_view(&moved).unwrap();
    assert_eq!((view.slot_wait.clone(), view.needs.clone()), (None, Some(vec![task_label(need.id)])));
    assert_eq!(said, Some(format!("{view:?}")), "the reply is the task as recorded");
    let given = |task: i64, to: i64| qm05_given(&board, &project, task, to);
    assert_eq!([given(next.id, w1), given(next.id, backup.id), given(task.id, w1)], [1, 0, 1]);
    assert_eq!(ledger.open_task_of(backup.id).unwrap(), None);

    // Its need and the next task accepted: T-9 is w1's, once, with the move's re-brief.
    let in_w1 = board.caller(Some("p-w1")).unwrap();
    board.inbox(&in_w1, &project).unwrap();
    board.task_finish(&in_w1, Some(next.id), "done").unwrap();
    board.accepted(board.may_accept(&lead, &project, next.id).unwrap().id).unwrap();
    assert_eq!(board.reread(task.id).unwrap().state, TaskState::Lined, "its need is not finished");
    let (need, member) = board.may_assign(&lead, &project, need.id, "w2").unwrap();
    board.assigned(&lead, &need, &member).unwrap();
    let in_w2 = board.caller(Some("p-w2")).unwrap();
    board.inbox(&in_w2, &project).unwrap();
    board.task_finish(&in_w2, Some(need.id), "done").unwrap();
    board.accepted(board.may_accept(&lead, &project, need.id).unwrap().id).unwrap();
    for member in [w1, backup.id] {
        board.give_next_in_line(member).unwrap();
    }
    let now = board.reread(task.id).unwrap();
    assert_eq!((now.state, now.assignee), (TaskState::Queued, Some(w1)));
    assert_eq!([given(task.id, w1), given(task.id, backup.id)], [2, 1]);
    assert_eq!(
        board.given_body(&now).unwrap().split("\n\n").next(),
        Some("Moved to you from @w1-backup — same task, same coordinator.")
    );
}

/// QM-05, the control of T-921's dispatch: T-9, moved by the board from w1 to its backup and held
/// there, is moved back by lead1 to w1, resting, while the only task waiting for that slot is
/// one given to w1 by name that needs unfinished work. Nothing goes: not that task, and not T-9
/// back to the free backup, in that change or in later passes. The reply says T-9 waits for
/// w1's rest. Once w1 rests no more, T-9 is given to w1, once, with the move's re-brief from
/// the backup.
#[test]
fn qm05_a_task_moved_back_to_its_resting_primary_is_never_given_back_to_its_backup() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let ledger = board.ledger();
    let w1 = ledger.member_by_name(project.id, "w1").unwrap().unwrap().id;
    let (backup, task, on_backup) = qm05_on_the_backup(&board, &project, &lead);
    let need = board.task_new(&lead, &project, "Need", "").unwrap();
    let blocked = board.task_new_given_as(&lead, &project, "Blocked", "", "w1", None, &[need.id], None).unwrap();
    assert_eq!((blocked.state, blocked.assignee), (TaskState::Lined, Some(w1)));
    board.record_cooldown(w1, 1_000_000, "model").unwrap();
    let by = Party::Member(member_of(&lead).id);
    let stage = qm05_held_and_staged_as(&board, &on_backup, cf_ledger::HeldWhy::AlreadyMoved, w1, by, Some("X"));
    let reply = |task: &Task| -> Result<String, BoardError> { Ok(format!("{:?}", board.task_view(task)?)) };

    let (moved, said) = board.move_held_task(&lead, &project, &on_backup, w1, stage, Some(&reply)).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Lined, Some(w1)));
    let view = board.task_view(&moved).unwrap();
    let rests = cf_proto::SlotWait::Resting { member: "w1".to_owned(), until_ms: Some(1_000_000) };
    assert_eq!(view.slot_wait, Some(rests));
    assert_eq!(said, Some(format!("{view:?}")), "the reply is the task as recorded");
    let state = || (ledger.tasks(project.id).unwrap(), ledger.messages_of(project.id).unwrap());
    let committed = state();
    for member in [w1, backup.id] {
        board.give_next_in_line(member).unwrap();
    }
    assert_eq!(state(), committed, "later passes give nothing");
    assert_eq!(ledger.open_task_of(backup.id).unwrap(), None);
    let given = |task: i64, to: i64| qm05_given(&board, &project, task, to);
    assert_eq!(
        [given(task.id, backup.id), given(blocked.id, backup.id), given(blocked.id, w1)],
        [1, 0, 0],
        "[T-9 to the backup (the board's move only), the blocked task to the backup, to w1]"
    );

    board.clear_cooldown(w1).unwrap();
    let now = board.reread(task.id).unwrap();
    assert_eq!((now.state, now.assignee), (TaskState::Queued, Some(w1)));
    assert_eq!([given(task.id, w1), given(task.id, backup.id)], [2, 1]);
    assert_eq!(
        board.given_body(&now).unwrap().split("\n\n").next(),
        Some("Moved to you from @w1-backup — same task, same coordinator.")
    );
    assert_eq!(board.reread(blocked.id).unwrap().state, TaskState::Lined);
}

/// QM-05, the control of T-921's dispatch when the move gives at once: T-9, moved by the board
/// from w1 to its backup and held there, is moved back by lead1 to w1, free, while a task given
/// to w1 by name waits behind it. T-9 is given to w1 at once, as before, and holds the slot:
/// the waiting task keeps waiting, given to nobody, and the reply says T-9 waits for nothing.
#[test]
fn qm05_a_task_moved_back_to_its_free_primary_is_given_at_once_and_its_slot_stays_busy() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let ledger = board.ledger();
    let w1 = ledger.member_by_name(project.id, "w1").unwrap().unwrap().id;
    let (backup, task, on_backup) = qm05_on_the_backup(&board, &project, &lead);
    let next = board.task_new_given(&lead, &project, "Next", "", "w1").unwrap();
    assert_eq!((next.state, next.assignee), (TaskState::Lined, Some(w1)));
    let by = Party::Member(member_of(&lead).id);
    let stage = qm05_held_and_staged_as(&board, &on_backup, cf_ledger::HeldWhy::AlreadyMoved, w1, by, Some("X"));
    let reply = |task: &Task| -> Result<String, BoardError> { Ok(format!("{:?}", board.task_view(task)?)) };

    let (moved, said) = board.move_held_task(&lead, &project, &on_backup, w1, stage, Some(&reply)).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Queued, Some(w1)));
    let view = board.task_view(&moved).unwrap();
    assert_eq!(view.slot_wait, None);
    assert_eq!(said, Some(format!("{view:?}")), "the reply is the task as recorded");
    let next = board.reread(next.id).unwrap();
    assert_eq!((next.state, next.assignee), (TaskState::Lined, Some(w1)), "the slot is T-9's");
    let given = |task: i64, to: i64| qm05_given(&board, &project, task, to);
    assert_eq!([given(task.id, w1), given(next.id, w1), given(next.id, backup.id)], [2, 0, 0]);
    let open = ledger.open_tasks_of(w1).unwrap();
    assert_eq!(
        (open.iter().map(|t| t.id).collect::<Vec<_>>(), ledger.open_task_of(backup.id).unwrap()),
        (vec![task.id], None)
    );
}

/// QM-05, a task given back from the line to the very member it was moved from (T-921): w1,
/// which asked a question (answered) and was told to use tabs, reports T-9 done and is sent it
/// back, then is held. lead1 moves it to w2, busy, and gives it back from w2's line to w1, free.
/// w1 is not told it is moved to it from itself, nor of itself as another member that began it:
/// it is given it back, the same task and coordinator, with all it was told and asked, once
/// each. The line gives the same brief, and the task's history is kept as it was written.
#[test]
fn qm05_a_task_given_back_from_the_line_to_the_member_it_was_moved_from_is_told_it_is_given_back() {
    let (board, project, lead) =
        tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi"), ("w2", MemberRole::Worker, Tier::Standard, "pi")]);
    let ledger = board.ledger();
    let id = |name: &str| ledger.member_by_name(project.id, name).unwrap().unwrap().id;
    let (w1, w2) = (id("w1"), id("w2"));
    let by = Party::Member(member_of(&lead).id);
    let in_w1 = board.caller(Some("p-w1")).unwrap();
    let task = board.task_new_given(&lead, &project, "Build", "Write it.", "w1").unwrap();
    board.inbox(&in_w1, &project).unwrap();
    let asked = board.ask(&in_w1, Some(task.id), "Which file?").unwrap();
    board.answer(&lead, &project, asked.id, "a.txt").unwrap();
    board.inbox(&in_w1, &project).unwrap();
    board.say_about(&lead, &project, "w1", "Use tabs.", Some(task.id)).unwrap();
    board.inbox(&in_w1, &project).unwrap();
    board.task_finish(&in_w1, Some(task.id), "wrote it").unwrap();
    board.rework(&lead, &project, task.id, "Lowercase.").unwrap();
    board.inbox(&in_w1, &project).unwrap();
    let busy = board.task_new_given(&lead, &project, "Busy", "", "w2").unwrap();
    assert_eq!(busy.state, TaskState::Queued);
    let run = cf_ledger::StopRun {
        member_id: w1,
        task_id: Some(task.id),
        pane_id: "p1".into(),
        run_gen: 1,
        host_open: ledger.host_open(),
    };
    let stage = qm05_held_and_staged(&board, &run, cf_ledger::HeldWhy::NoBackup, w2, by);
    let (moved, _) = board.move_held_task(&lead, &project, &run, w2, stage, None).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Lined, Some(w2)));
    let written = || -> Vec<(i64, Party, Party, MessageKind, String)> {
        let all = ledger.messages_of(project.id).unwrap();
        all.into_iter().map(|m| (m.id, m.from, m.to, m.kind, m.body)).collect()
    };
    let history = written();

    let (lined, member) = board.may_assign(&lead, &project, task.id, "w1").unwrap();
    let back = board.assigned(&lead, &lined, &member).unwrap();
    assert_eq!((back.state, back.assignee), (TaskState::Queued, Some(w1)));
    let briefs = |to: i64| -> Vec<String> {
        let all = ledger.messages_of(project.id).unwrap();
        all.into_iter()
            .filter(|m| m.task_id == Some(task.id) && m.kind == MessageKind::Task && m.to == Party::Member(to))
            .map(|m| m.body)
            .collect()
    };
    let label = task_label(task.id);
    let mut brief = format!("Given back to you — same task, same coordinator.\n\n{label}: Build\n\nWrite it.");
    brief.push_str("\n\nSince it was given to @w1, it was told, the latest last:\n- @lead1 wrote: Use tabs.");
    brief.push_str(&format!("\n- {label} needs more work: Lowercase."));
    brief.push_str("\n\nYou began this task and could not go on: look in the project's folder for changes you made, keep what is right, and go on from there.");
    brief.push_str(&format!("\n\n@w1 asked {}: \"Which file?\"; it was answered: a.txt", message_label(asked.id)));
    let given = briefs(w1);
    assert_eq!(given.len(), 3, "its brief, the note that sent it back, and the move's re-brief: {given:?}");
    assert_eq!(given[2], brief);
    for once in [
        format!("{label}: Build"),
        "same task, same coordinator.".into(),
        "Use tabs.".into(),
        "Lowercase.".into(),
        "Which file?".into(),
    ] {
        assert_eq!(brief.matches(&once).count(), 1, "{once}");
    }
    assert_eq!(board.given_body(&back).unwrap(), brief, "the line gives the same brief");
    assert!(briefs(w2).is_empty());
    assert_eq!(written()[..history.len()], history[..], "the task's history is kept as it was written");
}
