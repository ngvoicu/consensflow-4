//! Projects and their team: starting, naming and changing them.

use super::*;

#[test]
fn each_taking_role_opens_with_its_own_prompt_and_asks_on_the_board() {
    // Each role that takes tasks opens with its own prompt, asks on the board when blocked, and is
    // given no shared-folder or Git rule.
    for role in MemberRole::TAKING {
        let brief = text::role_brief(role.word(), role, text::Channel::Cli);
        let opening = brief.lines().next().unwrap();
        assert!(
            opening.starts_with(&format!("You are **@{}**, ", role.word())) && opening.ends_with(" on this project."),
            "{brief}"
        );
        assert!(
            brief.contains("- When blocked or in need of a decision, run `cf4 ask \"<question>\"` and end your turn."),
            "{role:?}: {brief}"
        );
        assert!(!brief.to_lowercase().contains("git") && !brief.contains("## Shared folder"), "{role:?}: {brief}");
    }
}

#[test]
fn a_project_starts_with_one_chief_whoever_else_is_on_its_team() {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let passes = |n: usize| (0..n).map(|at| format!("pass-{at}")).collect::<Vec<_>>();
    let Err(BoardError::Refused(why)) =
        board.project_start(&you, "/work/a", None, &[spec("w1", MemberRole::Worker)], &passes(1))
    else {
        panic!("a project with no Chief")
    };
    assert!(why.contains("a project has one Chief"), "{why}");
    // Reviewers alone (no Chief) and Counsel alone are both refused.
    assert!(matches!(
        board.project_start(&you, "/work/a", None, &[spec("reviewer", MemberRole::Reviewer)], &passes(1)),
        Err(BoardError::Refused(_))
    ));
    assert!(matches!(
        board.project_start(&you, "/work/a", None, &[spec("counsel", MemberRole::Counsel)], &passes(1)),
        Err(BoardError::Refused(_))
    ));
    assert!(board.ledger().projects().unwrap().is_empty());

    // A Chief alone is a team, and so is one with a reviewer and a worker.
    let (alone, members) = board
        .project_start(&you, "/work/a", None, &[spec("chief", MemberRole::Chief)], &["pass-alone".into()])
        .unwrap();
    assert_eq!(board.ledger().chief(alone.id).unwrap().as_ref(), members.first());
    let (project, members) = board
        .project_start(
            &you,
            "/work/a",
            None,
            &[spec("chief", MemberRole::Chief), spec("reviewer", MemberRole::Reviewer), spec("w1", MemberRole::Worker)],
            &passes(3),
        )
        .unwrap();
    assert_eq!(board.ledger().chief(project.id).unwrap().as_ref(), members.first());
    // Up to 5 Counsels total; the 6th returns SlotTaken.
    let add_counsel = |n: usize| {
        let (name, pass) = (format!("counsel{n}"), format!("p-c{n}"));
        board.member_add(&you, &project, &name, MemberRole::Counsel, "pi", None, &[], &pass)
    };
    for n in 1..=5 {
        add_counsel(n).unwrap();
    }
    assert_eq!(add_counsel(6).unwrap_err().code(), "slot-taken");
}

#[test]
fn a_project_is_renamed_and_described_by_the_person_alone_and_keeps_its_short_name() {
    let demo = demo();
    let you = Caller::Person;
    let renamed = demo.board.project_rename(&you, &demo.project, "  The demo  ").unwrap();
    assert_eq!(renamed.name, "The demo");
    assert_eq!(renamed.workspace_name, demo.project.workspace_name);
    assert_eq!(
        Board::project_view(&renamed, &you).workspace,
        Some(cf_proto::WorkspaceRef { id: renamed.workspace_id, name: demo.project.workspace_name.clone() })
    );
    for member in [&demo.chief, &demo.worker] {
        let shown = Board::project_view(&renamed, member);
        assert_eq!(shown.name, "The demo");
        assert_eq!(shown.workspace, None);
    }
    // Its short name and its folder are what they were, and it is found by them as before.
    assert_eq!((renamed.slug.as_str(), renamed.dir.as_str()), ("demo", "/work/demo"));
    assert_eq!(demo.board.project_for(&you, Some("demo"), None).unwrap(), renamed);

    let described = demo.board.project_describe(&you, &renamed, " what it is for ").unwrap();
    assert_eq!(described.description.as_deref(), Some("what it is for"));
    // Left empty, it is taken away.
    let bare = demo.board.project_describe(&you, &described, "   ").unwrap();
    assert_eq!(bare.description, None);

    // A name is some text on one line, at most 100 characters; a description one line of
    // at most 200.
    for name in ["", "   ", "two\nlines", &"n".repeat(101)] {
        let refused = demo.board.project_rename(&you, &demo.project, name);
        assert!(matches!(refused, Err(BoardError::Refused(_))), "{name:?}: {refused:?}");
    }
    assert!(demo.board.project_rename(&you, &demo.project, &"n".repeat(100)).is_ok());
    for text in ["two\nlines", &"d".repeat(201)] {
        let refused = demo.board.project_describe(&you, &demo.project, text);
        assert!(matches!(refused, Err(BoardError::Refused(_))), "{text:?}: {refused:?}");
    }
    assert!(demo.board.project_describe(&you, &demo.project, &"d".repeat(200)).is_ok());

    // Neither is a member's to do.
    for member in [&demo.chief, &demo.worker] {
        assert!(matches!(demo.board.project_rename(member, &demo.project, "Theirs"), Err(BoardError::NotAllowed(_))));
        assert!(matches!(demo.board.project_describe(member, &demo.project, "theirs"), Err(BoardError::NotAllowed(_))));
    }
}

