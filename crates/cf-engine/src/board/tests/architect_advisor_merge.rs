//! Tests for single Architect / Advisor (A1 runtime pooling & grandfathering, `[OE-09]` one-time
//! legacy global rules transition & immediate unblocked dispatch, retired `advisor` rejection) and
//! 3-Counsel cap + isolation.

use super::*;
use cf_proto::{RoleRules, SlotWait};

fn seed_legacy_advisor(board: &Board, project_id: i64, name: &str, tier: Tier, backup_of: Option<i64>) -> Member {
    board
        .ledger()
        .member_add(
            &NewMember {
                project_id,
                name,
                role: MemberRole::Advisor,
                harness: "pi",
                model: None,
                effort: None,
                model_name: None,
                args: &[],
                pass: &format!("p-{name}"),
                tier: Some(tier),
                roles: if backup_of.is_some() { &[] } else { &[MemberRole::Advisor] },
                backup_of,
            },
            board.now(),
        )
        .unwrap()
}

#[test]
fn retired_advisor_input_is_rejected_everywhere_while_advisor_handle_stays_valid() {
    let demo = demo();
    let you = Caller::Person;

    // ProjectStart primary & backup rejected.
    let err = demo
        .board
        .project_start(
            &you,
            "/work/p2",
            None,
            &[spec("chief", MemberRole::Chief), spec("ad1", MemberRole::Advisor)],
            &["p1".into(), "p2".into()],
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("advisor") && err.contains("architect"), "{err}");

    let mut backup = spec("ar1-b", MemberRole::Advisor);
    backup.backup_of = Some("ar1".to_owned());
    let err = demo
        .board
        .project_start(
            &you,
            "/work/p3",
            None,
            &[spec("chief", MemberRole::Chief), spec("ar1", MemberRole::Architect), backup],
            &["p1".into(), "p2".into(), "p3".into()],
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("advisor") && err.contains("architect"), "{err}");

    // MemberAdd rejected for role=Advisor, but `@advisor` as a member handle is valid (e.g. Counsel or Architect)!
    let err = demo
        .board
        .member_add(&you, &demo.project, "ad1", MemberRole::Advisor, "pi", None, &[], "p-ad1")
        .unwrap_err()
        .to_string();
    assert!(err.contains("advisor") && err.contains("architect"), "{err}");

    let named_advisor =
        demo.board.member_add(&you, &demo.project, "advisor", MemberRole::Counsel, "pi", None, &[], "p-h").unwrap();
    assert_eq!(named_advisor.name, "advisor");
    assert_eq!(named_advisor.role, MemberRole::Counsel);

    // TaskNew routed, named with --role, and --after with --role all reject Advisor.
    let ar1 =
        demo.board.member_add(&you, &demo.project, "ar1", MemberRole::Architect, "pi", None, &[], "p-ar1").unwrap();
    let err = demo
        .board
        .task_new_routed(&demo.chief, &demo.project, "T", "B", MemberRole::Advisor, Tier::Standard)
        .unwrap_err()
        .to_string();
    assert!(err.contains("architect"), "{err}");

    let err = demo
        .board
        .task_new_given_as(&demo.chief, &demo.project, "T", "B", &ar1.name, Some(MemberRole::Advisor), &[], None)
        .unwrap_err()
        .to_string();
    assert!(err.contains("architect"), "{err}");

    let first = demo.board.task_new_given(&demo.chief, &demo.project, "First", "B", &ar1.name).unwrap();
    let err = demo
        .board
        .task_new_after(&demo.chief, &demo.project, "Next", "B", first.id, Some(MemberRole::Advisor), &[], None)
        .unwrap_err()
        .to_string();
    assert!(err.contains("architect"), "{err}");

    // GlobalRulesSet rejects Advisor.
    let err = demo
        .board
        .global_rules_set(&you, None, &[RoleRules { role: MemberRole::Advisor, text: "No edits.".to_owned() }])
        .unwrap_err()
        .to_string();
    assert!(err.contains("architect"), "{err}");
}

