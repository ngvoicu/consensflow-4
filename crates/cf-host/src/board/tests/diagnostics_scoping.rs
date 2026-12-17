//! Diagnostics audience scoping (`m-4431`) and honest held-retry feedback (`m-4492`):
//!
//! 1. Cross-platform exhaustive host-exit projection & wire round-trip tests (all 9 non-diagnostic
//!    roles vs `Person` & `Counsel`, across every reply variant and `op_id` receipt replay).
//! 2. Single `Board -> Party::Person` diagnostic note rules (unrecovered vs seamless/rate/person-owned,
//!    never exposed in `moved_brief` or owner History).
//! 3. Unix end-to-end 17-leak marker matrix, Rules 1–3, persistent refusal, every `HeldRetry::NotTaken`
//!    state (with `op_id` replay), `say T-n` (`TellTask`) brief-amend behavior on held unread tasks,
//!    and early-exit retry bound (`START_TRIES`).

use super::*;
use cf_engine::{Cause, RefusalCause};
use cf_ledger::{
    BackupHold as LedgerBackupHold, HeldWhy as LedgerHeldWhy, Party, Refusal, RefusalCoverage, RefusalKind,
};
use cf_proto::board::{
    BackupHold, Coverage, HeldWhy, LimitKind, LimitView, NextTry, RouteView, SlotWait, TaskRefusalView,
};
use cf_proto::{Osc7501Record, TaskState};

const MARKER: &str = "ZIRCON_MARKER_991";

fn member_with_diagnostics(role: MemberRole) -> MemberView {
    let err_status = Osc7501Record {
        state: ProgramState::Error,
        kind: None,
        app: Some("stand".to_owned()),
        id: None,
        progress: None,
        msg: Some(format!("402 {MARKER} provider error")),
        blocked_seq: None,
    };
    let work_status = Osc7501Record {
        state: ProgramState::Working,
        kind: None,
        app: Some("stand".to_owned()),
        id: None,
        progress: Some(42),
        msg: Some("running build".to_owned()),
        blocked_seq: None,
    };
    MemberView {
        name: "w1".to_owned(),
        role,
        stored_role: None,
        tier: role.has_tier().then_some(Tier::Standard),
        backup_of: None,
        harness: "mock".to_owned(),
        model: None,
        effort: None,
        model_name: None,
        args: Vec::new(),
        pane_id: Some("p-1".to_owned()),
        running: true,
        status: Some(err_status.clone()),
        unread: 1,
        held: None,
        stopped: false,
        started_on: None,
        restarts_at_rest: false,
        switching_to: None,
        at_rest: false,
        pending_switch: None,
        note: None,
        terminals: vec![
            TerminalView {
                task: Some("T-1".to_owned()),
                pane_id: "p-1".to_owned(),
                running: true,
                status: Some(err_status),
                held: None,
                moving_to: None,
            },
            TerminalView {
                task: Some("T-2".to_owned()),
                pane_id: "p-2".to_owned(),
                running: true,
                status: Some(work_status),
                held: None,
                moving_to: None,
            },
        ],
        off: None,
        cooldown_reason: Some(format!("model unavailable · {MARKER}")),
        cooldown_until_ms: Some(NOW + 999_999),
        board_links: None,
        limit: Some(LimitView {
            kind: LimitKind::Usage,
            heading: format!("Usage limit reached · {MARKER}"),
            at_ms: Some(NOW),
            task: Some("T-1".to_owned()),
            provider_reset_ms: Some(NOW + 888_888),
            pause_until_ms: Some(NOW + 777_777),
            coverage: Some(Coverage::Held { why: HeldWhy::BackupHeld { hold: BackupHold::Model } }),
            next: NextTry::AfterHeld { task: "T-1".to_owned() },
        }),
    }
}

fn task_with_diagnostics(id: &str, hold: BackupHold, resting: bool) -> cf_proto::TaskView {
    cf_proto::TaskView {
        id: id.to_owned(),
        title: "Work".to_owned(),
        brief: "Do it.".to_owned(),
        state: TaskState::Working,
        assignee: Some("w1".to_owned()),
        result: None,
        changed_at_ms: NOW,
        checked: None,
        routed: Some(RouteView {
            role: MemberRole::Worker,
            tier: Some(Tier::Standard),
            asked: None,
            stored_role: None,
        }),
        assignee_role: Some(MemberRole::Worker),
        parent_feature_id: None,
        needs: None,
        continue_from: None,
        slot_wait: Some(if resting {
            SlotWait::Resting { member: "w1".to_owned(), until_ms: Some(NOW + 666_666) }
        } else {
            SlotWait::Busy { member: "w2".to_owned(), holding: vec!["T-9".to_owned()] }
        }),
        answer_queued: false,
        refusal: Some(TaskRefusalView {
            member: "w1".to_owned(),
            heading: format!("Usage limit reached · {MARKER}"),
            at_ms: NOW,
            coverage: Coverage::Held { why: HeldWhy::BackupHeld { hold } },
        }),
        cancelled_needs: Vec::new(),
        owner: Some("chief".to_owned()),
        caller_owns: true,
        outcome: None,
        outcome_needs: Vec::new(),
        checks: Vec::new(),
        blind: false,
    }
}

fn caller_for(rt: &BoardRuntime, p: &cf_ledger::Project, role: Option<MemberRole>) -> Caller {
    match role {
        None => Caller::Person,
        Some(role) => {
            let name = format!("caller-{}", role.word());
            let m = rt
                .board
                .ledger()
                .member_by_name(p.id, &name)
                .unwrap()
                .unwrap_or_else(|| member_on(rt, p, &name, role, "mock", None, None));
            Caller::Member(m)
        }
    }
}

#[tokio::test]
async fn scope_reply_strips_all_diagnostics_for_non_diagnostic_roles_and_round_trips_wire() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");

    let member = member_with_diagnostics(MemberRole::Worker);
    let mut working_member = member_with_diagnostics(MemberRole::Worker);
    working_member.name = "w2".to_owned();
    working_member.status = Some(Osc7501Record {
        state: ProgramState::Working,
        kind: None,
        app: Some("stand".to_owned()),
        id: None,
        progress: None,
        msg: Some("compiling".to_owned()),
        blocked_seq: None,
    });
    working_member.terminals.clear();

    let task_model = task_with_diagnostics("T-1", BackupHold::Model, true);
    let task_errors = task_with_diagnostics("T-2", BackupHold::Errors, false);

    let board = BoardView {
        project: rt.project_shown(&p, &Caller::Person),
        members: vec![member.clone(), working_member.clone()],
        tasks: vec![task_model.clone(), task_errors.clone()],
        unread_for_you: 0,
        change: 1,
        pending_approvals: None,
    };

    let replies = vec![
        BoardReply::Board { board },
        BoardReply::Task { task: task_model.clone() },
        BoardReply::Accept { task: task_errors.clone() },
        BoardReply::TaskCancelled { task: task_model.clone(), cascaded: Vec::new(), already_cancelled: false },
        BoardReply::Member { member: member.clone() },
        BoardReply::MemberSwitched { member: member.clone(), moves: Vec::new(), start: None },
        BoardReply::MemberChanged { member: member.clone() },
        BoardReply::MemberStopped { member: member.clone(), all_ended: true },
        BoardReply::MemberStarted { member: member.clone(), failed: None },
    ];

    let all_callers: Vec<Option<MemberRole>> =
        std::iter::once(None).chain(MemberRole::ALL.into_iter().map(Some)).collect();

    for role in all_callers {
        let caller = caller_for(&rt, &p, role);
        // Independent test oracle (do not call `reads_diagnostics` itself to verify it).
        let expects_diag = matches!(role, None | Some(MemberRole::Counsel));
        for orig in &replies {
            let scoped = views::scope_reply(&caller, orig.clone());
            let json = serde_json::to_string(&scoped).expect("serialize scoped reply");
            let back: BoardReply = serde_json::from_str(&json).expect("deserialize scoped reply");
            assert_eq!(back, scoped, "Protocol 22 wire round-trip failed for {role:?}");

            if expects_diag {
                assert_eq!(&scoped, orig, "diagnostic caller {role:?} must receive reply unchanged");
                assert!(json.contains(MARKER), "diagnostic caller {role:?} must retain diagnostic detail");
            } else {
                assert!(!json.contains(MARKER), "non-diagnostic caller {role:?} leaked marker in wire JSON: {json}");
                assert!(
                    !json.contains("Usage limit"),
                    "non-diagnostic caller {role:?} leaked heading in wire JSON: {json}"
                );
                assert!(
                    !json.contains("666666")
                        && !json.contains("777777")
                        && !json.contains("888888")
                        && !json.contains("999999"),
                    "non-diagnostic caller {role:?} leaked reset/cooldown timestamp in wire JSON: {json}"
                );
                match &scoped {
                    BoardReply::Board { board } => {
                        let w1 = &board.members[0];
                        assert_eq!(w1.limit, None);
                        assert_eq!(w1.cooldown_reason, None);
                        assert_eq!(w1.cooldown_until_ms, None);
                        assert_eq!(w1.status.as_ref().unwrap().msg, None);
                        assert_eq!(w1.terminals[0].status.as_ref().unwrap().msg, None);
                        assert_eq!(w1.terminals[1].status.as_ref().unwrap().msg.as_deref(), Some("running build"));
                        assert_eq!(board.members[1].status.as_ref().unwrap().msg.as_deref(), Some("compiling"));

                        let t1 = &board.tasks[0];
                        let r1 = t1.refusal.as_ref().unwrap();
                        assert_eq!(r1.heading, "On hold");
                        assert_eq!(
                            r1.coverage,
                            Coverage::Held { why: HeldWhy::BackupHeld { hold: BackupHold::Other } }
                        );
                        assert_eq!(t1.slot_wait, Some(SlotWait::Resting { member: "w1".to_owned(), until_ms: None }));

                        let t2 = &board.tasks[1];
                        let r2 = t2.refusal.as_ref().unwrap();
                        assert_eq!(r2.heading, "On hold");
                        assert_eq!(
                            r2.coverage,
                            Coverage::Held { why: HeldWhy::BackupHeld { hold: BackupHold::Other } }
                        );
                        assert_eq!(
                            t2.slot_wait,
                            Some(SlotWait::Busy { member: "w2".to_owned(), holding: vec!["T-9".to_owned()] })
                        );
                    }
                    BoardReply::Task { task }
                    | BoardReply::Accept { task }
                    | BoardReply::TaskCancelled { task, .. } => {
                        let r = task.refusal.as_ref().unwrap();
                        assert_eq!(r.heading, "On hold");
                        assert_eq!(r.coverage, Coverage::Held { why: HeldWhy::BackupHeld { hold: BackupHold::Other } });
                    }
                    BoardReply::Member { member }
                    | BoardReply::MemberSwitched { member, .. }
                    | BoardReply::MemberChanged { member }
                    | BoardReply::MemberStopped { member, .. }
                    | BoardReply::MemberStarted { member, .. } => {
                        assert_eq!(member.limit, None);
                        assert_eq!(member.cooldown_reason, None);
                        assert_eq!(member.cooldown_until_ms, None);
                        assert_eq!(member.status.as_ref().unwrap().msg, None);
                        assert_eq!(member.terminals[0].status.as_ref().unwrap().msg, None);
                        assert_eq!(member.terminals[1].status.as_ref().unwrap().msg.as_deref(), Some("running build"));
                    }
                    other => panic!("unexpected variant: {other:?}"),
                }
            }
        }
    }
}

