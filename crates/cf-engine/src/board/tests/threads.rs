//! Threads: a board started beside another in its workspace, and what a fork's members are told.

use cf_ledger::{BlockEvidence, NewMemoryRecord, RefusalKind, SaidCopy, SaidLine, Sayer, Switch};
use cf_proto::memory::{MemoryBasis, MemoryKind, MemoryLimitation, MemoryOrigin, MemoryScope, MemoryTopic};
use cf_proto::{NativeSpecPriority, RoutineSchedule, RoutineSpec};

use super::*;

const YOU: Caller = Caller::Person;

/// A thread beside `source`, each member of its team copied on its own arguments. The copy's pass is
/// "<thread> <member>".
fn thread_of(board: &Board, source: &Project, name: &str, fork: bool) -> Result<(Project, Vec<Member>), BoardError> {
    let passes = passes_for(board, source, name);
    board.project_thread_start(&YOU, source, &asked(name, fork, &passes))
}

fn passes_for(board: &Board, source: &Project, name: &str) -> Vec<String> {
    let team = board.ledger().members(source.id).unwrap();
    team.iter().map(|member| format!("{name} {}", member.name)).collect()
}

fn asked<'a>(name: &'a str, fork: bool, passes: &'a [String]) -> ThreadStart<'a> {
    let args_of = &|member: &Member| member.args.clone();
    ThreadStart { name, description: None, fork, passes, args_of, active_specs: None, rules: None }
}

/// A project with a Chief, the Coordinator `lead`, the Counsels `c1` and `c2`, and the worker `w1`.
fn staffed() -> (Board, Project) {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let team = [
        spec("chief", MemberRole::Chief),
        MemberSpec { is_consensus_coordinator: true, ..spec("lead", MemberRole::Counsel) },
        MemberSpec { in_consensus: true, ..spec("c1", MemberRole::Counsel) },
        MemberSpec { in_consensus: true, ..spec("c2", MemberRole::Counsel) },
        spec("w1", MemberRole::Worker),
    ];
    let passes = team.iter().map(|member| format!("p-{}", member.name)).collect::<Vec<_>>();
    let project = board.project_start(&YOU, "/work/demo", Some("Demo"), &team, &passes).unwrap().0;
    (board, project)
}

fn named(board: &Board, project: &Project, name: &str) -> Member {
    board.ledger().member_by_name(project.id, name).unwrap().unwrap()
}

/// What was said in a member's own terminal.
fn said_in_terminal(board: &Board, member: &Member, lines: &[(Sayer, &str)]) {
    let lines: Vec<SaidLine> = lines
        .iter()
        .map(|(who, text)| SaidLine { id: 0, who: *who, text: (*text).into(), at_ms: Some(1_000) })
        .collect();
    let copy = SaidCopy {
        member_id: member.id,
        harness: "pi",
        conversation: &format!("conversation of {}", member.name),
        lines: Some(&lines),
        from_start: true,
        missing: None,
    };
    board.ledger().said_copy(&copy, 1_000).unwrap();
}

/// The hand-overs in a thread, by the member each is for.
fn handovers(board: &Board, thread: &Project) -> Vec<(String, Message)> {
    let messages = board.ledger().messages_of(thread.id).unwrap();
    messages.into_iter().map(|message| (board.party_name(message.to).unwrap(), message)).collect()
}

fn told<'a>(handovers: &'a [(String, Message)], name: &str) -> &'a str {
    &handovers.iter().find(|(to, _)| to == name).unwrap_or_else(|| panic!("{name} is told nothing")).1.body
}

fn refusal<T: std::fmt::Debug>(tried: Result<T, BoardError>) -> String {
    match tried {
        Err(BoardError::Refused(why)) => why,
        other => panic!("not refused: {other:?}"),
    }
}

/// Everything a project holds that a thread started from it could have changed.
fn kept(board: &Board, project: &Project) -> impl PartialEq + std::fmt::Debug {
    let ledger = board.ledger();
    (
        ledger.project(project.id).unwrap(),
        ledger.all_members_in_project(project.id).unwrap(),
        ledger.messages_of(project.id).unwrap(),
        ledger.tasks(project.id).unwrap(),
        ledger.memory_list_project(project.id).unwrap(),
        ledger.routines(project.id).unwrap(),
    )
}

