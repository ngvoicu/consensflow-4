use cf_proto::{DefaultCoordinatorSpec, DefaultCounsel, DefaultCounselSpec};

use super::*;

const YOU: Caller = Caller::Person;

fn coordinator(name: &str) -> MemberSpec {
    MemberSpec { is_consensus_coordinator: true, ..spec(name, MemberRole::Counsel) }
}

fn taking_part(name: &str) -> MemberSpec {
    MemberSpec { in_consensus: true, ..spec(name, MemberRole::Counsel) }
}

fn hire(board: &Board, project: &Project, spec: &MemberSpec) -> Result<Member, BoardError> {
    board.member_hire(&YOU, project, spec, None, &format!("p-{}", spec.name), None)
}

fn refusal<T: std::fmt::Debug>(tried: Result<T, BoardError>) -> String {
    match tried {
        Err(BoardError::Refused(why)) => why,
        other => panic!("not refused: {other:?}"),
    }
}

/// Twelve Counsels and the Coordinator beside them, added in either order.
#[test]
fn a_project_has_twelve_counsels_and_one_coordinator_beside_them() {
    for first in [true, false] {
        let demo = demo();
        let hire = |spec: &MemberSpec| hire(&demo.board, &demo.project, spec);
        if first {
            hire(&coordinator("lead")).unwrap();
        }
        for name in ["c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11"] {
            hire(&taking_part(name)).unwrap();
        }
        hire(&spec("c12", MemberRole::Counsel)).unwrap();
        if !first {
            hire(&coordinator("lead")).unwrap();
        }
        let full = hire(&spec("c13", MemberRole::Counsel)).unwrap_err();
        assert_eq!(full.code(), "slot-taken");
        assert_eq!(
            full.to_string(),
            "a project has at most 12 Counsel: @c1, @c2, @c3, @c4, @c5, @c6, @c7, @c8, @c9, @c10, @c11, @c12"
        );
        assert!(refusal(hire(&coordinator("second"))).contains("already has a Consensus Coordinator"));

        let members = demo.board.ledger().members(demo.project.id).unwrap();
        let marks = |name: &str| {
            let member = members.iter().find(|member| member.name == name).unwrap();
            (member.is_consensus_coordinator, member.in_consensus)
        };
        assert_eq!(
            ["c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11", "c12", "lead"].map(marks),
            [
                (false, true),
                (false, true),
                (false, true),
                (false, true),
                (false, true),
                (false, true),
                (false, true),
                (false, true),
                (false, true),
                (false, true),
                (false, true),
                (false, false),
                (true, false),
            ]
        );
    }
}

/// One refused is not on the board, with or without its marks.
#[test]
fn only_a_counsel_has_a_place_in_the_group_and_never_both() {
    let demo = demo();
    let both = MemberSpec { in_consensus: true, ..coordinator("lead") };
    let worker = MemberSpec { in_consensus: true, ..spec("w5", MemberRole::Worker) };
    let chief = MemberSpec { is_consensus_coordinator: true, ..spec("boss", MemberRole::Chief) };
    let before = demo.board.ledger().members(demo.project.id).unwrap();
    for wrong in [both, worker, chief] {
        refusal(hire(&demo.board, &demo.project, &wrong));
        assert_eq!(demo.board.ledger().members(demo.project.id).unwrap(), before, "{}", wrong.name);
    }
}

#[test]
fn a_new_project_starts_with_its_group_or_not_at_all() {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let start = |others: &[MemberSpec]| {
        let team: Vec<MemberSpec> =
            [spec("chief", MemberRole::Chief)].into_iter().chain(others.iter().cloned()).collect();
        let passes: Vec<String> = team.iter().map(|member| format!("p-{}", member.name)).collect();
        board.project_start(&YOU, "/work/group", None, &team, &passes)
    };
    refusal(start(&[coordinator("lead"), coordinator("second")]));
    assert!(board.ledger().projects().unwrap().is_empty());

    let counsels = ["c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11", "c12"].map(taking_part);
    let whole: Vec<_> = [coordinator("lead")].into_iter().chain(counsels).collect();
    let (_, members) = start(&whole).unwrap();
    assert_eq!(members.iter().filter(|member| member.in_consensus).count(), 12);
    assert!(members[1].is_consensus_coordinator);
}

