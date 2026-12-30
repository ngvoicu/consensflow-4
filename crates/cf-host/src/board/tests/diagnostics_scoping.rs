//! Provider diagnostics are private to the person, including replayed replies, the
//! project log, task history, handoffs and notices for a blocked member.

use super::*;
use cf_engine::{Cause, RefusalCause};
use cf_ledger::{Party, RefusalKind};
use cf_proto::board::{Coverage, LimitKind, LimitView, RouteView, SlotWait, TaskRefusalView};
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
        tier: role.takes_tasks().then_some(Tier::Standard),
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
                launch_warning: Some(format!("no hooks · {MARKER}")),
                harness: Some(MARKER.to_owned()),
            },
            TerminalView {
                task: Some("T-2".to_owned()),
                pane_id: "p-2".to_owned(),
                running: true,
                status: Some(work_status),
                held: None,
                launch_warning: None,
                harness: None,
            },
        ],
        off: None,
        availability: cf_proto::Availability::Blocked {
            kind: LimitKind::Usage,
            key: cf_proto::RetryKey { incident: 3, version: 1 },
            task: Some("T-1".into()),
            since_ms: NOW,
            retry_at_ms: None,
            retrying: false,
            actions: vec![cf_proto::BlockAction::TryAgain],
        },
        board_links: None,
        limit: Some(LimitView {
            kind: LimitKind::Usage,
            heading: format!("Usage limit reached · {MARKER}"),
            at_ms: Some(NOW),
            task: Some("T-1".to_owned()),
            provider_reset_ms: Some(NOW + 888_888),
            pause_until_ms: Some(NOW + 777_777),
        }),
        is_consensus_coordinator: false,
        in_consensus: false,
        launch_warning: Some(format!("no hooks · {MARKER}")),
    }
}

