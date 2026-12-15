//! Projects and their team: starting, naming and changing them.

use super::*;

#[test]
fn own_hands_is_the_chiefs_alone_set_by_the_person_and_told_once_for_each_change() {
    let l = leads(true);
    let you = Caller::Person;
    let chief_id = member_of(l.chief()).id;
    assert!(!member_of(l.chief()).own_hands, "off unless the person turns it on");
    let on = l.board.member_hands(&you, &l.project, "chief", true).unwrap();
    assert!(on.own_hands);
    let told = l.unread_for(l.chief());
    assert_eq!(told.len(), 1);
    assert_eq!((told[0].from, told[0].kind), (Party::Board, MessageKind::Note));
    assert!(told[0].body.contains(&format!("own hands\" on: {OWN_HANDS_ON}")), "{}", told[0].body);
    // The same again writes nothing.
    l.board.member_hands(&you, &l.project, "chief", true).unwrap();
    assert_eq!(l.unread_for(l.chief()).len(), 1);
    let off = l.board.member_hands(&you, &l.project, "chief", false).unwrap();
    assert!(!off.own_hands);
    let told = l.unread_for(l.chief());
    assert_eq!(told.len(), 2);
    assert!(told[1].body.contains(&format!("own hands\" off: {OWN_HANDS_OFF}")), "{}", told[1].body);
    assert!(l.board.ledger().member(chief_id).unwrap().is_some_and(|m| !m.own_hands));
    // A lead, worker, and Counsel do not have own_hands; nobody but the person sets it.
    assert!(matches!(l.board.member_hands(&you, &l.project, "lead1", true), Err(BoardError::Refused(_))));
    assert!(matches!(l.board.member_hands(&you, &l.project, "w1", true), Err(BoardError::Refused(_))));
    assert!(matches!(l.board.member_hands(l.chief(), &l.project, "chief", true), Err(BoardError::NotAllowed(_))));
    // What Chief is told at launch reflects own_hands; Lead always delegates regardless of flag.
    let (with, without) = (
        text::role_brief("chief", MemberRole::Chief, true, &[], text::Channel::Cli),
        text::role_brief("chief", MemberRole::Chief, false, &[], text::Channel::Cli),
    );
    assert!(with.contains(OWN_HANDS_ON) && !with.contains(OWN_HANDS_OFF), "{with}");
    assert!(without.contains(OWN_HANDS_OFF) && !without.contains(OWN_HANDS_ON), "{without}");
    let lead = text::role_brief("lead1", MemberRole::Lead, true, &[], text::Channel::Cli);
    assert!(lead.contains("Delegate implementation, releases and deployments to your team"), "{lead}");
    assert!(!lead.contains(OWN_HANDS_ON) && !lead.contains(OWN_HANDS_OFF), "{lead}");
    let worker = text::role_brief("w1", MemberRole::Worker, false, &[], text::Channel::Cli);
    assert!(!worker.contains(OWN_HANDS_ON) && !worker.contains(OWN_HANDS_OFF), "{worker}");
}

/// The Chief's operating sentence with "do with your own hands" on, and off.
const OWN_HANDS_ON: &str = "Perform the work yourself. Delegate only when explicitly requested by the user.";
const OWN_HANDS_OFF: &str = "Delegate project implementation, releases and deployments to your team through the \
     ConsensFlow board. You may investigate, review and verify work directly.";