#[tokio::test]
async fn dispatch_scopes_live_and_replayed_op_id_replies_for_non_diagnostic_callers() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let chief = rt.board.ledger().chief(p.id).unwrap().unwrap();
    let counsel = member_on(&rt, &p, "counsel", MemberRole::Counsel, "mock", None, None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let key = routed_task_on(&rt, &p, &w1);
    let task_id = key.task.unwrap();
    let task_label = cf_proto::board::task_label(task_id);

    // Seed diagnostic facts on w1 and T-1: cooldown + usage refusal + BackupHeld(Model).
    rt.board.record_cooldown(w1.id, NOW + 888_888, &format!("model unavailable · {MARKER}")).unwrap();
    rt.board
        .ledger()
        .refusal_record(&Refusal {
            member_id: w1.id,
            task_id: Some(task_id),
            kind: RefusalKind::Usage,
            heading: format!("Usage limit reached · {MARKER}"),
            at_ms: NOW,
            provider_reset_ms: Some(NOW + 777_777),
            coverage: RefusalCoverage::Held(LedgerHeldWhy::BackupHeld(LedgerBackupHold::Model)),
            to_member_id: None,
            told: false,
            stage_id: None,
        })
        .unwrap();

    let chief_pass = format!("{GRANT_PREFIX}chief-1");
    let counsel_pass = format!("{GRANT_PREFIX}counsel-1");
    rt.board.ledger().run_grant_issue(&chief_pass, chief.id, None, 1, NOW).unwrap();
    rt.board.ledger().run_grant_issue(&counsel_pass, counsel.id, None, 1, NOW).unwrap();
    rt.slots().entry(PaneKey::own(chief.id)).or_default().live =
        Some(dummy_live_pane("chief", &chief_pass, Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0)));

    // Chief Show & TaskShow: zero diagnostics.
    let chief_show = rt.handle(Some(&chief_pass), Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap();
    let chief_show_json = serde_json::to_string(&chief_show).unwrap();
    assert!(!chief_show_json.contains(MARKER) && !chief_show_json.contains("Usage limit"), "{chief_show_json}");
    let chief_task = rt
        .handle(Some(&chief_pass), Some("p"), None, None, BoardCall::TaskShow { task_id: Some(task_label.clone()) })
        .unwrap();
    let chief_task_json = serde_json::to_string(&chief_task).unwrap();
    assert!(!chief_task_json.contains(MARKER) && !chief_task_json.contains("Usage limit"), "{chief_task_json}");

    // Person & Counsel Show & TaskShow: full diagnostics intact.
    for pass in [None, Some(counsel_pass.as_str())] {
        let show = rt.handle(pass, Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap();
        let show_json = serde_json::to_string(&show).unwrap();
        assert!(show_json.contains(MARKER) && show_json.contains("Usage limit"), "{pass:?}: {show_json}");
        let task =
            rt.handle(pass, Some("p"), None, None, BoardCall::TaskShow { task_id: Some(task_label.clone()) }).unwrap();
        let task_json = serde_json::to_string(&task).unwrap();
        assert!(task_json.contains("Usage limit") && task_json.contains("\"model\""), "{pass:?}: {task_json}");
    }

    // Mutating call with op_id (TaskCancel on T-1) by Chief:
    // both live reply AND fast-path replayed op_id receipt are scoped!
    let live = rt
        .handle(
            Some(&chief_pass),
            Some("p"),
            None,
            Some("op-cancel-scoped"),
            BoardCall::TaskCancel { task_id: task_label.clone(), reason: Some("stop".to_owned()) },
        )
        .unwrap();
    let replay = rt
        .handle(
            Some(&chief_pass),
            Some("p"),
            None,
            Some("op-cancel-scoped"),
            BoardCall::TaskCancel { task_id: task_label, reason: Some("stop".to_owned()) },
        )
        .unwrap();
    assert_eq!(live, replay);
    for reply in [live, replay] {
        let json = serde_json::to_string(&reply).unwrap();
        assert!(!json.contains(MARKER) && !json.contains("Usage limit"), "{json}");
    }
}

#[tokio::test]
async fn single_person_diagnostic_note_rules_and_isolation_from_moved_brief_and_history() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let ledger = rt.board.ledger();
    let chief = ledger.chief(p.id).unwrap().unwrap();
    let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "mock", None, None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None, None);
    let w1_b = member_on(&rt, &p, "w1-b", MemberRole::Worker, "mock", None, Some(w1.id));

    let person_notes = |task_id: Option<i64>| -> Vec<cf_ledger::Message> {
        ledger
            .messages_of(p.id)
            .unwrap()
            .into_iter()
            .filter(|m| m.from == Party::Board && m.to == Party::Person && (task_id.is_none() || m.task_id == task_id))
            .collect()
    };
    let member_notes = |member_id: i64, task_id: Option<i64>| -> Vec<cf_ledger::Message> {
        ledger
            .messages_of(p.id)
            .unwrap()
            .into_iter()
            .filter(|m| {
                m.from == Party::Board
                    && m.to == Party::Member(member_id)
                    && (task_id.is_none() || m.task_id == task_id)
            })
            .collect()
    };

    let usage = Cause::ProviderRefusal {
        kind: RefusalCause::Usage,
        detail: "quota reached, resets at 19:00 UTC",
        said: Some(MARKER),
        backup_why: None,
    };
    let rate = Cause::ProviderRefusal {
        kind: RefusalCause::Rate,
        detail: "rate limited, resets at 19:00 UTC",
        said: Some(MARKER),
        backup_why: None,
    };
    let model = Cause::ProviderRefusal {
        kind: RefusalCause::ModelUnavailable,
        detail: "model unavailable or moved",
        said: Some(MARKER),
        backup_why: None,
    };
    let harness_err = Cause::HarnessError {
        said: Some(MARKER),
        rested_note: Some("rested for 15 minutes after repeated harness errors"),
    };

    // 1. Chief-owned held task -> 1 sanitized note to Chief, 1 diagnostic note to Person (with task_id).
    let t_held = routed_task_on(&rt, &p, &w1).task.unwrap();
    ledger.task_set_given_by(t_held, Some(chief.id)).unwrap();
    ledger
        .refusal_record(&Refusal {
            member_id: w1.id,
            task_id: Some(t_held),
            kind: RefusalKind::Usage,
            heading: "Usage limit reached".to_owned(),
            at_ms: NOW,
            provider_reset_ms: Some(NOW + 3_600_000),
            coverage: RefusalCoverage::Held(LedgerHeldWhy::NoBackup),
            to_member_id: None,
            told: false,
            stage_id: None,
        })
        .unwrap();
    assert!(rt.board.tell_of(w1.id, Some(t_held), &cf_engine::Trouble::Refused(usage)).unwrap());
    let to_chief = member_notes(chief.id, Some(t_held));
    let to_person = person_notes(Some(t_held));
    assert_eq!(to_chief.len(), 1);
    assert!(!to_chief[0].body.contains(MARKER) && !to_chief[0].body.contains("19:00"), "{}", to_chief[0].body);
    assert_eq!(to_person.len(), 1);
    assert!(to_person[0].body.contains(MARKER) && to_person[0].body.contains("19:00"), "{}", to_person[0].body);

    // Person's diagnostic note is NEVER in Chief's or w1's History, and NEVER in `moved_brief`!
    let all_msgs = ledger.messages_of(p.id).unwrap();
    for viewer in [&chief, &w1] {
        let vis =
            rt.board.visible_history_messages(&Caller::Member(viewer.clone()), &p, viewer, all_msgs.clone()).unwrap();
        assert!(vis.iter().all(|m| !m.body.contains(MARKER)), "history leaked marker to {}: {vis:?}", viewer.name);
    }
    // Move `t_held` to `w1_b` and verify `w1_b`'s `moved_brief` omits Person's diagnostic note.
    assert!(rt.board.moved_to_backup(w1.id, t_held, &usage).unwrap().is_some());
    let backup_msgs: Vec<_> = ledger
        .messages_of(p.id)
        .unwrap()
        .into_iter()
        .filter(|m| m.to == Party::Member(w1_b.id) && m.task_id == Some(t_held))
        .collect();
    assert!(!backup_msgs.is_empty());
    assert!(
        backup_msgs.iter().all(|m| !m.body.contains(MARKER)),
        "moved_brief leaked Person diagnostic note: {backup_msgs:?}"
    );

    // 2. Seamless backup failover -> 0 notes to Person, sanitized note to Chief.
    let w1_b2 = member_on(&rt, &p, "w1-b2", MemberRole::Worker, "mock", None, None);
    let w1_b2_backup = member_on(&rt, &p, "w1-b2-b", MemberRole::Worker, "mock", None, Some(w1_b2.id));
    let t_moved = routed_task_on(&rt, &p, &w1_b2).task.unwrap();
    ledger.task_set_given_by(t_moved, Some(chief.id)).unwrap();
    assert!(rt.board.moved_to_backup(w1_b2.id, t_moved, &usage).unwrap().is_some());
    assert_eq!(person_notes(Some(t_moved)).len(), 0, "seamless failover must send 0 notes to Person");
    let chief_moved = member_notes(chief.id, Some(t_moved));
    assert_eq!(chief_moved.len(), 1);
    assert!(!chief_moved[0].body.contains(MARKER) && !chief_moved[0].body.contains("quota"), "{}", chief_moved[0].body);
    let _ = w1_b2_backup;

    // 3. Rate limit -> 0 notes to Person, sanitized note to Lead.
    let t_rate = routed_task_on(&rt, &p, &w1).task.unwrap();
    ledger.task_set_given_by(t_rate, Some(lead.id)).unwrap();
    assert!(rt.board.tell_of(w1.id, Some(t_rate), &cf_engine::Trouble::Refused(rate)).unwrap());
    assert_eq!(person_notes(Some(t_rate)).len(), 0, "rate limit must send 0 diagnostic notes to Person");
    let lead_rate = member_notes(lead.id, Some(t_rate));
    assert_eq!(lead_rate.len(), 1);
    assert!(!lead_rate[0].body.contains(MARKER) && !lead_rate[0].body.contains("rate limit"), "{}", lead_rate[0].body);

    // 4. ModelUnavailable unmoved & worker HarnessError owned by Lead -> 1 diagnostic note to Person each.
    let t_model = routed_task_on(&rt, &p, &w1).task.unwrap();
    ledger.task_set_given_by(t_model, Some(lead.id)).unwrap();
    assert!(rt.board.tell_of(w1.id, Some(t_model), &cf_engine::Trouble::Refused(model)).unwrap());
    assert_eq!(person_notes(Some(t_model)).len(), 1);
    assert!(person_notes(Some(t_model))[0].body.contains(MARKER));
    assert!(!member_notes(lead.id, Some(t_model))[0].body.contains(MARKER));

    let t_err = routed_task_on(&rt, &p, &w1).task.unwrap();
    ledger.task_set_given_by(t_err, Some(lead.id)).unwrap();
    assert!(rt.board.tell_of(w1.id, Some(t_err), &cf_engine::Trouble::HarnessError(harness_err)).unwrap());
    assert_eq!(person_notes(Some(t_err)).len(), 1);
    assert!(person_notes(Some(t_err))[0].body.contains(MARKER));
    assert!(!member_notes(lead.id, Some(t_err))[0].body.contains(MARKER));

    // 5. Move blocked owned by Lead -> 1 diagnostic note to Person, 1 sanitized note to Lead.
    let t_blocked = routed_task_on(&rt, &p, &w1).task.unwrap();
    ledger.task_set_given_by(t_blocked, Some(lead.id)).unwrap();
    rt.board.failover_blocked_notice(w1.id, t_blocked, &w1_b.name, &usage).unwrap();
    assert_eq!(person_notes(Some(t_blocked)).len(), 1);
    assert!(person_notes(Some(t_blocked))[0].body.contains(MARKER));
    assert!(!member_notes(lead.id, Some(t_blocked))[0].body.contains(MARKER));

    // 6. Person-owned unrecovered failures (Chief's task blocked & Chief attention) ->
    //    EXACTLY 1 note to Person each (NEVER duplicated!).
    let t_chief = ledger.task_add(p.id, "Chief job", "Do it.", 2).unwrap().id;
    ledger.task_set_assignee(t_chief, Some(chief.id), 3).unwrap();
    ledger.task_set_state(t_chief, TaskState::Working, 3).unwrap();
    rt.board.failover_blocked_notice(chief.id, t_chief, "chief-b", &usage).unwrap();
    let chief_task_person_notes = person_notes(Some(t_chief));
    assert_eq!(chief_task_person_notes.len(), 1, "Person-owned task must never duplicate diagnostic note");
    assert!(chief_task_person_notes[0].body.contains(MARKER));

    let before_chief_attn = person_notes(None).len();
    rt.board.alert_coordinator(chief.id, cf_engine::Attention::Blocked(usage)).unwrap();
    assert_eq!(
        person_notes(None).len(),
        before_chief_attn + 1,
        "Person-owned Chief attention must never duplicate diagnostic note"
    );
    assert!(person_notes(None).last().unwrap().body.contains(MARKER));

    // 7. Lead unrecovered Attention::Blocked (non-rate) & TurnFailed -> 1 diagnostic note to Person;
    //    Lead Rate -> 0 diagnostic notes to Person.
    let before_lead_person = person_notes(None).len();
    rt.board.alert_coordinator(lead.id, cf_engine::Attention::Blocked(rate)).unwrap();
    assert_eq!(person_notes(None).len(), before_lead_person, "Lead rate limit must send 0 diagnostic notes to Person");

    rt.board.alert_coordinator(lead.id, cf_engine::Attention::Blocked(harness_err)).unwrap();
    assert_eq!(person_notes(None).len(), before_lead_person + 1);
    assert!(person_notes(None).last().unwrap().body.contains(MARKER));

    rt.board.alert_coordinator(lead.id, cf_engine::Attention::TurnFailed(harness_err)).unwrap();
    assert_eq!(person_notes(None).len(), before_lead_person + 2);
    assert!(person_notes(None).last().unwrap().body.contains(MARKER));
}