#[test]
fn a_thread_copies_the_team_and_the_settings_and_only_a_fork_what_the_source_knows() {
    let (board, project) = staffed();
    let ledger = board.ledger();
    // More Counsels than a team may be given today, a retired role, one stopped, and one that left.
    let add = |name: &str, role, tier, args: &[&str]| {
        let args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
        let member = NewMember {
            project_id: project.id,
            name,
            role,
            harness: "codex",
            model: Some("m-1"),
            effort: Some("high"),
            model_name: Some("Model One"),
            args: &args,
            pass: &format!("p-{name}"),
            tier,
            roles: &[role],
        };
        ledger.member_add(&member, 1_000).unwrap()
    };
    add("c3", MemberRole::Counsel, None, &[]);
    add("c4", MemberRole::Counsel, None, &[]);
    add("c5", MemberRole::Counsel, None, &[]);
    add("c6", MemberRole::Counsel, None, &[]);
    add("ad1", MemberRole::Advisor, Some(Tier::Complex), &[]);
    let stopped = add("w2", MemberRole::Worker, Some(Tier::Light), &["--resume", "theirs", "--fast"]);
    ledger.member_set_stopped(stopped.id, true).unwrap();
    add("gone", MemberRole::Worker, Some(Tier::Complex), &[]);
    board.member_remove(&YOU, &project, "gone").unwrap();

    // What they are in the middle of, and what the project knows.
    let chief = named(&board, &project, "chief");
    ledger.conversation_set(chief.id, None, "pi", "own", 1_000).unwrap();
    ledger.member_cooldown_set(chief.id, 90_000, "rests").unwrap();
    let limit =
        BlockEvidence { kind: RefusalKind::Usage, heading: "At its limit", at_ms: 1_000, provider_reset_ms: None };
    ledger.member_block_record(chief.id, None, &limit).unwrap();
    let switch = Switch {
        harness: "codex".into(),
        model: None,
        effort: None,
        model_name: None,
        asked_at_ms: 1_000,
        skip_history: false,
    };
    ledger.switch_set(chief.id, &switch).unwrap();
    let chief_calls = board.caller(Some("p-chief")).unwrap();
    board.task_new_routed(&chief_calls, &project, "Say hi", "Write hi.", MemberRole::Worker, Tier::Standard).unwrap();
    ledger
        .memory_add(&NewMemoryRecord {
            project_id: project.id,
            author_id: Some(chief.id),
            author_name: "chief",
            author_role: "chief",
            created_at_ms: 1_000,
            origin: MemoryOrigin::Save,
            scope: MemoryScope::Project,
            source_task_id: None,
            kind: MemoryKind::Finding,
            topic: MemoryTopic::Test,
            summary: Some("The tests are slow."),
            limitation: MemoryLimitation::NoneStated,
            basis: MemoryBasis::Observed,
            task_outcome: None,
            attempt: None,
            verdict: None,
            supersedes_id: None,
        })
        .unwrap();
    let auth = NativeSpecCreateInput {
        slug: "auth",
        title: "Auth",
        priority: NativeSpecPriority::High,
        objective: "",
        body_md: "",
        milestones: &[],
        criteria: &[],
    };
    board.native_spec_create(&chief_calls, &project, &auth).unwrap();
    let routine = RoutineSpec {
        name: "Morning".into(),
        prompt: "What is new?".into(),
        members: vec!["c1".into(), "c2".into()],
        coordinated: true,
        schedule: RoutineSchedule::on_demand(),
        timeout_minutes: 45,
        enabled: false,
    };
    board.routine_save(&YOU, &project, None, &routine).unwrap();

    board.project_describe(&YOU, &project, "the source's own").unwrap();
    ledger.project_auto_quota_recovery(project.id, !project.auto_quota_recovery).unwrap();
    ledger.project_specs_set(project.id, Some(true), Some(".plans")).unwrap();
    let source = ledger.project(project.id).unwrap().unwrap();
    let team = ledger.members(source.id).unwrap();
    let before = kept(&board, &source);
    let without_resume = |member: &Member| match member.args.as_slice() {
        [first, ..] if first == "--resume" => Vec::new(),
        args => args.to_vec(),
    };

    for (name, fork) in [("Billing", false), ("Billing, again", true)] {
        let passes = passes_for(&board, &source, name);
        let start = ThreadStart {
            description: Some(" what it is for "),
            args_of: &without_resume,
            ..asked(name, fork, &passes)
        };
        let (thread, members) = board.project_thread_start(&YOU, &source, &start).unwrap();
        let expected = Project {
            id: thread.id,
            slug: if fork { "demo-billing-again" } else { "demo-billing" }.to_owned(),
            name: name.to_owned(),
            description: Some("what it is for".to_owned()),
            forked_from: fork.then(|| source.slug.clone()),
            created_at_ms: thread.created_at_ms,
            ..source.clone()
        };
        assert_eq!(thread, expected);

        // Each member still on the team, in order, as itself, on its own pass and not stopped.
        let copies: Vec<Member> = team
            .iter()
            .zip(&members)
            .zip(&passes)
            .map(|((member, copy), pass)| Member {
                id: copy.id,
                project_id: thread.id,
                pass: pass.clone(),
                role: member.role.effective(),
                roles: vec![member.role.effective()],
                args: without_resume(member),
                stopped: false,
                ..member.clone()
            })
            .collect();
        assert_eq!(members, copies);
        assert_eq!(ledger.all_members_in_project(thread.id).unwrap(), members);
        assert!(members.iter().all(|copy| team.iter().all(|member| member.id != copy.id)));
        assert_eq!(named(&board, &thread, "ad1").role, MemberRole::Architect);

        // Nothing its members were in the middle of.
        let copy = named(&board, &thread, "chief").id;
        assert_eq!(ledger.conversation_of(copy, None).unwrap(), None);
        assert!(ledger.member_cooldown_active(copy, 1_000).unwrap().is_none());
        assert!(ledger.member_block(copy).unwrap().is_none() && ledger.switch_of(copy).unwrap().is_none());
        assert!(ledger.tasks(thread.id).unwrap().is_empty());

        // What the project knows goes with a fork alone.
        let memory = ledger.memory_list_project(thread.id).unwrap();
        assert_eq!(memory.iter().filter_map(|entry| entry.summary.as_deref()).count(), usize::from(fork));
        assert_eq!(ledger.spec_get_by_slug(thread.id, "auth").unwrap().is_some(), fork);
        let routines = board.routine_list(&YOU, &thread).unwrap();
        assert_eq!(
            routines.iter().map(|copy| copy.routine.clone()).collect::<Vec<_>>(),
            vec![routine.clone(); usize::from(fork)]
        );
        assert_eq!(ledger.messages_of(thread.id).unwrap().len(), usize::from(fork), "the Chief's hand-over");
    }
    assert_eq!(kept(&board, &source), before, "the source stays as it was");
}

