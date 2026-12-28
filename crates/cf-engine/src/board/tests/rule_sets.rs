use cf_proto::{GlobalRules, RoleRules, RuleSetView};

use super::*;

const YOU: Caller = Caller::Person;

fn rules(all: &str) -> GlobalRules {
    GlobalRules { all: all.to_owned(), ..Default::default() }
}

fn made(board: &Board, name: &str, given: &GlobalRules) -> RuleSetView {
    board.rule_set_save(&YOU, None, None, name, given).unwrap().0
}

fn refusal<T: std::fmt::Debug>(tried: Result<T, BoardError>) -> String {
    match tried {
        Err(BoardError::Refused(why)) => why,
        other => panic!("not a refusal: {other:?}"),
    }
}

#[test]
fn the_offered_sets_come_first_and_the_persons_own_as_they_were_made() {
    let board = demo().board;
    let offered = text::built_in_rule_sets();
    assert_eq!(board.rule_sets(&YOU).unwrap(), offered);

    // Checked and canonical, as a thread's are.
    let given = GlobalRules {
        all: " Be brief.\r\n".to_owned(),
        roles: [(MemberRole::Worker, "Test it."), (MemberRole::Chief, "Plan."), (MemberRole::Tester, " ")]
            .map(|(role, text)| RoleRules { role, text: text.to_owned() })
            .to_vec(),
        consensus_coordinator: "Say who agreed.".to_owned(),
    };
    let (house, all) = board.rule_set_save(&YOU, None, None, "  House  ", &given).unwrap();
    assert_eq!((house.name.as_str(), house.built_in, &house.about), ("House", false, &None));
    assert_eq!(house.rules.all, "Be brief.");
    let roles: Vec<_> = house.rules.roles.iter().map(|rules| rules.role).collect();
    assert_eq!(roles, [MemberRole::Chief, MemberRole::Worker]);
    assert_eq!(all, [offered.clone(), vec![house.clone()]].concat());

    let client = made(&board, "Client", &rules(""));
    assert_ne!(client.id, house.id);

    // Changed and renamed, one stays where it is and what it is known by.
    let changed = board.rule_set_save(&YOU, Some(&house.id), house.revision.as_deref(), "HOUSE", &rules("Short."));
    let (changed, all) = changed.unwrap();
    assert_eq!((&changed.id, changed.name.as_str(), &changed.rules), (&house.id, "HOUSE", &rules("Short.")));
    assert_ne!(changed.revision, house.revision);
    assert_eq!(all, [offered.clone(), vec![changed.clone(), client.clone()]].concat());
    assert_eq!(board.rule_sets(&YOU).unwrap(), all);

    let left = board.rule_set_delete(&YOU, &changed.id, changed.revision.as_deref().unwrap()).unwrap();
    assert_eq!(left, [offered, vec![client]].concat());
    assert_eq!(board.rule_sets(&YOU).unwrap(), left);
}

#[test]
fn a_change_made_from_another_revision_and_one_to_an_offered_set_are_refused() {
    let board = demo().board;
    let house = made(&board, "House", &rules("One."));
    let save =
        |id: Option<&str>, expected: Option<&str>| board.rule_set_save(&YOU, id, expected, "New", &rules("Two."));
    let first = house.revision.as_deref();
    let second =
        board.rule_set_save(&YOU, Some(&house.id), first, "House", &rules("Two.")).unwrap().0.revision.unwrap();

    let before = board.rule_sets(&YOU).unwrap();
    for stale in [first, None, Some("")] {
        assert!(refusal(save(Some(&house.id), stale)).contains("was changed since you opened it"), "{stale:?}");
    }
    assert!(refusal(board.rule_set_delete(&YOU, &house.id, first.unwrap())).contains("was changed since"));
    assert!(refusal(save(None, first)).contains("a new rule set has no revision"));
    for offered in ["software", "marketing"] {
        assert!(refusal(save(Some(offered), None)).contains("comes with ConsensFlow"));
        assert!(refusal(board.rule_set_delete(&YOU, offered, "")).contains("comes with ConsensFlow"));
    }
    assert!(matches!(save(Some("gone"), first), Err(BoardError::NotFound(_))));
    assert_eq!(board.rule_sets(&YOU).unwrap(), before);

    board.rule_set_delete(&YOU, &house.id, &second).unwrap();
    assert!(matches!(save(Some(&house.id), Some(&second)), Err(BoardError::NotFound(_))));
    assert!(matches!(board.rule_set_delete(&YOU, &house.id, &second), Err(BoardError::NotFound(_))));
}