#[cfg(unix)]
mod unix_behavior {
    use super::*;
    use cf_harness::record::{Refusal as HarnessRefusal, Refused as HarnessRefused};
    use cf_proto::board::HeldRetry;
    use teardown::{inject_unconfirmed, ControlledPane, Ends, Stand};

    fn refusal_with_marker(kind: HarnessRefused, resets_at_ms: Option<u64>) -> HarnessRefusal {
        HarnessRefusal { refused: kind, said: format!("{MARKER} provider said stop"), at_ms: Some(NOW), resets_at_ms }
    }

    fn trigger_error_stood(e: &Ends, pane: &ControlledPane, refusal: Option<HarnessRefusal>, said: Option<&str>) {
        let seq = e.live(pane.key, |live| {
            live.telling.status(1, Some(ProgramState::Error));
            live.error_seq
        });
        e.rt.error_stood(pane.key, &pane.id, seq, said.map(str::to_owned), (refusal, None));
    }

    fn pass_of(e: &Ends, member: i64) -> String {
        let pass = format!("{GRANT_PREFIX}{member}-{}", Uuid::new_v4());
        e.rt.board.ledger().run_grant_issue(&pass, member, None, 1, NOW).unwrap();
        pass
    }

    fn chief_id(e: &Ends) -> i64 {
        e.rt.board.ledger().chief(e.project.id).unwrap().unwrap().id
    }

    async fn wait_stop_proven(e: &Ends, key: PaneKey) {
        e.until(|e| {
            e.rt.board.ledger().latest_stop(key.member, key.task).unwrap().is_some_and(|s| s.proven_at_ms.is_some())
                && e.slot(key, |s| s.live.is_none() && s.stop_guard.is_none())
        })
        .await;
    }