fn task_with_diagnostics(id: &str, resting: bool) -> cf_proto::TaskView {
    cf_proto::TaskView {
        id: id.to_owned(),
        title: "Work".to_owned(),
        brief: "Do it.".to_owned(),
        state: TaskState::Working,
        assignee: Some("w1".to_owned()),
        result: None,
        changed_at_ms: NOW,
        routed: Some(RouteView { role: MemberRole::Worker, tier: Tier::Standard, asked: None, stored_role: None }),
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
            coverage: Coverage::Held { not_moved_to: None },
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
                .unwrap_or_else(|| member_on(rt, p, &name, role, "mock", None));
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

    let task_model = task_with_diagnostics("T-1", true);
    let task_errors = task_with_diagnostics("T-2", false);

    let board = BoardView {
        project: rt.project_shown(&p, &Caller::Person),
        members: vec![member.clone(), working_member.clone()],
        tasks: vec![task_model.clone(), task_errors.clone()],
        unread_for_you: 0,
        change: 1,
        pending_approvals: None,
        default_team_differing: Vec::new(),
        consensus: None,
        routines_attention: None,
    };

    let replies = vec![
        BoardReply::Board { board },
        BoardReply::Task { task: task_model.clone() },
        BoardReply::Accept { task: task_errors.clone() },
        BoardReply::TaskCancelled { task: task_model.clone() },
        BoardReply::Member { member: member.clone() },
        BoardReply::MemberSwitched { member: member.clone(), start: None },
        BoardReply::MemberChanged { member: member.clone() },
        BoardReply::MemberStopped { member: member.clone(), all_ended: true },
        BoardReply::MemberStarted { member: member.clone(), failed: None },
    ];

    let all_callers: Vec<Option<MemberRole>> =
        std::iter::once(None).chain(MemberRole::ALL.into_iter().map(Some)).collect();

    for role in all_callers {
        let caller = caller_for(&rt, &p, role);
        // Independent test oracle (do not call `reads_diagnostics` itself to verify it).
        let expects_diag = role.is_none();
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
                        assert!(
                            matches!(&w1.availability, cf_proto::Availability::Blocked { actions, .. } if actions.is_empty())
                        );
                        assert_eq!(w1.status.as_ref().unwrap().msg, None);
                        assert_eq!(w1.terminals[0].status.as_ref().unwrap().msg, None);
                        assert_eq!(w1.terminals[1].status.as_ref().unwrap().msg, None);
                        assert_eq!(board.members[1].status.as_ref().unwrap().msg, None);

                        let t1 = &board.tasks[0];
                        let r1 = t1.refusal.as_ref().unwrap();
                        assert_eq!(r1.heading, "On hold");
                        assert_eq!(r1.coverage, Coverage::Held { not_moved_to: None });
                        assert_eq!(t1.slot_wait, Some(SlotWait::Resting { member: "w1".to_owned(), until_ms: None }));

                        let t2 = &board.tasks[1];
                        let r2 = t2.refusal.as_ref().unwrap();
                        assert_eq!(r2.heading, "On hold");
                        assert_eq!(r2.coverage, Coverage::Held { not_moved_to: None });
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
                        assert_eq!(r.coverage, Coverage::Held { not_moved_to: None });
                    }
                    BoardReply::Member { member }
                    | BoardReply::MemberSwitched { member, .. }
                    | BoardReply::MemberChanged { member }
                    | BoardReply::MemberStopped { member, .. }
                    | BoardReply::MemberStarted { member, .. } => {
                        assert_eq!(member.limit, None);
                        assert_eq!(member.status.as_ref().unwrap().msg, None);
                        assert_eq!(member.terminals[0].status.as_ref().unwrap().msg, None);
                        assert_eq!(member.terminals[1].status.as_ref().unwrap().msg, None);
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
    let counsel = member_on(&rt, &p, "counsel", MemberRole::Counsel, "mock", None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let key = routed_task_on(&rt, &p, &w1);
    let task_id = key.task.unwrap();
    let task_label = cf_proto::board::task_label(task_id);

    rt.board
        .ledger()
        .member_block_record(
            w1.id,
            Some(task_id),
            &cf_ledger::BlockEvidence {
                kind: RefusalKind::Usage,
                heading: MARKER,
                at_ms: NOW,
                provider_reset_ms: Some(NOW + 777_777),
            },
        )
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

    // Counsel can inspect the log but never sees the person's diagnostics.
    for pass in [None, Some(counsel_pass.as_str())] {
        let show = rt.handle(pass, Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap();
        let show_json = serde_json::to_string(&show).unwrap();
        assert_eq!(show_json.contains("Usage limit"), pass.is_none(), "{pass:?}: {show_json}");
        let task =
            rt.handle(pass, Some("p"), None, None, BoardCall::TaskShow { task_id: Some(task_label.clone()) }).unwrap();
        let task_json = serde_json::to_string(&task).unwrap();
        assert_eq!(task_json.contains("Usage limit"), pass.is_none(), "{pass:?}: {task_json}");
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
    let guide = member_on(&rt, &p, "guide1", MemberRole::Counsel, "mock", None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);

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
    };
    let rate = Cause::ProviderRefusal {
        kind: RefusalCause::Rate,
        detail: "rate limited, resets at 19:00 UTC",
        said: Some(MARKER),
    };
    let model = Cause::ProviderRefusal {
        kind: RefusalCause::ModelUnavailable,
        detail: "model unavailable or moved",
        said: Some(MARKER),
    };
    let harness_err = Cause::HarnessError {
        said: Some(MARKER),
        rested_note: Some("rested for 15 minutes after repeated harness errors"),
    };

    // 1. Chief-owned held task -> 1 sanitized note to Chief, 1 diagnostic note to Person (with task_id).
    let t_held = routed_task_on(&rt, &p, &w1).task.unwrap();
    ledger.task_set_given_by(t_held, Some(chief.id)).unwrap();

    block_on(ledger, PaneKey { member: w1.id, task: Some(t_held) });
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

    proven_stop(ledger, PaneKey { member: w1.id, task: Some(t_held) });
    let w2 = member_on(&rt, &p, "w2", MemberRole::Worker, "mock", None);
    rt.handle(None, Some("p"), None, None, assign_to(cf_proto::board::task_label(t_held), "w2")).unwrap();
    let moved_msgs: Vec<_> = ledger
        .messages_of(p.id)
        .unwrap()
        .into_iter()
        .filter(|m| m.to == Party::Member(w2.id) && m.task_id == Some(t_held))
        .collect();
    assert!(!moved_msgs.is_empty());
    assert!(
        moved_msgs.iter().all(|m| !m.body.contains(MARKER)),
        "moved_brief leaked Person diagnostic note: {moved_msgs:?}"
    );
    // 3. Rate limit -> 0 notes to Person, sanitized note to Chief.
    let t_rate = routed_task_on(&rt, &p, &w1).task.unwrap();
    ledger.task_set_given_by(t_rate, Some(chief.id)).unwrap();
    assert!(rt.board.tell_of(w1.id, Some(t_rate), &cf_engine::Trouble::Refused(rate)).unwrap());
    assert_eq!(person_notes(Some(t_rate)).len(), 0, "rate limit must send 0 diagnostic notes to Person");
    let chief_rate = member_notes(chief.id, Some(t_rate));
    assert_eq!(chief_rate.len(), 1);
    assert!(
        !chief_rate[0].body.contains(MARKER) && !chief_rate[0].body.contains("rate limit"),
        "{}",
        chief_rate[0].body
    );

    // 4. ModelUnavailable unmoved & worker HarnessError owned by Chief -> 1 diagnostic note to Person each.
    let t_model = routed_task_on(&rt, &p, &w1).task.unwrap();
    ledger.task_set_given_by(t_model, Some(chief.id)).unwrap();
    assert!(rt.board.tell_of(w1.id, Some(t_model), &cf_engine::Trouble::Refused(model)).unwrap());
    assert_eq!(person_notes(Some(t_model)).len(), 1);
    assert!(person_notes(Some(t_model))[0].body.contains(MARKER));
    assert!(!member_notes(chief.id, Some(t_model))[0].body.contains(MARKER));

    let t_err = routed_task_on(&rt, &p, &w1).task.unwrap();
    ledger.task_set_given_by(t_err, Some(chief.id)).unwrap();
    assert!(rt.board.tell_of(w1.id, Some(t_err), &cf_engine::Trouble::HarnessError(harness_err)).unwrap());
    assert_eq!(person_notes(Some(t_err)).len(), 1);
    assert!(person_notes(Some(t_err))[0].body.contains(MARKER));
    assert!(!member_notes(chief.id, Some(t_err))[0].body.contains(MARKER));
    // A Chief has a standing terminal. Its failure goes directly to the person once.
    let before_chief_attn = person_notes(None).len();
    rt.board.alert_coordinator(chief.id, cf_engine::Attention::Blocked(usage)).unwrap();
    assert_eq!(
        person_notes(None).len(),
        before_chief_attn + 1,
        "Person-owned Chief attention must never duplicate diagnostic note"
    );
    assert!(person_notes(None).last().unwrap().body.contains(MARKER));

    // Standing seats alert the person directly, including rate limits.
    let before = person_notes(None).len();
    for (count, attention) in [
        cf_engine::Attention::Blocked(rate),
        cf_engine::Attention::Blocked(harness_err),
        cf_engine::Attention::TurnFailed(harness_err),
    ]
    .into_iter()
    .enumerate()
    {
        rt.board.alert_coordinator(guide.id, attention).unwrap();
        assert_eq!(person_notes(None).len(), before + count + 1);
        assert!(person_notes(None).last().unwrap().body.contains(MARKER));
    }
}
#[cfg(unix)]
mod unix_behavior {
    use super::*;
    use cf_harness::record::{Refusal as HarnessRefusal, Refused as HarnessRefused};
    use teardown::{inject_unconfirmed, ControlledPane, Ends};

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
        let seat_pass = pass_of(e, e.seat);
        for (who, pass) in [("chief", &chief_pass), ("seat", &seat_pass)] {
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
        // Check EVERY board message addressed to Chief or seat has ZERO marker!
        let ledger = e.rt.board.ledger();
        for msg in ledger.messages_of(e.project.id).unwrap() {
            if matches!(msg.to, Party::Member(_)) {
                assert!(!msg.body.contains(MARKER), "message m-{} to {:?} leaked marker: {}", msg.id, msg.to, msg.body);
            }
        }
    }

    #[tokio::test]
    async fn diagnostic_markers_are_private_across_refusals_and_harness_errors() {
        let future_reset = Some(NOW + 7_200_000);
        {
            let e = Ends::new(MemberRole::Worker);
            e.rt.board.ledger().project_auto_quota_recovery(e.project.id, false).unwrap();
            let counsel = member_on(&e.rt, &e.project, "counsel", MemberRole::Counsel, "stand", None);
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
            assert!(!serde_json::to_string(&log).unwrap().contains(MARKER));
            let c_show =
                e.rt.handle(Some(&counsel_pass), Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap();
            assert!(!serde_json::to_string(&c_show).unwrap().contains("Usage limit"));
        }

        for (kind, expect_person_notes) in [
            (HarnessRefused::Credits, 1usize),
            (HarnessRefused::Rate, 0usize),
            (HarnessRefused::ModelUnavailable, 1usize),
        ] {
            let e = Ends::new(MemberRole::Worker);
            e.rt.board.ledger().project_auto_quota_recovery(e.project.id, false).unwrap();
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

        // Scenario 7: Harness error twice in a row (15m cooldown) -> zero marker/15m leak to Chief,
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
            assert!(matches!(seat_view.availability, cf_proto::Availability::Resting { .. }));
        }
    }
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
        let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "quick-exit", None);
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
                    checks: None,
                    specs: None,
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

    /// T-1440 Blocker #1: Real `TaskAssign` on a held refusal (by name or role as `Party::Person`)
    /// never embeds `fact.heading` or provider/quota words into the former worker's `History` or
    /// the Chief owner's `Inbox`.
    #[tokio::test]
    async fn blocker_1_move_held_task_never_leaks_heading_to_former_worker_history_or_owner_inbox() {
        for named in [false, true] {
            let e = Ends::new(MemberRole::Worker);
            e.rt.board.ledger().project_auto_quota_recovery(e.project.id, false).unwrap();
            let w2 = member_on(&e.rt, &e.project, "w2", MemberRole::Worker, "stand", None);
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

            e.rt.board
                .ledger()
                .member_block_record(
                    e.seat,
                    Some(tid),
                    &cf_ledger::BlockEvidence {
                        kind: RefusalKind::Usage,
                        heading: MARKER,
                        at_ms: NOW,
                        provider_reset_ms: None,
                    },
                )
                .unwrap();
            let owner_pass = pass_of(&e, e.owner);
            e.live(PaneKey::own(e.owner), |live| live.grant = owner_pass.clone());

            let reply =
                e.rt.handle(
                    None,
                    Some("p"),
                    None,
                    Some(if named { "op-move-person" } else { "op-move-owner" }),
                    if named { assign_to(tlabel.clone(), &w2.name) } else { assign_worker(tlabel.clone()) },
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
            assert!(seat_hist_json.contains("it was on hold on @seat"), "named={named}: {seat_hist_json}");
            assert!(
                !seat_hist_json.contains(MARKER)
                    && !seat_hist_json.contains("Usage limit")
                    && !seat_hist_json.to_ascii_lowercase().contains("quota"),
                "former worker History leaked heading (named={named}): {seat_hist_json}"
            );

            // Owner's Inbox: read every unread message (one per turn: hold note + Person-move note); ZERO leaks.
            let mut owner_inbox_all = String::new();
            for _ in 0..8 {
                e.live(PaneKey::own(e.owner), |live| live.read_this_turn = None);
                let owner_inbox = e.rt.handle(Some(&owner_pass), Some("p"), None, None, BoardCall::Inbox).unwrap();
                let more = match &owner_inbox {
                    BoardReply::Inbox { more, .. } => *more,
                    other => panic!("expected Inbox: {other:?}"),
                };
                owner_inbox_all.push_str(&serde_json::to_string(&owner_inbox).unwrap());
                if more == 0 {
                    break;
                }
            }
            {
                assert!(
                    owner_inbox_all.contains("it was on hold on @seat"),
                    "owner inbox missing neutral move note: {owner_inbox_all}"
                );
            }
            assert!(
                !owner_inbox_all.contains(MARKER)
                    && !owner_inbox_all.contains("Usage limit")
                    && !owner_inbox_all.to_ascii_lowercase().contains("quota"),
                "owner Inbox leaked heading (named={named}): {owner_inbox_all}"
            );
        }
    }
    #[tokio::test]
    async fn important_1_owner_scoping_on_show_pinned_say_and_blocked_member_held_guidance() {
        let e = Ends::new(MemberRole::Worker);
        let guide2 = member_on(&e.rt, &e.project, "guide2", MemberRole::Counsel, "stand", None);
        e.rt.slots().entry(PaneKey::own(guide2.id)).or_default().live =
            Some(dummy_live_pane("guide2", "guide2", Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0)));
        let tid = e.key.task.unwrap();
        let tlabel = cf_proto::board::task_label(tid);
        let pane = e.pane(e.key);
        trigger_error_stood(&e, &pane, Some(refusal_with_marker(HarnessRefused::Usage, Some(NOW + 7_200_000))), None);
        wait_stop_proven(&e, e.key).await;

        let chief_pass = pass_of(&e, chief_id(&e));

        let guide2_pass = pass_of(&e, guide2.id);

        // Only the Chief owns the task.
        for (who, pass, expect_owns) in [("chief", &chief_pass, true), ("guide2", &guide2_pass, false)] {
            let BoardReply::Board { board } =
                e.rt.handle(Some(pass), Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap()
            else {
                panic!("expected Board");
            };
            let t = board.tasks.iter().find(|t| t.id == tlabel).unwrap();
            assert_eq!(t.owner.as_deref(), Some("chief"), "{who}: {t:?}");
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

        let launches_before = e.stand.launch_count();
        let chief_say =
            e.rt.handle(
                Some(&chief_pass),
                Some("p"),
                None,
                Some("op-chief-owner-say"),
                BoardCall::Say {
                    to: "seat".to_owned(),
                    body: "Chief nudging".to_owned(),
                    task_id: Some(tlabel.clone()),
                },
            )
            .unwrap();

        assert!(matches!(chief_say, BoardReply::Message { .. }));
        assert_eq!(e.stand.launch_count(), launches_before, "owner say must not launch worker");
        let chief_replay =
            e.rt.handle(
                Some(&chief_pass),
                Some("p"),
                None,
                Some("op-chief-owner-say"),
                BoardCall::Say {
                    to: "seat".to_owned(),
                    body: "Chief nudging".to_owned(),
                    task_id: Some(tlabel.clone()),
                },
            )
            .unwrap();
        assert_eq!(chief_replay, chief_say);

        e.passes();
        assert_eq!(e.stand.launch_count(), launches_before);
        assert!(e.rt.board.ledger().member_block(e.seat).unwrap().unwrap().attempt.is_none());
        {
            let eb = Ends::new(MemberRole::Worker);
            let pane_b = eb.pane(eb.key);
            inject_unconfirmed(&eb.rt, &pane_b.id, pane_b.run_gen);
            trigger_error_stood(
                &eb,
                &pane_b,
                Some(refusal_with_marker(HarnessRefused::Usage, Some(NOW + 7_200_000))),
                None,
            );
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
}

#[tokio::test]
async fn retired_held_guidance_is_hidden_from_member_reads_without_editing_history() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let ledger = rt.board.ledger();
    let chief = ledger.chief(p.id).unwrap().unwrap();
    let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let task = routed_task_on(&rt, &p, &worker).task.unwrap();
    let grant = issue_grant(&rt, &chief, None, "chief");
    let body = format!("T-{task} is on hold with @w1: @w1 cannot run now and is blocked until the user allows an attempt that succeeds. A note does not retry it. Reassign T-{task} by role and tier, keeping its progress, notes and questions, cancel it, or tell the user if it is needed sooner.");
    let note = ledger
        .message_add(
            &cf_ledger::NewMessage {
                project_id: p.id,
                from: Party::Board,
                to: Party::Member(chief.id),
                task_id: Some(task),
                kind: cf_proto::MessageKind::Note,
                body: &body,
                reply_to: None,
                subject_member_id: Some(worker.id),
            },
            NOW,
        )
        .unwrap();
    let read = || rt.handle(Some(&grant), Some("p"), None, Some("read"), BoardCall::Inbox).unwrap();
    let reply = read();
    assert_eq!(read(), reply);
    let BoardReply::Inbox { messages, .. } = reply else { panic!() };
    assert_eq!(messages.len(), 1);
    assert!(!messages[0].body.contains("Reassign"));
    assert!(messages[0].body.contains("You can cancel"));
    assert_eq!(ledger.message(note.id).unwrap().unwrap().body, body);
    let mut original = ledger.message(note.id).unwrap().unwrap();
    original.from = Party::Person;
    let message = rt.board.message_view(&original).unwrap();
    let BoardReply::LogPage { messages, .. } =
        views::scope_reply(&Caller::Member(chief), BoardReply::LogPage { messages: vec![message], has_more: false })
    else {
        panic!()
    };
    assert_eq!(messages[0].body, body);
}