#[test]
fn a_thread_starts_beside_an_open_or_closed_project_and_not_beside_an_archived_one() {
    let (board, project) = staffed();
    let closed = board.project_close(&YOU, &project).unwrap();
    let (thread, _) = thread_of(&board, &closed, "From closed", true).unwrap();
    assert_eq!(thread.closed_at_ms, None, "the thread itself is open");
    assert_eq!(board.ledger().project(project.id).unwrap().unwrap(), closed);

    let archived = board.project_archive(&YOU, &project).unwrap();
    // Whatever the caller last read of it.
    for source in [&archived, &project] {
        let why = refusal(thread_of(&board, source, "From archived", false));
        assert_eq!(why, "Demo is archived; restore it first before starting a thread from it (cf4 project restore)");
    }
    let restored = board.project_restore(&YOU, &archived).unwrap();
    thread_of(&board, &restored, "From restored", false).unwrap();
}

/// A thread begins with the rules it is given, else with the Default ones; a fork with its source's as
/// they are, which stay its own when that thread changes them or is removed.
#[test]
fn a_thread_begins_with_given_or_default_rules_and_a_fork_with_its_sources() {
    let (board, project) = staffed();
    let rules = |all: &str| cf_proto::GlobalRules { all: all.to_owned(), ..Default::default() };
    let rules_of = |thread: &Project| board.thread_rules(&YOU, thread).unwrap();
    board.global_rules_set(&YOU, Some("By default."), &[]).unwrap();
    let (_, of_source) = board.thread_rules_set(&YOU, &project, None, &rules("The source's.")).unwrap();

    let plain = thread_of(&board, &project, "Plain", false).unwrap().0;
    assert_eq!(rules_of(&plain).rules, rules("By default."));
    for (name, given) in [("Given", rules("Given.")), ("None", rules(""))] {
        let passes = passes_for(&board, &project, name);
        let start = ThreadStart { rules: Some(&given), ..asked(name, false, &passes) };
        assert_eq!(rules_of(&board.project_thread_start(&YOU, &project, &start).unwrap().0).rules, given);
    }

    let passes = passes_for(&board, &project, "Fork");
    let given = rules("Given.");
    let start = ThreadStart { rules: Some(&given), ..asked("Fork", true, &passes) };
    let threads = board.ledger().projects().unwrap().len();
    assert!(refusal(board.project_thread_start(&YOU, &project, &start)).contains("a fork has the rules of the thread"));
    assert_eq!(board.ledger().projects().unwrap().len(), threads);

    let fork = thread_of(&board, &project, "Fork", true).unwrap().0;
    assert_eq!(rules_of(&fork), of_source);
    let expected = of_source.revision();
    board.thread_rules_set(&YOU, &project, expected.as_deref(), &rules("Changed since.")).unwrap();
    board.project_remove(&YOU, &project).unwrap();
    let fork = board.ledger().project(fork.id).unwrap().unwrap();
    assert_eq!((rules_of(&fork), fork.forked_from), (of_source, None));
}