    fn assert_no_marker_for_non_diagnostic_callers(e: &Ends, task_label: &str) {
        let chief_pass = pass_of(e, chief_id(e));
        let lead_pass = pass_of(e, e.owner);
        let seat_pass = pass_of(e, e.seat);
        for (who, pass) in [("chief", &chief_pass), ("lead", &lead_pass), ("seat", &seat_pass)] {
            let show = e.rt.handle(Some(pass), Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap();
            let show_json = serde_json::to_string(&show).unwrap();
            assert!(!show_json.contains(MARKER), "{who} Show JSON leaked marker: {show_json}");
            let task = e
                .rt
                .handle(Some(pass), Some("p"), None, None, BoardCall::TaskShow { task_id: Some(task_label.to_owned()) })
                .unwrap();
            let task_json = serde_json::to_string(&task).unwrap();
            assert!(!task_json.contains(MARKER), "{who} TaskShow JSON leaked marker: {task_json}");
            let history =
                e.rt.handle(
                    Some(pass),
                    Some("p"),
                    None,
                    None,
                    BoardCall::History {
                        message_id: None,
                        of: None,
                        page: Some(1),
                        find: None,
                        tools: false,
                        before: None,
                        limit: None,
                        participant: None,
                        dialogue: false,
                    },
                )
                .unwrap();
            let history_json = serde_json::to_string(&history).unwrap();
            assert!(!history_json.contains(MARKER), "{who} History JSON leaked marker: {history_json}");
        }
        // Check EVERY board message addressed to Chief, Lead, or seat has ZERO marker!
        let ledger = e.rt.board.ledger();
        for msg in ledger.messages_of(e.project.id).unwrap() {
            if matches!(msg.to, Party::Member(_)) {
                assert!(!msg.body.contains(MARKER), "message m-{} to {:?} leaked marker: {}", msg.id, msg.to, msg.body);
            }
        }
    }

    /// 17-leak marker matrix across all 8 failure scenarios + Lead failover & unrecovered failure:
    /// unique marker word and future reset time NEVER leak to Chief/Lead/Worker in notes, replies,
    /// JSON, History, or Lead handover, while Person and Counsel retain full diagnostics.
    #[tokio::test]
    async fn seventeen_leak_marker_matrix_across_all_scenarios() {
        let future_reset = Some(NOW + 7_200_000);

        // Scenario 1: Usage, backup free (seamless move) -> 0 notes to Person, 0 leaks to Chief/Lead.
        {
            let e = Ends::new(MemberRole::Worker);
            let backup = member_on(&e.rt, &e.project, "seat-b", MemberRole::Worker, "stand", None, Some(e.seat));
            let pane = e.pane(e.key);
            let tlabel = cf_proto::board::task_label(e.key.task.unwrap());
            trigger_error_stood(&e, &pane, Some(refusal_with_marker(HarnessRefused::Usage, future_reset)), None);
            e.until(|e| e.rt.board.ledger().task(e.key.task.unwrap()).unwrap().unwrap().assignee == Some(backup.id))
                .await;
            assert_no_marker_for_non_diagnostic_callers(&e, &tlabel);
            let person_notes: Vec<_> =
                e.rt.board
                    .ledger()
                    .messages_of(e.project.id)
                    .unwrap()
                    .into_iter()
                    .filter(|m| m.from == Party::Board && m.to == Party::Person)
                    .collect();
            assert!(person_notes.is_empty(), "seamless move sends 0 diagnostic notes to Person: {person_notes:?}");
        }

        // Scenario 2: Usage, no backup (held) -> 1 diagnostic note to Person, 0 leaks to Chief/Lead/Worker;
        // Counsel & Person keep full diagnostics.
        {
            let e = Ends::new(MemberRole::Worker);
            let counsel = member_on(&e.rt, &e.project, "counsel", MemberRole::Counsel, "stand", None, None);
            let pane = e.pane(e.key);
            let tlabel = cf_proto::board::task_label(e.key.task.unwrap());
            trigger_error_stood(&e, &pane, Some(refusal_with_marker(HarnessRefused::Usage, future_reset)), None);
            wait_stop_proven(&e, e.key).await;
            assert_no_marker_for_non_diagnostic_callers(&e, &tlabel);
            let person_notes: Vec<_> =
                e.rt.board
                    .ledger()
                    .messages_of(e.project.id)
                    .unwrap()
                    .into_iter()
                    .filter(|m| m.from == Party::Board && m.to == Party::Person && m.task_id == e.key.task)
                    .collect();
            assert_eq!(person_notes.len(), 1);
            assert!(person_notes[0].body.contains(MARKER), "{}", person_notes[0].body);

            // Counsel sees full diagnostic LogPage & Show/TaskShow!
            let counsel_pass = pass_of(&e, counsel.id);
            let log =
                e.rt.handle(
                    Some(&counsel_pass),
                    Some("p"),
                    None,
                    None,
                    BoardCall::LogPage {
                        task_id: None,
                        before_id: None,
                        limit: Some(50),
                        find: None,
                        compact: false,
                        message_id: None,
                    },
                )
                .unwrap();
            assert!(serde_json::to_string(&log).unwrap().contains(MARKER));
            let c_show =
                e.rt.handle(Some(&counsel_pass), Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap();
            assert!(serde_json::to_string(&c_show).unwrap().contains("Usage limit"));
        }

        // Scenario 3: Usage, backup on its own hold (BackupHeld Model & Errors) ->
        // Chief/Lead see BackupHeld(Other) + "its backup cannot take it now", never Model/Errors.
        for reason in ["model unavailable or moved", "repeated harness errors"] {
            let e = Ends::new(MemberRole::Worker);
            let backup = member_on(&e.rt, &e.project, "seat-b", MemberRole::Worker, "stand", None, Some(e.seat));
            e.rt.board.record_cooldown(backup.id, NOW + 7_200_000, reason).unwrap();
            let pane = e.pane(e.key);
            let tlabel = cf_proto::board::task_label(e.key.task.unwrap());
            trigger_error_stood(&e, &pane, Some(refusal_with_marker(HarnessRefused::Usage, future_reset)), None);
            wait_stop_proven(&e, e.key).await;
            assert_no_marker_for_non_diagnostic_callers(&e, &tlabel);

            let lead_pass = pass_of(&e, e.owner);
            let BoardReply::Task { task } =
                e.rt.handle(Some(&lead_pass), Some("p"), None, None, BoardCall::TaskShow { task_id: Some(tlabel) })
                    .unwrap()
            else {
                panic!("expected Task");
            };
            assert_eq!(
                task.refusal.unwrap().coverage,
                Coverage::Held { why: HeldWhy::BackupHeld { hold: BackupHold::Other } }
            );
        }

        // Scenario 4 & 5 & 6: Credit (held), Rate limit, Model unavailable (unmoved).
        for (kind, expect_person_notes) in [
            (HarnessRefused::Credits, 1usize),
            (HarnessRefused::Rate, 0usize),
            (HarnessRefused::ModelUnavailable, 1usize),
        ] {
            let e = Ends::new(MemberRole::Worker);
            let pane = e.pane(e.key);
            let tlabel = cf_proto::board::task_label(e.key.task.unwrap());
            trigger_error_stood(&e, &pane, Some(refusal_with_marker(kind, future_reset)), None);
            if matches!(kind, HarnessRefused::Credits) {
                wait_stop_proven(&e, e.key).await;
            }
            assert_no_marker_for_non_diagnostic_callers(&e, &tlabel);
            let person_notes: Vec<_> =
                e.rt.board
                    .ledger()
                    .messages_of(e.project.id)
                    .unwrap()
                    .into_iter()
                    .filter(|m| m.from == Party::Board && m.to == Party::Person && m.task_id == e.key.task)
                    .collect();
            assert_eq!(person_notes.len(), expect_person_notes, "{kind:?}: {person_notes:?}");
        }

        // Scenario 7: Harness error twice in a row (15m cooldown) -> zero marker/15m leak to Lead/Chief,
        // Person gets diagnostic note and sees cooldown.
        {
            let e = Ends::new(MemberRole::Worker);
            let pane = e.pane(e.key);
            let tlabel = cf_proto::board::task_label(e.key.task.unwrap());
            // First error, then second error -> triggers REPEATED_ERRORS 15m cooldown.
            trigger_error_stood(&e, &pane, None, Some(&format!("{MARKER} boom 1")));
            e.live(pane.key, |live| live.error_seq += 1);
            trigger_error_stood(&e, &pane, None, Some(&format!("{MARKER} boom 2")));
            assert_no_marker_for_non_diagnostic_callers(&e, &tlabel);
            let person_show = e.rt.handle(None, Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap();
            let BoardReply::Board { board } = person_show else { panic!("expected Board") };
            let seat_view = board.members.iter().find(|m| m.name == "seat").unwrap();
            assert!(seat_view.cooldown_until_ms.is_some(), "Person sees 15m cooldown");
        }

        // Scenario 8: Move blocked (stop not confirmed) -> zero marker to Lead/Chief, 1 diagnostic note to Person.
        {
            let e = Ends::new(MemberRole::Worker);
            let _backup = member_on(&e.rt, &e.project, "seat-b", MemberRole::Worker, "stand", None, Some(e.seat));
            let pane = e.pane(e.key);
            let tlabel = cf_proto::board::task_label(e.key.task.unwrap());
            inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
            trigger_error_stood(&e, &pane, Some(refusal_with_marker(HarnessRefused::Usage, future_reset)), None);
            e.until(|e| {
                e.rt.board
                    .ledger()
                    .refusal(e.seat, e.key.task)
                    .unwrap()
                    .is_some_and(|r| r.coverage == RefusalCoverage::Blocked)
            })
            .await;
            assert_no_marker_for_non_diagnostic_callers(&e, &tlabel);
            let person_notes: Vec<_> =
                e.rt.board
                    .ledger()
                    .messages_of(e.project.id)
                    .unwrap()
                    .into_iter()
                    .filter(|m| m.from == Party::Board && m.to == Party::Person && m.task_id == e.key.task)
                    .collect();
            assert_eq!(person_notes.len(), 1);
            assert!(person_notes[0].body.contains(MARKER));
        }

        // Scenario 9: Lead auto-swap handover on BOTH Usage refusal and standing HarnessError:
        // zero marker/cause/quota leak in handover; both use exact `"automatically moved to its backup"`.
        for (refusal, said) in
            [(Some(refusal_with_marker(HarnessRefused::Usage, future_reset)), None), (None, Some(MARKER))]
        {
            let e = Ends::new(MemberRole::Lead);
            let _backup =
                member_on(&e.rt, &e.project, "seat-b", MemberRole::Lead, "stand", Some("backup-m"), Some(e.seat));
            let pane = e.pane(e.key);
            trigger_error_stood(&e, &pane, refusal, said);
            e.until(|e| {
                e.rt.board
                    .ledger()
                    .messages_of(e.project.id)
                    .unwrap()
                    .iter()
                    .any(|m| m.kind == cf_proto::MessageKind::Handover && m.to == Party::Member(e.seat))
            })
            .await;
            let handover_msgs: Vec<_> =
                e.rt.board
                    .ledger()
                    .messages_of(e.project.id)
                    .unwrap()
                    .into_iter()
                    .filter(|m| m.kind == cf_proto::MessageKind::Handover && m.to == Party::Member(e.seat))
                    .collect();
            assert!(!handover_msgs.is_empty(), "Lead handover must exist");
            assert!(
                handover_msgs.iter().any(|m| m.body.contains("automatically moved to its backup")),
                "Lead handover must use exact sanitized phrasing: {handover_msgs:?}"
            );
            assert!(
                handover_msgs.iter().all(|m| !m.body.contains(MARKER)
                    && !m.body.contains("quota")
                    && !m.body.contains("switched to its backup by the board")),
                "unexpected leak or wording in Lead handover: {handover_msgs:?}"
            );
        }
    }

    /// Rule 1: Same-harness specialist immediately takes a routed task right after another's usage refusal.
    #[tokio::test]
    async fn rule_1_same_harness_specialist_takes_routed_task_right_after_usage_refusal() {
        let e = Ends::new(MemberRole::Worker);
        let w2 = member_on(&e.rt, &e.project, "w2", MemberRole::Worker, "stand", None, None);
        let pane = e.pane(e.key);
        trigger_error_stood(&e, &pane, Some(refusal_with_marker(HarnessRefused::Usage, Some(NOW + 7_200_000))), None);
        wait_stop_proven(&e, e.key).await;

        // Immediately create a new routed task for the same role & tier -> w2 takes it right away!
        let chief_pass = pass_of(&e, chief_id(&e));
        let BoardReply::Task { task } =
            e.rt.handle(
                Some(&chief_pass),
                Some("p"),
                None,
                None,
                BoardCall::TaskNew {
                    title: "Next".to_owned(),
                    brief: "Build next.".to_owned(),
                    assignee: None,
                    role: Some(MemberRole::Worker),
                    tier: Some(Tier::Standard),
                    needs: None,
                    after: None,
                    for_feature: None,
                    checks: None,
                    blind: false,
                },
            )
            .unwrap()
        else {
            panic!("expected Task");
        };
        assert_eq!(
            task.assignee.as_deref(),
            Some(w2.name.as_str()),
            "same-harness sibling must take routed task immediately"
        );
    }

    /// Rule 2: Primary is tried on a new task after host reopen with an old usage refusal fact in the store.
    #[tokio::test]
    async fn rule_2_primary_tried_on_new_task_after_host_reopen_with_old_usage_refusal() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("board.sqlite3");
        let open_rt = |stand: Arc<Stand>| {
            let cfg = BoardConfig {
                ledger_path: db.clone(),
                launches_root: tmp.path().join("launches"),
                cf4: PathBuf::from("/usr/bin/true"),
                env: Env::from_pairs([("HOME", tmp.path().as_os_str().to_os_string())]),
                harnesses: vec![stand],
                leftovers: Leftovers::End,
                #[cfg(feature = "fault-inject")]
                crash_at: None,
            };
            BoardRuntime::open_with(
                Ledger::open(&db).unwrap(),
                Arc::new(ManualClock::at(NOW)),
                cfg,
                &tmp.path().join("host.sock"),
                Arc::new(PaneRegistry::new()),
                tokio::runtime::Handle::current(),
            )
            .unwrap()
        };

        // First host run: w1 has an old usage refusal fact on completed T-1.
        let stand1 = Arc::new(Stand::default());
        let rt1 = open_rt(stand1);
        let p = project_of(&rt1, tmp.path(), "p");
        let chief = member_on(&rt1, &p, "chief", MemberRole::Chief, "stand", None, None);
        let w1 = member_on(&rt1, &p, "w1", MemberRole::Worker, "stand", None, None);
        let old_key = routed_task_on(&rt1, &p, &w1);
        let old_tid = old_key.task.unwrap();
        rt1.board
            .ledger()
            .refusal_record(&Refusal {
                member_id: w1.id,
                task_id: Some(old_tid),
                kind: RefusalKind::Usage,
                heading: "Usage limit reached".to_owned(),
                at_ms: NOW,
                provider_reset_ms: Some(NOW + 7_200_000),
                coverage: RefusalCoverage::Held(LedgerHeldWhy::NoBackup),
                to_member_id: None,
                told: false,
                stage_id: None,
            })
            .unwrap();
        rt1.board.ledger().task_set_state(old_tid, TaskState::Finished, NOW + 10).unwrap();
        drop(rt1);

        // Reopen host on the same sqlite file: resume project and verify new routed task IS assigned to and tried on w1!
        let stand2 = Arc::new(Stand::default());
        let rt2 = open_rt(Arc::clone(&stand2));
        rt2.set_paused(p.id, false);
        let _ = chief;
        let BoardReply::Task { task } = rt2
            .handle(
                None,
                Some("p"),
                None,
                None,
                BoardCall::TaskNew {
                    title: "Fresh".to_owned(),
                    brief: "Try primary.".to_owned(),
                    assignee: None,
                    role: Some(MemberRole::Worker),
                    tier: Some(Tier::Standard),
                    needs: None,
                    after: None,
                    for_feature: None,
                    checks: None,
                    blind: false,
                },
            )
            .unwrap()
        else {
            panic!("expected Task");
        };
        assert_eq!(task.assignee.as_deref(), Some("w1"));
        let new_tid = cf_proto::board::parse_label('T', &task.id).unwrap();
        let worker_key = PaneKey { member: w1.id, task: Some(new_tid) };
        rt2.deliver();
        // Assert the replacement worker pane itself launched for the new task (not Chief sharing `stand2`).
        let worker_pane_id = rt2
            .slots()
            .get(&worker_key)
            .and_then(|s| s.live.as_ref().map(|live| live.pane_id.clone()))
            .expect("primary worker pane must launch on the new task after host reopen");
        assert!(rt2.panes.get(&worker_pane_id).is_some_and(|h| h.snapshot().alive));
        rt2.panes.kill_all();
    }

    /// Rule 3 (recovery + persistent refusal + every NotTaken state + op_id replay + say T-n brief amend).
    #[tokio::test]
    async fn rule_3_held_retry_taken_persistent_refusal_not_taken_states_and_say_task_amend() {
        let future_reset = Some(NOW + 7_200_000);

        // (a) Recovery with provider_reset_ms still in the future + op_id replay + persistent refusal bound.
        {
            let e = Ends::new(MemberRole::Worker);
            let pane = e.pane(e.key);
            let tid = e.key.task.unwrap();
            let tlabel = cf_proto::board::task_label(tid);
            trigger_error_stood(&e, &pane, Some(refusal_with_marker(HarnessRefused::Usage, future_reset)), None);
            wait_stop_proven(&e, e.key).await;
            let launches_before = e.stand.launch_count();

            // Explicit coordinator note with op_id -> HeldRetry::Taken, 1 fresh launch!
            let lead_pass = pass_of(&e, e.owner);
            let call = BoardCall::Say {
                to: "seat".to_owned(),
                body: "Please try again now.".to_owned(),
                task_id: Some(tlabel.clone()),
            };
            let live = e.rt.handle(Some(&lead_pass), Some("p"), None, Some("op-retry-1"), call.clone()).unwrap();
            match &live {
                BoardReply::Message { held_retry, .. } => assert_eq!(*held_retry, Some(HeldRetry::Taken)),
                other => panic!("expected Message, got {other:?}"),
            }
            assert_eq!(e.stand.launch_count(), launches_before + 1, "must launch exactly once on retry");

            // Replay SAME op_id -> identical HeldRetry::Taken receipt, starts NOTHING new!
            let replay = e.rt.handle(Some(&lead_pass), Some("p"), None, Some("op-retry-1"), call).unwrap();
            assert_eq!(replay, live);
            assert_eq!(e.stand.launch_count(), launches_before + 1, "op_id replay must start nothing");

            // Persistent refusal: the fresh pane refuses again -> 1 new held note, zero retry loop on deliver().
            let second_pane = e.started(e.key);
            let held_notes_before =
                e.rt.board
                    .ledger()
                    .messages_of(e.project.id)
                    .unwrap()
                    .into_iter()
                    .filter(|m| m.to == Party::Member(e.owner) && m.body.contains("is on hold with @seat"))
                    .count();
            trigger_error_stood(&e, &second_pane, Some(refusal_with_marker(HarnessRefused::Usage, future_reset)), None);
            wait_stop_proven(&e, e.key).await;
            let held_notes_after =
                e.rt.board
                    .ledger()
                    .messages_of(e.project.id)
                    .unwrap()
                    .into_iter()
                    .filter(|m| m.to == Party::Member(e.owner) && m.body.contains("is on hold with @seat"))
                    .count();
            assert_eq!(held_notes_after, held_notes_before + 1, "persistent refusal sends 1 new note");
            let launches_after = e.stand.launch_count();
            for _ in 0..3 {
                e.rt.deliver();
            }
            assert_eq!(e.stand.launch_count(), launches_after, "no automatic retry loop after persistent refusal");
        }

        // (b) Every no-start state returns exact HeldRetry::NotTaken { why } + identical op_id replay + 0 launches!
        let check_not_taken = |e: &Ends, op_id: &str, expected_why: &str| {
            let tlabel = cf_proto::board::task_label(e.key.task.unwrap());
            let lead_pass = pass_of(e, e.owner);
            let launches_before = e.stand.launch_count();
            let call = BoardCall::Say { to: "seat".to_owned(), body: "Retry?".to_owned(), task_id: Some(tlabel) };
            let live = e.rt.handle(Some(&lead_pass), Some("p"), None, Some(op_id), call.clone()).unwrap();
            match &live {
                BoardReply::Message { held_retry: Some(HeldRetry::NotTaken { why }), .. } => {
                    assert_eq!(why, expected_why, "unexpected NotTaken reason");
                    assert!(!why.contains(MARKER) && !why.to_ascii_lowercase().contains("quota"));
                }
                other => panic!("expected NotTaken({expected_why:?}), got {other:?}"),
            }
            let replay = e.rt.handle(Some(&lead_pass), Some("p"), None, Some(op_id), call).unwrap();
            assert_eq!(replay, live, "op_id replay must preserve identical NotTaken receipt");
            assert_eq!(e.stand.launch_count(), launches_before, "NotTaken must start nothing");
        };

        // State 1: stop not confirmed yet (Moving / unproven stop).
        {
            let e = Ends::new(MemberRole::Worker);
            e.rt.board
                .ledger()
                .refusal_record(&Refusal {
                    member_id: e.seat,
                    task_id: e.key.task,
                    kind: RefusalKind::Usage,
                    heading: "Usage limit reached".to_owned(),
                    at_ms: NOW,
                    provider_reset_ms: future_reset,
                    coverage: RefusalCoverage::Held(LedgerHeldWhy::NoBackup),
                    to_member_id: None,
                    told: false,
                    stage_id: None,
                })
                .unwrap();
            check_not_taken(&e, "op-unconfirmed", "its stop is not confirmed yet");
            e.rt.deliver();
            assert_eq!(e.stand.launch_count(), 0);
        }

        // State 2: worker stopped.
        {
            let e = Ends::new(MemberRole::Worker);
            let pane = e.pane(e.key);
            trigger_error_stood(&e, &pane, Some(refusal_with_marker(HarnessRefused::Usage, future_reset)), None);
            wait_stop_proven(&e, e.key).await;
            e.rt.board.ledger().member_set_stopped(e.seat, true).unwrap();
            check_not_taken(&e, "op-stopped", "@seat is stopped");
            e.rt.deliver();
            assert_eq!(e.stand.launch_count(), 0);
        }

        // State 3: project paused.
        {
            let e = Ends::new(MemberRole::Worker);
            let pane = e.pane(e.key);
            trigger_error_stood(&e, &pane, Some(refusal_with_marker(HarnessRefused::Usage, future_reset)), None);
            wait_stop_proven(&e, e.key).await;
            e.rt.set_paused(e.project.id, true);
            check_not_taken(&e, "op-paused", "the project is paused");
            e.rt.deliver();
            assert_eq!(e.stand.launch_count(), 0);
        }

        // State 4: project archived.
        {
            let e = Ends::new(MemberRole::Worker);
            let pane = e.pane(e.key);
            trigger_error_stood(&e, &pane, Some(refusal_with_marker(HarnessRefused::Usage, future_reset)), None);
            wait_stop_proven(&e, e.key).await;
            e.rt.set_paused(e.project.id, true);
            e.rt.board.ledger().project_set_archived(e.project.id, Some(NOW)).unwrap();
            check_not_taken(&e, "op-archived", "the project is archived");
            e.rt.deliver();
            assert_eq!(e.stand.launch_count(), 0);
        }

        // State 5: interrupted move (`MoveNotCommitted`).
        {
            let e = Ends::new(MemberRole::Worker);
            let pane = e.pane(e.key);
            trigger_error_stood(&e, &pane, Some(refusal_with_marker(HarnessRefused::Usage, future_reset)), None);
            wait_stop_proven(&e, e.key).await;
            e.rt.board.ledger().refusal_end(e.seat, e.key.task).unwrap();
            e.rt.board
                .ledger()
                .refusal_record(&Refusal {
                    member_id: e.seat,
                    task_id: e.key.task,
                    kind: RefusalKind::Usage,
                    heading: "Usage limit reached".to_owned(),
                    at_ms: NOW,
                    provider_reset_ms: future_reset,
                    coverage: RefusalCoverage::Held(LedgerHeldWhy::MoveNotCommitted),
                    to_member_id: None,
                    told: false,
                    stage_id: None,
                })
                .unwrap();
            check_not_taken(&e, "op-interrupted", "its move was interrupted");
            e.rt.deliver();
            assert_eq!(e.stand.launch_count(), 0);
        }

        // State 6: blocked move (`Blocked`).
        {
            let e = Ends::new(MemberRole::Worker);
            let _backup = member_on(&e.rt, &e.project, "seat-b", MemberRole::Worker, "stand", None, Some(e.seat));
            let pane = e.pane(e.key);
            inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
            trigger_error_stood(&e, &pane, Some(refusal_with_marker(HarnessRefused::Usage, future_reset)), None);
            e.until(|e| {
                e.rt.board
                    .ledger()
                    .refusal(e.seat, e.key.task)
                    .unwrap()
                    .is_some_and(|r| r.coverage == RefusalCoverage::Blocked)
            })
            .await;
            check_not_taken(&e, "op-blocked", "its move is blocked: only the user can stop @seat");
            e.rt.deliver();
            assert_eq!(e.stand.launch_count(), 0);
        }

        // State 7: failed_starts >= START_TRIES.
        {
            let e = Ends::new(MemberRole::Worker);
            let pane = e.pane(e.key);
            trigger_error_stood(&e, &pane, Some(refusal_with_marker(HarnessRefused::Usage, future_reset)), None);
            wait_stop_proven(&e, e.key).await;
            e.rt.slots().entry(e.key).or_default().failed_starts = START_TRIES;
            check_not_taken(&e, "op-failed-twice", "it did not start twice: only the user can start it");
            e.rt.deliver();
            assert_eq!(e.stand.launch_count(), 0);
        }

        // (c) `say T-n` (`BoardCall::Say { to: "T-n", task_id: None }`) on a held unread task:
        // amends brief in place, returns BoardReply::Task (not Message), writes NO new message,
        // triggers NO wake/launch!
        {
            let e = Ends::new(MemberRole::Worker);
            // Finish initial seeded task so we can create a real unread Queued task via `TaskNew`
            // (whose unread task message matches `Board::given_body`).
            let old_tid = e.key.task.unwrap();
            e.rt.board.ledger().task_set_state(old_tid, TaskState::Finished, NOW).unwrap();
            let lead_pass = pass_of(&e, e.owner);
            let BoardReply::Task { task: created } =
                e.rt.handle(
                    Some(&lead_pass),
                    Some("p"),
                    None,
                    None,
                    BoardCall::TaskNew {
                        title: "Unread held".to_owned(),
                        brief: "Initial brief.".to_owned(),
                        assignee: Some("seat".to_owned()),
                        role: None,
                        tier: None,
                        needs: None,
                        after: None,
                        for_feature: None,
                        checks: None,
                        blind: false,
                    },
                )
                .unwrap()
            else {
                panic!("expected Task");
            };
            let tid = cf_proto::board::parse_label('T', &created.id).unwrap();
            let key = PaneKey { member: e.seat, task: Some(tid) };
            let pane = e.pane(key);
            trigger_error_stood(&e, &pane, Some(refusal_with_marker(HarnessRefused::Usage, future_reset)), None);
            wait_stop_proven(&e, key).await;
            let msgs_before = e.rt.board.ledger().messages_of(e.project.id).unwrap().len();
            let launches_before = e.stand.launch_count();

            let reply =
                e.rt.handle(
                    Some(&lead_pass),
                    Some("p"),
                    None,
                    None,
                    BoardCall::Say { to: created.id.clone(), body: "Amended detail.".to_owned(), task_id: None },
                )
                .unwrap();
            match reply {
                BoardReply::Task { task } => assert!(task.brief.contains("Amended detail."), "{}", task.brief),
                other => panic!("expected BoardReply::Task brief amend, got {other:?}"),
            }
            assert_eq!(
                e.rt.board.ledger().messages_of(e.project.id).unwrap().len(),
                msgs_before,
                "say T-n brief amend on held unread task must write NO new message"
            );
            assert_eq!(
                e.stand.launch_count(),
                launches_before,
                "say T-n brief amend on held unread task must trigger NO wake/launch"
            );
        }
    }

    /// Early exit with no classified refusal is bounded at `START_TRIES` (no retry loop).
    #[tokio::test]
    async fn early_exit_without_refusal_is_bounded_at_start_tries() {
        struct QuickExitHarness {
            starts: std::sync::atomic::AtomicUsize,
        }
        impl Harness for QuickExitHarness {
            fn id(&self) -> &'static str {
                "quick-exit"
            }
            fn flags(&self) -> &'static [Flag] {
                &[]
            }
            fn launch(&self, _member: &MemberLaunch<'_>) -> LaunchSpec {
                self.starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                LaunchSpec {
                    program: "/usr/bin/true".to_owned(),
                    args: Vec::new(),
                    env: Vec::new(),
                    files: Vec::new(),
                    door: DeliveryDoor::TypedLine { enter_after_ms: 50 },
                    status: StatusSource { settle_ms: 0, first_turn_within_ms: 0, passive_permission_block: None },
                    briefed: true,
                    conversation: Named::NotKept,
                }
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let harness = Arc::new(QuickExitHarness { starts: std::sync::atomic::AtomicUsize::new(0) });
        let rt = make_runtime_with(
            tmp.path(),
            Arc::new(ManualClock::at(NOW)),
            vec![Arc::clone(&harness) as Arc<dyn Harness>],
        );
        let p = project_with_chief(&rt, tmp.path(), "p");
        let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "quick-exit", None, None);
        let BoardReply::Task { task } = rt
            .handle(
                None,
                Some("p"),
                None,
                None,
                BoardCall::TaskNew {
                    title: "Quick".to_owned(),
                    brief: "Run it.".to_owned(),
                    assignee: Some(w1.name.clone()),
                    role: None,
                    tier: None,
                    needs: None,
                    after: None,
                    for_feature: None,
                    checks: None,
                    blind: false,
                },
            )
            .unwrap()
        else {
            panic!("expected Task");
        };
        let tid = cf_proto::board::parse_label('T', &task.id).unwrap();
        let key = PaneKey { member: w1.id, task: Some(tid) };

        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            rt.deliver();
            let done = rt.slots().get(&key).is_some_and(|s| s.failed_starts >= START_TRIES && s.live.is_none());
            if done {
                break;
            }
            assert!(Instant::now() < deadline, "did not reach START_TRIES bound");
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let bounded = harness.starts.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(bounded, START_TRIES as usize, "early exit must stop at START_TRIES");
        for _ in 0..4 {
            rt.deliver();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            harness.starts.load(std::sync::atomic::Ordering::SeqCst),
            bounded,
            "subsequent passes must not retry past START_TRIES"
        );
        rt.panes.kill_all();
    }

    /// T-1440 Blocker #1: Real `TaskAssign` on a held refusal (as BOTH owner and `Party::Person`)
    /// never embeds `fact.heading` or provider/quota words into the former worker's `History` or
    /// the Chief/Lead owner's `Inbox`.
    #[tokio::test]
    async fn blocker_1_move_held_task_never_leaks_heading_to_former_worker_history_or_owner_inbox() {
        for as_person in [false, true] {
            let e = Ends::new(MemberRole::Worker);
            let w2 = member_on(&e.rt, &e.project, "w2", MemberRole::Worker, "stand", None, None);
            let tid = e.key.task.unwrap();
            let tlabel = cf_proto::board::task_label(tid);
            let pane = e.pane(e.key);
            trigger_error_stood(
                &e,
                &pane,
                Some(refusal_with_marker(HarnessRefused::Usage, Some(NOW + 7_200_000))),
                None,
            );
            wait_stop_proven(&e, e.key).await;
            // Replace heading with an unmistakable sentinel marker to verify zero heading leaks.
            e.rt.board.ledger().refusal_end(e.seat, Some(tid)).unwrap();
            e.rt.board
                .ledger()
                .refusal_record(&Refusal {
                    member_id: e.seat,
                    task_id: Some(tid),
                    kind: RefusalKind::Usage,
                    heading: format!("Usage limit reached · {MARKER}"),
                    at_ms: NOW,
                    provider_reset_ms: Some(NOW + 7_200_000),
                    coverage: RefusalCoverage::Held(LedgerHeldWhy::NoBackup),
                    to_member_id: None,
                    told: false,
                    stage_id: None,
                })
                .unwrap();

            let lead_pass = pass_of(&e, e.owner);
            e.live(PaneKey::own(e.owner), |live| live.grant = lead_pass.clone());
            let caller_pass = (!as_person).then_some(lead_pass.as_str());
            let reply =
                e.rt.handle(
                    caller_pass,
                    Some("p"),
                    None,
                    Some(if as_person { "op-move-person" } else { "op-move-owner" }),
                    BoardCall::TaskAssign { task_id: tlabel.clone(), member: w2.name.clone() },
                )
                .unwrap();
            let BoardReply::Task { task } = reply else { panic!("expected Task: {reply:?}") };
            assert_eq!(task.assignee.as_deref(), Some("w2"));

            // Former worker's History: contains the neutral move record, ZERO marker / heading / quota.
            let seat_pass = pass_of(&e, e.seat);
            let seat_hist =
                e.rt.handle(
                    Some(&seat_pass),
                    Some("p"),
                    None,
                    None,
                    BoardCall::History {
                        message_id: None,
                        of: None,
                        page: Some(1),
                        find: None,
                        tools: false,
                        before: None,
                        limit: None,
                        participant: None,
                        dialogue: false,
                    },
                )
                .unwrap();
            let seat_hist_json = serde_json::to_string(&seat_hist).unwrap();
            assert!(seat_hist_json.contains("it was on hold on @seat"), "as_person={as_person}: {seat_hist_json}");
            assert!(
                !seat_hist_json.contains(MARKER)
                    && !seat_hist_json.contains("Usage limit")
                    && !seat_hist_json.to_ascii_lowercase().contains("quota"),
                "former worker History leaked heading (as_person={as_person}): {seat_hist_json}"
            );

            // Owner's Inbox: read every unread message (one per turn: hold note + Person-move note); ZERO leaks.
            let mut owner_inbox_all = String::new();
            for _ in 0..8 {
                e.live(PaneKey::own(e.owner), |live| live.read_this_turn = None);
                let owner_inbox = e.rt.handle(Some(&lead_pass), Some("p"), None, None, BoardCall::Inbox).unwrap();
                let more = match &owner_inbox {
                    BoardReply::Inbox { more, .. } => *more,
                    other => panic!("expected Inbox: {other:?}"),
                };
                owner_inbox_all.push_str(&serde_json::to_string(&owner_inbox).unwrap());
                if more == 0 {
                    break;
                }
            }
            if as_person {
                assert!(
                    owner_inbox_all.contains("it was on hold on @seat"),
                    "owner inbox missing neutral move note: {owner_inbox_all}"
                );
            }
            assert!(
                !owner_inbox_all.contains(MARKER)
                    && !owner_inbox_all.contains("Usage limit")
                    && !owner_inbox_all.to_ascii_lowercase().contains("quota"),
                "owner Inbox leaked heading (as_person={as_person}): {owner_inbox_all}"
            );
        }
    }

    /// T-1440 Blocker #2: Concurrent owner `TaskAssign` during an in-flight automatic move
    /// (`Coverage::Moving`) returns a neutral refusal error with zero `fact.heading` or provider text.
    #[tokio::test]
    async fn blocker_2_owner_task_assign_during_moving_stop_window_never_leaks_heading() {
        let e = Ends::new(MemberRole::Worker);
        let _backup = member_on(&e.rt, &e.project, "seat-b", MemberRole::Worker, "stand", None, Some(e.seat));
        let w2 = member_on(&e.rt, &e.project, "w2", MemberRole::Worker, "stand", None, None);
        let tid = e.key.task.unwrap();
        let tlabel = cf_proto::board::task_label(tid);
        // Set task to Queued so concurrent `TaskAssign` reaches `exhausted_assignment` -> `tasks.rs:1084`!
        e.rt.board.ledger().task_set_state(tid, TaskState::Queued, NOW).unwrap();
        let pane = e.pane(e.key);
        let lead_pass = pass_of(&e, e.owner);

        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let err_msg = std::thread::scope(|scope| {
            let worker_stop = scope.spawn(|| {
                teardown::with_delayed_result(ready_tx, release_rx, || {
                    trigger_error_stood(
                        &e,
                        &pane,
                        Some(refusal_with_marker(HarnessRefused::Usage, Some(NOW + 7_200_000))),
                        None,
                    );
                });
            });
            ready_rx.recv_timeout(teardown::PATIENCE).expect("stop in flight");
            assert_eq!(
                e.rt.board.ledger().refusal(e.seat, Some(tid)).unwrap().map(|f| f.coverage),
                Some(RefusalCoverage::Moving)
            );
            let res = e.rt.handle(
                Some(&lead_pass),
                Some("p"),
                None,
                None,
                BoardCall::TaskAssign { task_id: tlabel.clone(), member: w2.name.clone() },
            );
            let _ = release_tx.send(());
            worker_stop.join().unwrap();
            match res {
                Err(BoardError::Refused(msg)) => msg,
                other => panic!("expected Refused during Moving stop window, got {other:?}"),
            }
        });
        assert!(err_msg.contains("is being moved off @seat"), "{err_msg}");
        for forbidden in [MARKER, "Usage limit", "quota", "provider refusal"] {
            assert!(
                !err_msg.to_ascii_lowercase().contains(&forbidden.to_ascii_lowercase()),
                "Moving TaskAssign error leaked {forbidden:?}: {err_msg}"
            );
        }
    }

    /// T-1440 Important #1:
    /// - `Show` populates accurate `owner` & `caller_owns` for owner vs non-owner coordinators.
    /// - Pinned `say @w --task T-n` by a non-owner (Chief on a Lead-owned held task) returns
    ///   `HeldRetry::NotTaken` naming the owner and starts nothing, while the owner's `say` returns
    ///   `HeldRetry::Taken` and launches once.
    /// - `views.rs` suppresses generic `"a message to @w about T restarts it"` for blocked,
    ///   interrupted, and held recovery states.
    #[tokio::test]
    async fn important_1_owner_scoping_on_show_pinned_say_and_blocked_member_held_guidance() {
        let e = Ends::new(MemberRole::Worker);
        let lead2 = member_on(&e.rt, &e.project, "lead2", MemberRole::Lead, "stand", None, None);
        e.rt.slots().entry(PaneKey::own(lead2.id)).or_default().live =
            Some(dummy_live_pane("lead2", "lead2", Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0)));
        let tid = e.key.task.unwrap();
        let tlabel = cf_proto::board::task_label(tid);
        let pane = e.pane(e.key);
        trigger_error_stood(&e, &pane, Some(refusal_with_marker(HarnessRefused::Usage, Some(NOW + 7_200_000))), None);
        wait_stop_proven(&e, e.key).await;

        let chief_pass = pass_of(&e, chief_id(&e));
        let lead1_pass = pass_of(&e, e.owner);
        let lead2_pass = pass_of(&e, lead2.id);

        // 1. `Show` accurately populates `owner` & `caller_owns` for Lead1 (owner), Chief, and Lead2.
        for (who, pass, expect_owns) in
            [("lead1", &lead1_pass, true), ("chief", &chief_pass, false), ("lead2", &lead2_pass, false)]
        {
            let BoardReply::Board { board } =
                e.rt.handle(Some(pass), Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap()
            else {
                panic!("expected Board");
            };
            let t = board.tasks.iter().find(|t| t.id == tlabel).unwrap();
            assert_eq!(t.owner.as_deref(), Some("owner"), "{who}: {t:?}");
            assert_eq!(t.caller_owns, expect_owns, "{who}: {t:?}");
        }

        // 2. Member view (`views.rs:425-445`) suppresses generic `"a message ... restarts it"` for
        //    held (with unread == 0), interrupted (`MoveNotCommitted`), and blocked (`Blocked`) states.
        assert_eq!(e.rt.board.waiting_for(e.seat, Some(tid)).unwrap(), 0);
        let held_member = e.rt.member_view(&e.member(), views::Viewer::Member).unwrap();
        assert!(
            !held_member.held.as_deref().unwrap_or("").contains("a message to @seat"),
            "held task must not emit generic restart-by-message guidance: {:?}",
            held_member.held
        );

        // 3. Pinned `say @seat --task T-1` by non-owner Chief -> `HeldRetry::NotTaken` naming owner, 0 launches!
        let launches_before = e.stand.launch_count();
        let chief_say =
            e.rt.handle(
                Some(&chief_pass),
                Some("p"),
                None,
                Some("op-chief-non-owner-say"),
                BoardCall::Say {
                    to: "seat".to_owned(),
                    body: "Chief nudging".to_owned(),
                    task_id: Some(tlabel.clone()),
                },
            )
            .unwrap();
        match &chief_say {
            BoardReply::Message { held_retry: Some(HeldRetry::NotTaken { why }), .. } => {
                assert_eq!(why, "only the task's owner (@owner) or the user can retry it");
            }
            other => panic!("expected HeldRetry::NotTaken for non-owner Chief, got {other:?}"),
        }
        assert_eq!(e.stand.launch_count(), launches_before, "non-owner say must not launch worker");
        // Replay preserves identical NotTaken receipt.
        let chief_replay =
            e.rt.handle(
                Some(&chief_pass),
                Some("p"),
                None,
                Some("op-chief-non-owner-say"),
                BoardCall::Say {
                    to: "seat".to_owned(),
                    body: "Chief nudging".to_owned(),
                    task_id: Some(tlabel.clone()),
                },
            )
            .unwrap();
        assert_eq!(chief_replay, chief_say);

        // 4. Pinned `say @seat --task T-1` by owner Lead1 -> `HeldRetry::Taken`, 1 launch!
        let lead_say =
            e.rt.handle(
                Some(&lead1_pass),
                Some("p"),
                None,
                Some("op-owner-say"),
                BoardCall::Say { to: "seat".to_owned(), body: "Owner retry".to_owned(), task_id: Some(tlabel) },
            )
            .unwrap();
        assert!(matches!(lead_say, BoardReply::Message { held_retry: Some(HeldRetry::Taken), .. }), "{lead_say:?}");
        assert_eq!(e.stand.launch_count(), launches_before + 1);

        // 5. Blocked move with unread == 0 -> `views.rs` suppresses generic restart-by-message AND
        //    never promises `cf4 team start` to Person!
        {
            let eb = Ends::new(MemberRole::Worker);
            let _backup = member_on(&eb.rt, &eb.project, "seat-b", MemberRole::Worker, "stand", None, Some(eb.seat));
            let pane_b = eb.pane(eb.key);
            inject_unconfirmed(&eb.rt, &pane_b.id, pane_b.run_gen);
            trigger_error_stood(
                &eb,
                &pane_b,
                Some(refusal_with_marker(HarnessRefused::Usage, Some(NOW + 7_200_000))),
                None,
            );
            eb.until(|eb| {
                eb.rt
                    .board
                    .ledger()
                    .refusal(eb.seat, eb.key.task)
                    .unwrap()
                    .is_some_and(|r| r.coverage == RefusalCoverage::Blocked)
            })
            .await;
            // Clear start_error to specifically exercise the `views.rs:434-446` `under_way_with_nothing_to_read` branch.
            eb.rt.slots().entry(eb.key).or_default().start_error = None;
            let member_held = eb.rt.member_view(&eb.member(), views::Viewer::Member).unwrap().held.unwrap_or_default();
            assert!(
                member_held.contains("only the user can stop it") && !member_held.contains("a message"),
                "{member_held}"
            );
            let person_held = eb.rt.member_view(&eb.member(), views::Viewer::Person).unwrap().held.unwrap_or_default();
            assert!(!person_held.contains("cf4 team start"), "{person_held}");
        }
    }

    /// T-1440 Important #2: Lead exchange carries typed `Cause` for BOTH quota refusals AND harness
    /// errors so `Party::Person` receives ONE full technical diagnostic note on blocked stop or
    /// lost backup, deduplicated across late stop proof, while Chief receives zero raw diagnostics.
    #[tokio::test]
    async fn important_2_lead_exchange_typed_cause_to_person_and_dedup_for_quota_and_harness_error() {
        for is_quota in [true, false] {
            for blocked_then_late_proof in [true, false] {
                let case = format!("is_quota={is_quota}, blocked_then_late={blocked_then_late_proof}");
                let e = Ends::new(MemberRole::Lead);
                let backup =
                    member_on(&e.rt, &e.project, "seat-b", MemberRole::Lead, "stand", Some("backup-m"), Some(e.seat));
                let pane = e.pane(e.key);
                let l = e.rt.board.ledger();
                let chief = chief_id(&e);
                let refusal = is_quota.then(|| refusal_with_marker(HarnessRefused::Usage, Some(NOW + 7_200_000)));
                let said = (!is_quota).then_some(MARKER);

                if blocked_then_late_proof {
                    inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
                    trigger_error_stood(&e, &pane, refusal, said);
                    pane.assert_ended();
                    // Blocked stop sent EXACTLY 1 full technical diagnostic note to Person (with MARKER)!
                    let person_after_block = l.unread_for_person(e.project.id).unwrap();
                    assert_eq!(person_after_block.len(), 1, "{case}: {person_after_block:?}");
                    assert!(
                        person_after_block[0].body.contains(MARKER)
                            && person_after_block[0].body.contains("did not confirm its stop"),
                        "{case}: {}",
                        person_after_block[0].body
                    );
                    assert!(l.unread_for_member(chief).unwrap().is_empty(), "{case}");

                    // Backup is then stopped, late proof arrives -> Chief gets 1 sanitized alert,
                    // Person STILL has 1 diagnostic note total (deduplicated!).
                    l.member_set_stopped(backup.id, true).unwrap();
                    assert!(e.rt.end_leftovers(&pane.handle));
                    e.passes();
                    let chief_notes = l.unread_for_member(chief).unwrap();
                    assert_eq!(chief_notes.len(), 1, "{case}: {chief_notes:?}");
                    assert!(!chief_notes[0].body.contains(MARKER), "{case}: {}", chief_notes[0].body);
                    let person_final = l.unread_for_person(e.project.id).unwrap();
                    assert_eq!(
                        person_final.len(),
                        1,
                        "{case}: Person diagnostic note must be deduplicated across late proof: {person_final:?}"
                    );
                } else {
                    // Normal stop, backup stopped mid-stop -> Chief gets 1 sanitized alert (no MARKER),
                    // Person gets 1 full technical diagnostic note WITH MARKER!
                    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
                    let (release_tx, release_rx) = std::sync::mpsc::channel();
                    std::thread::scope(|scope| {
                        let stop_thread = scope.spawn(|| {
                            teardown::with_delayed_result(ready_tx, release_rx, || {
                                trigger_error_stood(&e, &pane, refusal, said);
                            });
                        });
                        ready_rx.recv_timeout(teardown::PATIENCE).expect("lead stop in flight");
                        l.member_set_stopped(backup.id, true).unwrap();
                        let _ = release_tx.send(());
                        stop_thread.join().unwrap();
                    });
                    e.passes();
                    let chief_notes = l.unread_for_member(chief).unwrap();
                    assert_eq!(chief_notes.len(), 1, "{case}: {chief_notes:?}");
                    assert!(!chief_notes[0].body.contains(MARKER), "{case}: {}", chief_notes[0].body);
                    let person_notes = l.unread_for_person(e.project.id).unwrap();
                    assert_eq!(person_notes.len(), 1, "{case}: {person_notes:?}");
                    assert!(
                        person_notes[0].body.contains(MARKER),
                        "{case}: Person must receive full typed diagnostic cause: {}",
                        person_notes[0].body
                    );
                }
            }
        }
    }
}