#[test]
fn a_rule_set_has_a_name_of_its_own() {
    let board = demo().board;
    let house = made(&board, "Élan", &rules(""));
    let before = board.rule_sets(&YOU).unwrap();
    let taken = ["software", "Marketing", "SOFTWARE engineering", " élan ", house.id.as_str()];
    for name in taken {
        let why = refusal(board.rule_set_save(&YOU, None, None, name, &rules("")));
        assert!(why.contains("already"), "{name}: {why}");
    }
    for name in ["none", "No Rules"] {
        assert!(refusal(board.rule_set_save(&YOU, None, None, name, &rules(""))).contains("has no rules"), "{name}");
    }
    let long = "é".repeat(100);
    for name in ["", " \t ", "two\nlines", &format!("{long}é")] {
        let why = refusal(board.rule_set_save(&YOU, None, None, name, &rules("")));
        assert!(why.starts_with("a rule set's name is "), "{name:?}: {why}");
    }
    assert_eq!(board.rule_sets(&YOU).unwrap(), before);

    let other = made(&board, &long, &rules(""));
    let renamed = board.rule_set_save(&YOU, Some(&other.id), other.revision.as_deref(), "ÉLAN", &rules(""));
    assert!(refusal(renamed).contains("already"));
}

#[test]
fn rules_that_are_not_fine_make_no_set() {
    let board = demo().board;
    let over = "x".repeat(cf_proto::GLOBAL_RULES_BLOCK_MAX_BYTES + 1);
    let twice = GlobalRules {
        roles: vec![RoleRules { role: MemberRole::Worker, text: "Once.".to_owned() }; 2],
        ..Default::default()
    };
    for given in [rules(&over), twice] {
        refusal(board.rule_set_save(&YOU, None, None, "House", &given));
    }
    assert_eq!(board.rule_sets(&YOU).unwrap(), text::built_in_rule_sets());
}

#[test]
fn there_are_so_many_sets_and_no_more() {
    let board = demo().board;
    let own: Vec<_> = (0..MAX_CUSTOM_RULE_SETS).map(|n| made(&board, &format!("Set {n}"), &rules(""))).collect();
    let why = refusal(board.rule_set_save(&YOU, None, None, "One more", &rules("")));
    assert!(why.contains("25 rule sets of your own, the most there may be"), "{why}");

    // A full list is still changed, and one deleted makes place for another.
    let first = &own[0];
    board.rule_set_save(&YOU, Some(&first.id), first.revision.as_deref(), "First", &rules("")).unwrap();
    board.rule_set_delete(&YOU, &own[1].id, own[1].revision.as_deref().unwrap()).unwrap();
    made(&board, "One more", &rules(""));
}

#[test]
fn rule_sets_are_the_persons_alone_and_no_thread_changes_with_them() {
    let demo = demo();
    let house = made(&demo.board, "House", &rules("One."));
    let revision = house.revision.as_deref();
    let (_, given) = demo.board.thread_rules_set(&YOU, &demo.project, None, &house.rules).unwrap();
    for member in [&demo.chief, &demo.worker] {
        let tried = [
            demo.board.rule_sets(member).map(drop),
            demo.board.rule_set_save(member, None, None, "Mine", &rules("")).map(drop),
            demo.board.rule_set_save(member, Some(&house.id), revision, "Mine", &rules("")).map(drop),
            demo.board.rule_set_delete(member, &house.id, revision.unwrap()).map(drop),
        ];
        for tried in tried {
            assert!(matches!(tried, Err(BoardError::NotAllowed(_))), "{tried:?}");
        }
    }
    let changed = demo.board.rule_set_save(&YOU, Some(&house.id), revision, "House", &rules("Two.")).unwrap().0;
    demo.board.rule_set_delete(&YOU, &changed.id, changed.revision.as_deref().unwrap()).unwrap();
    assert_eq!(demo.board.thread_rules(&YOU, &demo.project).unwrap(), given);
}