#[test]
fn a_thread_that_is_refused_leaves_nothing_behind() {
    let (board, project) = staffed();
    let passes = passes_for(&board, &project, "Billing");
    let long_name = "n".repeat(NAME_MOST + 1);
    for (name, why) in [("  ", "some text"), ("two\nlines", "one line"), (long_name.as_str(), "at most 100 characters")]
    {
        let told = refusal(board.project_thread_start(&YOU, &project, &asked(name, false, &passes)));
        assert!(told.starts_with("a thread's name is ") && told.contains(why), "{told}");
    }
    for description in ["two\nlines".to_owned(), "d".repeat(DESCRIPTION_MOST + 1)] {
        let start = ThreadStart { description: Some(&description), ..asked("Billing", false, &passes) };
        assert!(refusal(board.project_thread_start(&YOU, &project, &start)).starts_with("a thread's description is "));
    }
    assert!(
        refusal(board.project_thread_start(&YOU, &project, &asked("Billing", false, &passes[1..]))).contains("pass")
    );
    // A pass that is somebody's already fails in the middle of the team.
    let mut taken = passes.clone();
    taken[3] = "p-w1".to_owned();
    assert!(board.project_thread_start(&YOU, &project, &asked("Billing", true, &taken)).is_err());
    let member = board.caller(Some("p-chief")).unwrap();
    let theirs = board.project_thread_start(&member, &project, &asked("Billing", false, &passes));
    assert!(matches!(theirs, Err(BoardError::NotAllowed(_))), "{theirs:?}");
    assert_eq!(board.ledger().projects().unwrap(), [project]);
}

#[test]
fn a_threads_short_name_is_its_projects_and_its_own() {
    let (board, project) = staffed();
    let slug = |name: &str| thread_of(&board, &project, name, false).unwrap().0.slug;
    assert_eq!(slug("Billing"), "demo-billing");
    // Named like its project it has the project's alone; one taken is counted on.
    assert_eq!(slug("Demo"), "demo-2");
    assert_eq!(slug("billing!"), "demo-billing-2");
    // A thread's threads are its workspace's.
    let billing = board.ledger().project_by_slug("demo-billing").unwrap().unwrap();
    let (refunds, _) = thread_of(&board, &billing, "Refunds", true).unwrap();
    assert_eq!((refunds.slug.as_str(), refunds.workspace_id), ("demo-refunds", project.workspace_id));
    assert_eq!(refunds.forked_from.as_deref(), Some("demo-billing"));
}

