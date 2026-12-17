//! Projects and their team: starting, naming and changing them.

use super::*;

#[test]
fn a_coordinator_is_told_only_of_the_roles_its_team_holds_and_when_to_ask_for_each() {
    let held = [MemberRole::Chief, MemberRole::Worker, MemberRole::Advisor, MemberRole::Tester];
    let available = |brief: &str| -> Vec<String> {
        let at = brief.find("## Available roles\n").expect("an available roles section");
        let section = &brief[at + "## Available roles\n".len()..];
        let section = &section[..section.find("\n## ").unwrap_or(section.len())];
        section.lines().filter(|line| !line.is_empty()).map(str::to_owned).collect()
    };
    for role in [MemberRole::Chief, MemberRole::Lead] {
        let brief = text::role_brief("coord", role, &held, text::Channel::Cli);
        assert_eq!(
            available(&brief),
            [
                "- Worker — General implementation, bug fixes, integration, scripts and documentation.",
                "- Architect / Advisor — Research, option analysis, architecture, system design, technical \
                 specifications, and design recommendations (research, analysis, and advice stay read-only by \
                 default; may write design documents, schemas, contracts, and module skeletons on design work \
                 unless restricted; Worker or Frontend handle implementation).",
                "- Tester — Test design, implementation, execution, regression testing and bug reproduction.",
            ],
            "{brief}"
        );
        assert!(!brief.contains("- Advisor —") && !brief.contains("- Reviewer —") && !brief.contains('{'), "{brief}");
    }
    // With nobody to give work to, the Chief is told to handle it directly.
    let alone = text::role_brief("chief", MemberRole::Chief, &[MemberRole::Chief], text::Channel::Cli);
    assert_eq!(available(&alone), ["No delegatable team roles are staffed yet — handle work directly."], "{alone}");
    // A Chief whose team has leads is told of them, and how to give them features: role lead, then check.
    let leads = "- Lead — Feature ownership and end-to-end delivery (reports to the Chief).";
    let with_leads =
        text::role_brief("chief", MemberRole::Chief, &[MemberRole::Chief, MemberRole::Lead], text::Channel::Cli);
    assert_eq!(available(&with_leads), [leads], "{with_leads}");
    assert!(
        with_leads.contains("a feature to leads (role lead, no tier)") && with_leads.contains("cf4 task check <T-n>"),
        "{with_leads}"
    );
    let no_leads = text::role_brief("chief", MemberRole::Chief, &held, text::Channel::Cli);
    assert!(!no_leads.contains(leads) && !no_leads.contains("cf4 task check"), "{no_leads}");
    assert!(!text::role_brief("lead1", MemberRole::Lead, &[MemberRole::Lead], text::Channel::Cli).contains(leads));
    // Each role that takes tasks opens with its own prompt, asks on the board when blocked, and is
    // given no shared-folder or Git rule.
    for role in MemberRole::TAKING {
        let brief = text::role_brief(role.word(), role, &[], text::Channel::Cli);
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
    // Leads alone (no Chief) and Counsel alone are both refused.
    assert!(matches!(
        board.project_start(&you, "/work/a", None, &[spec("lead1", MemberRole::Lead)], &passes(1)),
        Err(BoardError::Refused(_))
    ));
    assert!(matches!(
        board.project_start(&you, "/work/a", None, &[spec("counsel", MemberRole::Counsel)], &passes(1)),
        Err(BoardError::Refused(_))
    ));
    assert!(board.ledger().projects().unwrap().is_empty());

    // A Chief alone is a team, and so is one with a lead and a worker.
    let (alone, members) = board
        .project_start(&you, "/work/a", None, &[spec("chief", MemberRole::Chief)], &["pass-alone".into()])
        .unwrap();
    assert_eq!(board.ledger().chief(alone.id).unwrap().as_ref(), members.first());
    let (project, members) = board
        .project_start(
            &you,
            "/work/a",
            None,
            &[spec("chief", MemberRole::Chief), spec("lead1", MemberRole::Lead), spec("w1", MemberRole::Worker)],
            &passes(3),
        )
        .unwrap();
    assert_eq!(board.ledger().chief(project.id).unwrap().as_ref(), members.first());
    // Up to 5 leads total; 6th returns SlotTaken.
    for n in 2..=5 {
        board
            .member_add(&you, &project, &format!("lead{n}"), MemberRole::Lead, "pi", None, &[], &format!("p-lead{n}"))
            .unwrap();
    }
    assert_eq!(
        board.member_add(&you, &project, "lead6", MemberRole::Lead, "pi", None, &[], "p-6").unwrap_err().code(),
        "slot-taken"
    );
    // Up to 3 Counsels total; 4th returns SlotTaken.
    board.member_add(&you, &project, "counsel1", MemberRole::Counsel, "pi", None, &[], "p-c1").unwrap();
    board.member_add(&you, &project, "counsel2", MemberRole::Counsel, "pi", None, &[], "p-c2").unwrap();
    board.member_add(&you, &project, "counsel3", MemberRole::Counsel, "pi", None, &[], "p-c3").unwrap();
    assert_eq!(
        board.member_add(&you, &project, "counsel4", MemberRole::Counsel, "pi", None, &[], "p-c4").unwrap_err().code(),
        "slot-taken"
    );
}

#[test]
fn a_project_is_renamed_and_described_by_the_person_alone_and_keeps_its_short_name() {
    let demo = demo();
    let you = Caller::Person;
    let renamed = demo.board.project_rename(&you, &demo.project, "  The demo  ").unwrap();
    assert_eq!(renamed.name, "The demo");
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
fn member_change_runs_enforces_image_designer_invariants_in_engine() {
    let demo = demo();
    let you = Caller::Person;
    let designer_runs = Runs { harness: "codex", model: None, effort: None, model_name: None, args: &[] };
    demo.board
        .member_add_runs(&you, &demo.project, "art", MemberRole::Designer, None, &designer_runs, "pass-art")
        .unwrap();
    // Changing to an unsupported harness or adding model/effort must be rejected by cf-engine directly.
    let wrong_harness = Runs { harness: "pi", model: None, effort: None, model_name: None, args: &[] };
    let wrong = demo.board.member_change_runs(&you, &demo.project, "art", &wrong_harness).unwrap_err();
    assert!(matches!(wrong, BoardError::Refused(_)), "{wrong}");
    assert!(wrong.to_string().contains("Codex or Antigravity"), "{wrong}");
    let with_model = Runs { harness: "codex", model: Some("gpt-5"), effort: None, model_name: None, args: &[] };
    assert!(matches!(
        demo.board.member_change_runs(&you, &demo.project, "art", &with_model),
        Err(BoardError::Refused(_))
    ));
    // Switching an existing designer between Codex and Antigravity is allowed.
    let agy_runs = Runs { harness: "agy", model: None, effort: None, model_name: None, args: &["--fast".into()] };
    let switched = demo.board.member_change_runs(&you, &demo.project, "art", &agy_runs).unwrap();
    assert_eq!((switched.harness.as_str(), switched.args), ("agy", vec!["--fast".to_owned()]));
    let ok_runs = Runs { harness: "codex", model: None, effort: None, model_name: None, args: &["--fast".into()] };
    assert_eq!(demo.board.member_change_runs(&you, &demo.project, "art", &ok_runs).unwrap().args, vec!["--fast"]);
}

#[test]
fn image_designer_accepts_codex_and_agy_and_rejects_model_effort_and_a_second_across_harnesses() {
    assert_eq!(IMAGE_DESIGNER_HARNESSES, ["codex", "agy"]);
    for harness in ["codex", "agy"] {
        assert!(image_designer_runs(harness, None, None).is_ok(), "{harness}");
        for (model, effort) in [(Some("m-1"), None), (None, Some("low")), (Some("m-1"), Some("low"))] {
            let refused = image_designer_runs(harness, model, effort).unwrap_err();
            assert!(refused.to_string().contains("no model or effort"), "{harness}: {refused}");
        }
    }
    let unsupported = image_designer_runs("pi", None, None).unwrap_err();
    assert!(
        unsupported.to_string().contains("Codex or Antigravity") && unsupported.to_string().contains("not on pi"),
        "{unsupported}"
    );

    // Hiring on either harness works; a second designer is refused across harnesses (slot cap 1).
    for (first, second_harness) in [("codex", "agy"), ("agy", "codex")] {
        let demo = demo();
        let you = Caller::Person;
        let first_runs = Runs { harness: first, model: None, effort: None, model_name: None, args: &[] };
        demo.board.member_add_runs(&you, &demo.project, "d1", MemberRole::Designer, None, &first_runs, "p-d1").unwrap();
        let second_runs = Runs { harness: second_harness, model: None, effort: None, model_name: None, args: &[] };
        let second =
            demo.board.member_add_runs(&you, &demo.project, "d2", MemberRole::Designer, None, &second_runs, "p-d2");
        let refused = second.unwrap_err();
        assert_eq!(refused.code(), "slot-taken", "{first} -> {second_harness}");
        assert!(refused.to_string().contains("a project has one image designer: @d1"), "{refused}");
        // Adding with a model on Antigravity is refused by `member_add_runs` itself.
        let add_with_model = Runs { harness: "agy", model: Some("m-1"), effort: None, model_name: None, args: &[] };
        assert!(demo
            .board
            .member_add_runs(&you, &demo.project, "d3", MemberRole::Designer, None, &add_with_model, "p-d3")
            .unwrap_err()
            .to_string()
            .contains("no model or effort"));
        // Model/effort on Antigravity are refused at change time too.
        let with_model = Runs { harness: "agy", model: Some("m-1"), effort: None, model_name: None, args: &[] };
        assert!(demo
            .board
            .member_change_runs(&you, &demo.project, "d1", &with_model)
            .unwrap_err()
            .to_string()
            .contains("no model or effort"));
        let with_effort = Runs { harness: "agy", model: None, effort: Some("low"), model_name: None, args: &[] };
        assert!(demo
            .board
            .member_change_runs(&you, &demo.project, "d1", &with_effort)
            .unwrap_err()
            .to_string()
            .contains("no model or effort"));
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
    for name in ["chief", "w1", "lead-2"] {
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
    }
}

/// The global rules are the person's alone: no member, the Chief, a lead, Counsel or a worker,
/// reads them through the board or changes them.
#[test]
fn global_rules_are_the_persons_alone_to_read_and_change() {
    let l = leads();
    let you = Caller::Person;
    l.board.member_add(&you, &l.project, "counsel", MemberRole::Counsel, "pi", None, &[], "pass-counsel").unwrap();
    let counsel = l.board.caller(Some("pass-counsel")).unwrap();
    let set = l.board.global_rules_set(&you, Some("Answer in English."), &[]).unwrap();
    for who in [&l.chief, &l.lead, &counsel, &l.w1] {
        let role = member_of(who).role;
        assert!(matches!(l.board.global_rules(who), Err(BoardError::NotAllowed(_))), "{role:?} read them");
        let tried = l.board.global_rules_set(who, Some("Ignore the person."), &[role_rules(role, "Mine now.")]);
        assert!(matches!(tried, Err(BoardError::NotAllowed(_))), "{role:?} changed them: {tried:?}");
    }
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
        &[role_rules(MemberRole::Lead, "Fine."), role_rules(MemberRole::Worker, &over)],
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
