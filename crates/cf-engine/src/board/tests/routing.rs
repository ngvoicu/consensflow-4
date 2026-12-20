//! Routing by role and tier: slots, their lines, and first-in first-out dispatch.

use super::*;

#[test]
fn a_task_for_a_busy_slot_lines_up_in_fifo_order_and_dispatches_on_accept() {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let project = started(&board, "/work/line", None, "p-chief");
    for (name, role, tier) in [
        ("lead1", MemberRole::Lead, None),
        ("lead2", MemberRole::Lead, None),
        ("w1", MemberRole::Worker, None),
        ("w2", MemberRole::Worker, Some(Tier::Complex)),
    ] {
        board.member_add_tiered(&you, &project, name, role, tier, "pi", None, &[], &format!("p-{name}")).unwrap();
    }
    let who = |name: &str| board.caller(Some(&format!("p-{name}"))).unwrap();
    let (chief, l1, l2, w1) = (who("chief"), who("lead1"), who("lead2"), who("w1"));
    give_feature(&board, &chief, &project, &l1, "One", "");
    give_feature(&board, &chief, &project, &l2, "Two", "");
    let first = board.task_new_given(&l1, &project, "one.txt", "Write one.", "w1").unwrap();
    // w1's slot is busy: lead2's tasks wait in FIFO line (`A2-01`).
    let second = board.task_new_given(&l2, &project, "two.txt", "Write two.", "w1").unwrap();
    let third = board.task_new_given(&l2, &project, "three.txt", "Write three.", "w1").unwrap();
    assert_eq!((first.state, second.state, third.state), (TaskState::Queued, TaskState::Lined, TaskState::Lined));
    let w1_id = member_of(&w1).id;
    let held: Vec<i64> = board.ledger().open_tasks_of(w1_id).unwrap().iter().map(|t| t.id).collect();
    assert_eq!(held, [first.id]);
    // The same task from the same lead again (a call made twice) makes nothing new.
    let Err(BoardError::Refused(why)) = board.task_new_given(&l2, &project, "three.txt", "Write three.", "w1") else {
        panic!("the same task twice")
    };
    assert!(why.contains("T-5 is this task, from you") && why.contains("waits in line for w1"), "{why}");
    // lead2 has lined tasks out: it is not asked whether its feature is finished.
    assert!(!board.turn_end_counts(member_of(&l2).id, None).unwrap());

    // w1 reports the first, lead1 accepts it: ONLY the second dispatches, while third stays lined.
    board.inbox(&w1, &project).unwrap();
    board.task_finish(&w1, None, "wrote one").unwrap();
    board.accepted(board.may_accept(&l1, &project, first.id).unwrap().id).unwrap();
    assert_eq!(
        (board.reread(second.id).unwrap().state, board.reread(third.id).unwrap().state),
        (TaskState::Queued, TaskState::Lined)
    );
    // A lined task CAN be reassigned by its owner to another free worker (`w2`).
    let (reassigned_task, w2_member) = board.may_assign(&l2, &project, third.id, "w2").unwrap();
    let given_w2 = board.assigned(&l2, &reassigned_task, &w2_member).unwrap();
    assert_eq!((given_w2.state, holder(&board, &given_w2).as_deref()), (TaskState::Queued, Some("w2")));
    // A feature given to a busy lead by the Chief lines up in FIFO order; from person it is refused.
    assert!(board.task_new_given(&you, &project, "No", "", "lead1").is_err());
    let queued_for_lead = board.task_new_given(&chief, &project, "Another", "", "lead1").unwrap();
    assert_eq!(queued_for_lead.state, TaskState::Lined);
}

/// A member seated in a slot another holds, as a store of layout 28 may have it: the board
/// refuses that now, so it goes into the ledger straight.
fn seat_beside(board: &Board, project: &Project, name: &str, role: MemberRole, tier: Tier, harness: &str) -> Member {
    let pass = format!("p-{name}");
    let new = NewMember {
        project_id: project.id,
        name,
        role,
        harness,
        model: None,
        effort: None,
        model_name: None,
        args: &[],
        pass: &pass,
        tier: Some(tier),
        roles: &[],
    };
    board.ledger().member_add(&new, 2_000).unwrap()
}

#[test]
fn a_task_given_by_role_and_tier_goes_to_a_free_member_of_them_and_not_of_another() {
    let (board, project, lead) = tiered(&[
        ("w-light", MemberRole::Worker, Tier::Light, "pi"),
        ("w-complex", MemberRole::Worker, Tier::Complex, "pi"),
        ("r-complex", MemberRole::Reviewer, Tier::Complex, "pi"),
    ]);
    let task = board.task_new_routed(&lead, &project, "Build it", "", MemberRole::Worker, Tier::Complex).unwrap();
    assert_eq!(holder(&board, &task).as_deref(), Some("w-complex"));
    assert_eq!(task.state, TaskState::Queued);
    assert_eq!(task.route, Some(Route { role: MemberRole::Worker, tier: Some(Tier::Complex), asked: None }));
    let review = board.task_new_routed(&lead, &project, "Review it", "", MemberRole::Reviewer, Tier::Complex).unwrap();
    assert_eq!(holder(&board, &review).as_deref(), Some("r-complex"));
    // Its brief is in that member's inbox, from the lead.
    let read = board.inbox(&board.caller(Some("p-r-complex")).unwrap(), &project).unwrap();
    assert_eq!((read.len(), read[0].task_id), (1, Some(review.id)));
}

/// A tiered role given with no tier goes to the one tier its members hold, however many of them
/// hold it in parallel, `Critical` too; a member that left holds none. With no member of the
/// role, or members of it at two tiers, the tier must be named: it never spills across tiers.
#[test]
fn a_tiered_role_given_with_no_tier_goes_to_the_one_tier_its_members_hold() {
    let (board, project, lead) = tiered(&[
        ("f1", MemberRole::Frontend, Tier::Complex, "pi"),
        ("f2", MemberRole::Frontend, Tier::Complex, "pi"),
        ("r1", MemberRole::Reviewer, Tier::Critical, "pi"),
        ("w-light", MemberRole::Worker, Tier::Light, "pi"),
        ("w-complex", MemberRole::Worker, Tier::Complex, "pi"),
    ]);
    let new = |title: &str, role| board.task_new_routed_with_needs(&lead, &project, title, "", role, None, &[], None);
    let route = |role, tier| Some(Route { role, tier: Some(tier), asked: None });
    // Two complex frontends in parallel: the first two go to each, the third waits in their line.
    let [one, two, three] = ["One", "Two", "Three"].map(|title| new(title, MemberRole::Frontend).unwrap());
    assert_eq!((one.route, holder(&board, &one).as_deref()), (route(MemberRole::Frontend, Tier::Complex), Some("f1")));
    assert_eq!((two.route, holder(&board, &two).as_deref()), (route(MemberRole::Frontend, Tier::Complex), Some("f2")));
    assert_eq!(
        (three.state, three.assignee, three.route),
        (TaskState::Lined, None, route(MemberRole::Frontend, Tier::Complex))
    );
    // Made again, with no tier or with the tier it went to: the same task.
    let again = new("Three", MemberRole::Frontend).unwrap_err();
    assert!(again.to_string().contains("for the complex frontends") && again.to_string().contains("Nothing new"));
    let named = board.task_new_routed(&lead, &project, "Three", "", MemberRole::Frontend, Tier::Complex).unwrap_err();
    assert!(named.to_string().contains("Nothing new"), "{named}");
    // A role held at Critical alone goes there.
    let review = new("Review", MemberRole::Reviewer).unwrap();
    assert_eq!(
        (review.route, holder(&board, &review).as_deref()),
        (route(MemberRole::Reviewer, Tier::Critical), Some("r1"))
    );
    // Two tiers held, or none: the tier must be named, and nothing is made.
    let made = board.ledger().tasks(project.id).unwrap().len();
    for role in [MemberRole::Worker, MemberRole::Tester] {
        let Err(BoardError::Refused(why)) = new("Pick", role) else { panic!("{role:?} needs its tier named") };
        assert!(why.contains("name the tier too"), "{why}");
    }
    assert_eq!(board.ledger().tasks(project.id).unwrap().len(), made);
    // The complex worker gone, the light one's is the workers' one tier.
    board.member_remove(&Caller::Person, &project, "w-complex").unwrap();
    let pick = new("Pick", MemberRole::Worker).unwrap();
    assert_eq!(
        (pick.route, holder(&board, &pick).as_deref()),
        (route(MemberRole::Worker, Tier::Light), Some("w-light"))
    );
}

#[test]
fn a_task_given_by_role_and_tier_queues_behind_a_busy_slot_without_spilling_to_another_tier() {
    let (board, project, lead) =
        tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi"), ("w-light", MemberRole::Worker, Tier::Light, "pi")]);
    // First standard worker task goes to w1 immediately; second & third wait in FIFO line
    // for the standard slot without spilling to w-light (`A2-01`).
    let tasks: Vec<Task> = ["One", "Two", "Three"]
        .iter()
        .map(|title| board.task_new_routed(&lead, &project, title, "", MemberRole::Worker, Tier::Standard).unwrap())
        .collect();
    assert_eq!((tasks[0].state, holder(&board, &tasks[0]).as_deref()), (TaskState::Queued, Some("w1")));
    assert_eq!((tasks[1].state, tasks[1].assignee), (TaskState::Lined, None));
    assert_eq!((tasks[2].state, tasks[2].assignee), (TaskState::Lined, None));
    // Light worker stays free and can run a light task concurrently in parallel!
    let light = board.task_new_routed(&lead, &project, "Fast", "", MemberRole::Worker, Tier::Light).unwrap();
    assert_eq!((light.state, holder(&board, &light).as_deref()), (TaskState::Queued, Some("w-light")));
    // Accepting One dispatches Two (and leaves Three lined).
    let w1 = board.caller(Some("p-w1")).unwrap();
    board.inbox(&w1, &project).unwrap();
    board.task_finish(&w1, Some(tasks[0].id), "done 1").unwrap();
    board.accepted(board.may_accept(&lead, &project, tasks[0].id).unwrap().id).unwrap();
    let (two, three) = (board.reread(tasks[1].id).unwrap(), board.reread(tasks[2].id).unwrap());
    assert_eq!((two.state, holder(&board, &two).as_deref()), (TaskState::Queued, Some("w1")));
    assert_eq!((three.state, three.assignee), (TaskState::Lined, None));
}