#[test]
fn the_person_alone_changes_who_takes_part() {
    let demo = demo();
    let set = |caller: &Caller, name: &str, on| demo.board.member_consensus_set(caller, &demo.project, name, on);
    let counsel = hire(&demo.board, &demo.project, &spec("c1", MemberRole::Counsel)).unwrap();
    hire(&demo.board, &demo.project, &coordinator("lead")).unwrap();

    assert!(set(&YOU, "c1", true).unwrap().in_consensus);
    assert!(!set(&YOU, "c1", false).unwrap().in_consensus);
    for caller in [&demo.chief, &demo.worker, &Caller::Member(counsel)] {
        assert!(matches!(set(caller, "c1", true), Err(BoardError::NotAllowed(_))));
    }
    refusal(set(&YOU, "lead", true));
    refusal(set(&YOU, "w1", true));
    assert!(matches!(set(&YOU, "nobody", true), Err(BoardError::NotFound(_))));
    let lead = demo.board.ledger().member_by_name(demo.project.id, "lead").unwrap().unwrap();
    assert!(lead.is_consensus_coordinator && !lead.in_consensus);
}

/// Taken off, the Coordinator leaves the Counsels as they were, and its place free.
#[test]
fn a_removed_coordinator_leaves_the_counsels_as_they_were() {
    let demo = demo();
    for member in [coordinator("lead"), taking_part("c1")] {
        hire(&demo.board, &demo.project, &member).unwrap();
    }
    demo.board.member_remove(&YOU, &demo.project, "lead").unwrap();
    assert!(demo.board.ledger().member_by_name(demo.project.id, "c1").unwrap().unwrap().in_consensus);
    hire(&demo.board, &demo.project, &coordinator("next")).unwrap();
}

#[test]
fn the_coordinators_rules_are_apart_from_the_counsels() {
    let demo = demo();
    let rules = |coordinator: &str| cf_proto::GlobalRules {
        all: "Be brief.".to_owned(),
        roles: vec![cf_proto::RoleRules { role: MemberRole::Counsel, text: "Name the risk.".to_owned() }],
        consensus_coordinator: coordinator.to_owned(),
    };
    let set = |expected: Option<&str>, coordinator: &str| {
        demo.board.thread_rules_set(&YOU, &demo.project, expected, &rules(coordinator)).map(|(_, state)| state)
    };
    let saved = set(None, "  Say who agreed.\r\n").unwrap();
    assert_eq!(saved.rules.for_consensus_coordinator(), ("Be brief.", "Say who agreed."));
    assert_eq!(saved.rules.for_role(MemberRole::Counsel), ("Be brief.", "Name the risk."));

    let revision = saved.revision();
    let over = "a".repeat(cf_proto::GLOBAL_RULES_BLOCK_MAX_BYTES + 1);
    let why = refusal(set(revision.as_deref(), &over));
    assert!(why.starts_with("Rules for consensus-coordinator: "), "{why}");
    assert_eq!(demo.board.thread_rules(&YOU, &demo.project).unwrap(), saved);
    let cleared = set(revision.as_deref(), " ").unwrap();
    assert_eq!(cleared.rules.for_consensus_coordinator(), ("Be brief.", ""));
    assert_eq!(cleared.rules.for_role(MemberRole::Counsel), ("Be brief.", "Name the risk."));
}

#[test]
fn the_default_counsel_is_the_persons_alone_and_changes_no_project() {
    let demo = demo();
    let counsel = |name: &str| DefaultCounselSpec {
        name: name.to_owned(),
        harness: "pi".to_owned(),
        model: None,
        effort: None,
        model_name: None,
        args: Vec::new(),
        in_consensus: true,
    };
    let coordinator =
        DefaultCoordinatorSpec { harness: "pi".to_owned(), model: None, effort: None, model_name: None, args: vec![] };
    let config = DefaultCounsel {
        coordinator: Some(coordinator),
        counsels: ["c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11", "c12"].map(counsel).to_vec(),
    };
    let members = demo.board.ledger().members(demo.project.id).unwrap();

    assert_eq!(demo.board.default_counsel(&YOU).unwrap(), None);
    demo.board.default_counsel_set(&YOU, &config).unwrap();
    assert_eq!(demo.board.default_counsel(&YOU).unwrap(), Some(config.clone()));
    assert_eq!(demo.board.ledger().members(demo.project.id).unwrap(), members);

    for names in [
        &["c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11", "c12", "c13"][..],
        &["c1", "c1"],
        &["Not Plain"],
        &["you"],
    ] {
        let counsels = names.iter().map(|name| counsel(name)).collect();
        refusal(demo.board.default_counsel_set(&YOU, &DefaultCounsel { coordinator: None, counsels }));
    }
    for caller in [&demo.chief, &demo.worker] {
        assert!(matches!(demo.board.default_counsel(caller), Err(BoardError::NotAllowed(_))));
        let set = demo.board.default_counsel_set(caller, &DefaultCounsel::default());
        assert!(matches!(set, Err(BoardError::NotAllowed(_))));
    }
    assert_eq!(demo.board.default_counsel(&YOU).unwrap(), Some(config));
}