#[test]
fn a1_pooling_caps_grandfathering_backups_routes_sole_tier_and_provenance() {
    let demo = demo();
    let you = Caller::Person;

    // Seed 3 legacy Advisor primaries (one stopped, one backed up) + 3 Architect primaries in Standard => 6 grandfathered!
    let ad1 = seed_legacy_advisor(&demo.board, demo.project.id, "ad1", Tier::Standard, None);
    let _ad1_b = seed_legacy_advisor(&demo.board, demo.project.id, "ad1-b", Tier::Standard, Some(ad1.id));
    let ad2 = seed_legacy_advisor(&demo.board, demo.project.id, "ad2", Tier::Standard, None);
    demo.board.ledger().member_set_stopped(ad2.id, true).unwrap();
    let _ad3 = seed_legacy_advisor(&demo.board, demo.project.id, "ad3", Tier::Standard, None);
    for n in 1..=2 {
        demo.board
            .member_add(
                &you,
                &demo.project,
                &format!("ar{n}"),
                MemberRole::Architect,
                "pi",
                None,
                &[],
                &format!("p-ar{n}"),
            )
            .unwrap();
    }
    // Aggregate cap is 5 primaries/tier (3 advisors incl. stopped + 2 architects = 5): 6th is blocked!
    assert_eq!(
        demo.board
            .member_add(&you, &demo.project, "ar3", MemberRole::Architect, "pi", None, &[], "p-ar3")
            .unwrap_err()
            .code(),
        "slot-taken"
    );
    // Seed a 6th grandfathered primary directly in the ledger: no-op tier save succeeds, moving to Complex succeeds.
    let ad4 = seed_legacy_advisor(&demo.board, demo.project.id, "ad4", Tier::Standard, None);
    assert_eq!(demo.board.member_tier(&you, &demo.project, "ad4", Tier::Standard).unwrap().tier, Some(Tier::Standard));
    let moved = demo.board.member_tier(&you, &demo.project, "ad4", Tier::Complex).unwrap();
    assert_eq!(moved.tier, Some(Tier::Complex));
    // Moving back into full Standard (5 primaries) is blocked.
    assert_eq!(demo.board.member_tier(&you, &demo.project, "ad4", Tier::Standard).unwrap_err().code(), "slot-taken");

    // Adding a NEW backup to a legacy Advisor primary gets stored role `architect` and actual `backup_of`!
    let runs = Runs { harness: "pi", model: None, effort: None, model_name: None, args: &[] };
    let new_backup = demo.board.member_backup(&you, &demo.project, "ad2", None, &runs, "p-ad2-b").unwrap();
    assert_eq!(new_backup.role, MemberRole::Architect);
    assert_eq!(new_backup.backup_of, Some(ad2.id));

    // Sole-tier ambiguity: pooling spans Standard (ad1..ar2) and Complex (ad4), so omitted tier is refused!
    let err = demo
        .board
        .task_new_routed_with_needs(
            &demo.chief,
            &demo.project,
            "Ambiguous",
            "B",
            MemberRole::Architect,
            None,
            &[],
            None,
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("name the tier too"), "{err}");

    // Named assertion `--to ad1 --role architect` succeeds on a legacy Advisor primary.
    let named = demo
        .board
        .task_new_given_as(&demo.chief, &demo.project, "Named", "B", "ad1", Some(MemberRole::Architect), &[], None)
        .unwrap();
    assert_eq!(named.assignee, Some(ad1.id));
    let named_view = demo.board.task_view(&named).unwrap();
    assert_eq!(named_view.assignee_role, Some(MemberRole::Architect));

    // Legacy unassigned `advisor` route in Complex dispatches to `ad4` without rewriting stored `route_role`!
    let legacy_task = demo.board.ledger().task_add(demo.project.id, "Legacy route", "B", 1_000).unwrap();
    demo.board
        .ledger()
        .task_set_route(
            legacy_task.id,
            Some(Route { role: MemberRole::Advisor, tier: Some(Tier::Complex), asked: None }),
        )
        .unwrap();
    demo.board.ledger().task_line_up(legacy_task.id, 1_000).unwrap();
    // Before dispatch, TaskView projects role -> Architect with stored_role = Some(Advisor).
    let view_before = demo.board.task_view(&demo.board.ledger().task(legacy_task.id).unwrap().unwrap()).unwrap();
    let route_view = view_before.routed.unwrap();
    assert_eq!(route_view.role, MemberRole::Architect);
    assert_eq!(route_view.stored_role, Some(MemberRole::Advisor));

    // Duplicate suppression across legacy `advisor` route and new `architect` route.
    let dup = demo
        .board
        .task_new_routed(&you, &demo.project, "Legacy route", "B", MemberRole::Architect, Tier::Complex)
        .unwrap_err()
        .to_string();
    assert!(dup.contains("Nothing new was made"), "{dup}");

    // Dispatch via give_project_in_line: assigned to `ad4`, stored `route_role` remains `Advisor`!
    assert!(demo.board.give_project_in_line(demo.project.id).unwrap());
    let dispatched = demo.board.ledger().task(legacy_task.id).unwrap().unwrap();
    assert_eq!(dispatched.assignee, Some(ad4.id));
    assert_eq!(dispatched.route.unwrap().role, MemberRole::Advisor);
}

