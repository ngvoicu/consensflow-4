//! Tests for single Architect / Advisor (A1 runtime pooling & grandfathering, A2 global rules
//! conflict enforcement/resolution, retired `advisor` rejection) and 3-Counsel cap + isolation.

use super::*;
use cf_proto::{RoleRules, RulesConflictChoice, SlotWait};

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

fn seed_conflicting_rules(board: &Board, arch: &str, adv: &str) -> String {
    let state = board
        .ledger()
        .global_rules_patch_state(
            Some("Be concise."),
            &[
                RoleRules { role: MemberRole::Architect, text: arch.to_owned() },
                RoleRules { role: MemberRole::Advisor, text: adv.to_owned() },
                RoleRules { role: MemberRole::Worker, text: "Run tests.".to_owned() },
            ],
        )
        .unwrap();
    state.architect_conflict.unwrap().token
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

#[test]
fn a2_conflict_refuses_new_writes_holds_unassigned_routes_and_releases_on_resolve() {
    let demo = demo();
    let you = Caller::Person;
    let ad1 = seed_legacy_advisor(&demo.board, demo.project.id, "ad1", Tier::Standard, None);
    let ar1 = demo
        .board
        .member_add_tiered(
            &you,
            &demo.project,
            "ar1",
            MemberRole::Architect,
            Some(Tier::Complex),
            "pi",
            None,
            &[],
            "p-ar1",
        )
        .unwrap();

    // Existing already-assigned task on ad1 + existing unassigned waiting `advisor` route before conflict.
    let running = demo.board.task_new_given(&demo.chief, &demo.project, "Already running", "B", "ad1").unwrap();
    assert_eq!(running.state, TaskState::Queued);
    let waiting = demo.board.ledger().task_add(demo.project.id, "Queued legacy", "B", 1_000).unwrap();
    demo.board
        .ledger()
        .task_set_route(waiting.id, Some(Route { role: MemberRole::Advisor, tier: Some(Tier::Complex), asked: None }))
        .unwrap();
    demo.board.ledger().task_line_up(waiting.id, 1_000).unwrap();

    // Inject conflicting private rules.
    let secret_arch = "SECRET_ARCH_RULE_XYZ";
    let secret_adv = "SECRET_ADV_RULE_XYZ";
    let token = seed_conflicting_rules(&demo.board, secret_arch, secret_adv);

    // 1. Affected new writes (routed, named to Architect/Advisor, --after into Architect/Advisor, Backlog assign) refused
    //    WITHOUT leaking private rule text!
    let backlog = demo.board.task_new(&demo.chief, &demo.project, "Backlog", "B").unwrap();
    for tried in [
        demo.board.task_new_routed(&demo.chief, &demo.project, "R", "B", MemberRole::Architect, Tier::Complex),
        demo.board.task_new_given(&demo.chief, &demo.project, "N1", "B", &ar1.name),
        demo.board.task_new_given(&demo.chief, &demo.project, "N2", "B", &ad1.name),
        demo.board.task_new_after(&demo.chief, &demo.project, "C1", "B", running.id, None, &[], None),
        demo.board.task_new_after(&demo.chief, &demo.project, "C2", "B", waiting.id, None, &[], None),
        demo.board.may_assign(&demo.chief, &demo.project, backlog.id, &ar1.name).map(|(t, _)| t),
    ] {
        let msg = tried.unwrap_err().to_string();
        assert!(msg.contains("conflict"), "{msg}");
        assert!(!msg.contains(secret_arch) && !msg.contains(secret_adv), "leaked secret: {msg}");
    }

    // 2. Unrelated Worker tasks still create and dispatch normally.
    let worker_task = demo
        .board
        .task_new_routed(&demo.chief, &demo.project, "Build", "B", MemberRole::Worker, Tier::Standard)
        .unwrap();
    assert_eq!(worker_task.state, TaskState::Queued);

    // 3. Unassigned waiting affected route is HELD on board even though `ar1` (Complex) is completely free,
    //    and surfaces `SlotWait::RulesConflict` in both `task_view` and `task_views`!
    assert!(!demo.board.give_project_in_line(demo.project.id).unwrap());
    let still_lined = demo.board.ledger().task(waiting.id).unwrap().unwrap();
    assert_eq!(still_lined.state, TaskState::Lined);
    assert_eq!(still_lined.assignee, None);
    assert_eq!(demo.board.task_view(&still_lined).unwrap().slot_wait, Some(SlotWait::RulesConflict));
    let batch = demo.board.task_views(demo.project.id, &[still_lined]).unwrap();
    assert_eq!(batch[0].slot_wait, Some(SlotWait::RulesConflict));

    // 4. Already-assigned task `running` on `ad1` can still be read, finished, and accepted normally.
    let ad1_caller = demo.board.caller(Some("p-ad1")).unwrap();
    let _ = demo.board.inbox(&ad1_caller, &demo.project).unwrap();
    let finished = demo.board.task_finish(&ad1_caller, Some(running.id), "Done.").unwrap();
    assert_eq!(finished.state, TaskState::Done);
    let _ = demo.board.may_accept(&demo.chief, &demo.project, running.id).unwrap();
    let accepted = demo.board.accepted(running.id).unwrap();
    assert_eq!(accepted.state, TaskState::Finished);
    // Still does NOT dispatch `waiting` while conflict remains!
    assert_eq!(demo.board.ledger().task(waiting.id).unwrap().unwrap().state, TaskState::Lined);

    // 5. Editing `architect` via global_rules_set is refused; editing `worker` and `all` still succeeds.
    assert!(matches!(
        demo.board.global_rules_set(&you, None, &[RoleRules { role: MemberRole::Architect, text: "X".to_owned() }]),
        Err(BoardError::Refused(_))
    ));
    assert!(demo
        .board
        .global_rules_set(
            &you,
            Some("Concise v2."),
            &[RoleRules { role: MemberRole::Worker, text: "Test.".to_owned() }]
        )
        .is_ok());

    // 6. Resolve conflict -> `give_project_in_line` dispatches `waiting` to `ar1` and clears `SlotWait::RulesConflict`!
    let resolved = demo.board.global_rules_resolve(&you, &RulesConflictChoice::KeepAdvisor, &token).unwrap();
    assert_eq!(resolved.architect_conflict, None);
    assert_eq!(resolved.rules.for_role(MemberRole::Architect).1, secret_adv);
    assert!(demo.board.give_project_in_line(demo.project.id).unwrap());
    let dispatched = demo.board.ledger().task(waiting.id).unwrap().unwrap();
    assert_eq!(dispatched.state, TaskState::Queued);
    assert_eq!(dispatched.assignee, Some(ar1.id));
    assert_eq!(demo.board.task_view(&dispatched).unwrap().slot_wait, None);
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

/// `T-1488` Blocker #2 & #3:
/// - While an A2 Architect / Advisor global rules conflict is active, reassigning a Worker's lined,
///   held, or exhausted task into a free Architect (or legacy Advisor) is refused cleanly before
///   any handoff or dispatch, while already-assigned Architect/Advisor work (including own-backup
///   failover and same-role reassignment) keeps working.
/// - `global_rules_resolve` with whitespace/control-only `Replace` is refused, leaving the conflict
///   active and waiting Architect routes held.
#[test]
fn a2_conflict_blocks_worker_to_architect_reassignments_and_rejects_empty_replace() {
    use cf_ledger::{HeldWhy, Refusal, RefusalCoverage, RefusalKind};

    let demo = demo();
    let you = Caller::Person;
    let w1 = member_of(&demo.worker).clone();
    let w2 = demo
        .board
        .member_add_tiered(&you, &demo.project, "w2", MemberRole::Worker, Some(Tier::Complex), "pi", None, &[], "p-w2")
        .unwrap();
    let w3 = demo
        .board
        .member_add_tiered(&you, &demo.project, "w3", MemberRole::Worker, Some(Tier::Light), "pi", None, &[], "p-w3")
        .unwrap();
    let ar1 = demo
        .board
        .member_add_tiered(
            &you,
            &demo.project,
            "ar1",
            MemberRole::Architect,
            Some(Tier::Complex),
            "pi",
            None,
            &[],
            "p-ar1",
        )
        .unwrap();
    let ad1 = seed_legacy_advisor(&demo.board, demo.project.id, "ad1", Tier::Standard, None);
    let ad1_backup = demo
        .board
        .member_backup(
            &you,
            &demo.project,
            "ad1",
            Some("ad1-backup"),
            &Runs { harness: "codex", model: None, effort: None, model_name: None, args: &[] },
            "p-ad1-b",
        )
        .unwrap();

    // Seed pre-conflict tasks:
    // 1. Existing routed Architect/Advisor task running on `ad1` (sole Standard Architect/Advisor).
    let t_arch = demo
        .board
        .task_new_routed(&demo.chief, &demo.project, "Arch running", "B", MemberRole::Architect, Tier::Standard)
        .unwrap();
    assert_eq!((t_arch.state, t_arch.assignee), (TaskState::Queued, Some(ad1.id)));
    // 2. Busy Worker `w1` with active task + 2nd named task lined behind it (`assignee == Some(w1.id)`).
    let t_w1_active = demo.board.task_new_given(&demo.chief, &demo.project, "W1 active", "B", "w1").unwrap();
    assert_eq!(t_w1_active.state, TaskState::Queued);
    let t_w1_lined = demo.board.task_new_given(&demo.chief, &demo.project, "W1 lined", "B", "w1").unwrap();
    assert_eq!((t_w1_lined.state, t_w1_lined.assignee), (TaskState::Lined, Some(w1.id)));
    // 3. Held Worker task on `w2`.
    let t_w2_held = demo.board.task_new_given(&demo.chief, &demo.project, "W2 held", "B", "w2").unwrap();
    demo.board
        .ledger()
        .refusal_record(&Refusal {
            member_id: w2.id,
            task_id: Some(t_w2_held.id),
            kind: RefusalKind::Usage,
            heading: "Usage limit reached".into(),
            at_ms: 1_000,
            provider_reset_ms: None,
            coverage: RefusalCoverage::Held(HeldWhy::NoBackup),
            to_member_id: None,
            told: false,
            stage_id: None,
        })
        .unwrap();
    // 4. Exhausted unread Worker task on `w3`.
    let t_w3_exhausted = demo.board.task_new_given(&demo.chief, &demo.project, "W3 exhausted", "B", "w3").unwrap();
    assert!(demo
        .board
        .tell_of(
            w3.id,
            Some(t_w3_exhausted.id),
            &Trouble::NotReached { why: "notified, no turn started", gave_up: GaveUp::Stuck },
        )
        .unwrap());
    // 5. Unassigned waiting Architect route.
    let t_waiting_route = demo.board.ledger().task_add(demo.project.id, "Waiting route", "B", 1_000).unwrap();
    demo.board
        .ledger()
        .task_set_route(
            t_waiting_route.id,
            Some(Route { role: MemberRole::Architect, tier: Some(Tier::Complex), asked: None }),
        )
        .unwrap();
    demo.board.ledger().task_line_up(t_waiting_route.id, 1_000).unwrap();

    // Activate conflicting Architect / Advisor global rules.
    let secret_arch = "SECRET_ARCH_BLOCKER2";
    let secret_adv = "SECRET_ADV_BLOCKER2";
    let token = seed_conflicting_rules(&demo.board, secret_arch, secret_adv);

    // (a) Reassigning busy Worker's `Lined` named task to free Architect `ar1` is refused and not dispatched.
    let lined_err = demo.board.may_assign(&demo.chief, &demo.project, t_w1_lined.id, &ar1.name).unwrap_err();
    assert!(matches!(&lined_err, BoardError::Refused(why) if why.contains("conflict")), "{lined_err:?}");
    assert!(!lined_err.to_string().contains(secret_arch) && !lined_err.to_string().contains(secret_adv));
    let lined_still = demo.board.ledger().task(t_w1_lined.id).unwrap().unwrap();
    assert_eq!((lined_still.state, lined_still.assignee), (TaskState::Lined, Some(w1.id)));

    // (b) Reassigning held Worker task on `w2` to free Architect `ar1` (or `ad1`) is refused before any handoff.
    for target in [&ar1.name, &ad1.name] {
        let held_err = demo.board.may_assign_held(&demo.chief, &demo.project, t_w2_held.id, target).unwrap_err();
        assert!(matches!(&held_err, BoardError::Refused(why) if why.contains("conflict")), "{target}: {held_err:?}");
        assert!(!held_err.to_string().contains(secret_arch) && !held_err.to_string().contains(secret_adv));
    }

    // (c) Reassigning exhausted Worker task on `w3` to free Architect `ar1` is refused on both check & move.
    let proof = ExhaustedDispatch::Telling(GaveUp::Stuck);
    let exh_err =
        demo.board.may_assign_exhausted(&demo.chief, &demo.project, t_w3_exhausted.id, &ar1.name, proof).unwrap_err();
    assert!(matches!(&exh_err, BoardError::Refused(why) if why.contains("conflict")), "{exh_err:?}");
    let move_err = demo
        .board
        .move_exhausted_task(&demo.chief, &demo.project, t_w3_exhausted.id, &ar1.name, proof, ExhaustedStage::None)
        .unwrap_err();
    assert!(matches!(&move_err, BoardError::Refused(why) if why.contains("conflict")), "{move_err:?}");
    assert_eq!(demo.board.ledger().task(t_w3_exhausted.id).unwrap().unwrap().assignee, Some(w3.id));

    // (d) Already-assigned Architect/Advisor task moving to its own backup still succeeds during conflict!
    let moved_backup = demo
        .board
        .moved_to_backup(
            ad1.id,
            t_arch.id,
            &Cause::ProviderRefusal { kind: RefusalCause::Usage, detail: "usage limit", said: None, backup_why: None },
        )
        .unwrap()
        .expect("own backup takeover allowed during conflict");
    assert_eq!(moved_backup.id, ad1_backup.id);
    assert_eq!(demo.board.ledger().task(t_arch.id).unwrap().unwrap().assignee, Some(ad1_backup.id));

    // (e) Blocker #3: whitespace/control-only `Replace` is refused, keeping conflict active and route held.
    let blank_err = demo
        .board
        .global_rules_resolve(&you, &RulesConflictChoice::Replace { text: " \r\n\t\u{0} ".into() }, &token)
        .unwrap_err();
    assert!(matches!(&blank_err, BoardError::Refused(why) if why.contains("Clear")), "{blank_err:?}");
    assert!(demo.board.ledger().global_rules_state().unwrap().architect_conflict.is_some());
    assert!(!demo.board.give_project_in_line(demo.project.id).unwrap());
    assert_eq!(demo.board.ledger().task(t_waiting_route.id).unwrap().unwrap().state, TaskState::Lined);
}