/// Own hands turned off, the Chief is told spec files stay its own to manage only while the
/// project's specs are on, and in which folder (`BFR-03`).
#[test]
fn own_hands_turned_off_names_the_spec_folder_only_while_specs_are_on() {
    let l = leads(true);
    let you = Caller::Person;
    let turned_off = |project: &Project| {
        l.board.member_hands(&you, project, "chief", true).unwrap();
        l.board.member_hands(&you, project, "chief", false).unwrap();
        l.unread_for(l.chief()).pop().unwrap().body
    };
    let (off, _) = l.board.project_specs_set(&you, &l.project, Some(false), Some("design"), None).unwrap();
    let told = turned_off(&off);
    assert!(told.contains(OWN_HANDS_OFF) && !told.contains("spec"), "{told}");
    let (on, _) = l.board.project_specs_set(&you, &l.project, Some(true), Some("design"), None).unwrap();
    let told = turned_off(&on);
    assert!(
        told.contains(OWN_HANDS_OFF)
            && told.contains("Manage specifications in `design` directly, regardless of this setting."),
        "{told}"
    );
}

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
        let brief = text::role_brief("coord", role, false, &held, text::Channel::Cli);
        assert_eq!(
            available(&brief),
            [
                "- Worker — General implementation, bug fixes, integration, scripts and documentation.",
                "- Advisor — Research and investigation across codebases, documentation and external sources. \
                 Independent opinions, critical analysis, evaluation of alternatives and recommendations.",
                "- Tester — Test design, implementation, execution, regression testing and bug reproduction.",
            ],
            "{brief}"
        );
        assert!(!brief.contains("- Architect —") && !brief.contains("- Reviewer —") && !brief.contains('{'), "{brief}");
    }
    // With no taking members, the brief says none are staffed yet, own hands off or on.
    let alone_off = text::role_brief("chief", MemberRole::Chief, false, &[MemberRole::Chief], text::Channel::Cli);
    assert_eq!(available(&alone_off), ["No task-taking roles are staffed yet."], "{alone_off}");
    let alone_on = text::role_brief("chief", MemberRole::Chief, true, &[MemberRole::Chief], text::Channel::Cli);
    assert!(alone_on.contains(OWN_HANDS_ON), "{alone_on}");
    assert_eq!(available(&alone_on), ["No task-taking roles are staffed yet."], "{alone_on}");
    // A Chief whose team has leads is told to give them features, and how: role lead, then check.
    let with_leads =
        text::role_brief("chief", MemberRole::Chief, false, &[MemberRole::Chief, MemberRole::Lead], text::Channel::Cli);
    assert!(
        with_leads.contains("- Delegate larger features to Leads for end-to-end delivery.")
            && with_leads.contains("a feature to leads (role lead, no tier)")
            && with_leads.contains("cf4 task check <T-n>"),
        "{with_leads}"
    );
    let no_leads = text::role_brief("chief", MemberRole::Chief, false, &held, text::Channel::Cli);
    assert!(
        !no_leads.contains("Delegate larger features to Leads") && !no_leads.contains("cf4 task check"),
        "{no_leads}"
    );
    assert!(!text::role_brief("lead1", MemberRole::Lead, false, &[MemberRole::Lead], text::Channel::Cli)
        .contains("Delegate larger features to Leads"));
    // Each role that takes tasks opens with its own prompt, asks on the board when blocked, and is
    // given no shared-folder or Git rule.
    for role in MemberRole::TAKING {
        let brief = text::role_brief(role.word(), role, false, &[], text::Channel::Cli);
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
fn a_project_starts_with_a_chief_or_one_to_three_leads() {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let member = |name: &str, role: MemberRole| MemberSpec {
        name: name.to_owned(),
        role,
        harness: "pi".to_owned(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
        own_hands: false,
        tier: None,
        backup_of: None,
    };
    let passes = |n: usize| (0..n).map(|at| format!("pass-{at}")).collect::<Vec<_>>();
    let Err(BoardError::Refused(why)) =
        board.project_start(&you, "/work/a", None, &[member("w1", MemberRole::Worker)], &passes(1))
    else {
        panic!("a project with no Chief")
    };
    assert!(why.contains("a project has one Chief"), "{why}");
    // Leads alone (no Chief) and Counsel alone are both refused.
    assert!(matches!(
        board.project_start(&you, "/work/a", None, &[member("lead1", MemberRole::Lead)], &passes(1)),
        Err(BoardError::Refused(_))
    ));
    assert!(matches!(
        board.project_start(&you, "/work/a", None, &[member("counsel", MemberRole::Counsel)], &passes(1)),
        Err(BoardError::Refused(_))
    ));
    // Lead with own_hands=true is refused atomically.
    let mut bad_lead = member("lead1", MemberRole::Lead);
    bad_lead.own_hands = true;
    assert!(matches!(
        board.project_start(&you, "/work/a", None, &[member("chief", MemberRole::Chief), bad_lead], &passes(2)),
        Err(BoardError::Refused(_))
    ));
    assert!(board.ledger().projects().unwrap().is_empty());

    // Valid start: 1 mandatory Chief (with own_hands=true), 1 lead, 1 worker.
    let mut chief = member("chief", MemberRole::Chief);
    chief.own_hands = true;
    let (project, members) = board
        .project_start(
            &you,
            "/work/a",
            None,
            &[chief, member("lead1", MemberRole::Lead), member("w1", MemberRole::Worker)],
            &passes(3),
        )
        .unwrap();
    assert!(members[0].own_hands && !members[1].own_hands && !members[2].own_hands);
    assert!(board.ledger().chief(project.id).unwrap().is_some());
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
    // Up to 2 Counsels total; 3rd returns SlotTaken.
    board.member_add(&you, &project, "counsel1", MemberRole::Counsel, "pi", None, &[], "p-c1").unwrap();
    board.member_add(&you, &project, "counsel2", MemberRole::Counsel, "pi", None, &[], "p-c2").unwrap();
    assert_eq!(
        board.member_add(&you, &project, "counsel3", MemberRole::Counsel, "pi", None, &[], "p-c3").unwrap_err().code(),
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
    let member = |name: &str, role: MemberRole| MemberSpec {
        name: name.to_owned(),
        role,
        harness: "pi".to_owned(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
        own_hands: false,
        tier: None,
        backup_of: None,
    };
    let passes = |n: usize| (0..n).map(|at| format!("pass-{at}")).collect::<Vec<_>>();

    // A member that cannot be added takes the whole project with it.
    let bad = [member("chief", MemberRole::Chief), member("Not Plain", MemberRole::Worker)];
    assert!(matches!(board.project_start(&you, "/work/demo", None, &bad, &passes(2)), Err(BoardError::Refused(_))));
    let two_chiefs = [member("chief", MemberRole::Chief), member("other", MemberRole::Chief)];
    assert!(board.project_start(&you, "/work/demo", None, &two_chiefs, &passes(2)).is_err());
    let twice = [member("w1", MemberRole::Worker), member("w1", MemberRole::Worker)];
    assert!(board.project_start(&you, "/work/demo", None, &twice, &passes(2)).is_err());
    assert!(board.ledger().projects().unwrap().is_empty());

    // All of it, in the order given.
    let staff = [
        member("chief", MemberRole::Chief),
        member("w1", MemberRole::Worker),
        MemberSpec { tier: Some(Tier::Complex), ..member("w2", MemberRole::Worker) },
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
    let more = [member("w3", MemberRole::Worker)];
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
    let demo = board.project_add(&you, &at("work/demo"), None).unwrap();
    board.member_add(&you, &demo, "w1", MemberRole::Worker, "pi", None, &[], "pass-w1").unwrap();
    let worker = board.caller(Some("pass-w1")).unwrap();
    let inner = board.project_add(&you, &at("work/demo/tools/inner"), Some("Inner Tool")).unwrap();
    assert_eq!(inner.slug, "inner-tool");
    // Adding the same folder again gives the same project back.
    assert_eq!(board.project_add(&you, &at("work/demo"), None).unwrap(), demo);
    // A second project with the same name gets its own short name.
    let twin = board.project_add(&you, &at("elsewhere/demo"), None).unwrap();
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

#[test]
fn a_folder_is_added_again_as_its_project_unless_another_is_asked_for() {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let demo = board.project_add(&you, "/work/demo", None).unwrap();
    assert_eq!(demo.slug, "demo");
    // One project in the folder: added again, under any name, it is that project.
    assert_eq!(board.project_add(&you, "/work/demo", None).unwrap(), demo);
    assert_eq!(board.project_add_with(&you, "/work/demo", Some("Other name"), false).unwrap(), demo);
    // Asked for, another beside it, and a third under a name of its own.
    let second = board.project_add_with(&you, "/work/demo", None, true).unwrap();
    assert_eq!((second.slug.as_str(), second.dir.as_str()), ("demo-2", "/work/demo"));
    let custom = board.project_add_with(&you, "/work/demo", Some("Custom"), true).unwrap();
    assert_eq!((custom.slug.as_str(), custom.dir.as_str()), ("custom", "/work/demo"));
    // Added again without asking, a folder several share names none of them.
    let added_again =
        [board.project_add(&you, "/work/demo", None), board.project_add_with(&you, "/work/demo", None, false)];
    for again in added_again {
        match again {
            Err(BoardError::Refused(why)) => assert_eq!(
                why,
                "multiple projects already share /work/demo: custom, demo, demo-2 — pass --new to create another \
                 project here, or use --project <slug>"
            ),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(board.ledger().projects().unwrap(), [demo.clone(), second, custom]);
    // The person's alone, asked for or not.
    let w1 = board.member_add(&you, &demo, "w1", MemberRole::Worker, "pi", None, &[], "pass-w1").unwrap();
    assert!(matches!(
        board.project_add_with(&Caller::Member(w1), "/work/demo", None, true),
        Err(BoardError::NotAllowed(_))
    ));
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
    board.project_add(&you, &at("work/solo"), None).unwrap();
    assert_eq!(named(&at("work/solo")).unwrap(), "solo");
    assert_eq!(named(&at("work/solo/src")).unwrap(), "solo");

    // Two projects in one folder, a third deeper inside it, each with a w1 of its own.
    let demo = board.project_add(&you, &at("work/demo"), None).unwrap();
    let twin = board.project_add_with(&you, &at("work/demo"), Some("Demo twin"), true).unwrap();
    let inner = board.project_add(&you, &at("work/demo/tools/inner"), Some("Inner Tool")).unwrap();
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
fn a2_03_member_add_runs_with_hands_persists_own_hands_for_chief_and_refuses_leads_and_workers() {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let project = board.project_add(&you, "/work/hands", None).unwrap();
    let runs = Runs { harness: "codex", model: None, effort: None, model_name: None, args: &[] };
    let chief = board
        .member_add_runs_with_hands(&you, &project, "chief", MemberRole::Chief, None, &runs, "p-chief", true)
        .unwrap();
    assert!(chief.own_hands);
    assert!(
        board.ledger().unread_for_member(chief.id).unwrap().is_empty(),
        "own_hands on insert must emit no spurious note"
    );
    let lead_err = board
        .member_add_runs_with_hands(&you, &project, "lead1", MemberRole::Lead, None, &runs, "p-lead1", true)
        .unwrap_err();
    assert!(lead_err.to_string().contains("own hands"), "{lead_err}");
    let err = board
        .member_add_runs_with_hands(&you, &project, "w2", MemberRole::Worker, Some(Tier::Complex), &runs, "p-w2", true)
        .unwrap_err();
    assert!(err.to_string().contains("own hands"), "{err}");
}

#[test]
fn member_change_can_rename_while_preserving_tasks_and_enforcing_uniqueness() {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let project = board.project_add(&you, "/work/rename", None).unwrap();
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
    let project = board.project_add(&you, "/work/alias", None).unwrap();
    let boss = board.member_add(&you, &project, "boss", MemberRole::Chief, "pi", None, &[], "p-boss").unwrap();
    for name in ["chief", "Chief", "CHIEF"] {
        assert_eq!(board.party_named(&project, name).unwrap(), Party::Member(boss.id), "{name}");
    }
    // A worker that is itself named `chief` is the one so named.
    let worker = board.member_add(&you, &project, "chief", MemberRole::Worker, "pi", None, &[], "p-w").unwrap();
    assert_eq!(board.party_named(&project, "chief").unwrap(), Party::Member(worker.id));
    // Other case still falls back to the Chief: only the exact name is the worker's.
    assert_eq!(board.party_named(&project, "Chief").unwrap(), Party::Member(boss.id));
    assert!(matches!(board.party_named(&project, "nobody"), Err(BoardError::NotFound(_))));

    // Without a Chief, `chief` names nobody.
    let alone = board.project_add(&you, "/work/alias-alone", None).unwrap();
    assert!(matches!(board.party_named(&alone, "chief"), Err(BoardError::NotFound(_))));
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
    let project = board.project_add(&you, "/work/names", None).unwrap();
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
    let l = leads(true);
    let you = Caller::Person;
    l.board.member_add(&you, &l.project, "counsel", MemberRole::Counsel, "pi", None, &[], "pass-counsel").unwrap();
    let counsel = l.board.caller(Some("pass-counsel")).unwrap();
    let set = l.board.global_rules_set(&you, Some("Answer in English."), &[]).unwrap();
    for who in [l.chief(), &l.lead, &counsel, &l.w1] {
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
            role_rules(MemberRole::Advisor, "Advise."),
            role_rules(MemberRole::Reviewer, ""),
        ],
    ));
    assert!(why.contains("reviewer is named twice"), "{why}");
    assert_eq!(board.global_rules(&you).unwrap(), kept);
}