/// `[OE-09]`: reopening a store that previously held legacy `architect` + `advisor` global rules
/// transitions active `roles.architect` to empty while preserving both originals in
/// `architect_archive`, immediately dispatches unassigned Architect/Advisor routes, continuations,
/// and named tasks without any manual conflict resolution, and treats `architect` identically to
/// every other role in `global_rules_set`.
#[test]
fn oe09_upgraded_store_with_legacy_rules_dispatches_architect_work_immediately_and_edits_ordinarily() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let clock = Arc::new(ManualClock::at(10_000));
    let you = Caller::Person;

    let (project_id, waiting_id, running_id, ad1_id, ar1_id) = {
        let ledger = Ledger::open(&path).unwrap();
        let board = Board::new(ledger, clock.clone());
        let project = started(&board, "/work/demo", Some("Demo"), "p-chief");
        let chief_caller = board.caller(Some("p-chief")).unwrap();
        let ad1 = seed_legacy_advisor(&board, project.id, "ad1", Tier::Standard, None);
        let ar1 = board
            .member_add_tiered(
                &you,
                &project,
                "ar1",
                MemberRole::Architect,
                Some(Tier::Complex),
                "pi",
                None,
                &[],
                "p-ar1",
            )
            .unwrap();
        let running = board.task_new_given(&chief_caller, &project, "Already running", "B", &ad1.name).unwrap();
        let waiting = board.ledger().task_add(project.id, "Queued legacy", "B", 1_000).unwrap();
        board
            .ledger()
            .task_set_route(
                waiting.id,
                Some(Route { role: MemberRole::Advisor, tier: Some(Tier::Complex), asked: None }),
            )
            .unwrap();
        board.ledger().task_line_up(waiting.id, 1_000).unwrap();

        // Seed pre-OE-09 legacy architect + advisor global rules before reopen.
        board
            .ledger()
            .global_rules_patch_state(
                Some("Be concise."),
                &[
                    RoleRules { role: MemberRole::Architect, text: "Old arch.".to_owned() },
                    RoleRules { role: MemberRole::Advisor, text: "Old adv.".to_owned() },
                    RoleRules { role: MemberRole::Worker, text: "Run tests.".to_owned() },
                ],
            )
            .unwrap();
        (project.id, waiting.id, running.id, ad1.id, ar1.id)
    };

    // Reopen on OE-09 -> one-time transition clears active `architect` & `advisor`, writes backup once.
    let ledger = Ledger::open(&path).unwrap();
    let board = Board::new(ledger, clock);
    let project = board.ledger().project(project_id).unwrap().unwrap();
    let chief = board.caller(Some("p-chief")).unwrap();

    let state = board.global_rules_state(&you).unwrap();
    assert_eq!(state.rules.for_role(MemberRole::Architect), ("Be concise.", ""));
    assert_eq!(state.rules.for_role(MemberRole::Advisor), ("Be concise.", ""));
    assert_eq!(state.rules.for_role(MemberRole::Worker), ("Be concise.", "Run tests."));
    let archive = state.architect_archive.clone().expect("legacy archive");
    assert_eq!((archive.architect.as_str(), archive.advisor.as_str()), ("Old arch.", "Old adv."));

    // 1. Waiting unassigned legacy `advisor` route dispatches immediately to `ar1` with ZERO conflict hold.
    assert!(board.give_project_in_line(project.id).unwrap());
    let dispatched = board.ledger().task(waiting_id).unwrap().unwrap();
    assert_eq!(dispatched.state, TaskState::Queued);
    assert_eq!(dispatched.assignee, Some(ar1_id));
    assert_eq!(board.task_view(&dispatched).unwrap().slot_wait, None);

    // 2. New routed, named, backlog-assign, and continuation (`--after`) tasks all succeed immediately.
    let routed =
        board.task_new_routed(&chief, &project, "Routed arch", "B", MemberRole::Architect, Tier::Complex).unwrap();
    assert_eq!(routed.state, TaskState::Lined);
    assert_eq!(
        board.task_view(&routed).unwrap().slot_wait,
        Some(SlotWait::Busy { member: "ar1".into(), holding: vec![format!("T-{waiting_id}")] })
    );
    let named = board.task_new_given(&chief, &project, "Named ad1", "B", "ad1").unwrap();
    assert_eq!(named.assignee, Some(ad1_id));
    let cont = board.task_new_after(&chief, &project, "Follow up", "B", running_id, None, &[], None).unwrap();
    assert_eq!(cont.continue_from_task_id, Some(running_id));
    let backlog = board.task_new(&chief, &project, "Backlog", "B").unwrap();
    assert!(board.may_assign(&chief, &project, backlog.id, "ar1").is_ok());

    // 3. `global_rules_set` edits and clears `architect` identically to any other role, preserving archive.
    let saved = board
        .global_rules_set_state(
            &you,
            None,
            &[RoleRules { role: MemberRole::Architect, text: "Unified architect guidance.".to_owned() }],
        )
        .unwrap();
    assert_eq!(saved.rules.for_role(MemberRole::Architect), ("Be concise.", "Unified architect guidance."));
    assert_eq!(saved.architect_archive, Some(archive.clone()));

    let cleared = board
        .global_rules_set_state(&you, None, &[RoleRules { role: MemberRole::Architect, text: String::new() }])
        .unwrap();
    assert_eq!(cleared.rules.for_role(MemberRole::Architect), ("Be concise.", ""));
    assert_eq!(cleared.architect_archive, Some(archive));
}

