//! Threads: a board started beside another in its workspace, and what a fork's members are told.

use cf_ledger::{
    BlockEvidence, EarlierConversation, NewMemoryRecord, RefusalKind, SaidConversation, SaidCopy, SaidLine, Sayer,
    Switch,
};
use cf_proto::memory::{MemoryBasis, MemoryKind, MemoryLimitation, MemoryOrigin, MemoryScope, MemoryTopic};
use cf_proto::{NativeSpecPriority, RoutineSchedule, RoutineSpec, Withheld};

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
    staffed_on(&Arc::new(ManualClock::at(1_000)))
}

fn staffed_on(clock: &Arc<ManualClock>) -> (Board, Project) {
    let board = Board::new(Ledger::in_memory().unwrap(), clock.clone());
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

/// What was said in a member's own terminal, in the one conversation it is in.
fn said_in_terminal(board: &Board, member: &Member, lines: &[(Sayer, &str)]) {
    let lines: Vec<_> = lines.iter().map(|&(who, text)| (who, text, Some(1_000))).collect();
    let conversation = format!("conversation of {}", member.name);
    board.ledger().conversation_set(member.id, None, "pi", &conversation, 1_000).unwrap();
    recorded(board, member, ("pi", &conversation), &lines, None);
}

/// What a harness's record of a member's conversation says: who, what, and when where it gives a time.
fn recorded(
    board: &Board,
    member: &Member,
    (harness, conversation): (&str, &str),
    lines: &[(Sayer, &str, Option<u64>)],
    missing: Option<&str>,
) {
    let lines: Vec<SaidLine> =
        lines.iter().map(|&(who, text, at_ms)| SaidLine { id: 0, who, text: text.into(), at_ms }).collect();
    let copy = SaidCopy { member_id: member.id, harness, conversation, lines: Some(&lines), from_start: true, missing };
    board.ledger().said_copy(&copy, 1_000).unwrap();
}

/// A message as it stands on the board: read, unless it is one that waits; or kept back, and why.
fn posted(
    board: &Board,
    project: &Project,
    (from, to): (Party, Party),
    kind: MessageKind,
    body: &str,
    read: bool,
    withheld: Option<Withheld>,
) {
    let message = NewMessage {
        project_id: project.id,
        to,
        from,
        task_id: None,
        kind,
        body,
        reply_to: None,
        subject_member_id: None,
    };
    let id = board.ledger().message_add(&message, board.now()).unwrap().id;
    if read {
        board.ledger().mark_read(&[id], board.now()).unwrap();
    }
    board.ledger().message_set_withheld(id, withheld).unwrap();
}

/// The user writes to a member, which reads it.
fn told_by_user(board: &Board, project: &Project, name: &str, body: &str) {
    let to = Party::Member(named(board, project, name).id);
    posted(board, project, (Party::Person, to), MessageKind::Note, body, true, None);
}

/// What the member `name` of `thread` keeps of threads before its own, oldest first: each conversation, and
/// the copy of what was said in it.
fn frozen(board: &Board, thread: &Project, name: &str) -> Vec<(EarlierConversation, SaidConversation)> {
    let member = named(board, thread, name);
    let mut copies = board.ledger().said_of(member.id).unwrap();
    copies.retain(|copy| copy.frozen);
    let mut runs = board.ledger().earlier_conversations(member.id).unwrap();
    runs.retain(|run| run.origin_thread.is_some());
    assert_eq!(runs.len(), copies.len());
    runs.reverse();
    runs.into_iter()
        .map(|run| {
            let copy = copies.iter().position(|copy| Some(&copy.conversation) == run.name.as_ref()).unwrap();
            (run, copies.remove(copy))
        })
        .collect()
}

fn lines_of(copy: &SaidConversation) -> Vec<(Sayer, &str, Option<u64>)> {
    copy.lines.iter().map(|line| (line.who, line.text.as_str(), line.at_ms)).collect()
}

/// Everything the members of `thread` were given of another: what each keeps, and what each was told.
fn given_to(board: &Board, thread: &Project) -> String {
    let members = board.ledger().members(thread.id).unwrap();
    let kept = members.iter().flat_map(|member| board.ledger().said_of(member.id).unwrap());
    let lines = kept.flat_map(|copy| copy.lines).map(|line| line.text);
    let bodies = handovers(board, thread).into_iter().map(|(_, message)| message.body);
    lines.chain(bodies).collect::<Vec<_>>().join("\n")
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
fn a_thread_copies_the_team_and_the_settings_shares_memory_and_specs_and_only_a_fork_has_the_routines() {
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
    for n in 3..=11 {
        add(&format!("c{n}"), MemberRole::Counsel, None, &[]);
    }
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

        // What the project knows is every thread's; its routines go with a fork alone.
        assert_eq!(ledger.memory_list_project(thread.id).unwrap(), ledger.memory_list_project(source.id).unwrap());
        assert_eq!(
            ledger.spec_get_by_slug(thread.id, "auth").unwrap(),
            Some(ledger.spec_get_by_slug(source.id, "auth").unwrap().unwrap())
        );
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

/// A thread begins with the rules it is given, else with its source's as they are; a fork always with
/// its source's. They stay its own when that thread changes them or is removed.
#[test]
fn a_thread_begins_with_given_rules_or_its_sources_and_a_fork_with_its_sources() {
    let (board, project) = staffed();
    let rules = |all: &str| cf_proto::GlobalRules { all: all.to_owned(), ..Default::default() };
    let rules_of = |thread: &Project| board.thread_rules(&YOU, thread).unwrap();
    let (_, of_source) = board.thread_rules_set(&YOU, &project, None, &rules("The source's.")).unwrap();

    let plain = thread_of(&board, &project, "Plain", false).unwrap().0;
    assert_eq!(rules_of(&plain), of_source);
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
    assert_eq!((rules_of(&fork), fork.forked_from), (of_source.clone(), None));
    assert_eq!(rules_of(&plain), of_source);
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
        told_by_user(&board, &project, name, &format!("Board request to {name}."));
    }
    let passes = passes_for(&board, &project, "Billing");
    let start = ThreadStart { active_specs: Some("- auth (active, 1/3): Auth"), ..asked("Billing", true, &passes) };
    let (thread, _) = board.project_thread_start(&YOU, &project, &start).unwrap();
    let told_to = handovers(&board, &thread);
    // Not `c2`, of whom nothing is recorded, nor the worker.
    assert_eq!(told_to.iter().map(|(to, _)| to.as_str()).collect::<Vec<_>>(), ["chief", "lead", "c1"]);

    let opens = "of a new thread, forked from \"Demo\" at 1970-01-01 00:00 UTC. It is a board of its own";
    let at = "1970-01-01 00:00 UTC";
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
        let first = format!(
            "The last 2 of 2 exchanges with you there, oldest first:\n\
             - {at}, the user: \"Terminal request to {name}.\"\n  You: \"Terminal reply of {name}.\"\n"
        );
        let last = format!("- {at}, the user (not answered there): \"Board request to {name}.\"\n");
        // A Counsel keeps nothing, and is told its last exchange alone.
        let keeps = name != "c1";
        let own = if keeps { first + &last } else { format!("The last exchange with you there:\n{last}") };
        assert!(body.contains(&own), "{own}\n{body}");
        assert_eq!(body.contains("is in your history here. Before you answer"), keeps, "{body}");
        assert_eq!(body.contains("You start fresh: what was said there is not in your history here."), !keeps);
        for other in ["chief", "lead", "c1", "w1"].iter().filter(|&&other| other != name) {
            assert!(!body.contains(&format!("to {other}.")) && !body.contains(&format!("of {other}.")), "{body}");
        }
        assert!(!body.contains("Tool output"), "{body}");
        // The Chief alone is told of the work, and nobody of messages that wait in the other thread.
        let is_chief = name == "chief";
        let specs = "--- End of the past record. ---\n\nActive specs:\n- auth (active, 1/3): Auth\n";
        assert_eq!(body.contains(specs), is_chief, "{body}");
        assert_eq!(body.contains("Open there when it was forked:\n- T-1 \"Say hi\" is with @w1"), is_chief, "{body}");
        assert!(!body.contains("in your board inbox") && !body.contains("You take over"), "{body}");
    }
    // It is the first thing each is brought.
    let forked_chief = board.caller(Some("Billing chief")).unwrap();
    board.say(&YOU, &thread, "chief", "Begin.").unwrap();
    assert_eq!(board.inbox(&forked_chief, &thread).unwrap()[0].kind, MessageKind::Handover);
}

/// The Chief keeps each of its conversations whole, the one a Switch ended and the one it is in, as one record
/// of what was said in its terminal and on the board.
#[test]
fn a_forks_chief_keeps_its_conversations_there_each_merged_by_time() {
    let clock = Arc::new(ManualClock::at(1_000));
    let (board, project) = staffed_on(&clock);
    let ledger = board.ledger();
    let chief = named(&board, &project, "chief");
    let calls = board.caller(Some("p-chief")).unwrap();
    ledger.conversation_set(chief.id, None, "pi", "one", 1_000).unwrap();
    let said = [(Sayer::Person, "Terminal 1.", Some(1_050)), (Sayer::Agent, "Terminal 2.", Some(1_200))];
    recorded(&board, &chief, ("pi", "one"), &said, Some("its end was not read"));
    clock.advance(100);
    told_by_user(&board, &project, "chief", "Board 1.");
    clock.advance(200);
    board.say(&calls, &project, PERSON, "Board 2.").unwrap();
    clock.advance(700);
    let switching = Switching {
        to: runs_on("codex"),
        from_words: "Pi",
        to_words: "Codex",
        from_model: Some("Opus"),
        from_effort: Some("high"),
        cut: true,
        cut_began_ms: None,
        read_in_cut_turn: None,
        cut_by: text::CutBy::Switch,
        skip_history: false,
        active_specs: None,
        had_outgoing_session: true,
    };
    board.member_switch(chief.id, &switching).unwrap();
    ledger.conversation_set(chief.id, None, "codex", "two", 2_100).unwrap();
    ledger.conversation_launched(chief.id, None, Some("GPT"), Some("low"), 2_100).unwrap();
    recorded(&board, &chief, ("codex", "two"), &[(Sayer::Agent, "Terminal 3.", Some(2_200))], None);
    clock.advance(300);
    told_by_user(&board, &project, "chief", "Board 3.");
    clock.advance(700);

    let thread = thread_of(&board, &project, "Billing", true).unwrap().0;
    let kept = frozen(&board, &thread, "chief");
    let of = |n: usize, harness: &str, runs: (&str, &str), (began, ended): (u64, u64), cut| EarlierConversation {
        harness: harness.into(),
        name: Some(format!("fork:{}:{n}", thread.id)),
        model: Some(runs.0.into()),
        effort: Some(runs.1.into()),
        began_at_ms: Some(began),
        ended_at_ms: ended,
        cut,
        task_id: None,
        origin_thread: Some("Demo".into()),
    };
    assert_eq!(
        kept.iter().map(|(run, _)| run.clone()).collect::<Vec<_>>(),
        [of(1, "pi", ("Opus", "high"), (1_000, 2_000), true), of(2, "codex", ("GPT", "low"), (2_100, 3_000), false)]
    );
    assert_eq!(
        lines_of(&kept[0].1),
        [
            (Sayer::Person, "Terminal 1.", Some(1_050)),
            (Sayer::Person, "Board 1.", Some(1_100)),
            (Sayer::Agent, "Terminal 2.", Some(1_200)),
            (Sayer::Agent, "Board 2.", Some(1_300)),
        ]
    );
    assert_eq!(
        lines_of(&kept[1].1),
        [(Sayer::Agent, "Terminal 3.", Some(2_200)), (Sayer::Person, "Board 3.", Some(2_300))]
    );
    // Why a record is not whole goes with it.
    assert_eq!(kept[0].1.missing.as_deref(), Some("its end was not read"));
    assert_eq!(kept[1].1.missing, None);
    // None of it is a message of the fork, whose one is the hand-over.
    assert_eq!(ledger.messages_of(thread.id).unwrap().len(), 1);
}

/// A conversation of a member's that ended, as its history holds it.
fn ended(board: &Board, member: &Member, (harness, name): (&str, Option<&str>), (began, ended): (u64, u64)) {
    let run = EarlierConversation {
        harness: harness.into(),
        name: name.map(str::to_owned),
        model: None,
        effort: None,
        began_at_ms: Some(began),
        ended_at_ms: ended,
        cut: false,
        task_id: None,
        origin_thread: None,
    };
    board.ledger().earlier_conversation_add(member.id, &run).unwrap();
}

/// What a member of a fork keeps, by conversation: its words, and what of it could not be copied.
fn kept_words(board: &Board, thread: &Project, name: &str) -> Vec<(Vec<String>, Option<String>)> {
    frozen(board, thread, name)
        .into_iter()
        .map(|(_, copy)| (copy.lines.into_iter().map(|line| line.text).collect(), copy.missing))
        .collect()
}

/// Left for another and taken up again: what was said in a conversation is kept in the order it was, and the
/// last exchange is the one held since.
#[test]
fn a_conversation_taken_up_again_is_kept_as_each_time_it_was_held() {
    let clock = Arc::new(ManualClock::at(1_500));
    let (board, project) = staffed_on(&clock);
    told_by_user(&board, &project, "chief", "On the board, at first.");
    for name in ["chief", "c1"] {
        let member = named(&board, &project, name);
        let words = [
            (Sayer::Person, "First asked.", Some(1_100)),
            (Sayer::Agent, "First answered.", Some(1_200)),
            (Sayer::Person, "Third asked.", Some(3_100)),
            (Sayer::Agent, "Third answered.", Some(3_200)),
        ];
        recorded(&board, &member, ("pi", "one"), &words, Some("its end was not read"));
        let words = [(Sayer::Person, "Second asked.", Some(2_100)), (Sayer::Agent, "Second answered.", Some(2_200))];
        recorded(&board, &member, ("pi", "two"), &words, None);
        ended(&board, &member, ("pi", Some("one")), (1_000, 2_000));
        ended(&board, &member, ("pi", Some("two")), (2_000, 3_000));
        board.ledger().conversation_set(member.id, None, "pi", "one", 3_000).unwrap();
    }
    clock.advance(2_500);

    let thread = thread_of(&board, &project, "Billing", true).unwrap().0;
    let words = |lines: &[&str]| lines.iter().map(|&line| line.to_owned()).collect::<Vec<_>>();
    assert_eq!(
        kept_words(&board, &thread, "chief"),
        [
            (words(&["First asked.", "First answered.", "On the board, at first."]), None),
            (words(&["Second asked.", "Second answered."]), None),
            (words(&["Third asked.", "Third answered."]), Some("its end was not read".to_owned())),
        ]
    );
    let told_to = handovers(&board, &thread);
    let at = "1970-01-01 00:00 UTC";
    let last = format!("- {at}, the user: \"Third asked.\"\n  You: \"Third answered.\"\n---");
    let second = format!("- {at}, the user: \"Second asked.\"\n  You: \"Second answered.\"\n");
    assert!(told(&told_to, "chief").contains(&(second + &last)), "{told_to:?}");
    assert!(told(&told_to, "c1").contains(&format!("The last exchange with you there:\n{last}")), "{told_to:?}");
}

/// What could not be copied is not lost in silence: why goes with each conversation, on to a fork of the fork, and
/// no hand-over says that nothing was said, or that all of it is there.
#[test]
fn a_fork_says_what_of_its_sources_conversations_could_not_be_copied() {
    let clock = Arc::new(ManualClock::at(1_000));
    let (board, project) = staffed_on(&clock);
    let ledger = board.ledger();
    let [chief, lead, c1] = ["chief", "lead", "c1"].map(|name| named(&board, &project, name));
    // Nothing of the only conversation of these could be read.
    for member in [&lead, &c1] {
        ledger.conversation_set(member.id, None, "pi", "lost", 1_000).unwrap();
        recorded(&board, member, ("pi", "lost"), &[], Some("its record was not found"));
    }
    // The Chief's: one its harness never named, in which it was told something on the board; one nothing was ever
    // copied of; one of which something was; and the one it is in, whose record was not found.
    ended(&board, &chief, ("codex", None), (1_000, 2_000));
    ended(&board, &chief, ("pi", Some("uncopied")), (2_000, 3_000));
    ended(&board, &chief, ("pi", Some("partly")), (3_000, 4_000));
    recorded(&board, &chief, ("pi", "partly"), &[(Sayer::Person, "Typed.", Some(3_500))], Some("its end was not read"));
    ledger.conversation_set(chief.id, None, "claude", "gone", 4_000).unwrap();
    recorded(&board, &chief, ("claude", "gone"), &[], Some("its record was not found"));
    told_by_user(&board, &project, "chief", "On the board, unnamed.");
    clock.advance(3_500);
    told_by_user(&board, &project, "chief", "On the board, gone.");
    clock.advance(1_000);

    let first = thread_of(&board, &project, "First", true).unwrap().0;
    clock.advance(1_000);
    let second = thread_of(&board, &first, "Second", true).unwrap().0;
    let kept = |lines: &[&str], why: &str| {
        (lines.iter().map(|&line| line.to_owned()).collect::<Vec<_>>(), Some(why.to_owned()))
    };
    let (uncopied, partly) = (
        "If anything was said with you there, it could not be copied. Your history here says why: `cf4 history`",
        "is in your history here, except what could not be copied: it says where that is. Before you answer",
    );
    for thread in [&first, &second] {
        assert_eq!(
            kept_words(&board, thread, "chief"),
            [
                kept(
                    &["On the board, unnamed."],
                    "nothing was copied of its terminal, as its harness had not named it: no record of it can be \
                     looked for"
                ),
                kept(&[], "it was not copied from its record"),
                kept(&["Typed."], "its end was not read"),
                kept(&["On the board, gone."], "nothing was copied of its terminal, as its record was not found"),
            ]
        );
        assert_eq!(kept_words(&board, thread, "lead"), [kept(&[], "its record was not found")]);
        let told_to = handovers(&board, thread);
        // A Counsel keeps nothing, and here nothing of it can be quoted either.
        assert_eq!(told_to.iter().map(|(to, _)| to.as_str()).collect::<Vec<_>>(), ["chief", "lead"]);
        assert!(told(&told_to, "chief").contains(partly), "{told_to:?}");
        assert!(told(&told_to, "lead").contains(uncopied), "{told_to:?}");
        assert!(told_to.iter().all(|(_, message)| !message.body.contains("there is recorded")), "{told_to:?}");
    }

    // A Chief with nothing else, and a Counsel with an exchange before what is missing.
    let (board, project) = staffed();
    let [chief, c1] = ["chief", "c1"].map(|name| named(&board, &project, name));
    for member in [&chief, &c1] {
        board.ledger().conversation_set(member.id, None, "pi", "lost", 1_000).unwrap();
        recorded(&board, member, ("pi", "lost"), &[], Some("its record was not found"));
    }
    ended(&board, &c1, ("pi", Some("read")), (100, 200));
    recorded(&board, &c1, ("pi", "read"), &[(Sayer::Person, "Review it.", Some(150))], None);
    let told_to = handovers(&board, &thread_of(&board, &project, "Billing", true).unwrap().0);
    let body = told(&told_to, "chief");
    assert!(body.contains(uncopied) && !body.contains("there is recorded"), "{body}");
    let body = told(&told_to, "c1");
    assert!(body.contains("\"Review it.\"") && body.contains("there may be more than is quoted above."), "{body}");
}

/// A member in no terminal yet may have been told things on the board: nothing of a terminal's is missing then.
#[test]
fn what_was_said_on_the_board_alone_is_all_there_is() {
    let (board, project) = staffed();
    told_by_user(&board, &project, "chief", "On the board.");
    let thread = thread_of(&board, &project, "Billing", true).unwrap().0;
    assert_eq!(kept_words(&board, &thread, "chief"), [(vec!["On the board.".to_owned()], None)]);
    let told_to = handovers(&board, &thread);
    assert!(told(&told_to, "chief").contains("is in your history here. Before you answer"), "{told_to:?}");
}

/// What a fork keeps is read by whoever may read its member, and not filtered again. None of this goes in.
#[test]
fn a_fork_is_given_nothing_unread_kept_back_or_another_members() {
    let (board, project) = staffed();
    let party = |name: &str| Party::Member(named(&board, &project, name).id);
    let (chief, lead, c1, w1) = (party("chief"), party("lead"), party("c1"), party("w1"));
    let post = |parties, kind, body: &str, read, withheld| {
        posted(&board, &project, parties, kind, &format!("LEAK {body}"), read, withheld);
    };
    for name in ["chief", "lead", "c1"] {
        let lines = [
            (Sayer::Person, format!("Asked of {name}.")),
            (Sayer::Tool, "LEAK tool".to_owned()),
            (Sayer::Reasoning, "LEAK reasoning".to_owned()),
            (Sayer::Summary, "LEAK summary".to_owned()),
            (Sayer::Agent, format!("Answered by {name}.")),
            (Sayer::Person, " \n".to_owned()),
            (Sayer::Person, text::POINTER.to_owned()),
            (Sayer::Person, text::POINTER_MCP.to_owned()),
        ];
        said_in_terminal(
            &board,
            &named(&board, &project, name),
            &lines.each_ref().map(|(who, text)| (*who, text.as_str())),
        );
        let own = party(name);
        post((Party::Person, own), MessageKind::Note, "unread", false, None);
        for (why, body) in
            [(Withheld::Pending, "pending"), (Withheld::Declined, "declined"), (Withheld::Replaced, "replaced")]
        {
            post((Party::Person, own), MessageKind::Note, &format!("{body} to it"), true, Some(why));
            post((own, Party::Person), MessageKind::Note, &format!("{body} from it"), true, Some(why));
        }
        post((Party::Board, own), MessageKind::Handover, "hand-over", true, None);
        post((Party::Board, own), MessageKind::Nudge, "nudge", true, None);
        post((Party::Board, own), MessageKind::Note, "round of the board's", true, None);
        post((w1, own), MessageKind::Result, "worker's result", true, None);
        post((own, w1), MessageKind::Note, "to a worker", true, None);
    }
    for (from, to) in [(c1, chief), (c1, lead), (lead, c1), (chief, c1)] {
        post((from, to), MessageKind::Note, "between members", true, None);
    }
    // A Coordinator's draft the user did not approve, and what the Chief wrote that it has not read.
    post((lead, chief), MessageKind::Note, "draft", false, Some(Withheld::Pending));
    post((chief, lead), MessageKind::Note, "unread of the Chief's", false, None);

    let thread = thread_of(&board, &project, "Billing", true).unwrap().0;
    let given = given_to(&board, &thread);
    assert!(!given.contains("LEAK") && !given.contains(text::POINTER) && !given.contains(text::POINTER_MCP), "{given}");
    for name in ["chief", "lead"] {
        let [(_, copy)] = &frozen(&board, &thread, name)[..] else { panic!("{name} keeps one") };
        let (asked, answered) = (format!("Asked of {name}."), format!("Answered by {name}."));
        assert_eq!(
            lines_of(copy),
            [(Sayer::Person, asked.as_str(), Some(1_000)), (Sayer::Agent, answered.as_str(), Some(1_000))]
        );
    }
    assert!(given.contains("Asked of c1.") && given.contains("Answered by c1."), "{given}");
}

/// A question that waits for the source's Chief is answered there, if it read it at all. The task it is about is
/// still told of.
#[test]
fn a_forks_chief_is_told_of_open_tasks_and_of_no_question() {
    let (board, project) = staffed();
    let [chief, w1] = ["chief", "w1"].map(|name| board.caller(Some(&format!("p-{name}"))).unwrap());
    let task = board.task_new_routed(&chief, &project, "Say hi", "Write hi.", MemberRole::Worker, Tier::Standard);
    board.inbox(&w1, &project).unwrap();
    board.ask(&w1, Some(task.unwrap().id), "LEAK to whom?").unwrap();
    let to_chief = Party::Member(member_of(&chief).id);
    posted(&board, &project, (Party::Person, to_chief), MessageKind::Question, "LEAK which store?", false, None);
    let waiting = board.ledger().unanswered_questions_to(member_of(&chief).id).unwrap();
    assert_eq!(waiting.len(), 2, "{waiting:?}");

    let told_of = |thread: &Project| told(&handovers(&board, thread), "chief").to_owned();
    let body = told_of(&thread_of(&board, &project, "Billing", true).unwrap().0);
    assert!(body.contains("Open there when it was forked:\n- T-1 \"Say hi\" is with @w1, "), "{body}");
    assert!(!body.contains("LEAK") && !body.contains("to answer"), "{body}");
    // Read or not.
    board.inbox(&chief, &project).unwrap();
    let body = told_of(&thread_of(&board, &project, "Search", true).unwrap().0);
    assert!(!body.contains("@w1 asks") && !body.contains("to answer"), "{body}");
}

/// A question closed with its deleted task was brought: it is not one kept back.
#[test]
fn a_fork_keeps_a_question_whose_task_was_deleted() {
    let (board, project) = staffed();
    let task = board.task_new(&YOU, &project, "Old", "Do it.").unwrap();
    let question = NewMessage {
        project_id: project.id,
        to: Party::Person,
        from: Party::Member(named(&board, &project, "chief").id),
        task_id: Some(task.id),
        kind: MessageKind::Question,
        body: "Which store?",
        reply_to: None,
        subject_member_id: None,
    };
    board.ledger().message_add(&question, 1_000).unwrap();
    board.ledger().task_delete(task.id, 1_000).unwrap();
    let thread = thread_of(&board, &project, "Billing", true).unwrap().0;
    let kept = frozen(&board, &thread, "chief");
    assert_eq!(lines_of(&kept[0].1), [(Sayer::Agent, "Which store?", Some(1_000))]);
}

/// The Coordinator keeps what the user and the Chief told it, each under its own name, and how its rounds
/// ended: never what a participant replied, and nothing of a round still open or a routine's.
#[test]
fn a_forks_coordinator_keeps_its_closed_rounds_and_no_participants_reply() {
    let clock = Arc::new(ManualClock::at(1_000));
    let (board, project) = staffed_on(&clock);
    let [chief, lead, c1, c2] =
        ["chief", "lead", "c1", "c2"].map(|name| board.caller(Some(&format!("p-{name}"))).unwrap());
    let ask = |question: &str| {
        let ask = ConsensusAsk { question: Some(question.into()), title: Some("Store".into()), ..Default::default() };
        board.consensus_ask(&lead, &project, &ask).unwrap().number
    };
    let reply = |round| {
        for who in [&c1, &c2] {
            board.inbox(who, &project).unwrap();
            board.consensus_reply(who, &project, Some(round), "LEAK a participant's reply").unwrap();
        }
        board.inbox(&lead, &project).unwrap();
    };

    told_by_user(&board, &project, "lead", "Ask them about the store.");
    clock.advance(100);
    board.say(&chief, &project, "lead", "The Chief wants it small.").unwrap();
    board.inbox(&lead, &project).unwrap();
    clock.advance(100);
    let closed = ask("SQLite or files?");
    reply(closed);
    board.consensus_close(&lead, &project, Some(closed), Some("SQLite, both say.")).unwrap();
    clock.advance(100);
    board.say(&lead, &project, PERSON, "It is SQLite.").unwrap();
    // One closed without a synthesis, one of a routine's, and one still open.
    let bare = ask("LEAK bare?");
    board.consensus_close(&lead, &project, Some(bare), None).unwrap();
    let routine = RoutineSpec {
        name: "LEAK routine".into(),
        prompt: "LEAK what is new?".into(),
        members: vec!["c1".into(), "c2".into()],
        coordinated: true,
        schedule: RoutineSchedule::on_demand(),
        timeout_minutes: 45,
        enabled: false,
    };
    let routine = board.routine_save(&YOU, &project, None, &routine).unwrap();
    let run = board.routine_run_now(&YOU, &project, routine.id).unwrap().last_run.unwrap().round.unwrap();
    reply(run);
    board.consensus_close(&lead, &project, Some(run), Some("LEAK of the routine")).unwrap();
    reply(ask("LEAK still open?"));

    let thread = thread_of(&board, &project, "Billing", true).unwrap().0;
    let [(_, copy)] = &frozen(&board, &thread, "lead")[..] else { panic!("the Coordinator keeps one") };
    assert_eq!(
        lines_of(copy),
        [
            (Sayer::Person, "Ask them about the store.", Some(1_000)),
            (Sayer::Chief, "The Chief wants it small.", Some(1_100)),
            (
                Sayer::Agent,
                "Consensus round 1, \"Store\"\nQuestion: SQLite or files?\nSynthesis: SQLite, both say.",
                Some(1_200)
            ),
            (Sayer::Agent, "It is SQLite.", Some(1_300)),
        ]
    );
    // What passed between the two is the Coordinator's alone: a Counsel may read the Chief's history.
    assert!(frozen(&board, &thread, "chief").is_empty());
    let given = given_to(&board, &thread);
    assert!(!given.contains("LEAK"), "{given}");
    let told_to = handovers(&board, &thread);
    let body = told(&told_to, "lead");
    let exchanges = "- 1970-01-01 00:00 UTC, the user: \"Ask them about the store.\"\n\
                     - 1970-01-01 00:00 UTC, the Chief: \"The Chief wants it small.\"\n  You: \"It is SQLite.\"\n";
    assert!(body.contains(exchanges), "{body}");
}

/// How a round ended is kept, and is no answer to what the user asked before it: neither in a fork, nor in a fork
/// of that one.
#[test]
fn a_synthesis_answers_no_request_it_came_after() {
    let clock = Arc::new(ManualClock::at(1_000));
    let (board, project) = staffed_on(&clock);
    let lead = board.caller(Some("p-lead")).unwrap();
    told_by_user(&board, &project, "lead", "Which licence is it under?");
    clock.advance(100);
    let ask = ConsensusAsk { question: Some("SQLite?".into()), title: Some("Store".into()), ..Default::default() };
    board.consensus_ask(&lead, &project, &ask).unwrap();
    board.consensus_close(&lead, &project, None, Some("Yes.\nBoth say so.")).unwrap();
    let synthesis = "Consensus round 1, \"Store\"\nQuestion: SQLite?\nSynthesis: Yes.\nBoth say so.";
    let not_answered = "The last exchange with you there:\n- 1970-01-01 00:00 UTC, the user (not answered there): \
                        \"Which licence is it under?\"\n---";

    let first = thread_of(&board, &project, "First", true).unwrap().0;
    let second = thread_of(&board, &first, "Second", true).unwrap().0;
    for thread in [&first, &second] {
        let words = vec!["Which licence is it under?".to_owned(), synthesis.to_owned()];
        assert_eq!(kept_words(&board, thread, "lead"), [(words, None)]);
        let told_to = handovers(&board, thread);
        let body = told(&told_to, "lead");
        assert!(body.contains(not_answered) && !body.contains("Consensus round 1"), "{body}");
    }
}

/// A harness that gives no times: its record first, and then what was on the board.
#[test]
fn a_record_without_times_is_kept_before_what_was_on_the_board() {
    let (board, project) = staffed();
    let chief = named(&board, &project, "chief");
    told_by_user(&board, &project, "chief", "On the board.");
    board.ledger().conversation_set(chief.id, None, "pi", "one", 1_000).unwrap();
    let said = [(Sayer::Person, "First.", None), (Sayer::Agent, "Second.", None)];
    recorded(&board, &chief, ("pi", "one"), &said, None);
    let thread = thread_of(&board, &project, "Billing", true).unwrap().0;
    let kept = frozen(&board, &thread, "chief");
    assert_eq!(
        lines_of(&kept[0].1),
        [
            (Sayer::Person, "First.", None),
            (Sayer::Agent, "Second.", None),
            (Sayer::Person, "On the board.", Some(1_000))
        ]
    );
    let told_to = handovers(&board, &thread);
    assert!(told(&told_to, "chief").contains("\n- the user: \"First.\"\n  You: \"Second.\"\n"), "{told_to:?}");
}

/// Grok times what it was asked and not its replies: what was asked last in its terminal comes after what was
/// said on the board before it, however much that was.
#[test]
fn a_record_that_times_only_what_was_asked_is_merged_by_time() {
    let clock = Arc::new(ManualClock::at(1_000));
    let (board, project) = staffed_on(&clock);
    let notes: Vec<String> = (1..=6).map(|n| format!("Board note {n}.")).collect();
    for note in &notes {
        for name in ["chief", "c1"] {
            told_by_user(&board, &project, name, note);
        }
        clock.advance(100);
    }
    for name in ["chief", "c1"] {
        let member = named(&board, &project, name);
        board.ledger().conversation_set(member.id, None, "grok", "one", 500).unwrap();
        let said = [
            (Sayer::Person, "Asked first.", Some(900)),
            (Sayer::Agent, "Answered first.", None),
            (Sayer::Person, "Asked last.", Some(2_000)),
            (Sayer::Agent, "Answered last.", None),
        ];
        recorded(&board, &member, ("grok", "one"), &said, None);
    }
    clock.advance(1_000);

    let thread = thread_of(&board, &project, "Billing", true).unwrap().0;
    let mut in_order = vec!["Asked first.".to_owned(), "Answered first.".to_owned()];
    in_order.extend(notes);
    in_order.extend(["Asked last.".to_owned(), "Answered last.".to_owned()]);
    assert_eq!(kept_words(&board, &thread, "chief"), [(in_order, None)]);
    let told_to = handovers(&board, &thread);
    let last = "- 1970-01-01 00:00 UTC, the user: \"Asked last.\"\n  You: \"Answered last.\"\n---";
    let chief = told(&told_to, "chief");
    assert!(chief.contains("The last 6 of 8 exchanges") && chief.contains(last), "{chief}");
    assert!(chief.contains("Board note 2.") && !chief.contains("Board note 1."), "{chief}");
    let counsel = told(&told_to, "c1");
    assert!(counsel.contains(&format!("The last exchange with you there:\n{last}")), "{counsel}");
}

/// A regular Counsel starts fresh: it keeps nothing, and is told its last exchange where it had one.
#[test]
fn a_forks_regular_counsels_keep_nothing() {
    let (board, project) = staffed();
    let words = [
        (Sayer::Person, "Older."),
        (Sayer::Agent, "Old answer."),
        (Sayer::Person, "Review the schema."),
        (Sayer::Agent, "Shall I?"),
        (Sayer::Person, "Go ahead."),
        (Sayer::Agent, "It is sound."),
    ];
    said_in_terminal(&board, &named(&board, &project, "c1"), &words);
    let thread = thread_of(&board, &project, "Billing", true).unwrap().0;
    for name in ["c1", "c2"] {
        let copy = named(&board, &thread, name);
        assert!(board.ledger().said_of(copy.id).unwrap().is_empty(), "{name}");
        assert!(board.ledger().earlier_conversations(copy.id).unwrap().is_empty(), "{name}");
    }
    let told_to = handovers(&board, &thread);
    assert_eq!(told_to.iter().map(|(to, _)| to.as_str()).collect::<Vec<_>>(), ["chief", "c1"]);
    let body = told(&told_to, "c1");
    // A short acknowledgment does not hide what was asked.
    let last = "The last exchange with you there:\n- 1970-01-01 00:00 UTC, the user: \"Review the schema.\" \
                (followed by \"Go ahead.\")\n  You: \"It is sound.\"\n---";
    assert!(body.contains(last) && body.contains("You start fresh") && !body.contains("cf4 history"), "{body}");
    assert!(!body.contains("Older.") && !body.contains("Old answer."), "{body}");
}

#[test]
fn a_new_thread_keeps_nothing_and_is_told_nothing() {
    let (board, project) = staffed();
    for name in ["chief", "lead", "c1"] {
        said_in_terminal(&board, &named(&board, &project, name), &[(Sayer::Person, "Look at it.")]);
    }
    let (new, members) = thread_of(&board, &project, "New", false).unwrap();
    assert!(board.ledger().messages_of(new.id).unwrap().is_empty());
    for member in members {
        assert!(board.ledger().said_of(member.id).unwrap().is_empty(), "{}", member.name);
        assert!(board.ledger().earlier_conversations(member.id).unwrap().is_empty(), "{}", member.name);
    }
}

#[test]
fn what_is_said_in_the_source_after_a_fork_does_not_reach_it() {
    let (board, project) = staffed();
    let chief = named(&board, &project, "chief");
    said_in_terminal(&board, &chief, &[(Sayer::Person, "Before.")]);
    let thread = thread_of(&board, &project, "Billing", true).unwrap().0;
    let copy = named(&board, &thread, "chief").id;
    let then = board.ledger().said_of(copy).unwrap();
    assert_eq!(then.len(), 1);
    said_in_terminal(&board, &chief, &[(Sayer::Person, "Before."), (Sayer::Person, "After.")]);
    told_by_user(&board, &project, "chief", "After, on the board.");
    assert_eq!(board.ledger().said_of(copy).unwrap(), then);
}

/// What a fork kept of its source goes on to a fork of it, as what that thread's was: whole, and there when
/// both threads are gone.
#[test]
fn a_fork_of_a_fork_keeps_what_each_thread_before_it_said() {
    let clock = Arc::new(ManualClock::at(1_000));
    let (board, project) = staffed_on(&clock);
    for name in ["chief", "lead"] {
        said_in_terminal(&board, &named(&board, &project, name), &[(Sayer::Person, "In Demo.")]);
    }
    clock.advance(1_000);
    let first = thread_of(&board, &project, "First", true).unwrap().0;
    // As it is forked, and after.
    told_by_user(&board, &first, "chief", "In First, at once.");
    clock.advance(1_000);
    told_by_user(&board, &first, "chief", "In First.");
    let second = thread_of(&board, &first, "Second", true).unwrap().0;
    let told_to = handovers(&board, &second);
    let quoted = ["of 3 exchanges", "\"In Demo.\"", "\"In First, at once.\"", "\"In First.\""];
    assert!(quoted.iter().all(|words| told(&told_to, "chief").contains(words)), "{told_to:?}");

    for gone in [&project, &first] {
        board.project_remove(&YOU, gone).unwrap();
    }
    let kept = |name: &str| {
        frozen(&board, &second, name)
            .iter()
            .map(|(run, copy)| {
                let lines: Vec<_> = copy.lines.iter().map(|line| line.text.clone()).collect();
                (run.name.clone().unwrap(), run.origin_thread.clone().unwrap(), lines)
            })
            .collect::<Vec<_>>()
    };
    let of = |n: usize, origin: &str, lines: &[&str]| {
        let lines: Vec<String> = lines.iter().map(|&line| line.to_owned()).collect();
        (format!("fork:{}:{n}", second.id), origin.to_owned(), lines)
    };
    assert_eq!(kept("chief"), [of(1, "Demo", &["In Demo."]), of(2, "First", &["In First, at once.", "In First."])]);
    assert_eq!(kept("lead"), [of(1, "Demo", &["In Demo."])]);
}

#[test]
fn a_fork_that_is_refused_keeps_nothing() {
    let (board, project) = staffed();
    said_in_terminal(&board, &named(&board, &project, "chief"), &[(Sayer::Person, "Look at it.")]);
    let passes = passes_for(&board, &project, "Billing");
    // Too few, and one that is somebody's already, which fails in the middle of the team.
    let mut taken = passes.clone();
    taken[3] = "p-w1".to_owned();
    for passes in [&passes[1..], &taken] {
        assert!(board.project_thread_start(&YOU, &project, &asked("Billing", true, passes)).is_err());
    }
    assert_eq!(board.ledger().projects().unwrap().len(), 1);
    let newest = named(&board, &project, "w1").id;
    for id in newest + 1..newest + 11 {
        assert!(board.ledger().said_of(id).unwrap().is_empty());
        assert!(board.ledger().earlier_conversations(id).unwrap().is_empty());
    }
}

/// A hand-over holds at most 6,144 bytes, whatever was said and is open there: the newest exchange always, and
/// of the rest what fits, the oldest left out first.
#[test]
fn a_forks_hand_over_is_bounded_and_keeps_the_newest_exchange() {
    for (word, specs_lines) in [("r", 2), ("r", 80), ("語", 2), ("😀", 80)] {
        let (board, project) = staffed();
        for n in 1..=15 {
            board.task_new(&YOU, &project, &format!("Task {n} {}", word.repeat(80)), "Do it.").unwrap();
        }
        let said: Vec<(Sayer, String)> = (1..=50)
            .flat_map(|n| {
                let long = word.repeat(400);
                [(Sayer::Person, format!("request-{n:02} {long}")), (Sayer::Agent, format!("reply-{n:02} {long}"))]
            })
            .collect();
        let lines: Vec<_> = said.iter().map(|(who, text)| (*who, text.as_str())).collect();
        said_in_terminal(&board, &named(&board, &project, "chief"), &lines);
        let specs: Vec<String> =
            (0..specs_lines).map(|n| format!("- spec-{n:02} [active]: {}", word.repeat(60))).collect();
        let specs = specs.join("\n");
        let passes = passes_for(&board, &project, "Billing");
        let start = ThreadStart { active_specs: Some(&specs), ..asked("Billing", true, &passes) };
        let (thread, _) = board.project_thread_start(&YOU, &project, &start).unwrap();

        let told_to = handovers(&board, &thread);
        let body = told(&told_to, "chief");
        let case = format!("{word} with {specs_lines} specs: {} bytes\n{body}", body.len());
        assert!(body.len() <= 6_144, "{case}");
        let shown: Vec<u32> = (1..=50).filter(|n| body.contains(&format!("request-{n:02} "))).collect();
        assert!(!shown.is_empty() && shown.len() <= 6, "{case}");
        assert_eq!(shown, (51 - shown.len() as u32..=50).collect::<Vec<_>>(), "{case}");
        assert!(body.contains("reply-50 ") && body.contains(" more open items there\n---"), "{case}");
        assert!(body.contains("read it: `cf4 history`") && body.ends_with("asks of this thread."), "{case}");
        if (word, specs_lines) == ("r", 2) {
            assert!(shown.len() > 1 && body.contains(&specs), "{case}");
            assert!(body.contains("... and 9 more open items there\n"), "{case}");
        }
        assert_eq!(body.contains("- ... and more, left out here"), specs_lines == 80, "{case}");
        // All of it is in its history.
        assert_eq!(frozen(&board, &thread, "chief")[0].1.lines.len(), 100);
    }
}

/// What a fork keeps was said in another thread: the first Switch in it quotes none of it as this one's, and
/// says that there is history to read.
#[test]
fn a_switch_in_a_fork_quotes_nothing_of_its_source() {
    let (board, project) = staffed();
    let words = [(Sayer::Person, "Said in the source."), (Sayer::Agent, "Answered in the source.")];
    said_in_terminal(&board, &named(&board, &project, "chief"), &words);
    let fork = thread_of(&board, &project, "Fork", true).unwrap().0;
    let chief = board.caller(Some("Fork chief")).unwrap();
    let switching = Switching {
        to: runs_on("codex"),
        from_words: "Pi",
        to_words: "Codex",
        from_model: None,
        from_effort: None,
        cut: false,
        cut_began_ms: None,
        read_in_cut_turn: None,
        cut_by: text::CutBy::Switch,
        skip_history: false,
        active_specs: None,
        had_outgoing_session: false,
    };
    board.member_switch(member_of(&chief).id, &switching).unwrap();
    let switched = board.inbox(&chief, &fork).unwrap().remove(0);
    assert_eq!(switched.subject_member_id, Some(member_of(&chief).id));
    assert!(!switched.body.contains("in the source"), "{}", switched.body);
    assert!(switched.body.contains("Earlier recorded history is available"), "{}", switched.body);
}

#[test]
fn a_forks_chief_is_told_where_it_is_with_nothing_on_record() {
    let (board, project) = staffed();
    let fork = thread_of(&board, &project, "Fork", true).unwrap().0;
    let told_to = handovers(&board, &fork);
    assert_eq!(told_to.len(), 1, "{told_to:?}");
    let body = told(&told_to, "chief");
    let nothing =
        "---\nNothing the user and you said there is recorded.\n--- End of the past record. ---\n\nWait for what";
    assert!(body.contains(nothing), "{body}");
    assert!(!body.contains("Active specs") && !body.contains("Open there") && !body.contains("cf4 "), "{body}");
    assert!(frozen(&board, &fork, "chief").is_empty());

    // Forked in the middle of a turn, from a thread that is told by its project too.
    said_in_terminal(&board, &named(&board, &fork, "chief"), &[(Sayer::Person, "Add refunds."), (Sayer::Person, "ok")]);
    let again = thread_of(&board, &fork, "Again", true).unwrap().0;
    let told_to = handovers(&board, &again);
    let body = told(&told_to, "chief");
    assert!(body.contains("forked from \"Demo / Fork\""), "{body}");
    let at = "1970-01-01 00:00 UTC";
    let asked = format!("- {at}, the user: \"Add refunds.\"\n- {at}, the user (not answered there): \"ok\"\n");
    assert!(body.contains(&asked), "{body}");
}

/// What a fork was told of its source is nothing that was said in the fork: forked in its turn before
/// anyone used it, its Counsels have nothing to be told. Its Coordinator still has what it keeps.
#[test]
fn a_fork_nobody_used_has_nothing_to_tell_its_counsels() {
    let (board, project) = staffed();
    for name in ["lead", "c1"] {
        said_in_terminal(&board, &named(&board, &project, name), &[(Sayer::Person, "Look at it.")]);
    }
    let told_in = |thread: &Project| handovers(&board, thread).into_iter().map(|(to, _)| to).collect::<Vec<_>>();
    let unused = thread_of(&board, &project, "Unused", true).unwrap().0;
    assert_eq!(told_in(&unused), ["chief", "lead", "c1"]);
    assert_eq!(told_in(&thread_of(&board, &unused, "Again", true).unwrap().0), ["chief", "lead"]);

    // Once one of them is spoken to there, that one is told of it.
    told_by_user(&board, &unused, "c1", "And at this.");
    assert_eq!(told_in(&thread_of(&board, &unused, "Third", true).unwrap().0), ["chief", "lead", "c1"]);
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
    let spec = NativeSpecCreateInput {
        slug: "auth",
        title: "Auth",
        priority: NativeSpecPriority::High,
        objective: "",
        body_md: "",
        milestones: &[],
        criteria: &[],
    };
    board.native_spec_create(&YOU, &project, &spec).unwrap();
    for (of, heading) in [(&project, "# Specs of Demo\n"), (&thread, "# Specs of Demo / Billing\n")] {
        let bundle = board.native_spec_export(&YOU, of, None).unwrap();
        assert!(bundle.files[0].content.starts_with(heading), "{}", bundle.files[0].content);
    }
}

#[test]
fn what_came_from_another_thread_says_which_and_only_the_person_is_told_the_store() {
    let (board, project) = staffed();
    let thread = thread_of(&board, &project, "Billing", false).unwrap().0;
    let apart = board.ledger().project_add("apart", "Apart", "/work/demo", 1_000).unwrap();
    let chief = board.caller(Some("Billing chief")).unwrap();
    let store = |of: &Project, caller: &Caller| Board::project_view(of, caller).store_id;
    assert!(store(&project, &YOU).is_some());
    assert_eq!(store(&project, &YOU), store(&thread, &YOU));
    assert_ne!(store(&project, &YOU), store(&apart, &YOU));
    assert_eq!(store(&thread, &chief), None);

    let note = MemorySaveInput {
        kind: MemoryKind::Finding,
        topic: MemoryTopic::Test,
        summary: Some("The tests are slow."),
        basis: None,
        limitation: None,
        attempt: None,
        verdict: None,
        task_id: None,
        supersedes_seq: None,
    };
    board.memory_save(&chief, &thread, &note).unwrap();
    let auth = NativeSpecCreateInput {
        slug: "auth",
        title: "Auth",
        priority: NativeSpecPriority::High,
        objective: "",
        body_md: "",
        milestones: &[],
        criteria: &[],
    };
    board.native_spec_create(&chief, &thread, &auth).unwrap();
    board.native_spec_link_memory(&chief, &thread, "auth", 1).unwrap();
    let task = board.task_new_given(&YOU, &thread, "Build", "Do it.", "w1").unwrap();
    board.native_spec_link_task(&chief, &thread, "auth", task.id).unwrap();

    // The thread of the entry in a search and on the spec, the tasks the spec lists, and those elsewhere.
    let told = |of: &Project| {
        let found = board.memory_search(&YOU, of, &MemorySearchQuery::default()).unwrap();
        let spec = board.native_spec_get(&YOU, of, "auth").unwrap();
        let [hit] = &found.hits[..] else { panic!("{found:?}") };
        let [linked] = &spec.linked_memory[..] else { panic!("{spec:?}") };
        assert_eq!(hit.record.origin_thread, linked.origin_thread);
        (linked.origin_thread.clone(), spec.linked_tasks.len(), spec.tasks_elsewhere)
    };
    assert_eq!(told(&thread), (None, 1, 0));
    assert_eq!(told(&project), (Some("Billing".to_owned()), 0, 1));
    board.project_remove(&YOU, &thread).unwrap();
    assert_eq!(told(&project), (Some("Billing".to_owned()), 0, 0));
}