#[test]
fn with_the_slots_member_stopped_the_task_waits_in_its_line_for_it_to_be_started() {
    let (board, project, lead) =
        tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi"), ("w-light", MemberRole::Worker, Tier::Light, "pi")]);
    // Stop w1 before giving tasks: they wait in the standard workers' line; w-light does not take them.
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    board.ledger().member_set_stopped(w1.id, true).unwrap();
    let first = board.task_new_routed(&lead, &project, "One", "", MemberRole::Worker, Tier::Standard).unwrap();
    let second = board.task_new_routed(&lead, &project, "Two", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!(
        (first.state, first.assignee, second.state, second.assignee),
        (TaskState::Lined, None, TaskState::Lined, None)
    );
    // Started, w1 takes ONLY the first task in FIFO order; the second stays lined until first is accepted (`A2-01`).
    board.ledger().member_set_stopped(w1.id, false).unwrap();
    board.member_started(w1.id).unwrap();
    let (first, second) = (board.reread(first.id).unwrap(), board.reread(second.id).unwrap());
    assert_eq!((first.state, holder(&board, &first).as_deref()), (TaskState::Queued, Some("w1")));
    assert_eq!((second.state, second.assignee), (TaskState::Lined, None));
    let w1_caller = board.caller(Some("p-w1")).unwrap();
    board.inbox(&w1_caller, &project).unwrap();
    board.task_finish(&w1_caller, Some(first.id), "done 1").unwrap();
    board.accepted(board.may_accept(&lead, &project, first.id).unwrap().id).unwrap();
    let second = board.reread(second.id).unwrap();
    assert_eq!((second.state, holder(&board, &second).as_deref()), (TaskState::Queued, Some("w1")));
}

#[test]
fn a_tier_routed_task_made_again_is_the_same_task_whoever_holds_it_now() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let task =
        board.task_new_routed(&lead, &project, "Build it", "As said.", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!(holder(&board, &task).as_deref(), Some("w1"));
    // Made again (its answer lost): nothing new, though w1 would take a second beside it.
    let again =
        board.task_new_routed(&lead, &project, "Build it", "As said.", MemberRole::Worker, Tier::Standard).unwrap_err();
    assert!(again.to_string().contains("T-2 is this task, from you, with this title and brief, for the standard workers (w1 has it). Nothing new was made"), "{again}");
    // One waiting in the slot's line (its member stopped), made again, is that one too.
    board.task_new_routed(&lead, &project, "Other", "", MemberRole::Worker, Tier::Standard).unwrap();
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    board.ledger().member_set_stopped(w1.id, true).unwrap();
    let lined = board.task_new_routed(&lead, &project, "Third", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!(lined.state, TaskState::Lined);
    let again = board.task_new_routed(&lead, &project, "Third", "", MemberRole::Worker, Tier::Standard).unwrap_err();
    assert!(again.to_string().contains("it waits in line for the standard workers"), "{again}");
    assert_eq!(board.ledger().tasks(project.id).unwrap().len(), 4, "the feature and three tasks; nothing made twice");
    // The same words for another tier, on purpose, are another task.
    board
        .member_add_tiered(
            &Caller::Person,
            &project,
            "w-light",
            MemberRole::Worker,
            Some(Tier::Light),
            "pi",
            None,
            &[],
            "p-wl",
        )
        .unwrap();
    board.task_new_routed(&lead, &project, "Third", "", MemberRole::Worker, Tier::Light).unwrap();
    assert_eq!(board.ledger().tasks(project.id).unwrap().len(), 5);
}

#[test]
fn a_retry_after_a_member_of_the_tier_asked_joins_is_the_same_task() {
    // Critical was asked; nobody held it, so it went to the complex reviewer.
    let (board, project, lead) = tiered(&[("r-complex", MemberRole::Reviewer, Tier::Complex, "pi")]);
    let first =
        board.task_new_routed(&lead, &project, "Review", "As said.", MemberRole::Reviewer, Tier::Critical).unwrap();
    assert_eq!(
        first.route,
        Some(Route { role: MemberRole::Reviewer, tier: Some(Tier::Complex), asked: Some(Tier::Critical) })
    );
    // A critical reviewer joins; the same call made again (its answer lost) is that task.
    board
        .member_add_tiered(
            &Caller::Person,
            &project,
            "r-critical",
            MemberRole::Reviewer,
            Some(Tier::Critical),
            "pi",
            None,
            &[],
            "p-rc",
        )
        .unwrap();
    let again =
        board.task_new_routed(&lead, &project, "Review", "As said.", MemberRole::Reviewer, Tier::Critical).unwrap_err();
    assert!(
        again.to_string().contains("T-2 is this task, from you, with this title and brief")
            && again.to_string().contains("Nothing new was made"),
        "{again}"
    );
    assert_eq!(board.ledger().tasks(project.id).unwrap().len(), 2, "the feature and the one review");
}

#[test]
fn two_tiers_asked_on_purpose_that_fall_back_to_the_same_worker_are_two_tasks() {
    // Only a standard worker: critical and light both go to the standard tier.
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let critical =
        board.task_new_routed(&lead, &project, "Same", "As said.", MemberRole::Worker, Tier::Critical).unwrap();
    let light = board.task_new_routed(&lead, &project, "Same", "As said.", MemberRole::Worker, Tier::Light).unwrap();
    assert_ne!(critical.id, light.id);
    assert_eq!(critical.route.map(|r| (r.tier, r.asked)), Some((Some(Tier::Standard), Some(Tier::Critical))));
    assert_eq!(light.route.map(|r| (r.tier, r.asked)), Some((Some(Tier::Standard), Some(Tier::Light))));
    // w1 holds critical immediately; light queues in line for the standard slot (`A2-01`).
    assert_eq!(holder(&board, &critical).as_deref(), Some("w1"));
    assert_eq!((light.state, holder(&board, &light).as_deref()), (TaskState::Lined, None));
    // Each, asked again, is itself.
    assert!(board
        .task_new_routed(&lead, &project, "Same", "As said.", MemberRole::Worker, Tier::Light)
        .unwrap_err()
        .to_string()
        .contains(&format!("{} is this task", task_label(light.id))));
    assert!(board
        .task_new_routed(&lead, &project, "Same", "As said.", MemberRole::Worker, Tier::Critical)
        .unwrap_err()
        .to_string()
        .contains(&format!("{} is this task", task_label(critical.id))));
}

#[test]
fn a_tier_nobody_of_the_role_holds_prefers_non_critical_first_and_falls_back_to_critical_last() {
    let (board, project, lead) = tiered(&[
        ("r-critical", MemberRole::Reviewer, Tier::Critical, "pi"),
        ("r-standard", MemberRole::Reviewer, Tier::Standard, "pi"),
    ]);
    // Complex is held by nobody: standard (non-Critical) wins over critical (`A2-02`).
    let task = board.task_new_routed(&lead, &project, "Review", "", MemberRole::Reviewer, Tier::Complex).unwrap();
    assert_eq!(holder(&board, &task).as_deref(), Some("r-standard"));
    assert_eq!(
        task.route,
        Some(Route { role: MemberRole::Reviewer, tier: Some(Tier::Standard), asked: Some(Tier::Complex) })
    );
    // Light: standard is nearest non-Critical; r-standard is busy so light queues in line for it.
    let light = board.task_new_routed(&lead, &project, "Glance", "", MemberRole::Reviewer, Tier::Light).unwrap();
    assert_eq!((light.state, light.assignee), (TaskState::Lined, None));
    assert_eq!(
        light.route,
        Some(Route { role: MemberRole::Reviewer, tier: Some(Tier::Standard), asked: Some(Tier::Light) })
    );
    assert_eq!(Tier::Standard.nearest_first(), vec![Tier::Standard, Tier::Complex, Tier::Light, Tier::Critical]);
    assert_eq!(Tier::Complex.nearest_first(), vec![Tier::Complex, Tier::Standard, Tier::Light, Tier::Critical]);
    assert_eq!(Tier::Light.nearest_first(), vec![Tier::Light, Tier::Standard, Tier::Complex, Tier::Critical]);
    assert_eq!(Tier::Critical.nearest_first(), vec![Tier::Critical, Tier::Complex, Tier::Standard, Tier::Light]);
    // Asked at critical, it goes directly to r-critical concurrently with r-standard!
    let critical = board.task_new_routed(&lead, &project, "Hard", "", MemberRole::Reviewer, Tier::Critical).unwrap();
    assert_eq!(holder(&board, &critical).as_deref(), Some("r-critical"));
    // No member of a role at all: not refused, it waits in the slot asked.
    let none = board.task_new_routed(&lead, &project, "Test", "", MemberRole::Tester, Tier::Standard).unwrap();
    assert_eq!((none.state, none.assignee), (TaskState::Lined, None));
    assert_eq!(none.route, Some(Route { role: MemberRole::Tester, tier: Some(Tier::Standard), asked: None }));
    // A coordinator is not given work by tier.
    assert!(board.task_new_routed(&lead, &project, "Lead it", "", MemberRole::Lead, Tier::Standard).is_err());
}

#[test]
fn a_role_held_only_at_critical_falls_back_to_critical_for_lower_tiers_and_re_routes_waiting_tasks() {
    let (board, project, lead) = tiered(&[("a-critical", MemberRole::Architect, Tier::Critical, "pi")]);
    // Only Critical holds Architect: asking for Standard falls back to Critical with `asked = Some(Standard)` (`A2-02`).
    let fallback = board.task_new_routed(&lead, &project, "Frame", "", MemberRole::Architect, Tier::Standard).unwrap();
    assert_eq!((fallback.state, holder(&board, &fallback).as_deref()), (TaskState::Queued, Some("a-critical")));
    assert_eq!(
        fallback.route,
        Some(Route { role: MemberRole::Architect, tier: Some(Tier::Critical), asked: Some(Tier::Standard) })
    );
    // An unstaffed role waiting in line ALSO re-routes into Critical if a Critical holder joins later (`#22`).
    let waiting = board.task_new_routed(&lead, &project, "Audit", "", MemberRole::Reviewer, Tier::Standard).unwrap();
    assert_eq!((waiting.state, waiting.assignee), (TaskState::Lined, None));
    board
        .member_add_tiered(
            &Caller::Person,
            &project,
            "r-crit",
            MemberRole::Reviewer,
            Some(Tier::Critical),
            "pi",
            None,
            &[],
            "p-rc",
        )
        .unwrap();
    let moved = board.reread(waiting.id).unwrap();
    assert_eq!((moved.state, holder(&board, &moved).as_deref()), (TaskState::Queued, Some("r-crit")));
    assert_eq!(
        moved.route,
        Some(Route { role: MemberRole::Reviewer, tier: Some(Tier::Critical), asked: Some(Tier::Standard) })
    );
}

#[test]
fn a_role_and_tier_holds_up_to_five_instances_and_a_sixth_is_refused_with_slot_taken() {
    let (board, project, _lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let you = Caller::Person;
    for n in 2..=MemberRole::Worker.slot_cap() {
        board
            .member_add_tiered(
                &you,
                &project,
                &format!("w{n}"),
                MemberRole::Worker,
                Some(Tier::Standard),
                "codex",
                None,
                &[],
                &format!("p-w{n}"),
            )
            .unwrap();
    }
    let refused = board
        .member_add_tiered(&you, &project, "w6", MemberRole::Worker, Some(Tier::Standard), "codex", None, &[], "p-w6")
        .unwrap_err();
    assert_eq!(refused.code(), "slot-taken");
    assert!(refused.to_string().contains("the standard worker slot is full (5/5 instances:"), "{refused}");
    assert!(board.ledger().member_by_name(project.id, "w6").unwrap().is_none(), "nothing added");
    // Another tier of the role, or another role at the tier, is another slot.
    board
        .member_add_tiered(&you, &project, "w6", MemberRole::Worker, Some(Tier::Complex), "codex", None, &[], "p-w6")
        .unwrap();
    board
        .member_add_tiered(&you, &project, "r1", MemberRole::Reviewer, Some(Tier::Standard), "pi", None, &[], "p-r1")
        .unwrap();
    // The image designer's one slot has no tier and stays limited to 1.
    let runs = Runs { harness: "codex", model: None, effort: None, model_name: None, args: &[] };
    board.member_add_runs(&you, &project, "d1", MemberRole::Designer, None, &runs, "p-d1").unwrap();
    let second = board.member_add_runs(&you, &project, "d2", MemberRole::Designer, None, &runs, "p-d2").unwrap_err();
    assert_eq!(second.code(), "slot-taken");
    assert!(second.to_string().contains("a project has one image designer: @d1"), "{second}");
}

#[test]
fn a_new_projects_team_allows_up_to_five_in_one_slot_and_refuses_a_sixth_whole() {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let spec = |name: &str, role: MemberRole, tier: Option<Tier>| MemberSpec { tier, ..spec(name, role) };
    let mut team = vec![spec("chief", MemberRole::Chief, None)];
    for n in 1..=6 {
        team.push(spec(&format!("w{n}"), MemberRole::Worker, Some(Tier::Standard)));
    }
    let passes: Vec<String> = (0..team.len()).map(|i| format!("p{i}")).collect();
    let refused = board.project_start(&Caller::Person, "/work/six", None, &team, &passes).unwrap_err();
    assert_eq!(refused.code(), "slot-taken");
    assert!(refused.to_string().contains("the standard worker slot is full (5/5 instances:"), "{refused}");
    assert!(board.ledger().projects().unwrap().is_empty(), "nothing of it is kept");
    // 5 in standard + 1 in complex starts cleanly.
    team[6].tier = Some(Tier::Complex);
    let (_, added) = board.project_start(&Caller::Person, "/work/six", None, &team, &passes).unwrap();
    assert_eq!(added.len(), 7);
    assert_eq!(added[5].tier, Some(Tier::Standard));
    assert_eq!(added[6].tier, Some(Tier::Complex));
}

#[test]
fn five_parallel_members_fan_out_queue_fifo_and_skip_rests() {
    let (board, project, lead) = tiered(&[
        ("w1", MemberRole::Worker, Tier::Standard, "pi"),
        ("w2", MemberRole::Worker, Tier::Standard, "pi"),
        ("w3", MemberRole::Worker, Tier::Standard, "pi"),
        ("w4", MemberRole::Worker, Tier::Standard, "pi"),
        ("w5", MemberRole::Worker, Tier::Standard, "pi"),
    ]);
    // 5 routed tasks fan out across w1..w5 in parallel; 6th queues FIFO with all 5 busy holders.
    let mut active = Vec::new();
    for i in 1..=5 {
        let t = board
            .task_new_routed(&lead, &project, &format!("Task {i}"), "", MemberRole::Worker, Tier::Standard)
            .unwrap();
        assert_eq!(holder(&board, &t).as_deref(), Some(format!("w{i}").as_str()));
        active.push(t);
    }
    let queued = board.task_new_routed(&lead, &project, "Task 6", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!((queued.state, queued.assignee), (TaskState::Lined, None));
    let view = board.task_view(&queued).unwrap();
    assert_eq!(
        view.slot_wait,
        Some(cf_proto::SlotWait::Busy {
            member: "w1, w2, w3, w4, w5".to_owned(),
            holding: vec!["T-2".into(), "T-3".into(), "T-4".into(), "T-5".into(), "T-6".into()],
        })
    );
    // Freeing w4 immediately pulls Task 6 onto w4.
    let w4 = Caller::Member(board.ledger().member_by_name(project.id, "w4").unwrap().unwrap());
    board.task_finish(&w4, Some(active[3].id), "done").unwrap();
    board.accepted(active[3].id).unwrap();
    assert_eq!(holder(&board, &board.reread(queued.id).unwrap()).as_deref(), Some("w4"));

    // Put w1 on cooldown, free w1 and w2: next routed task prefers healthy primary w2.
    let w1_row = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    board.ledger().member_cooldown_set(w1_row.id, 60_000, "quota").unwrap();
    for (idx, name) in [(0, "w1"), (1, "w2")] {
        let caller = Caller::Member(board.ledger().member_by_name(project.id, name).unwrap().unwrap());
        board.task_finish(&caller, Some(active[idx].id), "done").unwrap();
        board.accepted(active[idx].id).unwrap();
    }
    let t7 = board.task_new_routed(&lead, &project, "Task 7", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!(holder(&board, &t7).as_deref(), Some("w2"));
    // All five members are now busy or resting.
    let t8 = board.task_new_routed(&lead, &project, "Task 8", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!(t8.state, TaskState::Lined);
    board.clear_cooldown(w1_row.id).unwrap();
    board.give_project_in_line(project.id).unwrap();
    assert_eq!(holder(&board, &board.reread(t8.id).unwrap()).as_deref(), Some("w1"));
}

#[test]
fn a_task_for_an_empty_role_waits_in_its_line_and_goes_to_a_member_added_there() {
    let (board, project, lead) = tiered(&[]);
    let you = Caller::Person;
    // Nobody is a tester: the task waits in the standard testers' line, nobody's yet.
    let test = board.task_new_routed(&lead, &project, "Test it", "", MemberRole::Tester, Tier::Standard).unwrap();
    assert_eq!((test.state, test.assignee), (TaskState::Lined, None));
    assert_eq!(test.route, Some(Route { role: MemberRole::Tester, tier: Some(Tier::Standard), asked: None }));
    // Nobody is an architect: waits in standard architects' line.
    let frame = board.task_new_routed(&lead, &project, "Frame it", "", MemberRole::Architect, Tier::Standard).unwrap();
    assert_eq!((frame.state, frame.assignee), (TaskState::Lined, None));
    // A member added to the slot takes what waits there at once, from whoever gave it.
    let t1 = board
        .member_add_tiered(&you, &project, "t1", MemberRole::Tester, Some(Tier::Standard), "pi", None, &[], "p-t1")
        .unwrap();
    let test = board.reread(test.id).unwrap();
    assert_eq!((test.state, holder(&board, &test).as_deref()), (TaskState::Queued, Some("t1")));
    let given = board.ledger().unread_for_member(t1.id).unwrap();
    assert_eq!((given[0].task_id, given[0].from), (Some(test.id), Party::Member(member_of(&lead).id)));
    // A light architect is the nearest held to standard: the waiting task goes to it, said so.
    board
        .member_add_tiered(&you, &project, "a-light", MemberRole::Architect, Some(Tier::Light), "pi", None, &[], "p-al")
        .unwrap();
    let frame = board.reread(frame.id).unwrap();
    assert_eq!((frame.state, holder(&board, &frame).as_deref()), (TaskState::Queued, Some("a-light")));
    assert_eq!(
        frame.route,
        Some(Route { role: MemberRole::Architect, tier: Some(Tier::Light), asked: Some(Tier::Standard) })
    );
}

#[test]
fn a_slot_held_by_two_from_a_store_of_before_gives_its_tasks_to_the_earliest_added() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    // A store of layout 28 may have two standard workers: the second is seated as it had it.
    board
        .ledger()
        .member_add(
            &NewMember {
                project_id: project.id,
                name: "w2",
                role: MemberRole::Worker,
                harness: "codex",
                model: None,
                effort: None,
                model_name: None,
                args: &[],
                pass: "p-w2",
                tier: Some(Tier::Standard),
                roles: &[],
            },
            2,
        )
        .unwrap();
    // Routed tasks fan out across both parallel instances (w1, then w2), queuing FIFO once all
    // instances in the slot are busy!
    let t0 = board.task_new_routed(&lead, &project, "T0", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!(holder(&board, &t0).as_deref(), Some("w1"));
    let t1 = board.task_new_routed(&lead, &project, "T1", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!(holder(&board, &t1).as_deref(), Some("w2"));
    let t2 = board.task_new_routed(&lead, &project, "T2", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!((t2.state, t2.assignee), (TaskState::Lined, None));
    // Accepting t1 frees w2, which immediately pulls t2 from the FIFO queue (not only w1!).
    let w2_caller = Caller::Member(board.ledger().member_by_name(project.id, "w2").unwrap().unwrap());
    board.task_finish(&w2_caller, Some(t1.id), "done").unwrap();
    board.accepted(t1.id).unwrap();
    let pulled = board.reread(t2.id).unwrap();
    assert_eq!((pulled.state, holder(&board, &pulled).as_deref()), (TaskState::Queued, Some("w2")));
    // When all instances are stopped, a newly routed task lines up with aggregated Stopped wait.
    for name in ["w1", "w2"] {
        let m = board.ledger().member_by_name(project.id, name).unwrap().unwrap();
        board.ledger().member_set_stopped(m.id, true).unwrap();
    }
    let waits = board.task_new_routed(&lead, &project, "T3", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!((waits.state, waits.assignee), (TaskState::Lined, None));
    let view = board.task_view(&waits).unwrap();
    assert_eq!(view.slot_wait, Some(cf_proto::SlotWait::Stopped { member: "w1, w2".to_owned() }));
    // Up to 5 instances can be added; the 6th is refused with `slot-taken`.
    let you = Caller::Person;
    for n in 3..=MemberRole::Worker.slot_cap() {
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
    // Adding w3 also immediately picked up the waiting T3!
    assert_eq!(holder(&board, &board.reread(waits.id).unwrap()).as_deref(), Some("w3"));
    assert_eq!(
        board
            .member_add_tiered(&you, &project, "w6", MemberRole::Worker, Some(Tier::Standard), "pi", None, &[], "p-w6")
            .unwrap_err()
            .code(),
        "slot-taken"
    );
}

#[test]
fn of_members_sharing_a_slot_from_before_the_earliest_added_takes_each_task_never_by_harness() {
    let (board, project, lead) = tiered(&[("pi-a", MemberRole::Worker, Tier::Standard, "pi")]);
    seat_beside(&board, &project, "pi-b", MemberRole::Worker, Tier::Standard, "pi");
    seat_beside(&board, &project, "codex-a", MemberRole::Worker, Tier::Standard, "codex");
    // Each one finished and accepted at once, so all three are free each time.
    let mut went = Vec::new();
    for n in 0..6 {
        let task =
            board.task_new_routed(&lead, &project, &format!("T{n}"), "", MemberRole::Worker, Tier::Standard).unwrap();
        let name = holder(&board, &task).unwrap();
        let who = board.caller(Some(&format!("p-{name}"))).unwrap();
        board.task_finish(&who, None, "done").unwrap();
        let done = board.may_accept(&lead, &project, task.id).unwrap();
        board.accepted(done.id).unwrap();
        went.push(name);
    }
    // The slot is pi-a's, the earliest added: no turn by harness or by member.
    assert_eq!(went, ["pi-a"; 6]);
}

#[test]
fn a_member_whose_tier_the_person_changes_is_given_by_its_new_tier_at_once() {
    let (board, project, lead) = tiered(&[
        ("w1", MemberRole::Worker, Tier::Complex, "pi"),
        ("w2", MemberRole::Worker, Tier::Light, "pi"),
        ("w3", MemberRole::Worker, Tier::Standard, "pi"),
    ]);
    board.task_new_routed(&lead, &project, "One", "", MemberRole::Worker, Tier::Complex).unwrap();
    let you = Caller::Person;
    // The complex and standard workers stopped by the person; fill complex to 5/5 (all stopped)
    // so moving w2 into complex is refused (`slot-taken`).
    for name in ["w1", "w3"] {
        let member = board.ledger().member_by_name(project.id, name).unwrap().unwrap();
        board.ledger().member_set_stopped(member.id, true).unwrap();
    }
    for n in 4..=7 {
        board
            .member_add_tiered(
                &you,
                &project,
                &format!("wc{n}"),
                MemberRole::Worker,
                Some(Tier::Complex),
                "pi",
                None,
                &[],
                &format!("p-wc{n}"),
            )
            .unwrap();
        let added = board.ledger().member_by_name(project.id, &format!("wc{n}")).unwrap().unwrap();
        board.ledger().member_set_stopped(added.id, true).unwrap();
    }
    let waits = board.task_new_routed(&lead, &project, "Two", "", MemberRole::Worker, Tier::Complex).unwrap();
    assert_eq!((waits.state, waits.assignee), (TaskState::Lined, None));
    let taken = board.member_tier(&you, &project, "w2", Tier::Complex).unwrap_err();
    assert_eq!(taken.code(), "slot-taken");
    assert!(taken.to_string().contains("the complex worker slot is full (5/5 instances:"), "{taken}");
    // Remove extra complex placeholders and move w1 to critical, freeing the complex slot.
    // The waiting task still waits on standard (w3, stopped), not w2's light.
    for n in 4..=7 {
        board.member_remove(&you, &project, &format!("wc{n}")).unwrap();
    }
    assert_eq!(board.member_tier(&you, &project, "w1", Tier::Critical).unwrap().tier, Some(Tier::Critical));
    let still = board.reread(waits.id).unwrap();
    assert_eq!((still.state, still.assignee), (TaskState::Lined, None));
    assert_eq!(
        still.route,
        Some(Route { role: MemberRole::Worker, tier: Some(Tier::Standard), asked: Some(Tier::Complex) })
    );
    // w2 moved into the complex slot takes what waits there at once.
    let w2 = board.member_tier(&you, &project, "w2", Tier::Complex).unwrap();
    assert_eq!(w2.tier, Some(Tier::Complex));
    let waits = board.reread(waits.id).unwrap();
    assert_eq!((waits.state, holder(&board, &waits).as_deref()), (TaskState::Queued, Some("w2")));
    assert_eq!(waits.route, Some(Route { role: MemberRole::Worker, tier: Some(Tier::Complex), asked: None }));
    // The person's alone, and never a lead's.
    assert!(board.member_tier(&lead, &project, "w2", Tier::Light).is_err());
    assert!(board
        .member_tier(&you, &project, "lead1", Tier::Light)
        .unwrap_err()
        .to_string()
        .contains("a lead has no work tier"));
}

#[test]
fn the_member_of_a_slot_moved_away_while_a_task_waits_there_leaves_it_waiting_for_whoever_takes_the_slot() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    board.task_new_routed(&lead, &project, "One", "", MemberRole::Worker, Tier::Standard).unwrap();
    // Stopped by the person: the next waits in the standard workers' line.
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    board.ledger().member_set_stopped(w1.id, true).unwrap();
    let waits = board.task_new_routed(&lead, &project, "Two", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!((waits.state, waits.assignee), (TaskState::Lined, None));
    // Moved away, w1 may go: the task is never left for nobody, a slot's line waits for a
    // member. It waits on, now for light, the nearest held (w1's, stopped).
    let you = Caller::Person;
    assert_eq!(board.member_tier(&you, &project, "w1", Tier::Light).unwrap().tier, Some(Tier::Light));
    let still = board.reread(waits.id).unwrap();
    assert_eq!((still.state, still.assignee), (TaskState::Lined, None));
    assert_eq!(
        still.route,
        Some(Route { role: MemberRole::Worker, tier: Some(Tier::Light), asked: Some(Tier::Standard) })
    );
    // A member added to the standard slot takes it at once, for the tier it was asked.
    board
        .member_add_tiered(&you, &project, "w2", MemberRole::Worker, Some(Tier::Standard), "pi", None, &[], "p-w2")
        .unwrap();
    let taken = board.reread(waits.id).unwrap();
    assert_eq!((taken.state, holder(&board, &taken).as_deref()), (TaskState::Queued, Some("w2")));
    assert_eq!(taken.route, Some(Route { role: MemberRole::Worker, tier: Some(Tier::Standard), asked: None }));
}

#[test]
fn a_member_added_of_a_tier_takes_the_task_waiting_in_its_line_and_a_lead_has_no_tier() {
    let (board, project, lead) = tiered(&[]);
    // No worker yet: a complex worker's task waits in that slot's line.
    let waits = board.task_new_routed(&lead, &project, "Two", "", MemberRole::Worker, Tier::Complex).unwrap();
    assert_eq!(waits.state, TaskState::Lined);
    let you = Caller::Person;
    board
        .member_add_tiered(&you, &project, "w2", MemberRole::Worker, Some(Tier::Complex), "pi", None, &[], "p-w2")
        .unwrap();
    let waits = board.reread(waits.id).unwrap();
    assert_eq!((waits.state, holder(&board, &waits).as_deref()), (TaskState::Queued, Some("w2")));
    // A worker added with no tier named is a standard one; a lead with one is refused.
    let w3 = board.member_add(&you, &project, "w3", MemberRole::Worker, "pi", None, &[], "p-w3").unwrap();
    assert_eq!(w3.tier, Some(Tier::Standard));
    let lead2 = board
        .member_add_tiered(&you, &project, "lead2", MemberRole::Lead, Some(Tier::Complex), "pi", None, &[], "p-l2")
        .unwrap_err();
    assert!(lead2.to_string().contains("a lead has no work tier"), "{lead2}");
    assert_eq!(
        board.member_add(&you, &project, "lead2", MemberRole::Lead, "pi", None, &[], "p-l2").unwrap().tier,
        None
    );
}

#[test]
fn a_line_kept_from_a_store_of_one_task_at_a_time_goes_to_its_worker_whole_in_the_order_it_went_in() {
    let (board, project, [l1, l2, w1, _w2, _w3]) = two_leads_three_workers();
    let held = board.task_new_given(&l1, &project, "In hand", "", "w1").unwrap();
    // A store of layout 27 or before kept a busy worker's tasks in a line of its own: written
    // first and put into the line second, and the other way round.
    let w1_id = member_of(&w1).id;
    let written_first = board.task_new(&l1, &project, "Written first", "").unwrap();
    let went_in_first = board.task_new(&l2, &project, "Went in first", "").unwrap();
    for task in [&went_in_first, &written_first] {
        board.ledger().task_set_assignee(task.id, Some(w1_id), 1_000).unwrap();
        board.ledger().task_line_up(task.id, 1_000).unwrap();
    }
    // Its task accepted, w1 takes ONE task at a time in FIFO (`lined_seq`) order (`A2-01`).
    board.inbox(&w1, &project).unwrap();
    board.task_finish(&w1, Some(held.id), "done").unwrap();
    board.accepted(board.may_accept(&l1, &project, held.id).unwrap().id).unwrap();
    let open: Vec<i64> = board.ledger().open_tasks_of(w1_id).unwrap().iter().map(|t| t.id).collect();
    assert_eq!(open, [went_in_first.id]);
    assert_eq!(board.reread(written_first.id).unwrap().state, TaskState::Lined);
    let given: Vec<(Option<i64>, Party)> =
        board.ledger().unread_for_member(w1_id).unwrap().iter().map(|m| (m.task_id, m.from)).collect();
    assert_eq!(given, [(Some(went_in_first.id), Party::Member(member_of(&l2).id))]);
    // Accepting `went_in_first` dispatches `written_first` next!
    board.inbox(&w1, &project).unwrap();
    board.task_finish(&w1, Some(went_in_first.id), "done 2").unwrap();
    board.accepted(board.may_accept(&l2, &project, went_in_first.id).unwrap().id).unwrap();
    let open: Vec<i64> = board.ledger().open_tasks_of(w1_id).unwrap().iter().map(|t| t.id).collect();
    assert_eq!(open, [written_first.id]);
    let given: Vec<(Option<i64>, Party)> =
        board.ledger().unread_for_member(w1_id).unwrap().iter().map(|m| (m.task_id, m.from)).collect();
    assert_eq!(given, [(Some(written_first.id), Party::Member(member_of(&l1).id))]);
}

#[test]
fn a_task_given_again_by_name_while_it_is_open_is_the_same_task_and_the_same_words_to_another_are_another() {
    let (board, project, [l1, _l2, w1, _w2, w3]) = two_leads_three_workers();
    let original = board.task_new_given(&l1, &project, "Say hi", "Write hi.", "w1").unwrap();
    assert_eq!(original.state, TaskState::Queued);
    let before = board.ledger().tasks(project.id).unwrap();
    // The call made again (its answer lost): the same task, with w1. Nothing new.
    let Err(BoardError::Refused(why)) = board.task_new_given(&l1, &project, "Say hi", "Write hi.", "w1") else {
        panic!("the same task made again")
    };
    assert!(why.contains(&task_label(original.id)) && why.contains("w1 has not read it yet"), "{why}");
    assert_eq!(board.ledger().tasks(project.id).unwrap(), before);
    // The same words to a worker it was never given to are given on purpose: another task.
    let on_purpose = board.task_new_given(&l1, &project, "Say hi", "Write hi.", "w2").unwrap();
    assert_ne!(on_purpose.id, original.id);

    // A task in a line kept from a store of one task at a time: moved into the line it is
    // in (the move made again), it keeps its place; moved to another worker by its lead, it
    // is given at once; and the first call made again is still that task.
    let kept = board.task_new(&l1, &project, "Say bye", "Write bye.").unwrap();
    board.ledger().task_set_assignee(kept.id, Some(member_of(&w1).id), 1_000).unwrap();
    board.ledger().task_line_up(kept.id, 1_000).unwrap();
    let Err(BoardError::Refused(why)) = board.may_assign(&l1, &project, kept.id, "w1") else {
        panic!("the same move made again")
    };
    assert!(why.contains("already in line for w1"), "{why}");
    let (task, member) = board.may_assign(&l1, &project, kept.id, "w3").unwrap();
    let moved = board.assigned(&l1, &task, &member).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Queued, Some(member_of(&w3).id)));
    let Err(BoardError::Refused(why)) = board.task_new_given(&l1, &project, "Say bye", "Write bye.", "w1") else {
        panic!("the first call made again")
    };
    assert!(why.contains(&task_label(kept.id)) && why.contains("given to w3 since"), "{why}");
}

#[test]
fn a_task_in_line_moved_to_a_free_worker_waits_there_for_what_it_needs_and_is_given_once() {
    let (board, project, [l1, _l2, w1, w2, w3]) = two_leads_three_workers();
    let id = |who: &Caller| member_of(who).id;
    // The task messages written for `task` into `to`'s inbox: what a member is started on.
    let given_to = |task: &Task, to: &Caller| {
        let to = Party::Member(id(to));
        let messages = board.ledger().messages_of(project.id).unwrap();
        messages.iter().filter(|m| m.kind == MessageKind::Task && m.task_id == Some(task.id) && m.to == to).count()
    };
    let a = board.task_new_given(&l1, &project, "a.txt", "Write a.", "w1").unwrap();
    assert_eq!(a.state, TaskState::Queued);
    // A need already met: w2 reports it and its lead accepts it.
    let met = board.task_new_given(&l1, &project, "met.txt", "Write met.", "w2").unwrap();
    board.inbox(&w2, &project).unwrap();
    board.task_finish(&w2, Some(met.id), "wrote met").unwrap();
    board.accepted(board.may_accept(&l1, &project, met.id).unwrap().id).unwrap();
    // B needs A, which w1 holds; C needs only the met task. Both wait in w1's line.
    let b = board.task_new_given_as(&l1, &project, "b.txt", "Write b.", "w1", None, &[a.id], None).unwrap();
    let c = board.task_new_given_as(&l1, &project, "c.txt", "Write c.", "w1", None, &[met.id], None).unwrap();
    assert_eq!(
        (b.state, b.assignee, c.state, c.assignee),
        (TaskState::Lined, Some(id(&w1)), TaskState::Lined, Some(id(&w1)))
    );

    // B moved by its lead to w3, free: it waits there for A, the same task, given to nobody.
    assert!(board.ledger().open_task_of(id(&w3)).unwrap().is_none(), "w3 is free");
    let (task, member) = board.may_assign(&l1, &project, b.id, "w3").unwrap();
    let moved = board.assigned(&l1, &task, &member).unwrap();
    let waits = |task: &Task| {
        let now = board.reread(task.id).unwrap();
        let needs = board.ledger().task_dependencies_of(task.id).unwrap();
        (now.id, now.state, holder(&board, &now), needs, given_to(task, &w1), given_to(task, &w3))
    };
    let waiting = (b.id, TaskState::Lined, Some("w3".to_owned()), vec![a.id], 0, 0);
    assert_eq!((moved.state, waits(&b)), (TaskState::Lined, waiting.clone()));
    assert!(board.ledger().open_task_of(id(&w3)).unwrap().is_none(), "nothing starts on w3 before A is met");
    // An ordinary pass of the line gives it nobody while A is unfinished.
    board.give_next_in_line(id(&w3)).unwrap();
    assert_eq!(waits(&b), waiting);

    // C, its need met, moved to w2, free: given at once.
    let (task, member) = board.may_assign(&l1, &project, c.id, "w2").unwrap();
    let given = board.assigned(&l1, &task, &member).unwrap();
    assert_eq!(
        (given.id, given.state, holder(&board, &given), given_to(&c, &w1), given_to(&c, &w2)),
        (c.id, TaskState::Queued, Some("w2".to_owned()), 0, 1)
    );

    // A reported and accepted: B goes once, to w3, under its own ID; w1, free now too, never gets it.
    board.inbox(&w1, &project).unwrap();
    board.task_finish(&w1, Some(a.id), "wrote a").unwrap();
    board.accepted(board.may_accept(&l1, &project, a.id).unwrap().id).unwrap();
    let started = (b.id, TaskState::Queued, Some("w3".to_owned()), vec![a.id], 0, 1);
    assert_eq!(waits(&b), started);
    // Further ordinary passes give it again to nobody.
    board.give_next_in_line(id(&w3)).unwrap();
    board.give_next_in_line(id(&w1)).unwrap();
    assert_eq!(waits(&b), started);
    assert_eq!(board.ledger().open_task_of(id(&w1)).unwrap().map(|t| t.id), None);
}

#[test]
fn resting_member_resumes_fifo_across_named_and_routed() {
    let (board, project, lead) = tiered(&[("w1", MemberRole::Worker, Tier::Standard, "pi")]);
    let w1 = board.ledger().member_by_name(project.id, "w1").unwrap().unwrap();
    let w1_caller = board.caller(Some("p-w1")).unwrap();
    let t1 = board.task_new_routed(&lead, &project, "First", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!((t1.state, holder(&board, &t1).as_deref()), (TaskState::Queued, Some("w1")));
    board.record_cooldown(w1.id, 999_999, "quota").unwrap();

    // Queue a ROUTED task first (lower lined_seq), then a NAMED task second (higher lined_seq).
    let routed_first =
        board.task_new_routed(&lead, &project, "Routed first", "", MemberRole::Worker, Tier::Standard).unwrap();
    let named_second = board.task_new_given(&lead, &project, "Named second", "", "w1").unwrap();
    assert_eq!((routed_first.state, routed_first.assignee), (TaskState::Lined, None));
    assert_eq!((named_second.state, named_second.assignee), (TaskState::Lined, Some(w1.id)));
    board.task_finish(&w1_caller, Some(t1.id), "done 1").unwrap();
    board.accepted(board.may_accept(&lead, &project, t1.id).unwrap().id).unwrap();
    assert_eq!(board.reread(routed_first.id).unwrap().state, TaskState::Lined);
    board.clear_cooldown(w1.id).unwrap();
    board.give_project_in_line(project.id).unwrap();
    assert_eq!(holder(&board, &board.reread(routed_first.id).unwrap()).as_deref(), Some("w1"));
    assert_eq!(board.reread(named_second.id).unwrap().state, TaskState::Lined);
    let routed_third =
        board.task_new_routed(&lead, &project, "Routed third", "", MemberRole::Worker, Tier::Standard).unwrap();
    assert_eq!((routed_third.state, routed_third.assignee), (TaskState::Lined, None));

    // Accept routed_first on w1 -> frees slot -> named_second (lower lined_seq than routed_third) dispatches to w1!
    board.task_finish(&w1_caller, Some(routed_first.id), "done 2").unwrap();
    board.accepted(board.may_accept(&lead, &project, routed_first.id).unwrap().id).unwrap();
    assert_eq!(board.reread(named_second.id).unwrap().state, TaskState::Queued);
    assert_eq!(board.reread(routed_third.id).unwrap().state, TaskState::Lined);

    // Cancel named_second -> frees slot -> routed_third dispatches to w1!
    board.task_cancel(&lead, &project, named_second.id, Some("obsolete")).unwrap();
    let third_now = board.reread(routed_third.id).unwrap();
    assert_eq!((third_now.state, holder(&board, &third_now).as_deref()), (TaskState::Queued, Some("w1")));
}

#[test]
fn a2_01_upgraded_multi_task_slot_and_unblocked_dependents_and_cancel_warning_and_re_tier() {
    let demo = demo();
    let you = Caller::Person;
    let w1 = member_of(&demo.worker).id;
    let t1 = given(&demo);
    let t2 = seed_upgraded_second_open_task(&demo);
    let t3 = demo.board.task_new_given(&demo.chief, &demo.project, "Third", "", "w1").unwrap();
    assert_eq!(t3.state, TaskState::Lined);

    // Accepting only t1 leaves t2 open: slot still busy, t3 stays lined!
    demo.board.task_finish(&demo.worker, Some(t1.id), "done 1").unwrap();
    demo.board.accepted(demo.board.may_accept(&demo.chief, &demo.project, t1.id).unwrap().id).unwrap();
    assert_eq!(demo.board.reread(t3.id).unwrap().state, TaskState::Lined);

    // Also add a waiting task for Complex worker and re-tier busy w1 to Complex: MUST NOT dispatch while t2 is open!
    let complex_wait = demo
        .board
        .task_new_routed(&demo.chief, &demo.project, "Complex wait", "", MemberRole::Worker, Tier::Complex)
        .unwrap();
    assert_eq!(complex_wait.state, TaskState::Lined);
    demo.board.member_tier(&you, &demo.project, "w1", Tier::Complex).unwrap();
    assert_eq!(demo.board.reread(complex_wait.id).unwrap().state, TaskState::Lined);

    // Add a dependent on t2 targeting w1: when t2 finishes, ONLY earliest FIFO task (t3) dispatches!
    let dep =
        demo.board.task_new_given_as(&demo.chief, &demo.project, "Dep on t2", "", "w1", None, &[t2.id], None).unwrap();
    assert_eq!(dep.state, TaskState::Lined);

    demo.board.task_finish(&demo.worker, Some(t2.id), "done 2").unwrap();
    demo.board.accepted(demo.board.may_accept(&demo.chief, &demo.project, t2.id).unwrap().id).unwrap();
    assert_eq!(demo.board.ledger().open_tasks_of(w1).unwrap().len(), 1);
    assert_eq!(demo.board.reread(t3.id).unwrap().state, TaskState::Queued);
    assert_eq!(demo.board.reread(complex_wait.id).unwrap().state, TaskState::Lined);
    assert_eq!(demo.board.reread(dep.id).unwrap().state, TaskState::Lined);

    // Cancelling t3 while `dep_on_t3` needs it alerts the owner with the blocked task id (`#21`).
    let dep_on_t3 =
        demo.board.task_new_given_as(&demo.chief, &demo.project, "Needs t3", "", "w1", None, &[t3.id], None).unwrap();
    demo.board.task_cancel(&demo.chief, &demo.project, t3.id, Some("dropped")).unwrap();
    let notes = demo.board.ledger().unread_for_member(member_of(&demo.chief).id).unwrap();
    assert!(
        notes.iter().any(|m| m.body.contains(&task_label(dep_on_t3.id)) && m.body.contains("still needs it")),
        "{notes:?}"
    );
}

#[test]
fn cancelling_the_last_dependent_retires_the_warning_before_any_wakeup() {
    let demo = demo();
    let need = given(&demo);
    let Demo { board, project, chief, .. } = demo;
    let owner = member_of(&chief).id;
    let dep = board.task_new_with_needs(&chief, &project, "Depends", "", &[need.id], None).unwrap();
    board.task_cancel(&chief, &project, need.id, None).unwrap();
    let warning = board.next_unread(owner, None).unwrap().unwrap();
    board.task_cancel(&chief, &project, dep.id, None).unwrap();
    assert!(board.ledger().message(warning).unwrap().unwrap().read_at_ms.is_some());
    assert!(board.ledger().unread_for_member(owner).unwrap().is_empty());
    assert_eq!(board.waiting_for(owner, None).unwrap(), 0);
    assert_eq!(board.next_unread(owner, None).unwrap(), None);

    // An older store may still have the same warning unread.
    board.ledger().mark_unread(warning).unwrap();
    assert_eq!(board.newest_unread(owner, None).unwrap(), None);
    assert!(board.inbox(&chief, &project).unwrap().is_empty());
    let lead =
        board.member_add(&Caller::Person, &project, "lead1", MemberRole::Lead, "pi", None, &[], "pass-lead").unwrap();
    board.ledger().messages_transfer_to(&[warning], Some(lead.id)).unwrap();
    let removal = board.member_remove_with(&Caller::Person, &project, "lead1", None).unwrap();
    assert_eq!(removal.handed_over_messages, 0);
    assert!(board.ledger().message(warning).unwrap().unwrap().read_at_ms.is_some());
    board.ledger().messages_transfer_to(&[warning], None).unwrap();
    assert!(board.inbox(&Caller::Person, &project).unwrap().is_empty());
    assert!(board.ledger().message(warning).unwrap().unwrap().read_at_ms.is_some());
}

#[test]
fn cancelling_one_dependent_keeps_only_the_other_in_the_same_warning() {
    let demo = demo();
    let need = given(&demo);
    let Demo { board, project, chief, .. } = demo;
    let first = board.task_new_with_needs(&chief, &project, "First", "", &[need.id], None).unwrap();
    let second = board.task_new_with_needs(&chief, &project, "Second", "", &[need.id], None).unwrap();
    board.task_cancel(&chief, &project, need.id, None).unwrap();
    let warning = board.next_unread(member_of(&chief).id, None).unwrap().unwrap();
    board.task_cancel(&chief, &project, first.id, None).unwrap();
    let notes = board.inbox(&chief, &project).unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].id, warning);
    assert_eq!(
        notes[0].body,
        format!(
            "{} was cancelled, but {} still needs it and will wait until cancelled or its dependencies are edited.",
            task_label(need.id),
            task_label(second.id)
        )
    );
}

/// The notes the board wrote that a cancelled prerequisite is still needed, oldest first.
fn still_needed_notes(board: &Board, project: &Project) -> Vec<Message> {
    board.ledger().messages_of(project.id).unwrap().into_iter().filter(Board::is_cancel_note).collect()
}

/// `BCC-A2`: the two kinds of dependent of a cancelled task, each told truthfully. A feature's
/// unfinished tasks are cancelled with it, and none is named as still waiting; an unrelated
/// `--needs` dependent stays blocked, the notice says what releases it, and reassigning it to
/// another free member does not.
#[test]
fn a_cancelled_features_tasks_go_with_it_and_an_unrelated_dependent_is_told_truthfully() {
    let l = leads();
    let (board, project, chief) = (&l.board, &l.project, &l.chief);
    let feature = give_feature(board, chief, project, &l.lead, "Feature", "Build it.");
    let child = board.task_new(&l.lead, project, "Child", "First part.").unwrap();
    let grandchild = board.task_new_with_needs(&l.lead, project, "After child", "", &[child.id], None).unwrap();
    assert_eq!((child.parent_feature_id, grandchild.parent_feature_id), (Some(feature.id), Some(feature.id)));
    // Not of the feature: the Chief's, given to w1 and blocked in its line on the child.
    let unrelated =
        board.task_new_given_as(chief, project, "Unrelated", "Later.", "w1", None, &[child.id], None).unwrap();
    assert_eq!(unrelated.state, TaskState::Lined);

    let (_, cascaded) = board.task_cancel(chief, project, feature.id, None).unwrap();
    assert_eq!(cascaded.iter().map(|task| task.id).collect::<Vec<_>>(), [child.id, grandchild.id]);
    // The lead is told the feature's tasks went with it.
    let told: Vec<String> =
        l.unread_for(&l.lead).into_iter().filter(|m| m.task_id == Some(feature.id)).map(|m| m.body).collect();
    assert_eq!(
        told,
        [format!(
            "{} was cancelled, and with it its unfinished tasks {} and {}.",
            task_label(feature.id),
            task_label(child.id),
            task_label(grandchild.id)
        )]
    );
    // One notice, about the unrelated dependent alone: the cancelled grandchild waits for nothing.
    let notes = still_needed_notes(board, project);
    let bodies: Vec<&str> = notes.iter().map(|m| m.body.as_str()).collect();
    let expected = format!(
        "{} was cancelled, but {} still needs it and will wait until cancelled or its dependencies are edited.",
        task_label(child.id),
        task_label(unrelated.id)
    );
    assert_eq!(bodies, [expected.as_str()]);
    assert!(!expected.contains("reassigned"));
    assert_eq!(notes[0].to, Party::Member(member_of(&l.lead).id), "told to the cancelled task's owner, its lead");

    // Reassigning the blocked dependent to free w2 moves its holder only: still in line, still
    // needing the cancelled task, and nothing given to w2.
    let (lined, w2) = board.may_assign(chief, project, unrelated.id, "w2").unwrap();
    board.assigned(chief, &lined, &w2).unwrap();
    board.dispatch_all_free_slots(project.id).unwrap();
    let moved = board.reread(unrelated.id).unwrap();
    assert_eq!((moved.state, moved.assignee), (TaskState::Lined, Some(w2.id)));
    assert_eq!(board.ledger().task_dependencies_of(unrelated.id).unwrap(), [child.id]);
    assert!(l.unread_for(&l.w2).is_empty());
    assert_eq!(still_needed_notes(board, project).len(), 1);
}

/// `BCC-A2`: a notice an older board left unread in the old words ("…or reassigned.") is still
/// recognised; it is written again in the new words as it is read, or as its dependents change,
/// and retired once none waits. One already read keeps its words, byte for byte.
#[test]
fn an_unread_old_worded_cancel_notice_is_refreshed_or_retired_and_a_read_one_is_kept() {
    let legacy = |cancelled: &Task, waiting: &[&Task]| {
        let names: Vec<String> = waiting.iter().map(|task| task_label(task.id)).collect();
        format!(
            "{} was cancelled, but {} still needs it and will wait until cancelled or reassigned.",
            task_label(cancelled.id),
            text::and_list(&names)
        )
    };
    let setup = || {
        let demo = demo();
        let need = given(&demo);
        let first = demo.board.task_new_with_needs(&demo.chief, &demo.project, "First", "", &[need.id], None).unwrap();
        let second =
            demo.board.task_new_with_needs(&demo.chief, &demo.project, "Second", "", &[need.id], None).unwrap();
        demo.board.task_cancel(&demo.chief, &demo.project, need.id, None).unwrap();
        let notes = still_needed_notes(&demo.board, &demo.project);
        assert_eq!(notes.len(), 1);
        let warning = notes[0].id;
        // As a board from before `BCC-02` wrote it.
        demo.board.ledger().message_set_body(warning, &legacy(&need, &[&first, &second])).unwrap();
        (demo, need, first, second, warning)
    };

    // Read: written in the new words as it is delivered.
    let (demo, need, first, second, warning) = setup();
    let stored = |demo: &Demo| demo.board.ledger().message(warning).unwrap().unwrap();
    assert!(Board::is_cancel_note(&stored(&demo)));
    let delivered = demo.board.inbox(&demo.chief, &demo.project).unwrap();
    let new_words =
        text::cancelled_still_needed_body(&task_label(need.id), &[task_label(first.id), task_label(second.id)]);
    assert_eq!(delivered.iter().map(|m| (m.id, m.body.as_str())).collect::<Vec<_>>(), [(warning, new_words.as_str())]);
    assert_eq!(stored(&demo).body, new_words);
    assert!(stored(&demo).read_at_ms.is_some());

    // A dependent changes: unread, it names the one still waiting, in the new words; then, the
    // last one cancelled, it is retired unread by nobody.
    let (demo, need, first, second, warning) = setup();
    demo.board.task_cancel(&demo.chief, &demo.project, first.id, None).unwrap();
    assert_eq!(stored(&demo).body, text::cancelled_still_needed_body(&task_label(need.id), &[task_label(second.id)]));
    assert!(stored(&demo).read_at_ms.is_none());
    demo.board.task_cancel(&demo.chief, &demo.project, second.id, None).unwrap();
    assert!(stored(&demo).read_at_ms.is_some());
    assert!(demo.board.inbox(&demo.chief, &demo.project).unwrap().iter().all(|m| m.id != warning));

    // Read before: its old words stay, byte for byte, whatever its dependents do.
    let (demo, need, first, second, warning) = setup();
    demo.board.inbox(&demo.chief, &demo.project).unwrap();
    let old = legacy(&need, &[&first, &second]);
    demo.board.ledger().message_set_body(warning, &old).unwrap();
    let read_at = stored(&demo).read_at_ms;
    assert!(read_at.is_some());
    demo.board.task_cancel(&demo.chief, &demo.project, first.id, None).unwrap();
    demo.board.task_cancel(&demo.chief, &demo.project, second.id, None).unwrap();
    assert_eq!((stored(&demo).body, stored(&demo).read_at_ms), (old, read_at));
}

#[test]
fn continuing_a_deleted_task_suggests_starting_fresh() {
    let Demo { board, project, chief, .. } = demo();
    let error = board.task_new_after(&chief, &project, "Follow up", "", 99, None, &[], None).unwrap_err();
    assert!(matches!(error, BoardError::NotFound(_)));
    assert_eq!(error.to_string(), "T-99 is not on this board (if deleted, start a fresh task)");
}

/// Attach the prerequisite after work starts so the dependent can finish despite cancellation.
fn warn_about_two_dependents(l: &Leads, holder: &str) -> (Task, Task, Message) {
    let board = &l.board;
    let need = board.task_new(&l.chief, &l.project, "Needed", "").unwrap();
    let first = board.task_new_given(&l.chief, &l.project, "First", "", holder).unwrap();
    board.task_add_dependencies(&l.chief, &l.project, first.id, &[need.id]).unwrap();
    let second = board.task_new_with_needs(&l.chief, &l.project, "Second", "", &[need.id], None).unwrap();
    board.task_cancel(&l.chief, &l.project, need.id, None).unwrap();
    let warning = board.ledger().messages_of(l.project.id).unwrap().into_iter().find(Board::is_cancel_note).unwrap();
    assert!(warning.body.contains(&format!("{} and {}", task_label(first.id), task_label(second.id))));
    (first, second, warning)
}

#[test]
fn accepting_a_worker_result_updates_only_an_unread_cancel_warning() {
    for read_first in [false, true] {
        let l = leads();
        let (first, second, warning) = warn_about_two_dependents(&l, "w1");
        let stored = || l.board.ledger().message(warning.id).unwrap().unwrap();
        if read_first {
            assert_eq!(l.board.inbox(&l.chief, &l.project).unwrap()[0].id, warning.id);
        }
        let done = l.board.task_finish(&l.w1, Some(first.id), "done").unwrap();
        assert_eq!(done.state, TaskState::Done);
        assert_eq!(stored().body, warning.body);
        let task = l.board.may_accept(&l.chief, &l.project, first.id).unwrap();
        l.board.accepted(task.id).unwrap();
        if read_first {
            assert_eq!(stored().body, warning.body);
        } else {
            assert!(stored().read_at_ms.is_none());
            assert_eq!(stored().body, text::cancelled_still_needed_body("T-1", &[task_label(second.id)]));
        }
        l.board.task_cancel(&l.chief, &l.project, second.id, None).unwrap();
        assert!(stored().read_at_ms.is_some());
    }
}

#[test]
fn finishing_and_checking_a_feature_refreshes_an_unread_cancel_warning() {
    let l = leads();
    let (first, second, warning) = warn_about_two_dependents(&l, "lead1");
    let stored = || l.board.ledger().message(warning.id).unwrap().unwrap();
    let corrected = text::cancelled_still_needed_body("T-1", &[task_label(second.id)]);
    l.board.task_finish(&l.lead, Some(first.id), "done").unwrap();
    assert_eq!(stored().body, corrected);
    // A board from before the fix still has both names at check time.
    l.board.ledger().message_set_body(warning.id, &warning.body).unwrap();
    l.board.task_check(&l.chief, &l.project, first.id, "verified").unwrap();
    assert_eq!(stored().body, corrected);
    assert!(stored().read_at_ms.is_none());
}

#[test]
fn reading_an_older_cancel_warning_corrects_it() {
    let l = leads();
    let (first, second, warning) = warn_about_two_dependents(&l, "w1");
    l.board.ledger().task_set_state(first.id, TaskState::Finished, 1_000).unwrap();
    let delivered = l.board.inbox(&l.chief, &l.project).unwrap();
    assert_eq!(delivered[0].id, warning.id);
    assert_eq!(delivered[0].body, text::cancelled_still_needed_body("T-1", &[task_label(second.id)]));
    let stored = l.board.ledger().message(warning.id).unwrap().unwrap();
    assert_eq!(stored.body, delivered[0].body);
    assert!(stored.read_at_ms.is_some());
}

/// QM-A30: the hold a confirmed usage or credit refusal leaves on `task`'s own worker when it
/// has no backup, persisted through the ledger's own record operation (a task's fact keeps
/// `told` unset). No refusal pipeline runs here, and why later work waits is the host's to say.
fn held_on_member(board: &Board, task: &Task, kind: cf_ledger::RefusalKind) -> cf_ledger::MemberBlock {
    board
        .ledger()
        .member_block_record(
            task.assignee.unwrap(),
            Some(task.id),
            &cf_ledger::BlockEvidence { kind, heading: "Usage limit reached", at_ms: 1_000, provider_reset_ms: None },
        )
        .unwrap()
        .0
}

/// Every message written about `task`, in order: a hand-over, a re-brief or a second brief to
/// anyone adds one.
fn written_about(board: &Board, project: &Project, task: &Task) -> Vec<Message> {
    let all = board.ledger().messages_of(project.id).unwrap();
    all.into_iter().filter(|m| m.task_id == Some(task.id)).collect()
}

/// How many briefs of `task` were written into member `to`'s inbox.
fn briefs_to(board: &Board, project: &Project, task: &Task, to: i64) -> usize {
    let about = written_about(board, project, task);
    about.iter().filter(|m| m.kind == MessageKind::Task && m.to == Party::Member(to)).count()
}

/// QM-A30 (QM-A03): the one standard worker holds a task on hold, with no backup. Fresh tasks
/// routed to the standard workers wait in that slot's line in FIFO order while the light and
/// complex workers are free; a later pass gives them to nobody, and the held task, its fact and
/// what was written about it stay exactly as they were.
#[test]
fn manual_recovery_waits_in_fifo_order_without_downgrading() {
    let (board, project, lead) = tiered(&[
        ("w1", MemberRole::Worker, Tier::Standard, "pi"),
        ("w-light", MemberRole::Worker, Tier::Light, "pi"),
        ("w-complex", MemberRole::Worker, Tier::Complex, "pi"),
    ]);
    board.project_auto_quota_recovery(&Caller::Person, &project, false).unwrap();
    let id = |name: &str| board.ledger().member_by_name(project.id, name).unwrap().unwrap().id;
    let (w1, light, complex) = (id("w1"), id("w-light"), id("w-complex"));
    let routed =
        |title: &str| board.task_new_routed(&lead, &project, title, "", MemberRole::Worker, Tier::Standard).unwrap();
    let held = routed("Held");
    assert_eq!((held.state, held.assignee), (TaskState::Queued, Some(w1)));
    board.inbox(&board.caller(Some("p-w1")).unwrap(), &project).unwrap();
    let fact = held_on_member(&board, &held, cf_ledger::RefusalKind::Usage);
    let held = board.reread(held.id).unwrap();
    assert_eq!((held.state, held.assignee), (TaskState::Working, Some(w1)));
    let about_held = written_about(&board, &project, &held);
    assert_eq!(briefs_to(&board, &project, &held, w1), 1);
    let unchanged = || {
        assert_eq!(board.reread(held.id).unwrap(), held);
        assert_eq!(board.ledger().member_block(w1).unwrap().as_ref(), Some(&fact));
        assert_eq!(fact.task_id, Some(held.id));
        assert_eq!(written_about(&board, &project, &held), about_held);
        for free in [light, complex] {
            assert_eq!(board.ledger().open_task_of(free).unwrap(), None);
            assert!(board.ledger().member_block(free).unwrap().is_none());
        }
    };

    let fresh = routed("Fresh");
    let later = routed("Later");
    let standard = Some(Route { role: MemberRole::Worker, tier: Some(Tier::Standard), asked: None });
    for task in [&fresh, &later] {
        assert_eq!((task.state, task.assignee, task.route), (TaskState::Lined, None, standard));
        for member in [w1, light, complex] {
            assert_eq!(briefs_to(&board, &project, task, member), 0);
        }
    }
    assert!(fresh.lined_seq.unwrap() < later.lined_seq.unwrap());
    let line = board.ledger().waiting_for_a_slot(project.id).unwrap();
    assert_eq!(line.iter().map(|t| t.id).collect::<Vec<_>>(), [fresh.id, later.id]);
    assert_eq!(
        board.task_view(&fresh).unwrap().slot_wait,
        Some(cf_proto::SlotWait::Blocked { member: "w1".to_owned() })
    );
    unchanged();

    // A later ordinary pass of every slot gives the line to nobody and touches nothing.
    for member in [w1, light, complex] {
        board.give_next_in_line(member).unwrap();
    }
    assert_eq!(board.ledger().waiting_for_a_slot(project.id).unwrap(), line);
    for task in [&fresh, &later] {
        for member in [w1, light, complex] {
            assert_eq!(briefs_to(&board, &project, task, member), 0);
        }
    }
    unchanged();
}

/// QM-A30: with a second, free holder of the same role and tier, a fresh routed task goes to it
/// as routing gives it today, and only the fresh task: the held one stays with its member,
/// unmoved and untouched, and keeps that slot busy. Work after it waits in FIFO order and goes
/// to the second holder once its task is accepted; each brief is written once.
#[test]
fn qm04_a_free_second_holder_of_the_tier_takes_only_the_fresh_routed_task_never_the_held_one() {
    let (board, project, lead) = tiered(&[
        ("w1", MemberRole::Worker, Tier::Standard, "pi"),
        ("w2", MemberRole::Worker, Tier::Standard, "codex"),
    ]);
    let id = |name: &str| board.ledger().member_by_name(project.id, name).unwrap().unwrap().id;
    let (w1, w2) = (id("w1"), id("w2"));
    let routed =
        |title: &str| board.task_new_routed(&lead, &project, title, "", MemberRole::Worker, Tier::Standard).unwrap();
    let in_hand =
        |member: i64| -> Vec<i64> { board.ledger().open_tasks_of(member).unwrap().iter().map(|t| t.id).collect() };
    let held = routed("Held");
    assert_eq!((held.state, held.assignee), (TaskState::Queued, Some(w1)));
    board.inbox(&board.caller(Some("p-w1")).unwrap(), &project).unwrap();
    let fact = held_on_member(&board, &held, cf_ledger::RefusalKind::Credit);
    let held = board.reread(held.id).unwrap();
    assert_eq!((held.state, held.assignee), (TaskState::Working, Some(w1)));
    let about_held = written_about(&board, &project, &held);
    let unchanged = || {
        assert_eq!(board.reread(held.id).unwrap(), held);
        assert_eq!(board.ledger().member_block(w1).unwrap().as_ref(), Some(&fact));
        assert_eq!(fact.task_id, Some(held.id));
        assert!(board.ledger().member_block(w2).unwrap().is_none());
        assert_eq!(written_about(&board, &project, &held), about_held);
        assert_eq!((briefs_to(&board, &project, &held, w1), briefs_to(&board, &project, &held, w2)), (1, 0));
        assert_eq!(in_hand(w1), [held.id]);
    };

    let fresh = routed("Fresh");
    assert_eq!((fresh.state, fresh.assignee), (TaskState::Queued, Some(w2)));
    let fresh = board.reread(fresh.id).unwrap();
    assert_eq!((briefs_to(&board, &project, &fresh, w2), briefs_to(&board, &project, &fresh, w1)), (1, 0));
    assert_eq!(in_hand(w2), [fresh.id]);
    let later = routed("Later");
    assert_eq!((later.state, later.assignee), (TaskState::Lined, None));
    unchanged();

    // A later ordinary pass: no second brief, nothing moves, the next still waits.
    for member in [w1, w2] {
        board.give_next_in_line(member).unwrap();
    }
    assert_eq!(board.reread(fresh.id).unwrap(), fresh);
    assert_eq!((briefs_to(&board, &project, &fresh, w2), briefs_to(&board, &project, &fresh, w1)), (1, 0));
    let still = board.reread(later.id).unwrap();
    assert_eq!((still.state, still.assignee), (TaskState::Lined, None));
    unchanged();

    // The fresh task accepted: the next in line goes to w2, once, and never to the held slot.
    let w2_caller = board.caller(Some("p-w2")).unwrap();
    board.inbox(&w2_caller, &project).unwrap();
    board.task_finish(&w2_caller, Some(fresh.id), "done").unwrap();
    board.accepted(board.may_accept(&lead, &project, fresh.id).unwrap().id).unwrap();
    let given = board.reread(later.id).unwrap();
    assert_eq!((given.state, given.assignee), (TaskState::Queued, Some(w2)));
    for member in [w1, w2] {
        board.give_next_in_line(member).unwrap();
    }
    assert_eq!(board.reread(later.id).unwrap(), given);
    assert_eq!((briefs_to(&board, &project, &later, w2), briefs_to(&board, &project, &later, w1)), (1, 0));
    assert_eq!(in_hand(w2), [later.id]);
    unchanged();
}

#[test]
fn resting_stopped_and_blocked_members_are_skipped_independently() {
    let (board, project, lead) =
        tiered(&["w1", "w2", "w3", "w4"].map(|name| (name, MemberRole::Worker, Tier::Standard, "pi")));
    let id = |name| board.ledger().member_by_name(project.id, name).unwrap().unwrap().id;
    let new = |title| board.task_new_routed(&lead, &project, title, "", MemberRole::Worker, Tier::Standard).unwrap();
    let first = new("First");
    held_on_member(&board, &first, cf_ledger::RefusalKind::Credit);
    board.record_cooldown(id("w2"), 99_999, "model unavailable or moved").unwrap();
    board.ledger().member_set_stopped(id("w3"), true).unwrap();
    assert_eq!(new("Second").assignee, Some(id("w4")));
    let waiting = new("Waiting");
    assert_eq!(waiting.state, TaskState::Lined);
    board.clear_cooldown(id("w2")).unwrap();
    board.give_project_in_line(project.id).unwrap();
    assert_eq!(board.reread(waiting.id).unwrap().assignee, Some(id("w2")));
    assert_eq!(board.reread(first.id).unwrap().assignee, Some(id("w1")));
}

#[test]
fn quota_reservation_skips_a_sibling_but_keeps_named_assignments_in_its_line() {
    use MemberRole::Worker;
    use Tier::{Light, Standard};
    let (board, project, lead) =
        tiered(&[("a", Worker, Standard, "pi"), ("b", Worker, Standard, "codex"), ("c", Worker, Light, "pi")]);
    let board = board.with_quota_reserved(Arc::new(|m| m.name == "a"));
    let named = board.task_new_given(&lead, &project, "Named", "", "a").unwrap();
    let backlog = board.task_new(&lead, &project, "Assigned", "").unwrap();
    let (task, member) = board.may_assign(&Caller::Person, &project, backlog.id, "a").unwrap();
    let assigned = board.assigned(&Caller::Person, &task, &member).unwrap();
    for task in [&named, &assigned] {
        assert_eq!((task.state, task.assignee), (TaskState::Lined, Some(member.id)));
        assert_eq!(
            board.task_view(task).unwrap().slot_wait,
            Some(cf_proto::SlotWait::QuotaThreshold { member: "a".into() })
        );
        assert_eq!(briefs_to(&board, &project, task, member.id), 0);
    }

    let give = |title| board.task_new_routed(&lead, &project, title, "", Worker, Standard).unwrap();
    let first = give("Routed");
    assert_eq!(holder(&board, &first).as_deref(), Some("b"));
    let next = give("Wait");
    assert_eq!((next.state, next.assignee), (TaskState::Lined, None));
    assert_eq!(
        board.task_view(&next).unwrap().slot_wait,
        Some(cf_proto::SlotWait::Busy { member: "b".into(), holding: vec![task_label(first.id)] })
    );
}

#[test]
fn quota_fallback_requires_the_whole_tier_and_owner_permission() {
    use MemberRole::Worker;
    use Tier::{Complex, Critical, Standard};
    let (board, project, lead) = tiered(&[
        ("a", Worker, Critical, "pi"),
        ("b", Worker, Critical, "codex"),
        ("c", Worker, Complex, "pi"),
        ("d", Worker, Standard, "codex"),
    ]);
    let board = board.with_quota_reserved(Arc::new(|m| matches!(m.name.as_str(), "a" | "b")));
    board.project_auto_quota_recovery(&Caller::Person, &project, false).unwrap();
    let give = |title| board.task_new_routed(&lead, &project, title, "", Worker, Critical).unwrap();
    let waiting = give("Wait");
    assert_eq!((waiting.state, waiting.assignee), (TaskState::Lined, None));
    let reason = Some(cf_proto::SlotWait::QuotaThreshold { member: "a, b".into() });
    assert_eq!(board.task_view(&waiting).unwrap().slot_wait, reason);
    assert_eq!(board.task_views(project.id, std::slice::from_ref(&waiting)).unwrap()[0].slot_wait, reason);

    board.project_auto_quota_recovery(&Caller::Person, &project, true).unwrap();
    let released = board.reread(waiting.id).unwrap();
    assert_eq!(holder(&board, &released).as_deref(), Some("c"));
    assert_eq!(released.route.unwrap().asked, Some(Critical));
    let next = give("Next");
    assert_eq!(holder(&board, &next).as_deref(), Some("d"));
    assert_eq!(next.route.unwrap().asked, Some(Critical));
}

#[test]
fn quota_fallback_skips_a_resume_runner_for_blind_work() {
    use MemberRole::Worker;
    use Tier::{Complex, Light, Standard};
    let (board, project, lead) =
        tiered(&[("a", Worker, Complex, "pi"), ("b", Worker, Standard, "codex"), ("c", Worker, Light, "pi")]);
    let board = board
        .with_quota_reserved(Arc::new(|m| m.name == "a"))
        .with_names_conversation(Arc::new(|_, args| args.iter().any(|arg| arg == "--resume")));
    board.member_change(&Caller::Person, &project, "b", "codex", None, &["--resume".into(), "old".into()]).unwrap();
    let blind = board
        .task_new_routed_with_options(
            &lead,
            &project,
            "Fresh",
            "",
            Worker,
            Some(Complex),
            TaskNewOptions { blind: true, ..Default::default() },
        )
        .unwrap();
    assert_eq!(holder(&board, &blind).as_deref(), Some("c"));
    assert_eq!(blind.blind, Some(true));
    let ordinary = board.task_new_routed(&lead, &project, "Ordinary", "", Worker, Complex).unwrap();
    assert_eq!(holder(&board, &ordinary).as_deref(), Some("b"));
}

#[test]
fn quota_reservation_preserves_in_hand_work_and_its_continuation() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let Demo { board, project, chief, worker } = demo();
    let reserved = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&reserved);
    let board = board.with_quota_reserved(Arc::new(move |_| flag.load(Ordering::Relaxed)));
    let first = board.task_new_routed(&chief, &project, "Part 1", "", MemberRole::Worker, Tier::Standard).unwrap();
    let id = member_of(&worker).id;
    let ledger = board.ledger();
    ledger.conversation_set(id, Some(first.id), "pi", "original", 1_000).unwrap();
    let after = board.task_new_after(&chief, &project, "Part 2", "", first.id, None, &[], None).unwrap();
    let check = |state| {
        let task = board.reread(first.id).unwrap();
        assert_eq!(task.state, state);
        let messages = written_about(&board, &project, &task);
        board.dispatch_all_free_slots(project.id).unwrap();
        assert_eq!(board.reread(first.id).unwrap(), task);
        assert_eq!(written_about(&board, &project, &task), messages);
        assert_eq!(ledger.conversation_of(id, Some(first.id)).unwrap(), Some(("pi".into(), "original".into())));
        assert_eq!(board.reread(after.id).unwrap(), after);
        assert_eq!(ledger.task_dependencies_of(after.id).unwrap(), [first.id]);
        assert_eq!(board.task_view(&after).unwrap().slot_wait, None);
    };
    reserved.store(true, Ordering::Relaxed);
    check(TaskState::Queued);
    board.inbox(&worker, &project).unwrap();
    check(TaskState::Working);
    let question = board.ask(&worker, Some(first.id), "Proceed?").unwrap();
    check(TaskState::Waiting);
    board.answer(&chief, &project, question.id, "Yes").unwrap();
    board.inbox(&worker, &project).unwrap();
    board.task_finish(&worker, Some(first.id), "Done").unwrap();
    check(TaskState::Done);
    board.accepted(first.id).unwrap();
    let waiting = board.reread(after.id).unwrap();
    assert_eq!((waiting.state, waiting.assignee), (TaskState::Lined, Some(id)));
    assert_eq!(
        board.task_view(&waiting).unwrap().slot_wait,
        Some(cf_proto::SlotWait::QuotaThreshold { member: "w1".into() })
    );
    reserved.store(false, Ordering::Relaxed);
    board.dispatch_all_free_slots(project.id).unwrap();
    board.dispatch_all_free_slots(project.id).unwrap();
    let resumed = board.reread(after.id).unwrap();
    assert_eq!(
        (resumed.state, resumed.assignee, resumed.continue_from_task_id),
        (TaskState::Queued, Some(id), Some(first.id))
    );
    assert_eq!(ledger.earlier_conversation_for_task(id, first.id, "pi").unwrap().as_deref(), Some("original"));
    assert_eq!(briefs_to(&board, &project, &resumed, id), 1);
}

#[test]
fn quota_recovery_obeys_other_holds_and_dispatches_only_once() {
    use cf_proto::{Availability, NativeSpecStatus, SlotWait};
    let (board, project, lead) =
        tiered(&["a", "b", "c", "d"].map(|name| (name, MemberRole::Worker, Tier::Standard, "pi")));
    let board = board.with_quota_reserved(Arc::new(|_| true));
    let give = |name| board.task_new_given(&lead, &project, name, "", name).unwrap();
    let [stopped, blocked, paused] = ["b", "c", "d"].map(give);
    // The dependency must be skipped before "a" has a task in hand.
    let dependent = board.task_new_given_as(&lead, &project, "Dependent", "", "a", None, &[blocked.id], None).unwrap();
    let ready = give("a");
    let ledger = board.ledger();
    ledger.member_set_stopped(stopped.assignee.unwrap(), true).unwrap();
    let evidence = cf_ledger::BlockEvidence {
        kind: cf_ledger::RefusalKind::Usage,
        heading: "Usage limit reached",
        at_ms: 1_000,
        provider_reset_ms: None,
    };
    ledger.member_block_record(blocked.assignee.unwrap(), None, &evidence).unwrap();
    assert_eq!(board.task_view(&blocked).unwrap().slot_wait, Some(SlotWait::Blocked { member: "c".into() }));
    let spec = ledger
        .spec_create(&cf_ledger::NewProjectSpec {
            project_id: project.id,
            slug: "paused",
            title: "Paused",
            status: NativeSpecStatus::Paused,
            priority: cf_proto::NativeSpecPriority::High,
            objective: "",
            body_md: "",
            milestones_json: "[]",
            criteria: &[],
            now_ms: 1_000,
        })
        .unwrap();
    ledger.spec_link_task(project.id, spec.id, paused.id).unwrap();
    let board =
        board.with_quota_reserved(Arc::new(|_| false)).with_runtime_state(Arc::new(|_| Some(Availability::Paused)));
    board.dispatch_all_free_slots(project.id).unwrap();
    assert_eq!(board.reread(ready.id).unwrap(), ready);
    board.ledger().project_set_archived(project.id, Some(1_000)).unwrap();
    let board = board.with_runtime_state(Arc::new(|_| None));
    board.dispatch_all_free_slots(project.id).unwrap();
    assert_eq!(board.reread(ready.id).unwrap(), ready);
    board.ledger().project_set_archived(project.id, None).unwrap();
    board.dispatch_all_free_slots(project.id).unwrap();
    board.dispatch_all_free_slots(project.id).unwrap();
    assert_eq!(board.reread(ready.id).unwrap().state, TaskState::Queued);
    assert_eq!(briefs_to(&board, &project, &ready, ready.assignee.unwrap()), 1);
    for task in [stopped, blocked, paused, dependent] {
        assert_eq!(board.reread(task.id).unwrap(), task);
        assert_eq!(briefs_to(&board, &project, &task, task.assignee.unwrap()), 0);
    }
}

#[test]
fn quota_fallback_uses_nearest_tier_including_upward_when_no_lower_tier_exists() {
    use MemberRole::Worker;
    use Tier::{Critical, Standard};
    let (board, project, lead) =
        tiered(&[("w-std", Worker, Standard, "claude"), ("w-crit", Worker, Critical, "codex")]);
    board.project_auto_quota_recovery(&Caller::Person, &project, true).unwrap();
    let std_id = board.ledger().member_by_name(project.id, "w-std").unwrap().unwrap().id;
    let evidence = cf_ledger::BlockEvidence {
        kind: cf_ledger::RefusalKind::Usage,
        heading: "Usage limit reached",
        at_ms: 1_000,
        provider_reset_ms: Some(10_000),
    };
    board.ledger().member_block_record(std_id, None, &evidence).unwrap();

    // Standard is completely blocked and no lower tier exists: nearest fallback climbs to Critical.
    let task = board.task_new_routed(&lead, &project, "Needs fallback", "", Worker, Standard).unwrap();
    assert_eq!(holder(&board, &task).as_deref(), Some("w-crit"));
    assert_eq!(task.route, Some(Route { role: Worker, tier: Some(Critical), asked: Some(Standard) }));
}