#[test]
fn a_thread_and_its_workspace_are_renamed_independently() {
    let (board, project) = staffed();
    let ledger = board.ledger();
    let names = |id: i64| {
        let project = ledger.project(id).unwrap().unwrap();
        (project.workspace_name, project.name)
    };
    let pair = |workspace: &str, thread: &str| (workspace.to_owned(), thread.to_owned());

    // Renaming the sole thread changes only the thread's name, leaving its workspace unchanged.
    board.project_rename(&YOU, &project, "Feature").unwrap();
    assert_eq!(names(project.id), pair("Demo", "Feature"));

    // Renaming the workspace updates the workspace name without overwriting the custom thread name.
    let project = ledger.project(project.id).unwrap().unwrap();
    assert_eq!(board.workspace_rename(&YOU, &project, "Shop").unwrap(), [project.id]);
    assert_eq!(names(project.id), pair("Shop", "Feature"));

    // With sibling threads: renaming a thread leaves the workspace name alone.
    let project = ledger.project(project.id).unwrap().unwrap();
    let billing = thread_of(&board, &project, "Billing", false).unwrap().0;
    let same = thread_of(&board, &project, "Shop", false).unwrap().0;
    board.project_rename(&YOU, &billing, "Refunds").unwrap();
    assert_eq!(names(billing.id), pair("Shop", "Refunds"));
    assert_eq!(names(project.id), pair("Shop", "Feature"));
    assert_eq!(names(same.id), pair("Shop", "Shop"));

    // Renaming the workspace from any of its threads updates only threads still matching the old workspace name,
    // keeping custom thread names intact, and returns every thread id.
    let other = started(&board, "/work/other", Some("Shop"), "p-other");
    let renamed = board.workspace_rename(&YOU, &billing, "  Store ").unwrap();
    assert_eq!(renamed.len(), 3);
    assert!([project.id, billing.id, same.id].iter().all(|id| renamed.contains(id)), "{renamed:?}");
    assert_eq!(names(project.id), pair("Store", "Feature"));
    assert_eq!(names(same.id), pair("Store", "Store"));
    assert_eq!(names(billing.id), pair("Store", "Refunds"));
    assert_eq!(names(other.id), pair("Shop", "Shop"), "another workspace of that name");

    // A sole untouched thread whose name still matches the old workspace name updates with the workspace.
    assert_eq!(board.workspace_rename(&YOU, &other, "Market").unwrap(), [other.id]);
    assert_eq!(names(other.id), pair("Market", "Market"));

    // By the rules of a project's name, and the person's alone.
    for name in ["", "two\nlines", &"n".repeat(NAME_MOST + 1)] {
        refusal(board.workspace_rename(&YOU, &project, name));
    }
    let member = board.caller(Some("p-chief")).unwrap();
    assert!(matches!(board.workspace_rename(&member, &project, "Theirs"), Err(BoardError::NotAllowed(_))));
    assert_eq!(names(project.id), pair("Store", "Feature"));
}

/// Each standing member is told its own past and nobody else's; those that take tasks are told nothing.
#[test]
fn a_fork_tells_each_standing_member_its_own_past_alone() {
    let (board, project) = staffed();
    let chief = board.caller(Some("p-chief")).unwrap();
    board.task_new_routed(&chief, &project, "Say hi", "Write hi.", MemberRole::Worker, Tier::Standard).unwrap();
    for name in ["chief", "lead", "c1", "w1"] {
        let words = [
            (Sayer::Person, format!("Terminal request to {name}.")),
            (Sayer::Tool, format!("Tool output of {name}.")),
            (Sayer::Agent, format!("Terminal reply of {name}.")),
        ];
        let lines = words.each_ref().map(|(who, text)| (*who, text.as_str()));
        said_in_terminal(&board, &named(&board, &project, name), &lines);
        board.say(&YOU, &project, name, &format!("Board request to {name}.")).unwrap();
    }
    let passes = passes_for(&board, &project, "Billing");
    let start = ThreadStart { active_specs: Some("- auth (active, 1/3): Auth"), ..asked("Billing", true, &passes) };
    let (thread, _) = board.project_thread_start(&YOU, &project, &start).unwrap();
    let told_to = handovers(&board, &thread);
    // Not `c2`, of whom nothing is recorded, nor the worker.
    assert_eq!(told_to.iter().map(|(to, _)| to.as_str()).collect::<Vec<_>>(), ["chief", "lead", "c1"]);

    let opens = "of a new thread, forked from \"Demo\" at 1970-01-01 00:00 UTC. It is a board of its own";
    for (name, who, ends) in [
        ("chief", "You are the Chief ", "Wait for what the user asks of this thread."),
        ("lead", "You are the Consensus Coordinator @lead ", "Wait until you are asked."),
        ("c1", "You are Counsel @c1 ", "Wait until you are asked."),
    ] {
        let (_, message) = told_to.iter().find(|(to, _)| to == name).unwrap();
        assert_eq!((message.kind, message.from), (MessageKind::Handover, Party::Board));
        assert_eq!((message.task_id, message.reply_to, message.subject_member_id), (None, None, None));
        assert!(message.read_at_ms.is_none() && message.withheld.is_none());
        let body = &message.body;
        assert!(body.starts_with(&format!("{who}{opens}")) && body.ends_with(ends), "{body}");
        for own in [
            format!("- The user's last message to you on its board (not answered there): \"Board request to {name}.\""),
            format!("- The user's last request in your terminal there: \"Terminal request to {name}.\""),
            format!("- Your last reply there: \"Terminal reply of {name}.\""),
        ] {
            assert!(body.contains(&own), "{own}\n{body}");
        }
        for other in ["chief", "lead", "c1", "w1"].iter().filter(|&&other| other != name) {
            assert!(!body.contains(&format!("to {other}.")) && !body.contains(&format!("of {other}.")), "{body}");
        }
        assert!(!body.contains("Tool output"), "{body}");
        // The Chief alone is told of the work, and nobody of messages that wait in the other thread.
        let is_chief = name == "chief";
        assert_eq!(body.contains("Active specs when it was forked:\n- auth (active, 1/3): Auth\n"), is_chief, "{body}");
        assert_eq!(body.contains("Open there when it was forked:\n- T-1 \"Say hi\" is with @w1"), is_chief, "{body}");
        assert!(!body.contains("in your board inbox") && !body.contains("You take over"), "{body}");
    }
    // It is the first thing each is brought.
    let forked_chief = board.caller(Some("Billing chief")).unwrap();
    board.say(&YOU, &thread, "chief", "Begin.").unwrap();
    assert_eq!(board.inbox(&forked_chief, &thread).unwrap()[0].kind, MessageKind::Handover);
}