#[test]
fn no_member_is_told_what_the_person_wrote_of_a_project() {
    let demo = demo();
    let you = Caller::Person;
    let project = demo.board.project_describe(&you, &demo.project, "for me alone").unwrap();
    assert_eq!(Board::project_view(&project, &you).description.as_deref(), Some("for me alone"));
    for member in [&demo.chief, &demo.worker] {
        let shown = Board::project_view(&project, member);
        assert_eq!(shown.description, None);
        assert_eq!((shown.slug.as_str(), shown.name.as_str()), ("demo", "demo"));
    }
}

#[test]
fn a_member_is_changed_by_the_person_alone_and_keeps_who_it_is() {
    let demo = demo();
    let you = Caller::Person;
    let before = member_of(&demo.worker).clone();
    let args = vec!["--thinking".to_owned(), "low and slow".to_owned()];
    let after = demo.board.member_change(&you, &demo.project, "w1", "codex", Some("small"), &args).unwrap();
    assert_eq!(after, Member { harness: "codex".to_owned(), model: Some("small".to_owned()), args, ..before });
    // Its pass is the one it had: a terminal that runs is still its member's.
    assert_eq!(demo.board.caller(Some("pass-w1")).unwrap(), Caller::Member(after));

    assert!(matches!(
        demo.board.member_change(&demo.chief, &demo.project, "w1", "pi", None, &[]),
        Err(BoardError::NotAllowed(_))
    ));
    assert!(matches!(
        demo.board.member_change(&you, &demo.project, "nobody", "pi", None, &[]),
        Err(BoardError::NotFound(_))
    ));
}

/// A Save of what a member runs on takes no task begun out of its conversation, and keeps a
/// standing seat's own for its history when it goes to another harness.
#[test]
fn a_member_changed_keeps_its_begun_tasks_and_its_history() {
    let demo = demo();
    let (you, ledger) = (Caller::Person, demo.board.ledger());
    let (w1, chief) = (member_of(&demo.worker).id, member_of(&demo.chief).id);
    let task = given(&demo);
    demo.board.inbox(&demo.worker, &demo.project).unwrap();
    ledger.conversation_set(w1, Some(task.id), "pi", "task-1", 5).unwrap();
    ledger.conversation_launched(w1, Some(task.id), Some("m-1"), None, 5).unwrap();
    let before = (ledger.conversation_active(w1, Some(task.id)).unwrap(), ledger.messages_of(demo.project.id).unwrap());
    for (harness, model) in [("codex", "small"), ("codex", "large"), ("pi", "m-2")] {
        let change = demo.board.member_change(&you, &demo.project, "w1", harness, Some(model), &[]).unwrap();
        assert_eq!((change.harness.as_str(), change.model.as_deref()), (harness, Some(model)));
        let after =
            (ledger.conversation_active(w1, Some(task.id)).unwrap(), ledger.messages_of(demo.project.id).unwrap());
        assert_eq!(after, before);
    }
    assert!(ledger.earlier_conversations(w1).unwrap().is_empty());

    ledger.conversation_set(chief, None, "pi", "own-1", 5).unwrap();
    ledger.conversation_launched(chief, None, Some("m-1"), Some("high"), 5).unwrap();
    demo.board.member_change(&you, &demo.project, "chief", "pi", Some("m-2"), &[]).unwrap();
    assert_eq!(ledger.conversation_of(chief, None).unwrap(), Some(("pi".into(), "own-1".into())));
    demo.board.member_change(&you, &demo.project, "chief", "codex", None, &[]).unwrap();
    assert_eq!(ledger.conversation_of(chief, None).unwrap(), None);
    let kept = ledger.earlier_conversations(chief).unwrap();
    let [kept] = &kept[..] else { panic!("{kept:?}") };
    assert_eq!((kept.harness.as_str(), kept.name.as_deref(), kept.task_id), ("pi", Some("own-1"), None));
    assert_eq!((kept.model.as_deref(), kept.effort.as_deref(), kept.cut), (Some("m-1"), Some("high"), false));
}