#[test]
fn three_counsels_cap_and_full_sibling_isolation() {
    let demo = demo();
    let you = Caller::Person;
    let c1 = demo.board.member_add(&you, &demo.project, "c1", MemberRole::Counsel, "pi", None, &[], "p-c1").unwrap();
    let c2 = demo.board.member_add(&you, &demo.project, "c2", MemberRole::Counsel, "pi", None, &[], "p-c2").unwrap();
    let c3 = demo.board.member_add(&you, &demo.project, "c3", MemberRole::Counsel, "pi", None, &[], "p-c3").unwrap();
    assert_eq!(
        demo.board
            .member_add(&you, &demo.project, "c4", MemberRole::Counsel, "pi", None, &[], "p-c4")
            .unwrap_err()
            .code(),
        "slot-taken"
    );

    let (call1, call2, call3) = (Caller::Member(c1.clone()), Caller::Member(c2.clone()), Caller::Member(c3.clone()));
    // Each Counsel sees BOTH other Counsels in `sibling_counsel_ids`.
    assert_eq!(demo.board.sibling_counsel_ids(&call1, demo.project.id).unwrap(), vec![c2.id, c3.id]);
    assert_eq!(demo.board.sibling_counsel_ids(&call2, demo.project.id).unwrap(), vec![c1.id, c3.id]);
    assert_eq!(demo.board.sibling_counsel_ids(&call3, demo.project.id).unwrap(), vec![c1.id, c2.id]);

    // Private messages to c2 and c3 are completely invisible to c1.
    let m2 = demo.board.say(&you, &demo.project, "c2", "Secret for c2").unwrap();
    let m3 = demo.board.say(&you, &demo.project, "c3", "Secret for c3").unwrap();
    let m1 = demo.board.say(&you, &demo.project, "c1", "Secret for c1").unwrap();
    assert!(demo.board.authorize_message_by_id(&call1, &demo.project, None, m1.id, "project").is_ok());
    assert!(matches!(
        demo.board.authorize_message_by_id(&call1, &demo.project, None, m2.id, "project"),
        Err(BoardError::NotFound(_))
    ));
    assert!(matches!(
        demo.board.authorize_message_by_id(&call1, &demo.project, None, m3.id, "project"),
        Err(BoardError::NotFound(_))
    ));
    assert!(demo.board.can_inspect_member_history(&call1, &demo.project, &c2).is_err());
    assert!(demo.board.can_inspect_member_history(&call1, &demo.project, &c3).is_err());
}