#[test]
fn a_forks_chief_is_told_where_it_is_with_nothing_on_record_and_a_new_threads_nothing() {
    let (board, project) = staffed();
    let fork = thread_of(&board, &project, "Fork", true).unwrap().0;
    let told_to = handovers(&board, &fork);
    assert_eq!(told_to.len(), 1, "{told_to:?}");
    let body = told(&told_to, "chief");
    assert!(body.contains("- Nothing the user and you said there is recorded.\n\nWait for what"), "{body}");
    assert!(!body.contains("Active specs") && !body.contains("Open there"), "{body}");

    said_in_terminal(&board, &named(&board, &project, "c1"), &[(Sayer::Person, "Look at it.")]);
    let new = thread_of(&board, &project, "New", false).unwrap().0;
    assert!(handovers(&board, &new).is_empty());

    // Forked in the middle of a turn, from a thread that is told by its project too.
    said_in_terminal(&board, &named(&board, &fork, "chief"), &[(Sayer::Person, "Add refunds."), (Sayer::Person, "ok")]);
    let again = thread_of(&board, &fork, "Again", true).unwrap().0;
    let told_to = handovers(&board, &again);
    let body = told(&told_to, "chief");
    assert!(body.contains("forked from \"Demo / Fork\""), "{body}");
    assert!(body.contains("there (no reply recorded yet): \"Add refunds.\" (followed by \"ok\")"), "{body}");
}

/// What a fork was told of its source is nothing that was said in the fork: forked in its turn before
/// anyone used it, only its Chief is told where it is.
#[test]
fn a_fork_nobody_used_has_nothing_to_tell_its_counsels() {
    let (board, project) = staffed();
    for name in ["lead", "c1"] {
        said_in_terminal(&board, &named(&board, &project, name), &[(Sayer::Person, "Look at it.")]);
    }
    let told_in = |thread: &Project| handovers(&board, thread).into_iter().map(|(to, _)| to).collect::<Vec<_>>();
    let unused = thread_of(&board, &project, "Unused", true).unwrap().0;
    assert_eq!(told_in(&unused), ["chief", "lead", "c1"]);
    assert_eq!(told_in(&thread_of(&board, &unused, "Again", true).unwrap().0), ["chief"]);

    // Once one of them is spoken to there, that one is told of it.
    board.say(&YOU, &unused, "c1", "And at this.").unwrap();
    assert_eq!(told_in(&thread_of(&board, &unused, "Third", true).unwrap().0), ["chief", "c1"]);
}

/// More open work than a hand-over lists is counted where it is: in the other thread.
#[test]
fn a_forks_chief_is_told_how_much_more_is_open_there() {
    let (board, project) = staffed();
    for n in 1..=15 {
        board.task_new(&YOU, &project, &format!("Task {n}"), "Do it.").unwrap();
    }
    let fork = thread_of(&board, &project, "Fork", true).unwrap().0;
    let told_to = handovers(&board, &fork);
    assert!(told(&told_to, "chief").contains("- ... and 3 more open items there\n"), "{told_to:?}");
}