#[test]
fn a_project_is_started_with_its_staff_or_not_at_all() {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let passes = |n: usize| (0..n).map(|at| format!("pass-{at}")).collect::<Vec<_>>();

    // A member that cannot be added takes the whole project with it.
    let bad = [spec("chief", MemberRole::Chief), spec("Not Plain", MemberRole::Worker)];
    assert!(matches!(board.project_start(&you, "/work/demo", None, &bad, &passes(2)), Err(BoardError::Refused(_))));
    let two_chiefs = [spec("chief", MemberRole::Chief), spec("other", MemberRole::Chief)];
    assert!(board.project_start(&you, "/work/demo", None, &two_chiefs, &passes(2)).is_err());
    let twice = [spec("w1", MemberRole::Worker), spec("w1", MemberRole::Worker)];
    assert!(board.project_start(&you, "/work/demo", None, &twice, &passes(2)).is_err());
    assert!(board.ledger().projects().unwrap().is_empty());

    // All of it, in the order given.
    let staff = [
        spec("chief", MemberRole::Chief),
        spec("w1", MemberRole::Worker),
        MemberSpec { tier: Some(Tier::Complex), ..spec("w2", MemberRole::Worker) },
    ];
    let (project, members) = board.project_start(&you, "/work/demo", Some("The demo"), &staff, &passes(3)).unwrap();
    assert_eq!((project.slug.as_str(), project.name.as_str()), ("the-demo", "The demo"));
    assert_eq!(
        members.iter().map(|member| (member.name.as_str(), member.role)).collect::<Vec<_>>(),
        [("chief", MemberRole::Chief), ("w1", MemberRole::Worker), ("w2", MemberRole::Worker)]
    );
    assert_eq!(board.ledger().members(project.id).unwrap(), members);
    assert_eq!(board.caller(Some("pass-1")).unwrap(), Caller::Member(members[1].clone()));

    // A team without a Chief starts nothing, and nothing is added to the project in that folder.
    let more = [spec("w3", MemberRole::Worker)];
    assert!(matches!(board.project_start(&you, "/work/demo", None, &more, &passes(1)), Err(BoardError::Refused(_))));
    assert_eq!(board.ledger().members(project.id).unwrap().len(), 3);
    assert_eq!(board.ledger().projects().unwrap().len(), 1);

    // A whole team started in that folder again is a project of its own beside the first: its
    // own short name, and its own members named as the first's are. The first stays as it was.
    let other_passes = (0..3).map(|at| format!("other-pass-{at}")).collect::<Vec<_>>();
    let (second, second_members) =
        board.project_start(&you, "/work/demo", Some("The demo"), &staff, &other_passes).unwrap();
    assert_eq!((second.slug.as_str(), second.dir.as_str()), ("the-demo-2", "/work/demo"));
    assert_ne!(second.id, project.id);
    assert_eq!(
        second_members.iter().map(|member| (member.name.as_str(), member.project_id)).collect::<Vec<_>>(),
        [("chief", second.id), ("w1", second.id), ("w2", second.id)]
    );
    assert_eq!(board.ledger().members(project.id).unwrap(), members);
    assert_eq!(board.ledger().project(project.id).unwrap().unwrap(), project);
    assert_eq!(board.caller(Some("other-pass-1")).unwrap(), Caller::Member(second_members[1].clone()));
    assert_eq!(board.caller(Some("pass-1")).unwrap(), Caller::Member(members[1].clone()));

    // The person's alone.
    assert!(matches!(
        board.project_start(&Caller::Member(members[0].clone()), "/work/other", None, &more, &passes(1)),
        Err(BoardError::NotAllowed(_))
    ));
}

#[test]
fn the_person_names_a_project_by_its_short_name_or_a_folder_inside_it() {
    // Folders that are there: a folder names a project by where it leads, and where a
    // folder leads is the system's to say.
    let tmp = tempfile::tempdir().unwrap();
    let root = cf_base::paths::canonical(tmp.path()).unwrap();
    for folder in ["work/demo/src/deep", "work/demo/tools/inner/src", "work/demolition", "work/other", "elsewhere/demo"]
    {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }
    let at = |folder: &str| root.join(folder).to_string_lossy().into_owned();
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let demo = started(&board, &at("work/demo"), None, "p-demo");
    board.member_add(&you, &demo, "w1", MemberRole::Worker, "pi", None, &[], "pass-w1").unwrap();
    let worker = board.caller(Some("pass-w1")).unwrap();
    let inner = started(&board, &at("work/demo/tools/inner"), Some("Inner Tool"), "p-inner");
    assert_eq!(inner.slug, "inner-tool");
    // A second project with the same name gets its own short name.
    let twin = started(&board, &at("elsewhere/demo"), None, "p-twin");
    assert_eq!(twin.slug, "demo-2");

    let named = |text: &str| {
        let resolved = Path::new(text)
            .is_absolute()
            .then(|| cf_base::paths::canonical(text).ok().filter(|p| p.is_dir()))
            .flatten();
        board.project_for(&you, Some(text), resolved.as_deref()).map(|p| p.slug)
    };
    assert_eq!(named("demo").unwrap(), "demo");
    assert_eq!(named(&at("work/demo/src/deep")).unwrap(), "demo");
    // The innermost project that holds the folder.
    assert_eq!(named(&at("work/demo/tools/inner/src")).unwrap(), "inner-tool");
    // `..` is taken where the folder leads, not as it is written.
    assert_eq!(named(&at("work/demo/tools/inner/..")).unwrap(), "demo");
    assert!(matches!(named(&at("work/other")), Err(BoardError::NotFound(_))));
    // A folder whose name only starts the same is not inside the project.
    assert!(matches!(named(&at("work/demolition")), Err(BoardError::NotFound(_))));

    // A folder that is not there names nothing, however it is written: under a
    // project, under a link whose end is gone, or across a file. It is never guessed.
    std::fs::write(root.join("work/demo/README"), "a file").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("elsewhere/gone"), root.join("work/demo/to-gone")).unwrap();
        std::os::unix::fs::symlink(root.join("work/demo/README"), root.join("work/other/guide")).unwrap();
        // Nor does a file, or a link to a file in another project.
        std::os::unix::fs::symlink(root.join("work/demo/tools/inner/src"), root.join("work/other/to-inner")).unwrap();
        assert_eq!(named(&at("work/other/to-inner")).unwrap(), "inner-tool", "a link to a folder leads there");
        for missing in [
            "work/demo/to-gone",
            "work/demo/to-gone/..",
            "work/other/guide/examples",
            "work/other/guide",
            "work/other/guide/",
        ] {
            match named(&at(missing)) {
                Err(BoardError::NotFound(why)) => assert!(why.contains("no folder is at"), "{missing}: {why}"),
                other => panic!("{missing}: {other:?}"),
            }
        }
    }
    for missing in ["work/demo/not-built-yet", "work/demo/README/x", "work/demo/README"] {
        match named(&at(missing)) {
            Err(BoardError::NotFound(why)) => assert!(why.contains("no folder is at"), "{missing}: {why}"),
            other => panic!("{missing}: {other:?}"),
        }
    }
    // A member's project is its own, whatever is named.
    assert_eq!(board.project_for(&worker, Some("inner-tool"), None).unwrap(), demo);
}