/// A Switch in a fork comes with a hand-over of its own, which does not say where the member is: what the
/// fork was told stays to be read after it, unread before the Switch or read in the turn the Switch cut.
#[test]
fn what_a_fork_is_told_outlives_an_early_switch() {
    for read_in_cut_turn in [false, true] {
        for skip_history in [false, true] {
            let (board, project) = staffed();
            let fork = thread_of(&board, &project, "Fork", true).unwrap().0;
            let chief = board.caller(Some("Fork chief")).unwrap();
            let handover = board.ledger().messages_of(fork.id).unwrap().remove(0);
            if read_in_cut_turn {
                assert_eq!(board.inbox(&chief, &fork).unwrap()[0].id, handover.id);
            }
            let switching = Switching {
                to: runs_on("codex"),
                from_words: "Pi",
                to_words: "Codex",
                from_model: None,
                from_effort: None,
                cut: read_in_cut_turn,
                cut_began_ms: read_in_cut_turn.then_some(1_000),
                read_in_cut_turn: read_in_cut_turn.then_some(handover.id),
                cut_by: text::CutBy::Switch,
                skip_history,
                active_specs: None,
                had_outgoing_session: false,
            };
            board.member_switch(member_of(&chief).id, &switching).unwrap();

            if !skip_history {
                let switched = board.inbox(&chief, &fork).unwrap().remove(0);
                assert_eq!(switched.subject_member_id, Some(member_of(&chief).id));
                let again = format!("{} from @board", message_label(handover.id));
                assert_eq!(switched.body.contains(&again), read_in_cut_turn, "{}", switched.body);
            }
            let read = board.inbox(&chief, &fork).unwrap();
            assert_eq!(read.iter().map(|message| message.id).collect::<Vec<_>>(), [handover.id]);
            assert_eq!((read[0].subject_member_id, read[0].withheld), (None, None));
            assert!(board.inbox(&chief, &fork).unwrap().is_empty());
        }
    }
}

/// A routine is copied with those it asks that are still there: with none left to name, it says so.
#[test]
fn a_forked_routine_that_asks_too_few_says_why_it_cannot_run() {
    let (board, project) = staffed();
    let routine = |name: &str, members: &[&str], coordinated| RoutineSpec {
        name: name.to_owned(),
        prompt: "What is new?".to_owned(),
        members: members.iter().map(|&name| name.to_owned()).collect(),
        coordinated,
        schedule: RoutineSchedule::on_demand(),
        timeout_minutes: 45,
        enabled: false,
    };
    for asked in [routine("Alone", &["c1"], false), routine("Together", &["c1", "c2"], true)] {
        board.routine_save(&YOU, &project, None, &asked).unwrap();
    }
    board.member_remove(&YOU, &project, "c1").unwrap();
    let fork = thread_of(&board, &project, "Fork", true).unwrap().0;
    let copied = board.routine_list(&YOU, &fork).unwrap();
    assert_eq!(copied.len(), 2);
    for copy in copied {
        assert!(!copy.routine.members.contains(&"c1".to_owned()), "{copy:?}");
        assert_eq!(copy.problem.as_deref(), Some("It asks too few Counsels: choose them again."), "{copy:?}");
        let why = refusal(board.routine_run_now(&YOU, &fork, copy.id));
        assert!(why.contains("It asks too few Counsels: choose them again."), "{why}");
    }
    // The source still names who left.
    let problem = board.routine_list(&YOU, &project).unwrap()[0].problem.clone();
    assert_eq!(problem.as_deref(), Some("@c1 is not asked: it left the team."));
}

#[test]
fn a_threads_exported_specs_are_headed_by_its_project_and_its_name() {
    let (board, project) = staffed();
    let thread = thread_of(&board, &project, "Billing", false).unwrap().0;
    for (of, heading) in [(&project, "# Specs of Demo\n"), (&thread, "# Specs of Demo / Billing\n")] {
        let spec = NativeSpecCreateInput {
            slug: "auth",
            title: "Auth",
            priority: NativeSpecPriority::High,
            objective: "",
            body_md: "",
            milestones: &[],
            criteria: &[],
        };
        board.native_spec_create(&YOU, of, &spec).unwrap();
        let bundle = board.native_spec_export(&YOU, of, None).unwrap();
        assert!(bundle.files[0].content.starts_with(heading), "{}", bundle.files[0].content);
    }
}