/// A folder is looked up, by the person alone, and nothing is written: its one project is given
/// back, a folder of none is not found, and one that several share names each and picks none.
#[test]
fn a_folder_is_looked_up_as_its_one_project_and_nothing_is_written() {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let looked_up = |caller: &Caller, dir: &str| {
        let store = || {
            let projects = board.ledger().projects().unwrap();
            let members: Vec<_> =
                projects.iter().map(|project| board.ledger().all_members_in_project(project.id).unwrap()).collect();
            (projects, members)
        };
        let before = store();
        let found = board.project_lookup(caller, dir);
        assert_eq!(store(), before, "a look-up writes nothing");
        found
    };
    match looked_up(&you, "/work/demo") {
        Err(BoardError::NotFound(why)) => {
            assert_eq!(why, "no project is in /work/demo; a new project requires a Chief: pass --harness <harness>")
        }
        other => panic!("{other:?}"),
    }

    let demo = started(&board, "/work/demo", None, "p-demo");
    let inner = started(&board, "/work/demo/inner", None, "p-inner");
    assert_eq!(looked_up(&you, "/work/demo").unwrap(), demo);
    // The folder itself, and not one above or below it.
    assert_eq!(looked_up(&you, "/work/demo/inner").unwrap(), inner);
    assert!(matches!(looked_up(&you, "/work/demo/src"), Err(BoardError::NotFound(_))));
    let chief = board.caller(Some("p-demo")).unwrap();
    assert!(matches!(looked_up(&chief, "/work/demo"), Err(BoardError::NotAllowed(_))));

    started(&board, "/work/demo", None, "p-demo-2");
    started(&board, "/work/demo", Some("Custom"), "p-custom");
    match looked_up(&you, "/work/demo") {
        Err(BoardError::Refused(why)) => assert_eq!(
            why,
            "multiple projects already share /work/demo: custom, demo, demo-2 — pass --new --harness <harness> to \
             create another project here, or use --project <slug>"
        ),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_folder_several_projects_share_is_named_by_short_name_and_a_deeper_project_still_wins() {
    let tmp = tempfile::tempdir().unwrap();
    let root = cf_base::paths::canonical(tmp.path()).unwrap();
    for folder in ["work/demo/src", "work/demo/tools/inner/src", "work/solo/src"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }
    let at = |folder: &str| root.join(folder).to_string_lossy().into_owned();
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let named = |text: &str| {
        let resolved = Path::new(text)
            .is_absolute()
            .then(|| cf_base::paths::canonical(text).ok().filter(|p| p.is_dir()))
            .flatten();
        board.project_for(&you, Some(text), resolved.as_deref()).map(|p| p.slug)
    };
    // One project in a folder is found from it and from below it, as before.
    started(&board, &at("work/solo"), None, "p-solo");
    assert_eq!(named(&at("work/solo")).unwrap(), "solo");
    assert_eq!(named(&at("work/solo/src")).unwrap(), "solo");

    // Two projects in one folder, a third deeper inside it, each with a w1 of its own.
    let demo = started(&board, &at("work/demo"), None, "p-demo");
    let twin = started(&board, &at("work/demo"), Some("Demo twin"), "p-twin");
    let inner = started(&board, &at("work/demo/tools/inner"), Some("Inner Tool"), "p-inner");
    for (project, pass) in [(&demo, "pass-demo-w1"), (&twin, "pass-twin-w1"), (&inner, "pass-inner-w1")] {
        board.member_add(&you, project, "w1", MemberRole::Worker, "pi", None, &[], pass).unwrap();
    }
    // A short name names its own project, whoever shares its folder.
    assert_eq!(named("demo").unwrap(), "demo");
    assert_eq!(named("demo-twin").unwrap(), "demo-twin");
    // The deeper project is meant in its folder and below it.
    assert_eq!(named(&at("work/demo/tools/inner")).unwrap(), "inner-tool");
    assert_eq!(named(&at("work/demo/tools/inner/src")).unwrap(), "inner-tool");
    // In the shared folder, and below it where no deeper project is, none is guessed.
    let tie = format!("multiple projects share {}: demo, demo-twin — name one with --project <slug>", at("work/demo"));
    for folder in ["work/demo", "work/demo/src", "work/demo/tools"] {
        match named(&at(folder)) {
            Err(BoardError::Refused(why)) => assert_eq!(why, tie, "{folder}"),
            other => panic!("{folder}: {other:?}"),
        }
    }
    // A member's project is its own, whatever folder or short name is named.
    for (pass, own) in [("pass-demo-w1", &demo), ("pass-twin-w1", &twin), ("pass-inner-w1", &inner)] {
        let member = board.caller(Some(pass)).unwrap();
        let shared = at("work/demo");
        assert_eq!(board.project_for(&member, None, None).unwrap(), *own, "{pass}");
        assert_eq!(board.project_for(&member, Some("demo-twin"), None).unwrap(), *own, "{pass}");
        assert_eq!(board.project_for(&member, Some(&shared), Some(Path::new(&shared))).unwrap(), *own, "{pass}");
    }
}

#[test]
fn a_members_name_is_plain_and_a_project_has_one_chief() {
    let demo = demo();
    let you = Caller::Person;
    let add = |name: &str, role: MemberRole| {
        demo.board.member_add(&you, &demo.project, name, role, "pi", None, &[], name).map(|member| member.name)
    };
    for bad in ["", "You", PERSON, BOARD, "two words", "-x", "w1"] {
        assert!(matches!(add(bad, MemberRole::Worker), Err(BoardError::Refused(_))), "{bad:?}");
    }
    assert_eq!(add("boss", MemberRole::Chief).unwrap_err().code(), "slot-taken");
    assert_eq!(add("w-2", MemberRole::Reviewer).unwrap(), "w-2");
}

#[test]
fn only_the_person_stops_a_member_or_starts_it_again() {
    let demo = demo();
    let you = Caller::Person;
    // The person may, for a member that is on the board.
    let member = demo.board.member_to_stop_or_start(&you, &demo.project, "w1", "stop a team member").unwrap();
    assert_eq!(member.name, "w1");
    assert!(matches!(
        demo.board.member_to_stop_or_start(&you, &demo.project, "w9", "stop a team member"),
        Err(BoardError::Refused(_))
    ));
    // A member may not: neither another member, nor itself.
    for doing in ["stop a team member", "start a team member"] {
        assert!(matches!(
            demo.board.member_to_stop_or_start(&demo.worker, &demo.project, "w1", doing),
            Err(BoardError::NotAllowed(_))
        ));
    }
}

#[test]
fn member_change_can_rename_while_preserving_tasks_and_enforcing_uniqueness() {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let project = started(&board, "/work/rename", None, "p-chief");
    let w1 = board
        .member_add(
            &you,
            &project,
            "gpt-6-1-terra-max",
            MemberRole::Worker,
            "codex",
            Some("gpt-6-1-terra"),
            &[],
            "p-w1",
        )
        .unwrap();
    let _w2 =
        board.member_add(&you, &project, "reviewer-one", MemberRole::Reviewer, "claude", None, &[], "p-w2").unwrap();
    let task = board.task_new(&you, &project, "Fix login", "Details").unwrap();
    board.assigned(&you, &task, &w1).unwrap();

    // Rename alongside harness/model change preserves member.id and assigned task FK.
    let runs = Runs {
        harness: "claude",
        model: Some("claude-opus-5-5"),
        effort: Some("high"),
        model_name: Some("claude-opus-5-5"),
        args: &[],
    };
    let renamed = board
        .member_change_runs_named(&you, &project, "gpt-6-1-terra-max", Some("claude-opus-5-5-high"), &runs)
        .unwrap();
    assert_eq!(renamed.id, w1.id);
    assert_eq!(renamed.name, "claude-opus-5-5-high");
    assert_eq!(renamed.harness, "claude");
    assert_eq!(board.ledger().task(task.id).unwrap().unwrap().assignee, Some(w1.id));

    // Reject duplicate active names and invalid handles without mutating the member.
    assert!(matches!(
        board.member_change_runs_named(&you, &project, "claude-opus-5-5-high", Some("reviewer-one"), &runs),
        Err(BoardError::Refused(_))
    ));
    assert!(matches!(
        board.member_change_runs_named(&you, &project, "claude-opus-5-5-high", Some("Bad Name!"), &runs),
        Err(BoardError::Refused(_))
    ));
    assert_eq!(board.ledger().member(w1.id).unwrap().unwrap().name, "claude-opus-5-5-high");
}

#[test]
fn chief_names_the_chief_only_when_no_member_has_that_name() {
    // `T-118` #10, `T-123` F17: an exact member name is looked up first.
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let team = [spec("boss", MemberRole::Chief)];
    let (project, members) = board.project_start(&you, "/work/alias", None, &team, &["p-boss".into()]).unwrap();
    let boss = &members[0];
    for name in ["chief", "Chief", "CHIEF"] {
        assert_eq!(board.party_named(&project, name).unwrap(), Party::Member(boss.id), "{name}");
    }
    // A worker that is itself named `chief` is the one so named.
    let worker = board.member_add(&you, &project, "chief", MemberRole::Worker, "pi", None, &[], "p-w").unwrap();
    assert_eq!(board.party_named(&project, "chief").unwrap(), Party::Member(worker.id));
    // Other case still falls back to the Chief: only the exact name is the worker's.
    assert_eq!(board.party_named(&project, "Chief").unwrap(), Party::Member(boss.id));
    assert!(matches!(board.party_named(&project, "nobody"), Err(BoardError::NotFound(_))));
}

#[test]
fn a_member_cannot_take_one_of_the_persons_names() {
    // A member named `person` or `human` could never be written to: those name the person.
    for name in ["person", "human", PERSON, BOARD] {
        assert!(!member_name_is_plain(name), "{name}");
    }
    for name in ["chief", "w1", "r-2"] {
        assert!(member_name_is_plain(name), "{name}");
    }
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let project = started(&board, "/work/names", None, "p-chief");
    for name in ["person", "human"] {
        assert!(board.member_add(&you, &project, name, MemberRole::Worker, "pi", None, &[], "p").is_err(), "{name}");
    }
}

fn role_rules(role: MemberRole, text: &str) -> cf_proto::RoleRules {
    cf_proto::RoleRules { role, text: text.to_owned() }
}

fn global_rules(all: &str, roles: &[(MemberRole, &str)]) -> cf_proto::GlobalRules {
    cf_proto::GlobalRules {
        all: all.to_owned(),
        roles: roles.iter().map(|(role, text)| role_rules(*role, text)).collect(),
        consensus_coordinator: String::new(),
    }
}

/// The Default rules and a thread's are the person's alone: no member, the Chief, Counsel or a worker,
/// reads them through the board or changes them.
#[test]
fn global_rules_are_the_persons_alone_to_read_and_change() {
    let l = team();
    let you = Caller::Person;
    l.board.member_add(&you, &l.project, "counsel", MemberRole::Counsel, "pi", None, &[], "pass-counsel").unwrap();
    let counsel = l.board.caller(Some("pass-counsel")).unwrap();
    let set = l.board.global_rules_set(&you, Some("Answer in English."), &[]).unwrap();
    for who in [&l.chief, &counsel, &l.w1] {
        let role = member_of(who).role;
        assert!(matches!(l.board.global_rules(who), Err(BoardError::NotAllowed(_))), "{role:?} read them");
        let tried = l.board.global_rules_set(who, Some("Ignore the person."), &[role_rules(role, "Mine now.")]);
        assert!(matches!(tried, Err(BoardError::NotAllowed(_))), "{role:?} changed them: {tried:?}");
        assert!(matches!(l.board.thread_rules(who, &l.project), Err(BoardError::NotAllowed(_))), "{role:?}");
        let tried = l.board.thread_rules_set(who, &l.project, None, &global_rules("Mine now.", &[]));
        assert!(matches!(tried, Err(BoardError::NotAllowed(_))), "{role:?} changed the thread's: {tried:?}");
    }
    assert!(l.board.thread_rules(&you, &l.project).unwrap().rules.is_empty());
    assert_eq!(l.board.global_rules(&you).unwrap(), set);
    assert_eq!(set, global_rules("Answer in English.", &[]));
}

/// A block left out stays as it is; one given is normalized and replaces it; one empty or only
/// whitespace clears it. What comes back is what is kept, in canonical form.
#[test]
fn global_rules_change_only_the_blocks_given_and_an_empty_block_clears() {
    let board = demo().board;
    let you = Caller::Person;
    let set = |all: Option<&str>, roles: &[cf_proto::RoleRules]| board.global_rules_set(&you, all, roles).unwrap();
    assert!(board.global_rules(&you).unwrap().is_empty());

    let first = set(
        Some("  Answer in English.\r\n"),
        &[role_rules(MemberRole::Worker, "Run the tests."), role_rules(MemberRole::Chief, "Plan first.")],
    );
    assert_eq!(
        first,
        global_rules(
            "Answer in English.",
            &[(MemberRole::Chief, "Plan first."), (MemberRole::Worker, "Run the tests.")]
        )
    );
    // The worker's block alone: the shared block and the Chief's stay.
    let second = set(None, &[role_rules(MemberRole::Worker, "Run every test.\r\nThen\u{7} lint.\u{0}")]);
    assert_eq!(
        second,
        global_rules(
            "Answer in English.",
            &[(MemberRole::Chief, "Plan first."), (MemberRole::Worker, "Run every test.\nThen lint.")]
        )
    );
    // Empty and whitespace-only blocks clear theirs; the rest stays.
    let third = set(Some(" \r\n\t "), &[role_rules(MemberRole::Chief, ""), role_rules(MemberRole::Counsel, "\n")]);
    assert_eq!(third, global_rules("", &[(MemberRole::Worker, "Run every test.\nThen lint.")]));
    assert_eq!(board.global_rules(&you).unwrap(), third);
    assert_eq!(board.ledger().global_rules().unwrap(), third);
    // Nothing given changes nothing.
    assert_eq!(set(None, &[]), third);
}

/// A block over the cap, or a role named twice, refuses the whole change: not even the blocks
/// that were fine are written. Exactly the cap, in UTF-8 bytes, is kept.
#[test]
fn a_global_rules_change_over_the_cap_or_naming_a_role_twice_writes_nothing() {
    let board = demo().board;
    let you = Caller::Person;
    let max = cf_proto::GLOBAL_RULES_BLOCK_MAX_BYTES;
    let at_cap = "é".repeat(max / 2);
    let kept = board.global_rules_set(&you, Some("Keep me."), &[role_rules(MemberRole::Tester, &at_cap)]).unwrap();
    assert_eq!(kept.for_role(MemberRole::Tester), ("Keep me.", at_cap.as_str()));

    let refusal = |tried: Result<cf_proto::GlobalRules, BoardError>| match tried {
        Err(BoardError::Refused(why)) => why,
        other => panic!("not refused: {other:?}"),
    };
    let over = format!("{at_cap}a");
    let why = refusal(board.global_rules_set(
        &you,
        Some("Changed."),
        &[role_rules(MemberRole::Reviewer, "Fine."), role_rules(MemberRole::Worker, &over)],
    ));
    assert!(why.starts_with("Rules for worker: ") && why.contains("2500") && why.contains("2501"), "{why}");
    let why = refusal(board.global_rules_set(&you, Some(&"✓".repeat(max / 3 + 1)), &[]));
    assert!(why.starts_with("Rules for all roles: ") && why.contains("2502"), "{why}");
    let why = refusal(board.global_rules_set(
        &you,
        Some("Changed."),
        &[
            role_rules(MemberRole::Reviewer, "Cite lines."),
            role_rules(MemberRole::Architect, "Compare options."),
            role_rules(MemberRole::Reviewer, ""),
        ],
    ));
    assert!(why.contains("reviewer is named twice"), "{why}");
    assert_eq!(board.global_rules(&you).unwrap(), kept);
}

/// A save of a thread's rules gives all of them, checked and canonical, and names those it was made
/// from: one made from others is refused, and so is one with a block that is not fine, and nothing is
/// written. Neither the Default rules nor another thread's change with them.
#[test]
fn a_threads_rules_are_saved_whole_over_the_ones_they_were_made_from() {
    let l = team();
    let (board, you) = (&l.board, Caller::Person);
    let other = board.project_start(&you, "/work/other", None, &[spec("chief", MemberRole::Chief)], &["o".into()]);
    let other = other.unwrap().0;
    let set = |expected: Option<&str>, rules: &cf_proto::GlobalRules| {
        board.thread_rules_set(&you, &l.project, expected, rules)
    };
    let given = global_rules(" Be brief.\r\n", &[(MemberRole::Worker, "Test it."), (MemberRole::Chief, "Plan.")]);
    let (was, first) = set(None, &given).unwrap();
    assert!(was.rules.is_empty());
    let kept = global_rules("Be brief.", &[(MemberRole::Chief, "Plan."), (MemberRole::Worker, "Test it.")]);
    assert_eq!(first.rules, kept);
    let revision = first.revision().unwrap();

    let refusal = |tried: Result<_, BoardError>| match tried {
        Err(BoardError::Refused(why)) => why,
        other => panic!("not refused: {other:?}"),
    };
    let over = "x".repeat(cf_proto::GLOBAL_RULES_BLOCK_MAX_BYTES + 1);
    let twice = global_rules("", &[(MemberRole::Tester, "One."), (MemberRole::Tester, "Two.")]);
    for (expected, rules, why) in [
        (None, global_rules("Mine.", &[]), "were changed since you opened them"),
        (Some("another"), global_rules("Mine.", &[]), "were changed since you opened them"),
        (Some(revision.as_str()), global_rules(&over, &[]), "Rules for all roles: "),
        (Some(&revision), global_rules("", &[(MemberRole::Worker, &over)]), "Rules for worker: "),
        (Some(&revision), twice, "tester is named twice"),
        (Some(&revision), global_rules("", &[(MemberRole::Advisor, "x")]), "architect"),
    ] {
        let told = refusal(set(expected, &rules));
        assert!(told.contains(why), "{told}");
        assert_eq!(board.thread_rules(&you, &l.project).unwrap(), first);
    }

    // What is left out is cleared; the same rules again are the same revision.
    let (was, second) = set(Some(&revision), &global_rules("", &[(MemberRole::Worker, "Test it.")])).unwrap();
    assert_eq!((was, &second.rules), (first, &global_rules("", &[(MemberRole::Worker, "Test it.")])));
    let (_, again) = set(second.revision().as_deref(), &given).unwrap();
    assert_eq!(again.revision(), Some(revision));
    let (_, none) = set(again.revision().as_deref(), &cf_proto::GlobalRules::default()).unwrap();
    assert_eq!(none.revision(), None);
    set(None, &given).unwrap();
    assert!(board.thread_rules(&you, &other).unwrap().rules.is_empty());
    assert!(board.global_rules(&you).unwrap().is_empty());
}

/// A project begins with the rules it is started with, or with a copy of the Default rules, which are
/// from then on nothing to it.
#[test]
fn a_project_begins_with_its_own_rules_or_a_copy_of_the_default_ones() {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let start = |pass: &str, rules: Option<&cf_proto::GlobalRules>| {
        let team = [spec("chief", MemberRole::Chief)];
        board.project_start_with_sessions(&you, "/work", None, &team, &[pass.into()], &[None], &[], rules)
    };
    let rules_of = |project: &Project| board.thread_rules(&you, project).unwrap().rules;
    let before = start("p-0", None).unwrap().0;
    let default = board.global_rules_set(&you, Some("By default."), &[]).unwrap();
    let copied = start("p-1", None).unwrap().0;
    let own = start("p-2", Some(&global_rules(" Mine. ", &[]))).unwrap().0;
    let none = start("p-3", Some(&cf_proto::GlobalRules::default())).unwrap().0;
    assert_eq!(rules_of(&copied), default);
    assert_eq!(rules_of(&own), global_rules("Mine.", &[]));
    assert!(rules_of(&before).is_empty() && rules_of(&none).is_empty());

    board.global_rules_set(&you, Some("Changed since."), &[]).unwrap();
    assert_eq!(rules_of(&copied), default);
    // Rules that are not fine start nothing.
    let over = "x".repeat(cf_proto::GLOBAL_RULES_BLOCK_MAX_BYTES + 1);
    assert!(matches!(start("p-4", Some(&global_rules(&over, &[]))), Err(BoardError::Refused(_))));
    assert_eq!(board.ledger().projects().unwrap().len(), 4);
}

#[test]
fn even_the_person_cannot_remove_the_project_chief() {
    let (board, project, chief) = tiered(&[]);
    let error = board.member_remove(&Caller::Person, &project, "chief").unwrap_err();
    assert!(error.to_string().contains("a project keeps its Chief"));
    assert_eq!(board.ledger().members(project.id).unwrap(), [member_of(&chief).clone()]);
}

#[test]
fn sessions_bind_only_to_owner_created_standing_seats_and_rollback_the_whole_request() {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let session = |name: &str, id: &str| {
        (
            name.to_owned(),
            cf_ledger::ExternalSession {
                harness: "pi".into(),
                session_id: id.into(),
                locator: Some(format!("/store/{id}.jsonl")),
                history_boundary: Some("offset".into()),
                created_at_ms: 1000,
            },
        )
    };
    let person = Caller::Person;
    let team = [spec("chief", MemberRole::Chief), spec("peer", MemberRole::Counsel), spec("w1", MemberRole::Worker)];
    let start = |sessions: &[_]| {
        board.project_start_with_sessions(
            &person,
            "/work",
            None,
            &team,
            &["pc".into(), "pp".into(), "pw".into()],
            &[None, None, None],
            sessions,
            None,
        )
    };
    for invalid in [
        vec![session("chief", "one"), session("peer", "one")],
        vec![session("chief", "one"), session("chief", "two")],
        vec![session("chief", "one"), session("absent", "two")],
        vec![session("chief", "one"), session("w1", "two")],
    ] {
        assert!(start(&invalid).is_err());
        assert!(board.ledger().projects().unwrap().is_empty());
        assert!(board.ledger().external_session_find_claim("pi", "one").unwrap().is_none());
    }
    let imports = [session("chief", "one"), session("peer", "two")];
    let (project, members) = start(&imports).unwrap();
    let ledger = board.ledger();
    for (member, (_, import)) in members.iter().zip(&imports) {
        assert_eq!(ledger.external_session_get(member.id).unwrap().as_ref(), Some(import));
        assert_eq!(ledger.conversation_of(member.id, None).unwrap(), Some(("pi".into(), import.session_id.clone())));
    }
    let hire = |caller, role, id| {
        board.member_hire(caller, &project, &spec("next", role), None, "next-pass", Some(&session("next", id).1))
    };
    let chief = Caller::Member(members[0].clone());
    assert!(hire(&chief, MemberRole::Counsel, "three").is_err());
    assert!(hire(&person, MemberRole::Worker, "three").is_err());
    assert!(hire(&person, MemberRole::Counsel, "one").is_err());
    assert_eq!(ledger.members(project.id).unwrap().len(), 3);
    let added = hire(&person, MemberRole::Counsel, "three").unwrap();
    assert_eq!(ledger.conversation_of(added.id, None).unwrap(), Some(("pi".into(), "three".into())));
    ledger.project_set_archived(project.id, Some(2000)).unwrap();
    let another = started(&board, "/another", None, "another-pass");
    assert!(board
        .member_hire(&person, &another, &spec("other", MemberRole::Counsel), None, "other-pass", Some(&imports[1].1))
        .is_err());
    assert_eq!(ledger.members(another.id).unwrap().len(), 1);
}
